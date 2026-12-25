//! Las estructuras del ABI: direcciones, `msghdr` y los datos de control.

use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::archivo::Abierto;
use crate::errno::{Errno, Res};
use crate::hilo::Hilo;
use crate::procesos::espacios;
use crate::usuario;

use super::msg;

/// Quién manda algo por un socket local, con su número de la distribución.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Credencial {
    pub pid: i32,
    pub uid: u32,
    pub gid: u32,
}

/// Un dato de control.
pub(crate) enum Control {
    /// `SCM_RIGHTS`.
    Descriptores(Vec<Arc<Abierto>>),
    /// `SCM_CREDENTIALS`.
    Credencial(Credencial),
    /// `SCM_PIDFD`.
    Pidfd(i32),
    Otro { nivel: i32, clase: i32, datos: Vec<u8> },
}

/// Lo que acompaña a un envío.
#[derive(Default)]
pub(crate) struct Envio {
    pub destino: Option<Vec<u8>>,
    pub control: Vec<Control>,
    pub banderas: u32,
}

/// Lo que dio una recepción.
#[derive(Default)]
pub(crate) struct Recibido {
    /// Bytes copiados.
    pub n: usize,
    /// El largo del mensaje entero (mayor que `n` si se cortó).
    pub real: usize,
    pub nombre: Option<Vec<u8>>,
    pub control: Vec<Control>,
    /// `MSG_TRUNC`, `MSG_EOR`.
    pub banderas: u32,
}

impl Recibido {
    pub fn de(n: usize) -> Recibido {
        Recibido { n, real: n, ..Recibido::default() }
    }

    /// Un mensaje de `largo` bytes del que cupieron `n`.
    pub fn mensaje(n: usize, largo: usize) -> Recibido {
        Recibido { n, real: largo, banderas: if largo > n { msg::TRUNC } else { 0 }, ..Recibido::default() }
    }

    /// Lo que devuelve la llamada: con `MSG_TRUNC`, el largo entero.
    pub fn devuelto(&self, pedidas: u32) -> i64 {
        (if pedidas & msg::TRUNC != 0 { self.real } else { self.n }) as i64
    }
}

/// Un entero de una opción: 4 bytes o uno solo.
pub(crate) fn entero(v: &[u8]) -> Option<i32> {
    match v.get(..4) {
        Some(b) => b.try_into().ok().map(i32::from_le_bytes),
        None => v.first().map(|b| i32::from(*b)),
    }
}

/// Un `long` en `desde`.
pub(crate) fn largo(v: &[u8], desde: usize) -> Option<i64> {
    v.get(desde..desde + 8).and_then(|b| b.try_into().ok()).map(i64::from_le_bytes)
}

/// Una `sockaddr` del programa.
pub(crate) fn leer_direccion(dir: u64, largo: u64) -> Res<Vec<u8>> {
    let largo = largo as u32 as i32;
    if !(0..=128).contains(&largo) {
        return Err(Errno::EINVAL);
    }
    let mut v = alloc::vec![0u8; largo as usize];
    usuario::leer_bytes(dir, &mut v)?;
    Ok(v)
}

/// Copia una dirección con el largo en `dir_largo` (entrada: lo que cabe;
/// salida: lo que mide).
pub(crate) fn escribir_direccion(dir: u64, dir_largo: u64, nombre: &[u8]) -> Res<()> {
    let cabe: i32 = usuario::leer(dir_largo)?;
    let cabe = usize::try_from(cabe).map_err(|_| Errno::EINVAL)?;
    usuario::escribir_bytes(dir, &nombre[..nombre.len().min(cabe)])?;
    usuario::escribir(dir_largo, &(nombre.len() as u32))
}

/// `struct msghdr`.
pub(crate) struct Cabecera {
    pub nombre: u64,
    pub largo_nombre: u32,
    iov: u64,
    iovs: u64,
    pub control: u64,
    pub largo_control: u64,
}

impl Cabecera {
    pub fn leer(dir: u64) -> Res<Cabecera> {
        let [nombre, largo_nombre, iov, iovs, control, largo_control]: [u64; 6] = usuario::leer(dir)?;
        Ok(Cabecera { nombre, largo_nombre: largo_nombre as u32, iov, iovs, control, largo_control })
    }

    pub fn tramos(&self) -> Res<Vec<(u64, usize)>> {
        let cuantos = usize::try_from(self.iovs).map_err(|_| Errno::EMSGSIZE)?;
        if cuantos > 1024 {
            return Err(Errno::EMSGSIZE);
        }
        usuario::leer_iovec(self.iov, cuantos)
    }
}

/// Descriptores que viajan en un mensaje como mucho (`SCM_MAX_FD`).
const MAX_DESCRIPTORES: usize = 253;
const MAX_CONTROL: u64 = 20 * 1024;

/// Bytes de `struct cmsghdr`.
const CABECERA: usize = 16;

/// Los datos de control de un envío.
pub(crate) fn leer_control(h: &Hilo, dir: u64, largo: u64) -> Res<Vec<Control>> {
    let mut salida = Vec::new();
    if dir == 0 || largo < CABECERA as u64 {
        return Ok(salida);
    }
    if largo > MAX_CONTROL {
        return Err(Errno::ENOBUFS);
    }
    let mut todo = alloc::vec![0u8; largo as usize];
    usuario::leer_bytes(dir, &mut todo)?;
    let mut desde = 0usize;
    let mut descriptores = 0;
    while desde + CABECERA <= todo.len() {
        let n = self::largo(&todo, desde).and_then(|n| usize::try_from(n).ok()).ok_or(Errno::EINVAL)?;
        if n < CABECERA || n > todo.len() - desde {
            return Err(Errno::EINVAL);
        }
        let (Some(nivel), Some(clase)) = (entero(&todo[desde + 8..]), entero(&todo[desde + 12..])) else { return Err(Errno::EINVAL) };
        let datos = &todo[desde + CABECERA..desde + n];
        match (nivel, clase) {
            (1, 1) => {
                descriptores += datos.len() / 4;
                if descriptores > MAX_DESCRIPTORES {
                    return Err(Errno::EINVAL);
                }
                let tabla = h.descriptores();
                let mut lista = Vec::new();
                for fd in datos.chunks_exact(4) {
                    lista.push(tabla.obtener(entero(fd).ok_or(Errno::EINVAL)?)?);
                }
                salida.push(Control::Descriptores(lista));
            }
            (1, 2) => {
                if datos.len() != 12 {
                    return Err(Errno::EINVAL);
                }
                let (Some(pid), Some(uid), Some(gid)) = (entero(datos), entero(&datos[4..]), entero(&datos[8..])) else {
                    return Err(Errno::EINVAL);
                };
                let c = h.credenciales();
                let (uid, gid) = (espacios::uid_global(h, uid as u32)?, espacios::gid_global(h, gid as u32)?);
                // Mentir sobre quién se es pide `CAP_SYS_ADMIN`, `CAP_SETUID` o `CAP_SETGID`.
                let pid = h.global(pid)?;
                let de_procesos = h.proceso.espacio.as_ref().and_then(|e| e.dueno.clone());
                if pid != h.proceso.pid && !espacios::puede_sobre(&c, de_procesos.as_ref(), 21)
                    || ![c.uid, c.euid, c.suid].contains(&uid) && !c.puede_en_su_espacio(7)
                    || ![c.gid, c.egid, c.sgid].contains(&gid) && !c.puede_en_su_espacio(6)
                {
                    return Err(Errno::EPERM);
                }
                salida.push(Control::Credencial(Credencial { pid, uid, gid }));
            }
            _ => salida.push(Control::Otro { nivel, clase, datos: datos.to_vec() }),
        }
        desde += (n + 7) & !7;
    }
    Ok(salida)
}

/// Escribe los datos de control: cuánto se usó y si algo no cupo. Los
/// descriptores que caben se instalan en la tabla.
pub(crate) fn escribir_control(h: &Hilo, dir: u64, cabe: u64, lista: Vec<Control>, cerrar_al_ejecutar: bool) -> Res<(usize, bool)> {
    let cabe = if dir == 0 { 0 } else { cabe.min(1 << 20) as usize };
    let mut usado = 0usize;
    let mut cortado = false;
    for c in lista {
        let libre = cabe - usado;
        if libre < CABECERA {
            cortado = true;
            break;
        }
        let (nivel, clase, datos) = match c {
            Control::Descriptores(abiertos) => {
                let caben = ((libre - CABECERA) / 4).min(abiertos.len());
                cortado |= caben < abiertos.len();
                let limite = h.proceso.limites.tomar().0[crate::sistema::limite::DESCRIPTORES].0;
                let tabla = h.descriptores();
                let mut fds = Vec::new();
                for a in abiertos.into_iter().take(caben) {
                    match tabla.poner(a, cerrar_al_ejecutar, 0, limite) {
                        Ok(fd) => fds.extend_from_slice(&fd.to_le_bytes()),
                        Err(_) => {
                            cortado = true;
                            break;
                        }
                    }
                }
                if fds.is_empty() {
                    continue;
                }
                (1, 1, fds)
            }
            Control::Credencial(c) => {
                let mut v = h.visto(c.pid).to_le_bytes().to_vec();
                v.extend_from_slice(&espacios::uid_visto(h, c.uid).to_le_bytes());
                v.extend_from_slice(&espacios::gid_visto(h, c.gid).to_le_bytes());
                (1, 2, v)
            }
            Control::Pidfd(pid) => {
                let Some(p) = crate::proceso::TABLA.proceso(pid) else { continue };
                if libre < CABECERA + 4 {
                    cortado = true;
                    continue;
                }
                let limite = h.proceso.limites.tomar().0[crate::sistema::limite::DESCRIPTORES].0;
                let abierto = Abierto::nuevo(crate::eventos::pidfd(&p), crate::archivo::o::LEER_ESCRIBIR, None);
                match h.descriptores().poner(abierto, true, 0, limite) {
                    Ok(fd) => (1, 4, fd.to_le_bytes().to_vec()),
                    Err(_) => {
                        cortado = true;
                        continue;
                    }
                }
            }
            Control::Otro { nivel, clase, datos } => (nivel, clase, datos),
        };
        let n = datos.len().min(libre - CABECERA);
        cortado |= n < datos.len();
        let mut v = ((CABECERA + n) as u64).to_le_bytes().to_vec();
        v.extend_from_slice(&nivel.to_le_bytes());
        v.extend_from_slice(&clase.to_le_bytes());
        v.extend_from_slice(&datos[..n]);
        usuario::escribir_bytes(dir + usado as u64, &v)?;
        usado = (usado + ((CABECERA + n + 7) & !7)).min(cabe);
    }
    Ok((usado, cortado))
}
