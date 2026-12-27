//! El MAC y el enlace PCIe de los 8125, 8126 y 8127 antes de encender. Datos de
//! registros y secuencias (I-078).

use controlador::espera;
use realtek::Hw;
use realtek::hw;
use realtek::version::Arranque;

const EPHY_8125A: &[(u16, u16, u16)] = &[
    (0x04, 0xffff, 0xd000), (0x0a, 0xffff, 0x8653), (0x23, 0xffff, 0xab66), (0x20, 0xffff, 0x9455),
    (0x21, 0xffff, 0x99ff), (0x29, 0xffff, 0xfe04), (0x44, 0xffff, 0xd000), (0x4a, 0xffff, 0x8653),
    (0x63, 0xffff, 0xab66), (0x60, 0xffff, 0x9455), (0x61, 0xffff, 0x99ff), (0x69, 0xffff, 0xfe04),
];
const EPHY_8125B: &[(u16, u16, u16)] = &[
    (0x0b, 0xffff, 0xa908), (0x1e, 0xffff, 0x20eb), (0x4b, 0xffff, 0xa908), (0x5e, 0xffff, 0x20eb),
    (0x22, 0x0030, 0x0020), (0x62, 0x0030, 0x0020),
];

fn latencia(a: &Arranque<'_>) {
    a.hw.latencia_aspm(a.aparato, 0x27);
}

/// Lo que comparten todos.
fn base(h: &Hw) {
    let v = h.version.orden;
    // Sin L2/L3 en el enlace.
    h.config_si(hw::CONFIG3, 0x02, false);
    h.r.escribir16(0x382, 0x221b);
    h.r.escribir32(0x4500, 0);
    h.r.escribir16(0x4800, 0);
    // Sin apagado profundo del PHY.
    h.mac_cambiar(0xd40a, 0x0010, 0);
    h.config_si(hw::CONFIG1, 0x10, false);
    h.mac_escribir(0xc140, 0xffff);
    h.mac_escribir(0xc142, 0xffff);
    h.mac_cambiar(0xd3e2, 0x0fff, 0x03a9);
    h.mac_cambiar(0xd3e4, 0x00ff, 0);
    h.mac_cambiar(0xe860, 0, 0x0080);
    // El formato de envío de siempre.
    h.mac_cambiar(0xeb58, 0x0001, 0);
    if matches!(v, 70 | 80) {
        h.bits8(hw::DESC_TIPO_125, 0x02, 0);
    }
    let (quitar, poner) = match v {
        80 => (0x0f00, 0x0f00),
        70 => (0x0700, 0x0400),
        63 => (0x0700, 0x0200),
        _ => (0x0700, 0x0300),
    };
    h.mac_cambiar(0xe614, quitar, poner);
    h.mac_cambiar(0xe63e, 0x0c30, if v == 63 { 0 } else { 0x0020 });
    h.mac_cambiar(0xc0b4, 0, 0x000c);
    h.mac_cambiar(0xeb6a, 0x00ff, 0x0033);
    h.mac_cambiar(0xeb50, 0x03e0, 0x0040);
    h.mac_cambiar(0xe056, 0x00f0, 0);
    h.mac_cambiar(0xe040, 0x1000, 0);
    h.mac_cambiar(0xea1c, 0x0003, 0x0001);
    h.mac_cambiar(0xea1c, if matches!(v, 70 | 80) { 0x0300 } else { 0x0004 }, 0);
    h.mac_cambiar(0xe0c0, 0x4f0f, 0x4403);
    h.mac_cambiar(0xe052, 0x0080, 0x0068);
    h.mac_cambiar(0xd430, 0x0fff, 0x047f);
    h.mac_cambiar(0xea1c, 0x0004, 0);
    h.mac_cambiar(0xeb54, 0, 0x0001);
    espera::pausa_us(1);
    h.mac_cambiar(0xeb54, 0x0001, 0);
    h.r.cambiar16(0x1880, 0x0030, 0);
    h.mac_escribir(0xe098, 0xc302);
    h.esperar("la configuración del MAC", 10_000, || h.mac_leer(0xe00e) & (1 << 13) == 0);
    h.r.cambiar32(hw::MISC, hw::MISC_COMPUERTA_RX, 0);
}

pub fn comun(a: &Arranque<'_>) {
    latencia(a);
    base(a.hw);
}

pub fn a_8125a(a: &Arranque<'_>) {
    latencia(a);
    a.hw.ephy_ajustar(EPHY_8125A);
    base(a.hw);
}

pub fn a_8125b(a: &Arranque<'_>) {
    latencia(a);
    a.hw.ephy_ajustar(EPHY_8125B);
    base(a.hw);
}

pub fn a_8126a(a: &Arranque<'_>) {
    a.hw.sin_plazo_zrxdc(a.aparato);
    comun(a);
}
