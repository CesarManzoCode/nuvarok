//! La entrada a los ajustes de placa y de potencia, y lo que hacen igual las
//! formas anteriores a AR9300: calcular la potencia de cada tasa y escribirla.

use controlador::Fallo;

use super::comun::{objetivo, potencia_por_cadena};
use super::{Tipo, mapa};
use crate::ath9::Ath9;
use crate::ath9::regs::{p2, r};
use crate::canal::CanalAth;
use crate::regulacion::{self, Borde, modo};

/// Posiciones de la tabla de potencias por tasa.
pub(super) mod tasa {
    pub const R6: usize = 0;
    pub const R9: usize = 1;
    pub const R12: usize = 2;
    pub const R18: usize = 3;
    pub const R24: usize = 4;
    pub const R36: usize = 5;
    pub const R48: usize = 6;
    pub const R54: usize = 7;
    pub const L1: usize = 8;
    pub const L2: usize = 9;
    pub const S2: usize = 10;
    pub const L5: usize = 11;
    pub const S5: usize = 12;
    pub const L11: usize = 13;
    pub const S11: usize = 14;
    pub const XR: usize = 15;
    pub const HT20: usize = 16;
    pub const HT40: usize = 24;
    pub const DUP_CCK: usize = 32;
    pub const DUP_OFDM: usize = 33;
    pub const EXT_CCK: usize = 34;
    pub const EXT_OFDM: usize = 35;
    pub const TOTAL: usize = 36;
}

/// Dónde están, en una EEPROM anterior a AR9300, las potencias objetivo y las
/// tablas CTL de una banda.
pub(super) struct Fuente {
    /// Cada tabla: desde y cuántas entradas. CCK con cero en 5 GHz.
    pub cck: (usize, usize),
    pub ofdm: (usize, usize),
    pub ht20: (usize, usize),
    pub ht40: (usize, usize),
    pub ctl_indices: (usize, usize),
    pub ctl_datos: usize,
    /// Cuántos juegos de cadenas trae cada tabla CTL y cuántos bordes cada uno.
    pub ctl_cadenas: usize,
    pub ctl_bordes: usize,
}

impl Ath9 {
    /// Los ajustes de la placa para la banda de `canal`.
    pub(crate) fn ajustar_placa(&mut self, canal: CanalAth) {
        match self.eep.tipo {
            Tipo::Def => self.placa_def(canal),
            Tipo::Cuatro => self.placa_4k(canal),
            Tipo::Ar9287 => self.placa_9287(canal),
            Tipo::Ar9300 => self.placa_9300(canal),
            Tipo::Ninguna => {}
        }
    }

    /// Pone la potencia de cada tasa sin pasar de `limite_potencia`.
    pub(crate) fn poner_potencia(&mut self, canal: CanalAth) -> Result<(), Fallo> {
        match self.eep.tipo {
            Tipo::Def => self.potencia_def(canal),
            Tipo::Cuatro => self.potencia_4k(canal),
            Tipo::Ar9287 => self.potencia_9287(canal),
            Tipo::Ar9300 => self.potencia_9300(canal),
            Tipo::Ninguna => {}
        }
        self.r.comprobar()
    }

    /// Escritura en un registro analógico: el desplazamiento tarda 100 us.
    pub(crate) fn analogico(&mut self, reg: u32, mascara: u32, valor: u32) {
        self.r.fijar_campo(reg, mascara, valor);
        self.r.pausa_us(100);
    }

    /// La potencia de cada tasa, en medios dBm, con los límites CTL.
    pub(super) fn tasas_clasicas(&mut self, canal: CanalAth, f: &Fuente) -> [u8; tasa::TOTAL] {
        let es_2g = !canal.es_5g();
        let banda = usize::from(canal.es_5g());
        let cadenas = self.caps.tx.count_ones();
        let tope = potencia_por_cadena(self.limite_potencia, self.eep.d.antena[banda], cadenas);
        let grupo = regulacion::grupo(self.eep.d.dominio, self.radar_region, canal.es_5g());
        let e = &self.eep;
        let tabla = |(desde, n): (usize, usize), largo: usize| e.trozo(desde, n * largo).unwrap_or(&[]);
        let indices = e.trozo(f.ctl_indices.0, f.ctl_indices.1).unwrap_or(&[]);
        let juego = (cadenas.max(1) as usize - 1).min(f.ctl_cadenas - 1);
        let bordes = |i: usize| {
            let mut b = [Borde { canal: 0xff, dato: 0 }; 8];
            let desde = f.ctl_datos + i * f.ctl_cadenas * f.ctl_bordes * 2 + juego * f.ctl_bordes * 2;
            for (j, borde) in b.iter_mut().enumerate().take(f.ctl_bordes) {
                *borde = Borde { canal: e.u8(desde + 2 * j), dato: e.u8(desde + 2 * j + 1) };
            }
            b
        };
        let ctl = |m: u8, mhz: u16| regulacion::limite(grupo, m, indices, bordes, mhz, es_2g).min(tope);

        let (mhz, centro, otro) = (canal.mhz, canal.centro(), canal.secundario());
        let mut t = [0u8; tasa::TOTAL];
        let modo_ofdm = if es_2g { modo::G } else { modo::A };
        let ofdm: [u8; 4] = objetivo(tabla(f.ofdm, 5), mhz, es_2g);
        let lim = ctl(modo_ofdm, mhz);
        let ofdm = ofdm.map(|p| p.min(lim));
        t[tasa::R6..=tasa::R24].fill(ofdm[0]);
        t[tasa::R36] = ofdm[1];
        t[tasa::R48] = ofdm[2];
        t[tasa::R54] = ofdm[3];
        t[tasa::XR] = ofdm[0];
        let lim = ctl(if es_2g { modo::HT20_2G } else { modo::HT20_5G }, mhz);
        let ht20: [u8; 8] = objetivo(tabla(f.ht20, 9), mhz, es_2g);
        for (i, p) in ht20.into_iter().enumerate() {
            t[tasa::HT20 + i] = p.min(lim);
        }
        if es_2g {
            let lim = ctl(modo::B, mhz);
            let cck: [u8; 4] = objetivo(tabla(f.cck, 5), mhz, es_2g);
            let cck = cck.map(|p| p.min(lim));
            t[tasa::L1] = cck[0];
            t[tasa::L2] = cck[1];
            t[tasa::S2] = cck[1];
            t[tasa::L5] = cck[2];
            t[tasa::S5] = cck[2];
            t[tasa::L11] = cck[3];
            t[tasa::S11] = cck[3];
        }
        if canal.es_40() {
            let lim = ctl(if es_2g { modo::HT40_2G } else { modo::HT40_5G }, centro);
            let ht40: [u8; 8] = objetivo(tabla(f.ht40, 9), centro, es_2g);
            for (i, p) in ht40.into_iter().enumerate() {
                t[tasa::HT40 + i] = p.min(lim);
            }
            let dup = t[tasa::HT40];
            t[tasa::DUP_OFDM] = dup;
            t[tasa::DUP_CCK] = dup;
            let ext: [u8; 4] = objetivo(tabla(f.ofdm, 5), otro, es_2g);
            t[tasa::EXT_OFDM] = ext[0].min(ctl(modo_ofdm, otro));
            if es_2g {
                let ext: [u8; 4] = objetivo(tabla(f.cck, 5), otro, es_2g);
                t[tasa::EXT_CCK] = ext[0].min(ctl(modo::B, otro));
            }
        }
        self.potencia_puesta = t.iter().copied().max().unwrap_or(0).min(63);
        t
    }

    /// Escribe la tabla en el chip. `desplazamiento` (dB) es desde dónde
    /// empieza la tabla del detector; `extra_40` se suma a las tasas de 40 MHz
    /// y `resta_cck` se quita a las CCK (lazo abierto).
    pub(super) fn escribir_tasas(
        &mut self,
        canal: CanalAth,
        t: &[u8; tasa::TOTAL],
        desplazamiento: i8,
        extra_40: u8,
        resta_cck: u8,
    ) {
        use tasa::*;
        let mut v = [0i32; TOTAL];
        for (d, &p) in v.iter_mut().zip(t.iter()) {
            *d = i32::from(p.min(63)) - 2 * i32::from(desplazamiento);
        }
        let cuatro = |a: i32, b: i32, c: i32, d: i32| {
            let campo = |x: i32| (x.clamp(0, 63) as u32) & 0x3f;
            campo(a) << 24 | campo(b) << 16 | campo(c) << 8 | campo(d)
        };
        let k = i32::from(resta_cck);
        let e = i32::from(extra_40);
        self.r.agrupar();
        self.r.escribir(p2::AR_PHY_POWER_TX_RATE1, cuatro(v[R18], v[R12], v[R9], v[R6]));
        self.r.escribir(p2::AR_PHY_POWER_TX_RATE2, cuatro(v[R54], v[R48], v[R36], v[R24]));
        if !canal.es_5g() {
            self.r.escribir(p2::AR_PHY_POWER_TX_RATE3, cuatro(v[S2] - k, v[L2] - k, v[XR], v[L1] - k));
            self.r.escribir(p2::AR_PHY_POWER_TX_RATE4, cuatro(v[S11] - k, v[L11] - k, v[S5] - k, v[L5] - k));
        }
        let h = HT20;
        self.r.escribir(p2::AR_PHY_POWER_TX_RATE5, cuatro(v[h + 3], v[h + 2], v[h + 1], v[h]));
        self.r.escribir(p2::AR_PHY_POWER_TX_RATE6, cuatro(v[h + 7], v[h + 6], v[h + 5], v[h + 4]));
        if canal.es_40() {
            let h = HT40;
            self.r.escribir(p2::AR_PHY_POWER_TX_RATE7, cuatro(v[h + 3] + e, v[h + 2] + e, v[h + 1] + e, v[h] + e));
            self.r.escribir(p2::AR_PHY_POWER_TX_RATE8, cuatro(v[h + 7] + e, v[h + 6] + e, v[h + 5] + e, v[h + 4] + e));
            self.r.escribir(p2::AR_PHY_POWER_TX_RATE9, cuatro(v[EXT_OFDM], v[EXT_CCK] - k, v[DUP_OFDM], v[DUP_CCK] - k));
        }
        // Sin control de potencia por trama: manda la tabla por tasa.
        self.r.escribir(p2::AR_PHY_POWER_TX_RATE_MAX, 63);
        self.r.soltar();
    }

    /// Las ganancias de detector que dice `mascara`, de mayor a menor, y su
    /// registro. Devuelve cuántas son.
    pub(super) fn poner_ganancias_detector(&mut self, mascara: u8, maximo: usize, con_tercera: bool) -> usize {
        let mut valores = [0u32; 4];
        let mut n = 0;
        for i in 1..=4u32 {
            if u32::from(mascara) >> (4 - i) & 1 != 0 && n < maximo {
                valores[n] = 4 - i;
                n += 1;
            }
        }
        self.r.fijar_campo(p2::AR_PHY_TPCRG1, p2::AR_PHY_TPCRG1_NUM_PD_GAIN, (n as u32).saturating_sub(1) & 3);
        self.r.fijar_campo(p2::AR_PHY_TPCRG1, p2::AR_PHY_TPCRG1_PD_GAIN_1, valores[0]);
        self.r.fijar_campo(p2::AR_PHY_TPCRG1, p2::AR_PHY_TPCRG1_PD_GAIN_2, valores[1]);
        self.r.fijar_campo(p2::AR_PHY_TPCRG1, p2::AR_PHY_TPCRG1_PD_GAIN_3, if con_tercera { valores[2] } else { 0 });
        n
    }

    /// El solape entre ganancias: el de la EEPROM o, si es vieja, el que ya
    /// tiene el chip.
    pub(super) fn solape_detector(&mut self, de_la_eeprom: Option<u8>) -> u16 {
        match de_la_eeprom {
            Some(s) => u16::from(s),
            None => self.r.campo(p2::AR_PHY_TPCRG5, p2::AR_PHY_TPCRG5_PD_GAIN_OVERLAP) as u16,
        }
    }

    pub(super) fn escribir_cortes(&mut self, desplazamiento: u32, solape: u16, cortes: &[u16; 4]) {
        use crate::acceso::sm;
        let valor = sm(solape.into(), p2::AR_PHY_TPCRG5_PD_GAIN_OVERLAP)
            | sm(cortes[0].into(), p2::AR_PHY_TPCRG5_PD_GAIN_BOUNDARY_1)
            | sm(cortes[1].into(), p2::AR_PHY_TPCRG5_PD_GAIN_BOUNDARY_2)
            | sm(cortes[2].into(), p2::AR_PHY_TPCRG5_PD_GAIN_BOUNDARY_3)
            | sm(cortes[3].into(), p2::AR_PHY_TPCRG5_PD_GAIN_BOUNDARY_4);
        self.r.escribir(p2::AR_PHY_TPCRG5 + desplazamiento, valor);
    }

    /// Los 128 valores de la tabla del detector, de cuatro en cuatro.
    pub(super) fn escribir_pdadc(&mut self, desplazamiento: u32, pdadc: &[u8; 128]) {
        self.r.agrupar();
        for (j, c) in pdadc.chunks_exact(4).enumerate() {
            let reg = p2::AR_PHY_BASE + (672 << 2) + desplazamiento + 4 * j as u32;
            self.r.escribir(reg, u32::from_le_bytes([c[0], c[1], c[2], c[3]]));
        }
        self.r.soltar();
    }

    /// Con las cadenas 0 y 2 (máscara 5) los registros de la segunda cadena
    /// usada están en el hueco de la tercera.
    pub(super) fn desplazamiento_cadena(&self, i: usize) -> u32 {
        if (self.caps.rx == 5 || self.caps.tx == 5) && i != 0 {
            if i == 1 { 0x2000 } else { 0x1000 }
        } else {
            i as u32 * 0x1000
        }
    }

    /// Prepara el control de potencia de lazo abierto (algunas AR9280 y AR9287):
    /// en vez del detector de potencia se compensa con el de temperatura.
    pub(crate) fn preparar_lazo_abierto(&mut self) {
        if !self.v.desde_9280() || !self.eep.d.lazo_abierto {
            return;
        }
        if self.v.es_9287() {
            self.r.poner(p2::AR_PHY_TX_PWRCTRL9, p2::AR_PHY_TX_PWRCTRL9_RES_DC_REMOVAL);
            self.analogico(r::AR9287_AN_TXPC0, r::AR9287_AN_TXPC0_TXPCMODE, r::AR9287_AN_TXPC0_TXPCMODE_TEMPSENSE);
        } else {
            for i in 0..self.calibracion.ganancias_originales.len() {
                let reg = p2::AR_PHY_TX_GAIN_TBL1 + 4 * i as u32;
                self.calibracion.ganancias_originales[i] = self.r.campo(reg, p2::AR_PHY_TX_GAIN);
            }
            self.calibracion.delta_pdadc = 0;
        }
    }

    /// La compensación por temperatura del lazo abierto; hay que llamarla de
    /// vez en cuando mientras se transmite.
    pub(crate) fn compensar_temperatura(&mut self) {
        if !self.v.desde_9280() || !self.eep.d.lazo_abierto {
            return;
        }
        let actual = self.r.campo(p2::AR_PHY_TX_PWRCTRL4, p2::AR_PHY_TX_PWRCTRL_PD_AVG_OUT) as i32;
        let inicial = self.calibracion.pdadc_inicial as i32;
        // Sin tramas transmitidas todavía no hay lectura.
        if actual == 0 || inicial == 0 {
            return;
        }
        if self.v.es_9287() {
            let pendiente = i32::from(self.eep.i8(mapa::base_9287::TEMP_SENS_SLOPE));
            let delta = if pendiente == 0 { 0 } else { (actual - inicial) * 4 / pendiente };
            self.r.fijar_campo(p2::AR_PHY_CH0_TX_PWRCTRL11, p2::AR_PHY_TX_PWRCTRL_OLPC_TEMP_COMP, delta as u32);
            self.r.fijar_campo(p2::AR_PHY_CH1_TX_PWRCTRL11, p2::AR_PHY_TX_PWRCTRL_OLPC_TEMP_COMP, delta as u32);
            return;
        }
        let alta = self.eep.d.revision >= 20 && self.eep.u8(mapa::base_def::DAC_HI_PWR_MODE_5_G) != 0;
        let delta = if alta { (actual - inicial + 4) / 8 } else { (actual - inicial + 5) / 10 };
        if delta == self.calibracion.delta_pdadc {
            return;
        }
        self.calibracion.delta_pdadc = delta;
        for i in 1..self.calibracion.ganancias_originales.len() {
            let valor = (self.calibracion.ganancias_originales[i] as i32 - delta).max(0) as u32;
            self.r.fijar_campo(p2::AR_PHY_TX_GAIN_TBL1 + 4 * i as u32, p2::AR_PHY_TX_GAIN, valor);
        }
    }
}

/// Un canal como lo codifica la EEPROM.
pub(super) fn codigo(mhz: u16, es_2g: bool) -> u8 {
    if es_2g { mhz.wrapping_sub(2300) as u8 } else { (mhz.saturating_sub(4800) / 5) as u8 }
}
