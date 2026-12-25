//! `seccomp`: el modo estricto y los filtros BPF que un programa se pone.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use biblioteca as nv;

use super::{fin, ptrace};
use crate::errno::{Errno, Res};
use crate::hilo::Hilo;
use crate::senales::{self, Info, num};
use crate::usuario;

/// `AUDIT_ARCH_X86_64`.
const ARQUITECTURA: u32 = 0xC000_003E;
const PUEDE_ADMINISTRAR: u32 = 21;
/// Instrucciones de un filtro, y de todos los de un hilo.
const MAXIMO: usize = 4096;
const MAXIMO_TOTAL: usize = 32768;
/// Llamadas que caben en la tabla de permitidas.
const CONOCIDAS: usize = 512;

/// `SECCOMP_RET_*`.
mod accion {
    pub const MATAR_PROCESO: u32 = 0x8000_0000;
    pub const MATAR_HILO: u32 = 0;
    pub const TRAMPA: u32 = 0x0003_0000;
    pub const ERROR: u32 = 0x0005_0000;
    pub const AVISAR: u32 = 0x7fc0_0000;
    pub const RASTREAR: u32 = 0x7ff0_0000;
    pub const ANOTAR: u32 = 0x7ffc_0000;
    pub const PERMITIR: u32 = 0x7fff_0000;
    pub const CUAL: u32 = 0xffff_0000;
}

/// `struct sock_filter`.
#[derive(Clone, Copy)]
struct Instruccion {
    codigo: u16,
    si: u8,
    no: u8,
    k: u32,
}

pub struct Filtro {
    programa: Vec<Instruccion>,
    anterior: Option<Arc<Filtro>>,
    /// Suma de instrucciones con los anteriores.
    total: usize,
    /// Llamadas que este y los anteriores permiten sin mirar los argumentos.
    permitidas: [u64; CONOCIDAS / 64],
}

#[derive(Clone, Default)]
pub struct Estado {
    estricto: bool,
    filtro: Option<Arc<Filtro>>,
}

impl Estado {
    /// Como lo dan `PR_GET_SECCOMP` y `/proc/<pid>/status`.
    pub fn modo(&self) -> u32 {
        if self.filtro.is_some() {
            2
        } else {
            self.estricto as u32
        }
    }

    pub fn activo(&self) -> bool {
        self.modo() != 0
    }

    fn es(&self, otro: &Option<Arc<Filtro>>) -> bool {
        match (&self.filtro, otro) {
            (None, None) => true,
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

/// Lo que ve un filtro: `struct seccomp_data` en palabras de 32 bits.
type Datos = [u32; 16];

fn datos(n: i32, rip: u64, a: &[u64; 6]) -> Datos {
    let mut d = [0; 16];
    (d[0], d[1], d[2], d[3]) = (n as u32, ARQUITECTURA, rip as u32, (rip >> 32) as u32);
    for (i, v) in a.iter().enumerate() {
        (d[4 + 2 * i], d[5 + 2 * i]) = (*v as u32, (*v >> 32) as u32);
    }
    d
}

impl Filtro {
    /// Lo que `seccomp` deja usar de BPF, con todos los saltos hacia adelante y
    /// dentro del programa: así siempre acaba y nunca lee fuera.
    fn comprobar(p: &[Instruccion]) -> Res<()> {
        let n = p.len();
        for (i, x) in p.iter().enumerate() {
            let quedan = n - i - 1;
            let bien = match x.codigo {
                // LD y LDX: datos, largo, inmediato y memoria.
                0x20 => x.k < 64 && x.k % 4 == 0,
                0x80 | 0x81 | 0x00 | 0x01 => true,
                0x60 | 0x61 | 0x02 | 0x03 => x.k < 16,
                // ADD, SUB, MUL, OR, AND, XOR con k o x; DIV; desplazamientos; NEG.
                0x04 | 0x0c | 0x14 | 0x1c | 0x24 | 0x2c | 0x44 | 0x4c | 0x54 | 0x5c | 0xa4 | 0xac | 0x3c | 0x6c | 0x7c | 0x84 => true,
                0x34 => x.k != 0,
                0x64 | 0x74 => x.k < 32,
                0x05 => (x.k as usize) < quedan,
                0x15 | 0x1d | 0x25 | 0x2d | 0x35 | 0x3d | 0x45 | 0x4d => usize::from(x.si.max(x.no)) < quedan,
                // RET, TAX y TXA.
                0x06 | 0x16 | 0x07 | 0x87 => true,
                _ => false,
            };
            if !bien {
                return Err(Errno::EINVAL);
            }
        }
        match p.last() {
            Some(x) if matches!(x.codigo, 0x06 | 0x16) => Ok(()),
            _ => Err(Errno::EINVAL),
        }
    }

    /// Corre el filtro. Con `solo_numero`, `None` si mira algo más que el
    /// número y la arquitectura.
    fn correr(&self, d: &Datos, solo_numero: bool) -> Option<u32> {
        let (mut a, mut x) = (0u32, 0u32);
        let mut m = [0u32; 16];
        let mut i = 0;
        while let Some(o) = self.programa.get(i) {
            i += 1;
            let k = o.k;
            // Los de codigo con el bit 3 usan `x` en vez de `k`.
            let v = if o.codigo & 0x08 != 0 { x } else { k };
            match o.codigo {
                0x20 => {
                    if solo_numero && k >= 8 {
                        return None;
                    }
                    a = d.get(k as usize / 4).copied().unwrap_or(0);
                }
                0x80 => a = 64,
                0x81 => x = 64,
                0x00 => a = k,
                0x01 => x = k,
                0x60 => a = m[k as usize & 15],
                0x61 => x = m[k as usize & 15],
                0x02 => m[k as usize & 15] = a,
                0x03 => m[k as usize & 15] = x,
                0x04 | 0x0c => a = a.wrapping_add(v),
                0x14 | 0x1c => a = a.wrapping_sub(v),
                0x24 | 0x2c => a = a.wrapping_mul(v),
                // Dividir entre 0 acaba el filtro con 0.
                0x34 | 0x3c => match a.checked_div(v) {
                    Some(c) => a = c,
                    None => return Some(accion::MATAR_HILO),
                },
                0x44 | 0x4c => a |= v,
                0x54 | 0x5c => a &= v,
                0xa4 | 0xac => a ^= v,
                0x64 | 0x6c => a = a.wrapping_shl(v),
                0x74 | 0x7c => a = a.wrapping_shr(v),
                0x84 => a = a.wrapping_neg(),
                0x05 => i += k as usize,
                0x15 | 0x1d | 0x25 | 0x2d | 0x35 | 0x3d | 0x45 | 0x4d => {
                    let cumple = match o.codigo & 0xf0 {
                        0x10 => a == v,
                        0x20 => a > v,
                        0x30 => a >= v,
                        _ => a & v != 0,
                    };
                    i += usize::from(if cumple { o.si } else { o.no });
                }
                0x06 => return Some(k),
                0x16 => return Some(a),
                0x07 => x = a,
                0x87 => a = x,
                _ => return Some(accion::MATAR_PROCESO),
            }
        }
        // `comprobar` no deja llegar aquí.
        Some(accion::MATAR_PROCESO)
    }

    fn nuevo(programa: Vec<Instruccion>, anterior: Option<Arc<Filtro>>) -> Res<Arc<Filtro>> {
        Filtro::comprobar(&programa)?;
        let total = programa.len() + anterior.as_ref().map_or(0, |a| a.total + 4);
        if total > MAXIMO_TOTAL {
            return Err(Errno::ENOMEM);
        }
        let mut f = Filtro { programa, anterior, total, permitidas: [0; CONOCIDAS / 64] };
        let mut permitidas = [0; CONOCIDAS / 64];
        for n in 0..CONOCIDAS {
            let antes = f.anterior.as_ref().is_none_or(|a| a.permitidas[n / 64] & 1 << (n % 64) != 0);
            if antes && f.correr(&datos(n as i32, 0, &[0; 6]), true).is_some_and(|r| r & accion::CUAL == accion::PERMITIR) {
                permitidas[n / 64] |= 1 << (n % 64);
            }
        }
        f.permitidas = permitidas;
        Ok(Arc::new(f))
    }
}

impl Drop for Filtro {
    fn drop(&mut self) {
        // Uno por uno: una fila larga no debe gastar la pila.
        let mut anterior = self.anterior.take();
        while let Some(a) = anterior {
            anterior = Arc::into_inner(a).and_then(|mut f| f.anterior.take());
        }
    }
}

/// Lo más severo de lo que dicen todos: la acción como número con signo.
fn decidir(primero: &Arc<Filtro>, d: &Datos) -> u32 {
    let mut r = accion::PERMITIR;
    let mut f = Some(primero);
    while let Some(x) = f {
        let v = x.correr(d, false).unwrap_or(accion::MATAR_PROCESO);
        if ((v & accion::CUAL) as i32) < (r & accion::CUAL) as i32 {
            r = v;
        }
        f = x.anterior.as_ref();
    }
    r
}

/// Si la llamada en curso se atiende. `false`: ya tiene su resultado (o su muerte).
pub fn deja(h: &Hilo) -> bool {
    let estado = h.datos.filtros.tomar().clone();
    if !estado.activo() {
        return true;
    }
    // SEGURIDAD: en el propio hilo; la referencia no sale de aquí.
    let (n, r) = {
        let p = unsafe { h.propio() };
        (p.llamada, p.huesped.registros)
    };
    let Some(filtro) = estado.filtro else {
        // Leer, escribir, salir y volver de una señal.
        if matches!(n, 0 | 1 | 15 | 60) {
            return true;
        }
        matar_hilo(h, num::KILL);
        return false;
    };
    if let Ok(i) = usize::try_from(n)
        && i < CONOCIDAS
        && filtro.permitidas[i / 64] & 1 << (i % 64) != 0
    {
        return true;
    }
    let contestar = |v: i64| {
        // SEGURIDAD: en el propio hilo; la referencia no sale de aquí.
        unsafe { h.propio() }.huesped.registros.rax = v as u64;
        false
    };
    let que = decidir(&filtro, &datos(n as i32, r.rip, &[r.rdi, r.rsi, r.rdx, r.r10, r.r8, r.r9]));
    let dato = que & !accion::CUAL;
    match que & accion::CUAL {
        accion::PERMITIR => true,
        accion::ANOTAR => {
            nv::eprintln!("linux: seccomp: el proceso {} hizo la llamada {}", h.proceso.pid, n);
            true
        }
        accion::ERROR => contestar(-i64::from(dato.min(4095))),
        accion::TRAMPA => {
            // Como si no se hubiera hecho: `rax` sigue con el número.
            contestar(n);
            sin_llamada(h);
            senales::forzar(h, aviso(1, dato as i32, r.rip, n));
            false
        }
        accion::RASTREAR => {
            if !ptrace::seccomp(h, dato as u16) {
                return contestar(-i64::from(Errno::ENOSYS.0));
            }
            // Quien lo sigue pudo quitarla cambiando el número por -1.
            // SEGURIDAD: en el propio hilo; la referencia no sale de aquí.
            !h.debe_morir() && unsafe { h.propio() }.llamada >= 0
        }
        // Nadie escucha: aquí no hay `SECCOMP_FILTER_FLAG_NEW_LISTENER`.
        accion::AVISAR => contestar(-i64::from(Errno::ENOSYS.0)),
        accion::MATAR_HILO => {
            matar_hilo(h, num::SYS);
            false
        }
        _ => {
            fin::terminar_proceso(h, num::SYS);
            false
        }
    }
}

/// `SIGSYS` de una llamada que no se hizo.
pub fn aviso(codigo: i32, errno: i32, rip: u64, n: i64) -> Info {
    let mut i = Info::de_fallo(num::SYS, codigo, rip);
    i.errno = errno;
    i.datos[1] = n as u32 as u64 | u64::from(ARQUITECTURA) << 32;
    i
}

/// La llamada en curso no se hizo: no hay nada que repetir.
pub fn sin_llamada(h: &Hilo) {
    // SEGURIDAD: en el propio hilo; la referencia no sale de aquí.
    unsafe { h.propio() }.llamada = -1;
}

/// Termina solo este hilo.
fn matar_hilo(h: &Hilo, senal: i32) {
    h.datos.codigo.store(senal, Ordering::SeqCst);
    h.morir.store(true, Ordering::SeqCst);
}

// ---------------------------------------------------------------------------
// Ponerlos
// ---------------------------------------------------------------------------

const EN_TODOS: u32 = 1;
const ANOTAR_TODO: u32 = 2;
const SIN_MITIGAR: u32 = 4;
const EN_TODOS_ESRCH: u32 = 16;

/// `seccomp(orden, banderas, argumentos)`.
pub fn atender(h: &Hilo, orden: u32, banderas: u32, dir: u64) -> Res {
    match orden {
        0 if banderas != 0 || dir != 0 => Err(Errno::EINVAL),
        0 => estricto(h),
        1 => filtrar(h, banderas, dir),
        2 => {
            if banderas != 0 {
                return Err(Errno::EINVAL);
            }
            match usuario::leer::<u32>(dir)? {
                accion::MATAR_PROCESO | accion::MATAR_HILO | accion::TRAMPA | accion::ERROR | accion::RASTREAR | accion::ANOTAR
                | accion::PERMITIR => Ok(0),
                _ => Err(Errno::EOPNOTSUPP),
            }
        }
        _ => Err(Errno::EINVAL),
    }
}

pub fn estricto(h: &Hilo) -> Res {
    let mut e = h.datos.filtros.tomar();
    if e.filtro.is_some() {
        return Err(Errno::EINVAL);
    }
    e.estricto = true;
    h.datos.vigilado.store(true, Ordering::SeqCst);
    Ok(0)
}

fn leer_programa(dir: u64) -> Res<Vec<Instruccion>> {
    let [n, donde] = usuario::leer::<[u64; 2]>(dir)?;
    let n = n as u16 as usize;
    if n == 0 || n > MAXIMO {
        return Err(Errno::EINVAL);
    }
    let crudas = usuario::leer_lista::<u64>(donde, n)?;
    Ok(crudas
        .iter()
        .map(|v| Instruccion { codigo: *v as u16, si: (*v >> 16) as u8, no: (*v >> 24) as u8, k: (*v >> 32) as u32 })
        .collect())
}

pub fn filtrar(h: &Hilo, banderas: u32, dir: u64) -> Res {
    // Un oyente en otro proceso (`NEW_LISTENER`) no existe aquí.
    if banderas & !(EN_TODOS | ANOTAR_TODO | SIN_MITIGAR | EN_TODOS_ESRCH) != 0 {
        return Err(Errno::EINVAL);
    }
    let p = &h.proceso;
    if !p.no_privilegios_nuevos.load(Ordering::SeqCst) && !h.credenciales().puede_en_su_espacio(PUEDE_ADMINISTRAR) {
        return Err(Errno::EACCES);
    }
    let programa = leer_programa(dir)?;
    let base = h.datos.filtros.tomar().clone();
    if base.estricto {
        return Err(Errno::EINVAL);
    }
    let nuevo = Filtro::nuevo(programa, base.filtro.clone())?;
    let otros: Vec<Arc<Hilo>> = if banderas & EN_TODOS != 0 {
        p.hilos().into_iter().filter(|o| o.tid != h.tid && !o.debe_morir()).collect()
    } else {
        Vec::new()
    };
    // Un hilo que tomó otro camino no se puede igualar a este.
    for o in &otros {
        let suyo = o.datos.filtros.tomar().clone();
        let mut f = base.filtro.as_ref();
        let mut va_detras = !suyo.estricto && suyo.filtro.is_none();
        while let Some(x) = f {
            va_detras |= suyo.filtro.as_ref().is_some_and(|s| Arc::ptr_eq(s, x));
            f = x.anterior.as_ref();
        }
        if !va_detras {
            return if banderas & EN_TODOS_ESRCH != 0 { Err(Errno::ESRCH) } else { Ok(i64::from(o.tid_visto)) };
        }
    }
    let poner = |o: &Hilo| {
        o.datos.filtros.tomar().filtro = Some(nuevo.clone());
        o.datos.vigilado.store(true, Ordering::SeqCst);
    };
    poner(h);
    for o in &otros {
        poner(o);
    }
    Ok(0)
}

/// Un hilo nuevo sigue los mismos filtros. Quien lo crea lo llama ya con el
/// hilo en la lista de su proceso: si a la vez otro los cambió para todos, se
/// vuelve a copiar.
pub fn heredar(padre: &Hilo, hijo: &Hilo) {
    loop {
        let e = padre.datos.filtros.tomar().clone();
        if !e.activo() {
            return;
        }
        *hijo.datos.filtros.tomar() = e.clone();
        hijo.datos.vigilado.store(true, Ordering::SeqCst);
        if padre.datos.filtros.tomar().es(&e.filtro) {
            return;
        }
    }
}
