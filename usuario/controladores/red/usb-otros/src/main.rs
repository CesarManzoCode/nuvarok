//! Ethernet por USB de otros fabricantes, un archivo por familia: SMSC y
//! Microchip LAN95xx, LAN75xx y LAN78xx; Davicom DM96xx; CoreChip SR9700 y
//! SR9800; MosChip MCS7830; Aquantia AQC111.

#![no_std]
#![no_main]

extern crate alloc;

mod aqc111;
mod davicom;
mod lan78;
mod moschip;
mod smsc;
mod smsc75;
mod smsc95;
mod sr9700;
mod sr9800;

use red_usb::preludio::*;

const SMSC95: u64 = 0;
const SMSC75: u64 = 1;
const LAN78: u64 = 2;
const DAVICOM: u64 = 3;
const SR9700: u64 = 4;
const SR9800: u64 = 5;
const MOSCHIP: u64 = 6;
const AQC111: u64 = 7;

const fn r(v: u16, p: u16, familia: u64) -> Regla {
    Regla::usb(v, p).dato(familia)
}

controlador::modulo! {
    nombre: "ctl-red-usb-otros",
    familia: Red,
    reglas: &[
        r(0x0424, 0x9500, SMSC95),
        r(0x0424, 0x9505, SMSC95),
        r(0x0424, 0x9530, SMSC95),
        r(0x0424, 0x9730, SMSC95),
        r(0x0424, 0x9900, SMSC95),
        r(0x0424, 0x9901, SMSC95),
        r(0x0424, 0x9902, SMSC95),
        r(0x0424, 0x9903, SMSC95),
        r(0x0424, 0x9904, SMSC95),
        r(0x0424, 0x9905, SMSC95),
        r(0x0424, 0x9906, SMSC95),
        r(0x0424, 0x9907, SMSC95),
        r(0x0424, 0x9908, SMSC95),
        r(0x0424, 0x9909, SMSC95),
        r(0x0424, 0x9e00, SMSC95),
        r(0x0424, 0x9e01, SMSC95),
        r(0x0424, 0x9e08, SMSC95),
        r(0x0424, 0xec00, SMSC95),
        r(0x0878, 0x1400, SMSC95),
        r(0x184f, 0x0051, SMSC95),
        r(0x0424, 0x7500, SMSC75),
        r(0x0424, 0x7505, SMSC75),
        r(0x0424, 0x7800, LAN78),
        r(0x0424, 0x7801, LAN78),
        r(0x0424, 0x7850, LAN78),
        r(0x07c9, 0x0012, LAN78),
        r(0x07aa, 0x9601, DAVICOM),
        r(0x0a46, 0x9601, DAVICOM),
        r(0x0a46, 0x6688, DAVICOM),
        r(0x0a46, 0x0268, DAVICOM),
        r(0x0a46, 0x8515, DAVICOM),
        r(0x0a47, 0x9601, DAVICOM),
        r(0x0fe6, 0x8101, DAVICOM),
        r(0x0a46, 0x9000, DAVICOM),
        r(0x0a46, 0x9620, DAVICOM),
        r(0x0a46, 0x9621, DAVICOM),
        r(0x0a46, 0x9622, DAVICOM),
        r(0x0a46, 0x0269, DAVICOM),
        r(0x0a46, 0x1269, DAVICOM),
        r(0x0586, 0x3427, DAVICOM),
        r(0x0fe6, 0x9700, SR9700),
        Regla::usb(0x0fe6, 0x9702).numero_interfaz(1).dato(SR9700),
        r(0x0fe6, 0x9800, SR9800),
        r(0x9710, 0x7830, MOSCHIP),
        r(0x9710, 0x7832, MOSCHIP),
        r(0x9710, 0x7730, MOSCHIP),
        r(0x0df6, 0x0021, MOSCHIP),
        r(0x2eca, 0xc101, AQC111),
        r(0x0b95, 0x2790, AQC111),
        r(0x0b95, 0x2791, AQC111),
        r(0x20f4, 0xe05a, AQC111),
        r(0x1c04, 0x0015, AQC111),
    ],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorRed>, Fallo> {
    let Contexto { aparato, avisos, mut diario, dato, .. } = contexto;
    let mut usb = Usb::nuevo(aparato.usb()?, avisos);
    match dato {
        SMSC95 => {
            let c = smsc95::Smsc95::iniciar(&usb, &mut diario)?;
            Adaptador::nuevo(usb, c, diario)
        }
        SMSC75 => {
            let c = smsc75::Smsc75::iniciar(&usb, &mut diario)?;
            Adaptador::nuevo(usb, c, diario)
        }
        LAN78 => {
            let c = lan78::Lan78::iniciar(&usb, &mut diario)?;
            Adaptador::nuevo(usb, c, diario)
        }
        DAVICOM => {
            let c = davicom::Davicom::iniciar(&usb, &mut diario)?;
            Adaptador::nuevo(usb, c, diario)
        }
        SR9700 => {
            let c = sr9700::Sr9700::iniciar(&usb, &mut diario)?;
            Adaptador::nuevo(usb, c, diario)
        }
        SR9800 => {
            let c = sr9800::Sr9800::iniciar(&usb, &mut diario)?;
            Adaptador::nuevo(usb, c, diario)
        }
        MOSCHIP => {
            let c = moschip::Moschip::iniciar(&usb, &mut diario)?;
            Adaptador::nuevo(usb, c, diario)
        }
        AQC111 => {
            // La configuración de fabricante es la 1; la otra es de clase.
            usb.exigir_configuracion(1)?;
            let c = aqc111::Aqc111::iniciar(&usb, &mut diario)?;
            Adaptador::nuevo(usb, c, diario)
        }
        _ => Err(Fallo::nuevo(Causa::Protocolo, "regla sin familia")),
    }
}

/// La tabla de multidifusión de 64 bits: los 6 bits altos del CRC.
pub fn tabla(grupos: &[[u8; 6]]) -> [u8; 8] {
    tabla64(grupos, |m| crc32_be(m) >> 26)
}
