//! La banda base y las radios: banco de registros de la radio, tabla de
//! ganancia y su optimización, sintetizador, espurias, ruido de fondo,
//! calibraciones y antenas (I-096).

use alloc::vec::Vec;

use atheros_hal::acceso::{campo, sm};
use controlador::Fallo;
use controlador::espera::{pausa_ms, pausa_us};

use crate::chip::{Chip, Gen, PHY_5212A, RAD_5112A, Radio, SREV_2417, SREV_5413, SREV_5424, invertir};
use crate::eeprom::{MODO_B, SIN_ESPURIA};
use crate::regs as r;
use crate::tablas as t;

/// Muestras de ruido de fondo de las que se toma la mediana.
const MUESTRAS_RUIDO: usize = 8;
/// El mejor valor de ruido que se admite.
const RUIDO_BUENO: i16 = -95;

/// Qué antena se usa.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum Antena {
    #[default]
    Diversidad,
    A,
    B,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum EstadoGanancia {
    #[default]
    Inactiva,
    Activa,
    Pedida,
    Cambiar,
}

#[derive(Clone, Copy, Default)]
struct Ganancia {
    paso: usize,
    actual: i32,
    bajo: i32,
    alto: i32,
    correccion: i32,
    estado: EstadoGanancia,
}

/// Los pasos de ganancia del RF5111 y del RF5112: parámetros y ganancia.
const PASOS_5111: [([u32; 7], i32); 9] = [
    ([4, 1, 1, 1, 0, 0, 0], 6),
    ([4, 0, 1, 1, 0, 0, 0], 4),
    ([3, 1, 1, 1, 0, 0, 0], 3),
    ([4, 0, 0, 1, 0, 0, 0], 1),
    ([4, 1, 1, 0, 0, 0, 0], 0),
    ([4, 0, 1, 0, 0, 0, 0], -2),
    ([3, 1, 1, 0, 0, 0, 0], -3),
    ([4, 0, 0, 0, 0, 0, 0], -4),
    ([2, 1, 1, 0, 0, 0, 0], -6),
];
const PASOS_5112: [([u32; 7], i32); 8] = [
    ([3, 0, 0, 0, 0, 0, 0], 6),
    ([2, 0, 0, 0, 0, 0, 0], 0),
    ([1, 0, 0, 0, 0, 0, 0], -3),
    ([0, 0, 0, 0, 0, 0, 0], -6),
    ([0, 1, 1, 0, 0, 0, 0], -8),
    ([0, 1, 1, 0, 1, 1, 0], -10),
    ([0, 1, 0, 1, 1, 1, 0], -13),
    ([0, 1, 0, 1, 1, 0, 1], -16),
];

/// Los campos del banco de la radio, por el número que les da el original.
mod campo_rf {
    pub const OB_2GHZ: u8 = 1;
    pub const OB_5GHZ: u8 = 2;
    pub const DB_2GHZ: u8 = 3;
    pub const DB_5GHZ: u8 = 4;
    pub const PWD_XPD: u8 = 7;
    pub const XPD_SEL: u8 = 8;
    pub const XPD_GAIN: u8 = 9;
    pub const PD_GAIN_LO: u8 = 10;
    pub const PD_GAIN_HI: u8 = 11;
    pub const HIGH_VC_CP: u8 = 12;
    pub const MID_VC_CP: u8 = 13;
    pub const LOW_VC_CP: u8 = 14;
    pub const PUSH_UP: u8 = 15;
    pub const PAD2GND: u8 = 16;
    pub const XB2_LVL: u8 = 17;
    pub const XB5_LVL: u8 = 18;
    pub const PWD_ICLOBUF_2G: u8 = 19;
    pub const PWD_84: u8 = 20;
    pub const PWD_90: u8 = 21;
    pub const PWD_130: u8 = 22;
    pub const PWD_131: u8 = 23;
    pub const PWD_132: u8 = 24;
    pub const PWD_136: u8 = 25;
    pub const PWD_137: u8 = 26;
    pub const PWD_138: u8 = 27;
    pub const PWD_166: u8 = 28;
    pub const PWD_167: u8 = 29;
    pub const DERBY_CHAN_SEL_MODE: u8 = 30;
    pub const GAIN_I: u8 = 31;
    pub const PLO_SEL: u8 = 32;
    pub const RFGAIN_SEL: u8 = 33;
    pub const RFGAIN_STEP: u8 = 34;
    pub const MIXVGA_OVR: u8 = 38;
    pub const MIXGAIN_OVR: u8 = 39;
    pub const MIXGAIN_STEP: u8 = 40;
}

type Campos = &'static [(u8, u8, u8, u16, u8)];
type Banco = &'static [(u8, u16, [u32; 3])];

#[derive(Default)]
pub struct EstadoPhy {
    /// La copia del banco de la radio que se manda al chip.
    banco: Vec<u32>,
    inicio: [usize; 8],
    campos: Campos,
    ganancia: Ganancia,
    ruidos: [i16; MUESTRAS_RUIDO],
    ruido_indice: usize,
    /// El ruido de fondo en dBm.
    pub ruido: i16,
    /// El canal sintonizado.
    pub canal: u16,
    pub modo: usize,
    iq_pendiente: bool,
    pub antena: Antena,
    pub antena_tx: u8,
}

impl EstadoPhy {
    pub fn iniciar(&mut self, radio: Radio) {
        self.ruidos = [RUIDO_BUENO; MUESTRAS_RUIDO];
        self.ruido = RUIDO_BUENO;
        let (paso, bajo, alto) = match radio {
            Radio::Rf5111 => (4, 20, 35),
            Radio::Rf5112 => (1, 20, 85),
            _ => return,
        };
        self.ganancia = Ganancia { paso, bajo, alto, estado: EstadoGanancia::Activa, ..Ganancia::default() };
    }
}

impl Chip {
    /// Lee o escribe un campo del banco de la radio.
    fn campo_de_banco(&mut self, id: u8, valor: Option<u32>) -> u32 {
        let Some(&(banco, _, largo, pos, col)) = self.banda_base.campos.iter().find(|c| c.1 == id) else {
            return 0;
        };
        let (largo, pos, col) = (u32::from(largo), u32::from(pos), u32::from(col));
        if col > 3 || largo > 32 || pos == 0 || pos + largo > 319 {
            return 0;
        }
        let mut entrada = ((pos - 1) / 8) as usize + self.banda_base.inicio[usize::from(banco & 7)];
        let mut posicion = (pos - 1) % 8;
        let mut dato = valor.map_or(0, |v| invertir(v, largo));
        let mut puestos = 0;
        let mut quedan = largo as i32;
        while quedan > 0 {
            let ultimo = (posicion + quedan as u32).min(8);
            let mascara = (((1u32 << ultimo) - 1) ^ ((1u32 << posicion) - 1)) << (col * 8);
            let Some(palabra) = self.banda_base.banco.get_mut(entrada) else {
                return 0;
            };
            if valor.is_some() {
                *palabra &= !mascara;
                *palabra |= ((dato << posicion) << (col * 8)) & mascara;
                dato >>= 8 - posicion;
            } else {
                dato |= (((*palabra & mascara) >> (col * 8)) >> posicion) << puestos;
                puestos += ultimo - posicion;
            }
            quedan -= (8 - posicion) as i32;
            posicion = 0;
            entrada += 1;
        }
        if valor.is_some() { 1 } else { invertir(dato, largo) }
    }

    fn fijar_banco(&mut self, id: u8, v: u32) {
        self.campo_de_banco(id, Some(v));
    }

    /// Pide a la banda base que mida la ganancia en la próxima transmisión.
    fn pedir_medida_de_ganancia(&mut self) {
        if self.banda_base.ganancia.estado != EstadoGanancia::Activa {
            return;
        }
        let potencia = self.pot.ofdm.saturating_sub(4);
        self.r.escribir(
            r::PHY_PAPD_PROBE,
            sm(u32::from(potencia), r::PHY_PAPD_PROBE_TXPOWER) | r::PHY_PAPD_PROBE_TX_NEXT,
        );
        self.banda_base.ganancia.estado = EstadoGanancia::Pedida;
    }

    fn corregir_ganancia(&mut self) {
        if self.radio != Radio::Rf5112 || self.radio_5 <= RAD_5112A || self.banda_base.banco.is_empty() {
            return;
        }
        self.banda_base.campos = t::RF_REGS_5112A;
        self.banda_base.ganancia.correccion = 0;
        if self.campo_de_banco(campo_rf::MIXVGA_OVR, None) != 1 {
            return;
        }
        let paso = self.campo_de_banco(campo_rf::MIXGAIN_STEP, None) as i32;
        let mezcla = PASOS_5112[self.banda_base.ganancia.paso.min(PASOS_5112.len() - 1)].0[0];
        self.banda_base.ganancia.correccion = match mezcla {
            3 => paso * 2,
            2 => (paso - 5) * 2,
            1 => paso,
            _ => 0,
        };
    }

    /// Si la ganancia medida cae en un tramo en el que se puede creer.
    fn ganancia_creible(&mut self) -> bool {
        if self.banda_base.banco.is_empty() {
            return false;
        }
        let niveles;
        if self.radio == Radio::Rf5111 {
            self.banda_base.campos = t::RF_REGS_5111;
            let paso = self.campo_de_banco(campo_rf::RFGAIN_STEP, None) as i32;
            let uno = if paso == 63 { 50 } else { paso + 4 };
            let dos = if paso != 63 { 64 } else { 0 };
            niveles = [0, uno, dos, dos + 50];
            self.banda_base.ganancia.alto = dos + 50 - if paso == 63 { 15 } else { -5 };
            self.banda_base.ganancia.bajo = if paso == 63 { 20 } else { 0 };
        } else {
            self.banda_base.campos = t::RF_REGS_5112;
            if self.campo_de_banco(campo_rf::MIXVGA_OVR, None) == 1 {
                niveles = [0, 83, 0, 83];
            } else {
                niveles = [0, 107, 0, 107];
                self.banda_base.ganancia.alto = 55;
            }
        }
        let g = self.banda_base.ganancia.actual;
        (g >= niveles[0] && g <= niveles[1]) || (g >= niveles[2] && g <= niveles[3])
    }

    /// Mueve el paso de ganancia si la medida se sale; dice si cambió.
    fn ajustar_ganancia(&mut self) -> bool {
        let pasos: &[([u32; 7], i32)] = match self.radio {
            Radio::Rf5111 => &PASOS_5111,
            Radio::Rf5112 => &PASOS_5112,
            _ => return false,
        };
        let g = &mut self.banda_base.ganancia;
        g.paso = g.paso.min(pasos.len() - 1);
        let mut objetivo = g.actual;
        if g.actual >= g.alto {
            if g.paso == 0 {
                return true;
            }
            while objetivo >= g.alto && g.paso > 0 {
                let ahora = pasos[g.paso].1;
                g.paso -= 1;
                objetivo -= 2 * (pasos[g.paso].1 - ahora);
            }
            return true;
        }
        if g.actual <= g.bajo {
            if g.paso == pasos.len() - 1 {
                return true;
            }
            while objetivo <= g.bajo && g.paso < pasos.len() - 1 {
                let ahora = pasos[g.paso].1;
                g.paso += 1;
                objetivo -= 2 * (pasos[g.paso].1 - ahora);
            }
            return true;
        }
        false
    }

    /// Recoge la medida de ganancia pedida. Cierto si el banco de la radio
    /// tiene que rehacerse con otro paso, lo que pide un reinicio.
    pub fn calibrar_ganancia(&mut self) -> bool {
        if self.banda_base.banco.is_empty() {
            return false;
        }
        match self.banda_base.ganancia.estado {
            EstadoGanancia::Inactiva => return false,
            EstadoGanancia::Pedida => {}
            e => return e == EstadoGanancia::Cambiar,
        }
        let dato = self.r.leer(r::PHY_PAPD_PROBE);
        if dato & r::PHY_PAPD_PROBE_TX_NEXT != 0 {
            return false;
        }
        let mut actual = (dato >> r::PHY_PAPD_PROBE_GAINF_S) as i32;
        let nueva_5112 = self.radio_5 >= RAD_5112A;
        if campo(dato, r::PHY_PAPD_PROBE_TYPE) == r::PHY_PAPD_PROBE_TYPE_CCK {
            actual += if nueva_5112 { i32::from(self.ee.cck_ofdm_gain_delta) } else { 5 };
        }
        self.banda_base.ganancia.actual = actual;
        if nueva_5112 {
            self.corregir_ganancia();
            let g = &mut self.banda_base.ganancia;
            g.actual = (g.actual - g.correccion).max(0);
        }
        let creible = self.ganancia_creible();
        let g = self.banda_base.ganancia;
        let cambia = creible && (g.actual <= g.bajo || g.actual >= g.alto) && self.ajustar_ganancia();
        self.banda_base.ganancia.estado =
            if cambia { EstadoGanancia::Cambiar } else { EstadoGanancia::Activa };
        cambia
    }

    fn tabla_de_ganancia(&mut self, mhz: u16) {
        let tabla: &[(u16, [u32; 2])] = match self.radio {
            Radio::Rf5110 => return,
            Radio::Rf5111 => t::RFGAIN_5111,
            Radio::Rf5112 => t::RFGAIN_5112,
            Radio::Rf2413 => t::RFGAIN_2413,
            Radio::Rf2316 => t::RFGAIN_2316,
            Radio::Rf5413 => t::RFGAIN_5413,
            Radio::Rf2317 | Radio::Rf2425 => t::RFGAIN_2425,
        };
        let banda = usize::from(mhz < 4000);
        for &(reg, v) in tabla {
            self.r.escribir(u32::from(reg), v[banda]);
        }
    }

    /// Prepara el banco de la radio para el canal y lo escribe.
    fn banco_de_radio(&mut self, mhz: u16, modo: usize) -> Result<(), Fallo> {
        let (campos, banco): (Campos, Banco) = match self.radio {
            Radio::Rf5110 => return Ok(()),
            Radio::Rf5111 => (t::RF_REGS_5111, t::RFB_5111),
            Radio::Rf5112 if self.radio_5 >= RAD_5112A => (t::RF_REGS_5112A, t::RFB_5112A),
            Radio::Rf5112 => (t::RF_REGS_5112, t::RFB_5112),
            Radio::Rf2413 => (t::RF_REGS_2413, t::RFB_2413),
            Radio::Rf2316 => (t::RF_REGS_2316, t::RFB_2316),
            Radio::Rf5413 => (t::RF_REGS_5413, t::RFB_5413),
            Radio::Rf2317 => (t::RF_REGS_2425, t::RFB_2317),
            Radio::Rf2425 if self.srev < SREV_2417 => (t::RF_REGS_2425, t::RFB_2425),
            Radio::Rf2425 => (t::RF_REGS_2425, t::RFB_2417),
        };
        self.banda_base.campos = campos;
        self.banda_base.banco.clear();
        let mut ultimo = u8::MAX;
        for (i, &(b, _, v)) in banco.iter().enumerate() {
            if b != ultimo {
                ultimo = b;
                self.banda_base.inicio[usize::from(b & 7)] = i;
            }
            self.banda_base.banco.push(v[modo]);
        }

        let ajustes = self.ee.modos[modo];
        if mhz < 4000 {
            let i = if matches!(self.radio, Radio::Rf5111 | Radio::Rf5112) { 0 } else { 1 };
            self.fijar_banco(campo_rf::OB_2GHZ, u32::from(ajustes.ob[i]));
            self.fijar_banco(campo_rf::DB_2GHZ, u32::from(ajustes.db[i]));
        } else {
            let i = match mhz {
                5725.. => 3,
                5500.. => 2,
                5260.. => 1,
                _ => 0,
            };
            self.fijar_banco(campo_rf::OB_5GHZ, u32::from(ajustes.ob[i]));
            self.fijar_banco(campo_rf::DB_5GHZ, u32::from(ajustes.db[i]));
        }

        if self.radio == Radio::Rf5111 {
            if modo != MODO_B {
                let p = PASOS_5111[self.banda_base.ganancia.paso.min(PASOS_5111.len() - 1)].0;
                self.r.fijar_campo(r::PHY_FRAME_CTL_5211, r::PHY_FRAME_CTL_TX_CLIP, p[0]);
                self.fijar_banco(campo_rf::PWD_90, p[1]);
                self.fijar_banco(campo_rf::PWD_84, p[2]);
                self.fijar_banco(campo_rf::RFGAIN_SEL, p[3]);
                self.banda_base.ganancia.estado = EstadoGanancia::Activa;
            }
            self.fijar_banco(campo_rf::PWD_XPD, u32::from(ajustes.xpd == 0));
            self.fijar_banco(campo_rf::XPD_GAIN, u32::from(ajustes.x_gain));
            self.fijar_banco(campo_rf::GAIN_I, u32::from(ajustes.i_gain));
            self.fijar_banco(campo_rf::PLO_SEL, u32::from(ajustes.xpd));
        }

        if self.radio == Radio::Rf5112 {
            if modo != MODO_B {
                let p = PASOS_5112[self.banda_base.ganancia.paso.min(PASOS_5112.len() - 1)].0;
                for (id, v) in [
                    campo_rf::MIXGAIN_OVR,
                    campo_rf::PWD_138,
                    campo_rf::PWD_137,
                    campo_rf::PWD_136,
                    campo_rf::PWD_132,
                    campo_rf::PWD_131,
                    campo_rf::PWD_130,
                ]
                .into_iter()
                .zip(p)
                {
                    self.fijar_banco(id, v);
                }
                self.banda_base.ganancia.estado = EstadoGanancia::Activa;
            }
            self.fijar_banco(campo_rf::XPD_SEL, u32::from(ajustes.xpd));
            if self.radio_5 < RAD_5112A {
                self.fijar_banco(campo_rf::XPD_GAIN, u32::from(ajustes.x_gain));
            } else {
                let curvas = self.ee.indice_de_curva[modo];
                let alta = if self.ee.curvas[modo] > 1 { curvas[1] } else { curvas[0] };
                self.fijar_banco(campo_rf::PD_GAIN_LO, u32::from(curvas[0]));
                self.fijar_banco(campo_rf::PD_GAIN_HI, u32::from(alta));
                if self.radio_5 & 0x0f > 0 {
                    for id in [campo_rf::HIGH_VC_CP, campo_rf::MID_VC_CP, campo_rf::LOW_VC_CP, campo_rf::PUSH_UP] {
                        self.fijar_banco(id, 2);
                    }
                }
                if self.phy_rev >= PHY_5212A {
                    for id in [
                        campo_rf::PAD2GND,
                        campo_rf::XB2_LVL,
                        campo_rf::XB5_LVL,
                        campo_rf::PWD_167,
                        campo_rf::PWD_166,
                    ] {
                        self.fijar_banco(id, 1);
                    }
                }
            }
            self.fijar_banco(campo_rf::GAIN_I, u32::from(ajustes.i_gain));
        }

        if self.radio == Radio::Rf5413 && mhz < 4000 {
            self.fijar_banco(campo_rf::DERBY_CHAN_SEL_MODE, 1);
            if (SREV_5424..SREV_5413).contains(&self.srev) {
                self.fijar_banco(campo_rf::PWD_ICLOBUF_2G, invertir(6, 3));
            }
        }

        for (i, &(_, reg, _)) in banco.iter().enumerate() {
            let v = self.banda_base.banco[i];
            self.r.escribir(u32::from(reg), v);
        }
        Ok(())
    }

    /// Sintoniza la radio.
    fn sintonizar(&mut self, mhz: u16) -> Result<(), Fallo> {
        let fuera = || Fallo::no_soportado(&alloc::format!("el canal de {} MHz con esta radio", mhz));
        let dos = mhz < 4000;
        let (min5, max5) = self.caps.cinco;
        let vale = if dos { self.caps.dos_ghz && (2412..=2732).contains(&mhz) } else { (min5..=max5).contains(&mhz) };
        if !vale {
            return Err(fuera());
        }
        let c = u32::from(mhz);
        match self.radio {
            Radio::Rf5110 => {
                let canal = (c - 5000) / 5;
                let v = invertir(canal.saturating_sub(24) / 2, 5) << 1 | 1 << 6 | 1;
                self.r.escribir(r::RF_BUFFER, v);
                self.r.escribir(r::RF_BUFFER_CONTROL_0, 0);
                pausa_ms(1);
            }
            Radio::Rf5111 => {
                let (ath, dato0) = if dos {
                    let ieee = match c {
                        2484 => 14,
                        ..2484 => (c - 2407) / 5,
                        _ => 15 + (c - 2512) / 20,
                    };
                    let (ath, marcas) = match ieee {
                        1..=13 => (115 + ieee, 0x46),
                        14 => (124, 0x44),
                        15..=26 => ((ieee - 14) * 4 + 132, 0x46),
                        _ => return Err(fuera()),
                    };
                    (ath, (invertir(marcas, 8) & 0xff) << 5 | 1 << 4)
                } else {
                    ((c - 5000) / 5, 0)
                };
                let base = ath.saturating_sub(24);
                let dato1 = if ath < 145 || ath & 1 == 0 {
                    (invertir(base, 8) & 0xff) << 2 | 1 << 1 | 1 << 10 | 1
                } else {
                    (invertir(base / 2, 8) & 0xff) << 2 | 1 << 10 | 1
                };
                self.r.escribir(r::RF_BUFFER, dato1 & 0xff | (dato0 & 0xff) << 8);
                self.r.escribir(r::RF_BUFFER_CONTROL_3, (dato1 >> 8) & 0xff | dato0 & 0xff00);
            }
            _ => {
                let corta = matches!(self.radio, Radio::Rf2317 | Radio::Rf2425);
                let (mut d0, mut d1, mut d2) = (0u32, 0u32, 0u32);
                if c < 4800 {
                    if corta {
                        d0 = invertir(c - 2272, 8);
                    } else {
                        if (c - 2224) % 5 == 0 {
                            d0 = (2 * (c - 704) - 3040) / 10;
                            d1 = 1;
                        } else if (c - 2192) % 5 == 0 {
                            d0 = (2 * (c - 672) - 3040) / 10;
                        } else {
                            return Err(fuera());
                        }
                        d0 = invertir((d0 << 2) & 0xff, 8);
                    }
                } else if c % 5 != 2 || c > 5435 {
                    let de_20 = c % 20 == 0 && if corta { c < 5120 } else { c >= 5120 };
                    let (v, modo) = if de_20 {
                        ((c - 4800) / 20 << 2, 3)
                    } else if c % 10 == 0 {
                        ((c - 4800) / 10 << 1, 2)
                    } else if c % 5 == 0 {
                        ((c - 4800) / 5, 1)
                    } else {
                        return Err(fuera());
                    };
                    d0 = invertir(v, 8);
                    d2 = invertir(if corta { 1 } else { modo }, 2);
                } else {
                    d0 = invertir((10 * (c - 2 - 4800)) / 25 + 1, 8);
                    d2 = invertir(0, 2);
                }
                let dato = d0 << 4 | d1 << 1 | d2 << 2 | 0x1001;
                self.r.escribir(r::RF_BUFFER, dato & 0xff);
                self.r.escribir(r::RF_BUFFER_CONTROL_5, (dato >> 8) & 0x7f);
            }
        }
        let pais = if mhz == 2484 { r::PHY_CCKTXCTL_JAPAN } else { r::PHY_CCKTXCTL_WORLD };
        self.r.poner(r::PHY_CCKTXCTL, pais);
        self.banda_base.canal = mhz;
        Ok(())
    }

    fn esperar_sintetizador(&mut self, modo: usize) {
        if self.ver == Gen::Ar5210 {
            pausa_ms(1);
            return;
        }
        let crudo = self.r.leer(r::PHY_RX_DELAY) & r::PHY_RX_DELAY_M;
        let espera = if modo == MODO_B { (crudo << 2) / 22 } else { crudo / 10 };
        pausa_us(u64::from(100 + espera.min(10_000)));
    }

    fn tiempos_ofdm(&mut self, mhz: u16) {
        let escalado = ((5 * (40u32 << 24)) / 2) / u32::from(mhz);
        if escalado == 0 {
            return;
        }
        let exp = 14 - (escalado.ilog2() as i32 - 24);
        if !(1..24).contains(&exp) {
            return;
        }
        let man = escalado + (1 << (24 - exp - 1));
        self.r.fijar_campo(r::PHY_TIMING_3, r::PHY_TIMING_3_DSC_MAN, man >> (24 - exp));
        self.r.fijar_campo(r::PHY_TIMING_3, r::PHY_TIMING_3_DSC_EXP, (exp - 16) as u32);
    }

    /// El filtro contra las espurias del reloj que caen dentro del canal.
    fn filtrar_espurias(&mut self, mhz: u16) {
        let dos = mhz < 4000;
        let base = if dos { 2300 } else { 4900 };
        let canal = (i32::from(mhz) - base) * 10;
        let banda = usize::from(dos);
        let mut espuria = None;
        for par in self.ee.espurias {
            let v = par[banda];
            if v == SIN_ESPURIA {
                break;
            }
            let bin = i32::from(v & 0x3fff);
            if bin != 0 && (canal - bin).abs() <= 87 {
                espuria = Some(bin);
                break;
            }
        }
        let Some(bin) = espuria else {
            if self.r.leer(r::PHY_IQ) & r::PHY_IQ_SPUR_FILT_EN != 0 {
                self.r.quitar(
                    r::PHY_IQ,
                    r::PHY_IQ_PILOT_MASK_EN | r::PHY_IQ_CHAN_MASK_EN | r::PHY_IQ_SPUR_FILT_EN,
                );
                self.escribir_mascaras(0, 0, [0; 4]);
                self.r.escribir(r::PHY_TIMING_11, 0);
            }
            return;
        };
        let desvio = bin - canal;
        let fase = (desvio << 17) / 25;
        let sigma = if dos { (desvio << 8) / 55 } else { fase >> 10 };
        let simbolos = ((desvio * 1000) << 4) / 3125;
        let cuantos = if simbolos & 0xf == 0 { 3 } else { 4 };
        let mut piloto = [0u32; 2];
        let mut magnitud = [0u32; 4];
        for i in 0..cuantos {
            let s = simbolos / 16 + i + 25;
            let mapa = if i == 0 || i == cuantos - 1 { 1 } else { 2 };
            match s {
                0..=25 => piloto[0] |= 1 << s,
                27..=32 => piloto[0] |= 1 << (s - 1),
                33..=52 => piloto[1] |= 1 << (s - 33),
                _ => {}
            }
            match s {
                -1..=14 => magnitud[0] |= mapa << ((s + 1) * 2),
                15..=30 => magnitud[1] |= mapa << ((s - 15) * 2),
                31..=46 => magnitud[2] |= mapa << ((s - 31) * 2),
                47..=53 => magnitud[3] |= mapa << ((s - 47) * 2),
                _ => {}
            }
        }
        self.r.fijar_campo(r::PHY_BIN_MASK_CTL, r::PHY_BIN_MASK_CTL_RATE, 0xff);
        self.r.poner(r::PHY_IQ, r::PHY_IQ_PILOT_MASK_EN | r::PHY_IQ_CHAN_MASK_EN | r::PHY_IQ_SPUR_FILT_EN);
        self.r.escribir(
            r::PHY_TIMING_11,
            sm(fase as u32, r::PHY_TIMING_11_SPUR_DELTA_PHASE)
                | sm(sigma as u32, r::PHY_TIMING_11_SPUR_FREQ_SD)
                | r::PHY_TIMING_11_USE_SPUR_IN_AGC,
        );
        self.escribir_mascaras(piloto[0], piloto[1], magnitud);
    }

    fn escribir_mascaras(&mut self, piloto0: u32, piloto1: u32, m: [u32; 4]) {
        self.r.escribir(r::PHY_TIMING_7, piloto0);
        self.r.fijar_campo(r::PHY_TIMING_8, r::PHY_TIMING_8_PILOT_MASK_2, piloto1);
        self.r.escribir(r::PHY_TIMING_9, piloto0);
        self.r.fijar_campo(r::PHY_TIMING_10, r::PHY_TIMING_10_PILOT_MASK_2, piloto1);
        self.r.escribir(r::PHY_BIN_MASK_1, m[0]);
        self.r.escribir(r::PHY_BIN_MASK_2, m[1]);
        self.r.escribir(r::PHY_BIN_MASK_3, m[2]);
        self.r.fijar_campo(r::PHY_BIN_MASK_CTL, r::PHY_BIN_MASK_CTL_MASK_4, m[3]);
        self.r.escribir(r::PHY_BIN_MASK2_1, m[0]);
        self.r.escribir(r::PHY_BIN_MASK2_2, m[1]);
        self.r.escribir(r::PHY_BIN_MASK2_3, m[2]);
        self.r.fijar_campo(r::PHY_BIN_MASK2_4, r::PHY_BIN_MASK2_4_MASK_4, m[3]);
    }

    /// Las tablas de conmutación de antena del modo.
    pub fn conmutador_de_antena(&mut self, modo: usize) {
        if self.ver == Gen::Ar5210 {
            return;
        }
        let t = self.ee.modos[modo].antena;
        let (a, b) = match self.banda_base.antena {
            Antena::Diversidad => (t[1], t[2]),
            Antena::A => (t[1], t[1]),
            Antena::B => (t[2], t[2]),
        };
        self.r.fijar_campo(r::PHY_ANT_CTL, r::PHY_ANT_CTL_SWTABLE_IDLE, t[0] | r::PHY_ANT_CTL_TXRX_EN);
        self.r.escribir(r::PHY_ANT_SWITCH_TABLE_0, a);
        self.r.escribir(r::PHY_ANT_SWITCH_TABLE_1, b);
    }

    /// Aplica la antena elegida: conmutador, bits de la estación y
    /// diversidad rápida.
    pub fn aplicar_antena(&mut self) {
        if self.ver == Gen::Ar5210 {
            return;
        }
        let modo = self.banda_base.modo;
        let (fija, defecto) = match self.banda_base.antena {
            Antena::Diversidad => (false, self.r.leer(r::DEFAULT_ANTENNA) & 7),
            Antena::A => (true, 1),
            Antena::B => (true, 2),
        };
        self.banda_base.antena_tx = if fija { defecto as u8 } else { 0 };
        self.r.quitar(
            r::STA_ID1,
            r::STA_ID1_DEFAULT_ANTENNA
                | r::STA_ID1_DESC_ANTENNA
                | r::STA_ID1_RTS_DEF_ANTENNA
                | r::STA_ID1_SELFGEN_DEF_ANT,
        );
        if fija {
            self.r.poner(
                r::STA_ID1,
                r::STA_ID1_DEFAULT_ANTENNA | r::STA_ID1_RTS_DEF_ANTENNA | r::STA_ID1_SELFGEN_DEF_ANT,
            );
        }
        self.conmutador_de_antena(modo);
        // En B la diversidad rápida no se apaga nunca, como en el original.
        if !fija && modo != MODO_B {
            self.r.quitar(r::PHY_AGCCTL, r::PHY_AGCCTL_OFDM_DIV_DIS);
        } else if modo != MODO_B {
            self.r.poner(r::PHY_AGCCTL, r::PHY_AGCCTL_OFDM_DIV_DIS);
        }
        if !fija {
            self.r.fijar_campo(r::PHY_RESTART, r::PHY_RESTART_DIV_GC, 4);
            self.r.poner(r::PHY_FAST_ANT_DIV, r::PHY_FAST_ANT_DIV_EN);
        } else {
            self.r.fijar_campo(r::PHY_RESTART, r::PHY_RESTART_DIV_GC, 0);
            self.r.quitar(r::PHY_FAST_ANT_DIV, r::PHY_FAST_ANT_DIV_EN);
        }
        if defecto != 0 {
            self.r.escribir(r::DEFAULT_ANTENNA, defecto & 7);
        }
    }

    pub fn apagar_banda_base(&mut self) {
        self.r.escribir(r::PHY_ACT, r::PHY_ACT_DISABLE);
    }

    /// Pone la banda base en el canal. El chip viene de sus tablas iniciales.
    pub fn phy_iniciar(&mut self, mhz: u16, modo: usize) -> Result<(), Fallo> {
        self.banda_base.modo = modo;
        self.potencia_iniciar(mhz, modo)?;
        if self.ver == Gen::Ar5212 && modo != MODO_B {
            self.tiempos_ofdm(mhz);
            if self.srev >= SREV_5424 {
                self.filtrar_espurias(mhz);
            }
        }
        if self.ver != Gen::Ar5210 {
            self.tabla_de_ganancia(mhz);
            pausa_ms(1);
            self.banco_de_radio(mhz, modo)?;
            if self.radio == Radio::Rf5111 {
                if modo == MODO_B {
                    self.r.poner(r::TXCFG, r::TXCFG_B_MODE);
                } else {
                    self.r.quitar(r::TXCFG, r::TXCFG_B_MODE);
                }
            }
        } else {
            pausa_ms(1);
            self.r.escribir(r::PHY_ACT, r::PHY_ACT_DISABLE);
            pausa_ms(1);
        }
        self.sintonizar(mhz)?;
        self.r.escribir(r::PHY_ACT, r::PHY_ACT_ENABLE);
        self.esperar_sintetizador(modo);

        // Se espera a que el convertidor se asiente con el transmisor retenido.
        let prueba = self.r.leer(r::PHY_TST1);
        self.r.escribir(r::PHY_TST1, r::PHY_TST1_TXHOLD);
        for _ in 0..=20 {
            if self.r.leer(r::PHY_ADC_TEST) & 0x10 == 0 {
                break;
            }
            pausa_us(200);
        }
        self.r.escribir(r::PHY_TST1, prueba);

        self.r.poner(r::PHY_AGCCTL, r::PHY_AGCCTL_CAL | r::PHY_AGCCTL_NF);
        self.banda_base.iq_pendiente = false;
        if modo != MODO_B && self.ver != Gen::Ar5210 {
            self.banda_base.iq_pendiente = true;
            self.r.fijar_campo(r::PHY_IQ, r::PHY_IQ_CAL_NUM_LOG_MAX, 15);
            self.r.poner(r::PHY_IQ, r::PHY_IQ_RUN);
        }
        // Que no acabe solo se anota: el chip sigue recibiendo.
        let _ = self.esperar("la calibración del AGC", r::PHY_AGCCTL, r::PHY_AGCCTL_CAL, 0);
        self.aplicar_antena();
        self.r.comprobar()
    }

    /// Cambia de canal sin reiniciar la MAC (solo RF2413 y RF5413).
    pub fn cambio_rapido(&mut self, mhz: u16) -> Result<(), Fallo> {
        let modo = self.modo_de(mhz);
        if !matches!(self.radio, Radio::Rf2413 | Radio::Rf5413) || modo != self.banda_base.modo {
            return Err(Fallo::no_soportado("el cambio de canal sin reinicio"));
        }
        self.r.escribir(r::PHY_RFBUS_REQ, r::PHY_RFBUS_REQ_REQUEST);
        self.esperar("el permiso de la radio", r::PHY_RFBUS_GRANT, r::PHY_RFBUS_GRANT_OK, r::PHY_RFBUS_GRANT_OK)?;
        let hecho = self.sintonizar(mhz).and_then(|()| {
            self.esperar_sintetizador(modo);
            self.potencia_iniciar(mhz, modo)?;
            if modo != MODO_B {
                self.tiempos_ofdm(mhz);
                if self.srev >= SREV_5424 {
                    self.filtrar_espurias(mhz);
                }
            }
            Ok(())
        });
        self.r.escribir(r::PHY_RFBUS_REQ, 0);
        self.r.poner(r::PHY_AGCCTL, r::PHY_AGCCTL_NF);
        hecho
    }

    /// El ruido de fondo medido por la banda base, a la mediana.
    pub fn actualizar_ruido(&mut self) {
        if self.r.leer(r::PHY_AGCCTL) & r::PHY_AGCCTL_NF != 0 {
            return;
        }
        let modo = self.banda_base.modo;
        let crudo = campo(self.r.leer(r::PHY_NF), r::PHY_NF_MINCCA_PWR);
        let mut nf = (((crudo << 23) as i32) >> 23) as i16;
        if nf > self.ee.modos[modo].ruido_umbral {
            nf = RUIDO_BUENO;
        }
        self.banda_base.ruido_indice = (self.banda_base.ruido_indice + 1) % MUESTRAS_RUIDO;
        self.banda_base.ruidos[self.banda_base.ruido_indice] = nf;
        let mut orden = self.banda_base.ruidos;
        orden.sort_unstable();
        let nf = orden[(MUESTRAS_RUIDO - 1) / 2];

        let mut v = self.r.leer(r::PHY_NF) & !r::PHY_NF_M;
        v |= (i32::from(nf) * 2) as u32 & r::PHY_NF_M;
        self.r.escribir(r::PHY_NF, v);
        self.r.cambiar(
            r::PHY_AGCCTL,
            r::PHY_AGCCTL_NF_EN | r::PHY_AGCCTL_NF_NOUPDATE,
            r::PHY_AGCCTL_NF,
        );
        let _ = self.esperar("la carga del ruido de fondo", r::PHY_AGCCTL, r::PHY_AGCCTL_NF, 0);
        v = v & !r::PHY_NF_M | (-100i32) as u32 & r::PHY_NF_M;
        self.r.escribir(r::PHY_NF, v);
        self.r.poner(r::PHY_AGCCTL, r::PHY_AGCCTL_NF_EN | r::PHY_AGCCTL_NF_NOUPDATE | r::PHY_AGCCTL_NF);
        self.banda_base.ruido = nf;
    }

    /// La calibración del AR5210, que repite la del encendido con la señal
    /// desconectada.
    fn calibrar_5110(&mut self, mhz: u16) -> Result<(), Fallo> {
        let diag = r::DIAG_SW_DIS_TX_5210 | r::DIAG_SW_DIS_RX_5210;
        self.r.poner(r::DIAG_SW_5210, diag);
        let baliza = self.r.leer(r::BEACON_5210);
        self.r.escribir(r::BEACON_5210, baliza & !r::BEACON_ENABLE);
        pausa_ms(2);
        self.r.poner(r::PHY_AGC, r::PHY_AGC_DISABLE);
        pausa_us(10);
        let sintonia = self.sintonizar(mhz);
        self.r.escribir(r::PHY_ACT, r::PHY_ACT_ENABLE);
        pausa_ms(1);
        self.r.quitar(r::PHY_AGC, r::PHY_AGC_DISABLE);
        sintonia?;
        let senal = self.r.leer(r::PHY_SIG);
        let agc = self.r.leer(r::PHY_AGCCOARSE);
        let sat = self.r.leer(r::PHY_ADCSAT);
        self.r.escribir(r::PHY_SIG, senal & !r::PHY_SIG_FIRPWR | sm(u32::MAX, r::PHY_SIG_FIRPWR));
        self.r.escribir(
            r::PHY_AGCCOARSE,
            agc & !(r::PHY_AGCCOARSE_HI | r::PHY_AGCCOARSE_LO)
                | sm(u32::MAX, r::PHY_AGCCOARSE_HI)
                | sm((-127i32) as u32, r::PHY_AGCCOARSE_LO),
        );
        self.r.escribir(
            r::PHY_ADCSAT,
            sat & !(r::PHY_ADCSAT_ICNT | r::PHY_ADCSAT_THR)
                | sm(2, r::PHY_ADCSAT_ICNT)
                | sm(12, r::PHY_ADCSAT_THR),
        );
        pausa_us(20);
        self.r.poner(r::PHY_AGC, r::PHY_AGC_DISABLE);
        pausa_us(10);
        self.r.escribir(r::PHY_RFSTG, r::PHY_RFSTG_DISABLE);
        self.r.quitar(r::PHY_AGC, r::PHY_AGC_DISABLE);
        pausa_ms(1);
        self.r.poner(r::PHY_AGCCTL, r::PHY_AGCCTL_CAL);
        let fin = self.esperar("la calibración del AR5210", r::PHY_AGCCTL, r::PHY_AGCCTL_CAL, 0);
        self.r.escribir(r::PHY_SIG, senal);
        self.r.escribir(r::PHY_AGCCOARSE, agc);
        self.r.escribir(r::PHY_ADCSAT, sat);
        self.r.quitar(r::DIAG_SW_5210, diag);
        self.r.escribir(r::BEACON_5210, baliza);
        fin
    }

    fn calibrar_iq(&mut self) {
        if !self.banda_base.iq_pendiente || self.r.leer(r::PHY_IQ) & r::PHY_IQ_RUN != 0 {
            return;
        }
        let (mut corr, mut pi, mut pq) = (0u32, 0u32, 0u32);
        for _ in 0..=10 {
            corr = self.r.leer(r::PHY_IQRES_CAL_CORR);
            pi = self.r.leer(r::PHY_IQRES_CAL_PWR_I);
            pq = self.r.leer(r::PHY_IQRES_CAL_PWR_Q);
            if pi != 0 && pq != 0 {
                break;
            }
        }
        let es_5211 = self.ver == Gen::Ar5211;
        let i_div = i64::from(((pi >> 1) + (pq >> 1)) >> 7);
        let q_div = i64::from(pq >> if es_5211 { 6 } else { 7 });
        if i_div == 0 || q_div < 2 {
            return;
        }
        let i = (-i64::from(corr as i32) / i_div).clamp(-32, 31);
        let q = (i64::from(pi) / q_div - if es_5211 { 64 } else { 128 }).clamp(-16, 15);
        self.r.fijar_campo(r::PHY_IQ, r::PHY_IQ_CORR_Q_I_COFF, i as u32);
        self.r.fijar_campo(r::PHY_IQ, r::PHY_IQ_CORR_Q_Q_COFF, q as u32);
        self.r.poner(r::PHY_IQ, r::PHY_IQ_CORR_ENABLE);
        self.r.fijar_campo(r::PHY_IQ, r::PHY_IQ_CAL_NUM_LOG_MAX, 15);
        self.r.poner(r::PHY_IQ, r::PHY_IQ_RUN);
    }

    /// La calibración periódica. `completa` pide además medir la ganancia.
    pub fn calibrar(&mut self, completa: bool) -> Result<(), Fallo> {
        let mhz = self.banda_base.canal;
        if self.radio == Radio::Rf5110 {
            return if completa { self.calibrar_5110(mhz) } else { Ok(()) };
        }
        self.calibrar_iq();
        if completa && matches!(self.radio, Radio::Rf5111 | Radio::Rf5112) && self.banda_base.modo != MODO_B {
            self.pedir_medida_de_ganancia();
        }
        self.actualizar_ruido();
        self.r.comprobar()
    }
}
