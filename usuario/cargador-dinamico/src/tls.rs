//! Almacenamiento local de hilo (TLS) de los módulos cargados.
//!
//! Convención de x86-64 (variante II del documento de TLS de ELF): el
//! puntero de hilo (`tp`, la base de FS) apunta al bloque del hilo, cuyo
//! primer campo es el propio `tp`; el bloque de TLS de cada módulo queda
//! debajo, en `tp - desplazamiento`. Todos los módulos se cargan al arrancar,
//! así que todos sus bloques son estáticos: cada hilo tiene los mismos
//! desplazamientos, el programa los usa directo (modelo local-exec) y las
//! bibliotecas por la GOT (`R_X86_64_TPOFF64`, initial-exec) o por
//! `__tls_get_addr` (`R_X86_64_DTPMOD64`/`DTPOFF64`, general-dynamic).
//!
//! Lo que se publica para el programa (`EntornoDinamico`) y para los módulos
//! (`__tls_get_addr`) solo lee tablas que se escriben una sola vez antes de
//! arrancar el programa: no reserva memoria ni toma candados, porque corre
//! con la base de FS del programa.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::arch::asm;
use core::ptr;
use core::sync::atomic::{AtomicPtr, Ordering};

use comun::elf::CabeceraPrograma;

/// El bloque de TLS de un módulo.
pub struct Bloque {
    /// Número de módulo de TLS (desde 1).
    pub id: u64,
    /// El bloque empieza en `tp - desplazamiento`.
    pub desplazamiento: u64,
    /// Dirección (ya con la base) de la imagen inicial, y cuántos bytes trae
    /// el archivo y cuántos ocupa el bloque (el resto va en cero).
    pub imagen: u64,
    pub archivo: u64,
    pub memoria: u64,
}

/// Los bloques de todos los módulos y lo que ocupan bajo `tp`.
pub struct Tabla {
    pub bloques: Vec<Bloque>,
    /// Bytes bajo `tp` (múltiplo de `alineacion`).
    pub tamano: u64,
    /// Alineación del puntero de hilo (al menos 64, la del bloque del hilo).
    pub alineacion: u64,
}

fn redondear(valor: u64, alineacion: u64) -> u64 {
    valor.div_ceil(alineacion) * alineacion
}

impl Tabla {
    /// Ubica los bloques en el orden de los módulos (`(PT_TLS, base)` de cada
    /// uno; los que no tienen TLS se saltan). Devuelve la tabla y, por
    /// módulo, el índice de su bloque.
    ///
    /// Cada bloque se pone justo debajo del anterior, alineado de modo que su
    /// dirección tenga respecto de su alineación el mismo resto que su
    /// dirección en el archivo; así el primero (el programa, si tiene TLS)
    /// queda en `tp - redondear(tamaño, alineación)`, que es lo que el
    /// enlazador ya escribió en el código local-exec del programa.
    pub fn calcular(modulos: &[(Option<CabeceraPrograma>, u64)]) -> (Tabla, Vec<Option<usize>>) {
        let mut bloques = Vec::new();
        let mut indices = Vec::with_capacity(modulos.len());
        let mut desplazamiento = 0u64;
        let mut alineacion_maxima = 64u64;
        for (tls, base) in modulos {
            let Some(p) = tls else {
                indices.push(None);
                continue;
            };
            let alineacion = p.alineacion.max(1);
            alineacion_maxima = alineacion_maxima.max(alineacion);
            let resto = p.direccion_virtual & (alineacion - 1);
            let primer_byte = resto.wrapping_neg() & (alineacion - 1);
            desplazamiento =
                redondear(desplazamiento + p.tamano_memoria - primer_byte.min(p.tamano_memoria), alineacion) + primer_byte;
            indices.push(Some(bloques.len()));
            bloques.push(Bloque {
                id: bloques.len() as u64 + 1,
                desplazamiento,
                imagen: base.wrapping_add(p.direccion_virtual),
                archivo: p.tamano_archivo,
                memoria: p.tamano_memoria,
            });
        }
        let tamano = redondear(desplazamiento, alineacion_maxima);
        (Tabla { bloques, tamano, alineacion: alineacion_maxima }, indices)
    }
}

/// La tabla publicada (se escribe una vez, antes de arrancar el programa).
static TABLA: AtomicPtr<Tabla> = AtomicPtr::new(ptr::null_mut());

/// Publica la tabla para `iniciar` y `__tls_get_addr`; vive todo el proceso.
pub fn publicar(tabla: Tabla) -> &'static Tabla {
    let fija: &'static mut Tabla = Box::leak(Box::new(tabla));
    TABLA.store(fija, Ordering::Release);
    fija
}

fn tabla() -> Option<&'static Tabla> {
    let p = TABLA.load(Ordering::Acquire);
    // SEGURIDAD: si no es nulo, viene de `Box::leak` en `publicar` y nunca se libera ni se cambia.
    if p.is_null() { None } else { Some(unsafe { &*p }) }
}

/// `EntornoDinamico::tls_iniciar`: llena los bloques bajo `tp` con sus
/// imágenes iniciales (y ceros) y escribe `tp` en `[tp]`.
pub extern "C" fn iniciar(tp: u64) {
    if let Some(tabla) = tabla() {
        for bloque in &tabla.bloques {
            let destino = tp.wrapping_sub(bloque.desplazamiento) as *mut u8;
            // SEGURIDAD: quien llama da `[tp - tamano, tp + 8)` escribible y
            // propio (lo pide `EntornoDinamico`); cada bloque cabe bajo `tp`
            // (`desplazamiento >= memoria`), y la imagen es parte de un módulo
            // mapeado que nunca se desmapea.
            unsafe {
                ptr::copy_nonoverlapping(bloque.imagen as *const u8, destino, bloque.archivo as usize);
                ptr::write_bytes(destino.add(bloque.archivo as usize), 0, (bloque.memoria - bloque.archivo) as usize);
            }
        }
    }
    // SEGURIDAD: igual que arriba; `tp` está alineado a 64.
    unsafe { ptr::write(tp as *mut u64, tp) };
}

/// Lo que recibe `__tls_get_addr` (psABI de x86-64): número de módulo y
/// desplazamiento dentro de su bloque.
#[repr(C)]
pub struct Indice {
    pub modulo: u64,
    pub desplazamiento: u64,
}

/// `__tls_get_addr`: dirección de una variable local de hilo del hilo que
/// llama. Un número de módulo que no existe es un error del programa: se
/// detiene con un pánico que lo dice.
pub extern "C" fn tls_get_addr(indice: *const Indice) -> *mut u8 {
    // SEGURIDAD: el código que llama a `__tls_get_addr` (general-dynamic)
    // pasa una entrada de su GOT con las dos palabras, que el cargador llenó.
    let indice = unsafe { &*indice };
    let bloque = tabla()
        .and_then(|t| t.bloques.get((indice.modulo as usize).wrapping_sub(1)))
        .unwrap_or_else(|| panic!("__tls_get_addr con el módulo de TLS {}, que no existe", indice.modulo));
    let tp: u64;
    // SEGURIDAD: en todo hilo con TLS, `fs:[0]` es su puntero de hilo.
    unsafe { asm!("mov {}, qword ptr fs:[0]", out(reg) tp, options(nostack, readonly, preserves_flags)) };
    tp.wrapping_sub(bloque.desplazamiento).wrapping_add(indice.desplazamiento) as *mut u8
}
