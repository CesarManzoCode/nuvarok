//! Lo que usan varias partes de `eventos`.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::tiempo::{Duracion, Instante};

use super::contadores::SenalFd;
use crate::archivo::{Abierto, Archivo, Estado, Marca, numero_aparato, o};
use crate::errno::{Errno, Res};
use crate::espera::{Cola, esperar};
use crate::hilo::Hilo;
use crate::sistema::limite;
use crate::usuario;

pub const NS: i64 = 1_000_000_000;

pub fn limite_descriptores(h: &Hilo) -> u64 {
    h.proceso.limites.tomar().0[limite::DESCRIPTORES].0
}

/// Pone `archivo` en el primer descriptor libre. De `banderas` toma
/// `O_NONBLOCK` y `O_CLOEXEC`, que valen lo mismo en todas estas llamadas.
pub fn poner(h: &Hilo, archivo: Arc<dyn Archivo>, acceso: u32, banderas: u32) -> Res {
    let abierto = Abierto::nuevo(archivo, acceso | banderas & (o::SIN_ESPERAR | o::DIRECTO), None);
    let cloexec = banderas & o::CERRAR_AL_EJECUTAR != 0;
    h.descriptores().poner(abierto, cloexec, 0, limite_descriptores(h)).map(i64::from)
}

pub fn abierto(h: &Hilo, fd: i32) -> Res<Arc<Abierto>> {
    let a = h.descriptores().obtener(fd)?;
    if a.banderas() & o::RUTA != 0 {
        return Err(Errno::EBADF);
    }
    Ok(a)
}

/// El archivo concreto de un abierto; `EINVAL` si es otra cosa.
pub fn como<T: 'static>(a: &Abierto) -> Res<&T> {
    a.archivo.como_cualquiera().downcast_ref::<T>().ok_or(Errno::EINVAL)
}

/// Colas de un archivo para quien espera. La de `signalfd` son las señales de
/// quien mira, que `Archivo::colas` no puede saber.
pub fn colas_de<'a>(h: &'a Hilo, a: &'a dyn Archivo) -> Vec<&'a Cola> {
    if a.como_cualquiera().is::<SenalFd>() { alloc::vec![crate::senales::cola(h)] } else { a.colas() }
}

/// Un nombre como los de `anon_inode` y compañía.
pub fn nombre_anonimo(que: &str) -> String {
    alloc::format!("anon_inode:{que}")
}

/// `fstat` de algo que no está en ningún sistema de archivos.
pub fn estado_anonimo(h: &Hilo, nodo: u64, tipo: u32) -> Estado {
    let c = h.credenciales();
    let ahora = marca_de(nv::tiempo::pared());
    Estado {
        aparato: numero_aparato(0, 13),
        nodo,
        modo: tipo | 0o600,
        enlaces: 1,
        dueno: c.fsuid,
        grupo: c.fsgid,
        tamano_bloque: 4096,
        acceso: ahora,
        modificacion: ahora,
        cambio: ahora,
        creacion: ahora,
        ..Estado::default()
    }
}

/// `fstat` de los anónimos (sin tipo, como un `anon_inode`).
pub fn estado_sin_tipo(h: &Hilo) -> Estado {
    estado_anonimo(h, 1, 0)
}

pub fn marca_de(ns: i64) -> Marca {
    Marca { segundos: ns.div_euclid(NS), nanosegundos: ns.rem_euclid(NS) }
}

/// Nanosegundos de un `timespec` ya leído.
pub fn ns_de(segundos: i64, nanosegundos: i64) -> Res<i64> {
    if segundos < 0 || !(0..NS).contains(&nanosegundos) {
        return Err(Errno::EINVAL);
    }
    Ok(segundos.saturating_mul(NS).saturating_add(nanosegundos))
}

pub fn leer_ns(dir: u64) -> Res<i64> {
    let [s, n] = usuario::leer::<[i64; 2]>(dir)?;
    ns_de(s, n)
}

pub fn escribir_ns(dir: u64, ns: i64) -> Res<()> {
    let m = marca_de(ns.max(0));
    usuario::escribir(dir, &[m.segundos, m.nanosegundos])
}

/// Un plazo que ya venció, sin mirar el reloj.
const VENCIDO: Instante = Instante::desde_ns(0);

/// El plazo que vence dentro de `ns`.
pub fn dentro_de(ns: i64) -> Instante {
    if ns <= 0 {
        return VENCIDO;
    }
    Instante::ahora().mas(Duracion::desde_ns(ns as u64))
}

/// Plazo de un `timespec` absoluto del reloj de pared; `None` si no hay.
pub fn plazo_de_pared(dir: u64) -> Res<Option<Instante>> {
    if dir == 0 {
        return Ok(None);
    }
    let fin = leer_ns(dir)?;
    Ok(Some(dentro_de(fin.saturating_sub(nv::tiempo::pared()))))
}

pub fn ya_vencio(plazo: Option<Instante>) -> bool {
    plazo.is_some_and(|p| p == VENCIDO || p.vencido())
}

/// Como `esperar`, pero el plazo vencido no es un error: `Ok(None)`. Con el
/// plazo ya vencido mira una vez y no lo cortan las señales.
pub fn esperar_o_plazo<T>(
    h: &Hilo,
    colas: &[(&Cola, u32)],
    plazo: Option<Instante>,
    mut condicion: impl FnMut() -> Option<Res<T>>,
) -> Res<Option<T>> {
    if ya_vencio(plazo) {
        return condicion().transpose();
    }
    match esperar(h, colas, plazo, condicion) {
        Ok(v) => Ok(Some(v)),
        Err(Errno::ETIMEDOUT) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Las esperas que Linux no repite nunca.
pub fn sin_repetir(e: Errno) -> Errno {
    if e == Errno::REINICIAR { Errno::EINTR } else { e }
}

/// Un búfer en ceros del tamaño que pide un programa (ya acotado).
pub fn ceros(largo: usize) -> Res<Vec<u8>> {
    let mut v = Vec::new();
    v.try_reserve_exact(largo).map_err(|_| Errno::ENOMEM)?;
    v.resize(largo, 0);
    Ok(v)
}

pub fn memfd_create(h: &Hilo, nombre: u64, banderas: u32) -> Res {
    const CLOEXEC: u32 = 1;
    const SELLABLE: u32 = 2;
    const HUGETLB: u32 = 4;
    const SIN_EJECUCION: u32 = 8;
    const EJECUTABLE: u32 = 0x10;
    if banderas & HUGETLB != 0 {
        return Err(Errno::ENOSYS);
    }
    if banderas & !(CLOEXEC | SELLABLE | SIN_EJECUCION | EJECUTABLE) != 0
        || banderas & SIN_EJECUCION != 0 && banderas & EJECUTABLE != 0
    {
        return Err(Errno::EINVAL);
    }
    let n = usuario::leer_cadena(nombre, 249, Errno::EINVAL)?;
    let texto = String::from_utf8_lossy(&n);
    let archivo = crate::archivos::memoria_temporal::anonimo(&texto, banderas & (SELLABLE | SIN_EJECUCION) != 0)?;
    let cloexec = if banderas & CLOEXEC != 0 { o::CERRAR_AL_EJECUTAR } else { 0 };
    poner(h, archivo, o::LEER_ESCRIBIR | o::GRANDE, cloexec)
}
