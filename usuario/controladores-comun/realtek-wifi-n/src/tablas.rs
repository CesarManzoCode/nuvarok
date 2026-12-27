//! Las tablas de registros de cada chip (MAC, banda base, ganancia automática y
//! radio) y las secuencias de encendido, como datos binarios que saca
//! `herramientas/extraer_tablas.py`. Aquí solo se recorren: se resuelven las
//! condiciones de placa que traen y se entregan los pares a quien escribe.

use crate::bus::TipoBus;
use crate::chip::{Chip, Variante};

macro_rules! tabla {
    ($n:literal) => {
        include_bytes!(concat!("../tablas/", $n, ".bin")).as_slice()
    };
}

pub(crate) struct Tablas {
    pub mac: &'static [u8],
    pub bb: &'static [u8],
    pub agc: &'static [u8],
    pub a: &'static [u8],
    /// Vacía en los chips de un solo camino.
    pub b: &'static [u8],
}

pub(crate) fn tablas(v: &Variante) -> Tablas {
    let t = |mac, bb, agc, a, b| Tablas { mac, bb, agc, a, b };
    match (v.chip, v.bus) {
        (Chip::R8192C, TipoBus::Usb) => {
            if v.alta_potencia {
                t(tabla!("u_8192c_mac"), tabla!("u_8188ru_bb"), tabla!("u_gen1_agcpa"), tabla!("u_8188ru_a"), &[])
            } else if v.tx == 2 {
                t(tabla!("u_8192c_mac"), tabla!("u_8192c_bb2t"), tabla!("u_gen1_agc"), tabla!("u_8192c_a2t"), tabla!("u_8192c_b2t"))
            } else {
                t(tabla!("u_8192c_mac"), tabla!("u_8192c_bb1t"), tabla!("u_gen1_agc"), tabla!("u_8192c_a1t"), &[])
            }
        }
        (Chip::R8192C, _) => {
            if v.tx == 2 {
                t(tabla!("p_8192c_mac"), tabla!("p_8192c_bb2t"), tabla!("p_8192c_agc2t"), tabla!("p_8192c_a2t"), tabla!("p_8192c_b2t"))
            } else {
                t(tabla!("p_8192c_mac"), tabla!("p_8192c_bb1t"), tabla!("p_8192c_agc1t"), tabla!("p_8192c_a1t"), &[])
            }
        }
        (Chip::R8188E, TipoBus::Pci) => {
            t(tabla!("p_8188e_mac"), tabla!("p_8188e_bb"), tabla!("p_8188e_agc"), tabla!("p_8188e_a"), &[])
        }
        (Chip::R8188E, _) => {
            t(tabla!("u_8188e_mac"), tabla!("u_8188e_bb"), tabla!("u_8188e_agc"), tabla!("u_8188e_a"), &[])
        }
        (Chip::R8188F, _) => {
            let a = if v.corte == 1 { tabla!("u_8188f_ab") } else { tabla!("u_8188f_a") };
            t(tabla!("u_8188f_mac"), tabla!("u_8188f_bb"), tabla!("u_8188f_agc"), a, &[])
        }
        (Chip::R8192E, TipoBus::Pci) => {
            t(tabla!("p_8192e_mac"), tabla!("p_8192e_bb"), tabla!("p_8192e_agc"), tabla!("p_8192e_a"), tabla!("p_8192e_b"))
        }
        (Chip::R8192E, _) => {
            let agc = if v.alta_potencia { tabla!("u_8192e_agcpa") } else { tabla!("u_8192e_agc") };
            t(tabla!("u_8192e_mac"), tabla!("u_8192e_bb"), agc, tabla!("u_8192e_a"), tabla!("u_8192e_b"))
        }
        (Chip::R8723A, TipoBus::Pci) => {
            t(tabla!("p_8723a_mac"), tabla!("p_8723a_bb"), tabla!("p_8723a_agc"), tabla!("p_8723a_a"), &[])
        }
        (Chip::R8723A, _) => {
            // El USB usa para la banda base la tabla 1T de la familia gen1.
            t(tabla!("u_8723a_mac"), tabla!("u_8192c_bb1t"), tabla!("u_gen1_agc"), tabla!("u_8723a_a"), &[])
        }
        (Chip::R8723B, TipoBus::Pci) => {
            t(tabla!("p_8723b_mac"), tabla!("p_8723b_bb"), tabla!("p_8723b_agc"), tabla!("p_8723b_a"), &[])
        }
        (Chip::R8723B, TipoBus::Sdio) => {
            t(tabla!("s_8723b_mac"), tabla!("s_8723b_bb"), tabla!("s_8723b_agc"), tabla!("s_8723b_a"), &[])
        }
        (Chip::R8723B, TipoBus::Usb) => {
            t(tabla!("u_8723b_mac"), tabla!("u_8723b_bb"), tabla!("u_8723b_agc"), tabla!("u_8723b_a"), &[])
        }
    }
}

/// La secuencia de encendido (`encender`) o de apagado de las placas PCI y SDIO.
/// Los chips USB se encienden con código propio.
pub(crate) fn secuencia(chip: Chip, bus: TipoBus, encender: bool) -> Option<&'static [u8]> {
    let (e, a) = match (chip, bus) {
        (Chip::R8188E, TipoBus::Pci) => (tabla!("enc_p_8188e"), tabla!("apa_p_8188e")),
        (Chip::R8192E, TipoBus::Pci) => (tabla!("enc_p_8192e"), tabla!("apa_p_8192e")),
        (Chip::R8723A, TipoBus::Pci) => (tabla!("enc_p_8723a"), tabla!("apa_p_8723a")),
        (Chip::R8723B, TipoBus::Pci) => (tabla!("enc_p_8723b"), tabla!("apa_p_8723b")),
        (Chip::R8723B, TipoBus::Sdio) => (tabla!("enc_s_8723b"), tabla!("apa_s_8723b")),
        _ => return None,
    };
    Some(if encender { e } else { a })
}

/// Lo que de la placa miran las condiciones de las tablas.
#[derive(Clone, Copy, Default)]
pub(crate) struct Placa {
    /// Bits de tipo de placa (amplificadores externos y Bluetooth).
    pub tipo: u8,
    pub corte: u8,
    pub paquete: u8,
    pub bus_usb: bool,
}

/// Condición del formato con `IF/ELSE/ENDIF` y par negativo.
fn cumple_nuevo(p: &Placa, c1: u32) -> bool {
    let interfaz: u32 = if p.bus_usb { 2 } else { 1 };
    let t = p.tipo as u32;
    let placa = ((t >> 4) & 1) | (((t >> 3) & 1) << 1) | (((t >> 7) & 1) << 2) | (((t >> 6) & 1) << 3) | (((t >> 2) & 1) << 4);
    let mio = ((p.corte as u32) << 24) | (0x04 << 16) | ((p.paquete as u32) << 12) | (interfaz << 8) | placa;
    if c1 & 0x0000_f000 != 0 && c1 & 0x0000_f000 != mio & 0x0000_f000 {
        return false;
    }
    if c1 & 0x0f00_0000 != 0 && c1 & 0x0f00_0000 != mio & 0x0f00_0000 {
        return false;
    }
    let c = c1 & 0x00ff_0fff;
    // Sin amplificadores externos, una condición que pida alguno no coincide.
    c & (mio & 0x00ff_0fff) == c
}

/// Condición del formato antiguo: un byte de placa, uno de interfaz y uno de
/// plataforma.
fn cumple_antiguo(p: &Placa, c: u32) -> bool {
    if c == 0xcdcd_cdcd {
        return true;
    }
    let placa = c & 0xff;
    let interfaz = (c >> 8) & 0xff;
    let plataforma = (c >> 16) & 0xff;
    let mia: u32 = if p.bus_usb { 1 } else { 0 };
    (placa == p.tipo as u32 || placa == 0xff)
        && (mia & interfaz != 0 || interfaz == 0x07)
        && (0x08 & plataforma != 0 || plataforma == 0x0f)
}

/// Recorre los pares (dirección, valor) que valen para esta placa.
pub(crate) fn recorrer(tabla: &[u8], p: &Placa, mut escribir: impl FnMut(u32, u32)) {
    // `aplica`: se escriben los pares; `cumplio`: alguna rama ya se tomó.
    let (mut aplica, mut cumplio) = (true, false);
    let mut pendiente = 0u32;
    for par in tabla.chunks_exact(8) {
        let mut a = [0u8; 4];
        let mut b = [0u8; 4];
        a.copy_from_slice(&par[..4]);
        b.copy_from_slice(&par[4..]);
        let (a, b) = (u32::from_le_bytes(a), u32::from_le_bytes(b));
        if a >= 0xcdcd_cdcd && matches!(b, 0xabcd | 0xcdef | 0xcdcd | 0xdead) {
            match b {
                0xabcd => {
                    cumplio = cumple_antiguo(p, a);
                    aplica = cumplio;
                }
                0xcdef => {
                    aplica = !cumplio && cumple_antiguo(p, a);
                    cumplio |= aplica;
                }
                0xcdcd => aplica = !cumplio,
                _ => (aplica, cumplio) = (true, false),
            }
        } else if a & 0x8000_0000 != 0 {
            match (a >> 28) & 3 {
                3 => (aplica, cumplio) = (true, false),
                2 => aplica = !cumplio,
                _ => pendiente = a,
            }
        } else if a & 0x4000_0000 != 0 {
            aplica = !cumplio && cumple_nuevo(p, pendiente);
            cumplio |= aplica;
        } else if aplica {
            escribir(a, b);
        }
    }
}

/// Los pasos de una secuencia de encendido.
pub(crate) struct Paso {
    pub donde: u16,
    /// Interfaces a las que vale: 1 SDIO, 2 USB, 4 PCI.
    pub interfaces: u8,
    /// 1 escribir, 2 esperar, 3 pausa.
    pub mandato: u8,
    /// 3 registros locales de SDIO; 0 los del MAC.
    pub base: u8,
    pub mascara: u8,
    pub valor: u8,
}

pub(crate) fn pasos(tabla: &[u8]) -> impl Iterator<Item = Paso> + '_ {
    tabla.chunks_exact(6).map(|e| Paso {
        donde: u16::from_le_bytes([e[0], e[1]]),
        interfaces: e[2],
        mandato: e[3] & 0x0f,
        base: e[3] >> 4,
        mascara: e[4],
        valor: e[5],
    })
}
