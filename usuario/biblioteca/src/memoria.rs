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
//! - más de 32 KiB: un mapeo propio, redondeado a páginas, que se desmapea al
//!   liberar.
//! - alineaciones de hasta 4096 bytes; más que eso no se admite (la reserva falla).
//!
//! Las clases de tamaño comparten un candado de futex (`sinc::Mutex`); un
//! manejador de avisos no debe reservar memoria si el hilo interrumpido puede
//! estar dentro del asignador.

use core::alloc::{GlobalAlloc, Layout};
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use comun::llamadas::{Error, mapeo};

use crate::llamada::{self, Bruta};
use crate::manija::{Espacio, Memoria};
use crate::sinc::Mutex;

/// Tamaño de página.
pub const TAMANO_PAGINA: usize = 4096;

/// Manija en bruto del espacio de direcciones propio (0 = todavía no se
/// conoce). No cambia ni se cierra nunca: ver «Espacio propio».
static ESPACIO: AtomicU32 = AtomicU32::new(0);

/// Registra la manija del espacio propio (la usa la entrada del programa).
pub(crate) fn iniciar(espacio: Bruta) {
    ESPACIO.store(espacio, Ordering::Release);
}

/// Entrega a la biblioteca el espacio de direcciones propio. La biblioteca se
/// queda con la manija (nunca la cierra) porque el asignador la necesita
/// mientras viva el proceso.
pub fn fijar_espacio(espacio: Espacio) {
    iniciar(espacio.en_manija().soltar_sin_cerrar());
}

/// Manija en bruto del espacio propio, 0 si no se conoce.
pub fn espacio_bruto() -> Bruta {
    ESPACIO.load(Ordering::Acquire)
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

/// Estado de las clases de tamaño, protegido por un candado.
struct Estado {
    /// Primer bloque liberado de cada clase (0 = ninguno). Cada bloque libre
    /// guarda en su primera palabra la dirección del siguiente.
    libres: [usize; CLASES],
    /// Próximo bloque virgen del tramo actual de cada clase.
    actual: [usize; CLASES],
    /// Fin del tramo actual de cada clase.
    fin: [usize; CLASES],
    /// Parte sin repartir de la región grande actual.
    region_actual: usize,
    region_fin: usize,
}

impl Estado {
    const fn nuevo() -> Estado {
        Estado {
            libres: [0; CLASES],
            actual: [0; CLASES],
            fin: [0; CLASES],
            region_actual: 0,
            region_fin: 0,
        }
    }

    /// Saca un bloque de la clase; 0 si no hay memoria.
    fn reservar(&mut self, clase: usize) -> usize {
        let libre = self.libres[clase];
        if libre != 0 {
            // SEGURIDAD: `libre` es un bloque de esta clase que `liberar` dejó
            // en la lista; su primera palabra es la dirección del siguiente y
            // el bloque no está en uso.
            self.libres[clase] = unsafe { ptr::read(libre as *const usize) };
            return libre;
        }
        let tamano = CLASE_MENOR << clase;
        let cabe = self.actual[clase]
            .checked_add(tamano)
            .is_some_and(|fin| self.actual[clase] != 0 && fin <= self.fin[clase]);
        if !cabe && !self.nuevo_tramo(clase) {
            return 0;
        }
        let bloque = self.actual[clase];
        self.actual[clase] = bloque + tamano;
        bloque
    }

    /// Devuelve un bloque a la lista de su clase.
    fn liberar(&mut self, clase: usize, bloque: usize) {
        // SEGURIDAD: el bloque es de esta clase y ya no está en uso (lo exige
        // `dealloc`), así que su primera palabra es nuestra.
        unsafe { ptr::write(bloque as *mut usize, self.libres[clase]) };
        self.libres[clase] = bloque;
    }

    /// Le da a la clase un tramo nuevo, sacándolo de la región grande actual
    /// (que se renueva si no alcanza). `false` si el núcleo no dio memoria.
    fn nuevo_tramo(&mut self, clase: usize) -> bool {
        let tamano = CLASE_MENOR << clase;
        let tramo = TRAMO_MENOR.max(tamano * 4);
        if self.region_fin - self.region_actual < tramo {
            let region = REGION_BYTES.max(tramo);
            match mapear_anonima_bruta(region, mapeo::LEER | mapeo::ESCRIBIR) {
                Ok(direccion) => {
                    self.region_actual = direccion;
                    self.region_fin = direccion + region;
                }
                Err(_) => return false,
            }
        }
        self.actual[clase] = self.region_actual;
        self.fin[clase] = self.region_actual + tramo;
        self.region_actual += tramo;
        true
    }
}

static ESTADO: Mutex<Estado> = Mutex::new(Estado::nuevo());

/// Para avisar una sola vez que se pidió memoria sin espacio propio.
static AVISADO_SIN_ESPACIO: AtomicBool = AtomicBool::new(false);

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

/// El asignador global de los programas de Nuvarok.
pub struct Asignador;

impl Asignador {
    fn reservar_grande(&self, tamano: usize, alineacion: usize) -> *mut u8 {
        if alineacion > TAMANO_PAGINA {
            return ptr::null_mut();
        }
        match mapear_anonima_bruta(tamano, mapeo::LEER | mapeo::ESCRIBIR) {
            Ok(direccion) => direccion as *mut u8,
            Err(_) => ptr::null_mut(),
        }
    }

    fn liberar_grande(&self, puntero: *mut u8, tamano: usize) {
        let Some(largo) = a_paginas(tamano) else {
            return;
        };
        // SEGURIDAD: `puntero` vino de `reservar_grande` con este tamaño y el
        // contrato de `dealloc` dice que ya nadie lo usa. Si el desmapeo
        // fallara, la región se pierde pero el programa sigue siendo correcto.
        let _ = unsafe { desmapear(puntero as usize, largo) };
    }
}

// SEGURIDAD: cumple el contrato de `GlobalAlloc`: devuelve bloques propios,
// alineados, de al menos el tamaño pedido y sin solaparse mientras estén en
// uso; `dealloc` solo recibe bloques que salieron de aquí con su mismo `Layout`.
unsafe impl GlobalAlloc for Asignador {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if espacio_bruto() == 0 {
            if !AVISADO_SIN_ESPACIO.swap(true, Ordering::Relaxed) {
                let _ = llamada::consola_escribir(
                    "asignador: el programa no tiene espacio de direcciones propio \
                     (falta papel::ESPACIO_PROPIO o memoria::fijar_espacio)\n",
                );
            }
            return ptr::null_mut();
        }
        match clase_de(layout.size(), layout.align()) {
            Some(clase) => {
                let bloque = ESTADO.tomar().reservar(clase);
                bloque as *mut u8
            }
            None => self.reservar_grande(layout.size(), layout.align()),
        }
    }

    unsafe fn dealloc(&self, puntero: *mut u8, layout: Layout) {
        match clase_de(layout.size(), layout.align()) {
            Some(clase) => ESTADO.tomar().liberar(clase, puntero as usize),
            None => self.liberar_grande(puntero, layout.size()),
        }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SEGURIDAD: se cumple el contrato de `alloc` con el mismo `layout`.
        let puntero = unsafe { self.alloc(layout) };
        if !puntero.is_null() && clase_de(layout.size(), layout.align()).is_some() {
            // SEGURIDAD: el bloque tiene al menos `layout.size()` bytes propios;
            // los bloques reutilizados traen contenido viejo. Los mapeos propios
            // nuevos ya vienen en ceros.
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
                    && a_paginas(layout.size()) == a_paginas(nuevo_tamano) =>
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
