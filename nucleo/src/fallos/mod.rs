//! Fallos: lo que hace el núcleo cuando algo sale mal (D-035).
//!
//! Hay dos clases de fallo:
//!
//! - **Fallo del núcleo** (pánico, excepción en modo núcleo, bloqueo de un
//!   candado, CPU trabada, machine check): se muestra completo en la pantalla y
//!   por el puerto serie y el sistema se queda detenido mostrándola (no
//!   reinicia, para que no se pierda lo que no se alcanzó a leer).
//! - **Fallo de un programa** (excepción en modo usuario sin quien la atienda):
//!   `fallo_de_programa` lo muestra completo en la consola y el sistema sigue.
//!
//! # Pantalla de fallo (I-014, parte A)
//! 1. Una sola CPU, la dueña, se elige con un atómico (`DUENA`); las demás
//!    que fallen a la vez se detienen.
//! 2. La dueña apaga las interrupciones, detiene a las otras CPU
//!    (`ipi::parar_las_demas`, con NMI de respaldo), toma la consola y el
//!    registro aunque una CPU detenida los tuviera (`modo_panico`) y limpia la
//!    pantalla.
//! 3. Imprime los bloques de `pantalla::BLOQUES` en orden de utilidad. Lo que
//!    no cabe en la pantalla va solo al puerto serie.
//!
//! # Fallo dentro del fallo
//! El camino de fallos no usa memoria dinámica ni candados que otro pudiera
//! tener, y lee toda memoria dudosa con comprobación (`region::leer_nucleo`).
//! Aun así, si algo falla mientras se imprime, hay tres niveles:
//! - Nivel 1: la pantalla completa.
//! - Nivel 2 (un fallo dentro de un bloque): una línea mínima solo por el
//!   puerto serie con lo que falló y la impresión continúa con el bloque
//!   siguiente (hasta `MAX_BLOQUES_FALLIDOS` veces).
//! - Nivel 3 (un fallo al escribir esa línea mínima, o demasiados bloques
//!   fallidos): solo bytes crudos al puerto serie y detención.

pub(crate) mod buffer;
mod machine_check;
mod pantalla;
mod pila;
mod programa;
mod region;
mod serie_cruda;
pub mod simbolos;
mod texto;
pub mod vigilante;
pub mod volcado;

use core::arch::asm;
use core::cell::UnsafeCell;
use core::fmt::{self, Write};
use core::panic::{Location, PanicInfo};
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use comun::arranque::InfoArranque;
use comun::llamadas::Error;

use crate::avisos::{self, Excepcion};
use crate::cpu::entradas::MarcoInterrupcion;
use crate::cpu::percpu::{self, MAX_CPUS, PorCpu};
use crate::cpu::{ipi, registros};

use buffer::Buf;

pub use machine_check::{hay_paginas_por_apartar, machine_check, memoria_danada, sacar_paginas_por_apartar};
pub(crate) use machine_check::{escribir_codigo_error, nombre_bloque};
pub use programa::fallo_de_programa;

/// Cuántos bloques de la pantalla pueden fallar antes de pasar al nivel 3.
const MAX_BLOQUES_FALLIDOS: u32 = 8;

/// Valor de `DUENA` mientras ninguna CPU ha tomado un fallo.
const NINGUNA: usize = usize::MAX;

/// Fases de la CPU dueña del fallo.
const FASE_NINGUNA: u8 = 0;
/// Imprimiendo los bloques del nivel 1.
const FASE_BLOQUES: u8 = 1;
/// Escribiendo la línea mínima del nivel 2.
const FASE_LINEA_MINIMA: u8 = 2;

/// Banderas de contaminación: cosas que ya pasaron y pueden explicar un fallo posterior.
pub mod contaminacion {
    /// Hubo un machine check corregido o recuperado antes.
    pub const MACHINE_CHECK_ANTERIOR: u32 = 1 << 0;
    /// Llegó una NMI sin causa conocida.
    pub const NMI_DESCONOCIDA: u32 = 1 << 1;
    /// Un programa falló y fue terminado.
    pub const FALLO_DE_PROGRAMA: u32 = 1 << 2;
    /// Una NMI informó error de memoria o de bus (puerto 0x61).
    pub const NMI_DE_HARDWARE: u32 = 1 << 3;
}

/// Banderas de contaminación acumuladas desde el arranque.
static CONTAMINACION: AtomicU32 = AtomicU32::new(0);

/// Anota una bandera de `contaminacion`.
pub fn contaminar(bandera: u32) {
    CONTAMINACION.fetch_or(bandera, Ordering::Relaxed);
}

// --- Estado compartido del fallo -----------------------------------------------------------

/// Índice de la CPU dueña del fallo, o `NINGUNA`.
static DUENA: AtomicUsize = AtomicUsize::new(NINGUNA);
static FASE: AtomicU8 = AtomicU8::new(FASE_NINGUNA);
/// Bloque que se está imprimiendo (`usize::MAX` = ninguno todavía).
static BLOQUE: AtomicUsize = AtomicUsize::new(usize::MAX);
static FALLIDOS: AtomicU32 = AtomicU32::new(0);
/// Último bloque que falló (para avisarlo en la pantalla).
static ULTIMO_FALLIDO: AtomicUsize = AtomicUsize::new(usize::MAX);
/// RIP y RSP del primer fallo, para la línea del nivel 3.
static PRIMER_RIP: AtomicU64 = AtomicU64::new(0);
static PRIMER_RSP: AtomicU64 = AtomicU64::new(0);

/// Valor compartido que solo toca la CPU dueña del fallo.
struct SoloDuena<T>(UnsafeCell<T>);

// SEGURIDAD: el valor lo escribe y lo lee solo la CPU que ganó `DUENA`; las demás
// CPU, si fallan, se detienen sin tocarlo.
unsafe impl<T: Send> Sync for SoloDuena<T> {}

impl<T> SoloDuena<T> {
    const fn new(valor: T) -> SoloDuena<T> {
        SoloDuena(UnsafeCell::new(valor))
    }

    /// Acceso de lectura y escritura.
    ///
    /// # Seguridad
    /// Solo la CPU dueña del fallo, y sin otra referencia viva al valor.
    #[allow(clippy::mut_from_ref)]
    unsafe fn tomar(&self) -> &mut T {
        // SEGURIDAD: lo exige quien llama.
        unsafe { &mut *self.0.get() }
    }

    /// Acceso de solo lectura.
    ///
    /// # Seguridad
    /// Solo la CPU dueña del fallo, y sin ninguna referencia mutable viva.
    unsafe fn leer(&self) -> &T {
        // SEGURIDAD: lo exige quien llama.
        unsafe { &*self.0.get() }
    }
}

/// De dónde salió el contexto del fallo.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Origen {
    /// Un `MarcoInterrupcion` real: están todos los registros.
    Excepcion,
    /// Capturado en el propio camino de fallos (pánico, candado, vigilante):
    /// solo valen `rip`, `rsp`, `rbp`, `rflags`, `cs` y `ss`.
    Captura,
}

/// Qué se sabe del momento del fallo.
#[derive(Clone, Copy)]
struct Contexto {
    marco: MarcoInterrupcion,
    origen: Origen,
    cpu: usize,
    tsc: u64,
    instante_ns: i64,
    cr2: u64,
}

const MARCO_VACIO: MarcoInterrupcion = MarcoInterrupcion {
    r15: 0,
    r14: 0,
    r13: 0,
    r12: 0,
    r11: 0,
    r10: 0,
    r9: 0,
    r8: 0,
    rbp: 0,
    rdi: 0,
    rsi: 0,
    rdx: 0,
    rcx: 0,
    rbx: 0,
    rax: 0,
    vector: 0,
    codigo_error: 0,
    rip: 0,
    cs: 0,
    rflags: 0,
    rsp: 0,
    ss: 0,
};

impl Contexto {
    const VACIO: Contexto =
        Contexto { marco: MARCO_VACIO, origen: Origen::Captura, cpu: 0, tsc: 0, instante_ns: 0, cr2: 0 };
}

/// Causa del fallo.
#[derive(Clone, Copy)]
enum Tipo {
    /// Una excepción del procesador en modo núcleo (el vector está en el marco).
    Marco,
    /// `panic!` o aserción del núcleo.
    Panico,
    /// Un `Candado` no se obtuvo en 5 s, o la misma CPU lo tomó dos veces.
    Bloqueo { direccion: usize, duena: u32 },
    /// El vigilante vio que `cpu_trabada` no avanzaba.
    Vigilante { cpu_trabada: usize, detector: usize, segundos: u64 },
    /// Machine check fatal (los bancos están en `machine_check::INFO`).
    MachineCheck,
    /// Una protección del núcleo detectó memoria pisada: canario de pila roto
    /// (`seguridad::canario`). El mensaje dice cuál.
    Proteccion,
}

/// Todo lo que la pantalla de fallo necesita saber, fijado al elegir la dueña.
struct Datos {
    contexto: Contexto,
    tipo: Tipo,
    mensaje: Buf<512>,
    archivo: Buf<160>,
    linea: u32,
    columna: u32,
}

impl Datos {
    const VACIO: Datos = Datos {
        contexto: Contexto::VACIO,
        tipo: Tipo::Marco,
        mensaje: Buf::nuevo(),
        archivo: Buf::nuevo(),
        linea: 0,
        columna: 0,
    };
}

static DATOS: SoloDuena<Datos> = SoloDuena::new(Datos::VACIO);

/// Texto del último fallo anidado (nivel 2). Aparte de `DATOS` porque se
/// escribe mientras la pantalla de fallo mantiene una referencia a `DATOS`.
static ANIDADO: SoloDuena<Buf<256>> = SoloDuena::new(Buf::nuevo());

// --- Instantáneas de las CPU detenidas -----------------------------------------------------

/// Por qué se detuvo una CPU.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum Razon {
    ParadaIpi = 1,
    ParadaNmi = 2,
    /// La CPU también falló, a la vez que la dueña.
    FalloSimultaneo = 3,
}

/// Estado de una CPU en el momento en que se detuvo, para mostrarlo en la
/// pantalla de la CPU dueña.
struct Instantanea {
    valida: AtomicBool,
    razon: AtomicU8,
    rip: AtomicU64,
    rsp: AtomicU64,
    rbp: AtomicU64,
    cs: AtomicU64,
    rflags: AtomicU64,
}

impl Instantanea {
    const VACIA: Instantanea = Instantanea {
        valida: AtomicBool::new(false),
        razon: AtomicU8::new(0),
        rip: AtomicU64::new(0),
        rsp: AtomicU64::new(0),
        rbp: AtomicU64::new(0),
        cs: AtomicU64::new(0),
        rflags: AtomicU64::new(0),
    };
}

static INSTANTANEAS: PorCpu<Instantanea> = PorCpu([const { Instantanea::VACIA }; MAX_CPUS]);

fn guardar_instantanea(marco: &MarcoInterrupcion, razon: Razon) {
    let i = INSTANTANEAS.actual();
    i.valida.store(false, Ordering::Relaxed);
    i.razon.store(razon as u8, Ordering::Relaxed);
    i.rip.store(marco.rip, Ordering::Relaxed);
    i.rsp.store(marco.rsp, Ordering::Relaxed);
    i.rbp.store(marco.rbp, Ordering::Relaxed);
    i.cs.store(marco.cs, Ordering::Relaxed);
    i.rflags.store(marco.rflags, Ordering::Relaxed);
    i.valida.store(true, Ordering::Release);
}

/// Guarda el estado de la CPU que recibe la IPI de parada, para mostrarlo en la
/// pantalla de fallo de la CPU dueña. Lo llama el despacho del vector de parada
/// justo antes de `ipi::detener_esta_cpu()`.
pub fn registrar_parada(marco: &MarcoInterrupcion) {
    guardar_instantanea(marco, Razon::ParadaIpi);
}

// --- Contadores de NMI sin causa -----------------------------------------------------------

static NMI_DESCONOCIDAS: AtomicU64 = AtomicU64::new(0);
static NMI_INFORMADAS: AtomicU64 = AtomicU64::new(0);
static NMI_ULTIMO_PUERTO_61: AtomicU8 = AtomicU8::new(0);

/// Puerto del control del sistema (estado de NMI, paridad y canal de E/S).
const PUERTO_CONTROL_SISTEMA: u16 = 0x61;

// --- API pública ---------------------------------------------------------------------------

/// Prepara la pieza con lo que entrega el cargador: la tabla de símbolos del
/// núcleo y el rango de la pila de arranque. Se llama con el montón
/// funcionando y el ELF del núcleo ya retenido con `memoria::retener_rango`.
///
/// Devuelve cuántos símbolos se indexaron. Si falta el ELF o está dañado el
/// resto de la pieza funciona igual, sin nombres de símbolos.
pub fn iniciar(info: &InfoArranque) -> Result<usize, Error> {
    region::fijar_pila_arranque(info.pila_inicial, info.pila_inicial_tamano);
    volcado::iniciar(info);
    let (imagen_inicio, _) = region::imagen();
    if imagen_inicio != info.nucleo_virtual {
        crate::aviso!(
            "fallos: la imagen está en {:#x} según el enlazador y en {:#x} según el cargador; los símbolos usan el del cargador",
            imagen_inicio,
            info.nucleo_virtual
        );
    }
    match simbolos::iniciar(info) {
        Ok(cantidad) => {
            crate::info!("fallos: {} símbolos del núcleo indexados para las cadenas de llamadas", cantidad);
            Ok(cantidad)
        }
        Err(error) => {
            crate::aviso!("fallos: sin tabla de símbolos ({:?}); las cadenas de llamadas mostrarán solo direcciones", error);
            Err(error)
        }
    }
}

/// `true` si alguna CPU ya tomó un fallo del núcleo (la barra de mediciones y
/// otros dibujantes dejan de escribir).
pub fn en_curso() -> bool {
    DUENA.load(Ordering::Acquire) != NINGUNA
}

/// Excepción del procesador que no es fallo de página. Primero la mira el
/// depurador del núcleo (#DB y #BP suyos); si no es suya y vino de modo
/// usuario se entrega al programa por `avisos`; si vino del núcleo es un
/// fallo del núcleo.
pub fn excepcion(marco: &mut MarcoInterrupcion) {
    if marco.vector == 13
        && !marco.es_usuario()
        && let Some(reparo) = crate::cpu::msr::reparo(marco.rip)
    {
        // El MSR que pidió un programa no existe o no admite ese valor.
        crate::cpu::pila_sombra::cambiar_rip_de_marco(marco, reparo);
        return;
    }
    if crate::depurador::excepcion(marco) {
        // Un punto de parada, un paso o un `int3` que el depurador del
        // núcleo reconoció y atendió: el núcleo sigue.
        return;
    }
    if marco.vector == 21 {
        // #CP: violación de la pila sombra. Queda en el registro de seguridad.
        use comun::llamadas::evento_seguridad::{EN_NUCLEO, PILA_SOMBRA};
        let usuario = marco.es_usuario();
        let ssp = if usuario { crate::cpu::pila_sombra::leer_pl3() } else { crate::cpu::pila_sombra::leer_ssp() };
        let codigo = marco.codigo_error | if usuario { 0 } else { EN_NUCLEO };
        crate::seguridad::registrar_violacion(PILA_SOMBRA, codigo, marco.rip, ssp);
    }
    if marco.es_usuario() {
        let aviso = Excepcion {
            vector: marco.vector as u8,
            codigo: marco.codigo_error,
            // Para estas excepciones la dirección que importa es la de la
            // instrucción que falló.
            direccion: marco.rip,
            motivo_fallo: 0,
        };
        avisos::excepcion_de_usuario(marco, aviso);
    } else if marco.vector == 21 {
        fallo_nucleo(marco, "violación de la pila sombra del núcleo (#CP): una dirección de retorno no coincide con su copia");
    } else {
        fallo_nucleo(marco, "excepción del procesador en modo núcleo");
    }
}

/// Fallo del núcleo porque una protección encontró memoria pisada (canario de
/// pila roto). Se muestra con el contexto de quien lo detectó. No vuelve.
pub fn proteccion(mensaje: fmt::Arguments<'_>) -> ! {
    let contexto = capturar_contexto();
    fallo(contexto, Tipo::Proteccion, mensaje, None)
}

// --- Para el depurador del núcleo ---------------------------------------------------------

/// Escribe la cadena de llamadas que empieza en `rip`/`rsp`/`rbp` de la CPU
/// `cpu`, con símbolos, igual que la pantalla de fallo. Sin memoria dinámica
/// ni candados.
pub fn escribir_cadena(w: &mut dyn Write, rip: u64, rsp: u64, rbp: u64, cpu: usize) -> fmt::Result {
    pantalla::escribir_cadena(w, &pila::Inicio { rip, rsp, rbp, cpu }, pila::PROFUNDIDAD_MAXIMA, false)
}

/// Copia memoria de la mitad alta sin riesgo de fallo (para la página que no
/// está mapeada o no es memoria normal, se detiene). Devuelve los bytes copiados.
pub fn leer_memoria_nucleo(direccion: u64, destino: &mut [u8]) -> usize {
    region::leer_nucleo(direccion, destino)
}

/// Escribe qué región del espacio virtual es `direccion`.
pub fn describir_region(w: &mut dyn Write, direccion: u64) -> fmt::Result {
    region::describir(w, direccion)
}

/// `true` si `direccion` cae en el código del núcleo.
pub fn es_texto_nucleo(direccion: u64) -> bool {
    region::es_texto(direccion)
}

/// Escribe RFLAGS con el nombre de cada bit encendido.
pub fn escribir_rflags(w: &mut dyn Write, valor: u64) -> fmt::Result {
    texto::escribir_rflags(w, valor)
}

/// Fallo del núcleo con el marco del procesador al momento de fallar. No vuelve.
pub fn fallo_nucleo(marco: &MarcoInterrupcion, mensaje: &str) -> ! {
    let contexto = contexto_de_marco(marco);
    fallo(contexto, Tipo::Marco, format_args!("{}", mensaje), None)
}

/// Un candado no se obtuvo en 5 s, o esta misma CPU quiere tomar un candado que
/// ya tiene. `direccion` es la del candado y `duena` el índice de la CPU que
/// lo tiene (`u32::MAX` si no se sabe). No vuelve.
pub fn bloqueo_candado(direccion: usize, duena: u32) -> ! {
    let contexto = capturar_contexto();
    fallo(contexto, Tipo::Bloqueo { direccion, duena }, format_args!(""), None)
}

/// Manejador de NMI. Corre en la pila IST de NMI: sin candados ni memoria
/// dinámica. Cuatro casos, en este orden: parada de CPU por pánico; el
/// vigilante pidió el estado de esta CPU trabada; error de hardware anunciado
/// por el puerto 0x61; NMI sin causa conocida (solo se cuenta y se informa
/// después, desde el temporizador del vigilante).
pub fn nmi(marco: &mut MarcoInterrupcion) {
    if ipi::parada_solicitada() {
        guardar_instantanea(marco, Razon::ParadaNmi);
        ipi::detener_esta_cpu();
    }
    if ipi::tomar_pausa_pedida() {
        // Pausa del depurador del núcleo (o una NMI de pausa que llegó tarde,
        // con la pausa ya terminada: no hay nada más que hacer).
        crate::depurador::en_pausa(marco);
        return;
    }
    if let Some((detector, segundos)) = vigilante::tomar_pedido_nmi() {
        let cpu = percpu::indice();
        let contexto = contexto_de_marco(marco);
        fallo(contexto, Tipo::Vigilante { cpu_trabada: cpu, detector, segundos }, format_args!(""), None);
    }

    // SEGURIDAD: leer el puerto 0x61 solo informa el estado de las NMI de la
    // placa; no tiene efectos secundarios.
    let estado = unsafe { registros::entrada_puerto_8(PUERTO_CONTROL_SISTEMA) };
    NMI_ULTIMO_PUERTO_61.store(estado, Ordering::Relaxed);
    NMI_DESCONOCIDAS.fetch_add(1, Ordering::Relaxed);
    contaminar(contaminacion::NMI_DESCONOCIDA);
    // Bit 7: error de paridad o SERR#; bit 6: error del canal de E/S. Se
    // reconocen pulsando los bits de desactivación (3 y 2) para que la placa
    // no repita la NMI sin parar.
    if estado & 0xC0 != 0 {
        contaminar(contaminacion::NMI_DE_HARDWARE);
        let base = estado & 0x0F;
        // SEGURIDAD: se escriben solo los bits 0..=3 del puerto 0x61, que
        // controlan la compuerta del altavoz y la desactivación de las
        // comprobaciones de paridad y de canal; se conservan los bits 0 y 1
        // como estaban.
        unsafe {
            registros::salida_puerto_8(PUERTO_CONTROL_SISTEMA, base | 0x0C);
            registros::salida_puerto_8(PUERTO_CONTROL_SISTEMA, base & !0x0C);
        }
    }
}

/// Informa por el registro las NMI sin causa conocida y los machine checks
/// recuperados que llegaron desde el último informe. Lo llama el temporizador
/// del vigilante: ahí sí se puede tomar el candado del registro, cosa que el
/// manejador de NMI no puede hacer.
fn informar_pendientes() {
    let total = NMI_DESCONOCIDAS.load(Ordering::Relaxed);
    let anterior = NMI_INFORMADAS.swap(total, Ordering::Relaxed);
    if total > anterior {
        let estado = NMI_ULTIMO_PUERTO_61.load(Ordering::Relaxed);
        crate::aviso!(
            "fallos: {} NMI sin causa conocida (en total {}); puerto 0x61 = {:#04x} (error de paridad/SERR {}, error de canal de E/S {})",
            total - anterior,
            total,
            estado,
            estado & 0x80 != 0,
            estado & 0x40 != 0
        );
    }
    machine_check::informar_pendientes();
}

// --- Contexto -----------------------------------------------------------------------------

/// Índice de la CPU que ejecuta; 0 si GS todavía no apunta a sus datos.
fn cpu_actual() -> usize {
    match percpu::id_para_candado() {
        u32::MAX => 0,
        indice => indice as usize,
    }
}

fn contexto_de_marco(marco: &MarcoInterrupcion) -> Contexto {
    Contexto {
        marco: *marco,
        origen: Origen::Excepcion,
        cpu: cpu_actual(),
        tsc: registros::leer_tsc(),
        instante_ns: crate::reloj::monotonico(),
        cr2: registros::leer_cr2(),
    }
}

/// Captura el punto actual: lo único que vale es `rip` (dentro de esta
/// función), `rsp`, `rbp`, `rflags`, `cs` y `ss`. La cadena de llamadas arranca
/// de aquí y se salta los marcos propios del camino de fallos.
#[inline(never)]
fn capturar_contexto() -> Contexto {
    let rip: u64;
    let rsp: u64;
    let rbp: u64;
    let cs: u16;
    let ss: u16;
    // SEGURIDAD: solo leen registros del procesador; no tocan memoria ni la pila.
    unsafe {
        asm!("lea {}, [rip]", out(reg) rip, options(nomem, nostack, preserves_flags));
        asm!("mov {}, rsp", out(reg) rsp, options(nomem, nostack, preserves_flags));
        asm!("mov {}, rbp", out(reg) rbp, options(nomem, nostack, preserves_flags));
        asm!("mov {0:x}, cs", out(reg) cs, options(nomem, nostack, preserves_flags));
        asm!("mov {0:x}, ss", out(reg) ss, options(nomem, nostack, preserves_flags));
    }
    let mut marco = MARCO_VACIO;
    marco.rip = rip;
    marco.rsp = rsp;
    marco.rbp = rbp;
    marco.rflags = registros::leer_rflags();
    marco.cs = u64::from(cs);
    marco.ss = u64::from(ss);
    Contexto {
        marco,
        origen: Origen::Captura,
        cpu: cpu_actual(),
        tsc: registros::leer_tsc(),
        instante_ns: crate::reloj::monotonico(),
        cr2: registros::leer_cr2(),
    }
}

/// Fallo del vigilante cuando la CPU trabada no respondió ni a la NMI: lo
/// muestra la CPU que lo detectó, con su propio contexto.
pub(crate) fn bloqueo_sin_respuesta(cpu_trabada: usize, segundos: u64) -> ! {
    let contexto = capturar_contexto();
    let detector = contexto.cpu;
    fallo(contexto, Tipo::Vigilante { cpu_trabada, detector, segundos }, format_args!("la CPU no respondió a la NMI"), None)
}

// --- Pánico ----------------------------------------------------------------------------------

#[panic_handler]
fn panico(info: &PanicInfo<'_>) -> ! {
    let contexto = capturar_contexto();
    fallo(contexto, Tipo::Panico, format_args!("{}", info.message()), info.location())
}

// --- Elección de la CPU dueña y orquestación -----------------------------------------------

/// Entrada común de todo fallo fatal del núcleo.
fn fallo(contexto: Contexto, tipo: Tipo, mensaje: fmt::Arguments<'_>, ubicacion: Option<&Location<'_>>) -> ! {
    registros::deshabilitar_interrupciones();
    let yo = contexto.cpu;
    match DUENA.compare_exchange(NINGUNA, yo, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => {
            PRIMER_RIP.store(contexto.marco.rip, Ordering::Relaxed);
            PRIMER_RSP.store(contexto.marco.rsp, Ordering::Relaxed);
            {
                // SEGURIDAD: esta CPU ganó `DUENA`; ninguna otra toca `DATOS`.
                let datos = unsafe { DATOS.tomar() };
                datos.contexto = contexto;
                datos.tipo = tipo;
                datos.mensaje.limpiar();
                datos.archivo.limpiar();
                datos.linea = 0;
                datos.columna = 0;
            }
            // Desde aquí un fallo mientras se da formato al mensaje reanuda en
            // el primer bloque en lugar de caer al nivel 3.
            BLOQUE.store(usize::MAX, Ordering::Relaxed);
            FASE.store(FASE_BLOQUES, Ordering::Release);
            {
                // SEGURIDAD: como arriba; la referencia anterior ya no existe.
                let datos = unsafe { DATOS.tomar() };
                let _ = datos.mensaje.write_fmt(mensaje);
                if let Some(lugar) = ubicacion {
                    let _ = datos.archivo.write_str(lugar.file());
                    datos.linea = lugar.line();
                    datos.columna = lugar.column();
                }
            }
            ejecutar_bloques(0)
        }
        Err(otra) if otra == yo => reentrada(&contexto, mensaje),
        Err(_) => {
            if percpu::id_para_candado() != u32::MAX {
                guardar_instantanea(&contexto.marco, Razon::FalloSimultaneo);
            }
            esperar_parada()
        }
    }
}

/// Otra CPU ya está mostrando un fallo: esta se detiene y espera su parada.
fn esperar_parada() -> ! {
    if percpu::id_para_candado() != u32::MAX {
        ipi::detener_esta_cpu()
    }
    loop {
        registros::detener();
    }
}

/// Detiene esta CPU para siempre dejando la pantalla como está.
fn detenida() -> ! {
    esperar_parada()
}

/// Un fallo en la CPU que ya estaba mostrando un fallo.
fn reentrada(contexto: &Contexto, mensaje: fmt::Arguments<'_>) -> ! {
    match FASE.load(Ordering::Acquire) {
        FASE_BLOQUES => {
            FASE.store(FASE_LINEA_MINIMA, Ordering::Release);
            let bloque = BLOQUE.load(Ordering::Relaxed);
            {
                // SEGURIDAD: esta es la CPU dueña; `ANIDADO` solo lo escribe ella y
                // la pantalla lo lee únicamente al terminar este fallo anidado.
                let anidado = unsafe { ANIDADO.tomar() };
                anidado.limpiar();
                let _ = anidado.write_fmt(mensaje);
            }
            let fallidos = FALLIDOS.fetch_add(1, Ordering::Relaxed) + 1;
            ULTIMO_FALLIDO.store(bloque, Ordering::Relaxed);
            linea_minima(bloque, fallidos, contexto);
            if fallidos > MAX_BLOQUES_FALLIDOS {
                nivel_3(contexto);
            }
            FASE.store(FASE_BLOQUES, Ordering::Release);
            ejecutar_bloques(bloque.wrapping_add(1))
        }
        _ => nivel_3(contexto),
    }
}

/// Nivel 2: una línea mínima por el puerto serie, sin símbolos ni formato complejo.
fn linea_minima(bloque: usize, fallidos: u32, contexto: &Contexto) {
    serie_cruda::habilitar(crate::consola::serie_activa());
    let mut serie = serie_cruda::Escritor;
    let _ = write!(
        serie,
        "\n!! FALLO ANIDADO nivel 2 (bloque {} de la pantalla, fallo {}): rip={:#x} rsp={:#x}\n",
        bloque, fallidos, contexto.marco.rip, contexto.marco.rsp
    );
    // SEGURIDAD: esta CPU es la dueña; `ANIDADO` no se modifica mientras se lee.
    let anidado = unsafe { ANIDADO.leer() };
    serie_cruda::escribir("   ");
    serie_cruda::escribir(anidado.texto());
    serie_cruda::escribir("\n");
}

/// Nivel 3: solo bytes crudos por el puerto serie y detención.
fn nivel_3(contexto: &Contexto) -> ! {
    registros::deshabilitar_interrupciones();
    serie_cruda::habilitar(!crate::opciones::opcion("serie").is_some_and(|valor| valor == "no"));
    serie_cruda::escribir("\n!!! FALLO ANIDADO nivel 3: se detiene. primer rip=");
    serie_cruda::escribir_hex(PRIMER_RIP.load(Ordering::Relaxed));
    serie_cruda::escribir(" rsp=");
    serie_cruda::escribir_hex(PRIMER_RSP.load(Ordering::Relaxed));
    serie_cruda::escribir(" ultimo rip=");
    serie_cruda::escribir_hex(contexto.marco.rip);
    serie_cruda::escribir(" rsp=");
    serie_cruda::escribir_hex(contexto.marco.rsp);
    serie_cruda::escribir("\n");
    detenida()
}

/// Imprime los bloques de la pantalla desde `desde` y deja la CPU detenida.
fn ejecutar_bloques(desde: usize) -> ! {
    let mut salida = pantalla::Salida::nueva();
    // SEGURIDAD: esta es la CPU dueña y nadie modifica `DATOS` durante la impresión.
    let datos = unsafe { DATOS.leer() };
    let ultimo = ULTIMO_FALLIDO.load(Ordering::Relaxed);
    if desde > 0 && ultimo != usize::MAX && ultimo.wrapping_add(1) == desde {
        let _ = pantalla::avisar_bloque_fallido(datos, &mut salida, ultimo);
    }
    for bloque in desde..pantalla::BLOQUES.len() {
        BLOQUE.store(bloque, Ordering::Relaxed);
        let _ = (pantalla::BLOQUES[bloque].1)(datos, &mut salida);
    }
    salida.vaciar();
    // Con el depurador activo (por opción o por un transporte de modo
    // usuario que quedó caído) y puerto serie: una sesión para mirar la
    // máquina caída. Una sola vez, aunque falle dentro.
    crate::depurador::tras_caida(&datos.contexto.marco);
    detenida()
}
