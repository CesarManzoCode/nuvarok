//! Parte en tramas de tamaño normal los paquetes TCP grandes que manda el otro
//! equipo: por el cable van de hasta 64 KiB, y la red de este espera los de
//! 1500.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

const ETHERNET: usize = 14;
const TRAMA_MAXIMA: usize = ETHERNET + 1500;
const IPV4: u16 = 0x0800;
const IPV6: u16 = 0x86DD;
const TCP: u8 = 6;
const BANDERA_FIN: u8 = 0x01;
const BANDERA_PSH: u8 = 0x08;
const BANDERA_CWR: u8 = 0x80;

fn u16_en(b: &[u8], n: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*b.get(n)?, *b.get(n + 1)?]))
}

/// Suma de Internet, sin complementar.
fn sumar(b: &[u8], mut s: u32) -> u32 {
    for par in b.chunks(2) {
        s = s.wrapping_add(u32::from(par[0]) << 8 | u32::from(par.get(1).copied().unwrap_or(0)));
    }
    s
}

fn cerrar(mut s: u32) -> [u8; 2] {
    while s >> 16 != 0 {
        s = (s & 0xFFFF) + (s >> 16);
    }
    (!(s as u16)).to_be_bytes()
}

/// Deja en `destino` la trama, partida si hace falta. Lo que no cabe y no se
/// sabe partir se entrega entero: quien lo reciba lo rechaza y lo cuenta.
pub fn partir(trama: Vec<u8>, destino: &mut VecDeque<Vec<u8>>) {
    if trama.len() <= TRAMA_MAXIMA || partir_tcp(&trama, destino).is_none() {
        destino.push_back(trama);
    }
}

fn partir_tcp(trama: &[u8], destino: &mut VecDeque<Vec<u8>>) -> Option<()> {
    let v4 = match u16_en(trama, 12)? {
        IPV4 => true,
        IPV6 => false,
        _ => return None,
    };
    let ip = trama.get(ETHERNET..)?;
    // Dónde empieza TCP y dónde termina el paquete, contados desde IP.
    let (tcp, fin) = if v4 {
        // Un fragmento no lleva el encabezado TCP que haría falta.
        if u16_en(ip, 6)? & 0x3FFF != 0 || *ip.get(9)? != TCP {
            return None;
        }
        (usize::from(ip[0] & 0xF) * 4, usize::from(u16_en(ip, 2)?))
    } else {
        if *ip.get(6)? != TCP {
            return None;
        }
        (40, 40 + usize::from(u16_en(ip, 4)?))
    };
    let paquete = ip.get(..fin)?;
    let datos = tcp + usize::from(*paquete.get(tcp + 12)? >> 4) * 4;
    if tcp < 20 || datos < tcp + 20 || datos >= fin {
        return None;
    }
    let por_trama = (TRAMA_MAXIMA - ETHERNET).checked_sub(datos).filter(|n| *n > 0)?;
    let secuencia = u32::from_be_bytes([paquete[tcp + 4], paquete[tcp + 5], paquete[tcp + 6], paquete[tcp + 7]]);
    let banderas = paquete[tcp + 13];
    let numero = u16_en(paquete, 4)?;
    let trozos = (fin - datos).div_ceil(por_trama);
    for (n, carga) in paquete[datos..].chunks(por_trama).enumerate() {
        let mut t = Vec::with_capacity(ETHERNET + datos + carga.len());
        t.extend_from_slice(&trama[..ETHERNET + datos]);
        t.extend_from_slice(carga);
        let p = &mut t[ETHERNET..];
        let largo = p.len();
        if v4 {
            p[2..4].copy_from_slice(&(largo as u16).to_be_bytes());
            p[4..6].copy_from_slice(&numero.wrapping_add(n as u16).to_be_bytes());
            p[10..12].fill(0);
            let suma = cerrar(sumar(&p[..tcp], 0));
            p[10..12].copy_from_slice(&suma);
        } else {
            p[4..6].copy_from_slice(&((largo - 40) as u16).to_be_bytes());
        }
        let s = secuencia.wrapping_add((n * por_trama) as u32);
        p[tcp + 4..tcp + 8].copy_from_slice(&s.to_be_bytes());
        let mut b = banderas;
        if n + 1 != trozos {
            b &= !(BANDERA_FIN | BANDERA_PSH);
        }
        if n != 0 {
            b &= !BANDERA_CWR;
        }
        p[tcp + 13] = b;
        p[tcp + 16..tcp + 18].fill(0);
        // La suma de TCP cubre también las direcciones, el protocolo y el largo.
        let direcciones = if v4 { 12..20 } else { 8..40 };
        let s = sumar(&p[direcciones], u32::from(TCP) + (largo - tcp) as u32);
        let suma = cerrar(sumar(&p[tcp..], s));
        p[tcp + 16..tcp + 18].copy_from_slice(&suma);
        destino.push_back(t);
    }
    Some(())
}
