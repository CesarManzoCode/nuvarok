//! Memoria del programa: mapeos cómodos y el asignador global.
//!
//! # Espacio propio
//! Todo mapeo se hace en el espacio de direcciones del propio proceso, cuya
//! manija recibe la biblioteca al arrancar (`papel::ESPACIO_PROPIO` del mensaje
//! inicial, ver `entrada`). Un programa que no arranca con ese mensaje debe
//! entregarla con `fijar_espacio` antes de reservar memoria.
//!
//! En un programa de varios procesos (`Proceso::crear_huesped`) todos mapean y
//! desmapean por esa misma manija, la del espacio del primero: sin
//! `ZONA_HUESPED`, un mapeo hecho en cualquiera de sus espacios va a la zona
//! anfitriona, que es una sola. La manija está en la tabla que comparten, que
//! sigue abierta mientras quede uno, y sostiene el espacio por sí misma: vale
//! igual si el primer proceso termina.
//!
//! # Asignador
//! `Asignador` es el `#[global_allocator]`. Pide al núcleo regiones grandes
//! (`MemoriaCrear` + `EspacioMapear`) y las reparte así:
//! - hasta 32 KiB: clases de tamaño en potencias de dos (16 B … 32 KiB). Cada
//!   clase tiene una lista de bloques liberados y un tramo de una región
//!   grande del que saca bloques nuevos. La memoria de estas clases no se
//!   devuelve al núcleo, se reutiliza.
//! - de 32 KiB a 4 MiB: un mapeo propio por bloque, en tamaños escalonados
//!   (cuatro por cada potencia de dos). Al liberarlo se guarda para la próxima
//!   reserva de su tamaño, hasta `GUARDADO_TOTAL` bytes en todo el proceso; lo
//!   que pasa de ahí se desmapea.
//! - más de 4 MiB: un mapeo propio, redondeado a páginas, que se desmapea al
//!   liberar.
//! - alineaciones de hasta 4096 bytes; más que eso no se admite (la reserva falla).
//!
//! Cada clase tiene su candado de futex (`sinc::Mutex`), y hay uno para la
//! región grande y otro para los bloques grandes guardados. Un manejador de
//! avisos no debe reservar memoria si el hilo interrumpido puede estar dentro
//! del asignador.

use core::alloc::{GlobalAlloc, Layout};
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use comun::llamadas::{Error, mapeo};

use crate::compartido::estaticos;
use crate::llamada::{self, Bruta};
use crate::manija::{Espacio, Memoria};
use crate::sinc::Mutex;

/// Tamaño de página.
pub const TAMANO_PAGINA: usize = 4096;

/// Lo que guarda este archivo (`compartido`).
pub(crate) struct Propios {
    /// Manija en bruto del espacio de direcciones propio (0 = todavía no se
    /// conoce). No cambia ni se cierra nunca: ver «Espacio propio».
    espacio: AtomicU32,
    clases: [EnSuLinea; CLASES],
    /// Se toma con el candado de una clase tomado, nunca al revés.
    region: Mutex<Reparto>,
    guardados: Mutex<Guardados>,
    /// Para avisar una sola vez que se pidió memoria sin espacio propio.
    avisado_sin_espacio: AtomicBool,
}

impl Propios {
    pub(crate) const fn nuevos() -> Propios {
        Propios {
            espacio: AtomicU32::new(0),
            clases: [const { EnSuLinea(Mutex::new(Clase { libre: 0, actual: 0, fin: 0 })) }; CLASES],
            region: Mutex::new(Reparto { actual: 0, fin: 0 }),
            guardados: Mutex::new(Guardados { libres: [0; GRANDES], bytes: 0 }),
            avisado_sin_espacio: AtomicBool::new(false),
        }
    }
}

#[inline(always)]
fn propios() -> &'static Propios {
    &estaticos().memoria
}

/// Registra la manija del espacio propio (la usa la entrada del programa).
pub(crate) fn iniciar(espacio: Bruta) {
    propios().espacio.store(espacio, Ordering::Release);
}

/// Entrega a la biblioteca el espacio de direcciones propio. La biblioteca se
/// queda con la manija (nunca la cierra) porque el asignador la necesita
/// mientras viva el proceso.
pub fn fijar_espacio(espacio: Espacio) {
    iniciar(espacio.en_manija().soltar_sin_cerrar());
}

/// Manija en bruto del espacio propio, 0 si no se conoce.
pub fn espacio_bruto() -> Bruta {
    propios().espacio.load(Ordering::Acquire)
}

/// Redondea hacia arriba a páginas; `None` si desborda.
fn a_paginas(largo: usize) -> Option<usize> {
    largo.checked_next_multiple_of(TAMANO_PAGINA)
}

/// El espacio propio o el error `EstadoIncorrecto` si no se conoce.
fn espacio_o_error() -> Result<Bruta, Error> {
    match espacio_bruto() {
        0 => Err(Error::EstadoIncorrecto),
        espacio => Ok(espacio),
    }
}

/// Mapea un rango de `memoria` en el espacio propio, donde el núcleo elija, y
/// devuelve la dirección. `permisos` combina `mapeo::LEER/ESCRIBIR/EJECUTAR`.
pub fn mapear(
    memoria: &Memoria,
    desplazamiento: u64,
    largo: usize,
    permisos: u32,
) -> Result<usize, Error> {
    mapear_con(
        memoria.en_bruto(),
        desplazamiento,
        largo,
        permisos & mapeo::PERMISOS,
        0,
    )
}

/// Mapea un rango de `memoria` en una dirección exacta del espacio propio
/// (falla si pisa otra región).
pub fn mapear_en(
    direccion: usize,
    memoria: &Memoria,
    desplazamiento: u64,
    largo: usize,
    permisos: u32,
) -> Result<usize, Error> {
    mapear_con(
        memoria.en_bruto(),
        desplazamiento,
        largo,
        (permisos & mapeo::PERMISOS) | mapeo::FIJA,
        direccion as u64,
    )
}

fn mapear_con(
    memoria: Bruta,
    desplazamiento: u64,
    largo: usize,
    opciones: u32,
    sugerencia: u64,
) -> Result<usize, Error> {
    let espacio = espacio_o_error()?;
    // SEGURIDAD: crear un mapeo nuevo en una dirección que el núcleo elige (o
    // que no pisa nada, con `FIJA`) no invalida ninguna referencia existente.
    unsafe {
        llamada::espacio_mapear(
            espacio,
            opciones,
            sugerencia,
            memoria,
            desplazamiento,
            largo as u64,
        )
    }
}

/// Desmapea un rango del espacio propio.
///
/// # Seguridad
/// Nada vivo (referencias, pilas, código en ejecución) puede apuntar al rango.
pub unsafe fn desmapear(direccion: usize, largo: usize) -> Result<(), Error> {
    let espacio = espacio_o_error()?;
    // SEGURIDAD: la exige quien llama.
    unsafe { llamada::espacio_desmapear(espacio, direccion as u64, largo as u64) }
}

/// Cambia los permisos de un rango del espacio propio.
///
/// # Seguridad
/// Los nuevos permisos deben ser compatibles con el uso que el programa hace
/// del rango (por ejemplo, no quitar escritura a memoria que se modifica).
pub unsafe fn proteger(direccion: usize, largo: usize, permisos: u32) -> Result<(), Error> {
    let espacio = espacio_o_error()?;
    // SEGURIDAD: la exige quien llama.
    unsafe {
        llamada::espacio_proteger(
            espacio,
            direccion as u64,
            largo as u64,
            permisos & mapeo::PERMISOS,
        )
    }
}

/// Mapea memoria anónima nueva (en ceros) de `largo` bytes, redondeado a
/// páginas, y devuelve su dirección. El objeto de memoria queda vivo mientras
/// dure el mapeo.
fn mapear_anonima_bruta(largo: usize, permisos: u32) -> Result<usize, Error> {
    let espacio = espacio_o_error()?;
    let largo = a_paginas(largo).ok_or(Error::FueraDeRango)?;
    if largo == 0 {
        return Err(Error::ArgumentoInvalido);
    }
    let memoria = llamada::memoria_crear(largo as u64, 0)?;
    // SEGURIDAD: es un mapeo nuevo en una dirección que elige el núcleo.
    let direccion = unsafe {
        llamada::espacio_mapear(
            espacio,
            permisos & mapeo::PERMISOS,
            0,
            memoria,
            0,
            largo as u64,
        )
    };
    // El mapeo mantiene vivo el objeto: la manija ya no hace falta, salga bien o mal.
    let _ = llamada::manija_cerrar(memoria);
    direccion
}

/// Región de memoria anónima mapeada que se desmapea al soltarla.
#[derive(Debug)]
pub struct Region {
    direccion: usize,
    largo: usize,
}

impl Region {
    /// Mapea `largo` bytes (redondeados a páginas) de memoria en ceros.
    pub fn nueva(largo: usize, permisos: u32) -> Result<Region, Error> {
        let largo = a_paginas(largo).ok_or(Error::FueraDeRango)?;
        let direccion = mapear_anonima_bruta(largo, permisos)?;
        Ok(Region { direccion, largo })
    }

    /// Dirección de comienzo.
    pub const fn direccion(&self) -> usize {
        self.direccion
    }

    /// Largo en bytes (múltiplo de la página).
    pub const fn largo(&self) -> usize {
        self.largo
    }

    /// Puntero al comienzo.
    pub fn como_ptr(&self) -> *mut u8 {
        self.direccion as *mut u8
    }

    /// Entrega la región sin desmapearla: quien la reciba es responsable de ella.
    pub fn into_raw(self) -> (usize, usize) {
        let datos = (self.direccion, self.largo);
        core::mem::forget(self);
        datos
    }
}

impl Drop for Region {
    fn drop(&mut self) {
        // SEGURIDAD: la región pertenece a este valor, que la desmapea una sola
        // vez; quien pidió punteros con `como_ptr` responde de no usarlos más
        // allá de la vida de la `Region`. Si el desmapeo falla no hay nada más
        // que hacer: la región queda mapeada.
        let _ = unsafe { desmapear(self.direccion, self.largo) };
    }
}

/// Mapea memoria anónima nueva con los permisos dados (`mapeo::*`).
pub fn mapear_anonima(largo: usize, permisos: u32) -> Result<Region, Error> {
    Region::nueva(largo, permisos)
}

// ---------------------------------------------------------------------------
// Asignador global
// ---------------------------------------------------------------------------

/// Cantidad de clases de tamaño: 16 B, 32 B, …, 32 KiB.
const CLASES: usize = 12;
/// Tamaño de la clase más chica.
const CLASE_MENOR: usize = 16;
/// Tamaño de la clase más grande.
const CLASE_MAYOR: usize = CLASE_MENOR << (CLASES - 1);
/// Tamaño mínimo de cada región que se pide al núcleo para las clases.
const REGION_BYTES: usize = 1024 * 1024;
/// Tamaño mínimo de un tramo que se asigna a una clase.
const TRAMO_MENOR: usize = 16 * 1024;

/// Bloque más grande que se guarda al liberarlo.
const GRANDE_MAYOR: usize = 4 * 1024 * 1024;
/// Tamaños escalonados entre una potencia de dos y la siguiente.
const ESCALONES: usize = 4;
/// Cantidad de tamaños de bloque grande: de `CLASE_MAYOR` a `GRANDE_MAYOR`.
const GRANDES: usize = (GRANDE_MAYOR / CLASE_MAYOR).ilog2() as usize * ESCALONES;
/// Bytes que suman como mucho los bloques grandes guardados.
const GUARDADO_TOTAL: usize = 16 * 1024 * 1024;

/// Una clase de tamaño.
struct Clase {
    /// Primer bloque liberado (0 = ninguno). Cada bloque libre guarda en su
    /// primera palabra la dirección del siguiente.
    libre: usize,
    /// Próximo bloque virgen del tramo actual (0 = sin tramo).
    actual: usize,
    /// Fin del tramo actual.
    fin: usize,
}

impl Clase {
    /// Saca un bloque de `tamano` bytes, el de la clase; 0 si no hay memoria.
    fn reservar(&mut self, tamano: usize) -> usize {
        let libre = self.libre;
        if libre != 0 {
            // SEGURIDAD: `libre` es un bloque de esta clase que `liberar` dejó
            // en la lista; su primera palabra es la dirección del siguiente y
            // el bloque no está en uso.
            self.libre = unsafe { ptr::read(libre as *const usize) };
            return libre;
        }
        // Los tramos miden un múltiplo del bloque: o cabe entero o no queda nada.
        if self.actual == self.fin {
            let tramo = TRAMO_MENOR.max(tamano * 4);
            let Some(inicio) = propios().region.tomar().tramo(tramo) else {
                return 0;
            };
            self.actual = inicio;
            self.fin = inicio + tramo;
        }
        let bloque = self.actual;
        self.actual = bloque + tamano;
        bloque
    }

    /// Devuelve un bloque a la lista.
    fn liberar(&mut self, bloque: usize) {
        // SEGURIDAD: el bloque es de esta clase y ya no está en uso (lo exige
        // `dealloc`), así que su primera palabra es nuestra.
        unsafe { ptr::write(bloque as *mut usize, self.libre) };
        self.libre = bloque;
    }
}

/// Parte sin repartir de la región grande actual.
struct Reparto {
    actual: usize,
    fin: usize,
}

impl Reparto {
    /// Un tramo nuevo; pide otra región al núcleo si no alcanza la actual.
    /// `None` si no dio memoria.
    fn tramo(&mut self, tramo: usize) -> Option<usize> {
        if self.fin - self.actual < tramo {
            let region = REGION_BYTES.max(tramo);
            let direccion = mapear_anonima_bruta(region, mapeo::LEER | mapeo::ESCRIBIR).ok()?;
            self.actual = direccion;
            self.fin = direccion + region;
        }
        let inicio = self.actual;
        self.actual += tramo;
        Some(inicio)
    }
}

/// Bloques grandes liberados, que siguen mapeados.
struct Guardados {
    /// Primer bloque de cada tamaño (0 = ninguno), encadenados como en `Clase`.
    libres: [usize; GRANDES],
    /// Bytes que suman.
    bytes: usize,
}

impl Guardados {
    /// Saca un bloque del tamaño `n`; 0 si no hay.
    fn sacar(&mut self, n: usize) -> usize {
        let bloque = self.libres[n];
        if bloque != 0 {
            // SEGURIDAD: `bloque` está libre y mapeado; `guardar` dejó en su
            // primera palabra la dirección del siguiente.
            self.libres[n] = unsafe { ptr::read(bloque as *const usize) };
            self.bytes -= bytes_de_grande(n);
        }
        bloque
    }

    /// Guarda un bloque del tamaño `n`.
    fn guardar(&mut self, n: usize, bloque: usize) {
        // SEGURIDAD: el bloque ya no está en uso (lo exige `dealloc`) y sigue
        // mapeado con escritura.
        unsafe { ptr::write(bloque as *mut usize, self.libres[n]) };
        self.libres[n] = bloque;
        self.bytes += bytes_de_grande(n);
    }

    /// Saca un bloque si hay más de lo que se guarda, empezando por los más
    /// grandes de otro tamaño que `n`, el que se está usando. Devuelve su
    /// dirección y su largo.
    fn sobrante(&mut self, n: usize) -> Option<(usize, usize)> {
        if self.bytes <= GUARDADO_TOTAL {
            return None;
        }
        let cual = (0..GRANDES)
            .rev()
            .find(|&otro| otro != n && self.libres[otro] != 0)
            .unwrap_or(n);
        Some((self.sacar(cual), bytes_de_grande(cual)))
    }
}

/// Cada clase en su línea de caché: los hilos no se estorban entre clases.
#[repr(align(64))]
struct EnSuLinea(Mutex<Clase>);

/// Clase de tamaño de una reserva; `None` si va por mapeo propio.
fn clase_de(tamano: usize, alineacion: usize) -> Option<usize> {
    if alineacion > TAMANO_PAGINA {
        return None;
    }
    let necesario = tamano.max(alineacion).max(CLASE_MENOR);
    if necesario > CLASE_MAYOR {
        return None;
    }
    let potencia = necesario.next_power_of_two();
    Some((potencia / CLASE_MENOR).trailing_zeros() as usize)
}

/// Tamaño escalonado de un bloque grande (más de `CLASE_MAYOR`); `None` si pasa
/// de `GRANDE_MAYOR`.
fn grande_de(tamano: usize) -> Option<usize> {
    if tamano > GRANDE_MAYOR {
        return None;
    }
    // La potencia de dos que queda por debajo de `tamano`, sin llegar a serlo.
    let doble = ((tamano - 1) / CLASE_MAYOR).ilog2() as usize;
    let potencia = CLASE_MAYOR << doble;
    Some(doble * ESCALONES + (tamano - 1 - potencia) / (potencia / ESCALONES))
}

/// Bytes de un bloque del tamaño `n` de `grande_de`.
fn bytes_de_grande(n: usize) -> usize {
    let potencia = CLASE_MAYOR << (n / ESCALONES);
    potencia + potencia / ESCALONES * (n % ESCALONES + 1)
}

/// Bytes que se mapean para una reserva que no va por clases; `None` si desborda.
fn largo_grande(tamano: usize) -> Option<usize> {
    match grande_de(tamano) {
        Some(n) => Some(bytes_de_grande(n)),
        None => a_paginas(tamano),
    }
}

/// El asignador global de los programas de Nuvarok.
pub struct Asignador;

impl Asignador {
    /// Un bloque grande y si viene en ceros (recién mapeado); nulo si no se pudo.
    fn reservar_grande(&self, tamano: usize, alineacion: usize) -> (*mut u8, bool) {
        if alineacion > TAMANO_PAGINA {
            return (ptr::null_mut(), false);
        }
        if let Some(n) = grande_de(tamano) {
            let bloque = propios().guardados.tomar().sacar(n);
            if bloque != 0 {
                return (bloque as *mut u8, false);
            }
        }
        let direccion = largo_grande(tamano)
            .and_then(|largo| mapear_anonima_bruta(largo, mapeo::LEER | mapeo::ESCRIBIR).ok());
        (direccion.unwrap_or(0) as *mut u8, true)
    }

    fn liberar_grande(&self, puntero: *mut u8, tamano: usize) {
        let Some(n) = grande_de(tamano) else {
            if let Some(largo) = a_paginas(tamano) {
                self.devolver(puntero as usize, largo);
            }
            return;
        };
        propios().guardados.tomar().guardar(n, puntero as usize);
        loop {
            // En su propia línea para desmapear sin el candado.
            let sobrante = propios().guardados.tomar().sobrante(n);
            let Some((bloque, largo)) = sobrante else {
                return;
            };
            self.devolver(bloque, largo);
        }
    }

    /// Devuelve al núcleo un bloque grande.
    fn devolver(&self, bloque: usize, largo: usize) {
        // SEGURIDAD: `bloque` vino de `reservar_grande` con este largo y el
        // contrato de `dealloc` dice que ya nadie lo usa. Si el desmapeo
        // fallara, la región se pierde pero el programa sigue siendo correcto.
        let _ = unsafe { desmapear(bloque, largo) };
    }

    /// Un bloque para `layout` y si viene en ceros; nulo si no se pudo.
    #[inline]
    fn reservar(&self, layout: Layout) -> (*mut u8, bool) {
        if espacio_bruto() == 0 {
            avisar_sin_espacio();
            return (ptr::null_mut(), false);
        }
        match clase_de(layout.size(), layout.align()) {
            Some(clase) => {
                let bloque = propios().clases[clase].0.tomar().reservar(CLASE_MENOR << clase);
                (bloque as *mut u8, false)
            }
            None => self.reservar_grande(layout.size(), layout.align()),
        }
    }
}

#[cold]
fn avisar_sin_espacio() {
    if !propios().avisado_sin_espacio.swap(true, Ordering::Relaxed) {
        let _ = llamada::consola_escribir(
            "asignador: el programa no tiene espacio de direcciones propio \
             (falta papel::ESPACIO_PROPIO o memoria::fijar_espacio)\n",
        );
    }
}

// SEGURIDAD: cumple el contrato de `GlobalAlloc`: devuelve bloques propios,
// alineados, de al menos el tamaño pedido y sin solaparse mientras estén en
// uso; `dealloc` solo recibe bloques que salieron de aquí con su mismo `Layout`.
unsafe impl GlobalAlloc for Asignador {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        self.reservar(layout).0
    }

    unsafe fn dealloc(&self, puntero: *mut u8, layout: Layout) {
        match clase_de(layout.size(), layout.align()) {
            Some(clase) => propios().clases[clase].0.tomar().liberar(puntero as usize),
            None => self.liberar_grande(puntero, layout.size()),
        }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let (puntero, en_ceros) = self.reservar(layout);
        if !puntero.is_null() && !en_ceros {
            // SEGURIDAD: el bloque tiene al menos `layout.size()` bytes propios;
            // los bloques reutilizados traen contenido viejo.
            unsafe { ptr::write_bytes(puntero, 0, layout.size()) };
        }
        puntero
    }

    unsafe fn realloc(&self, puntero: *mut u8, layout: Layout, nuevo_tamano: usize) -> *mut u8 {
        let vieja = clase_de(layout.size(), layout.align());
        let nueva = clase_de(nuevo_tamano, layout.align());
        match (vieja, nueva) {
            (Some(a), Some(b)) if a == b => return puntero,
            (None, None)
                if layout.align() <= TAMANO_PAGINA
                    && largo_grande(layout.size()) == largo_grande(nuevo_tamano) =>
            {
                return puntero;
            }
            _ => {}
        }
        // SEGURIDAD: `realloc` exige que `nuevo_tamano` no desborde `isize` al
        // redondear a la alineación; el contrato lo cumple quien llama.
        let nuevo_layout =
            unsafe { Layout::from_size_align_unchecked(nuevo_tamano, layout.align()) };
        // SEGURIDAD: contrato de `alloc` con un `Layout` válido.
        let nuevo = unsafe { self.alloc(nuevo_layout) };
        if !nuevo.is_null() {
            // SEGURIDAD: ambos bloques son propios, distintos y de al menos
            // `min(tamaño viejo, tamaño nuevo)` bytes.
            unsafe {
                ptr::copy_nonoverlapping(puntero, nuevo, layout.size().min(nuevo_tamano));
                self.dealloc(puntero, layout);
            }
        }
        nuevo
    }
}

#[global_allocator]
static ASIGNADOR: Asignador = Asignador;
