//! Los sintonizadores de frecuencia intermedia cero de los RTL2832U: E4000 de
//! Elonics, FC2580 de FCI y TUA9001 de Infineon.

use alloc::format;

use controlador::{Fallo, espera};

use crate::comun::{Bus, argumento};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CeroIf {
    E4000,
    Fc2580,
    Tua9001,
}

/// Reloj del E4000, el del puente.
const RELOJ_E4000: u64 = 28_800_000;
/// Reloj interno del FC2580.
const RELOJ_FC2580: u64 = 16_384_000;

// ---- E4000 ------------------------------------------------------------------

const E4000_INICIO: [(u8, &[u8]); 12] = [
    (0x00, &[0x01]),
    (0x06, &[0x00]),
    (0x7a, &[0x96]),
    (0x7e, &[0x01, 0xfe]),
    (0x82, &[0x00]),
    (0x24, &[0x05]),
    (0x87, &[0x20, 0x01]),
    (0x9f, &[0x7f, 0x07]),
    (0x2d, &[0x1f]),
    (0x70, &[0x01, 0x01]),
    (0x1a, &[0x17]),
    (0x1f, &[0x1a]),
];

/// (hasta qué Hz, registro del divisor, por cuánto se multiplica).
const E4000_PLL: [(u64, u8, u64); 11] = [
    (72_400_000, 0x0f, 48), (81_200_000, 0x0e, 40), (108_300_000, 0x0d, 32), (162_500_000, 0x0c, 24),
    (216_600_000, 0x0b, 16), (325_000_000, 0x0a, 12), (350_000_000, 0x09, 8), (432_000_000, 0x03, 8),
    (667_000_000, 0x02, 6), (1_200_000_000, 0x01, 4), (u64::MAX, 0x00, 2),
];
/// Hasta qué Hz vale cada posición del filtro de entrada.
const E4000_LNA: [(u64, u8); 32] = [
    (370_000_000, 0), (392_500_000, 1), (415_000_000, 2), (437_500_000, 3), (462_500_000, 4), (490_000_000, 5),
    (522_500_000, 6), (557_500_000, 7), (595_000_000, 8), (642_500_000, 9), (695_000_000, 10),
    (740_000_000, 11), (800_000_000, 12), (865_000_000, 13), (930_000_000, 14), (1_000_000_000, 15),
    (1_310_000_000, 0), (1_340_000_000, 1), (1_385_000_000, 2), (1_427_500_000, 3), (1_452_500_000, 4),
    (1_475_000_000, 5), (1_510_000_000, 6), (1_545_000_000, 7), (1_575_000_000, 8), (1_615_000_000, 9),
    (1_650_000_000, 10), (1_670_000_000, 11), (1_690_000_000, 12), (1_710_000_000, 13),
    (1_735_000_000, 14), (u64::MAX, 15),
];
/// (hasta qué ancho, registro 0x11, registro 0x12).
const E4000_FILTRO: [(u32, u8, u8); 33] = [
    (4_300_000, 0xfd, 0x1f), (4_400_000, 0xfd, 0x1e), (4_480_000, 0xfc, 0x1d), (4_560_000, 0xfc, 0x1c),
    (4_600_000, 0xfc, 0x1b), (4_800_000, 0xfc, 0x1a), (4_900_000, 0xfc, 0x19), (5_000_000, 0xfc, 0x18),
    (5_100_000, 0xfc, 0x17), (5_200_000, 0xfc, 0x16), (5_400_000, 0xfc, 0x15), (5_500_000, 0xfc, 0x14),
    (5_600_000, 0xfc, 0x13), (5_800_000, 0xfb, 0x12), (5_900_000, 0xfb, 0x11), (6_000_000, 0xfb, 0x10),
    (6_200_000, 0xfb, 0x0f), (6_400_000, 0xfa, 0x0e), (6_600_000, 0xfa, 0x0d), (6_800_000, 0xf9, 0x0c),
    (7_200_000, 0xf9, 0x0b), (7_400_000, 0xf9, 0x0a), (7_600_000, 0xf8, 0x09), (7_800_000, 0xf8, 0x08),
    (8_200_000, 0xf8, 0x07), (8_600_000, 0xf7, 0x06), (8_800_000, 0xf7, 0x05), (9_200_000, 0xf7, 0x04),
    (9_600_000, 0xf6, 0x03), (10_000_000, 0xf6, 0x02), (10_600_000, 0xf5, 0x01), (11_000_000, 0xf5, 0x00),
    (u32::MAX, 0x00, 0x20),
];
/// (hasta qué Hz, registro 0x07, registro 0x78).
const E4000_BANDA: [(u64, u8, u8); 4] =
    [(140_000_000, 0x01, 0x03), (350_000_000, 0x03, 0x03), (1_000_000_000, 0x05, 0x03), (u64::MAX, 0x07, 0x00)];
/// Los cuatro pasos con que se miden los desvíos de continua.
const E4000_CONTINUA: [(u8, &[u8]); 4] =
    [(0x15, &[0x00, 0x7e, 0x24]), (0x15, &[0x00, 0x7f]), (0x15, &[0x01]), (0x16, &[0x7e])];

// ---- FC2580 -----------------------------------------------------------------

const FC2580_INICIO: [(u8, u8); 16] = [
    (0x00, 0x00), (0x12, 0x86), (0x14, 0x5c), (0x16, 0x3c), (0x1f, 0xd2), (0x09, 0xd7), (0x0b, 0xd5),
    (0x0c, 0x32), (0x0e, 0x43), (0x21, 0x0a), (0x22, 0x82), (0x45, 0x10), (0x4c, 0x00), (0x3f, 0x88),
    (0x02, 0x0e), (0x58, 0x14),
];
/// Los registros que dependen de la frecuencia y, por tramo, sus valores;
/// `0xff` es no tocarlo.
const FC2580_REGISTROS: [u8; 24] = [
    0x25, 0x27, 0x28, 0x29, 0x2b, 0x2c, 0x2d, 0x30, 0x44, 0x50, 0x53, 0x5f, 0x61, 0x62, 0x63, 0x67, 0x68, 0x69,
    0x6a, 0x6b, 0x6c, 0x6d, 0x6e, 0x6f,
];
const FC2580_TRAMOS: [(u64, [u8; 24]); 5] = [
    (400_000_000, [
        0xff, 0x77, 0x33, 0x40, 0xff, 0xff, 0xff, 0x09, 0xff, 0x8c, 0x50, 0x0f, 0x07, 0x00, 0x15, 0x03, 0x05, 0x10,
        0x12, 0x08, 0x0a, 0x78, 0x32, 0x54,
    ]),
    (538_000_000, [
        0xf0, 0x77, 0x53, 0x60, 0xff, 0xff, 0x9f, 0x09, 0xff, 0x8c, 0x50, 0x13, 0x07, 0x06, 0x15, 0x06, 0x08, 0x10,
        0x12, 0x0b, 0x0c, 0x78, 0x32, 0x14,
    ]),
    (794_000_000, [
        0xf0, 0x77, 0x53, 0x60, 0xff, 0xff, 0x9f, 0x09, 0xff, 0x8c, 0x50, 0x15, 0x03, 0x03, 0x15, 0x03, 0x05, 0x0c,
        0x0e, 0x0b, 0x0c, 0x78, 0x32, 0x14,
    ]),
    (1_000_000_000, [
        0xf0, 0x77, 0x53, 0x60, 0xff, 0xff, 0x8f, 0x09, 0xff, 0x8c, 0x50, 0x15, 0x07, 0x06, 0x15, 0x07, 0x09, 0x10,
        0x12, 0x0b, 0x0c, 0x78, 0x32, 0x14,
    ]),
    (u64::MAX, [
        0xff, 0xff, 0xff, 0xff, 0x70, 0x37, 0xe7, 0x09, 0x20, 0x8c, 0x50, 0x0f, 0x0f, 0x00, 0x13, 0x00, 0x02, 0x0c,
        0x0e, 0x08, 0x0a, 0xa0, 0x50, 0x14,
    ]),
];

// ---- TUA9001 ----------------------------------------------------------------

const TUA9001_INICIO: [(u8, u16); 15] = [
    (0x1e, 0x6512), (0x25, 0xb888), (0x39, 0x5460), (0x3b, 0x00c0), (0x3a, 0xf000), (0x08, 0x0000),
    (0x32, 0x0030), (0x41, 0x703a), (0x40, 0x1c78), (0x2c, 0x1c00), (0x36, 0xc013), (0x37, 0x6f18),
    (0x27, 0x0008), (0x2a, 0x0001), (0x34, 0x0a40),
];

impl CeroIf {
    pub fn nombre(self) -> &'static str {
        match self {
            CeroIf::E4000 => "E4000",
            CeroIf::Fc2580 => "FC2580",
            CeroIf::Tua9001 => "TUA9001",
        }
    }

    fn dir(self) -> u8 {
        match self {
            CeroIf::E4000 => 0x64,
            CeroIf::Fc2580 => 0x56,
            CeroIf::Tua9001 => 0x60,
        }
    }

    /// Escribe desde `registro`; como mucho cinco bytes seguidos.
    fn escribir(self, bus: &mut dyn Bus, registro: u8, datos: &[u8]) -> Result<(), Fallo> {
        let mut b = [0u8; 6];
        b[0] = registro;
        let n = datos.len().min(b.len() - 1);
        b[1..1 + n].copy_from_slice(&datos[..n]);
        bus.enviar(self.dir(), &b[..1 + n])
    }

    pub fn iniciar(self, bus: &mut dyn Bus) -> Result<(), Fallo> {
        match self {
            CeroIf::E4000 => {
                // La primera tras encender puede no contestarla.
                let _ = bus.preguntar(self.dir(), 0x02, &mut [0u8; 1]);
                for (r, v) in E4000_INICIO {
                    self.escribir(bus, r, v)?;
                }
            }
            CeroIf::Fc2580 => {
                for (r, v) in FC2580_INICIO {
                    self.escribir(bus, r, &[v])?;
                }
            }
            CeroIf::Tua9001 => {
                for (r, v) in TUA9001_INICIO {
                    self.escribir(bus, r, &v.to_be_bytes())?;
                }
            }
        }
        Ok(())
    }

    pub fn dormir(self, bus: &mut dyn Bus) -> Result<(), Fallo> {
        match self {
            CeroIf::E4000 => self.escribir(bus, 0x00, &[0x00]),
            CeroIf::Fc2580 => self.escribir(bus, 0x02, &[0x0a]),
            // Lo apaga su patilla de reinicio.
            CeroIf::Tua9001 => Ok(()),
        }
    }

    pub fn sintonizar(self, bus: &mut dyn Bus, hz: u32, ancho_hz: u32) -> Result<(), Fallo> {
        match self {
            CeroIf::E4000 => e4000(bus, u64::from(hz), ancho_hz),
            CeroIf::Fc2580 => fc2580(bus, u64::from(hz), ancho_hz),
            CeroIf::Tua9001 => tua9001(bus, hz, ancho_hz),
        }
    }
}

/// El primer renglón cuyo tope alcanza.
fn tramo<T: Copy>(tabla: &[T], toca: impl Fn(&T) -> bool) -> Result<T, Fallo> {
    tabla.iter().find(|r| toca(r)).copied().ok_or_else(|| argumento("el sintonizador no llega a esa frecuencia"))
}

fn e4000(bus: &mut dyn Bus, hz: u64, ancho_hz: u32) -> Result<(), Fallo> {
    let t = CeroIf::E4000;
    // Ganancia a mano mientras se ajusta.
    t.escribir(bus, 0x1a, &[0x00])?;
    let (_, divisor, por) = tramo(&E4000_PLL, |r| hz <= r.0)?;
    let vco = hz.saturating_mul(por);
    let entero = vco / RELOJ_E4000;
    let fraccion = ((vco % RELOJ_E4000) * 0x1_0000 / RELOJ_E4000) as u16;
    let [bajo, alto] = fraccion.to_le_bytes();
    t.escribir(bus, 0x09, &[entero as u8, bajo, alto, 0x00, divisor])?;
    t.escribir(bus, 0x10, &[tramo(&E4000_LNA, |r| hz <= r.0)?.1])?;
    let (_, r11, r12) = tramo(&E4000_FILTRO, |r| ancho_hz <= r.0)?;
    t.escribir(bus, 0x11, &[r11, r12])?;
    let (_, r07, r78) = tramo(&E4000_BANDA, |r| hz <= r.0)?;
    t.escribir(bus, 0x07, &[r07])?;
    t.escribir(bus, 0x78, &[r78])?;
    let (mut i, mut q) = ([0u8; 4], [0u8; 4]);
    for (n, (r, v)) in E4000_CONTINUA.into_iter().enumerate() {
        t.escribir(bus, r, v)?;
        t.escribir(bus, 0x29, &[0x01])?;
        let mut b = [0u8; 3];
        bus.preguntar(t.dir(), 0x2a, &mut b)?;
        i[n] = (b[2] & 0x03) << 6 | (b[0] & 0x3f);
        q[n] = (b[2] >> 4 & 0x03) << 6 | (b[1] & 0x3f);
    }
    i.swap(2, 3);
    q.swap(2, 3);
    t.escribir(bus, 0x50, &q)?;
    t.escribir(bus, 0x60, &i)?;
    t.escribir(bus, 0x1a, &[0x17])
}

fn fc2580(bus: &mut dyn Bus, hz: u64, ancho_hz: u32) -> Result<(), Fallo> {
    let t = CeroIf::Fc2580;
    let (por, banda) = match hz {
        0..=400_000_000 => (12, 0x80u8),
        400_000_001..=1_000_000_000 => (4, 0x00),
        _ => (2, 0x40),
    };
    let vco = hz.saturating_mul(por);
    let sintetizador = banda | if vco < 2_600_000_000 { 0x06 } else { 0x0e };
    // El divisor de la referencia deja la parte entera en su margen.
    let minimo = 2 * 76 * RELOJ_FC2580;
    let (divisor, codigo): (u64, u32) = if vco >= minimo {
        (1, 0x00)
    } else if vco >= minimo / 2 {
        (2, 0x10)
    } else {
        (4, 0x20)
    };
    let paso = 2 * RELOJ_FC2580 / divisor;
    let entero = vco / paso;
    let fraccion = ((vco % paso) * 0x10_0000 / paso) as u32;
    t.escribir(bus, 0x02, &[sintetizador])?;
    t.escribir(bus, 0x18, &[(codigo | fraccion >> 16) as u8])?;
    t.escribir(bus, 0x1a, &[(fraccion >> 8) as u8])?;
    t.escribir(bus, 0x1b, &[fraccion as u8])?;
    t.escribir(bus, 0x1c, &[entero as u8])?;
    let (_, valores) = tramo(&FC2580_TRAMOS, |r| hz <= r.0)?;
    for (r, v) in FC2580_REGISTROS.into_iter().zip(valores) {
        if v != 0xff {
            t.escribir(bus, r, &[v])?;
        }
    }
    let r39 = if ancho_hz <= 6_000_000 { 0x00 } else { 0x80 };
    t.escribir(bus, 0x36, &[0x18])?;
    let corte = 8_058_000u64.saturating_sub(u64::from(ancho_hz) * 122 / 100 / 2);
    t.escribir(bus, 0x37, &[(RELOJ_FC2580 * corte / 1_000_000_000_000) as u8])?;
    t.escribir(bus, 0x39, &[r39])?;
    // El filtro se calibra solo; si no llega a decirlo, se sigue con lo que quedó.
    let mut b = [0u8; 1];
    for _ in 0..6 {
        t.escribir(bus, 0x2e, &[0x09])?;
        bus.preguntar(t.dir(), 0x2f, &mut b)?;
        t.escribir(bus, 0x2e, &[0x01])?;
        if b[0] & 0xc0 == 0xc0 {
            break;
        }
        espera::pausa_ms(5);
    }
    Ok(())
}

fn tua9001(bus: &mut dyn Bus, hz: u32, ancho_hz: u32) -> Result<(), Fallo> {
    let ancho: u16 = match ancho_hz {
        8_000_000 => 0x0000,
        7_000_000 => 0x1000,
        6_000_000 => 0x2000,
        5_000_000 => 0x3000,
        a => return Err(argumento(format!("el TUA9001 no tiene filtro de {a} Hz"))),
    };
    let desde = hz.checked_sub(150_000_000).ok_or_else(|| argumento("el TUA9001 empieza en 170 MHz"))?;
    let frecuencia = (u64::from(desde) * 48 / 1_000_000) as u16;
    CeroIf::Tua9001.escribir(bus, 0x04, &ancho.to_be_bytes())?;
    CeroIf::Tua9001.escribir(bus, 0x1f, &frecuencia.to_be_bytes())
}
