//! `NETLINK_SOCK_DIAG`: lo que `ss` pregunta de los sockets de Internet y de
//! los locales. Los datos son las mismas filas que dan `/proc/net/*`.

use alloc::sync::Arc;
use alloc::vec::Vec;

use ::red::DirSocket;

use crate::errno::{Errno, Res};
use crate::procesos::espacios::EspacioRed;

use super::super::textos::bytes_de;
use super::super::{Fila, FilaUnix, af, filas, inet};
use super::{Mensaje, PARTE, VOLCADO, atributos, palabra};

const POR_FAMILIA: u16 = 20;
const DESTRUIR: u16 = 21;

const TCP: u8 = 6;
const UDP: u8 = 17;

/// La galleta que vale por cualquiera (`INET_DIAG_NOCOOKIE`).
const CUALQUIERA: [u8; 8] = [0xff; 8];

pub(super) fn responder(red: Option<&Arc<EspacioRed>>, tipo: u16, banderas: u16, sec: u32, puerto: u32, cuerpo: &[u8]) -> Res<Vec<Vec<u8>>> {
    match tipo {
        POR_FAMILIA => {}
        DESTRUIR => return Err(Errno::EOPNOTSUPP),
        _ => return Err(Errno::EINVAL),
    }
    let volcado = banderas & VOLCADO == VOLCADO;
    let marcas = if volcado { PARTE } else { 0 };
    match i32::from(*cuerpo.first().ok_or(Errno::EINVAL)?) {
        f @ (af::INET | af::INET6) => internet(red, f == af::INET6, volcado, marcas, sec, puerto, cuerpo),
        af::UNIX => locales(red, volcado, marcas, sec, puerto, cuerpo),
        _ => Err(Errno::ENOENT),
    }
}

/// La galleta de un socket: su inodo, que no se repite.
fn galleta(inodo: u64) -> [u8; 8] {
    inodo.to_le_bytes()
}

fn enteros(v: &[u32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

/// `SK_MEMINFO_*`.
fn memoria(rx: usize, recepcion: usize, tx: usize, envio: usize) -> Vec<u8> {
    enteros(&[rx as u32, recepcion as u32, tx as u32, envio as u32, 0, tx as u32, 0, 0, 0])
}

/// Un socket de Internet como lo nombra `inet_diag`.
struct Extremos {
    v6: bool,
    local: [u8; 16],
    remoto: [u8; 16],
    puerto: u16,
    puerto_remoto: u16,
}

impl Extremos {
    fn de(v6: bool, local: &DirSocket, remoto: Option<&DirSocket>) -> Extremos {
        Extremos {
            v6,
            local: bytes_de(v6, local),
            remoto: remoto.map_or([0; 16], |r| bytes_de(v6, r)),
            puerto: local.puerto,
            puerto_remoto: remoto.map_or(0, |r| r.puerto),
        }
    }

    /// `inet_diag_sockid`, sin la galleta.
    fn nombre(&self) -> Vec<u8> {
        let mut v = self.puerto.to_be_bytes().to_vec();
        v.extend_from_slice(&self.puerto_remoto.to_be_bytes());
        v.extend_from_slice(&self.local);
        v.extend_from_slice(&self.remoto);
        v.extend_from_slice(&[0; 4]);
        v
    }
}

/// `INET_DIAG_BC_S_COND` y `D_COND`: familia, prefijo, puerto y dirección.
fn cumple(c: &[u8], v6: bool, ip: &[u8; 16], puerto: u16) -> bool {
    let Some(&[familia, prefijo, _, _]) = c.get(..4) else { return false };
    let pedido = palabra(c, 4) as i32;
    if pedido != -1 && pedido != i32::from(puerto) {
        return false;
    }
    if prefijo == 0 {
        return true;
    }
    let mapeada = v6 && ip[..10] == [0; 10] && ip[10..12] == [0xff; 2];
    let suya: &[u8] = match i32::from(familia) {
        af::INET if !v6 => &ip[..4],
        af::INET if mapeada => &ip[12..],
        af::INET6 if v6 => ip,
        _ => return false,
    };
    let bits = usize::from(prefijo);
    let Some(dada) = c.get(8..8 + bits.div_ceil(8)).filter(|_| bits <= suya.len() * 8) else { return false };
    dada.iter().zip(suya).enumerate().all(|(k, (a, b))| (a ^ b) & (0xffu8 << (8 - (bits - k * 8).min(8))) == 0)
}

/// El programa de filtro de `ss` (`INET_DIAG_REQ_BYTECODE`): pasa si llega justo
/// al final. Lo que mira aparato, marca, cgroup o puerto automático no está.
fn pasa(programa: &[u8], e: &Extremos) -> Res<bool> {
    let mut desde = 0;
    while desde < programa.len() {
        let o = &programa[desde..];
        if o.len() < 4 {
            return Err(Errno::EINVAL);
        }
        // El puerto de una comparación va en la operación que sigue.
        let puerto = || o.get(6..8).map(|b| u16::from_le_bytes([b[0], b[1]])).ok_or(Errno::EINVAL);
        let si = match o[0] {
            0 => true,
            1 => false,
            2 => e.puerto >= puerto()?,
            3 => e.puerto <= puerto()?,
            4 => e.puerto_remoto >= puerto()?,
            5 => e.puerto_remoto <= puerto()?,
            7 => cumple(&o[4..], e.v6, &e.local, e.puerto),
            8 => cumple(&o[4..], e.v6, &e.remoto, e.puerto_remoto),
            11 => e.puerto == puerto()?,
            12 => e.puerto_remoto == puerto()?,
            _ => return Err(Errno::EOPNOTSUPP),
        };
        let salto = if si { usize::from(o[1]) } else { usize::from(u16::from_le_bytes([o[2], o[3]])) };
        if salto == 0 {
            return Err(Errno::EINVAL);
        }
        desde += salto;
    }
    Ok(desde == programa.len())
}

/// `inet_diag_req_v2`: de todos los sockets, o el de unos extremos.
fn internet(red: Option<&Arc<EspacioRed>>, v6: bool, volcado: bool, marcas: u16, sec: u32, puerto: u32, cuerpo: &[u8]) -> Res<Vec<Vec<u8>>> {
    if cuerpo.len() < 56 {
        return Err(Errno::EINVAL);
    }
    let (protocolo, extensiones) = (cuerpo[1], cuerpo[2]);
    if !matches!(protocolo, TCP | UDP) {
        return Err(Errno::ENOENT);
    }
    let estados = palabra(cuerpo, 4);
    let pedido = &cuerpo[8..56];
    let programa = atributos(&cuerpo[56..]).find(|a| a.0 == 1).map(|a| a.1);
    let quiere = |atributo: u8| extensiones & (1 << (atributo - 1)) != 0;
    let mut salida = Vec::new();
    for f in filas(red) {
        let (e, estado, tx, rx, uid, inodo, envio, recepcion, conexion) = match f {
            Fila::Tcp { v6: f6, local, remoto, estado, tx, rx, uid, inodo, envio, recepcion, conexion } if protocolo == TCP && f6 == v6 => {
                (Extremos::de(v6, &local, remoto.as_ref()), estado, tx, rx, uid, inodo, envio, recepcion, conexion)
            }
            Fila::Udp { v6: f6, local, remoto, rx, uid, inodo, envio, recepcion } if protocolo == UDP && f6 == v6 => {
                let estado = if remoto.is_some() { 1 } else { 7 };
                (Extremos::de(v6, &local, remoto.as_ref()), estado, 0, rx, uid, inodo, envio, recepcion, None)
            }
            _ => continue,
        };
        let nombre = e.nombre();
        if volcado {
            if estados & (1 << estado) == 0 {
                continue;
            }
            if let Some(p) = programa
                && !pasa(p, &e)?
            {
                continue;
            }
        } else {
            // Puertos y direcciones tal como se pidieron.
            if nombre[..36] != pedido[..36] {
                continue;
            }
            if pedido[40..48] != CUALQUIERA && pedido[40..48] != galleta(inodo) {
                return Err(Errno::ESTALE);
            }
        }
        let mut c = alloc::vec![if v6 { af::INET6 as u8 } else { af::INET as u8 }, estado, 0, 0];
        c.extend_from_slice(&nombre);
        c.extend_from_slice(&galleta(inodo));
        c.extend_from_slice(&enteros(&[0, rx as u32, tx as u32, uid, inodo as u32]));
        let mut m = Mensaje::nuevo(POR_FAMILIA, marcas, sec, puerto, &c);
        // INET_DIAG_MEMINFO: rmem, wmem, fmem y tmem.
        if quiere(1) {
            m.atributo(1, &enteros(&[rx as u32, tx as u32, 0, tx as u32]));
        }
        // INET_DIAG_INFO y INET_DIAG_CONG, de TCP.
        if protocolo == TCP && quiere(2) {
            // Si el servicio no contesta, la fila va sin este dato.
            if let Ok(i) = inet::informacion(estado, conexion) {
                m.atributo(2, &i);
            }
        }
        if protocolo == TCP && quiere(4) {
            m.atributo(4, b"cubic\0");
        }
        // INET_DIAG_SKMEMINFO.
        if quiere(7) {
            m.atributo(7, &memoria(rx, recepcion, tx, envio));
        }
        salida.push(m.terminar());
        if !volcado {
            return Ok(salida);
        }
    }
    if volcado { Ok(salida) } else { Err(Errno::ENOENT) }
}

/// `unix_diag_req`: de todos, o el de un inodo.
fn locales(red: Option<&Arc<EspacioRed>>, volcado: bool, marcas: u16, sec: u32, puerto: u32, cuerpo: &[u8]) -> Res<Vec<Vec<u8>>> {
    if cuerpo.len() < 24 {
        return Err(Errno::EINVAL);
    }
    let (estados, pedido, mostrar) = (palabra(cuerpo, 4), palabra(cuerpo, 8), palabra(cuerpo, 12));
    if !volcado && pedido == 0 {
        return Err(Errno::EINVAL);
    }
    let mut salida = Vec::new();
    for f in filas(red) {
        let Fila::Unix(FilaUnix { tipo, escuchando, conectado, ruta, inodo, uid, par, rx, tx, esperan, apagado, envio, recepcion }) = f else {
            continue;
        };
        let estado: u8 = if escuchando { 10 } else if conectado { 1 } else { 7 };
        if volcado {
            if estados & (1 << estado) == 0 {
                continue;
            }
        } else {
            if inodo as u32 != pedido {
                continue;
            }
            if cuerpo[16..24] != CUALQUIERA && cuerpo[16..24] != galleta(inodo) {
                return Err(Errno::ESTALE);
            }
        }
        let mut c = alloc::vec![af::UNIX as u8, tipo as u8, estado, 0];
        c.extend_from_slice(&(inodo as u32).to_le_bytes());
        c.extend_from_slice(&galleta(inodo));
        let mut m = Mensaje::nuevo(POR_FAMILIA, marcas, sec, puerto, &c);
        // UDIAG_SHOW_NAME, PEER, ICONS, RQLEN, MEMINFO y UID.
        if mostrar & 0x01 != 0 && !ruta.is_empty() {
            m.atributo(0, &ruta);
        }
        if mostrar & 0x04 != 0 && par != 0 {
            m.atributo(2, &(par as u32).to_le_bytes());
        }
        if mostrar & 0x08 != 0 && escuchando {
            m.atributo(3, &esperan.iter().flat_map(|&i| (i as u32).to_le_bytes()).collect::<Vec<u8>>());
        }
        if mostrar & 0x10 != 0 {
            m.atributo(4, &enteros(&[rx as u32, tx as u32]));
        }
        if mostrar & 0x20 != 0 {
            let (entrada, salida) = if escuchando { (0, 0) } else { (rx, tx) };
            m.atributo(5, &memoria(entrada, recepcion, salida, envio));
        }
        m.atributo(6, &[apagado]);
        if mostrar & 0x40 != 0 {
            m.atributo(7, &uid.to_le_bytes());
        }
        salida.push(m.terminar());
        if !volcado {
            return Ok(salida);
        }
    }
    if volcado { Ok(salida) } else { Err(Errno::ENOENT) }
}
