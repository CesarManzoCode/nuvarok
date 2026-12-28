//! La banda base y la radio del RTL8814A (cuatro cadenas de radio, hasta tres
//! flujos; aquí se usan dos). Lo del MAC que en otros chips viene como pasos
//! aquí se escribe a mano.

use alloc::format;

use controlador::espera::{self, pausa_ms};
use controlador::fallo::Fallo;
use realtek_wifi::Via;

use crate::canal::Sintonia;
use crate::efuse::Efuse;
use crate::equipo::Equipo;
use crate::phy::{self, Radio, aplicar, campo, escribir_rf, leer_rf};

/// Cadenas de radio que hay que cargar y calibrar.
pub const CADENAS_RF: usize = 4;
const AGC_TXPOTENCIA: u32 = 0x1998;
const POTENCIA_MAXIMA: u8 = 0x3f;

/// Los ajustes de la memoria de fábrica propios de este chip.
pub fn interpretar_fabrica(e: &Equipo, ef: &mut Efuse) {
    if ef.rfe & 0x80 != 0 {
        match e.regs.via() {
            Via::Pcie => ef.rfe = 0,
            Via::Usb => ef.rfe = 1,
            Via::Sdio => {}
        }
    }
}

/// El MAC: su tabla y los registros que la corrigen.
fn mac(e: &mut Equipo, r: &Radio) -> Result<(), Fallo> {
    e.regs.e16(0x0100, 0x06ff);
    phy::tabla_mac(e, r)?;
    let via = e.regs.via();
    let super_veloz = via == Via::Usb && e.regs.bus.velocidad_usb() >= 3;
    let agregados = e.par.agregados_usb;
    let m = &mut e.regs;
    if via == Via::Usb {
        m.e8(0x020b, agregados << 1);
    }
    m.e32(0x00b0, 0);
    m.e32(0x00b8, 0);
    m.poner_campo32(0x0440, 0x000f_ffff, 0x000f_ffff);
    m.e16(0x042a, 0x3030);
    m.e16(0x06a0, 0xffff);
    m.e16(0x06a2, 0x0400);
    m.e16(0x06a4, 0xffff);
    m.e8(0x04ca, 0x36);
    m.e8(0x04cb, 0x36);
    m.e16(0x0428, 0x100a);
    m.e16(0x063a, 0x100a);
    m.e16(0x0514, 0x100a);
    m.e16(0x0516, 0x100a);
    m.e32(0x0508, 0x005e_a42b);
    m.e32(0x050c, 0x0000_a44f);
    m.e32(0x0504, 0x005e_a324);
    m.e32(0x0500, 0x002f_a226);
    m.poner8(0x0420, 0x80);
    m.e8(0x0640, 0x80);
    m.e16(0x0550, 0x1010);
    m.poner_campo32(0x0540, 0x000f_ffff, 0x6404);
    m.e8(0x0558, 0x05);
    m.e8(0x0559, 0x02);
    m.e16(0x0510, 0x4413);
    m.e8(0x055d, 0xff);
    m.e32(0x1448, 0x0807_0807);
    m.e32(0x144c, 0x0807_0807);
    if super_veloz {
        m.quitar8(0xf008, 0x18);
        m.e16(0xf002, 0);
        m.quitar8(0x04bc, 0x40);
    } else if via == Via::Pcie {
        // La tarjeta de tamaño completo deja el GPIO7 suelto: hay que subirlo
        // para que se alimente la radio.
        m.quitar8(0x0040, 0x03);
        m.quitar8(0x0047, 0x80);
        m.poner8(0x0046, 0x80);
        m.poner8(0x0045, 0x80);
        m.poner8(0x0064, 0x04);
        m.poner8(0x0065, 0x01);
        m.poner8(0x004f, 0x09);
    }
    e.regs.comprobar("preparar el MAC")
}

/// Qué cadenas reciben CCK.
fn caminos_de_recepcion(e: &mut Equipo) {
    e.regs.quitar32(0x0a2c, 0x0044_0000);
    aplicar(e, &[(0x0a04, 0xf000_0000, 0x4), (0x0a04, 0x0f00_0000, 0x5)]);
}

/// Carga la banda base y las cuatro radios.
pub fn preparar(e: &mut Equipo, r: &mut Radio) -> Result<(), Fallo> {
    mac(e, r)?;
    match e.regs.via() {
        Via::Usb => e.regs.poner8(0x0002, 0x04),
        Via::Pcie => e.regs.poner8(0x0002, 0x40),
        Via::Sdio => {}
    }
    e.regs.poner8(0x1002, 0x03);
    for d in [0x001f, 0x0020, 0x0021, 0x0076] {
        e.regs.e8(d, 0x07);
    }
    phy::tablas_de_radio(e, r)?;
    let cristal = u32::from(r.efuse.cristal & 0x3f);
    campo(e, 0x002c, 0x07ff_8000, cristal | cristal << 6);
    caminos_de_recepcion(e);
    let v = leer_rf(e, 0, 0x1c, phy::RF_TODO);
    for camino in 1..CADENAS_RF {
        escribir_rf(e, camino, 0x1c, phy::RF_TODO, v);
    }
    e.regs.poner32(0x0808, 0x3000_0000);
    e.regs.e8(0x0423, 0xff);
    e.regs.e32(0x04cc, 0x0201_ffff);
    e.regs.e8(0x0577, 0x03);
    e.regs.e8(0x0652, 0);
    e.regs.quitar8(0x0040, 0x20);
    // Recepción CCK en varias antenas.
    aplicar(
        e,
        &[(0x0a00, 0x8000, 0), (0x0a70, 0x80, 0), (0x0a74, 0x100, 0), (0x0a14, 0x80, 0), (0x0a20, 0x30, 1), (0x0a84, 0x1000_0000, 1)],
    );
    // El cableado del frente de radio según la placa.
    let conectores = match r.efuse.rfe {
        1 | 2 => Some(0xf0),
        0 => Some(0xc0),
        _ => None,
    };
    if let Some(bits) = conectores {
        campo(e, 0x1994, 0xf, 0xf);
        e.regs.poner8(0x0042, bits);
    }
    e.regs.quitar8(0x04c6, 0x08);
    e.regs.e8(0x0652, 235);
    e.regs.e8(0x0421, 0x1f);
    if e.regs.via() == Via::Usb {
        e.regs.e8(0x0070, 0);
        e.regs.e8(0x003e, 0);
    }
    e.regs.comprobar("preparar la banda base")
}

/// Los pines del frente de radio según la banda y la placa.
fn frente(e: &mut Equipo, r: &Radio, g5: bool) {
    let (abc, d, inv, con_d) = match (r.efuse.rfe, g5) {
        (2, false) => (0x7270_7270, 0x7770_7770, 0x72, true),
        (1, false) => (0x7777_7777, 0x7777_7777, 0x77, true),
        (_, false) => (0x7777_7777, 0, 0x77, false),
        (2, true) => (0x3717_3717, 0x7717_7717, 0x37, true),
        (1, true) => (0x3317_3317, 0x7717_7717, 0x33, true),
        (_, true) => (0x5477_5477, 0x5477_5477, 0x54, true),
    };
    for reg in [0x0cb0, 0x0eb0, 0x18b4] {
        e.regs.e32(reg, abc);
    }
    if con_d {
        e.regs.e32(0x1ab4, d);
    }
    campo(e, 0x1abc, 0x0ff0_0000, inv);
}

fn escala(e: &mut Equipo, r: &Radio, g5: bool) {
    const VALORES: [u32; 4] = [0x200, 0x16a, 0x101, 0x0b6];
    let v = r.efuse.escala_cruda[usize::from(g5)];
    for (camino, reg) in [0x0c1c, 0x0e1c, 0x181c, 0x1a1c].into_iter().enumerate() {
        campo(e, reg, 0xffe0_0000, VALORES[usize::from((v >> (2 * camino)) & 3)]);
    }
}

fn reloj_adc(e: &mut Equipo, ancho: u8) {
    campo(e, 0x08ac, 0x3, u32::from(ancho.min(2)));
}

fn ganancia_por_ancho(e: &mut Equipo, g5: bool, ancho: u8) {
    let v = match ancho {
        0 => 6,
        1 => if g5 { 8 } else { 7 },
        _ => 3,
    };
    campo(e, 0x082c, 0xf000, v);
}

fn cambiar_banda(e: &mut Equipo, r: &Radio, g5: bool, ancho: u8) -> Result<(), Fallo> {
    e.regs.quitar8(0x1002, 0x01);
    if !g5 {
        campo(e, 0x0958, 0x1f, 0);
        frente(e, r, false);
        aplicar(e, &[(0x080c, 0xf0, 0x2), (0x0a04, 0x0f00_0000, 0x5), (0x0808, 0x3000_0000, 0x3)]);
        e.regs.e8(0x0454, 0);
        campo(e, 0x0a80, 1 << 18, 0);
    } else {
        e.regs.e8(0x0454, 0x80);
        campo(e, 0x0a80, 1 << 18, 1);
        frente(e, r, true);
        aplicar(e, &[(0x080c, 0xf0, 0x0), (0x0a04, 0x0f00_0000, 0xf), (0x0808, 0x3000_0000, 0x2)]);
    }
    escala(e, r, g5);
    reloj_adc(e, ancho);
    ganancia_por_ancho(e, g5, ancho);
    e.regs.poner8(0x1002, 0x01);
    e.regs.comprobar("cambiar de banda")
}

fn canal_de_radio(e: &mut Equipo, s: &Sintonia) {
    let c = s.central;
    let zona = match c {
        36..=48 => 0x494,
        50..=64 => 0x453,
        100..=116 => 0x452,
        118.. => 0x412,
        _ => 0x96a,
    };
    campo(e, 0x0860, 0x1ffe_0000, zona);
    let tramo = match c {
        36..=64 => 0x101,
        100..=140 => 0x301,
        141.. => 0x501,
        _ => 0x000,
    };
    for camino in 0..CADENAS_RF {
        escribir_rf(e, camino, 0x18, 0x0007_03ff, tramo << 8 | u32::from(c));
    }
    let tabla = match c {
        36..=64 => Some(1),
        100..=144 => Some(2),
        149.. => Some(3),
        _ => None,
    };
    if let Some(t) = tabla {
        campo(e, 0x0958, 0x1f, t);
    }
}

/// El filtro de transmisión CCK de 2,4 GHz según el canal.
fn filtro_cck(e: &mut Equipo, canal: u8) {
    let (uno, dos, tres) = match canal {
        1..=11 => (0x1a1b_0030, 0x090e_1317, 0x0000_0204),
        12..=13 => (0x1a1b_0030, 0x090e_1217, 0x0000_0305),
        14 => (0x1a1b_0030, 0x0000_0e17, 0),
        _ => return,
    };
    e.regs.e32(0x0a20, uno);
    e.regs.e32(0x0a24, dos);
    e.regs.e32(0x0a28, tres);
}

/// El arreglo del reloj de los convertidores que pide el corte A.
fn reloj_de_corte_a(e: &mut Equipo) -> Result<(), Fallo> {
    if e.corte != 0 {
        return Ok(());
    }
    const IQC: [[u32; 4]; 2] = [[0x0c10, 0x0e10, 0x1810, 0x1a10], [0x0c14, 0x0e14, 0x1814, 0x1a14]];
    const POTENCIA_AFE: [u32; 4] = [0x0c60, 0x0e60, 0x1860, 0x1a60];
    const MONITOR: [u32; 4] = [0x0c5c, 0x0e5c, 0x185c, 0x1a5c];
    let pausa = e.regs.l8(0x0522);
    let depurar = e.regs.l32(0x08fc);
    let recepcion = e.regs.l32(0x0808);
    e.regs.e8(0x0522, 0x3f);
    let mut iqc = [0u32; 4];
    for (i, v) in iqc.iter_mut().enumerate() {
        *v = e.regs.l32(IQC[0][i]);
        e.regs.e32(IQC[0][i], 0);
        e.regs.e32(IQC[1][i], 0);
    }
    campo(e, 0x0a14, 0x300, 0x3);
    e.regs.e32(0x08fc, 0);
    let mut activo = 0;
    if !espera::hasta(10_000, || {
        activo = e.regs.l32(0x0fa0) & 0x803e_0008;
        activo == 0
    }) {
        e.anotar(format!("el MAC no quedó quieto para ajustar el reloj ({:#010x})", activo));
    }
    e.regs.e8(0x0808, 0x11);
    campo(e, 0x090c, 1 << 13, 1);
    e.regs.poner_campo8(0x0765, 0x06, 0x3);
    campo(e, 0x0804, 1 << 2, 1);
    for reg in POTENCIA_AFE {
        e.regs.e32(reg, 0x1580_0002);
        e.regs.e32(reg, 0x0180_8003);
    }
    e.regs.poner_campo8(0x0765, 0x04, 0);
    campo(e, 0x0804, 1 << 2, 0);
    for reg in MONITOR {
        e.regs.e32(reg, 0x0d08_0058);
    }
    for reg in MONITOR {
        e.regs.e32(reg, 0x0d00_0058);
    }
    for reg in POTENCIA_AFE {
        e.regs.e32(reg, 0x0580_8032);
    }
    e.regs.poner_campo8(0x0765, 0x04, 1);
    campo(e, 0x0804, 1 << 2, 1);
    for reg in POTENCIA_AFE {
        e.regs.e32(reg, 0x0580_8032);
    }
    for reg in POTENCIA_AFE {
        e.regs.e32(reg, 0x0580_0002);
        e.regs.e32(reg, 0x0780_8003);
    }
    e.regs.poner_campo8(0x0765, 0x06, 0);
    campo(e, 0x0804, 1 << 2, 0);
    campo(e, 0x090c, 1 << 13, 0);
    e.regs.e8(0x0522, pausa);
    e.regs.e32(0x08fc, depurar);
    e.regs.e32(0x0808, recepcion);
    for (i, v) in iqc.into_iter().enumerate() {
        e.regs.e32(IQC[0][i], v);
        e.regs.e32(IQC[1][i], 0x0100_0000);
    }
    campo(e, 0x0a14, 0x300, 0);
    e.regs.comprobar("ajustar el reloj de los convertidores")
}

/// Para las placas con módulo en la tarjeta: en el canal 140, umbrales propios.
fn umbrales_del_140(e: &mut Equipo, r: &mut Radio, canal: u8) {
    if canal == 140 {
        if r.umbrales[0] == 0 {
            r.umbrales[0] = e.regs.l32(0x082c);
        }
        if r.umbrales[1] == 0 {
            r.umbrales[1] = e.regs.l32(0x0830);
        }
        e.regs.e32(0x082c, 0x7543_8170);
        e.regs.e32(0x0830, 0x79a1_8a0a);
    } else {
        if e.regs.l32(0x082c) == 0x7543_8170 && r.umbrales[0] != 0 {
            e.regs.e32(0x082c, r.umbrales[0]);
        }
        if e.regs.l32(0x0830) == 0x79a1_8a0a && r.umbrales[1] != 0 {
            e.regs.e32(0x0830, r.umbrales[1]);
        }
        r.umbrales = [e.regs.l32(0x082c), e.regs.l32(0x0830)];
    }
}

/// El filtro de banda angosta que quita un espurio en 2,4 GHz.
fn filtro_angosto_24(e: &mut Equipo, r: &Radio, primario: u8) {
    if !matches!(r.efuse.rfe, 0 | 1 | 6 | 7) {
        return;
    }
    const TONOS: [u32; 27] = [
        25, 55, 85, 115, 135, 155, 185, 205, 225, 245, 265, 285, 305, 335, 355, 375, 395, 415, 435, 455, 485, 505, 525, 555, 585, 615, 635,
    ];
    let interferencia: u32 = match primario {
        14 => 2480,
        4..=8 => 2440,
        _ => {
            campo(e, 0x087c, 1 << 13, 0);
            return;
        }
    };
    let frecuencia = 2412 + u32::from(primario).saturating_sub(1) * 5;
    let tono = frecuencia.abs_diff(interferencia) << 5;
    let indice = TONOS.iter().position(|&t| tono < t).map_or(0, |i| i as u32 + 1);
    aplicar(e, &[(0x087c, 0xfc000, indice), (0x087c, 1 << 13, 1)]);
}

/// Los espurios de 5280, 5600 y 5760 MHz: se enmascara el tono donde caen.
fn quitar_espurios(e: &mut Equipo, r: &mut Radio, s: &Sintonia) {
    // (tono, máscara de 0x880, 0x884, 0x898 y 0x89c).
    let c = s.central;
    let placa = r.efuse.rfe;
    let caso = match (placa, s.ancho) {
        (0, 1) if c == 54 || c == 118 => Some((0x3e >> 1, [0, 1, 0, 0])),
        (0..=2, 1) if c == 151 => Some((0x1e >> 1, [1 << 16, 0, 0, 0])),
        (0, 2) if c == 58 || c == 122 => Some((0x3a >> 1, [0, 0, 0, 1])),
        (0..=2, 2) if c == 155 => Some((0x5a >> 1, [0, 0, 1 << 16, 0])),
        (0..=2, 0) if c == 153 => Some((0x1e >> 1, [0, 0, 0, 1 << 16])),
        _ => None,
    };
    if placa == 0 && s.ancho == 0 {
        umbrales_del_140(e, r, c);
    }
    let (tono, activo, mascaras) = match caso {
        Some((t, m)) => (t, 1, m),
        None => (0xfc >> 1, 0, [0; 4]),
    };
    campo(e, 0x087c, 0x000f_e000, tono);
    campo(e, 0x0874, 1, activo);
    for (reg, v) in [0x0880, 0x0884, 0x0898, 0x089c].into_iter().zip(mascaras) {
        e.regs.e32(reg, v);
    }
    filtro_angosto_24(e, r, s.primario);
}

fn ancho_de_banda(e: &mut Equipo, r: &mut Radio, s: &Sintonia) -> Result<(), Fallo> {
    let v = e.regs.l16(0x0668) & !0x0180;
    let modo = match s.ancho {
        2 => 0x0100,
        1 => 0x0080,
        _ => 0,
    };
    e.regs.e16(0x0668, v | modo);
    let txsc20 = u32::from(s.sub);
    let txsc40 = match (s.ancho, s.sub) {
        (2, 1 | 3) => 0x9,
        (2, _) => 0xa,
        _ => 0,
    };
    let txsc = (txsc20 & 0x0f) | (txsc40 << 4);
    e.regs.e8(0x0483, txsc as u8);
    reloj_adc(e, s.ancho);
    ganancia_por_ancho(e, s.g5, s.ancho);
    if s.ancho == 2 {
        campo(e, 0x08ac, 0x3c, txsc);
    } else if s.ancho == 1 {
        campo(e, 0x08ac, 0x3c, txsc);
        if txsc == 1 {
            e.regs.poner32(0x0a00, 1 << 4);
        } else {
            e.regs.quitar32(0x0a00, 1 << 4);
        }
    }
    let bits = match s.ancho {
        1 => 1,
        2 => 0,
        _ => 3,
    };
    for camino in 0..CADENAS_RF {
        escribir_rf(e, camino, 0x18, 0x0c00, bits);
    }
    reloj_de_corte_a(e)?;
    quitar_espurios(e, r, s);
    Ok(())
}

pub fn sintonizar(e: &mut Equipo, r: &mut Radio, s: &Sintonia) -> Result<(), Fallo> {
    let estaba_en_5 = e.regs.l8(0x0454) & 0x80 != 0;
    if s.g5 != estaba_en_5 {
        cambiar_banda(e, r, s.g5, s.ancho)?;
    }
    canal_de_radio(e, s);
    filtro_cck(e, s.central);
    ancho_de_banda(e, r, s)?;
    e.regs.comprobar("sintonizar el canal")
}

/// Cada tasa se escribe en la tabla de potencias del chip, camino por camino.
pub fn poner_potencias(e: &mut Equipo, indices: [&[u8]; CADENAS_RF], g5: bool) {
    // CCK solo en 2,4 GHz; OFDM, HT y VHT de uno a tres flujos.
    const RANGOS: [(u8, u8); 8] = [(0, 4), (4, 12), (12, 20), (44, 54), (20, 28), (54, 64), (28, 36), (64, 74)];
    for (camino, de) in indices.into_iter().enumerate() {
        for (n, (desde, hasta)) in RANGOS.into_iter().enumerate() {
            if g5 && n == 0 {
                continue;
            }
            for tasa in desde..hasta {
                let indice = de.get(usize::from(tasa)).copied().unwrap_or(0);
                let indice = indice.saturating_add(2).min(POTENCIA_MAXIMA);
                let palabra = 0x0080_1000 | u32::from(indice) << 24 | (camino as u32) << 8 | u32::from(tasa);
                e.regs.e32(AGC_TXPOTENCIA, palabra);
                // La primera escritura enciende la tabla; la de 1 Mb/s se repite.
                if tasa == 0 {
                    e.regs.e32(AGC_TXPOTENCIA, palabra);
                }
            }
        }
    }
}

/// La señal de una trama con cuatro cadenas: en ahorro de energía el chip da
/// ganancias imposibles, así que se toma la segunda más baja.
pub fn senal(v: [i8; 4]) -> i8 {
    let [a, b, c, d] = v;
    let uno = a.min(b).max(c.min(d));
    let otro = a.max(b).min(c.max(d));
    uno.min(otro)
}

const AFE: [u32; 4] = [0x0c60, 0x0e60, 0x1860, 0x1a60];
/// Los registros de índice de transmisión de cada cadena.
const INDICE_TX: [u32; 4] = [0x0c94, 0x0e94, 0x1894, 0x1a94];
const MAC_RESPALDO: [u32; 2] = [0x0520, 0x0550];
const BB_RESPALDO: [u32; 14] =
    [0x0a14, 0x0808, 0x0838, 0x090c, 0x0810, 0x0cb0, 0x0eb0, 0x18b4, 0x1ab4, 0x1abc, 0x09a4, 0x0764, 0x0cbc, 0x0910];

fn modo_afe(e: &mut Equipo, calibrando: bool) {
    for reg in AFE {
        e.regs.e32(reg, if calibrando { 0x0e80_8003 } else { 0x0780_8003 });
    }
    campo(e, 0x090c, 1 << 13, 1);
    e.regs.poner8(0x0765, 0x06);
    e.regs.quitar8(0x0765, 0x06);
    e.regs.poner32(0x0804, 1 << 2);
    e.regs.quitar32(0x0804, 1 << 2);
}

fn reiniciar_nctl(e: &mut Equipo) {
    for v in [0x06, 0x02] {
        e.regs.e32(0x1b00, 0xf800_0000);
        e.regs.e32(0x1b80, v);
    }
}

fn silenciar_mac(e: &mut Equipo) {
    e.regs.e8(0x0522, 0x3f);
    e.regs.quitar32(0x0550, 0x0808);
    e.regs.e8(0x0808, 0);
    campo(e, 0x0838, 0xf, 0xe);
    e.regs.poner32(0x0a14, 0x300);
    for reg in [0x0cb0, 0x0eb0, 0x18b4, 0x1ab4] {
        e.regs.e32(reg, 0x7777_7777);
    }
    aplicar(e, &[(0x1abc, 0x0ff0_0000, 0x77), (0x0910, 0x00c0_0000, 0), (0x0cbc, 0xf, 0)]);
}

/// Espera a que termine lo lanzado; `false` si no terminó.
fn terminado(e: &mut Equipo, plazo_us: u64) -> bool {
    espera::hasta(plazo_us, || e.regs.l32(0x1b00) & 1 == 0)
}

/// La fuga del oscilador local de una cadena.
fn calibrar_fuga(e: &mut Equipo, camino: usize) {
    campo(e, 0x09a4, 0x0030_0000, camino as u32);
    e.regs.e32(0x1b00, 0xf800_0001 | 1 << (camino + 4));
    pausa_ms(1);
    if !terminado(e, 10_000) {
        e.anotar(format!("la calibración de fuga de la cadena {} no terminó", camino));
        reiniciar_nctl(e);
        escribir_rf(e, camino, 0x08, phy::RF_TODO, 0x08400);
        return;
    }
    e.regs.e32(0x1b00, 0xf800_0000 | (camino as u32) << 1);
    e.regs.e32(0x1bd4, 0x003f_0001);
    let leido = |e: &mut Equipo, mascara: u32| (e.regs.campo32(0x1bfc, mascara) + 0x10) & 0x1f;
    let mut i = leido(e, 0x003e);
    let mut q = leido(e, 0x003e_0000);
    for paso in 1..5u32 {
        i += (i & 1 << (4 - paso)) << (paso * 2);
        q += (q & 1 << (4 - paso)) << (paso * 2);
    }
    escribir_rf(e, camino, 0x08, 0x07c00, i >> 4);
    escribir_rf(e, camino, 0x08, 0xf8000, q >> 4);
}

/// Lanza una calibración hasta cuatro veces; `true` si alguna salió bien.
fn lanzar(e: &mut Equipo, camino: usize, orden: u32) -> bool {
    for _ in 0..4 {
        campo(e, 0x09a4, 0x0030_0000, camino as u32);
        e.regs.e32(0x1b00, orden);
        pausa_ms(10);
        if !terminado(e, 20_000) {
            reiniciar_nctl(e);
        } else if e.regs.l32(0x1b08) & 1 << 26 == 0 {
            return true;
        }
    }
    false
}

fn calibrar_tx(e: &mut Equipo, camino: usize, ancho: u8) -> Option<u32> {
    let orden = 0xf800_0001 | u32::from(ancho + 3) << 8 | 1 << (camino + 4);
    let bien = lanzar(e, camino, orden);
    e.regs.e32(0x1b00, 0xf800_0000 | (camino as u32) << 1);
    bien.then(|| e.regs.l32(0x1b38))
}

fn calibrar_rx(e: &mut Equipo, camino: usize, ancho: u8, g5: bool, matriz_tx: Option<u32>) {
    if !g5 {
        // Con la ganancia de recepción puesta para el bucle interno.
        escribir_rf(e, camino, 0xdf, 1 << 11, 1);
        escribir_rf(e, camino, 0x56, phy::RF_TODO, 0x51ce1);
        match camino {
            0 | 1 => e.regs.e32(0x0eb0, 0x5477_5477),
            2 => e.regs.e32(0x18b4, 0x5477_5477),
            _ => {
                e.regs.e32(0x1abc, 0x7540_0000);
                e.regs.e32(0x1ab4, 0x7777_7777);
            }
        }
    }
    let orden = 0xf800_0001 | u32::from(9u8.saturating_sub(ancho)) << 8 | 1 << (camino + 4);
    let bien = lanzar(e, camino, orden);
    e.regs.e32(0x1b00, 0xf800_0000 | (camino as u32) << 1);
    if bien {
        e.regs.e32(0x1b3c, 0x2000_0000);
        e.regs.l32(0x1b3c);
    }
    match matriz_tx {
        Some(m) => e.regs.e32(0x1b38, m),
        None => campo(e, INDICE_TX[camino & 3], 1, 0),
    }
    if !bien {
        campo(e, INDICE_TX[camino & 3], 0x0c00, 0);
    }
    if !g5 {
        escribir_rf(e, camino, 0xdf, 1 << 11, 0);
    }
}

/// El equilibrio I/Q y la fuga del oscilador de las cuatro cadenas.
pub fn calibrar(e: &mut Equipo, s: &Sintonia) -> Result<(), Fallo> {
    let mut mac = [0u32; 2];
    let mut bb = [0u32; 14];
    for (v, reg) in mac.iter_mut().zip(MAC_RESPALDO) {
        *v = e.regs.l32(reg);
    }
    for (v, reg) in bb.iter_mut().zip(BB_RESPALDO) {
        *v = e.regs.l32(reg);
    }
    modo_afe(e, true);
    let mut radio = [0u32; CADENAS_RF];
    for (camino, v) in radio.iter_mut().enumerate() {
        *v = leer_rf(e, camino, 0x00, phy::RF_TODO);
    }
    silenciar_mac(e);

    for camino in 0..CADENAS_RF {
        escribir_rf(e, camino, 0x58, 1 << 19, 1);
    }
    for reg in INDICE_TX {
        campo(e, reg, 0x0c01, 0x401);
    }
    e.regs.e32(0x1b00, if s.g5 { 0xf800_0ff1 } else { 0xf800_0ef1 });
    pausa_ms(1);
    e.regs.e32(0x0810, 0x2010_1063);
    e.regs.e32(0x090c, 0x0b00_c000);
    for camino in 0..CADENAS_RF {
        calibrar_fuga(e, camino);
    }
    let mut matrices = [None; CADENAS_RF];
    for (camino, m) in matrices.iter_mut().enumerate() {
        *m = calibrar_tx(e, camino, s.ancho);
        if m.is_none() {
            e.anotar(format!("la calibración de transmisión de la cadena {} falló", camino));
        }
    }
    for (camino, m) in matrices.into_iter().enumerate() {
        calibrar_rx(e, camino, s.ancho, s.g5, m);
    }

    reiniciar_nctl(e);
    modo_afe(e, false);
    for (v, reg) in mac.into_iter().zip(MAC_RESPALDO) {
        e.regs.e32(reg, v);
    }
    for (v, reg) in bb.into_iter().zip(BB_RESPALDO) {
        e.regs.e32(reg, v);
    }
    for camino in 0..CADENAS_RF {
        escribir_rf(e, camino, 0xef, phy::RF_TODO, 0);
        escribir_rf(e, camino, 0x8f, phy::RF_TODO, 0x88001);
    }
    for (camino, v) in radio.into_iter().enumerate() {
        escribir_rf(e, camino, 0x00, phy::RF_TODO, v);
    }
    e.regs.comprobar("calibrar el equilibrio I/Q")
}
