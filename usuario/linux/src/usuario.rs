//! Memoria del programa vista desde la personalidad: copiar de ella y a ella
//! sin confiar en sus direcciones. Un puntero malo da `EFAULT`.
//!
//! La raíz anfitriona ve también la zona huésped, así que se copia directo;
//! las dos rutinas de copia están en un `RangoReparo` que cada proceso del
//! núcleo registra al arrancar (`registrar_reparo`), y un fallo que el núcleo
//! no resuelve sale por ahí. Nadie más toca memoria del programa: ni
//! referencias ni slices sobre ella, porque otro hilo la puede cambiar.

use alloc::vec::Vec;
use core::mem::{MaybeUninit, size_of};

use crate::errno::{Errno, Res};

/// Ranuras huésped con que se crea cada proceso del núcleo.
pub use entorno::linux::RANURAS;

/// Fin de lo que un programa puede tener, el `TASK_SIZE` de Linux.
pub const FIN: u64 = 0x7fff_ffff_f000;
/// Lo que no es del programa aunque esté antes de `FIN`: la personalidad y,
/// pegadas debajo, sus dos páginas de la zona huésped.
const HUECO: (u64, u64) = (PAGINAS_PROPIAS, (RANURAS.0 as u64) << 39);
/// Dos páginas de la zona huésped que usa la personalidad (`memoria`).
pub const PAGINAS_PROPIAS: u64 = ((RANURAS.1 as u64) << 39) - 2 * 4096;
/// Los tramos del programa, de abajo arriba.
pub const TRAMOS: [(u64, u64); 2] = [(0, HUECO.0), (HUECO.1, FIN)];
const _: () = assert!(HUECO.0 < HUECO.1 && HUECO.1 < FIN);

/// Tipos que se copian byte a byte: sin relleno que filtre memoria de la
/// personalidad ni valores inválidos.
///
/// # Seguridad
/// Cualquier patrón de bits es un valor y no hay bytes de relleno.
pub unsafe trait Plano: Copy {}
macro_rules! planos { ($($t:ty),*) => { $(
    // SEGURIDAD: enteros: todo patrón de bits vale y no tienen relleno.
    unsafe impl Plano for $t {}
)* } }
planos!(u8, i8, u16, i16, u32, i32, u64, i64, usize, isize);
// SEGURIDAD: arreglo de planos, sin relleno entre elementos.
unsafe impl<T: Plano, const N: usize> Plano for [T; N] {}

/// El tramo del programa donde está `dir`. Es la única frontera entre él y la
/// personalidad: todo lo que mira una dirección suya pasa por aquí.
pub fn tramo(dir: u64) -> Option<(u64, u64)> {
    TRAMOS.into_iter().find(|t| (t.0..t.1).contains(&dir))
}

/// `[dir, dir + largo)` cae entero en un tramo del programa.
pub fn comprobar(dir: u64, largo: usize) -> Res<()> {
    let cabe = match tramo(dir) {
        Some((_, fin)) => largo as u64 <= fin - dir,
        // Nada, justo al final.
        None => dir == FIN && largo == 0,
    };
    if cabe { Ok(()) } else { Err(Errno::EFAULT) }
}

/// `[a, b)` cae entero en un tramo del programa.
pub fn cabe(a: u64, b: u64) -> bool {
    a <= b && comprobar(a, (b - a) as usize).is_ok()
}

/// Cuántos de `largo` bytes desde `dir` son del programa.
fn hasta_el_borde(dir: u64, largo: usize) -> usize {
    tramo(dir).map_or(0, |(_, fin)| largo.min((fin - dir) as usize))
}

/// Registra el reparo de las copias en el proceso del núcleo actual. Lo llama
/// el primer hilo de cada proceso del núcleo antes de correr el programa.
pub use crate::procesos::copia::registrar_reparo;

/// Copia de la memoria del programa; devuelve cuántos bytes pudo.
pub fn leer_hasta(dir: u64, destino: &mut [u8]) -> usize {
    let largo = hasta_el_borde(dir, destino.len());
    // SEGURIDAD: el destino es nuestro y mide `largo` o más; el origen está en
    // la zona del programa y sus fallos salen por el reparo.
    unsafe { crate::procesos::copia::copiar(destino.as_mut_ptr(), dir as *const u8, largo) }
}

/// Copia a la memoria del programa; devuelve cuántos bytes pudo.
pub fn escribir_hasta(dir: u64, origen: &[u8]) -> usize {
    let largo = hasta_el_borde(dir, origen.len());
    // SEGURIDAD: el origen es nuestro; el destino está en la zona del programa,
    // donde no vive nada de la personalidad, y sus fallos salen por el reparo.
    unsafe { crate::procesos::copia::copiar(dir as *mut u8, origen.as_ptr(), largo) }
}

pub fn leer_bytes(dir: u64, destino: &mut [u8]) -> Res<()> {
    if leer_hasta(dir, destino) == destino.len() { Ok(()) } else { Err(Errno::EFAULT) }
}

pub fn escribir_bytes(dir: u64, origen: &[u8]) -> Res<()> {
    if escribir_hasta(dir, origen) == origen.len() { Ok(()) } else { Err(Errno::EFAULT) }
}

pub fn leer<T: Plano>(dir: u64) -> Res<T> {
    let mut v = MaybeUninit::<T>::zeroed();
    // SEGURIDAD: los bytes de `v` (ya en cero) son `size_of::<T>()` y son nuestros.
    let bytes = unsafe { core::slice::from_raw_parts_mut(v.as_mut_ptr().cast::<u8>(), size_of::<T>()) };
    leer_bytes(dir, bytes)?;
    // SEGURIDAD: `Plano`: cualquier patrón de bits es un valor.
    Ok(unsafe { v.assume_init() })
}

pub fn escribir<T: Plano>(dir: u64, v: &T) -> Res<()> {
    // SEGURIDAD: `Plano`: sin bytes de relleno, todos están iniciados.
    let bytes = unsafe { core::slice::from_raw_parts((v as *const T).cast::<u8>(), size_of::<T>()) };
    escribir_bytes(dir, bytes)
}

/// `cantidad` elementos seguidos.
pub fn leer_lista<T: Plano>(dir: u64, cantidad: usize) -> Res<Vec<T>> {
    let total = cantidad.checked_mul(size_of::<T>()).ok_or(Errno::EINVAL)?;
    comprobar(dir, total)?;
    let mut v: Vec<T> = Vec::new();
    v.try_reserve_exact(cantidad).map_err(|_| Errno::ENOMEM)?;
    // SEGURIDAD: hay sitio reservado para `cantidad` elementos (`total` bytes),
    // que se ponen en cero antes de verlos como bytes.
    let bytes = unsafe {
        v.as_mut_ptr().write_bytes(0, cantidad);
        core::slice::from_raw_parts_mut(v.as_mut_ptr().cast::<u8>(), total)
    };
    leer_bytes(dir, bytes)?;
    // SEGURIDAD: los `cantidad` están iniciados y son `Plano`: cualquier patrón
    // de bits es un valor.
    unsafe { v.set_len(cantidad) };
    Ok(v)
}

/// Cadena terminada en 0, sin él. `largo` si pasa de `maximo` bytes.
pub fn leer_cadena(dir: u64, maximo: usize, largo: Errno) -> Res<Vec<u8>> {
    let mut v: Vec<u8> = Vec::new();
    let mut trozo = [0u8; 256];
    loop {
        let aqui = dir.checked_add(v.len() as u64).ok_or(Errno::EFAULT)?;
        // Sin pasar de página: lo de después puede no existir.
        let hasta_pagina = 4096 - (aqui % 4096) as usize;
        let n = hasta_pagina.min(trozo.len());
        let leidos = leer_hasta(aqui, &mut trozo[..n]);
        if let Some(fin) = trozo[..leidos].iter().position(|b| *b == 0) {
            v.extend_from_slice(&trozo[..fin]);
            return if v.len() > maximo { Err(largo) } else { Ok(v) };
        }
        if leidos < n {
            return Err(Errno::EFAULT);
        }
        v.extend_from_slice(&trozo[..n]);
        if v.len() > maximo {
            return Err(largo);
        }
    }
}

/// Ruta (`PATH_MAX`).
pub fn leer_ruta(dir: u64) -> Res<Vec<u8>> {
    leer_cadena(dir, 4095, Errno::ENAMETOOLONG)
}

/// Trozo de memoria del programa o de la personalidad.
#[derive(Clone, Copy, Debug)]
struct Tramo {
    dir: u64,
    largo: usize,
}

/// `struct iovec`.
pub fn leer_iovec(dir: u64, cantidad: usize) -> Res<Vec<(u64, usize)>> {
    if cantidad > 1024 {
        return Err(Errno::EINVAL);
    }
    let crudo = leer_lista::<[u64; 2]>(dir, cantidad)?;
    let mut total = 0usize;
    let mut v = Vec::with_capacity(cantidad);
    for [base, largo] in crudo {
        let largo = usize::try_from(largo).ok().filter(|l| *l <= isize::MAX as usize).ok_or(Errno::EINVAL)?;
        // Una transferencia no pasa de `MAX_RW_COUNT`.
        let largo = largo.min(MAXIMO_TRANSFERENCIA - total);
        total += largo;
        comprobar(base, largo)?;
        v.push((base, largo));
    }
    Ok(v)
}

/// Lo más que mueve una sola llamada.
pub const MAXIMO_TRANSFERENCIA: usize = 0x7fff_f000;

enum Donde<'a> {
    Programa(Vec<Tramo>, usize),
    Propia(&'a mut Vec<u8>, usize),
}

/// A dónde va lo que se lee de un archivo: la memoria del programa (uno o
/// varios tramos) o un búfer de la personalidad.
pub struct Destino<'a> {
    donde: Donde<'a>,
    restante: usize,
}

impl<'a> Destino<'a> {
    pub fn programa(dir: u64, largo: usize) -> Res<Destino<'static>> {
        let largo = largo.min(MAXIMO_TRANSFERENCIA);
        comprobar(dir, largo)?;
        Ok(Destino { donde: Donde::Programa(alloc::vec![Tramo { dir, largo }], 0), restante: largo })
    }

    pub fn tramos(v: &[(u64, usize)]) -> Destino<'static> {
        let restante = v.iter().map(|t| t.1).sum();
        let t = v.iter().map(|&(dir, largo)| Tramo { dir, largo }).collect();
        Destino { donde: Donde::Programa(t, 0), restante }
    }

    /// Se agrega a `v`, hasta `maximo` bytes.
    pub fn propia(v: &'a mut Vec<u8>, maximo: usize) -> Destino<'a> {
        Destino { donde: Donde::Propia(v, maximo), restante: maximo }
    }

    /// Cuánto cabe todavía.
    pub fn restante(&self) -> usize {
        self.restante
    }

    /// Copia `datos` (o lo que quepa) y devuelve cuánto. Si no pudo copiar ni
    /// un byte de algo que cabía, `EFAULT`.
    pub fn poner(&mut self, datos: &[u8]) -> Res<usize> {
        let datos = &datos[..datos.len().min(self.restante)];
        let mut hechos = 0;
        match &mut self.donde {
            Donde::Propia(v, _) => {
                v.try_reserve(datos.len()).map_err(|_| Errno::ENOMEM)?;
                v.extend_from_slice(datos);
                hechos = datos.len();
            }
            Donde::Programa(tramos, i) => {
                while hechos < datos.len() {
                    let t = &mut tramos[*i];
                    if t.largo == 0 {
                        *i += 1;
                        continue;
                    }
                    let n = t.largo.min(datos.len() - hechos);
                    let puestos = escribir_hasta(t.dir, &datos[hechos..hechos + n]);
                    t.dir += puestos as u64;
                    t.largo -= puestos;
                    hechos += puestos;
                    if puestos < n {
                        break;
                    }
                }
            }
        }
        self.restante -= hechos;
        if hechos == 0 && !datos.is_empty() { Err(Errno::EFAULT) } else { Ok(hechos) }
    }
}

enum DeDonde<'a> {
    Programa(Vec<Tramo>, usize),
    Propia(&'a [u8]),
}

/// De dónde sale lo que se escribe en un archivo.
pub struct Origen<'a> {
    donde: DeDonde<'a>,
    restante: usize,
}

impl<'a> Origen<'a> {
    pub fn programa(dir: u64, largo: usize) -> Res<Origen<'static>> {
        let largo = largo.min(MAXIMO_TRANSFERENCIA);
        comprobar(dir, largo)?;
        Ok(Origen { donde: DeDonde::Programa(alloc::vec![Tramo { dir, largo }], 0), restante: largo })
    }

    pub fn tramos(v: &[(u64, usize)]) -> Origen<'static> {
        let restante = v.iter().map(|t| t.1).sum();
        let t = v.iter().map(|&(dir, largo)| Tramo { dir, largo }).collect();
        Origen { donde: DeDonde::Programa(t, 0), restante }
    }

    pub fn propia(v: &'a [u8]) -> Origen<'a> {
        Origen { donde: DeDonde::Propia(v), restante: v.len() }
    }

    /// Cuánto falta por sacar.
    pub fn restante(&self) -> usize {
        self.restante
    }

    /// Llena `destino` (o lo que quede) y devuelve cuánto. Si no pudo ni un
    /// byte de los que quedaban, `EFAULT`.
    pub fn sacar(&mut self, destino: &mut [u8]) -> Res<usize> {
        let quiere = destino.len().min(self.restante);
        let mut hechos = 0;
        match &mut self.donde {
            DeDonde::Propia(v) => {
                destino[..quiere].copy_from_slice(&v[..quiere]);
                *v = &v[quiere..];
                hechos = quiere;
            }
            DeDonde::Programa(tramos, i) => {
                while hechos < quiere {
                    let t = &mut tramos[*i];
                    if t.largo == 0 {
                        *i += 1;
                        continue;
                    }
                    let n = t.largo.min(quiere - hechos);
                    let leidos = leer_hasta(t.dir, &mut destino[hechos..hechos + n]);
                    t.dir += leidos as u64;
                    t.largo -= leidos;
                    hechos += leidos;
                    if leidos < n {
                        break;
                    }
                }
            }
        }
        self.restante -= hechos;
        if hechos == 0 && quiere != 0 { Err(Errno::EFAULT) } else { Ok(hechos) }
    }
}
