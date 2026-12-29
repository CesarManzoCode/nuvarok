//! `sockaddr_in` y `sockaddr_in6`, y el origen con que se saldría a un destino.

use alloc::vec::Vec;

use ::red::DirSocket;
use ::red::trama::DirIp;
use ::red::trama6::{es_mapeada_v4, mapear_v4};

use crate::errno::{Errno, Res};

use super::super::{cliente, errno_de, interfaces};

pub(in crate::red) const AF_INET: u16 = 2;
pub(in crate::red) const AF_INET6: u16 = 10;

pub(in crate::red) fn familia(b: &[u8]) -> Res<u16> {
    match b {
        [a, b, ..] => Ok(u16::from_le_bytes([*a, *b])),
        _ => Err(Errno::EINVAL),
    }
}

/// La dirección tal como la dio el programa (una mapeada sigue siendo v6).
/// `v6` = el socket es `AF_INET6`.
pub(in crate::red) fn leer(v6: bool, b: &[u8]) -> Res<DirSocket> {
    match familia(b)? {
        AF_INET => {
            if b.len() < 16 {
                return Err(Errno::EINVAL);
            }
            Ok(DirSocket::v4([b[4], b[5], b[6], b[7]], u16::from_be_bytes([b[2], b[3]])))
        }
        AF_INET6 if v6 => {
            if b.len() < 24 {
                return Err(Errno::EINVAL);
            }
            let mut ip = [0; 16];
            ip.copy_from_slice(&b[8..24]);
            let mut ambito = 0;
            // El ámbito solo cuenta en lo que es de un enlace.
            if (ip[0] == 0xfe && ip[1] & 0xc0 == 0x80) || (ip[0] == 0xff && ip[1] & 0x0f <= 2) {
                ambito = b.get(24..28).and_then(|x| x.try_into().ok()).map_or(0, u32::from_le_bytes);
                ambito = interfaces::id_de(ambito);
            }
            Ok(DirSocket::v6_ambito(ip, u16::from_be_bytes([b[2], b[3]]), ambito))
        }
        _ => Err(Errno::EAFNOSUPPORT),
    }
}

/// Un destino: una mapeada pasa a IPv4 y «cualquiera» es esta máquina.
pub(in crate::red) fn destino(v6: bool, solo_v6: bool, b: &[u8]) -> Res<DirSocket> {
    let mut d = leer(v6, b)?;
    match d.ip {
        DirIp::V4(a) => {
            if v6 && solo_v6 {
                return Err(Errno::ENETUNREACH);
            }
            if a == [0; 4] {
                d.ip = DirIp::V4([127, 0, 0, 1]);
            }
        }
        DirIp::V6(a) if es_mapeada_v4(&a) => {
            if solo_v6 {
                return Err(Errno::ENETUNREACH);
            }
            let cuatro = [a[12], a[13], a[14], a[15]];
            d.ip = DirIp::V4(if cuatro == [0; 4] { [127, 0, 0, 1] } else { cuatro });
        }
        DirIp::V6(a) if a == [0; 16] => {
            let mut lazo = [0; 16];
            lazo[15] = 1;
            d.ip = DirIp::V6(lazo);
        }
        DirIp::V6(_) => {}
    }
    Ok(d)
}

pub(in crate::red) fn sin_especificar(d: &DirSocket) -> bool {
    match d.ip {
        DirIp::V4(a) => a == [0; 4],
        DirIp::V6(a) => a == [0; 16],
    }
}

/// La `sockaddr` de un socket de esa familia.
pub(in crate::red) fn escribir(v6: bool, d: &DirSocket) -> Vec<u8> {
    let mut v = if v6 { AF_INET6 } else { AF_INET }.to_le_bytes().to_vec();
    v.extend_from_slice(&d.puerto.to_be_bytes());
    if v6 {
        let ip = match d.ip {
            DirIp::V4(a) if a == [0; 4] => [0; 16],
            DirIp::V4(a) => mapear_v4(&a),
            DirIp::V6(a) => a,
        };
        v.extend_from_slice(&[0; 4]);
        v.extend_from_slice(&ip);
        v.extend_from_slice(&interfaces::indice_de(d.ambito).to_le_bytes());
    } else {
        let ip = match d.ip {
            DirIp::V4(a) => a,
            DirIp::V6(_) => [0; 4],
        };
        v.extend_from_slice(&ip);
        v.extend_from_slice(&[0; 8]);
    }
    v
}

/// «Cualquiera» de la familia del socket.
pub(in crate::red) fn ninguna(v6: bool, puerto: u16) -> DirSocket {
    if v6 { DirSocket::v6([0; 16], puerto) } else { DirSocket::v4([0; 4], puerto) }
}

pub(in crate::red) fn es_grupo(ip: DirIp) -> bool {
    match ip {
        DirIp::V4(a) => a[0] & 0xf0 == 0xe0,
        DirIp::V6(a) => a[0] == 0xff,
    }
}

/// La dirección propia con que se saldría hacia `d`, según `red`.
pub(in crate::red) fn origen_hacia(d: DirSocket) -> Res<DirIp> {
    let c = cliente().ok_or(Errno::ENETDOWN)?;
    let lista = c.ordenar_direcciones(&[d]).map_err(errno_de)?;
    lista.first().map(|x| x.origen).ok_or(Errno::ENETUNREACH)
}

/// `true` si la dirección es de esta máquina (o sirve para escuchar en ella).
pub(in crate::red) fn es_propia(d: &DirSocket) -> bool {
    if sin_especificar(d) || es_grupo(d.ip) {
        return true;
    }
    match d.ip {
        DirIp::V4(a) => {
            a[0] == 127
                || a == [255; 4]
                || interfaces::foto().iter().flat_map(|i| i.direcciones.iter()).any(|x| !x.v6 && (x.ip[..4] == a || x.difusion == Some(a)))
        }
        DirIp::V6(a) => interfaces::foto().iter().flat_map(|i| i.direcciones.iter()).any(|x| x.v6 && x.ip == a),
    }
}

/// `true` si es la difusión limitada o la de alguna red propia.
pub(in crate::red) fn es_difusion(ip: DirIp) -> bool {
    match ip {
        DirIp::V4(a) => a == [255; 4] || interfaces::foto().iter().flat_map(|i| i.direcciones.iter()).any(|x| x.difusion == Some(a)),
        DirIp::V6(_) => false,
    }
}
