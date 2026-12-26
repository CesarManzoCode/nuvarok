//! Ethernet por USB de Realtek: RTL8150 (`rtl8150.rs`) y la familia RTL815x
//! (8152, 8153, 8155, 8156, 8157, 8159; `chip.rs`), con las marcas que las
//! montan.

#![no_std]
#![no_main]

extern crate alloc;

mod chip;
mod firmware;
mod inicio;
mod ocp;
mod rtl8150;

use red_usb::preludio::*;

const R8150: u64 = 0;
const R815X: u64 = 1;

const fn r50(v: u16, p: u16) -> Regla {
    Regla::usb(v, p).dato(R8150)
}
const fn r5x(v: u16, p: u16) -> Regla {
    Regla::usb(v, p).dato(R815X)
}

controlador::modulo! {
    nombre: "ctl-red-usb-realtek",
    familia: Red,
    reglas: &[
        r50(0x0bda, 0x8150),
        r50(0x0411, 0x0012),
        r50(0x3980, 0x0003),
        r50(0x07b8, 0x401a),
        r50(0x1557, 0x8150),
        r50(0x0586, 0x401a),
        r5x(0x0bda, 0x8050),
        r5x(0x0bda, 0x8053),
        r5x(0x0bda, 0x8152),
        r5x(0x0bda, 0x8153),
        r5x(0x0bda, 0x8155),
        r5x(0x0bda, 0x8156),
        r5x(0x0bda, 0x8157),
        r5x(0x0bda, 0x815a),
        r5x(0x045e, 0x07ab),
        r5x(0x045e, 0x07c6),
        r5x(0x045e, 0x0927),
        r5x(0x045e, 0x0c5e),
        r5x(0x04e8, 0xa101),
        r5x(0x17ef, 0x304f),
        r5x(0x17ef, 0x3054),
        r5x(0x17ef, 0x3062),
        r5x(0x17ef, 0x3069),
        r5x(0x17ef, 0x3082),
        r5x(0x17ef, 0x3098),
        r5x(0x17ef, 0x7205),
        r5x(0x17ef, 0x720c),
        r5x(0x17ef, 0x7214),
        r5x(0x17ef, 0x721e),
        r5x(0x17ef, 0xa359),
        r5x(0x17ef, 0xa387),
        r5x(0x066b, 0x0041),
        r5x(0x0955, 0x09ff),
        r5x(0x2357, 0x0601),
        r5x(0x2357, 0x0602),
        r5x(0x2001, 0xb301),
        r5x(0x413c, 0xb097),
        r5x(0x0b05, 0x1976),
        r5x(0x20f4, 0xe02b),
        r5x(0x20f4, 0xe02c),
    ],
    firmware: &[
        "rtl_nic/rtl8153a-2.fw",
        "rtl_nic/rtl8153a-3.fw",
        "rtl_nic/rtl8153a-4.fw",
        "rtl_nic/rtl8153b-2.fw",
        "rtl_nic/rtl8153c-1.fw",
        "rtl_nic/rtl8156a-2.fw",
        "rtl_nic/rtl8156b-2.fw",
        "rtl_nic/rtl8157-1.fw",
        "rtl_nic/rtl8159-1.fw",
    ],
    iniciar: iniciar,
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorRed>, Fallo> {
    let Contexto { aparato, avisos, mut diario, dato, firmware, .. } = contexto;
    let mut usb = Usb::nuevo(aparato.usb()?, avisos);
    // La configuración de fabricante es la 1; el servicio `usb` elige la de
    // clase (CDC) en los que traen las dos.
    usb.exigir_configuracion(1)?;
    if dato == R8150 {
        let chip = rtl8150::Rtl8150::iniciar(&usb, &mut diario)?;
        Adaptador::nuevo(usb, chip, diario)
    } else {
        let chip = chip::Rtl815x::iniciar(&usb, &firmware, &mut diario)?;
        Adaptador::nuevo(usb, chip, diario)
    }
}
