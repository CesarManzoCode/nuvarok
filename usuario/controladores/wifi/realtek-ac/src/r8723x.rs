//! La banda base y la radio de los RTL8723D y RTL8703B (una cadena, 2,4 GHz).
//! Comparten casi todo; las diferencias van por chip.

use controlador::espera::{self, pausa_ms, pausa_us};
use controlador::fallo::{Causa, Fallo};

use crate::canal::{self, SUB_ARRIBA, Sintonia};
use crate::chip::Chip;
use crate::equipo::Equipo;
use crate::phy::{self, RF_TODO, Radio, aplicar, campo, escribir_rf, leer_rf};

/// Los registros comunes del MAC que se dejan tras las tablas.
fn ajustes_del_mac(e: &mut Equipo) {
    let r = &mut e.regs;
    r.quitar32(0x0608, 0x800);
    r.poner16(0x0078, 0x8010);
    r.poner32(0x0800, 0x0300_0000);
    r.e16(0x063a, 0x100a);
    r.e16(0x0514, 0x100a);
    r.e16(0x0516, 0x100a);
    r.e8(0x0550, 0x1c);
    r.e8(0x0512, 0x00);
    r.e8(0x0456, 0x70);
    r.e8(0x051b, 0x09);
    r.e16(0x042a, 0x3030);
    r.e32(0x04cc, 0x0201_ffff);
}

fn propios_del_8723d(e: &mut Equipo, r: &Radio) {
    let m = &mut e.regs;
    m.poner8(0x05a7, 0x01);
    // Los chips con el frente analógico de tipo 14 piden otro ajuste. Ese dato
    // está en la memoria de fábrica en el byte del extremo de entrada.
    if r.efuse.afe >> 4 == 14 {
        m.poner32(0x002c, 0x1000_0000);
        m.quitar32(0x0024, 0xf0);
        m.poner32(0x007c, 0x2000_0000);
        m.quitar32(0x007c, 0x1000_0000);
    }
    m.e8(0x0421, 0x1f);
    m.e8(0x055a, 0x02);
    m.e8(0x0540, 0x04);
    m.e8(0x051a, 0x16);
    m.e16(0x0546, 0x40);
    m.e8(0x04c7, 0x80);
    m.e8(0x060c, 0x17);
    m.e8(0x04ca, 0x0a);
    m.e8(0x004e, 0x82);
    m.e32(0x0798, 0x9003_9003);
    m.e32(0x079c, 0x883c_883c);
    m.e32(0x07a4, 0xcb00_4010);
    m.e32(0x07a8, 0x0123_3425);
    m.poner16(0x020c, 0x0200);
}

fn propios_del_8703b(e: &mut Equipo) {
    let m = &mut e.regs;
    m.poner8(0x05a7, 0xff);
    m.e16(0x0428, 0x100a);
    m.e32(0x0500, 0x002f_a226);
    m.e32(0x0504, 0x005e_a324);
    m.e32(0x0508, 0x005e_a42b);
    m.e32(0x050c, 0x0000_a44f);
    m.e8(0x0640, 0x40);
    m.e8(0x0290, 0x0e);
    m.e8(0x0540, 0x04);
    m.e8(0x0541, 0x64);
    let v = m.l8(0x0542) & 0xf0;
    m.e8(0x0542, v);
    m.poner8(0x04c7, 0x80);
    m.e8(0x060c, 0x18);
    m.e8(0x04ca, 0x1f);
    m.quitar8(0x0420, 0x80);
    m.e16(0x055a, 0x02);
}

/// Recalibra el lazo del sintetizador: sin transmitir mientras dura.
pub(crate) fn calibrar_lazo(e: &mut Equipo) -> Result<(), Fallo> {
    let contexto = e.regs.l8(0x0d03);
    if contexto & 0x70 != 0 {
        e.regs.e8(0x0d03, contexto & !0x70);
    } else {
        e.regs.e8(0x0522, 0xff);
    }
    let antes = leer_rf(e, 0, 0x18, RF_TODO);
    escribir_rf(e, 0, 0x18, RF_TODO, antes | 0x8000);
    let listo = espera::hasta(1_000_000, || {
        pausa_us(10_000);
        leer_rf(e, 0, 0x18, 0x8000) != 1
    });
    escribir_rf(e, 0, 0x18, RF_TODO, antes);
    if contexto & 0x70 != 0 {
        e.regs.e8(0x0d03, contexto);
    } else {
        e.regs.e8(0x0522, 0x00);
    }
    e.regs.comprobar("calibrar el sintetizador")?;
    if !listo {
        return Err(Fallo::nuevo(Causa::PlazoVencido, "el sintetizador no terminó su calibración"));
    }
    Ok(())
}

pub fn preparar(e: &mut Equipo, r: &mut Radio) -> Result<(), Fallo> {
    let es_8703b = e.chip() == Chip::R8703b;
    e.regs.poner16(0x0002, 0x2003);
    e.regs.poner8(0x001f, 0x07);
    if es_8703b {
        escribir_rf(e, 0, 0x01, RF_TODO, 0x0780);
    }
    e.regs.e8(0x0025, 0x80);
    phy::tablas(e, r)?;
    let cristal = u32::from(r.efuse.cristal & 0x3f);
    campo(e, 0x002c, 0x00ff_f000, cristal | (cristal << 6));
    ajustes_del_mac(e);
    if es_8703b {
        propios_del_8703b(e);
    } else {
        propios_del_8723d(e, r);
    }
    calibrar_lazo(e)?;
    campo(e, 0x0c50, 0xff, 0x50);
    campo(e, 0x0c50, 0xff, 0x20);
    e.regs.comprobar("preparar la banda base")
}

/// Potencia medida a partir de la que un espurio se filtra.
const UMBRAL_DE_ESPURIO: u32 = 0x16;

/// Mide la potencia en una frecuencia de la banda base, con la radio callada.
fn hay_espurio(e: &mut Equipo, frecuencia: u32) -> bool {
    e.regs.e32(0x088c, 0xccf0_00c0);
    e.regs.e32(0x0808, frecuencia);
    e.regs.e32(0x0808, 0x0040_0000 | frecuencia);
    pausa_ms(30);
    let medida = e.regs.l32(0x08b4);
    e.regs.e32(0x0808, frecuencia);
    e.regs.e32(0x088c, 0xccc0_00c0);
    medida >= UMBRAL_DE_ESPURIO
}

/// En los canales que pisa un armónico del cristal, si el espurio se mide, se
/// filtra esa portadora; en los demás se quita el filtro.
fn filtro_de_espurios(e: &mut Equipo, canal: u8) {
    // Dónde se mide, la ventana del filtro y las portadoras que se descartan.
    let caso: Option<(u32, u32, [u32; 4])> = match (e.chip(), canal) {
        (Chip::R8723d, 13) => Some((0xfccd, 0x0b, [0x0400_0000, 0, 0, 0])),
        (Chip::R8723d, 14) => Some((0xff9a, 0x05, [0, 0, 0, 0x0008_0000])),
        (Chip::R8703b, 5) => Some((0xfccd, 0x0b, [0x0600_0000, 0, 0, 0])),
        (Chip::R8703b, 6) => Some((0xfc4d, 0x04, [0x0000_0600, 0, 0, 0])),
        (Chip::R8703b, 7) => Some((0xffcd, 0x03, [0, 0, 0, 0x0600_0000])),
        (Chip::R8703b, 8) => Some((0xff4d, 0x0a, [0, 0, 0, 0x0000_0380])),
        (Chip::R8703b, 13) => Some((0xfccd, 0x0b, [0x0600_0000, 0, 0, 0])),
        (Chip::R8703b, 14) => Some((0xff9a, 0x05, [0, 0, 0, 0x0018_0000])),
        _ => None,
    };
    let caso = caso.filter(|&(frecuencia, ..)| hay_espurio(e, frecuencia));
    let (ventana, portadoras) = caso.map_or((0x1f, [0; 4]), |(_, v, p)| (v, p));
    campo(e, 0x0c40, 0x1f00_0000, ventana);
    campo(e, 0x0c40, 1 << 9, u32::from(caso.is_some()));
    for (registro, v) in [0x0d40, 0x0d44, 0x0d48, 0x0d4c].into_iter().zip(portadoras) {
        e.regs.e32(registro, v);
    }
    campo(e, 0x0d2c, 1 << 28, u32::from(caso.is_some()));
}

fn radio(e: &mut Equipo, s: &Sintonia) {
    let base = |e: &mut Equipo, camino| (leer_rf(e, camino, 0x18, RF_TODO) & !0xff) | u32::from(s.central);
    let a = base(e, 0) & !0x0c00;
    let b = base(e, 1);
    let ancho = match s.ancho {
        0 => 0x0c00,
        _ => 0x0400,
    };
    escribir_rf(e, 0, 0x18, RF_TODO, a | ancho);
    escribir_rf(e, 1, 0x18, RF_TODO, b);
    if e.chip() == Chip::R8703b {
        escribir_rf(e, 0, 0x1e, RF_TODO, if s.ancho == 0 { 0x0c08 } else { 0x0c4c });
    }
    filtro_de_espurios(e, s.central);
}

fn banda_base(e: &mut Equipo, s: &Sintonia) {
    let japon = s.central == 14;
    let arriba = s.sub == SUB_ARRIBA;
    if e.chip() == Chip::R8703b {
        let filtro = if japon { [0, 0] } else { [0x5a7d_a0bd, 0x0000_223b] };
        e.regs.e32(0x0a24, filtro[0]);
        e.regs.e32(0x0a28, filtro[1]);
        if s.ancho == 0 {
            aplicar(e, &[(0x0800, 1, 0), (0x0900, 1, 0), (0x0ce4, 0xc000_0000, 0)]);
            e.regs.e32(0x0954, 0x4a88_0000);
            e.regs.e32(0x0c84, 0x19f6_0000);
        } else {
            aplicar(e, &[(0x0800, 1, 1), (0x0900, 1, 1)]);
            e.regs.e32(0x0954, 0x4010_0000);
            e.regs.e32(0x0c84, 0x51f6_0000);
            campo(e, 0x0a00, 0x10, u32::from(arriba));
            campo(e, 0x0d00, 0x0c00, if arriba { 2 } else { 1 });
            campo(e, 0x0818, 0x0c00_0000, if arriba { 1 } else { 2 });
        }
    } else {
        let filtro = if japon { [0x0000_b81c, 0, 0x0000_3667] } else { [0x64b8_0c1c, 0x0000_8810, 0x0123_5667] };
        e.regs.e32(0x0a24, filtro[0]);
        e.regs.e32(0x0a28, filtro[1]);
        e.regs.e32(0x0aac, filtro[2]);
        if s.ancho == 0 {
            aplicar(e, &[(0x0800, 1, 0), (0x0900, 1, 0), (0x0954, 1 << 19, 1), (0x0954, 0x0f00_0000, 0x0a)]);
        } else {
            aplicar(e, &[(0x0800, 1, 1), (0x0900, 1, 1), (0x0954, 1 << 19, 0)]);
            campo(e, 0x0a00, 0x10, u32::from(arriba));
        }
    }
}

pub fn sintonizar(e: &mut Equipo, s: &Sintonia) -> Result<(), Fallo> {
    if s.g5 || s.ancho > 1 {
        return Err(Fallo::no_soportado("este chip solo hace 20 y 40 MHz en 2,4 GHz"));
    }
    radio(e, s);
    canal::del_mac(e, s)?;
    banda_base(e, s);
    e.regs.comprobar("sintonizar el canal")
}

/// Un byte por tasa, en el orden de las tasas: CCK, OFDM y MCS0 a 7.
pub fn poner_potencias(e: &mut Equipo, indices: &[u8]) {
    const LUGARES: [(u32, u32); 20] = [
        (0x0e08, 0x0000_ff00),
        (0x086c, 0x0000_ff00),
        (0x086c, 0x00ff_0000),
        (0x086c, 0xff00_0000),
        (0x0e00, 0x0000_00ff),
        (0x0e00, 0x0000_ff00),
        (0x0e00, 0x00ff_0000),
        (0x0e00, 0xff00_0000),
        (0x0e04, 0x0000_00ff),
        (0x0e04, 0x0000_ff00),
        (0x0e04, 0x00ff_0000),
        (0x0e04, 0xff00_0000),
        (0x0e10, 0x0000_00ff),
        (0x0e10, 0x0000_ff00),
        (0x0e10, 0x00ff_0000),
        (0x0e10, 0xff00_0000),
        (0x0e14, 0x0000_00ff),
        (0x0e14, 0x0000_ff00),
        (0x0e14, 0x00ff_0000),
        (0x0e14, 0xff00_0000),
    ];
    for (&(registro, mascara), &indice) in LUGARES.iter().zip(indices) {
        campo(e, registro, mascara, u32::from(indice));
    }
}
