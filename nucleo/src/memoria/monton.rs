//! El montón del núcleo: el asignador global de `alloc` (I-009, sección 3).
//!
//! - **Clases** de 16, 32, 64, 128, 256, 512, 1024, 2048 y 4096 bytes. Cada
//!   clase trocea **losas** de una página del mapa directo en objetos del mismo
//!   tamaño. Los datos de la losa viven en su `Marco` (estado `Monton`):
//!   `dueno` = primer objeto libre (cada objeto libre guarda el siguiente en
//!   sus primeros 8 bytes), `referencias` = objetos en uso, `desplazamiento` =
//!   clase, y los enlaces la ponen en la lista de parciales o de vacías. Así la
//!   página entera es útil y la losa de 4096 entrega una página por objeto.
//! - **Cargadores por CPU** (magazines): cada CPU guarda hasta `CAPACIDAD`
//!   objetos por clase y entrega y recibe sin tocar el candado de la clase;
//!   se rellena y se vacía de a `LOTE`. Los cargadores de una CPU viven en una
//!   página que se reserva la primera vez que esa CPU pide memoria.
//! - **Nodos** (`nodos`): cada nodo de memoria tiene sus clases; una losa es
//!   para siempre del nodo de la CPU que la pidió (lo lleva en
//!   `desplazamiento`, sobre la clase). Un objeto de otro nodo vuelve a su losa
//!   al liberarlo, sin pasar por el cargador de la CPU que lo suelta. Con un
//!   solo nodo todo es del 0.
//! - Las losas vacías se devuelven a la memoria física cuando una clase junta
//!   más de `MAX_VACIAS`.
//! - **Bloques grandes** (más de 4096 bytes, o alineación mayor que 4096):
//!   páginas contiguas del asignador por compañeros, redondeadas a orden (hasta
//!   4 MiB). La alineación de `Layout` se respeta porque los objetos de una
//!   clase quedan alineados a su tamaño y los bloques al suyo.
//! - **Falta de memoria:** se devuelve un puntero nulo, nunca un pánico. En
//!   Rust estable `Box::new` y `Vec::push` abortan con pánico si el asignador
//!   falla; por eso el núcleo usa `Box::new` solo para estructuras pequeñas y,
//!   donde una reserva depende de un programa, `Vec::try_reserve`. El camino de
//!   falta de memoria del propio núcleo es la reserva de emergencia de `fisica`.
//!
//! Orden de candados: cargadores de la CPU → clase → memoria física.

use core::alloc::{GlobalAlloc, Layout};
use core::ptr;
use core::sync::atomic::{AtomicI64, Ordering};

use super::fisica::{self, EstadoMarco, ListaMarcos, MAX_ORDEN, Marco, Zona};
use super::{DirFisica, NumeroMarco, PAGINA, PAGINA_USIZE, cpu_actual, fisica_a_virtual, nodos, virtual_a_fisica_directa};
use crate::cpu::percpu::{MAX_CPUS, PorCpu};
use crate::sinc::Candado;

/// Cantidad de clases.
pub const CLASES: usize = 9;
/// Tamaño de cada clase.
pub const TAMANOS: [usize; CLASES] = [16, 32, 64, 128, 256, 512, 1024, 2048, 4096];
/// Objetos por cargador.
const CAPACIDAD: usize = 32;
/// Objetos que se mueven entre un cargador y su clase de una vez.
const LOTE: usize = 16;
/// Losas vacías que una clase conserva antes de devolverlas.
const MAX_VACIAS: u64 = 2;
/// `desplazamiento` del marco cabeza de un bloque grande.
const CLASE_GRANDE: u32 = u32::MAX;
/// En el `desplazamiento` de una losa, la clase va en los bits de abajo y el
/// nodo desde aquí.
const BIT_NODO: u32 = 8;

fn clase_de(layout: &Layout) -> Option<usize> {
    let tamano = layout.size().max(layout.align()).max(TAMANOS[0]);
    (tamano <= PAGINA_USIZE).then(|| (tamano.next_power_of_two().trailing_zeros() - TAMANOS[0].trailing_zeros()) as usize)
}

fn orden_grande(layout: &Layout) -> Option<u32> {
    let paginas = layout.size().max(layout.align()).div_ceil(PAGINA_USIZE);
    let orden = paginas.next_power_of_two().trailing_zeros();
    (orden <= MAX_ORDEN).then_some(orden)
}

// ---------------------------------------------------------------------------
// Clases y losas
// ---------------------------------------------------------------------------

struct Clase {
    parciales: ListaMarcos,
    vacias: ListaMarcos,
    losas: u64,
}

impl Clase {
    const fn nueva() -> Clase {
        Clase { parciales: ListaMarcos::nueva(), vacias: ListaMarcos::nueva(), losas: 0 }
    }
}

static CLASES_GLOBALES: [[Candado<Clase>; CLASES]; nodos::MAX_NODOS] =
    [const { [const { Candado::new(Clase::nueva()) }; CLASES] }; nodos::MAX_NODOS];

fn marco_de_losa(numero: NumeroMarco) -> &'static Marco {
    fisica::marco(numero.direccion()).expect("memoria: losa del montón sin metadatos")
}

/// Losa nueva de la clase, con todos sus objetos enlazados como libres.
fn nueva_losa(clase: usize, nodo: usize) -> Option<NumeroMarco> {
    let dir = fisica::reservar_pagina().ok()?;
    fisica::cambiar_estado(dir, 1, EstadoMarco::Monton);
    let marco = marco_de_losa(dir.marco());
    marco.desplazamiento().store(clase as u32 | (nodo as u32) << BIT_NODO, Ordering::Relaxed);
    marco.referencias().store(0, Ordering::Relaxed);
    let tamano = TAMANOS[clase];
    let base = fisica_a_virtual(dir) as usize;
    let cantidad = PAGINA_USIZE / tamano;
    for i in 0..cantidad {
        let siguiente = if i + 1 < cantidad { base + (i + 1) * tamano } else { 0 };
        // SEGURIDAD: la página es nueva y de esta losa; cada objeto mide al
        // menos 16 bytes y está alineado a su tamaño, así que cabe un `u64`.
        unsafe { ptr::write((base + i * tamano) as *mut u64, siguiente as u64) };
    }
    marco.dueno().store(base as u64, Ordering::Relaxed);
    Some(dir.marco())
}

/// Saca hasta `destino.len()` objetos de la clase; devuelve cuántos.
fn tomar_objetos(clase: usize, destino: &mut [usize]) -> usize {
    let nodo = nodos::de_cpu(cpu_actual());
    let mut c = CLASES_GLOBALES[nodo][clase].lock();
    let mut n = 0;
    while n < destino.len() {
        let numero = match c.parciales.frente() {
            Some(numero) => numero,
            None => {
                let numero = match c.vacias.sacar_frente() {
                    Some(numero) => numero,
                    None => match nueva_losa(clase, nodo) {
                        Some(numero) => {
                            c.losas += 1;
                            numero
                        }
                        None => break,
                    },
                };
                c.parciales.poner_frente(numero);
                numero
            }
        };
        let marco = marco_de_losa(numero);
        while n < destino.len() {
            let cabeza = marco.dueno().load(Ordering::Relaxed);
            if cabeza == 0 {
                break;
            }
            // SEGURIDAD: `cabeza` es un objeto libre de esta losa (protegida
            // por el candado de la clase); sus primeros 8 bytes son el siguiente.
            let siguiente = unsafe { ptr::read(cabeza as *const u64) };
            marco.dueno().store(siguiente, Ordering::Relaxed);
            marco.referencias().fetch_add(1, Ordering::Relaxed);
            destino[n] = cabeza as usize;
            n += 1;
        }
        if marco.dueno().load(Ordering::Relaxed) == 0 {
            c.parciales.quitar(numero);
        }
    }
    n
}

/// Comprueba que `objeto` sea de una losa de `clase` y devuelve su marco y el
/// nodo de la losa.
fn losa_de(objeto: usize, clase: usize) -> (NumeroMarco, &'static Marco, usize) {
    let numero = virtual_a_fisica_directa(objeto as *const u8).marco();
    let marco = fisica::marco(numero.direccion())
        .unwrap_or_else(|| panic!("memoria: se liberó en el montón {objeto:#x}, que no es memoria del montón"));
    let lleva = marco.desplazamiento().load(Ordering::Relaxed);
    let clase_losa = lleva & ((1 << BIT_NODO) - 1);
    assert!(
        marco.estado() == EstadoMarco::Monton && clase_losa == clase as u32,
        "memoria: se liberó {objeto:#x} como objeto de {} bytes, pero su página está «{}» (clase {clase_losa})",
        TAMANOS[clase],
        marco.estado().nombre()
    );
    // Los tamaños son potencias de dos: con máscara no hace falta dividir.
    assert!(objeto & (TAMANOS[clase] - 1) == 0, "memoria: se liberó {objeto:#x}, que no es el inicio de un objeto");
    (numero, marco, (lleva >> BIT_NODO) as usize)
}

/// Devuelve objetos a sus losas.
fn devolver_objetos(clase: usize, objetos: &[usize]) {
    let Some(&primero) = objetos.first() else { return };
    let mut nodo = losa_de(primero, clase).2;
    let mut c = CLASES_GLOBALES[nodo][clase].lock();
    for &objeto in objetos {
        let (numero, marco, suyo) = losa_de(objeto, clase);
        if suyo != nodo {
            // Nunca dos clases a la vez: se suelta una antes de tomar la otra.
            drop(c);
            nodo = suyo;
            c = CLASES_GLOBALES[nodo][clase].lock();
        }
        let en_uso = marco.referencias().load(Ordering::Relaxed);
        assert!(en_uso > 0, "memoria: doble liberación de {objeto:#x} en el montón");
        let cabeza = marco.dueno().load(Ordering::Relaxed);
        // SEGURIDAD: el objeto es de esta losa y quien lo libera ya no lo usa.
        unsafe { ptr::write(objeto as *mut u64, cabeza) };
        marco.dueno().store(objeto as u64, Ordering::Relaxed);
        marco.referencias().store(en_uso - 1, Ordering::Relaxed);
        match (cabeza == 0, en_uso - 1 == 0) {
            (true, true) => c.vacias.poner_frente(numero),
            (true, false) => c.parciales.poner_frente(numero),
            (false, true) => {
                c.parciales.quitar(numero);
                c.vacias.poner_frente(numero);
            }
            (false, false) => {}
        }
        while c.vacias.cuenta() > MAX_VACIAS {
            let Some(vacia) = c.vacias.sacar_final() else {
                break;
            };
            c.losas -= 1;
            fisica::liberar_pagina(vacia.direccion());
        }
    }
}

// ---------------------------------------------------------------------------
// Cargadores por CPU
// ---------------------------------------------------------------------------

struct Cargador {
    cuenta: usize,
    objetos: [usize; CAPACIDAD],
}

struct CargadoresCpu {
    cargadores: [Cargador; CLASES],
    /// Bytes entregados menos devueltos en esta CPU, por clase.
    bytes: [i64; CLASES],
}

const _: () = assert!(core::mem::size_of::<CargadoresCpu>() <= PAGINA_USIZE);

/// Puntero a la página de cargadores de una CPU (nulo hasta el primer uso).
struct PunteroCargadores(*mut CargadoresCpu);

// SEGURIDAD: el puntero apunta a una página que nunca se libera y solo se
// desreferencia con el candado de su CPU tomado.
unsafe impl Send for PunteroCargadores {}

static POR_CPU: PorCpu<Candado<PunteroCargadores>> =
    PorCpu([const { Candado::new(PunteroCargadores(ptr::null_mut())) }; MAX_CPUS]);
/// Bytes en uso que no pasaron por un cargador (CPU sin página de cargadores).
static BYTES_DIRECTOS: [AtomicI64; CLASES] = [const { AtomicI64::new(0) }; CLASES];
/// Bytes en bloques grandes.
static BYTES_GRANDES: AtomicI64 = AtomicI64::new(0);

/// Asegura la página de cargadores; `false` si no hay memoria para ella.
fn asegurar_cargadores(puntero: &mut PunteroCargadores) -> bool {
    if puntero.0.is_null() {
        match fisica::reservar_pagina_cero() {
            // Todo en cero es un `CargadoresCpu` válido: cuentas y bytes en 0.
            Ok(dir) => puntero.0 = fisica_a_virtual(dir) as *mut CargadoresCpu,
            Err(_) => return false,
        }
    }
    true
}

fn reservar_chico(clase: usize) -> *mut u8 {
    let mut guarda = POR_CPU.0[cpu_actual()].lock();
    if !asegurar_cargadores(&mut *guarda) {
        drop(guarda);
        let mut uno = [0usize; 1];
        if tomar_objetos(clase, &mut uno) == 0 {
            return ptr::null_mut();
        }
        BYTES_DIRECTOS[clase].fetch_add(TAMANOS[clase] as i64, Ordering::Relaxed);
        return uno[0] as *mut u8;
    }
    // SEGURIDAD: página de cargadores de esta CPU, viva para siempre; el
    // candado de la CPU está tomado durante todo el préstamo.
    let cargadores = unsafe { &mut *guarda.0 };
    let cargador = &mut cargadores.cargadores[clase];
    if cargador.cuenta == 0 {
        cargador.cuenta = tomar_objetos(clase, &mut cargador.objetos[..LOTE]);
        if cargador.cuenta == 0 {
            return ptr::null_mut();
        }
    }
    cargador.cuenta -= 1;
    let objeto = cargador.objetos[cargador.cuenta];
    cargadores.bytes[clase] += TAMANOS[clase] as i64;
    objeto as *mut u8
}

fn liberar_chico(objeto: usize, clase: usize) {
    let (_, _, nodo) = losa_de(objeto, clase);
    let cpu = cpu_actual();
    let mut guarda = POR_CPU.0[cpu].lock();
    if guarda.0.is_null() {
        drop(guarda);
        devolver_objetos(clase, &[objeto]);
        BYTES_DIRECTOS[clase].fetch_sub(TAMANOS[clase] as i64, Ordering::Relaxed);
        return;
    }
    // SEGURIDAD: como en `reservar_chico`.
    let cargadores = unsafe { &mut *guarda.0 };
    if nodos::varios() && nodo != nodos::de_cpu(cpu) {
        cargadores.bytes[clase] -= TAMANOS[clase] as i64;
        drop(guarda);
        devolver_objetos(clase, &[objeto]);
        return;
    }
    let cargador = &mut cargadores.cargadores[clase];
    if cargador.cuenta == CAPACIDAD {
        devolver_objetos(clase, &cargador.objetos[CAPACIDAD - LOTE..]);
        cargador.cuenta -= LOTE;
    }
    cargador.objetos[cargador.cuenta] = objeto;
    cargador.cuenta += 1;
    cargadores.bytes[clase] -= TAMANOS[clase] as i64;
}

// ---------------------------------------------------------------------------
// Bloques grandes
// ---------------------------------------------------------------------------

fn reservar_grande(layout: &Layout) -> *mut u8 {
    let Some(orden) = orden_grande(layout) else {
        return ptr::null_mut();
    };
    let Ok(dir) = fisica::reservar(orden, Zona::Normal) else {
        return ptr::null_mut();
    };
    fisica::cambiar_estado(dir, 1 << orden, EstadoMarco::Monton);
    if let Some(marco) = fisica::marco(dir) {
        marco.desplazamiento().store(CLASE_GRANDE, Ordering::Relaxed);
    }
    BYTES_GRANDES.fetch_add((PAGINA << orden) as i64, Ordering::Relaxed);
    fisica_a_virtual(dir)
}

fn liberar_grande(puntero: *mut u8, layout: &Layout) {
    let orden = orden_grande(layout).expect("memoria: se liberó un bloque grande con un Layout imposible");
    let dir: DirFisica = virtual_a_fisica_directa(puntero);
    let marco = fisica::marco(dir).unwrap_or_else(|| panic!("memoria: se liberó en el montón {dir:?}, que no es RAM"));
    assert!(
        marco.estado() == EstadoMarco::Monton && marco.desplazamiento().load(Ordering::Relaxed) == CLASE_GRANDE,
        "memoria: se liberó {:#x} como bloque grande, pero su página está «{}»",
        puntero as usize,
        marco.estado().nombre()
    );
    BYTES_GRANDES.fetch_sub((PAGINA << orden) as i64, Ordering::Relaxed);
    fisica::liberar(dir, orden);
}

// ---------------------------------------------------------------------------
// Asignador global
// ---------------------------------------------------------------------------

/// El asignador global del núcleo. Funciona desde `memoria::iniciar`; antes
/// devuelve nulo.
pub struct Monton;

#[global_allocator]
static MONTON: Monton = Monton;

// SEGURIDAD: entrega bloques de al menos `layout.size()` bytes alineados a
// `layout.align()` (clases alineadas a su tamaño y bloques del buddy alineados
// al suyo), que nadie más usa hasta que vuelven por `dealloc`; los candados
// hacen que todo sea seguro entre CPU y con interrupciones.
unsafe impl GlobalAlloc for Monton {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        match clase_de(&layout) {
            Some(clase) => reservar_chico(clase),
            None => reservar_grande(&layout),
        }
    }

    unsafe fn dealloc(&self, puntero: *mut u8, layout: Layout) {
        match clase_de(&layout) {
            Some(clase) => liberar_chico(puntero as usize, clase),
            None => liberar_grande(puntero, &layout),
        }
    }

    unsafe fn realloc(&self, puntero: *mut u8, layout: Layout, nuevo_tamano: usize) -> *mut u8 {
        let Ok(nuevo) = Layout::from_size_align(nuevo_tamano, layout.align()) else {
            return ptr::null_mut();
        };
        let mismo_lugar = match (clase_de(&layout), clase_de(&nuevo)) {
            (Some(a), Some(b)) => a == b,
            (None, None) => orden_grande(&layout) == orden_grande(&nuevo),
            _ => false,
        };
        if mismo_lugar {
            return puntero;
        }
        // SEGURIDAD: `nuevo` es un Layout válido de tamaño no nulo (lo exige
        // el contrato de `realloc`).
        let destino = unsafe { self.alloc(nuevo) };
        if !destino.is_null() {
            // SEGURIDAD: los dos bloques son distintos y válidos al menos por
            // el menor de los tamaños; el viejo se suelta después de copiar.
            unsafe {
                ptr::copy_nonoverlapping(puntero, destino, layout.size().min(nuevo_tamano));
                self.dealloc(puntero, layout);
            }
        }
        destino
    }
}

// ---------------------------------------------------------------------------
// Estadísticas
// ---------------------------------------------------------------------------

/// Estadísticas del montón.
#[derive(Clone, Copy, Debug, Default)]
pub struct EstadisticasMonton {
    /// Bytes entregados y no devueltos (objetos y bloques grandes).
    pub bytes_en_uso: u64,
    /// Bytes en uso por clase (índice como `TAMANOS`).
    pub bytes_por_clase: [u64; CLASES],
    /// Bytes en bloques grandes.
    pub bytes_grandes: u64,
    /// Losas (páginas) de cada clase.
    pub losas_por_clase: [u64; CLASES],
}

pub fn estadisticas() -> EstadisticasMonton {
    let mut por_clase = [0i64; CLASES];
    for (clase, total) in por_clase.iter_mut().enumerate() {
        *total = BYTES_DIRECTOS[clase].load(Ordering::Relaxed);
    }
    for cpu in 0..MAX_CPUS {
        let guarda = POR_CPU.0[cpu].lock();
        if guarda.0.is_null() {
            continue;
        }
        // SEGURIDAD: como en `reservar_chico`; solo se lee con el candado tomado.
        let cargadores = unsafe { &*guarda.0 };
        for (total, bytes) in por_clase.iter_mut().zip(cargadores.bytes.iter()) {
            *total += bytes;
        }
    }
    let mut e = EstadisticasMonton {
        bytes_grandes: BYTES_GRANDES.load(Ordering::Relaxed).max(0) as u64,
        ..EstadisticasMonton::default()
    };
    for clase in 0..CLASES {
        e.bytes_por_clase[clase] = por_clase[clase].max(0) as u64;
        e.losas_por_clase[clase] = (0..nodos::cantidad()).map(|n| CLASES_GLOBALES[n][clase].lock().losas).sum();
    }
    e.bytes_en_uso = e.bytes_por_clase.iter().sum::<u64>() + e.bytes_grandes;
    e
}
