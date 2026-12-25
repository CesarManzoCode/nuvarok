//! Colas de mensajes de System V (`msgget`, `msgsnd`, `msgrcv`, `msgctl`).

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

use biblioteca::sinc::Mutex;

use super::base::{self, ceros};
use super::ipc::{self, Objeto, Permisos};
use crate::errno::{Errno, Res};
use crate::espera::{Cola, esperar, ev};
use crate::hilo::Hilo;
use crate::usuario;

/// `MSGMAX`, `MSGMNB` y el tope de quien puede subirlo.
const MENSAJE_MAXIMO: u64 = 8192;
const COLA_MAXIMA: u64 = 16384;
const COLA_TOPE: u64 = 1 << 24;
const TRUNCAR: u32 = 0o10000;
const SALVO: u32 = 0o20000;
const COPIAR: u32 = 0o40000;
const STAT_INDICE: i32 = 11;
const INFORMACION: i32 = 12;
const STAT_CUALQUIERA: i32 = 13;
const CAP_SYS_RESOURCE: u32 = 24;

struct Datos {
    permisos: Permisos,
    mensajes: VecDeque<(i64, Vec<u8>)>,
    bytes: u64,
    maximo: u64,
    enviado: u64,
    recibido: u64,
    cambio: u64,
    remitente: i32,
    destinatario: i32,
    borrado: bool,
}

pub struct Buzon {
    datos: Mutex<Datos>,
    cola: Cola,
}

impl Objeto for Buzon {
    fn permisos(&self) -> Permisos {
        self.datos.tomar().permisos
    }
}

impl Buzon {
    pub fn linea(&self, id: i32, t: &mut String) {
        let d = self.datos.tomar();
        let p = d.permisos;
        let _ = writeln!(
            t,
            "{:10} {:10}  {:4o}  {:10} {:10} {:5} {:5} {:5} {:5} {:5} {:5} {:10} {:10} {:10}",
            p.clave, id, p.modo, d.bytes, d.mensajes.len(), d.remitente, d.destinatario, p.uid, p.gid, p.cuid, p.cgid,
            d.enviado, d.recibido, d.cambio
        );
    }

    /// `msqid64_ds` (120 bytes).
    fn crudo(&self, h: &Hilo, id: i32) -> [u64; 15] {
        let d = self.datos.tomar();
        let mut r = [0u64; 15];
        r[..6].copy_from_slice(&d.permisos.crudo(h, id));
        r[6] = d.enviado;
        r[7] = d.recibido;
        r[8] = d.cambio;
        r[9] = d.bytes;
        r[10] = d.mensajes.len() as u64;
        r[11] = d.maximo;
        r[12] = u64::from(h.visto(d.remitente) as u32) | u64::from(h.visto(d.destinatario) as u32) << 32;
        r
    }
}

pub fn msgget(h: &Hilo, clave: i32, banderas: u32) -> Res {
    ipc::de_hilo(h).mensajes.obtener(h, clave, banderas, |_| Ok(()), |permisos| {
        let datos = Datos {
            permisos,
            mensajes: VecDeque::new(),
            bytes: 0,
            maximo: COLA_MAXIMA,
            enviado: 0,
            recibido: 0,
            cambio: ipc::ahora(),
            remitente: 0,
            destinatario: 0,
            borrado: false,
        };
        Ok(Buzon { datos: Mutex::new(datos), cola: Cola::nueva() })
    })
}

pub fn msgsnd(h: &Hilo, id: i32, dir: u64, largo: u64, banderas: u32) -> Res {
    if largo > MENSAJE_MAXIMO {
        return Err(Errno::EINVAL);
    }
    let tipo = usuario::leer::<i64>(dir)?;
    if tipo < 1 {
        return Err(Errno::EINVAL);
    }
    let mut texto = ceros(largo as usize)?;
    usuario::leer_bytes(dir + 8, &mut texto)?;
    let b = ipc::de_hilo(h).mensajes.buscar(id)?;
    b.permisos().comprobar(h, ipc::ESCRIBIR)?;
    let mut texto = Some(texto);
    esperar(h, &[(&b.cola, ev::TODOS)], None, || {
        let mut d = b.datos.tomar();
        if d.borrado {
            return Some(Err(Errno::EIDRM));
        }
        // Los mensajes vacíos también ocupan: no puede haber más que bytes caben.
        if d.bytes + largo > d.maximo || d.mensajes.len() as u64 >= d.maximo {
            return (banderas & ipc::SIN_ESPERAR != 0).then_some(Err(Errno::EAGAIN));
        }
        let t = texto.take()?;
        d.bytes += largo;
        d.mensajes.push_back((tipo, t));
        d.enviado = ipc::ahora();
        d.remitente = h.proceso.pid;
        Some(Ok(()))
    })
    .map_err(base::sin_repetir)?;
    b.cola.despertar(ev::TODOS);
    Ok(0)
}

/// Cuál le toca a quien pide `tipo`.
fn elegir(m: &VecDeque<(i64, Vec<u8>)>, tipo: i64, banderas: u32) -> Option<usize> {
    if banderas & COPIAR != 0 {
        return usize::try_from(tipo).ok().filter(|i| *i < m.len());
    }
    match tipo {
        0 => (!m.is_empty()).then_some(0),
        t if t > 0 => m.iter().position(|(x, _)| (*x == t) != (banderas & SALVO != 0)),
        t => {
            let tope = t.checked_neg().unwrap_or(i64::MAX);
            m.iter().enumerate().filter(|(_, (x, _))| *x <= tope).min_by_key(|(i, (x, _))| (*x, *i)).map(|(i, _)| i)
        }
    }
}

pub fn msgrcv(h: &Hilo, id: i32, dir: u64, largo: u64, tipo: i64, banderas: u32) -> Res {
    if largo > i64::MAX as u64
        || banderas & COPIAR != 0 && (banderas & ipc::SIN_ESPERAR == 0 || banderas & SALVO != 0)
    {
        return Err(Errno::EINVAL);
    }
    let b = ipc::de_hilo(h).mensajes.buscar(id)?;
    b.permisos().comprobar(h, ipc::LEER)?;
    let (t, texto) = esperar(h, &[(&b.cola, ev::TODOS)], None, || {
        let mut d = b.datos.tomar();
        if d.borrado {
            return Some(Err(Errno::EIDRM));
        }
        let Some(i) = elegir(&d.mensajes, tipo, banderas) else {
            return (banderas & ipc::SIN_ESPERAR != 0).then_some(Err(Errno::ENOMSG));
        };
        if d.mensajes[i].1.len() as u64 > largo && banderas & TRUNCAR == 0 {
            return Some(Err(Errno::E2BIG));
        }
        if banderas & COPIAR != 0 {
            return Some(Ok(d.mensajes[i].clone()));
        }
        let (t, texto) = d.mensajes.remove(i)?;
        d.bytes -= texto.len() as u64;
        d.recibido = ipc::ahora();
        d.destinatario = h.proceso.pid;
        Some(Ok((t, texto)))
    })
    .map_err(base::sin_repetir)?;
    b.cola.despertar(ev::TODOS);
    let n = texto.len().min(usize::try_from(largo).unwrap_or(usize::MAX));
    usuario::escribir(dir, &t)?;
    usuario::escribir_bytes(dir + 8, &texto[..n])?;
    Ok(n as i64)
}

pub fn msgctl(h: &Hilo, id: i32, orden: i32, dir: u64) -> Res {
    let tabla = &ipc::de_hilo(h).mensajes;
    let orden = orden & !0x100;
    match orden {
        ipc::DATOS | INFORMACION => {
            // msgpool, msgmap, msgmax, msgmnb, msgmni, msgssz, msgtql y msgseg.
            let mut r = [512_000i32, 16384, MENSAJE_MAXIMO as i32, COLA_MAXIMA as i32, 32000, 16, 16384, 0xffff];
            if orden == INFORMACION {
                let todos = tabla.todos.tomar();
                r[0] = todos.len() as i32;
                r[1] = todos.values().map(|b| b.datos.tomar().mensajes.len() as i32).sum();
                r[6] = todos.values().map(|b| b.datos.tomar().bytes as i32).sum();
            }
            usuario::escribir(dir, &r)?;
            Ok(tabla.ultimo())
        }
        STAT_INDICE | STAT_CUALQUIERA => {
            let (real, b) = tabla.por_indice(id)?;
            if orden == STAT_INDICE {
                b.permisos().comprobar(h, ipc::LEER)?;
            }
            usuario::escribir(dir, &b.crudo(h, real))?;
            Ok(i64::from(real))
        }
        ipc::LEER_ESTADO => {
            let b = tabla.buscar(id)?;
            b.permisos().comprobar(h, ipc::LEER)?;
            usuario::escribir(dir, &b.crudo(h, id))?;
            Ok(0)
        }
        ipc::FIJAR => {
            let b = tabla.buscar(id)?;
            b.permisos().duenio(h)?;
            let crudo = usuario::leer::<[u64; 12]>(dir)?;
            let maximo = crudo[11];
            if maximo > COLA_TOPE || maximo > COLA_MAXIMA && !h.credenciales().puede(CAP_SYS_RESOURCE) {
                return Err(Errno::EPERM);
            }
            {
                let mut d = b.datos.tomar();
                d.permisos.fijar(h, &crudo[..6])?;
                d.maximo = maximo;
                d.cambio = ipc::ahora();
            }
            b.cola.despertar(ev::TODOS);
            Ok(0)
        }
        ipc::QUITAR => {
            let b = tabla.buscar(id)?;
            b.permisos().duenio(h)?;
            tabla.todos.tomar().remove(&id);
            b.datos.tomar().borrado = true;
            b.cola.despertar(ev::TODOS);
            Ok(0)
        }
        _ => Err(Errno::EINVAL),
    }
}
