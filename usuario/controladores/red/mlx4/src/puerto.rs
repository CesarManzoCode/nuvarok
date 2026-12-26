//! Órdenes sobre un puerto: iniciarlo, MTU y pausa, tabla de direcciones,
//! filtro de VLAN, enlace, contadores y despertar.

use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::red::{Contadores, EstadoEnlace, velocidades};

use crate::hcr::{Ordenes, b8, b32, b64, op, p8, p16, p32, p64};

pub fn iniciar(o: &mut Ordenes, puerto: u8) -> Result<(), Fallo> {
    o.simple(op::INIT_PORT, 0, u32::from(puerto), 0)
}

pub fn cerrar(o: &mut Ordenes, puerto: u8) -> Result<(), Fallo> {
    o.simple(op::CLOSE_PORT, 0, u32::from(puerto), 0)
}

/// `SET_PORT` de Ethernet: la parte va en los bits 15:8 del modificador.
fn poner(o: &mut Ordenes, puerto: u8, parte: u32, datos: &[u8]) -> Result<(), Fallo> {
    o.con_entrada(op::SET_PORT, 1, parte << 8 | u32::from(puerto), datos)
}

/// MTU de la trama más larga que entra, y pausa en los dos sentidos.
pub fn general(o: &mut Ordenes, puerto: u8, mtu: u16) -> Result<(), Fallo> {
    let mut d = [0u8; 40];
    // Valen la MTU y las dos pausas.
    p8(&mut d, 3, 0x7);
    // La trama entera: cabecera, etiqueta y CRC.
    p16(&mut d, 6, mtu.saturating_add(22));
    p8(&mut d, 8, 1 << 7);
    p8(&mut d, 12, 1 << 7);
    poner(o, puerto, 0, &d)
}

/// La tabla de direcciones del puerto (solo la función física).
pub fn tabla_mac(o: &mut Ordenes, puerto: u8, mac: u64) -> Result<(), Fallo> {
    let mut d = alloc::vec![0u8; 128 * 8];
    p64(&mut d, 0, mac | 1 << 63);
    poner(o, puerto, 2, &d)
}

/// Deja pasar solo las VLAN dadas; `None`, todas.
pub fn filtro_vlan(o: &mut Ordenes, puerto: u8, vlans: Option<&[u16]>) -> Result<(), Fallo> {
    // 4096 bits; la última palabra tiene las VLAN 0 a 31.
    let mut palabras = [if vlans.is_none() { u32::MAX } else { 0 }; 128];
    // La 0 es la de las tramas con solo prioridad.
    for v in vlans.into_iter().flatten().copied().chain([0]) {
        let v = usize::from(v & 0xfff);
        if let Some(p) = palabras.get_mut(127 - v / 32) {
            *p |= 1 << (v % 32);
        }
    }
    let mut d = alloc::vec![0u8; 512];
    for (i, p) in palabras.iter().enumerate() {
        p32(&mut d, i * 4, *p);
    }
    o.con_entrada(op::SET_VLAN_FLTR, 0, u32::from(puerto), &d)
}

/// Apaga el filtro de multidifusión del puerto: ya filtran los grupos.
pub fn sin_filtro_multi(o: &mut Ordenes, puerto: u8) -> Result<(), Fallo> {
    o.simple(op::SET_MCAST_FLTR, 1, u32::from(puerto), 0)
}

pub fn enlace(o: &mut Ordenes, puerto: u8) -> Result<EstadoEnlace, Fallo> {
    let d = o.con_salida(op::QUERY_PORT, 0, u32::from(puerto), 0x100)?;
    let arriba = b8(&d, 0) & 0x80 != 0;
    let velocidad = match b8(&d, 5) & 0x6f {
        0x00 | 0x01 => velocidades::G10,
        0x02 => velocidades::G1,
        0x04 => velocidades::M100,
        0x08 => velocidades::G20,
        0x40 => velocidades::G40,
        0x20 => 56_000,
        _ => 0,
    };
    Ok(EstadoEnlace { arriba, velocidad: if arriba { velocidad } else { 0 }, duplex: if arriba { 2 } else { 0 } })
}

/// Los contadores del puerto (solo la función física).
pub fn contadores(o: &mut Ordenes, puerto: u8) -> Result<Contadores, Fallo> {
    let d = o.con_salida(op::DUMP_ETH_STATS, 0, u32::from(puerto), 2988)?;
    // Nueve valores: ocho prioridades y sin VLAN.
    let suma = |base: usize, paso: usize| (0..9).fold(0u64, |s, i| s.wrapping_add(b64(&d, base + i * paso)));
    let corto = |en: usize| u64::from(b32(&d, en));
    let largas = suma(648, 8);
    let rx_errores = [b64(&d, 1400), b64(&d, 1408), b64(&d, 1424), corto(2952), corto(2956), corto(2960), corto(2964)]
        .into_iter()
        .fold(largas, u64::wrapping_add);
    Ok(Contadores {
        rx_tramas: suma(1152, 24),
        rx_bytes: suma(952, 24),
        rx_errores,
        rx_perdidas: corto(2968),
        tx_tramas: suma(2712, 24),
        tx_bytes: suma(2488, 24),
        tx_errores: suma(2152, 8),
        interrupciones: 0,
        otros: Vec::new(),
    })
}

/// Despertar con el paquete mágico (solo la función física).
pub fn despertar(o: &mut Ordenes, puerto: u8, magico: bool) -> Result<(), Fallo> {
    // Modo "despertar" de `MOD_STAT_CFG`.
    let en = 5u32 << 28 | u32::from(puerto) << 8;
    let mut config = o.inmediata(op::MOD_STAT_CFG, 0x3, en, 0)?;
    // 61: mágico; 62: activado; 63: se está cambiando.
    config &= !(1 << 62 | 1 << 61);
    if magico {
        config |= 1 << 62 | 1 << 61;
    }
    o.simple(op::MOD_STAT_CFG, 0x1, en, config | 1 << 63)
}
