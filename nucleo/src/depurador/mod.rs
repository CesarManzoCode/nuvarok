//! Depurador del núcleo: paradas con monitor mínimo o con el protocolo
//! remoto de gdb, puntos de parada de software y de hardware y paso a paso
//! (I-006, parte 16; I-017).
//!
//! Se activa con la opción `depurador` (`depurador`, `depurador=monitor` o
//! `depurador=gdb`). Sin ella el núcleo no toca los registros de depuración,
//! no sondea el serie y una excepción de depuración del núcleo sigue siendo
//! un fallo, como siempre. La prueba de `DepuradorProbar` (`prueba`) funciona
//! con o sin la opción: no detiene la máquina.
//!
//! # Una parada
//! La CPU que se detiene (por un punto, un paso, un `int3` del código o un
//! Ctrl-C por el serie) toma la parada (`SESION`), apaga sus puntos de
//! hardware, toma la consola, pausa a las demás CPU por NMI
//! (`ipi::pausar_las_demas`) y atiende el monitor o a gdb. Al seguir, si hay
//! un `int3` en `rip`, primero da un paso con el byte original y lo vuelve a
//! escribir (las demás siguen en pausa); después reanuda a las demás, avisa a
//! las esperas y al vigilante que el tiempo detenido no cuenta, y recarga sus
//! puntos de hardware. Dentro de una parada no se toma ningún candado salvo
//! la consola con espera acotada, y no se escribe en el registro: lo que hay
//! que contar se informa después desde el temporizador de sondeo.

mod gdb;
mod monitor;
mod prueba;
mod puntos;

pub use prueba::probar;

use core::arch::asm;
use core::fmt::{self, Write};
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use comun::arranque::InfoArranque;
use comun::llamadas::modo_depurador;

use crate::consola::{self, ConsolaDepurador};
use crate::cpu::MarcoInterrupcion;
use crate::cpu::ipi;
use crate::cpu::percpu::{self, MAX_CPUS, PorCpu};
use crate::cpu::registros::{self, rflags};
use crate::opciones;
use crate::reloj::{self, Temporizador};

/// Vector de la excepción de depuración (#DB).
const VECTOR_DB: u64 = 1;
/// Vector del punto de parada (`int3`, #BP).
const VECTOR_BP: u64 = 3;
/// Ninguna CPU tiene la parada.
const NINGUNA: usize = usize::MAX;
/// Ctrl-C: pide detener la máquina (es también lo que manda gdb).
const CTRL_C: u8 = 0x03;
/// Periodo del sondeo del serie.
const PERIODO_SONDEO_NS: i64 = 100_000_000;
const HOLGURA_SONDEO_NS: u64 = 50_000_000;
/// Espera por omisión a que alguien atienda una parada (opción `depurador_espera`).
const ESPERA_POR_OMISION_S: u64 = 30;
/// Espera sin puerto serie cuando `depurador_espera=0`: nadie podría seguir la máquina.
const ESPERA_SIN_SERIE_S: u64 = 30;
/// Cuánto se espera a que otra CPU suelte la consola al empezar una parada.
const ESPERA_CONSOLA_NS: u64 = 1_000_000_000;

static MODO: AtomicU32 = AtomicU32::new(modo_depurador::APAGADO);
/// Espera a que alguien atienda una parada, en ns (0 = sin límite).
static ESPERA_NS: AtomicU64 = AtomicU64::new(ESPERA_POR_OMISION_S * 1_000_000_000);
/// Dirección de carga del núcleo (para que gdb reubique los símbolos del ELF).
static BASE_NUCLEO: AtomicU64 = AtomicU64::new(0);
/// CPU que tiene la parada, o `NINGUNA`.
static SESION: AtomicUsize = AtomicUsize::new(NINGUNA);
/// Marco de cada CPU detenida (la de la parada o una en pausa).
static MARCOS: PorCpu<AtomicPtr<MarcoInterrupcion>> =
    PorCpu([const { AtomicPtr::new(core::ptr::null_mut()) }; MAX_CPUS]);
/// Por qué ejecutó esta CPU su propio `int3` (`PEDIDA_*`), 0 si no lo hizo.
static PEDIDA: PorCpu<AtomicU8> = PorCpu([const { AtomicU8::new(0) }; MAX_CPUS]);
const PEDIDA_SERIE: u8 = 1;
const PEDIDA_ARRANQUE: u8 = 2;
/// El huésped del hilo que corre en esta CPU tiene cargados sus propios
/// registros de depuración (`avisos::huesped`).
static PRESTADOS: PorCpu<AtomicBool> = PorCpu([const { AtomicBool::new(false) }; MAX_CPUS]);
/// CPU que no llegaron a la pausa en la parada actual.
static SIN_PAUSA: AtomicUsize = AtomicUsize::new(0);

/// Paso pendiente de una CPU.
struct Paso {
    /// Qué hacer cuando termine (`LUEGO_*`).
    luego: AtomicU8,
    /// Dirección del `int3` que se quitó para dar el paso, 0 si no.
    reinsertar: AtomicU64,
    /// TF e IF como estaban antes del paso.
    banderas: AtomicU64,
}

const LUEGO_NADA: u8 = 0;
const LUEGO_SEGUIR: u8 = 1;
const LUEGO_DETENER: u8 = 2;

static PASOS: PorCpu<Paso> = PorCpu(
    [const { Paso { luego: AtomicU8::new(LUEGO_NADA), reinsertar: AtomicU64::new(0), banderas: AtomicU64::new(0) } };
        MAX_CPUS],
);

static TEMPORIZADOR: Temporizador = Temporizador::new();

// Lo que se cuenta dentro de una parada y se informa después por el registro.
static PARADAS: AtomicU64 = AtomicU64::new(0);
static PARADAS_INFORMADAS: AtomicU64 = AtomicU64::new(0);
static QUITADOS: AtomicU64 = AtomicU64::new(0);
static QUITADOS_INFORMADOS: AtomicU64 = AtomicU64::new(0);

/// Por qué se detuvo la máquina.
#[derive(Clone, Copy)]
pub(crate) enum Razon {
    /// Ctrl-C por el puerto serie.
    PedidaPorSerie,
    /// Opción `depurador_parar`.
    Arranque,
    /// Un `int3` que está en el código (no lo puso el depurador).
    Int3,
    /// Punto de software número `n`.
    Software(usize),
    /// Punto de hardware de la ranura `n`, con DR6.
    Hardware(usize, u64),
    /// Terminó un paso.
    Paso,
}

impl Razon {
    fn describir(self, w: &mut dyn Write) -> fmt::Result {
        match self {
            Razon::PedidaPorSerie => w.write_str("pedida por el puerto serie (Ctrl-C)"),
            Razon::Arranque => w.write_str("pedida al arrancar (opción depurador_parar)"),
            Razon::Int3 => w.write_str("int3 en el código del núcleo"),
            Razon::Software(n) => write!(w, "punto de software {n}"),
            Razon::Hardware(ranura, dr6) => match puntos::hardware(ranura) {
                Some((tipo, direccion, largo)) => {
                    write!(w, "punto de hardware DR{ranura} ({} de {largo} byte(s) en {direccion:#x}; DR6 {dr6:#x})", tipo.nombre())
                }
                None => write!(w, "punto de hardware DR{ranura} (DR6 {dr6:#x})"),
            },
            Razon::Paso => w.write_str("paso a paso"),
        }
    }
}

/// Qué hace la máquina al terminar de atender una parada.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Accion {
    /// Seguir corriendo.
    Seguir,
    /// Ejecutar una instrucción y volver a detenerse.
    Paso,
    /// Seguir la misma parada con el depurador remoto.
    CambiarAGdb,
}

// --- Activación ------------------------------------------------------------------------------

/// Modo según las opciones (`modo_depurador`).
pub fn modo() -> u32 {
    MODO.load(Ordering::Acquire)
}

/// Si el depurador está activo.
pub fn activo() -> bool {
    modo() != modo_depurador::APAGADO
}

fn nombre_modo(modo: u32) -> &'static str {
    match modo {
        modo_depurador::MONITOR => "monitor",
        modo_depurador::GDB => "gdb",
        _ => "apagado",
    }
}

/// Si alguna CPU tiene la máquina detenida en una parada.
pub fn en_parada() -> bool {
    SESION.load(Ordering::Acquire) != NINGUNA
}

/// Lee las opciones y, si se pidió, activa el depurador en la CPU de
/// arranque. Se llama con la consola, el registro, los símbolos, la IDT y el
/// reloj listos. Sin la opción `depurador` no hace nada.
pub fn iniciar(info: &InfoArranque) {
    let modo = match opciones::opcion("depurador") {
        Some("gdb") => modo_depurador::GDB,
        Some("monitor") => modo_depurador::MONITOR,
        Some(otro) if !opciones::bandera("depurador") => {
            if !matches!(otro, "no" | "0" | "false") {
                crate::aviso!("depurador: valor desconocido «depurador={}»; queda apagado (valores: monitor, gdb)", otro);
            }
            modo_depurador::APAGADO
        }
        _ if opciones::bandera("depurador") => modo_depurador::MONITOR,
        _ => modo_depurador::APAGADO,
    };
    if modo == modo_depurador::APAGADO {
        return;
    }
    BASE_NUCLEO.store(info.nucleo_virtual, Ordering::Relaxed);
    if let Some(segundos) = opciones::opcion_numero("depurador_espera") {
        ESPERA_NS.store(segundos.saturating_mul(1_000_000_000), Ordering::Relaxed);
    }
    let serie = consola::serie_presente();
    crate::info!(
        "depurador: activo en modo {}; puerto serie {}; espera de una parada: {}",
        nombre_modo(modo),
        if serie { "presente" } else { "ausente" },
        Segundos(ESPERA_NS.load(Ordering::Relaxed))
    );
    if !serie {
        crate::aviso!(
            "depurador: sin puerto serie no se reciben órdenes: cada parada se muestra en pantalla y sigue sola a los {}",
            Segundos(espera_sin_serie())
        );
    }
    if modo == modo_depurador::GDB && serie {
        crate::info!("depurador: el puerto serie queda para gdb; la consola sigue solo en pantalla");
        consola::reservar_serie(true);
    }
    MODO.store(modo, Ordering::Release);
    if serie {
        TEMPORIZADOR.armar(reloj::monotonico().saturating_add(PERIODO_SONDEO_NS), HOLGURA_SONDEO_NS, sondear, 0);
    }
    if opciones::bandera("depurador_parar") {
        pedir_parada(PEDIDA_ARRANQUE);
    }
}

/// Lo llama cada CPU secundaria (y cada CPU al volver de una suspensión):
/// carga los puntos de hardware del núcleo.
pub fn iniciar_cpu() {
    if activo() {
        recargar_esta_cpu();
    }
}

/// Segundos para mostrar.
struct Segundos(u64);

impl fmt::Display for Segundos {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            0 => f.write_str("sin límite"),
            ns => write!(f, "{} s", ns / 1_000_000_000),
        }
    }
}

fn espera_sin_serie() -> u64 {
    match ESPERA_NS.load(Ordering::Relaxed) {
        0 => ESPERA_SIN_SERIE_S * 1_000_000_000,
        ns => ns,
    }
}

/// Temporizador de sondeo (CPU de arranque): informa lo pendiente y mira si
/// llegó un Ctrl-C por el serie.
fn sondear(_: usize) {
    TEMPORIZADOR.armar(reloj::monotonico().saturating_add(PERIODO_SONDEO_NS), HOLGURA_SONDEO_NS, sondear, 0);
    informar_pendientes();
    if crate::fallos::en_curso() {
        return;
    }
    let mut pedida = false;
    while let Some(byte) = consola::serie_recibir() {
        pedida |= byte == CTRL_C;
    }
    if pedida {
        pedir_parada(PEDIDA_SERIE);
    }
}

/// Informa por el registro lo que se contó dentro de las paradas.
fn informar_pendientes() {
    let paradas = PARADAS.load(Ordering::Relaxed);
    let antes = PARADAS_INFORMADAS.swap(paradas, Ordering::Relaxed);
    if paradas > antes {
        crate::info!(
            "depurador: {} parada(s) atendida(s) (en total {}); CPU que no llegaron a la pausa en la última: {}",
            paradas - antes,
            paradas,
            SIN_PAUSA.load(Ordering::Relaxed)
        );
    }
    let quitados = QUITADOS.load(Ordering::Relaxed);
    let antes = QUITADOS_INFORMADOS.swap(quitados, Ordering::Relaxed);
    if quitados > antes {
        crate::aviso!(
            "depurador: {} punto(s) de software se dispararon dentro de la propia parada (en el código del depurador o de lo que usa) y se quitaron",
            quitados - antes
        );
    }
}

/// Detiene la máquina en esta CPU con un `int3` propio.
fn pedir_parada(codigo: u8) {
    PEDIDA.actual().store(codigo, Ordering::Release);
    // SEGURIDAD: `int3` entra al manejador de #BP del núcleo, que reconoce la
    // marca de arriba, atiende la parada y vuelve a la instrucción siguiente.
    unsafe { asm!("int3") };
}

// --- Registros de depuración de cada CPU --------------------------------------------------

/// Carga en esta CPU los puntos de hardware del núcleo (salvo que el huésped
/// del hilo actual tenga los suyos).
fn recargar_esta_cpu() {
    if PRESTADOS.actual().load(Ordering::Acquire) {
        return;
    }
    let (direcciones, dr7) = puntos::registros_hardware();
    puntos::escribir_dr7(puntos::DR7_LIMPIO);
    puntos::escribir_direcciones(&direcciones);
    puntos::limpiar_dr6();
    puntos::escribir_dr7(dr7);
}

/// El huésped del hilo actual carga sus propios registros de depuración: los
/// puntos de hardware del núcleo quedan suspendidos en esta CPU mientras
/// corre su código.
pub fn prestar_registros() {
    PRESTADOS.actual().store(true, Ordering::Release);
}

/// El huésped soltó los registros de depuración: vuelven los del núcleo.
pub fn devolver_registros() {
    PRESTADOS.actual().store(false, Ordering::Release);
    if activo() {
        recargar_esta_cpu();
    }
}

// --- Excepciones ---------------------------------------------------------------------------

/// #DB y #BP. Devuelve `true` si el depurador reconoció la excepción y la
/// atendió (el núcleo sigue); `false` si no es suya y debe tratarse como
/// siempre. De modo usuario solo atiende un paso del depurador que terminó
/// en modo usuario (el paso de una instrucción que sale a un programa).
pub fn excepcion(marco: &mut MarcoInterrupcion) -> bool {
    let yo = match percpu::id_para_candado() {
        u32::MAX => return false,
        indice => indice as usize,
    };
    if marco.es_usuario() {
        return marco.vector == VECTOR_DB && terminar_paso(yo, marco, puntos::leer_dr6());
    }
    match marco.vector {
        VECTOR_BP => excepcion_bp(yo, marco),
        VECTOR_DB => excepcion_db(yo, marco),
        _ => false,
    }
}

fn excepcion_bp(yo: usize, marco: &mut MarcoInterrupcion) -> bool {
    let direccion = marco.rip.wrapping_sub(1);
    if prueba::atender_bp(yo, direccion, marco) {
        return true;
    }
    if let Some(i) = puntos::software_en(direccion) {
        crate::cpu::pila_sombra::cambiar_rip_de_marco(marco, direccion);
        if SESION.load(Ordering::Acquire) == yo || !activo() {
            // Dentro de la propia parada: el punto está en código que usa el
            // depurador. Se quita y se sigue.
            puntos::quitar_software(i);
            QUITADOS.fetch_add(1, Ordering::Relaxed);
            return true;
        }
        parar(yo, marco, Razon::Software(i));
        return true;
    }
    let pedida = PEDIDA.0[yo].swap(0, Ordering::AcqRel);
    if !activo() {
        return false;
    }
    match pedida {
        PEDIDA_SERIE => parar(yo, marco, Razon::PedidaPorSerie),
        PEDIDA_ARRANQUE => parar(yo, marco, Razon::Arranque),
        _ => {
            let mut byte = [0u8; 1];
            if crate::fallos::leer_memoria_nucleo(direccion, &mut byte) == 1 && byte[0] != puntos::INT3 {
                // El `int3` ya no está: era un punto que se quitó mientras
                // esta CPU entraba aquí. Se vuelve a ejecutar la instrucción
                // original.
                crate::cpu::pila_sombra::cambiar_rip_de_marco(marco, direccion);
                return true;
            }
            if SESION.load(Ordering::Acquire) == yo {
                return false;
            }
            parar(yo, marco, Razon::Int3);
        }
    }
    true
}

fn excepcion_db(yo: usize, marco: &mut MarcoInterrupcion) -> bool {
    let dr6 = puntos::leer_dr6();
    if prueba::atender_db(yo, dr6, marco) {
        puntos::limpiar_dr6();
        return true;
    }
    if terminar_paso(yo, marco, dr6) {
        return true;
    }
    if !activo() {
        return false;
    }
    let disparados = dr6 & 0xF & puntos::hardware_activos();
    if disparados == 0 {
        return false;
    }
    puntos::limpiar_dr6();
    // RF: al volver no se repite un punto de ejecución en la misma instrucción.
    marco.rflags |= rflags::RF;
    if SESION.load(Ordering::Acquire) == yo {
        return true;
    }
    parar(yo, marco, Razon::Hardware(disparados.trailing_zeros() as usize, dr6));
    true
}

/// Si esta CPU tenía un paso del depurador y el #DB es ese paso, lo termina.
fn terminar_paso(yo: usize, marco: &mut MarcoInterrupcion, dr6: u64) -> bool {
    let paso = &PASOS.0[yo];
    if dr6 & puntos::DR6_PASO == 0 || paso.luego.load(Ordering::Acquire) == LUEGO_NADA {
        return false;
    }
    puntos::limpiar_dr6();
    let luego = paso.luego.swap(LUEGO_NADA, Ordering::AcqRel);
    let reinsertar = paso.reinsertar.swap(0, Ordering::AcqRel);
    if reinsertar != 0 {
        puntos::rearmar_en(reinsertar);
    }
    let banderas = paso.banderas.load(Ordering::Relaxed);
    marco.rflags = (marco.rflags & !(rflags::TF | rflags::IF)) | (banderas & (rflags::TF | rflags::IF));
    match luego {
        LUEGO_DETENER if !marco.es_usuario() => parar(yo, marco, Razon::Paso),
        _ => terminar_parada(yo, marco),
    }
    true
}

// --- La parada -------------------------------------------------------------------------------

/// Salida de una parada: la consola si se pudo tomar (pantalla y, salvo con
/// gdb, el serie); si no, solo el serie crudo.
pub(crate) struct Salida {
    consola: Option<ConsolaDepurador>,
}

impl Salida {
    /// Texto solo para la pantalla (en modo gdb el serie es del protocolo).
    pub(crate) fn pantalla(&mut self, texto: &str) {
        if let Some(consola) = self.consola.as_mut() {
            consola.escribir_pantalla(texto);
        }
    }

    /// Formato solo para la pantalla.
    pub(crate) fn pantalla_fmt(&mut self, argumentos: fmt::Arguments<'_>) {
        if let Some(consola) = self.consola.as_mut() {
            let mut solo_pantalla = SoloPantalla(consola);
            let _ = solo_pantalla.write_fmt(argumentos);
        }
    }
}

struct SoloPantalla<'a>(&'a mut ConsolaDepurador);

impl Write for SoloPantalla<'_> {
    fn write_str(&mut self, texto: &str) -> fmt::Result {
        self.0.escribir_pantalla(texto);
        Ok(())
    }
}

impl Write for Salida {
    fn write_str(&mut self, texto: &str) -> fmt::Result {
        match self.consola.as_mut() {
            Some(consola) => consola.write_str(texto),
            None => {
                for trozo in texto.split_inclusive('\n') {
                    match trozo.strip_suffix('\n') {
                        Some(linea) => {
                            consola::serie_enviar_crudo(linea.as_bytes());
                            consola::serie_enviar_crudo(b"\r\n");
                        }
                        None => consola::serie_enviar_crudo(trozo.as_bytes()),
                    }
                }
                Ok(())
            }
        }
    }
}

/// Detiene la máquina en esta CPU y atiende la parada. Vuelve cuando hay que
/// seguir o dar un paso (el marco queda listo para eso).
fn parar(yo: usize, marco: &mut MarcoInterrupcion, razon: Razon) {
    let primera = SESION.load(Ordering::Acquire) != yo;
    if primera {
        // Otra CPU puede tener la parada: esta queda en su pausa (la NMI
        // entra aquí también) y toma la siguiente.
        while SESION.compare_exchange(NINGUNA, yo, Ordering::AcqRel, Ordering::Acquire).is_err() {
            registros::pausa();
        }
        // Ningún punto de hardware dispara mientras se atiende la parada.
        puntos::escribir_dr7(puntos::DR7_LIMPIO);
    }
    let consola = consola::tomar_para_depurador(if primera { ESPERA_CONSOLA_NS } else { 0 });
    if primera {
        SIN_PAUSA.store(ipi::pausar_las_demas(), Ordering::Relaxed);
        PARADAS.fetch_add(1, Ordering::Relaxed);
    }
    MARCOS.0[yo].store(marco as *mut MarcoInterrupcion, Ordering::Release);
    let mut salida = Salida { consola };
    let mut accion = atender(marco, razon, &mut salida);
    if accion == Accion::CambiarAGdb {
        if consola::serie_presente() {
            consola::reservar_serie(true);
        }
        MODO.store(modo_depurador::GDB, Ordering::Release);
        accion = atender(marco, razon, &mut salida);
    }
    drop(salida);
    match accion {
        Accion::Paso => preparar_paso(yo, marco, LUEGO_DETENER),
        _ if puntos::software_en(marco.rip).is_some() => preparar_paso(yo, marco, LUEGO_SEGUIR),
        _ => terminar_parada(yo, marco),
    }
}

fn atender(marco: &mut MarcoInterrupcion, razon: Razon, salida: &mut Salida) -> Accion {
    match modo() {
        modo_depurador::GDB => gdb::atender(marco, razon, salida),
        _ => monitor::atender(marco, razon, salida),
    }
}

/// Prepara un paso de una instrucción con las demás CPU en pausa: sin
/// interrupciones (su manejador podría esperar un candado de una CPU en
/// pausa) y, si en `rip` hay un `int3` del depurador, con el byte original.
fn preparar_paso(yo: usize, marco: &mut MarcoInterrupcion, luego: u8) {
    let paso = &PASOS.0[yo];
    paso.banderas.store(marco.rflags & (rflags::TF | rflags::IF), Ordering::Relaxed);
    if let Some(i) = puntos::software_en(marco.rip) {
        puntos::desarmar(i);
        paso.reinsertar.store(marco.rip, Ordering::Release);
    }
    marco.rflags = (marco.rflags | rflags::TF | rflags::RF) & !rflags::IF;
    paso.luego.store(luego, Ordering::Release);
}

/// Termina la parada: las demás CPU siguen y esta recarga sus puntos.
fn terminar_parada(yo: usize, marco: &mut MarcoInterrupcion) {
    marco.rflags |= rflags::RF;
    MARCOS.0[yo].store(core::ptr::null_mut(), Ordering::Release);
    crate::sinc::contar_parada();
    crate::fallos::vigilante::tras_parada();
    ipi::reanudar_las_demas();
    recargar_esta_cpu();
    SESION.store(NINGUNA, Ordering::Release);
}

/// NMI de pausa: la CPU gira aquí, con su marco a la vista del depurador,
/// hasta que termine la parada. Lo llama `fallos::nmi`.
pub fn en_pausa(marco: &mut MarcoInterrupcion) {
    let yo = percpu::indice();
    MARCOS.0[yo].store(marco as *mut MarcoInterrupcion, Ordering::Release);
    ipi::marcar_en_pausa(true);
    while ipi::pausa_activa() {
        if ipi::parada_solicitada() {
            // Un fallo del núcleo en la CPU de la parada: esta se detiene
            // como las demás (su NMI de parada no entraría: ya está en una).
            crate::fallos::registrar_parada(marco);
            ipi::detener_esta_cpu();
        }
        registros::pausa();
    }
    ipi::marcar_en_pausa(false);
    MARCOS.0[yo].store(core::ptr::null_mut(), Ordering::Release);
    if activo() {
        recargar_esta_cpu();
    }
}

/// Marco de la CPU `cpu` si está detenida (la de la parada o una en pausa).
/// Solo dentro de una parada, desde la CPU que la tiene.
fn marco_de(cpu: usize) -> Option<&'static MarcoInterrupcion> {
    let puntero = MARCOS.de(cpu)?.load(Ordering::Acquire);
    // SEGURIDAD: el puntero es el marco de una excepción o NMI de esa CPU,
    // que sigue en su pila mientras la CPU esté en pausa o en la parada; la
    // CPU que pregunta tiene la parada, así que ninguna sale de la pausa
    // mientras se usa la referencia.
    unsafe { puntero.as_ref() }
}

/// Estado de las CPU para mostrar.
fn escribir_cpus(w: &mut dyn Write, yo: usize) -> fmt::Result {
    for cpu in 0..percpu::cantidad() {
        let Some(datos) = percpu::de(cpu) else {
            continue;
        };
        let estado = if cpu == yo {
            "con la parada"
        } else if ipi::esta_en_pausa(cpu) {
            "en pausa"
        } else if datos.en_linea() {
            "corriendo (no llegó a la pausa)"
        } else {
            "fuera de línea"
        };
        write!(w, "  CPU {cpu:>3}: {estado}")?;
        if let Some(marco) = marco_de(cpu) {
            write!(w, " en {:#018x} ", marco.rip)?;
            if marco.es_usuario() {
                w.write_str("(modo usuario)")?;
            } else {
                crate::fallos::simbolos::escribir_simbolo(w, marco.rip)?;
            }
        }
        writeln!(w)?;
    }
    Ok(())
}

/// Espera `ns` medidos con el TSC (0 = nada). Sin interrupciones ni reloj.
fn esperar_tsc(ns: u64) {
    if ns == 0 {
        return;
    }
    let limite = match reloj::frecuencia_tsc() {
        0 => ns.saturating_mul(3),
        _ => reloj::ns_a_tsc(ns),
    };
    let inicio = registros::leer_tsc();
    while registros::leer_tsc().wrapping_sub(inicio) < limite {
        registros::pausa();
    }
}

/// Plazo medido con el TSC; `None` = sin límite.
struct Plazo {
    inicio: u64,
    limite: Option<u64>,
}

impl Plazo {
    fn nuevo(ns: u64) -> Plazo {
        let limite = match (ns, reloj::frecuencia_tsc()) {
            (0, _) => None,
            (ns, 0) => Some(ns.saturating_mul(3)),
            (ns, _) => Some(reloj::ns_a_tsc(ns)),
        };
        Plazo { inicio: registros::leer_tsc(), limite }
    }

    fn sin_limite() -> Plazo {
        Plazo { inicio: 0, limite: None }
    }

    fn vencido(&self) -> bool {
        self.limite.is_some_and(|limite| registros::leer_tsc().wrapping_sub(self.inicio) > limite)
    }
}
