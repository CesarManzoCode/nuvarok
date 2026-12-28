//! Las frecuencias que el propio equipo ensucia: la EEPROM las enumera y la
//! banda base tapa los tonos que caen dentro del canal (I-096).

use super::Ath9;
use crate::canal::CanalAth;

const HUECOS: usize = 5;
const SIN_ESPURIA: u16 = 0x8000;

// AR9003.
const TIMING4: u32 = 0x980c;
const TIMING11: u32 = 0x9818;
const SPUR_REG: u32 = 0x981c;
const SFCORR_EXT: u32 = 0x982c;
const PILOT_MASK: u32 = 0x9c0c;
const CHAN_MASK: u32 = 0x9c10;
const CCK_MIT: u32 = 0x9fcc;
const GEN_CTRL: u32 = 0xa204;
const MODO: u32 = 0xa208;
const PUNC_A: u32 = 0xa220;
const PUNC_B: u32 = 0xa224;
const AGC_CONTROL: u32 = 0xa2c4;

// AR5416 a AR9287.
const V2_CONTROL4: u32 = 0x9920;
const V2_SPUR_REG: u32 = 0x994c;
const V2_TIMING11: u32 = 0x99a0;
const V2_SFCORR_EXT: u32 = 0x99c0;
const V2_CLKEN_CCK: u32 = 0xa22c;
const V2_MRC_MUX: u32 = 0x0000_0040;

/// Los cuatro registros de pilotos y los cuatro de canal.
const PILOTOS: [u32; 4] = [0x9980, 0x9984, 0xa3b0, 0xa3b4];
const CANALES: [u32; 4] = [0x9998, 0x999c, 0x99d4, 0x99d8];

/// Qué entrada de la máscara de Viterbi va en cada par de bits (del 30 al 0) y
/// en qué dos registros. Así lo espera el chip, repeticiones incluidas.
struct Grupo {
    negativos: bool,
    registros: [u32; 2],
    indices: &'static [u8],
}

const VITERBI: [Grupo; 8] = [
    Grupo {
        negativos: true,
        registros: [0x9900, 0xa3a0],
        indices: &[46, 47, 48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61],
    },
    Grupo {
        negativos: true,
        registros: [0x9904, 0xa3a4],
        indices: &[31, 32, 33, 34, 35, 36, 37, 48, 39, 40, 41, 42, 43, 44, 45],
    },
    Grupo {
        negativos: true,
        registros: [0x9908, 0xa3a8],
        indices: &[16, 16, 18, 18, 20, 20, 22, 22, 24, 24, 25, 26, 27, 28, 29, 30],
    },
    Grupo {
        negativos: true,
        registros: [0x990c, 0xa3ac],
        indices: &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    },
    Grupo {
        negativos: false,
        registros: [0x9988, 0xa3b8],
        indices: &[15, 14, 13, 12, 11, 10, 9, 8, 7, 6, 5, 4, 3, 2, 1],
    },
    Grupo {
        negativos: false,
        registros: [0x998c, 0xa3bc],
        indices: &[30, 29, 28, 27, 26, 25, 24, 23, 22, 21, 20, 19, 18, 17, 16],
    },
    Grupo {
        negativos: false,
        registros: [0x9990, 0xa3c0],
        indices: &[45, 44, 43, 42, 41, 40, 39, 38, 37, 36, 35, 34, 33, 32, 31],
    },
    Grupo {
        negativos: false,
        registros: [0x9994, 0xa3c4],
        indices: &[61, 60, 59, 58, 57, 56, 55, 54, 53, 52, 51, 50, 49, 48, 47, 46],
    },
];

impl Ath9 {
    /// Las espurias grabadas para la banda, tal como vienen (sin la marca de
    /// fin).
    fn espurias(&self, dos_ghz: bool) -> [Option<u16>; HUECOS] {
        let mut v = [None; HUECOS];
        let Some((inicio, paso)) = self.eep.sitio_de_espurias(dos_ghz) else { return v };
        for (i, hueco) in v.iter_mut().enumerate() {
            let donde = inicio + i * paso;
            let crudo = if paso == 1 { u16::from(self.eep.u8(donde)) } else { self.eep.u16(donde) };
            let fin = if paso == 1 { crudo == 0 } else { crudo == SIN_ESPURIA };
            if fin {
                break;
            }
            *hueco = Some(crudo);
        }
        v
    }

    /// Tapa la espuria que caiga en el canal; se llama tras sintonizar.
    pub(crate) fn mitigar_espurias(&mut self, canal: CanalAth) {
        if self.v.es_9003() {
            if !self.v.es_9565() {
                self.espurias_cck(canal);
            }
            self.espurias_ofdm(canal);
        } else if self.v.desde_9280() {
            self.espurias_9280(canal);
        } else {
            self.espurias_5416(canal);
        }
    }

    /// El secundario arriba deja el primario abajo del centro.
    fn primario_abajo(&mut self) -> bool {
        // El bit del registro dice 0 = +10 MHz, 1 = -10 MHz.
        self.r.leer(GEN_CTRL) & 0x10 == 0
    }

    fn espurias_cck(&mut self, canal: CanalAth) {
        let dos_ghz = !canal.es_5g();
        let fija = !self.v.es_9485();
        let mut candidatas = [None; HUECOS];
        let (alcance, centro) = if fija {
            // Espurias conocidas de estos chips en 2,4 GHz.
            candidatas = [Some(2420), Some(2440), Some(2464), Some(2480), None];
            if self.v.es_9462() {
                candidatas[0] = None;
                candidatas[3] = None;
            }
            (if self.v.es_9462() { 5 } else { 10 }, i32::from(canal.mhz))
        } else {
            let crudas = self.espurias(dos_ghz);
            if crudas[0].is_none() {
                return;
            }
            for (c, cruda) in candidatas.iter_mut().zip(crudas) {
                *c = cruda.map(|f| frecuencia(f, dos_ghz));
            }
            if canal.es_40() {
                let centro = if self.primario_abajo() {
                    i32::from(canal.mhz) + 10
                } else {
                    i32::from(canal.mhz) - 10
                };
                (19, centro)
            } else {
                (10, i32::from(canal.mhz))
            }
        };
        for f in candidatas.into_iter().flatten() {
            let desfase = i32::from(f) - centro;
            if desfase.abs() < alcance {
                let v = ((desfase.abs() << 19) / 11) * desfase.signum();
                self.r.fijar_campo(AGC_CONTROL, 0x0000_03c0, 0x7);
                self.r.fijar_campo(CCK_MIT, 0x0000_01fe, 0x7f);
                self.r.fijar_campo(CCK_MIT, 0x6000_0000, 0x2);
                self.r.fijar_campo(CCK_MIT, 0x0000_0001, 1);
                self.r.fijar_campo(CCK_MIT, 0x1fff_fe00, v as u32 & 0xf_ffff);
                return;
            }
        }
        self.r.fijar_campo(AGC_CONTROL, 0x0000_03c0, 0x5);
        self.r.fijar_campo(CCK_MIT, 0x0000_0001, 0);
        self.r.fijar_campo(CCK_MIT, 0x1fff_fe00, 0);
    }

    fn espurias_ofdm(&mut self, canal: CanalAth) {
        let dos_ghz = !canal.es_5g();
        let crudas = self.espurias(dos_ghz);
        if crudas[0].is_none() {
            return;
        }
        let (alcance, centro) = if canal.es_40() {
            // Aquí el signo va al revés que en la corrección de CCK.
            let centro =
                if self.primario_abajo() { i32::from(canal.mhz) - 10 } else { i32::from(canal.mhz) + 10 };
            (19, centro)
        } else {
            (10, i32::from(canal.mhz))
        };
        self.quitar_espurias_9003();
        for (i, cruda) in crudas.into_iter().enumerate() {
            let Some(cruda) = cruda else { return };
            let desfase = i32::from(frecuencia(cruda, dos_ghz)) - centro;
            if desfase.abs() >= alcance {
                continue;
            }
            self.tapar_9003(canal, desfase, alcance, centro);
            // El QCA9565 tapa además la siguiente si también cae dentro.
            if self.v.es_9565() {
                if let Some(Some(otra)) = crudas.get(i + 1) {
                    let desfase = i32::from(frecuencia(*otra, dos_ghz)) - centro;
                    if desfase.abs() < alcance {
                        self.tapar_segunda_9565(desfase);
                    }
                }
            }
            return;
        }
    }

    fn quitar_espurias_9003(&mut self) {
        // Filtro, RSSI, máscaras de pilotos y de canal.
        self.r.quitar(TIMING4, 0xf000_0000);
        // Filtro en AGC y en autocorrelación, frecuencia y fase.
        self.r.quitar(TIMING11, 0xffff_ffff);
        self.r.quitar(SFCORR_EXT, 0x1000_0000);
        // Viterbi, RSSI con ruido, deriva y control de tasa.
        self.r.quitar(SPUR_REG, 0x0000_0100 | 0x0400_0000 | 0x0002_0000 | 0x03fc_0000);
        self.r.quitar(PILOT_MASK, 0x0000_0fff);
        self.r.quitar(CHAN_MASK, 0x0000_0fff);
        self.r.quitar(PUNC_A, 0x0001_ffff);
    }

    fn tapar_9003(&mut self, canal: CanalAth, desfase: i32, alcance: i32, centro: i32) {
        let (subcanal, sd, fase) = if canal.es_40() {
            let abajo = self.primario_abajo();
            if desfase < 0 {
                (abajo, ((desfase + 10) << 9) / 11, (desfase << 17) / 5)
            } else {
                (!abajo, ((desfase - 10) << 9) / 11, (desfase << 17) / 5)
            }
        } else {
            (false, (desfase << 9) / 11, (desfase << 18) / 5)
        };
        self.r.poner(TIMING4, 0x4000_0000);
        self.r.fijar_campo(TIMING11, 0x3ff0_0000, sd as u32 & 0x3ff);
        self.r.fijar_campo(TIMING11, 0x000f_ffff, fase as u32 & 0xf_ffff);
        self.r.fijar_campo(SFCORR_EXT, 0x1000_0000, u32::from(subcanal));
        self.r.poner(TIMING11, 0x4000_0000);
        if !(self.v.es_9565() && alcance == 10 && centro == 2437) {
            self.r.poner(TIMING11, 0x8000_0000);
        }
        self.r.poner(TIMING4, 0x8000_0000);
        self.r.fijar_campo(SPUR_REG, 0x0000_00ff, 34);
        self.r.poner(SPUR_REG, 0x0000_0100);
        if self.r.leer(MODO) & 0x4 != 0 {
            self.r.poner(SPUR_REG, 0x0400_0000);
        }
        let indice = indice_de_mascara(desfase);
        self.r.poner(SPUR_REG, 0x0002_0000);
        self.r.poner(TIMING4, 0x1000_0000 | 0x2000_0000);
        self.r.fijar_campo(PILOT_MASK, 0x0000_0fe0, indice);
        self.r.fijar_campo(PUNC_A, 0x0001_fc00, indice);
        self.r.fijar_campo(CHAN_MASK, 0x0000_0fe0, indice);
        self.r.fijar_campo(PILOT_MASK, 0x0000_001f, 0xc);
        self.r.fijar_campo(CHAN_MASK, 0x0000_001f, 0xc);
        self.r.fijar_campo(PUNC_A, 0x0000_03ff, 0xa0);
        self.r.fijar_campo(SPUR_REG, 0x03fc_0000, 0xff);
    }

    fn tapar_segunda_9565(&mut self, desfase: i32) {
        let indice = indice_de_mascara(desfase);
        self.r.fijar_campo(PILOT_MASK, 0x00fe_0000, indice);
        self.r.fijar_campo(PUNC_B, 0x0001_fc00, indice);
        self.r.fijar_campo(CHAN_MASK, 0x00fe_0000, indice);
        self.r.fijar_campo(PILOT_MASK, 0x0001_f000, 0xe);
        self.r.fijar_campo(CHAN_MASK, 0x0001_f000, 0xe);
        self.r.fijar_campo(PUNC_B, 0x0000_03ff, 0xa0);
    }

    fn espurias_9280(&mut self, canal: CanalAth) {
        let dos_ghz = !canal.es_5g();
        let base = if dos_ghz { 2300 } else { 4900 };
        let alcance = if canal.es_40() { 19 } else { 10 };
        let centro = i32::from(canal.centro());
        let espuria = self
            .espurias(dos_ghz)
            .into_iter()
            .flatten()
            .map(|c| i32::from(c) / 10 + base - centro)
            .find(|d| d.abs() < alcance);
        self.r.quitar(V2_CLKEN_CCK, V2_MRC_MUX);
        let Some(espuria) = espuria else { return };
        let (subcanal, desfase) = match canal.es_40() {
            true if espuria < 0 => (1, espuria + 10),
            true => (0, espuria - 10),
            false => (0, espuria),
        };
        let fase = espuria * if canal.es_40() { 262_144 } else { 524_288 } / 10;
        let sd = desfase * 2048 / if dos_ghz { 44 } else { 40 };
        self.encender_filtro_v2();
        self.escribir_timing11(sd, fase);
        self.r.escribir(V2_SFCORR_EXT, subcanal << 28);
        self.mascaras_v2(espuria * 320);
    }

    fn espurias_5416(&mut self, canal: CanalAth) {
        let dos_ghz = !canal.es_5g();
        let base = i32::from(canal.mhz) * 10;
        // Aquí la EEPROM guarda la frecuencia en cientos de kHz.
        let Some(espuria) =
            self.espurias(dos_ghz).into_iter().flatten().map(|c| i32::from(c) - base).find(|d| d.abs() < 95)
        else {
            return;
        };
        let fase = espuria * 524_288 / 100;
        let sd = espuria * 2048 / if dos_ghz { 440 } else { 400 };
        self.encender_filtro_v2();
        self.escribir_timing11(sd, fase);
        self.mascaras_v2(espuria * 32);
    }

    fn encender_filtro_v2(&mut self) {
        self.r.poner(V2_CONTROL4, 0xf000_0000);
        // Tasa en todos los bits, deriva, Viterbi y umbral de RSSI 40.
        self.r.escribir(V2_SPUR_REG, 0xff << 18 | 0x2_0000 | 0xff << 9 | 0x100 | 40);
    }

    fn escribir_timing11(&mut self, sd: i32, fase: i32) {
        let v = 0x4000_0000 | (sd as u32 & 0x3ff) << 20 | (fase as u32 & 0xf_ffff);
        self.r.escribir(V2_TIMING11, v);
    }

    /// Las máscaras de pilotos, de canal y de Viterbi alrededor de `bin`, en
    /// centésimas de subportadora.
    fn mascaras_v2(&mut self, bin: i32) {
        let dentro = |x: i32, radio: i32| x > bin - radio && x < bin + radio;
        let mut actual = -6000;
        for (i, (&piloto, &canal)) in PILOTOS.iter().zip(&CANALES).enumerate() {
            let mut mascara = 0u32;
            for bit in 0..30 {
                if dentro(actual, 100) {
                    mascara |= 1 << bit;
                }
                actual += 100;
            }
            // La portadora central no tiene bit.
            if i == 1 {
                actual += 100;
            }
            self.r.escribir(piloto, mascara);
            self.r.escribir(canal, mascara);
        }

        let mut negativos = [0u8; 62];
        let mut positivos = [0u8; 62];
        let mut x = 6100;
        for _ in 0..123 {
            if dentro(x, 120) {
                let cercana = u8::from((x - bin).abs() < 75);
                let tabla = if x < 0 { &mut negativos } else { &mut positivos };
                if let Some(e) = tabla.get_mut((x / 100).unsigned_abs() as usize) {
                    *e = cercana;
                }
            }
            x -= 100;
        }
        for g in &VITERBI {
            let tabla = if g.negativos { &negativos } else { &positivos };
            let mut valor = 0u32;
            for &i in g.indices {
                valor = valor << 2 | u32::from(tabla.get(usize::from(i)).copied().unwrap_or(0));
            }
            for reg in g.registros {
                self.r.escribir(reg, valor);
            }
        }
    }
}

/// De la codificación de un octeto de la EEPROM de AR9003 a MHz.
fn frecuencia(cruda: u16, dos_ghz: bool) -> u16 {
    if cruda == 0xff {
        return cruda;
    }
    if dos_ghz { 2300 + cruda } else { 4800 + 5 * cruda }
}

/// El índice de la subportadora a enmascarar, en siete bits con signo.
fn indice_de_mascara(desfase: i32) -> u32 {
    let mut i = (desfase << 4) / 5;
    if i < 0 {
        i -= 1;
    }
    i as u32 & 0x7f
}
