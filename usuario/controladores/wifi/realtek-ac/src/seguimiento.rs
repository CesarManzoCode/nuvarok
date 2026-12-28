//! La potencia de salida cambia con la temperatura: se mide cada tanto el
//! termómetro de la radio y se compensa con las tablas del fabricante; si se
//! aparta mucho, se vuelve a calibrar. Los 8822B, 8821C y 8822C corrigen en la
//! banda base; los 8723, 88xxA y 8814A mueven la escala digital y, lo que no
//! quepa en ella, el índice de potencia de cada tasa.

use controlador::fallo::Fallo;

use realtek_wifi::iqk::{self, Medida};

use crate::chip::Chip;
use crate::equipo::Equipo;
use crate::phy::{RF_TODO, Radio, campo, escribir_rf, leer_rf};
use crate::potencia::{Emision, RANGOS, TASA_6M, TASA_11M};
use crate::{iqk8723, r8723x};

/// Escalas digitales de salida de los 8822B y 8821C, de menor a mayor.
const ESCALAS: [u32; 37] = [
    0x081, 0x088, 0x090, 0x099, 0x0a2, 0x0ac, 0x0b6, 0x0c0, 0x0cc, 0x0d8, 0x0e5, 0x0f2, 0x101, 0x110, 0x120, 0x131, 0x143, 0x156, 0x16a, 0x180, 0x197, 0x1af,
    0x1c8, 0x1e3, 0x200, 0x21e, 0x23e, 0x261, 0x285, 0x2ab, 0x2d3, 0x2fe, 0x32b, 0x35c, 0x38e, 0x3c4, 0x3fe,
];
/// Ganancias OFDM de los 8723, de -15 dB en pasos de medio dB.
const SWING_OFDM: [u32; 43] = [
    0x0b40002d, 0x0c000030, 0x0cc00033, 0x0d800036, 0x0e400039, 0x0f00003c, 0x10000040, 0x11000044, 0x12000048,
    0x1300004c, 0x14400051, 0x15800056, 0x16c0005b, 0x18000060, 0x19800066, 0x1b00006c, 0x1c800072, 0x1e400079,
    0x20000080, 0x22000088, 0x24000090, 0x26000098, 0x288000a2, 0x2ac000ab, 0x2d4000b5, 0x300000c0, 0x32c000cb,
    0x35c000d7, 0x390000e4, 0x3c8000f2, 0x40000100, 0x43c0010f, 0x47c0011f, 0x4c000130, 0x50800142, 0x55400155,
    0x5a400169, 0x5fc0017f, 0x65400195, 0x6b8001ae, 0x71c001c7, 0x788001e2, 0x7f8001fe,
];
/// Ganancias CCK del 8723D.
const SWING_CCK_D: [u32; 41] = [
    0x0cd, 0x0d9, 0x0e6, 0x0f3, 0x102, 0x111, 0x121, 0x132, 0x144, 0x158, 0x16c, 0x182, 0x198, 0x1b1, 0x1ca, 0x1e5,
    0x202, 0x221, 0x241, 0x263, 0x287, 0x2ae, 0x2d6, 0x301, 0x32f, 0x35f, 0x392, 0x3c9, 0x402, 0x43f, 0x47f, 0x4c3,
    0x50c, 0x558, 0x5a9, 0x5ff, 0x65a, 0x6ba, 0x720, 0x78c, 0x7ff,
];
/// El filtro CCK del 8703B en cada ganancia; los coeficientes que siguen a
/// estos diez son cero.
const SWING_CCK_B: [[u8; 10]; 21] = [
    [0x44, 0x42, 0x3c, 0x33, 0x28, 0x1c, 0x13, 0x0b, 0x05, 0x02],
    [0x48, 0x46, 0x3f, 0x36, 0x2a, 0x1e, 0x14, 0x0b, 0x05, 0x02],
    [0x4d, 0x4a, 0x43, 0x39, 0x2c, 0x20, 0x15, 0x0c, 0x06, 0x02],
    [0x51, 0x4f, 0x47, 0x3c, 0x2f, 0x22, 0x16, 0x0d, 0x06, 0x02],
    [0x56, 0x53, 0x4b, 0x40, 0x32, 0x24, 0x17, 0x0e, 0x06, 0x02],
    [0x5b, 0x58, 0x50, 0x43, 0x35, 0x26, 0x19, 0x0e, 0x07, 0x02],
    [0x60, 0x5d, 0x54, 0x47, 0x38, 0x28, 0x1a, 0x0f, 0x07, 0x02],
    [0x66, 0x63, 0x59, 0x4c, 0x3b, 0x2b, 0x1c, 0x10, 0x08, 0x02],
    [0x6c, 0x69, 0x5f, 0x50, 0x3f, 0x2d, 0x1e, 0x11, 0x08, 0x03],
    [0x73, 0x6f, 0x64, 0x55, 0x42, 0x30, 0x1f, 0x12, 0x08, 0x03],
    [0x79, 0x76, 0x6a, 0x5a, 0x46, 0x33, 0x21, 0x13, 0x09, 0x03],
    [0x81, 0x7c, 0x71, 0x5f, 0x4a, 0x36, 0x23, 0x14, 0x0a, 0x03],
    [0x88, 0x84, 0x77, 0x65, 0x4f, 0x39, 0x25, 0x15, 0x0a, 0x03],
    [0x90, 0x8c, 0x7e, 0x6b, 0x54, 0x3c, 0x27, 0x17, 0x0b, 0x03],
    [0x99, 0x94, 0x86, 0x71, 0x58, 0x40, 0x2a, 0x18, 0x0b, 0x04],
    [0xa2, 0x9d, 0x8e, 0x78, 0x5e, 0x43, 0x2c, 0x19, 0x0c, 0x04],
    [0xac, 0xa6, 0x96, 0x7f, 0x63, 0x47, 0x2f, 0x1b, 0x0d, 0x04],
    [0xb6, 0xb0, 0x9f, 0x87, 0x69, 0x4c, 0x32, 0x1d, 0x0d, 0x04],
    [0xc1, 0xba, 0xa8, 0x8f, 0x6f, 0x50, 0x35, 0x1e, 0x0e, 0x04],
    [0xcc, 0xc5, 0xb2, 0x97, 0x76, 0x55, 0x38, 0x20, 0x0f, 0x05],
    [0xd8, 0xd1, 0xbd, 0xa0, 0x7d, 0x5a, 0x3b, 0x22, 0x10, 0x05],
];
/// Dónde van esos dieciséis coeficientes.
const REGISTROS_CCK_B: [u32; 16] = [
    0x0a22, 0x0a23, 0x0a24, 0x0a25, 0x0a26, 0x0a27, 0x0a28, 0x0a29, 0x0a9a, 0x0a9b, 0x0a9c, 0x0a9d, 0x0aa0,
    0x0aa1, 0x0aa2, 0x0aa3,
];
/// La escala digital según los dos bits que grabó la fábrica.
const DE_FABRICA: [u32; 4] = [0x200, 0x16a, 0x101, 0x0b6];
const INDICE_MAXIMO: i32 = 0x3f;
/// Grados del termómetro a partir de los cuales se vuelve a calibrar.
const UMBRAL_CALIBRAR: u32 = 8;
const PASOS: u32 = 30;

#[derive(Default)]
pub struct Seguimiento {
    /// Media móvil de cada termómetro, con 10 bits de fracción.
    media: [u32; 2],
    /// La medida se pide en una vuelta y se lee en la siguiente.
    pedida: bool,
    aplicado: [Option<i8>; 2],
    escala_base: usize,
    calibrado_a: u8,
    enlazado_a: u8,
    /// La última tasa de envío que dijo el firmware.
    tasa: u8,
    /// Deriva puesta en cada cadena de los 8723, 88xxA y 8814A.
    deriva: [i8; 4],
    /// Lo que no cupo en la escala digital y va al índice de potencia.
    resto_cck: i8,
    resto_ofdm: [i8; 4],
    /// Alguien pisó la escala y hay que volver a escribirla aunque no cambie.
    repetir: bool,
}

/// Lo que una vuelta deja por hacer.
#[derive(Clone, Copy, Default)]
pub struct Cambio {
    pub recalibrar: bool,
    pub potencias: bool,
}

/// Los chips que compensan moviendo la escala digital.
fn por_escala(c: Chip) -> bool {
    matches!(c, Chip::R8723d | Chip::R8703b | Chip::R8812a | Chip::R8821a | Chip::R8814a)
}

/// Parte la ganancia pedida en lo que cabe en la escala y lo que sobra.
fn repartir(pedida: i32, tope: i32) -> (usize, i8) {
    let puesta = pedida.clamp(0, tope);
    (puesta as usize, (pedida - puesta).clamp(-64, 63) as i8)
}

/// La ganancia OFDM hasta la que aguanta cada tasa en los 8723.
fn tope_8723(tasa: u8) -> i32 {
    match tasa {
        0..=3 => 30,
        4..=10 => 36,
        11 => 34,
        12..=14 => 38,
        15..=16 => 36,
        17..=19 => 34,
        _ => 30,
    }
}

/// Lo mismo en los 8812A y 8821A, sobre la escala digital.
fn tope_88xxa(tasa: u8) -> i32 {
    // La tasa dentro de su grupo: MCS de HT por flujo o de VHT.
    match tasa {
        0..=3 => 32,
        4..=10 => 30,
        11 => 28,
        12..=27 => match (tasa - 12) % 8 {
            0..=2 => 34,
            3..=4 => 30,
            _ => 28,
        },
        44..=63 => match (tasa - 44) % 10 {
            0..=2 => 34,
            3..=4 => 30,
            5..=6 => 28,
            7 => 26,
            8 => 24,
            _ => 22,
        },
        _ => 24,
    }
}

/// Escribe la ganancia OFDM de los 8723 en la matriz de envío, conservando la
/// corrección I/Q que midió la calibración.
fn matriz_8723(e: &mut Equipo, iq: Option<Medida>, swing: u32) {
    let d = swing >> 22;
    e.regs.e32(0x0c80, swing);
    let corregida = iq.filter(|m| iqk::aplicar_envio(&mut e.regs, m, false));
    match corregida {
        Some(m) => {
            let (_, medio) = iqk::escalar(m[0], d);
            campo(e, 0x0c4c, 1 << 28, u32::from(medio));
        }
        None => {
            campo(e, 0x0c94, 0xf000_0000, 0);
            campo(e, 0x0c4c, 0xb000_0000, 0);
        }
    }
    if e.chip() != Chip::R8723d {
        return;
    }
    // La entrada S0 tiene su propia copia de la matriz.
    match iq.filter(|m| m[4] != 0) {
        Some(m) => {
            campo(e, 0x0cd4, 0x007f_e000, d);
            iqk8723::aplicar_s0(e, &m);
            let (_, medio) = iqk::escalar(m[4], d);
            campo(e, 0x0cd4, 1 << 12, u32::from(medio));
        }
        None => {
            campo(e, 0x0cd0, 0x0000_07fe, swing & 0x3ff);
            campo(e, 0x0cd0, 0x0007_e000, (swing >> 10) & 0x3f);
            campo(e, 0x0cd4, 0x0000_07fe, (swing >> 16) & 0x3f);
            campo(e, 0x0cd4, 0x007f_e000, d);
            campo(e, 0x0cd4, 1 << 12, 0);
            campo(e, 0x0cd4, 1, 0);
            campo(e, 0x0cd0, 1, 0);
        }
    }
}

/// El lazo del sintetizador del 8812A, que también deriva con la temperatura.
fn lazo_8812a(e: &mut Equipo) {
    let continuo = e.regs.campo32(0x0914, 0x0007_0000) != 0;
    let antes = leer_rf(e, 0, 0x18, RF_TODO);
    if !continuo {
        e.regs.e8(0x0522, 0xff);
    }
    escribir_rf(e, 0, 0xb4, 1 << 14, 1);
    escribir_rf(e, 0, 0x18, 0x8000, 1);
    controlador::espera::pausa_ms(150);
    if !controlador::espera::hasta(50_000, || leer_rf(e, 0, 0x18, 0x8000) != 1) {
        e.anotar(alloc::string::String::from("el sintetizador no terminó su calibración"));
    }
    escribir_rf(e, 0, 0x18, RF_TODO, antes);
    escribir_rf(e, 0, 0xb4, 1 << 14, 0);
    if !continuo {
        e.regs.e8(0x0522, 0x00);
    }
}

impl Seguimiento {
    /// Vuelve a empezar, con la escala que la radio tiene puesta ahora.
    pub fn nuevo(e: &mut Equipo, r: &Radio) -> Seguimiento {
        let puesta = e.regs.campo32(0x0c1c, 0xffe0_0000);
        Seguimiento {
            escala_base: ESCALAS.iter().position(|&v| v == puesta).unwrap_or(24),
            calibrado_a: r.efuse.termico[0],
            enlazado_a: r.efuse.termico[0],
            ..Seguimiento::default()
        }
    }

    /// El firmware informó de la tasa con la que envía.
    pub fn tasa(&mut self, tasa: u8) {
        self.tasa = tasa;
    }

    /// Sintonizar y calibrar vuelven a la escala de fábrica: la deriva hay que
    /// volver a ponerla.
    pub fn olvidar(&mut self) {
        self.repetir |= self.deriva != [0; 4];
        self.resto_cck = 0;
        self.resto_ofdm = [0; 4];
    }

    /// Suma a los índices de potencia lo que la escala no pudo dar.
    pub fn ajustar(&self, indices: &mut [u8], cadena: usize) {
        let ofdm = self.resto_ofdm.get(cadena).copied().unwrap_or(0);
        for (tasa, v) in indices.iter_mut().enumerate() {
            let resto = if tasa <= usize::from(TASA_11M) { self.resto_cck } else { ofdm };
            *v = (i32::from(*v) + i32::from(resto)).clamp(0, INDICE_MAXIMO) as u8;
        }
    }

    /// El valor de la tabla del fabricante para esta banda, cadena y distancia a
    /// la temperatura de fábrica. Las tablas de ganancia guardan magnitudes; la
    /// del cristal (banda 3), el valor con su signo.
    fn tabla(e: &Equipo, r: &Radio, banda: u8, tramo: u8, cadena: usize, sube: bool, delta: usize) -> Option<i8> {
        r.seguimiento_de(e)?
            .chunks_exact(34)
            .find(|f| f[0] == banda && usize::from(f[1]) == cadena && f[2] == u8::from(sube) && f[3] == tramo)
            .and_then(|f| f.get(4 + delta))
            .map(|&v| v as i8)
    }

    fn promediar(&mut self, cadena: usize, grados: u32) -> u32 {
        let m = &mut self.media[cadena];
        let v = grados << 10;
        *m = if *m == 0 { v } else { (*m * 3 + v) / 4 };
        *m >> 10
    }

    /// El ajuste de la tabla de esta banda y cadena cuando el termómetro marca
    /// `grados` y en fábrica marcaba `fabrica`.
    fn ajuste(&self, e: &Equipo, r: &Radio, em: &Emision, cadena: usize, grados: u32, fabrica: u8) -> i8 {
        let Some(tabla) = r.seguimiento_de(e) else {
            return 0;
        };
        let central = em.centros[0];
        let (banda, tramo) = if !em.g5 {
            (0, 0)
        } else if central <= 64 {
            (2, 0)
        } else if central <= 144 {
            (2, 1)
        } else {
            (2, 2)
        };
        let fabrica = u32::from(fabrica);
        let delta = grados.abs_diff(fabrica).min(PASOS - 1) as usize;
        let sube = u8::from(grados > fabrica);
        let v = tabla
            .chunks_exact(34)
            .find(|f| f[0] == banda && usize::from(f[1]) == cadena && f[2] == sube && f[3] == tramo)
            .map_or(0, |f| f[4 + delta] as i8);
        if sube == 1 { v } else { v.saturating_neg() }
    }

    /// El cristal de los 8723 también se corrige con la temperatura.
    fn cristal(e: &mut Equipo, r: &Radio, sube: bool, delta: usize) {
        if let Some(paso) = Self::tabla(e, r, 3, 0, 0, sube, delta) {
            let v = (i32::from(r.efuse.cristal & 0x3f) + i32::from(paso)).clamp(0, 0x3f) as u32;
            campo(e, 0x002c, 0x00ff_f000, v | v << 6);
        }
    }

    /// Pone la deriva `d` de una cadena de los chips que mueven la escala.
    fn mover_escala(&mut self, e: &mut Equipo, r: &Radio, em: &Emision, cadena: usize, d: i8) {
        let d32 = i32::from(d);
        match e.chip() {
            chip @ (Chip::R8723d | Chip::R8703b) => {
                let es_d = chip == Chip::R8723d;
                let (base_ofdm, base_cck, tope_cck) = if es_d { (28, 28, 40) } else { (30, 20, 20) };
                let (ofdm, resto) = repartir(base_ofdm + d32, tope_8723(self.tasa));
                self.resto_ofdm = [resto; 4];
                matriz_8723(e, r.iq, SWING_OFDM.get(ofdm).copied().unwrap_or(SWING_OFDM[30]));
                let (cck, resto) = repartir(base_cck + d32, tope_cck);
                self.resto_cck = resto;
                if es_d {
                    campo(e, 0x0ab4, 0x7ff, SWING_CCK_D.get(cck).copied().unwrap_or(0x390));
                } else if let Some(filtro) = SWING_CCK_B.get(cck) {
                    for (i, &registro) in REGISTROS_CCK_B.iter().enumerate() {
                        e.regs.e8(registro, filtro.get(i).copied().unwrap_or(0));
                    }
                }
            }
            chip => {
                let grabada = r.efuse.escala_cruda[usize::from(em.g5)];
                let de_fabrica = DE_FABRICA[usize::from(grabada & 3)];
                let base = ESCALAS.iter().position(|&v| v == de_fabrica).unwrap_or(24) as i32;
                let registro = [0x0c1c, 0x0e1c, 0x181c, 0x1a1c][cadena.min(3)];
                let escala = if chip == Chip::R8814a {
                    // Lo que falte para el índice máximo se da por el ajuste
                    // fino del índice; el resto, por la escala.
                    let seccion = RANGOS.iter().position(|&(desde, n)| self.tasa >= desde && self.tasa < desde + n);
                    let limite = r.potencias.limite(em, seccion.unwrap_or(1));
                    let fabrica = &r.efuse.potencias[cadena.min(3)];
                    let indice = i32::from(r.potencias.indice(fabrica, em, cadena, self.tasa, limite));
                    let margen = (INDICE_MAXIMO - indice.min(INDICE_MAXIMO)).min(0x0f);
                    let (agc, escala) = if d32 < 0 {
                        (0, base + d32)
                    } else if d32 <= margen {
                        (d32, base)
                    } else {
                        (margen, (base + d32 - margen).min(base + 10))
                    };
                    let indice_agc = [0x0c94, 0x0e94, 0x1894, 0x1a94][cadena.min(3)];
                    campo(e, indice_agc, 0x3e00_0000, agc as u32);
                    escala.max(0) as usize
                } else {
                    let tope = tope_88xxa(self.tasa);
                    let base_cck = if chip == Chip::R8821a { 0 } else { 24 };
                    let (ofdm, resto) = repartir(base + d32, tope);
                    // El CCK solo se mueve cuando el OFDM ya no cabe.
                    if cadena == 0 {
                        self.resto_cck = if resto > 0 {
                            (base_cck + d32 - tope).clamp(-64, 63) as i8
                        } else if resto < 0 {
                            (base_cck + d32).clamp(-64, 63) as i8
                        } else {
                            0
                        };
                    }
                    if let Some(x) = self.resto_ofdm.get_mut(cadena) {
                        *x = resto;
                    }
                    ofdm
                };
                let escala = ESCALAS[escala.min(ESCALAS.len() - 1)];
                campo(e, registro, 0xffe0_0000, escala);
            }
        }
    }

    fn vuelta_por_escala(&mut self, e: &mut Equipo, r: &Radio, em: &Emision) -> Result<Cambio, Fallo> {
        let chip = e.chip();
        let leido = leer_rf(e, 0, 0x42, 0xfc00);
        let grados = self.promediar(0, leido);
        let fabrica = u32::from(r.efuse.termico[0]);
        let delta = grados.abs_diff(fabrica).min(PASOS - 1) as usize;
        let sube = grados > fabrica;
        let mut cambio = Cambio { recalibrar: grados.abs_diff(u32::from(self.calibrado_a)) >= UMBRAL_CALIBRAR, potencias: false };
        if cambio.recalibrar {
            self.calibrado_a = grados as u8;
            match chip {
                Chip::R8723d | Chip::R8703b => r8723x::calibrar_lazo(e)?,
                Chip::R8812a => lazo_8812a(e),
                _ => {}
            }
        }
        // El 8814A compensa sus cuatro radios.
        let caminos = match chip {
            Chip::R8723d | Chip::R8703b => 1,
            Chip::R8814a => 4,
            _ => r.caminos,
        };
        let (banda, tramo) = if em.g5 {
            (2, match em.centros[0] {
                ..=64 => 0,
                65..=144 => 1,
                _ => 2,
            })
        } else {
            (u8::from(self.tasa <= TASA_11M), 0)
        };
        let mut movida = false;
        for cadena in 0..caminos.min(4) {
            let v = Self::tabla(e, r, banda, tramo, cadena, sube, delta).unwrap_or(0);
            let v = if sube { v } else { v.saturating_neg() };
            if self.deriva[cadena] != v || self.repetir {
                self.deriva[cadena] = v;
                self.mover_escala(e, r, em, cadena, v);
                movida = true;
            }
        }
        self.repetir = false;
        if movida {
            if matches!(chip, Chip::R8723d | Chip::R8703b) {
                Self::cristal(e, r, sube, delta);
            }
            cambio.potencias = chip != Chip::R8814a;
        }
        e.regs.comprobar("compensar la temperatura")?;
        Ok(cambio)
    }

    /// Una vuelta: mide y compensa.
    pub fn vuelta(&mut self, e: &mut Equipo, r: &Radio, em: &Emision) -> Result<Cambio, Fallo> {
        let chip = e.chip();
        // Con seguimiento del tipo 0 la placa usa el termómetro; en modo TSSI la
        // potencia la regula el propio chip. Los 88xxA y el 8814A no distinguen.
        let distingue = !matches!(chip, Chip::R8812a | Chip::R8821a | Chip::R8814a);
        if (distingue && r.efuse.tipo_seguimiento != 0) || r.efuse.termico[0] == 0xff {
            return Ok(Cambio::default());
        }
        if por_escala(chip) {
            if !self.pedida {
                escribir_rf(e, 0, 0x42, 0x30000, 3);
                self.pedida = true;
                return e.regs.comprobar("pedir la temperatura").map(|()| Cambio::default());
            }
            self.pedida = false;
            return self.vuelta_por_escala(e, r, em);
        }
        let caminos = r.caminos.min(2);
        if !self.pedida {
            match chip {
                Chip::R8822c => {
                    for cadena in 0..2 {
                        for v in [1, 0, 1] {
                            escribir_rf(e, cadena, 0x42, 1 << 19, v);
                        }
                    }
                }
                _ => escribir_rf(e, 0, 0x42, 0x30000, 3),
            }
            self.pedida = true;
            return e.regs.comprobar("pedir la temperatura").map(|()| Cambio::default());
        }
        self.pedida = false;
        if chip == Chip::R8822c {
            let mut grados = [0u32; 2];
            for cadena in 0..caminos {
                let leido = leer_rf(e, cadena, 0x42, 0x7e);
                grados[cadena] = self.promediar(cadena, leido);
            }
            if grados[0].abs_diff(u32::from(self.enlazado_a)) >= UMBRAL_CALIBRAR {
                self.enlazado_a = grados[0] as u8;
                enganchar(e);
            }
            for (cadena, &g) in grados.iter().enumerate().take(caminos) {
                let v = self.ajuste(e, r, em, cadena, g, r.efuse.termico[cadena]);
                campo(e, [0x18a0, 0x41a0][cadena], 0x7f, v as u32 & 0x7f);
            }
        } else {
            let leido = leer_rf(e, 0, 0x42, 0xfc00);
            let grados = self.promediar(0, leido);
            for cadena in 0..caminos {
                // Las dos cadenas del 8822B comparten el termómetro de la A.
                let v = self.ajuste(e, r, em, cadena, grados, r.efuse.termico[0]);
                if self.aplicado[cadena] != Some(v) {
                    self.aplicado[cadena] = Some(v);
                    self.compensar(e, r, em, cadena, v);
                }
            }
        }
        e.regs.comprobar("compensar la temperatura")?;
        let g = self.media[0] >> 10;
        let recalibrar = g.abs_diff(u32::from(self.calibrado_a)) >= UMBRAL_CALIBRAR;
        if recalibrar {
            self.calibrado_a = g as u8;
        }
        Ok(Cambio { recalibrar: recalibrar && chip != Chip::R8822c, potencias: false })
    }

    /// Reparte el ajuste entre el índice de potencia y la escala digital.
    fn compensar(&self, e: &mut Equipo, r: &Radio, em: &Emision, cadena: usize, ajuste: i8) {
        const MAXIMO: i32 = 0x3f;
        let fabrica = &r.efuse.potencias[cadena];
        let limite = r.potencias.limite(em, 1);
        let indice = i32::from(r.potencias.indice(fabrica, em, cadena, TASA_6M, limite)).min(MAXIMO);
        let margen = (MAXIMO - indice).min(0x0f);
        let base = self.escala_base as i32;
        let ajuste = i32::from(ajuste);
        let es_8821c = e.chip() == Chip::R8821c;
        let (agc, escala) = if ajuste >= 0 {
            if ajuste <= margen { (ajuste, base) } else { (margen, (base + ajuste - margen).min(base + 10)) }
        } else if es_8821c {
            let suelo = (-indice).max(-15);
            if ajuste >= suelo { (ajuste, base) } else { (suelo, (base + ajuste - suelo).max(0)) }
        } else {
            (0, (base + ajuste).max(0))
        };
        let escala = ESCALAS[(escala.max(0) as usize).min(ESCALAS.len() - 1)];
        let (registro_agc, registro_escala) = if cadena == 0 { (0x0c94, 0x0c1c) } else { (0x0e94, 0x0e1c) };
        let mascara = if es_8821c { 0x7e } else { 0x3e00_0000 };
        campo(e, registro_agc, mascara, agc as u32);
        campo(e, registro_escala, 0xffe0_0000, escala);
    }
}

/// Vuelve a enganchar el sintetizador del 8822C.
fn enganchar(e: &mut Equipo) {
    escribir_rf(e, 0, 0xbb, RF_TODO, 0x80010);
    escribir_rf(e, 0, 0xb0, RF_TODO, 0x1f0fa);
    controlador::espera::pausa_us(1);
    escribir_rf(e, 0, 0xca, RF_TODO, 0x80000);
    escribir_rf(e, 0, 0xc9, RF_TODO, 0x80001);
    if !controlador::espera::hasta(100_000, || leer_rf(e, 0, 0xca, 0x1000) != 1) {
        e.anotar(alloc::string::String::from("el sintetizador tardó en volver a enganchar"));
    }
    escribir_rf(e, 0, 0xb0, RF_TODO, 0x1f0f8);
    escribir_rf(e, 1, 0xbb, RF_TODO, 0x80010);
    escribir_rf(e, 0, 0xcc, RF_TODO, 0x0f000);
    escribir_rf(e, 0, 0xcc, RF_TODO, 0x4f000);
    controlador::espera::pausa_us(1);
    escribir_rf(e, 0, 0xcc, RF_TODO, 0x0f000);
}
