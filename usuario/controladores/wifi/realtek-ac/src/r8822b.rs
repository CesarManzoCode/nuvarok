//! La banda base y la radio del RTL8822B (dos cadenas, 2,4 y 5 GHz).

use controlador::espera::{self, pausa_us};
use controlador::fallo::{Causa, Fallo};

use crate::canal::{self, SUB_ARRIBA, Sintonia};
use crate::equipo::Equipo;
use crate::ordenes;
use crate::phy::{self, RF_TODO, Radio, aplicar, campo, campo_ab, escribir_rf, leer_rf};

/// Umbrales de detección de portadora (0x82C, 0x830 y 0x838) para recepción con
/// una o dos cadenas en 2,4 y en 5 GHz.
struct Umbrales([u32; 4], [u32; 4], [u32; 4]);

const INTERNOS: Umbrales = Umbrales(
    [0x75c9_7010; 4],
    [0x79a0_eaaa, 0x79a0_eaac, 0x79a0_eaaa, 0x79a0_eaaa],
    [0x8776_5541, 0x8774_6341, 0x8776_5541, 0x8774_6341],
);
const EXTERNOS: Umbrales = Umbrales(
    [0x75b8_6010, 0x75b7_6010, 0x75b8_6010, 0x75b7_6010],
    [0x79a0_eaa8, 0x79a0_eaac, 0x79a0_eaa8, 0x79a0_eaaa],
    [0x8776_6451, 0x8776_6431, 0x8776_6451, 0x8776_6431],
);
const INTERNOS_AMPLIADOS: Umbrales = Umbrales(
    [0x75da_8010; 4],
    [0x79a0_eaaa, 0x97a0_eaac, 0x79a0_eaaa, 0x79a0_eaaa],
    [0x8776_5541, 0x8666_6341, 0x8776_5561, 0x8666_6361],
);

/// Ganancia de la radio según el canal de 5 GHz (registro 0xBE), de dos en dos
/// canales desde el 36, el 100 y el 149.
const BE_BAJA: [u8; 15] = [7, 6, 6, 5, 0, 0, 7, 0xff, 6, 5, 0, 0, 7, 6, 6];
const BE_MEDIA: [u8; 23] = [6, 5, 0, 0, 7, 6, 6, 0xff, 0, 0, 7, 6, 6, 5, 0, 0xff, 7, 6, 6, 5, 0, 0, 7];
const BE_ALTA: [u8; 15] = [5, 5, 0, 7, 7, 6, 5, 0xff, 0, 7, 7, 6, 5, 5, 0];

/// Las ganancias vuelven a tomarse moviendo el índice inicial y dejándolo.
fn sacudir_ganancia(e: &mut Equipo, r: &Radio) {
    let igi = e.regs.campo32(0x0c50, 0x7f);
    campo(e, 0x0c50, 0x7f, igi.wrapping_sub(2));
    campo(e, 0x0c50, 0x7f, igi);
    campo(e, 0x0e50, 0x7f, igi.wrapping_sub(2));
    campo(e, 0x0e50, 0x7f, igi);
    campo(e, 0x0808, 0xff, 0);
    campo(e, 0x0808, 0xff, u32::from(r.antena_rx) * 0x11);
}

fn portadora(e: &mut Equipo, r: &Radio, s: &Sintonia) {
    let rfe = r.efuse.rfe;
    let (umbrales, interno, ampliado) = match rfe {
        2 if !s.g5 => (&INTERNOS, true, false),
        2 => (&EXTERNOS, false, false),
        _ => (&INTERNOS_AMPLIADOS, true, true),
    };
    let dos = r.antena_rx == 3;
    let col = usize::from(s.g5) * 2 + usize::from(dos);
    let (v82c, mut v830, v838) = (umbrales.0[col], umbrales.1[col], umbrales.2[col]);
    if interno {
        let ancho40 = s.ancho == 1;
        if (e.corte == 1 && dos && ancho40) || (!ampliado && col == 3 && ancho40) || (rfe == 5 && col == 3) {
            v830 = 0x79a0_ea28;
        }
    }
    e.regs.e32(0x082c, v82c);
    e.regs.e32(0x0830, v830);
    e.regs.e32(0x0838, v838);
    if !interno && e.corte != 1 {
        e.regs.e32(0x083c, 0x9194_b2b9);
    }
    if s.ancho == 0 && (52..=144).contains(&s.central) {
        campo(e, 0x0838, 0xf0, 4);
    }
}

/// Los conmutadores de antena y amplificadores de la placa.
fn conmutadores(e: &mut Equipo, r: &Radio, g5: bool) {
    let dos = r.antena_rx == 3 || r.antena_tx == 3;
    let antenas = if dos { 0xa501 } else if r.antena_rx == r.antena_tx { 0xa500 } else { 0xa005 };
    // El fabricante describe tres placas: la 2 lleva amplificadores externos en
    // 5 GHz; la 3 y la 5, todo dentro del chip.
    if r.efuse.rfe == 2 {
        let (cb0, cb4, bit) = if g5 { (0x17_7517, 0x75, 0x20) } else { (0x70_5770, 0x57, 0x10) };
        campo_ab(e, 0x0cb0, 0x00ff_ffff, cb0);
        campo_ab(e, 0x0cb4, 0x0000_ff00, cb4);
        campo_ab(e, 0x0cb8, bit, 0);
        campo_ab(e, 0x0cbc, 0x0c3f, 0);
        campo_ab(e, 0x0ca0, 0xffff, antenas);
    } else {
        let (cb0, cb4) = if g5 { (0x47_7547, 0x75) } else { (0x74_5774, 0x57) };
        campo_ab(e, 0x0cb0, 0x00ff_ffff, cb0);
        campo_ab(e, 0x0cb4, 0x0000_ff00, cb4);
        campo_ab(e, 0x0cbc, 0x0c3f, 0);
        campo_ab(e, 0x0ca0, 0xffff, if g5 { 0xa5a5 } else { antenas });
    }
}

/// Qué cadenas transmiten y reciben.
pub fn antenas(e: &mut Equipo, r: &Radio) -> Result<(), Fallo> {
    let (tx, rx) = (u32::from(r.antena_tx), u32::from(r.antena_rx));
    campo(e, 0x0c08, 0xffff, if (tx | rx) & 1 != 0 { 0x3231 } else { 0x1111 });
    campo(e, 0x0e08, 0xffff, if (tx | rx) & 2 != 0 { 0x3231 } else { 0x1111 });
    aplicar(e, &[(0x093c, 0x000c_0000, 3), (0x080c, 0x3000_0000, 1), (0x080c, 0x4000_0000, 1)]);
    if tx & 1 != 0 {
        aplicar(e, &[(0x093c, 0xfff0_0000, 1), (0x0a04, 0xf000_0000, 8)]);
    } else {
        aplicar(e, &[(0x093c, 0xfff0_0000, 2), (0x0a04, 0xf000_0000, 4)]);
    }
    campo(e, 0x0940, 0xfff0, if tx == 3 { 0x43 } else { 1 });
    campo(e, 0x080c, 0xff, (tx << 4) | tx);
    aplicar(e, &[(0x0a2c, 0x0040_0000, 0), (0x0a2c, 0x0004_0000, 0)]);
    campo(e, 0x0a04, 0x0f00_0000, if rx & 1 != 0 { 0 } else { 5 });
    campo(e, 0x0808, 0xff, (rx << 4) | rx);
    let mrc = u32::from(rx == 3);
    aplicar(e, &[(0x1904, 1 << 16, mrc), (0x0800, 1 << 28, mrc), (0x0850, 1 << 23, mrc)]);
    // La radio tiene que aceptar la escritura de su tabla de modos.
    let abierta = espera::hasta(1_000, || {
        escribir_rf(e, 0, 0xef, RF_TODO, 0x80000);
        escribir_rf(e, 0, 0x33, RF_TODO, 1);
        pausa_us(2);
        leer_rf(e, 0, 0x33, RF_TODO) == 1
    });
    if !abierta {
        e.regs.comprobar("abrir la tabla de modos de la radio")?;
        return Err(Fallo::nuevo(Causa::PlazoVencido, "la radio no aceptó su tabla de modos"));
    }
    for (dir, v) in [(0xef, 0x80000), (0x33, 1), (0x3e, 0x34), (0x3f, 0x4080c), (0xef, 0), (0xef, 0)] {
        escribir_rf(e, 0, dir, RF_TODO, v);
    }
    Ok(())
}

pub fn preparar(e: &mut Equipo, r: &mut Radio) -> Result<(), Fallo> {
    e.regs.poner8(0x0002, 0x03);
    e.regs.poner8(0x001f, 0x07);
    e.regs.poner32(0x00ec, 7 << 24);
    e.regs.quitar32(0x0808, 0x3000_0000);
    phy::tablas(e, r)?;
    let cristal = u32::from(r.efuse.cristal & 0x3f);
    campo(e, 0x0024, 0x7e00_0000, cristal);
    campo(e, 0x0028, 0x0000_007e, cristal);
    e.regs.poner32(0x0808, 0x3000_0000);
    antenas(e, r)?;
    sacudir_ganancia(e, r);
    let inicial = Sintonia { g5: false, central: 1, primario: 1, ancho: 0, sub: 0 };
    portadora(e, r, &inicial);
    conmutadores(e, r, false);
    // Conmutadores que maneja la banda base.
    aplicar(
        e,
        &[
            (0x0064, 0x3000_0000, 3),
            (0x004c, 0x0600_0000, 0),
            (0x0040, 1 << 2, 1),
            (0x1990, 0x3f, 0x30),
            (0x1990, 0x0c00, 3),
            (0x0974, 0x3f, 0x3f),
            (0x0974, 0x0c00, 3),
        ],
    );
    e.regs.comprobar("preparar la banda base")
}

fn banda_base(e: &mut Equipo, r: &Radio, s: &Sintonia) {
    let c = s.central;
    if !s.g5 {
        aplicar(
            e,
            &[
                (0x0808, 1 << 28, 1),
                (0x0454, 0x80, 0),
                (0x0a80, 1 << 18, 0),
                (0x0814, 0xfc00, 15),
                (0x0958, 0x1f, 0),
                (0x0860, 0x1ffe_0000, 0x96a),
                (0x0a24, u32::MAX, if c == 14 { 0x0000_6577 } else { 0x384f_6577 }),
                (0x0a28, 0xffff, if c == 14 { 0 } else { 0x1525 }),
                (0x0cbc, 0x300, 2),
            ],
        );
    } else {
        aplicar(e, &[(0x0a80, 1 << 18, 1), (0x0454, 0x80, 1), (0x0808, 1 << 28, 0), (0x0814, 0xfc00, 34)]);
        let grupo = match c {
            0..=64 => 1,
            65..=144 => 2,
            _ => 3,
        };
        campo(e, 0x0958, 0x1f, grupo);
        let fc = match c {
            0..=48 => 0x494,
            49..=64 => 0x453,
            65..=116 => 0x452,
            _ => 0x412,
        };
        aplicar(e, &[(0x0860, 0x1ffe_0000, fc), (0x0cbc, 0x300, 1)]);
    }
    let idx = u32::from(s.sub & 0x0f);
    match s.ancho {
        0 => {
            let v = e.regs.l32(0x08ac) & 0xffcf_fc00;
            e.regs.e32(0x08ac, v);
            campo(e, 0x08c4, 1 << 30, 1);
        }
        1 => {
            if s.sub == SUB_ARRIBA {
                e.regs.poner32(0x0a00, 0x10);
            } else {
                e.regs.quitar32(0x0a00, 0x10);
            }
            let v = e.regs.l32(0x08ac) & 0xff3f_f300;
            e.regs.e32(0x08ac, v | (idx << 2) | 1);
            campo(e, 0x08c4, 1 << 30, 1);
        }
        _ => {
            let v = e.regs.l32(0x08ac) & 0xfcef_cf00;
            e.regs.e32(0x08ac, v | (idx << 2) | 2);
            campo(e, 0x08c4, 1 << 30, 1);
            if matches!(r.efuse.rfe, 2 | 3) {
                campo(e, 0x0840, 0xf000, 6);
                campo(e, 0x08c8, 1 << 10, 1);
            }
        }
    }
}

fn radio(e: &mut Equipo, r: &Radio, s: &Sintonia) {
    let c = s.central;
    let mut r18 = leer_rf(e, 0, 0x18, RF_TODO) & !(0x10300 | 0xff | 0x60000 | 0xc00);
    r18 |= if s.g5 { 0x10100 } else { 0 };
    r18 |= u32::from(c);
    if c > 144 {
        r18 |= 0x40000;
    } else if c >= 80 {
        r18 |= 0x20000;
    }
    r18 |= match s.ancho {
        1 => 0x800,
        2 => 0x400,
        _ => 0xc00,
    };
    let paso = |desde: u8| usize::from(c.saturating_sub(desde) >> 1);
    let be = match c {
        36..=64 => BE_BAJA.get(paso(36)),
        100..=144 => BE_MEDIA.get(paso(100)),
        149..=177 => BE_ALTA.get(paso(149)),
        _ => Some(&0),
    };
    escribir_rf(e, 0, 0xbe, 0x38000, u32::from(be.copied().unwrap_or(0)));
    escribir_rf(e, 0, 0xdf, 0x40000, u32::from(c == 144));
    escribir_rf(e, 0, 0x18, RF_TODO, r18);
    if r.caminos > 1 {
        escribir_rf(e, 1, 0x18, RF_TODO, r18);
    }
    escribir_rf(e, 0, 0xb8, 0x80000, 0);
    escribir_rf(e, 0, 0xb8, 0x80000, 1);
}

pub fn sintonizar(e: &mut Equipo, r: &Radio, s: &Sintonia) -> Result<(), Fallo> {
    banda_base(e, r, s);
    canal::del_mac(e, s)?;
    radio(e, r, s);
    // Filtro digital de recepción según el ancho.
    let (a, b, c) = match s.ancho {
        1 => (1, 0, 0),
        2 => (2, 1, 0),
        _ => (2, 2, 1),
    };
    campo(e, 0x0948, 0x3000_0000, a);
    campo(e, 0x094c, 0x3000_0000, b);
    campo_ab(e, 0x0c20, 0x8000_0000, c);
    sacudir_ganancia(e, r);
    portadora(e, r, s);
    conmutadores(e, r, s.g5);
    e.regs.comprobar("sintonizar el canal")
}

/// Cada cuatro tasas forman un registro de potencia por cadena.
pub fn poner_potencias(e: &mut Equipo, cadena: usize, indices: &[u8]) {
    let base = if cadena == 0 { 0x1d00 } else { 0x1d80 };
    for n in [0u32, 4, 8, 12, 16, 20, 24, 44, 48, 52, 56, 60] {
        let mut palabra = 0u32;
        for i in 0..4 {
            palabra |= u32::from(indices.get((n + i) as usize).copied().unwrap_or(0)) << (8 * i);
        }
        e.regs.e32(base + n, palabra);
    }
}

/// Equilibrio I/Q: lo hace el firmware y deja su aviso en la radio.
pub fn calibrar(e: &mut Equipo, segmentado: bool) -> Result<(), Fallo> {
    ordenes::calibrar_iq(e, false, segmentado)?;
    let listo = espera::hasta(6_000_000, || leer_rf(e, 0, 0x08, RF_TODO) == 0xabcde);
    escribir_rf(e, 0, 0x08, RF_TODO, 0);
    let fallos = e.regs.campo32(0x1bf0, 0xff);
    e.regs.comprobar("calibrar el equilibrio I/Q")?;
    if !listo {
        return Err(Fallo::nuevo(Causa::PlazoVencido, "el firmware no terminó la calibración I/Q"));
    }
    if fallos != 0 {
        e.anotar(alloc::format!("la calibración I/Q falló en parte (máscara {:#04x})", fallos));
    }
    Ok(())
}
