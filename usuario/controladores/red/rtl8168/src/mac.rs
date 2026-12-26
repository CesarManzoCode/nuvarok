//! Lo que cada versión 8169/8168/810x pide en el MAC y en su enlace PCIe antes
//! de encender el envío y la recepción. Datos de registros y secuencias (I-078).

use controlador::espera;
use realtek::Hw;
use realtek::hw;
use realtek::version::Arranque;

/// (registro EPHY, bits que se quitan, bits que se ponen).
type Ephy = &'static [(u16, u16, u16)];

const EPHY_CP_1: Ephy = &[(0x01, 0, 0x0001), (0x02, 0x0800, 0x1000), (0x03, 0, 0x0042), (0x06, 0x0080, 0), (0x07, 0, 0x2000)];
const EPHY_C_1: Ephy = &[(0x02, 0x0800, 0x1000), (0x03, 0, 0x0002), (0x06, 0x0080, 0)];
const EPHY_C_2: Ephy = &[(0x01, 0, 0x0001), (0x03, 0x0400, 0x0020)];
const EPHY_D_4: Ephy = &[(0x0b, 0, 0x0048), (0x19, 0x0020, 0x0050), (0x0c, 0x0100, 0x0020), (0x10, 0x0004, 0)];
const EPHY_E_1: Ephy = &[
    (0x00, 0x0200, 0x0100), (0x00, 0, 0x0004), (0x06, 0x0002, 0x0001), (0x06, 0, 0x0030), (0x07, 0, 0x2000),
    (0x00, 0, 0x0020), (0x03, 0x5800, 0x2000), (0x03, 0, 0x0001), (0x01, 0x0800, 0x1000), (0x07, 0, 0x4000),
    (0x1e, 0, 0x2000), (0x19, 0xffff, 0xfe6c), (0x0a, 0, 0x0040),
];
const EPHY_E_2: Ephy = &[(0x09, 0, 0x0080), (0x19, 0, 0x0224), (0x00, 0, 0x0004), (0x0c, 0x3df0, 0x0200)];
const EPHY_F_1: Ephy = &[
    (0x06, 0x00c0, 0x0020), (0x08, 0x0001, 0x0002), (0x09, 0, 0x0080), (0x19, 0, 0x0224), (0x00, 0, 0x0008),
    (0x0c, 0x3df0, 0x0200),
];
const EPHY_8411: Ephy = &[(0x06, 0x00c0, 0x0020), (0x0f, 0xffff, 0x5200), (0x19, 0, 0x0224), (0x00, 0, 0x0008), (0x0c, 0x3df0, 0x0200)];
const EPHY_G_1: Ephy = &[(0x00, 0x0008, 0), (0x0c, 0x3ff0, 0x0820), (0x1e, 0, 0x0001), (0x19, 0x8000, 0)];
const EPHY_G_2: Ephy = &[
    (0x00, 0x0008, 0), (0x0c, 0x3ff0, 0x0820), (0x19, 0xffff, 0x7c00), (0x1e, 0xffff, 0x20eb), (0x0d, 0xffff, 0x1666),
    (0x00, 0xffff, 0x10a3), (0x06, 0xffff, 0xf050), (0x04, 0, 0x0010), (0x1d, 0x4000, 0),
];
const EPHY_8411_2: Ephy = &[
    (0x00, 0x0008, 0), (0x0c, 0x37d0, 0x0820), (0x1e, 0, 0x0001), (0x19, 0x8021, 0), (0x1e, 0, 0x2000),
    (0x0d, 0x0100, 0x0200), (0x00, 0, 0x0080), (0x06, 0, 0x0010), (0x04, 0, 0x0010), (0x1d, 0, 0x4000),
];
const EPHY_H_1: Ephy = &[
    (0x1e, 0x0800, 0x0001), (0x1d, 0, 0x0800), (0x05, 0xffff, 0x2089), (0x06, 0xffff, 0x5881), (0x04, 0xffff, 0x854a),
    (0x01, 0xffff, 0x068b),
];
const EPHY_EP_3: Ephy = &[(0x00, 0, 0x0080), (0x0d, 0x0100, 0x0200), (0x19, 0x8021, 0), (0x1e, 0, 0x2000)];
const EPHY_8117: Ephy = &[(0x19, 0x0040, 0x1100), (0x59, 0x0040, 0x1100)];
const EPHY_8102E_1: Ephy = &[
    (0x01, 0, 0x6e65), (0x02, 0, 0x091f), (0x03, 0, 0xc2f9), (0x06, 0, 0xafb5), (0x07, 0, 0x0e00), (0x19, 0, 0xec80),
    (0x01, 0, 0x2e65), (0x01, 0, 0x6e65),
];
const EPHY_8401: Ephy = &[(0x01, 0xffff, 0x6fe5), (0x03, 0xffff, 0x0599), (0x06, 0xffff, 0xaf25), (0x07, 0xffff, 0x8e68)];
const EPHY_8105E: Ephy = &[
    (0x07, 0, 0x4000), (0x19, 0, 0x0200), (0x19, 0, 0x0020), (0x1e, 0, 0x2000), (0x03, 0, 0x0001), (0x19, 0, 0x0100),
    (0x19, 0, 0x0004), (0x0a, 0, 0x0020),
];
const EPHY_8402: Ephy = &[(0x19, 0xffff, 0xff64), (0x1e, 0, 0x4000)];

/// El parche del MCU del 8411b, palabras desde 0xf800.
const PARCHE_8411B: &[u16] = &[
    0xe008, 0xe00a, 0xe00c, 0xe00e, 0xe027, 0xe04f, 0xe05e, 0xe065, 0xc602, 0xbe00, 0x0000, 0xc502, 0xbd00, 0x074c,
    0xc302, 0xbb00, 0x080a, 0x6420, 0x48c2, 0x8c20, 0xc516, 0x64a4, 0x49c0, 0xf009, 0x74a2, 0x8ca5, 0x74a0, 0xc50e,
    0x9ca2, 0x1c11, 0x9ca0, 0xe006, 0x74f8, 0x48c4, 0x8cf8, 0xc404, 0xbc00, 0xc403, 0xbc00, 0x0bf2, 0x0c0a, 0xe434,
    0xd3c0, 0x49d9, 0xf01f, 0xc526, 0x64a5, 0x1400, 0xf007, 0x0c01, 0x8ca5, 0x1c15, 0xc51b, 0x9ca0, 0xe013, 0xc519,
    0x74a0, 0x48c4, 0x8ca0, 0xc516, 0x74a4, 0x48c8, 0x48ca, 0x9ca4, 0xc512, 0x1b00, 0x9ba0, 0x1b1c, 0x483f, 0x9ba2,
    0x1b04, 0xc508, 0x9ba0, 0xc505, 0xbd00, 0xc502, 0xbd00, 0x0300, 0x051e, 0xe434, 0xe018, 0xe092, 0xde20, 0xd3c0,
    0xc50f, 0x76a4, 0x49e3, 0xf007, 0x49c0, 0xf103, 0xc607, 0xbe00, 0xc606, 0xbe00, 0xc602, 0xbe00, 0x0c4c, 0x0c28,
    0x0c2c, 0xdc00, 0xc707, 0x1d00, 0x8de2, 0x48c1, 0xc502, 0xbd00, 0x00aa, 0xe0c0, 0xc502, 0xbd00, 0x0132,
];

fn latencia(a: &Arranque<'_>) {
    a.hw.latencia_aspm(a.aparato, 0x27);
}

fn reloj(a: &Arranque<'_>, permitir: bool) {
    a.hw.pedir_reloj(a.aparato, permitir);
}

fn sin_baliza(h: &Hw) {
    h.config_si(hw::CONFIG3, 0x01, false);
}

fn sin_l2l3(h: &Hw) {
    h.config_si(hw::CONFIG3, 0x02, false);
}

fn colas(h: &Hw, rx_fija: u32, tx_fija: u32, rx_dinamica: u32, tx_dinamica: u32) {
    h.eri_escribir(0xc8, 0xf, rx_fija << 16 | rx_dinamica);
    h.eri_escribir(0xe8, 0xf, tx_fija << 16 | tx_dinamica);
}

fn pausas(h: &Hw, baja: u32, alta: u32) {
    h.eri_escribir(0xcc, 0x1, baja);
    h.eri_escribir(0xd0, 0x1, alta);
}

fn vaciar_filtro(h: &Hw) {
    h.eri_cambiar(0xdc, 1, 0);
    h.eri_cambiar(0xdc, 0, 1);
}

fn abrir_rx(h: &Hw) {
    h.r.cambiar32(hw::MISC, hw::MISC_COMPUERTA_RX, 0);
}

fn comun_cp(a: &Arranque<'_>) {
    a.hw.config_si(hw::CONFIG1, 0x10, true);
    sin_baliza(a.hw);
    reloj(a, false);
}

pub fn nada(_: &Arranque<'_>) {}

/// 8169: latencia PCI y línea de caché.
pub fn pci(a: &Arranque<'_>) {
    let _ = a.aparato.config_escribir(0x0d, 1, 0x40);
    let _ = a.aparato.config_escribir(0x0c, 1, 0x08);
}

pub fn b(a: &Arranque<'_>) {
    sin_baliza(a.hw);
}

pub fn cp_1(a: &Arranque<'_>) {
    latencia(a);
    a.hw.ephy_ajustar(EPHY_CP_1);
    comun_cp(a);
}

pub fn cp_2(a: &Arranque<'_>) {
    latencia(a);
    sin_baliza(a.hw);
}

pub fn cp_3(a: &Arranque<'_>) {
    latencia(a);
    sin_baliza(a.hw);
    a.hw.r.escribir8(hw::DBG_REG, 0x20);
}

pub fn c_1(a: &Arranque<'_>) {
    latencia(a);
    a.hw.r.escribir8(hw::DBG_REG, 0x06 | 0x18);
    a.hw.ephy_ajustar(EPHY_C_1);
    comun_cp(a);
}

pub fn c_2(a: &Arranque<'_>) {
    latencia(a);
    a.hw.ephy_ajustar(EPHY_C_2);
    comun_cp(a);
}

pub fn c_4(a: &Arranque<'_>) {
    latencia(a);
    comun_cp(a);
}

pub fn d(a: &Arranque<'_>) {
    latencia(a);
    reloj(a, false);
}

pub fn d_4(a: &Arranque<'_>) {
    latencia(a);
    a.hw.ephy_ajustar(EPHY_D_4);
    reloj(a, true);
}

pub fn e_1(a: &Arranque<'_>) {
    let h = a.hw;
    latencia(a);
    h.ephy_ajustar(EPHY_E_1);
    reloj(a, false);
    h.r.cambiar32(hw::MISC, 0, 1 << 29);
    h.r.cambiar32(hw::MISC, 1 << 29, 0);
    h.config_si(hw::CONFIG5, 0x08, false);
}

fn fin_e_f(a: &Arranque<'_>) {
    let h = a.hw;
    reloj(a, false);
    h.bits8(hw::MCU, hw::MCU_OOB, 0);
    h.bits8(hw::DLLPR, 0, 0x40);
    h.r.cambiar32(hw::MISC, 0, 1 << 22);
    h.config_si(hw::CONFIG5, 0x08, false);
}

pub fn e_2(a: &Arranque<'_>) {
    let h = a.hw;
    latencia(a);
    h.ephy_ajustar(EPHY_E_2);
    h.eri_escribir(0xc0, 0x3, 0);
    h.eri_escribir(0xb8, 0xf, 0);
    colas(h, 0x10, 0x10, 0x02, 0x06);
    h.eri_cambiar(0x1d0, 0, 1 << 1);
    vaciar_filtro(h);
    h.eri_cambiar(0x1b0, 0, 1 << 4);
    h.eri_escribir(0xcc, 0xf, 0x50);
    h.eri_escribir(0xd0, 0xf, 0x07ff_0060);
    fin_e_f(a);
}

fn comun_f(a: &Arranque<'_>) {
    let h = a.hw;
    latencia(a);
    h.eri_escribir(0xc0, 0x3, 0);
    h.eri_escribir(0xb8, 0xf, 0);
    colas(h, 0x10, 0x10, 0x02, 0x06);
    vaciar_filtro(h);
    h.eri_cambiar(0x1b0, 0, 1 << 4);
    h.eri_cambiar(0x1d0, 0, 1 << 4 | 1 << 1);
    h.eri_escribir(0xcc, 0xf, 0x50);
    h.eri_escribir(0xd0, 0xf, 0x60);
    fin_e_f(a);
}

pub fn f_1(a: &Arranque<'_>) {
    comun_f(a);
    a.hw.ephy_ajustar(EPHY_F_1);
}

pub fn a_8411(a: &Arranque<'_>) {
    comun_f(a);
    sin_l2l3(a.hw);
    a.hw.ephy_ajustar(EPHY_8411);
}

fn comun_g(a: &Arranque<'_>) {
    let h = a.hw;
    colas(h, 0x08, 0x10, 0x02, 0x06);
    pausas(h, 0x38, 0x48);
    latencia(a);
    vaciar_filtro(h);
    h.eri_escribir(0x2f8, 0x3, 0x1d8f);
    abrir_rx(h);
    h.eri_escribir(0xc0, 0x3, 0);
    h.eri_escribir(0xb8, 0x3, 0);
    h.eri_cambiar(0x2fc, 0x06, 0x01);
    h.eri_cambiar(0x1b0, 1 << 12, 0);
    sin_l2l3(h);
}

pub fn g_1(a: &Arranque<'_>) {
    comun_g(a);
    a.hw.ephy_ajustar(EPHY_G_1);
}

pub fn g_2(a: &Arranque<'_>) {
    comun_g(a);
    a.hw.ephy_ajustar(EPHY_G_2);
}

pub fn a_8411_2(a: &Arranque<'_>) {
    let h = a.hw;
    comun_g(a);
    h.ephy_ajustar(EPHY_8411_2);
    // El parche se carga con los puntos de corte apagados.
    for reg in (0xfc28..=0xfc36u16).step_by(2) {
        h.mac_escribir(reg, 0);
    }
    espera::pausa_ms(3);
    h.mac_escribir(0xfc26, 0);
    for (i, &p) in PARCHE_8411B.iter().enumerate() {
        h.mac_escribir(0xf800u16.wrapping_add((i as u16).wrapping_mul(2)), p);
    }
    h.mac_escribir(0xfc26, 0x8000);
    let cortes = [0x0743, 0x0801, 0x0be9, 0x02fd, 0x0c25, 0x00a9, 0x012d];
    for (i, &v) in cortes.iter().enumerate() {
        h.mac_escribir(0xfc2a + 2 * i as u16, v);
    }
}

/// Ajuste del reloj de ahorro según la frecuencia medida del PHY.
fn reloj_de_ahorro(h: &Hw) {
    h.phy_escribir(0x1f, 0x0c42);
    let medido = h.phy_leer(0x13) & 0x3fff;
    h.phy_escribir(0x1f, 0);
    if medido > 0 {
        h.mac_cambiar(0xd412, 0x0fff, (16_000_000u32 / u32::from(medido)) as u16 & 0x0fff);
    }
}

fn sin_pfm(h: &Hw) {
    h.bits8(hw::DLLPR, 0x40, 0);
    h.bits8(hw::MISC_1, 0x40, 0);
}

fn fin_h(h: &Hw) {
    h.mac_cambiar(0xd420, 0x0fff, 0x047f);
    h.mac_escribir(0xe63e, 0x0001);
    h.mac_escribir(0xe63e, 0x0000);
    h.mac_escribir(0xc094, 0x0000);
    h.mac_escribir(0xc09e, 0x0000);
}

pub fn h_1(a: &Arranque<'_>) {
    let h = a.hw;
    h.ephy_ajustar(EPHY_H_1);
    colas(h, 0x08, 0x10, 0x02, 0x06);
    pausas(h, 0x38, 0x48);
    latencia(a);
    vaciar_filtro(h);
    h.eri_cambiar(0xdc, 0, 0x1c);
    h.eri_escribir(0x5f0, 0x3, 0x4f87);
    abrir_rx(h);
    h.eri_escribir(0xc0, 0x3, 0);
    h.eri_escribir(0xb8, 0x3, 0);
    sin_pfm(h);
    h.bits8(hw::DLLPR, 0x80, 0);
    h.eri_cambiar(0x1b0, 1 << 12, 0);
    sin_l2l3(h);
    reloj_de_ahorro(h);
    h.mac_cambiar(0xe056, 0x00f0, 0);
    h.mac_cambiar(0xe052, 0x6000, 0x8008);
    h.mac_cambiar(0xe0d6, 0x01ff, 0x017f);
    fin_h(h);
}

fn comun_ep(a: &Arranque<'_>) {
    let h = a.hw;
    colas(h, 0x08, 0x10, 0x02, 0x06);
    pausas(h, 0x2f, 0x5f);
    latencia(a);
    vaciar_filtro(h);
    h.eri_escribir(0x5f0, 0x3, 0x4f87);
    abrir_rx(h);
    h.eri_escribir(0xc0, 0x3, 0);
    h.eri_escribir(0xb8, 0x3, 0);
    h.eri_cambiar(0x2fc, 0x06, 0x01);
    h.bits8(hw::DLLPR, 0x80, 0);
    sin_l2l3(h);
}

pub fn ep_3(a: &Arranque<'_>) {
    let h = a.hw;
    h.ephy_ajustar(EPHY_EP_3);
    comun_ep(a);
    sin_pfm(h);
    h.mac_cambiar(0xd3e2, 0x0fff, 0x0271);
    h.mac_cambiar(0xd3e4, 0x00ff, 0);
    h.mac_cambiar(0xe860, 0, 0x0080);
}

pub fn a_8117(a: &Arranque<'_>) {
    let h = a.hw;
    h.ephy_ajustar(EPHY_8117);
    colas(h, 0x08, 0x10, 0x02, 0x06);
    pausas(h, 0x2f, 0x5f);
    latencia(a);
    vaciar_filtro(h);
    h.eri_cambiar(0xd4, 0, 1 << 4);
    h.eri_escribir(0x5f0, 0x3, 0x4f87);
    abrir_rx(h);
    h.eri_escribir(0xc0, 0x3, 0);
    h.eri_escribir(0xb8, 0x3, 0);
    sin_pfm(h);
    // Sin ahorro de la transmisión a 10 Mb/s.
    h.bits8(hw::DLLPR, 0x80, 0);
    h.eri_cambiar(0x1b0, 1 << 12, 0);
    sin_l2l3(h);
    reloj_de_ahorro(h);
    h.mac_cambiar(0xe056, 0x00f0, 0);
    h.mac_escribir(0xea80, 0x0003);
    h.mac_cambiar(0xe052, 0, 0x0009);
    fin_h(h);
}

pub fn a_8102e_1(a: &Arranque<'_>) {
    let h = a.hw;
    latencia(a);
    h.r.escribir8(hw::DBG_REG, 0x10);
    // LEDS1, LEDS0, Speed_down, MEMMAP, IOMAP, VPD, PMEnable.
    h.r.escribir8(hw::CONFIG1, 0xc0 | 0x10 | 0x08 | 0x04 | 0x02 | 0x01);
    sin_baliza(h);
    let c = h.r.leer8(hw::CONFIG1);
    if c & 0xc0 == 0xc0 {
        h.r.escribir8(hw::CONFIG1, c & !0x40);
    }
    h.ephy_ajustar(EPHY_8102E_1);
}

pub fn a_8102e_2(a: &Arranque<'_>) {
    let h = a.hw;
    latencia(a);
    h.r.escribir8(hw::CONFIG1, 0x08 | 0x04 | 0x02 | 0x01);
    sin_baliza(h);
}

pub fn a_8102e_3(a: &Arranque<'_>) {
    a_8102e_2(a);
    a.hw.ephy_escribir(0x03, 0xc2f9);
}

pub fn a_8401(a: &Arranque<'_>) {
    a.hw.ephy_ajustar(EPHY_8401);
    sin_baliza(a.hw);
}

/// El registro de eventos (0xf0) de los 810x.
fn eventos(h: &Hw, quitar: u32, poner: u32) {
    h.r.cambiar32(0xf0, quitar, poner);
}

pub fn a_8105e_1(a: &Arranque<'_>) {
    let h = a.hw;
    eventos(h, 0, 0x002800);
    eventos(h, 0x010000, 0);
    h.bits8(hw::MCU, 0, 0x08 | 0x04);
    h.bits8(hw::DLLPR, 0, 0x40);
    h.ephy_ajustar(EPHY_8105E);
    sin_l2l3(h);
}

pub fn a_8105e_2(a: &Arranque<'_>) {
    a_8105e_1(a);
    a.hw.ephy_ajustar(&[(0x1e, 0, 0x8000)]);
}

pub fn a_8402(a: &Arranque<'_>) {
    let h = a.hw;
    latencia(a);
    eventos(h, 0, 0x002800);
    h.bits8(hw::MCU, hw::MCU_OOB, 0);
    h.ephy_ajustar(EPHY_8402);
    colas(h, 0x00, 0x00, 0x02, 0x06);
    vaciar_filtro(h);
    h.eri_escribir(0xc0, 0x3, 0);
    h.eri_escribir(0xb8, 0x3, 0);
    h.eri_cambiar(0xd4, 0xff00, 0x0e00);
    h.eri_escribir(0x1b0, 0x3, 0);
    sin_l2l3(h);
}

pub fn a_8106(a: &Arranque<'_>) {
    let h = a.hw;
    eventos(h, 0, 0x002800);
    h.r.cambiar32(hw::MISC, 1 << 16, 1 << 23);
    h.bits8(hw::MCU, 0, 0x08 | 0x04);
    h.bits8(hw::DLLPR, 0x40, 0);
    h.latencia_aspm(a.aparato, 0x2f);
    h.eri_escribir(0x1d0, 0x3, 0);
    h.eri_escribir(0x1b0, 0x3, 0);
    sin_l2l3(h);
}
