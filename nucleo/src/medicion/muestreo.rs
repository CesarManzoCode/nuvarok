//! Grabación de mediciones: en qué función está
//! cada CPU y cómo rinde el procesador ahí, dónde duerme cada hilo y cuánto, qué
//! candados se disputan, cuánto tardan llamadas, fallos de página e
//! interrupciones, y lo que anotan los programas. Apagada, cada punto cuesta una
//! lectura atómica.
//!
//! Se enciende y se apaga con la máquina andando (`encender`, `apagar`), o corre
//! desde el arranque con las opciones `medir` o `seguir_midiendo`. Cada encendido es
//! una grabación con su número, que los programas ven en la página de tiempo. Al
//! apagarla lo grabado se puede seguir sacando hasta `soltar`.
//!
//! Cada CPU tiene un anillo de registros de `comun::medicion::BYTES_REGISTRO`
//! bytes que solo ella escribe, con interrupciones apagadas, y un solo lector
//! vacía (`leer`). Lleno, lo nuevo se pierde y se cuenta: lo ya escrito nunca se
//! pisa.
//!
//! Un temporizador por CPU marca cada `PERIODO_NS` que toca una muestra, y la
//! interrupción que lo atendió la toma del marco interrumpido. Lo que el núcleo
//! corre con interrupciones apagadas aparece en el punto donde las vuelve a
//! encender. Las CPU sin nada que hacer no dan muestras. Los contadores del
//! procesador (`pmu`) quedan tomados y cada muestra lleva lo contado desde la
//! anterior de su CPU.
//!
//! La cadena sale de los punteros de marco. La del programa se lee por las tablas
//! de páginas y el mapa directo: nunca provoca un fallo de página, así que sirve
//! dentro de una interrupción.

use alloc::alloc::{Layout, alloc_zeroed, dealloc};
use alloc::vec::Vec;
use core::arch::asm;
use core::mem::size_of;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicBool, AtomicI64, AtomicPtr, AtomicU32, AtomicU64, Ordering};

use comun::arranque::InfoArranque;
use comun::llamadas::Error;
use comun::medicion::{BYTES_REGISTRO, CABECERA, MAX_CADENA, MAX_NOTA, Meta, PALABRAS, Procesador, clase, cuenta, modo};

use super::{pmu, traza};

use crate::cpu::MarcoInterrupcion;
use crate::cpu::gdt::SELECTOR_CODIGO_USUARIO;
use crate::cpu::percpu::{self, MAX_CPUS, PorCpu};
use crate::cpu::{ipi, registros};
use crate::cpu::usuario::rango_de_usuario;
use crate::fallos::es_texto_nucleo;
use crate::memoria::{self, DirFisica, DirVirtual, paginas};
use crate::reloj::{self, Temporizador, pagina_tiempo};
use crate::tareas::{self, Hilo, Proceso};

const PERIODO_NS: i64 = comun::medicion::PERIODO_NS as i64;
/// Las esperas más cortas no se graban.
const ESPERA_MINIMA_NS: u64 = 50_000;
/// Las vueltas más cortas por un candado se cuentan, pero no se graban.
const GIRO_MINIMO_NS: u64 = 1_000;
/// Registros de cada anillo.
const REGISTROS: usize = 8192;
/// Direcciones del núcleo que se guardan como mucho; el resto es del programa.
const MAX_NUCLEO: usize = 12;
/// Bytes que entrega como mucho una lectura.
pub const MAX_LECTURA: usize = 256 * 1024;

const PAGINA: u64 = 4096;
const MASCARA_RAIZ: u64 = 0x000f_ffff_ffff_f000;

type Registro = [AtomicU64; PALABRAS];
/// Veces y ciclos de cada lugar de `comun::medicion::cuenta`.
type Cuentas = [[AtomicU64; 2]; cuenta::TOTAL];

#[repr(align(64))]
struct Anillo {
    base: AtomicPtr<Registro>,
    cuentas: AtomicPtr<Cuentas>,
    /// El próximo que se escribe (solo la CPU dueña).
    cabeza: AtomicU64,
    /// El próximo que se lee (solo el lector).
    cola: AtomicU64,
    perdidos: AtomicU64,
    leyendo: AtomicBool,
    toca: AtomicBool,
    proxima: AtomicI64,
    /// Los contadores del procesador en la muestra anterior.
    contado: [AtomicU64; 5],
}

impl Anillo {
    const NUEVO: Anillo = Anillo {
        base: AtomicPtr::new(null_mut()),
        cuentas: AtomicPtr::new(null_mut()),
        cabeza: AtomicU64::new(0),
        cola: AtomicU64::new(0),
        perdidos: AtomicU64::new(0),
        leyendo: AtomicBool::new(false),
        toca: AtomicBool::new(false),
        proxima: AtomicI64::new(0),
        contado: [const { AtomicU64::new(0) }; 5],
    };

    fn registro(&self, numero: u64) -> Option<&Registro> {
        let base = self.base.load(Ordering::Acquire);
        if base.is_null() {
            return None;
        }
        // SEGURIDAD: `base` apunta a `REGISTROS` registros que empezaron en cero (los
        // pone `reservar`) y el índice es menor; son atómicos. `soltar` no los libera
        // mientras alguien los usa: quien escribe corre sin interrupciones y quien lee
        // tiene `leyendo`.
        Some(unsafe { &*base.add((numero % REGISTROS as u64) as usize) })
    }

    fn cuentas(&self) -> Option<&Cuentas> {
        // SEGURIDAD: nulo, o un `Cuentas` en cero que nunca se libera.
        unsafe { self.cuentas.load(Ordering::Acquire).as_ref() }
    }
}

static ACTIVA: AtomicBool = AtomicBool::new(false);
/// El número de la última grabación.
static SESION: AtomicU32 = AtomicU32::new(0);
/// Alguien la está encendiendo, apagando o soltando.
static CAMBIANDO: AtomicBool = AtomicBool::new(false);
static ANILLOS: PorCpu<Anillo> = PorCpu([const { Anillo::NUEVO }; MAX_CPUS]);
static TEMPORIZADORES: PorCpu<Temporizador> = PorCpu([const { Temporizador::new() }; MAX_CPUS]);
static BASE_NUCLEO: AtomicU64 = AtomicU64::new(0);

/// Si se está grabando.
#[inline(always)]
pub fn activa() -> bool {
    ACTIVA.load(Ordering::Relaxed)
}

/// Lee las opciones `medir` y `seguir_midiendo` (la que agrega el cargador si la
/// máquina se apagó midiendo).
pub fn iniciar(info: &InfoArranque) {
    BASE_NUCLEO.store(info.nucleo_virtual, Ordering::Relaxed);
    if crate::opciones::bandera("medir") || crate::opciones::bandera("seguir_midiendo") {
        pmu::tomar();
        anunciar();
    }
}

/// Empieza una grabación: desde aquí todos los puntos graban.
fn anunciar() -> u32 {
    // Nunca 0, que es «apagada».
    let sesion = SESION.load(Ordering::Relaxed).wrapping_add(1).max(1);
    SESION.store(sesion, Ordering::Relaxed);
    // El de la grabación anterior no cuenta para esta.
    LATIDO.store(0, Ordering::Relaxed);
    ACTIVA.store(true, Ordering::Release);
    traza::al_medir(true);
    pagina_tiempo::publicar_medicion(sesion);
    sesion
}

fn en_cero<T>(cuantos: usize) -> *mut T {
    let Ok(disposicion) = Layout::array::<T>(cuantos) else { return null_mut() };
    // SEGURIDAD: solo se usa con `Registro` y `Cuentas`, que no miden cero y
    // para los que los ceros valen; nulo si no hay memoria, y se comprueba.
    unsafe { alloc_zeroed(disposicion) }.cast()
}

/// Deja listo y vacío el anillo de una CPU que no está grabando.
fn reservar(anillo: &Anillo) -> Result<(), Error> {
    if anillo.cuentas.load(Ordering::Relaxed).is_null() {
        let cuentas = en_cero::<Cuentas>(1);
        if cuentas.is_null() {
            return Err(Error::SinMemoria);
        }
        anillo.cuentas.store(cuentas, Ordering::Release);
    }
    if anillo.base.load(Ordering::Relaxed).is_null() {
        let base = en_cero::<Registro>(REGISTROS);
        if base.is_null() {
            return Err(Error::SinMemoria);
        }
        anillo.base.store(base, Ordering::Release);
    }
    if anillo.leyendo.swap(true, Ordering::Acquire) {
        return Err(Error::Ocupado);
    }
    anillo.cola.store(anillo.cabeza.load(Ordering::Acquire), Ordering::Release);
    anillo.perdidos.store(0, Ordering::Relaxed);
    anillo.leyendo.store(false, Ordering::Release);
    for celda in anillo.cuentas().into_iter().flatten().flatten() {
        celda.store(0, Ordering::Relaxed);
    }
    Ok(())
}

/// Al arrancar: si ya se graba, prepara la CPU que ejecuta.
pub fn iniciar_cpu() {
    if !activa() {
        return;
    }
    let cpu = percpu::indice();
    if let Err(e) = reservar(&ANILLOS.0[cpu]) {
        crate::aviso!("medicion: no se graba la CPU {}: {}", cpu, e.nombre());
        return;
    }
    if cpu == 0 {
        programa(0, "nucleo", BASE_NUCLEO.load(Ordering::Relaxed));
    }
    empezar_cpu(0);
}

/// Pone a medir la CPU que ejecuta. Con interrupciones apagadas.
fn empezar_cpu(_: usize) {
    let cpu = percpu::indice();
    let anillo = &ANILLOS.0[cpu];
    pmu::tomar_cpu();
    for (antes, valor) in anillo.contado.iter().zip(pmu::leer_cpu()) {
        antes.store(valor, Ordering::Relaxed);
    }
    anillo.toca.store(false, Ordering::Relaxed);
    // Repartidas en el periodo, para que no interrumpan todas a la vez.
    let primera = reloj::monotonico() + PERIODO_NS + PERIODO_NS * (cpu as i64 % 16) / 16;
    anillo.proxima.store(primera, Ordering::Relaxed);
    TEMPORIZADORES.0[cpu].armar(primera, 0, tic, cpu);
}

fn parar_cpu(_: usize) {
    TEMPORIZADORES.0[percpu::indice()].cancelar();
    pmu::soltar_cpu();
}

/// Corre `f` si nadie más está cambiando la grabación.
fn cambiar(f: impl FnOnce() -> Result<u32, Error>) -> Result<u32, Error> {
    if CAMBIANDO.swap(true, Ordering::Acquire) {
        return Err(Error::Ocupado);
    }
    let r = f();
    CAMBIANDO.store(false, Ordering::Release);
    r
}

/// Empieza a grabar en todas las CPU. Devuelve el número de la grabación.
pub fn encender() -> Result<u32, Error> {
    cambiar(|| {
        if activa() {
            return Ok(SESION.load(Ordering::Relaxed));
        }
        for cpu in 0..percpu::cantidad() {
            reservar(&ANILLOS.0[cpu])?;
        }
        // Antes de empezar: sin memoria para la lista no se queda a medias.
        let vivos = tareas::grupo_raiz().procesos_de_todo()?;
        pmu::tomar();
        let sesion = anunciar();
        ipi::llamar_en_todas(empezar_cpu, 0, true);
        programa(0, "nucleo", BASE_NUCLEO.load(Ordering::Relaxed));
        for p in vivos {
            decir_programa(&p);
        }
        // Los que nacieron entre la lista y el anuncio.
        for p in tareas::grupo_raiz().procesos_de_todo().unwrap_or_default() {
            decir_programa(&p);
        }
        Ok(sesion)
    })
}

fn decir_programa(p: &Proceso) {
    let base = p.simbolos().lock().as_ref().map(|s| s.base);
    if let Some(base) = base.filter(|_| !p.es_del_nucleo()) {
        programa(p.id(), p.nombre(), base);
    }
}

/// Deja de grabar. Lo que haya en los anillos se queda ahí.
pub fn apagar() -> Result<u32, Error> {
    cambiar(|| {
        if activa() {
            pagina_tiempo::publicar_medicion(0);
            ACTIVA.store(false, Ordering::Release);
            traza::al_medir(false);
            // Al volver, ninguna CPU sigue escribiendo un registro.
            ipi::llamar_en_todas(parar_cpu, 0, true);
            pmu::soltar();
        }
        Ok(0)
    })
}

/// Apagada, devuelve la memoria de los anillos con lo que tengan.
pub fn soltar() -> Result<u32, Error> {
    cambiar(|| {
        if activa() {
            return Err(Error::EstadoIncorrecto);
        }
        let disposicion = Layout::array::<Registro>(REGISTROS).map_err(|_| Error::Interno)?;
        for cpu in 0..percpu::cantidad() {
            let anillo = &ANILLOS.0[cpu];
            if anillo.leyendo.swap(true, Ordering::Acquire) {
                return Err(Error::Ocupado);
            }
            let base = anillo.base.swap(null_mut(), Ordering::AcqRel);
            // Una nota pudo pasar la pregunta antes de que se apagara: se escribe sin
            // interrupciones, así que cuando todas contestan ya terminó.
            ipi::llamar_en_todas(|_| {}, 0, true);
            if !base.is_null() {
                // SEGURIDAD: es la reserva de `reservar`, con su disposición; ya no
                // está publicada y nadie la lee (`leyendo`) ni la escribe.
                unsafe { dealloc(base.cast(), disposicion) };
            }
            anillo.leyendo.store(false, Ordering::Release);
        }
        Ok(0)
    })
}

/// Lo que se espera un latido. Un disco ocupado tarda segundos; nunca tanto.
const SIN_GUARDAR_NS: i64 = 40_000_000_000;
/// Con más que esto entre dos miradas la máquina estuvo dormida.
const DORMIDA_NS: i64 = 5_000_000_000;
/// Cuándo se guardó lo último (0 = no se espera nada) y cuándo se miró.
static LATIDO: AtomicI64 = AtomicI64::new(0);
static MIRADO: AtomicI64 = AtomicI64::new(0);

/// Quien graba guardó algo en el disco, o avisa de que no lo hará por ahora.
pub fn latido(hay: bool) -> u32 {
    LATIDO.store(if hay { reloj::monotonico().max(1) } else { 0 }, Ordering::Relaxed);
    if activa() { SESION.load(Ordering::Relaxed) } else { 0 }
}

/// Lo llama el vigilante cada segundo, en cada CPU. Hilos que se esperan entre sí dejan
/// las CPU descansando, así que ninguna otra vigilancia lo nota.
pub fn revisar_latido() {
    let ahora = reloj::monotonico();
    let antes = MIRADO.swap(ahora, Ordering::Relaxed);
    let ultimo = LATIDO.load(Ordering::Relaxed);
    if ultimo == 0 || !activa() {
        return;
    }
    if ahora - antes > DORMIDA_NS {
        LATIDO.store(ahora, Ordering::Relaxed);
    } else if ahora - ultimo > SIN_GUARDAR_NS {
        panic!("medicion: hace {} s que no se puede guardar nada en el disco: la máquina está parada y los hilos se esperan entre sí", (ahora - ultimo) / 1_000_000_000);
    }
}

/// Dónde está en el programa un hilo que no corre: entrega su `rip` al entrar al núcleo y
/// las direcciones de quien lo llamó. Solo con las demás CPU detenidas.
pub fn cadena_de_programa(h: &Hilo, maximo: usize, f: &mut dyn FnMut(u64)) {
    if h.es_del_nucleo() {
        return;
    }
    let donde = h.pila_nucleo().tope().0 - size_of::<MarcoInterrupcion>() as u64;
    // SEGURIDAD: como en `seguir_entrada`: la pila del núcleo de un hilo vivo está mapeada
    // y lo que haya se comprueba antes de usarlo.
    let marco = unsafe { &*(donde as *const MarcoInterrupcion) };
    if marco.cs != u64::from(SELECTOR_CODIGO_USUARIO) || !rango_de_usuario(marco.rip, 1) {
        return;
    }
    f(marco.rip);
    let mut lector = Lector { raiz: h.proceso().espacio().raiz(), pagina: u64::MAX, directa: 0 };
    let (mut rbp, mut minimo) = (marco.rbp, marco.rsp);
    for _ in 1..maximo {
        if rbp < minimo {
            return;
        }
        let (Some(siguiente), Some(retorno)) = (lector.palabra(rbp), lector.palabra(rbp.wrapping_add(8))) else { return };
        if !rango_de_usuario(retorno, 1) {
            return;
        }
        f(retorno);
        minimo = rbp + 16;
        rbp = siguiente;
    }
}

fn tic(cpu: usize) {
    if !activa() {
        return;
    }
    let anillo = &ANILLOS.0[cpu];
    anillo.toca.store(true, Ordering::Relaxed);
    let ahora = reloj::monotonico();
    let mut proxima = anillo.proxima.load(Ordering::Relaxed) + PERIODO_NS;
    if proxima <= ahora {
        proxima = ahora + PERIODO_NS;
    }
    anillo.proxima.store(proxima, Ordering::Relaxed);
    TEMPORIZADORES.0[cpu].armar(proxima, 0, tic, cpu);
}

/// Con interrupciones apagadas: escribe un registro en el anillo de esta CPU.
fn escribir(meta: Meta, proceso: u64, hilo: u64, valor: u64, resto: &[u64]) {
    let anillo = ANILLOS.actual();
    let cabeza = anillo.cabeza.load(Ordering::Relaxed);
    let Some(registro) = anillo.registro(cabeza) else { return };
    if cabeza - anillo.cola.load(Ordering::Acquire) >= REGISTROS as u64 {
        anillo.perdidos.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let meta = Meta { cpu: percpu::indice() as u16, ..meta };
    let cabecera = [reloj::monotonico() as u64, meta.palabra(), proceso, hilo, valor];
    for (celda, palabra) in registro.iter().zip(cabecera.iter().chain(resto)) {
        celda.store(*palabra, Ordering::Relaxed);
    }
    anillo.cabeza.store(cabeza + 1, Ordering::Release);
}

fn escribir_bytes(meta: Meta, proceso: u64, hilo: u64, valor: u64, bytes: &[u8]) {
    let bytes = &bytes[..bytes.len().min(MAX_NOTA)];
    let mut palabras = [0u64; MAX_CADENA];
    for (palabra, trozo) in palabras.iter_mut().zip(bytes.chunks(8)) {
        let mut ocho = [0u8; 8];
        ocho[..trozo.len()].copy_from_slice(trozo);
        *palabra = u64::from_le_bytes(ocho);
    }
    let meta = Meta { largo: bytes.len() as u16, ..meta };
    registros::sin_interrupciones(|| escribir(meta, proceso, hilo, valor, &palabras[..bytes.len().div_ceil(8)]));
}

/// Una nota de un programa.
pub fn nota(proceso: u64, clave: u32, valor: u64, bytes: &[u8]) {
    escribir_bytes(Meta { clase: clase::NOTA, ..Meta::default() }, proceso, u64::from(clave), valor, bytes);
}

/// Dónde quedó cargado un programa.
pub fn programa(proceso: u64, nombre: &str, base: u64) {
    if activa() {
        escribir_bytes(Meta { clase: clase::PROGRAMA, ..Meta::default() }, proceso, 0, base, nombre.as_bytes());
    }
}

/// Un proceso terminó: después de esto no hay más registros suyos que los que ya
/// estén en otra CPU.
pub fn termino(proceso: u64) {
    if activa() {
        escribir_bytes(Meta { clase: clase::FIN, ..Meta::default() }, proceso, 0, 0, &[]);
    }
}

// --- Cadenas ------------------------------------------------------------------------

struct Cadena {
    direcciones: [u64; MAX_CADENA],
    nucleo: usize,
    usuario: usize,
}

impl Cadena {
    const VACIA: Cadena = Cadena { direcciones: [0; MAX_CADENA], nucleo: 0, usuario: 0 };

    fn total(&self) -> usize {
        self.nucleo + self.usuario
    }

    fn poner_nucleo(&mut self, direccion: u64) {
        self.direcciones[self.nucleo] = direccion;
        self.nucleo += 1;
    }

    fn poner_usuario(&mut self, direccion: u64) {
        self.direcciones[self.total()] = direccion;
        self.usuario += 1;
    }

    /// Los marcos del núcleo en la pila de `h`, que es el hilo actual.
    fn seguir_nucleo(&mut self, h: &Hilo, mut rbp: u64) {
        let pila = h.pila_nucleo();
        let (mut minimo, fin) = (pila.base().0, pila.tope().0);
        while self.nucleo < MAX_NUCLEO {
            if rbp & 7 != 0 || rbp < minimo || rbp > fin - 16 {
                return;
            }
            // SEGURIDAD: las dos palabras están dentro de la pila del núcleo del
            // hilo actual, que está mapeada entera; se leen como vengan.
            let (siguiente, retorno) = unsafe { ((rbp as *const u64).read_volatile(), ((rbp + 8) as *const u64).read_volatile()) };
            if !es_texto_nucleo(retorno) {
                return;
            }
            self.poner_nucleo(retorno);
            minimo = rbp + 16;
            rbp = siguiente;
        }
    }

    /// Los marcos del programa desde los registros con que entró al núcleo.
    fn seguir_usuario(&mut self, h: &Hilo, marco: &MarcoInterrupcion) {
        self.poner_usuario(marco.rip);
        if h.huesped().en_huesped() {
            // Un programa ajeno no tiene por qué llevar punteros de marco.
            return;
        }
        let mut lector = Lector { raiz: DirFisica(registros::leer_cr3() & MASCARA_RAIZ), pagina: u64::MAX, directa: 0 };
        let (mut rbp, mut minimo) = (marco.rbp, marco.rsp);
        while self.total() < MAX_CADENA && rbp >= minimo {
            let (Some(siguiente), Some(retorno)) = (lector.palabra(rbp), lector.palabra(rbp.wrapping_add(8))) else { return };
            if !rango_de_usuario(retorno, 1) {
                return;
            }
            self.poner_usuario(retorno);
            minimo = rbp + 16;
            rbp = siguiente;
        }
    }

    /// Lo que corría el programa cuando `h` entró al núcleo: su marco está
    /// arriba de la pila del núcleo.
    fn seguir_entrada(&mut self, h: &Hilo) {
        if h.es_del_nucleo() {
            return;
        }
        let donde = h.pila_nucleo().tope().0 - size_of::<MarcoInterrupcion>() as u64;
        // SEGURIDAD: es la pila del hilo actual, mapeada; el marco solo lleva
        // enteros. Un hilo que todavía no fue al programa no tiene marco ahí, y
        // lo que haya no pasa la comprobación.
        let marco = unsafe { &*(donde as *const MarcoInterrupcion) };
        if marco.cs == u64::from(SELECTOR_CODIGO_USUARIO) && marco.rflags & 2 != 0 && rango_de_usuario(marco.rip, 1) {
            self.seguir_usuario(h, marco);
        }
    }

    fn guardar(&self, clase: u8, modo: u8, h: &Hilo, hilo: u64, valor: u64) {
        let meta = Meta { clase, modo, nucleo: self.nucleo as u8, usuario: self.usuario as u8, ..Meta::default() };
        let proceso = if h.es_del_nucleo() { 0 } else { h.proceso().id() };
        escribir(meta, proceso, hilo, valor, &self.direcciones[..self.total()]);
    }
}

/// Lee memoria del programa sin tocarla por su dirección. Recuerda la última
/// página: los marcos seguidos suelen estar en la misma.
struct Lector {
    raiz: DirFisica,
    pagina: u64,
    directa: u64,
}

impl Lector {
    fn palabra(&mut self, direccion: u64) -> Option<u64> {
        if direccion & 7 != 0 || !rango_de_usuario(direccion, 8) {
            return None;
        }
        let pagina = direccion & !(PAGINA - 1);
        if pagina != self.pagina {
            // Las tablas del espacio cargado no se liberan mientras esta CPU tenga
            // las interrupciones apagadas: antes hay que vaciarle el TLB.
            let (fisica, ..) = paginas::traducir_en(self.raiz, DirVirtual(pagina))?;
            if !memoria::esta_en_mapa_directo(fisica, PAGINA) {
                return None;
            }
            self.directa = memoria::fisica_a_virtual(fisica) as u64;
            self.pagina = pagina;
        }
        // SEGURIDAD: RAM del mapa directo, alineada y dentro de la página; otro
        // hilo la puede estar cambiando y se lee como venga.
        Some(unsafe { ((self.directa + (direccion - pagina)) as *const u64).read_volatile() })
    }
}

// --- Puntos -------------------------------------------------------------------------

/// Después de atender los temporizadores: si toca, toma la muestra.
#[inline(always)]
pub fn al_interrumpir(marco: &MarcoInterrupcion) {
    if activa() {
        muestrear(marco);
    }
}

#[inline(never)]
fn muestrear(marco: &MarcoInterrupcion) {
    let anillo = ANILLOS.actual();
    if !anillo.toca.swap(false, Ordering::Relaxed) {
        return;
    }
    traza::registrar(traza::categoria::INTERRUPCIONES, traza::tipo::MUESTRA, marco.rip, u32::from(marco.es_usuario()));
    let mut contado = pmu::leer_cpu();
    for (valor, antes) in contado.iter_mut().zip(&anillo.contado) {
        // Si se reiniciaron (al volver de suspender), lo que llevan es lo nuevo.
        let antes = antes.swap(*valor, Ordering::Relaxed);
        *valor = valor.checked_sub(antes).unwrap_or(*valor);
    }
    let [ciclos, instrucciones, fallos_l2, fallos_tlb, saltos] = contado;
    let crudo = tareas::hilo_actual_crudo();
    if crudo.is_null() {
        return;
    }
    // SEGURIDAD: el hilo actual vive mientras corre, y esto corre encima de él.
    let h = unsafe { &*crudo };
    if h.es_del_nucleo() && h.nombre() == "inactivo" {
        return;
    }
    let mut cadena = Cadena::VACIA;
    let que = if marco.es_usuario() {
        cadena.seguir_usuario(h, marco);
        if h.huesped().en_huesped() { modo::HUESPED } else { modo::USUARIO }
    } else {
        cadena.poner_nucleo(marco.rip);
        cadena.seguir_nucleo(h, marco.rbp);
        cadena.seguir_entrada(h);
        modo::NUCLEO
    };
    let (hilo, valor) = Procesador { ciclos, instrucciones, fallos_l2, fallos_tlb, saltos }.palabras();
    cadena.guardar(clase::MUESTRA, que, h, hilo, valor);
}

/// El TSC si se está grabando, o 0: con qué empezar a contar.
#[inline(always)]
pub fn ahora() -> u64 {
    if activa() { registros::leer_tsc_sin_orden() } else { 0 }
}

/// El hilo actual volvió de dormir (interrupciones apagadas); `desde` es de
/// `ahora`.
#[inline(always)]
pub fn tras_esperar(desde: u64) {
    if desde != 0 {
        anotar_espera(desde);
    }
}

#[inline(never)]
fn anotar_espera(desde: u64) {
    let ns = reloj::tsc_a_ns(registros::leer_tsc_sin_orden().saturating_sub(desde));
    if ns >= ESPERA_MINIMA_NS {
        anotar_lugar(clase::ESPERA, ns);
    }
}

/// Se consiguió un candado que estaba tomado (interrupciones apagadas).
pub fn tras_girar(desde: u64) {
    if desde == 0 || percpu::id_para_candado() == u32::MAX {
        return;
    }
    contar(cuenta::CANDADO, desde);
    let ns = reloj::tsc_a_ns(registros::leer_tsc_sin_orden().saturating_sub(desde));
    if ns >= GIRO_MINIMO_NS {
        anotar_lugar(clase::CANDADO, ns);
    }
}

/// Un registro con dónde está el hilo actual. Con interrupciones apagadas.
#[inline(never)]
fn anotar_lugar(clase: u8, ns: u64) {
    let crudo = tareas::hilo_actual_crudo();
    if crudo.is_null() {
        return;
    }
    // SEGURIDAD: es el hilo que llama.
    let h = unsafe { &*crudo };
    let rbp: u64;
    // SEGURIDAD: solo copia un registro.
    unsafe { asm!("mov {}, rbp", out(reg) rbp, options(nomem, nostack, preserves_flags)) };
    let mut cadena = Cadena::VACIA;
    cadena.seguir_nucleo(h, rbp);
    cadena.seguir_entrada(h);
    cadena.guardar(clase, modo::NUCLEO, h, h.id(), ns);
}

/// Terminó algo de `comun::medicion::cuenta` que empezó en `desde` (de `ahora`).
#[inline(always)]
pub fn contar(lugar: usize, desde: u64) {
    if desde != 0 {
        sumar(lugar, desde);
    }
}

#[inline(never)]
fn sumar(lugar: usize, desde: u64) {
    let ciclos = registros::leer_tsc_sin_orden().saturating_sub(desde);
    // Si el hilo cambia de CPU aquí, se suma en la de antes: son atómicos.
    if let Some([veces, total]) = ANILLOS.actual().cuentas().and_then(|c| c.get(lugar)) {
        veces.fetch_add(1, Ordering::Relaxed);
        total.fetch_add(ciclos, Ordering::Relaxed);
    }
}

// --- Lectura ------------------------------------------------------------------------

/// Saca registros de la CPU `cpu` a `destino`, hasta `largo` bytes. Devuelve
/// los perdidos desde que se encendió.
pub fn leer(cpu: usize, largo: usize, destino: &mut Vec<u8>) -> Result<u64, Error> {
    let anillo = ANILLOS.de(cpu).ok_or(Error::FueraDeRango)?;
    if anillo.leyendo.swap(true, Ordering::Acquire) {
        return Err(Error::Ocupado);
    }
    if anillo.base.load(Ordering::Acquire).is_null() {
        anillo.leyendo.store(false, Ordering::Release);
        return Err(Error::EstadoIncorrecto);
    }
    let cabeza = anillo.cabeza.load(Ordering::Acquire);
    let mut cola = anillo.cola.load(Ordering::Relaxed);
    while cola < cabeza && destino.len() + BYTES_REGISTRO <= largo {
        let Some(registro) = anillo.registro(cola) else { break };
        let meta = Meta::de(registro[1].load(Ordering::Relaxed));
        let usadas = CABECERA + usize::from(meta.nucleo) + usize::from(meta.usuario) + usize::from(meta.largo).div_ceil(8);
        // Lo que no se usó es de un registro anterior: va en cero.
        for (i, celda) in registro.iter().enumerate() {
            let palabra = if i < usadas { celda.load(Ordering::Relaxed) } else { 0 };
            destino.extend_from_slice(&palabra.to_le_bytes());
        }
        cola += 1;
    }
    anillo.cola.store(cola, Ordering::Release);
    anillo.leyendo.store(false, Ordering::Release);
    Ok(anillo.perdidos.load(Ordering::Relaxed))
}

/// Veces y ns en total de un lugar de `comun::medicion::cuenta`, entre todas las CPU.
pub fn cuenta(numero: usize) -> [u64; 2] {
    let (mut veces, mut ciclos) = (0u64, 0u64);
    for cpu in 0..percpu::cantidad() {
        if let Some([v, c]) = ANILLOS.de(cpu).and_then(Anillo::cuentas).and_then(|c| c.get(numero)) {
            veces += v.load(Ordering::Relaxed);
            ciclos = ciclos.wrapping_add(c.load(Ordering::Relaxed));
        }
    }
    [veces, reloj::tsc_a_ns(ciclos)]
}
