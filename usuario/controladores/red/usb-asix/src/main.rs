//! Ethernet por USB de ASIX: AX88172, AX88178, AX88772/A/B/C (`ax88.rs`) y
//! AX88178A, AX88179, AX88179A/B (`ax179.rs`), con las marcas que los montan.

#![no_std]
#![no_main]

extern crate alloc;

mod ax179;
mod ax88;

use red_usb::preludio::*;

/// `dato`: la familia en los 8 bits bajos; en AX88172, además, la secuencia
/// de GPIO de la placa en los bits 8 a 31.
pub const AX172: u64 = 0;
pub const AX772: u64 = 1;
pub const AX178: u64 = 2;
const AX179: u64 = 3;

const fn r172(v: u16, p: u16, gpio: u64) -> Regla {
    Regla::usb(v, p).dato(AX172 | gpio << 8)
}
const fn r772(v: u16, p: u16) -> Regla {
    Regla::usb(v, p).dato(AX772)
}
const fn r178(v: u16, p: u16) -> Regla {
    Regla::usb(v, p).dato(AX178)
}
const fn r179(v: u16, p: u16) -> Regla {
    Regla::usb(v, p).dato(AX179)
}

controlador::modulo! {
    nombre: "ctl-red-usb-asix",
    familia: Red,
    reglas: &[
        r172(0x077b, 0x2226, 0x130103),
        r172(0x0b95, 0x1720, 0x130103),
        r172(0x0846, 0x1040, 0x130103),
        r172(0x2001, 0x1a00, 0x9f9d9f),
        r172(0x07b8, 0x420a, 0x1f1d1f),
        r172(0x08dd, 0x90ff, 0x130103),
        r172(0x0557, 0x2009, 0x130103),
        r172(0x0411, 0x003d, 0x130103),
        r172(0x6189, 0x182d, 0x130103),
        r172(0x07aa, 0x0017, 0x130103),
        r172(0x1189, 0x0893, 0x130103),
        r172(0x1631, 0x6200, 0x130103),
        r172(0x04f1, 0x3008, 0x130103),
        r772(0x0b95, 0x7720),
        r772(0x0b95, 0x772a),
        r772(0x0b95, 0x772b),
        r772(0x0b95, 0x7e2b),
        r772(0x13b1, 0x0018),
        r772(0x1557, 0x7720),
        r772(0x07d1, 0x3c05),
        r772(0x2001, 0x3c05),
        r772(0x2001, 0x1a02),
        r772(0x05ac, 0x1402),
        r772(0x0db0, 0xa877),
        r772(0x17ef, 0x7203),
        r178(0x0b95, 0x1780),
        r178(0x08dd, 0x0114),
        r178(0x0411, 0x006e),
        r178(0x0df6, 0x0056),
        r178(0x0df6, 0x061c),
        r178(0x0789, 0x0160),
        r178(0x1737, 0x0039),
        r178(0x04bb, 0x0930),
        r178(0x050d, 0x5055),
        r178(0x14ea, 0xab11),
        r179(0x0b95, 0x1790),
        r179(0x0b95, 0x178a),
        r179(0x04b4, 0x3610),
        r179(0x2001, 0x4a00),
        r179(0x0df6, 0x0072),
        r179(0x04e8, 0xa100),
        r179(0x17ef, 0x304b),
        r179(0x050d, 0x0128),
        r179(0x0930, 0x0a13),
        r179(0x0711, 0x0179),
        r179(0x07c9, 0x000e),
        r179(0x07c9, 0x000f),
        r179(0x07c9, 0x0010),
    ],
    firmware: &[],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorRed>, Fallo> {
    let Contexto { aparato, avisos, mut diario, dato, .. } = contexto;
    let mut usb = Usb::nuevo(aparato.usb()?, avisos);
    // La configuración de fabricante es la 1; el servicio `usb` elige la de
    // clase (CDC) en los que traen las dos.
    usb.exigir_configuracion(1)?;
    let familia = dato & 0xff;
    if familia == AX179 {
        let chip = ax179::Ax179::iniciar(&mut usb, &mut diario)?;
        Adaptador::nuevo(usb, chip, diario)
    } else {
        let chip = ax88::Ax88::iniciar(&usb, familia, (dato >> 8) as u32, &mut diario)?;
        Adaptador::nuevo(usb, chip, diario)
    }
}

/// La tabla de multidifusión de los dos: los 6 bits altos del CRC.
pub fn tabla(grupos: &[[u8; 6]]) -> [u8; 8] {
    tabla64(grupos, |m| crc32_be(m) >> 26)
}
