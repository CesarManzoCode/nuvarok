//! Las formas de descriptor: la «avanzada» de la serie 82599/X540/X550 (y sus
//! funciones virtuales), la de la serie 700 (y `iavf`), y para recibir en la
//! serie 800, su descriptor flexible. Los campos salen de los encabezados de
//! datos que Intel publica en DPDK (I-077).

use crate::colas::{FormatoRx, FormatoTx, Leido, Paquete};

/// Ethernet avanzado (82598 en adelante, `ixgbe` e `ixgbevf`).
pub struct Avanzado;

const ADV_DTYP_CONTEXTO: u64 = 0x2 << 20;
const ADV_DTYP_DATOS: u64 = 0x3 << 20;
const ADV_EOP: u64 = 0x0100_0000;
const ADV_IFCS: u64 = 0x0200_0000;
const ADV_RS: u64 = 0x0800_0000;
const ADV_DEXT: u64 = 0x2000_0000;
const ADV_VLE: u64 = 0x4000_0000;
const ADV_TSE: u64 = 0x8000_0000;
const ADV_TUCMD_IPV4: u64 = 0x400;
const ADV_TUCMD_TCP: u64 = 0x800;
const ADV_POPTS_IXSM: u64 = 0x01 << 8;
const ADV_POPTS_TXSM: u64 = 0x02 << 8;
/// Errores que descartan la trama: CRC, largo, paquete, sobretamaño y corta.
const ADV_ERRORES: u64 = 0x3b00_0000;
const ADV_ERR_L4: u64 = 0x4000_0000;
const ADV_ERR_IP: u64 = 0x8000_0000;

impl FormatoTx for Avanzado {
    fn contexto(p: &Paquete) -> Option<[u64; 2]> {
        if p.vlan.is_none() && p.descarga.is_none() {
            return None;
        }
        let mut macip = u64::from(p.vlan.unwrap_or(0)) << 16;
        let mut tipo = ADV_DTYP_CONTEXTO | ADV_DEXT;
        let mut mss_l4 = 0u64;
        match p.descarga {
            Some(d) => {
                macip |= (d.l2 as u64) << 9 | d.l3 as u64;
                if !d.ipv6 {
                    tipo |= ADV_TUCMD_IPV4;
                }
                if d.tcp {
                    tipo |= ADV_TUCMD_TCP;
                }
                if let Some(mss) = d.mss {
                    mss_l4 = u64::from(mss) << 16 | (d.l4 as u64) << 8;
                }
            }
            None => macip |= 14 << 9,
        }
        Some([macip, tipo | mss_l4 << 32])
    }

    fn datos(p: &Paquete, bus: u64, largo: usize, fin: bool) -> [u64; 2] {
        let mut orden = largo as u64 | ADV_DTYP_DATOS | ADV_DEXT | ADV_IFCS;
        if fin {
            orden |= ADV_EOP | ADV_RS;
        }
        if p.vlan.is_some() {
            orden |= ADV_VLE;
        }
        let mut estado = 0u64;
        let mut carga = p.total as u64;
        if let Some(d) = p.descarga {
            estado |= ADV_POPTS_TXSM;
            if d.mss.is_some() {
                orden |= ADV_TSE;
                carga = p.total.saturating_sub(d.cabeceras()) as u64;
                if !d.ipv6 {
                    estado |= ADV_POPTS_IXSM;
                }
            }
        }
        // CC (bit 7): usar el contexto recién puesto.
        if p.vlan.is_some() || p.descarga.is_some() {
            estado |= 0x80;
        }
        estado |= (carga & 0x3ffff) << 14;
        [bus, orden | estado << 32]
    }

    fn terminado(q: [u64; 2]) -> bool {
        q[1] >> 32 & 1 != 0
    }
}

impl FormatoRx for Avanzado {
    const BYTES: usize = 16;

    fn vacio(bus: u64) -> [u64; 2] {
        [bus, 0]
    }

    fn leer(q: [u64; 4]) -> Option<Leido> {
        let estado = q[1] & 0xffff_ffff;
        if estado & 1 == 0 {
            return None;
        }
        Some(Leido {
            largo: (q[1] >> 32 & 0xffff) as usize,
            fin: estado & 2 != 0,
            error: estado & ADV_ERRORES != 0,
            // L4CS calculada y sin errores.
            suma_bien: estado & 0x20 != 0 && estado & (ADV_ERR_L4 | ADV_ERR_IP) == 0,
            vlan: (estado & 0x8 != 0).then_some((q[1] >> 48) as u16),
        })
    }
}

/// Envío de la serie 700, de la 800 y de las funciones virtuales `iavf`.
/// `ICRC`: la serie 700 quiere el bit de poner el CRC; en la 800 ese bit está
/// reservado y va en cero.
pub struct Cuarenta<const ICRC: bool>;

const C_DTYPE_CONTEXTO: u64 = 0x1;
const C_DTYPE_HECHO: u64 = 0xf;
const C_EOP: u64 = 0x1;
const C_RS: u64 = 0x2;
const C_ICRC: u64 = 0x4;
const C_VLAN: u64 = 0x8;
const C_IPV6: u64 = 0x20;
const C_IPV4: u64 = 0x40;
const C_IPV4_SUMA: u64 = 0x60;
const C_TCP: u64 = 0x100;
const C_UDP: u64 = 0x300;

impl<const ICRC: bool> FormatoTx for Cuarenta<ICRC> {
    fn contexto(p: &Paquete) -> Option<[u64; 2]> {
        let d = p.descarga?;
        let mss = d.mss?;
        let carga = p.total.saturating_sub(d.cabeceras()) as u64;
        // TSO, largo total de la carga y MSS.
        Some([0, C_DTYPE_CONTEXTO | 0x1 << 4 | (carga & 0x3ffff) << 30 | u64::from(mss) << 50])
    }

    fn datos(p: &Paquete, bus: u64, largo: usize, fin: bool) -> [u64; 2] {
        let mut orden = if ICRC { C_ICRC } else { 0 };
        if fin {
            orden |= C_EOP | C_RS;
        }
        if p.vlan.is_some() {
            orden |= C_VLAN;
        }
        let mut desplazamientos = 0u64;
        if let Some(d) = p.descarga {
            orden |= match (d.ipv6, d.mss) {
                (true, _) => C_IPV6,
                (false, Some(_)) => C_IPV4_SUMA,
                (false, None) => C_IPV4,
            };
            orden |= if d.tcp { C_TCP } else { C_UDP };
            // MAC en palabras de 2 bytes; IP y TCP/UDP en palabras de 4.
            desplazamientos = (d.l2 / 2) as u64 | ((d.l3 / 4) as u64) << 7 | ((d.l4 / 4) as u64) << 14;
        }
        let q = orden << 4 | desplazamientos << 16 | (largo as u64) << 34 | u64::from(p.vlan.unwrap_or(0)) << 48;
        [bus, q]
    }

    fn terminado(q: [u64; 2]) -> bool {
        q[1] & 0xf == C_DTYPE_HECHO
    }
}

/// Recepción de 16 bytes de la serie 700 y de `iavf`.
pub struct Cuarenta16;

impl FormatoRx for Cuarenta16 {
    const BYTES: usize = 16;

    fn vacio(bus: u64) -> [u64; 2] {
        [bus, 0]
    }

    fn leer(q: [u64; 4]) -> Option<Leido> {
        let e = q[1];
        if e & 1 == 0 {
            return None;
        }
        let fin = e & 2 != 0;
        // RXE (19), IPE (22), L4E (23) y sobretamaño (25).
        let error = e & (1 << 19 | 1 << 25) != 0;
        let suma_bien = e & 1 << 3 != 0 && e & (1 << 22 | 1 << 23 | 1 << 24) == 0;
        Some(Leido {
            largo: (e >> 38 & 0x3fff) as usize,
            fin,
            error: fin && error,
            suma_bien,
            vlan: (e & 1 << 2 != 0).then_some((q[0] >> 16) as u16),
        })
    }
}

/// El mismo descriptor en su tamaño de 32 bytes, el que la función física
/// programa en las colas de una función virtual.
pub struct Cuarenta32;

impl FormatoRx for Cuarenta32 {
    const BYTES: usize = 32;

    fn vacio(bus: u64) -> [u64; 2] {
        [bus, 0]
    }

    fn leer(q: [u64; 4]) -> Option<Leido> {
        Cuarenta16::leer(q)
    }
}

/// El descriptor flexible de 32 bytes de la serie 800 (perfil NIC, RXDID 2).
pub struct Flexible;

impl FormatoRx for Flexible {
    const BYTES: usize = 32;

    fn vacio(bus: u64) -> [u64; 2] {
        [bus, 0]
    }

    fn leer(q: [u64; 4]) -> Option<Leido> {
        let e = q[1] & 0xffff;
        if e & 1 == 0 {
            return None;
        }
        let fin = e & 2 != 0;
        // RXE (10); IPE (4), L4E (5), EIPE (6).
        let error = e & 1 << 10 != 0;
        let suma_bien = e & 1 << 3 != 0 && e & (1 << 4 | 1 << 5 | 1 << 6) == 0;
        Some(Leido {
            largo: (q[0] >> 32 & 0x3fff) as usize,
            fin,
            error: fin && error,
            suma_bien,
            vlan: (e & 1 << 13 != 0).then_some((q[1] >> 16) as u16),
        })
    }
}
