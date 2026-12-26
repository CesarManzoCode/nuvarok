//! El canal en la banda base y la radio: sintetizador, anchos de 20 y 40 MHz,
//! cadenas y arranque de la recepción. Las funciones `_9002` son de AR5008 a
//! AR9287; las de AR9003 están en `phy9003`.

use super::Ath9;
use crate::acceso::sm;
use super::regs::{p2, p3, r};
use crate::canal::CanalAth;

/// Invierte los `n` bits bajos de `v` (los bancos analógicos se escriben al revés).
pub(crate) fn invertir(v: u32, n: u32) -> u32 {
    if n == 0 || n > 32 { 0 } else { v.reverse_bits() >> (32 - n) }
}

/// Mantisa y exponente de la pendiente del desfase para `coef` (Q24).
pub(crate) fn pendiente(coef: u32) -> (u32, u32) {
    const ESCALA: u32 = 24;
    let alto = (1..32).rev().find(|&b| coef >> b & 1 != 0).unwrap_or(0);
    // 14 - (alto - ESCALA).
    let exp = (14 + ESCALA).saturating_sub(alto).min(ESCALA - 1);
    let man = coef.saturating_add(1 << (ESCALA - exp - 1));
    (man >> (ESCALA - exp), exp.wrapping_sub(16))
}

impl Ath9 {
    /// Espera a que el sintetizador y la banda base se asienten.
    pub(crate) fn espera_sintetizador(&mut self) {
        let retardo = self.r.leer(p2::AR_PHY_RX_DELAY) & p2::AR_PHY_RX_DELAY_DELAY;
        self.r.pausa_us(u64::from(retardo / 10) + 100);
    }

    pub(crate) fn apagar_banda_base(&mut self) {
        self.r.escribir(p2::AR_PHY_ACTIVE, p2::AR_PHY_ACTIVE_DIS);
    }

    pub(crate) fn encender_banda_base(&mut self, _canal: CanalAth) {
        let retardo = self.r.leer(p2::AR_PHY_RX_DELAY) & p2::AR_PHY_RX_DELAY_DELAY;
        self.r.escribir(p2::AR_PHY_ACTIVE, p2::AR_PHY_ACTIVE_EN);
        self.r.pausa_us(u64::from(retardo / 10) + 100);
    }

    /// OFDM en 5 GHz, dinámico (CCK y OFDM) en 2,4 GHz.
    pub(crate) fn fijar_modo_rf(&mut self, canal: CanalAth) {
        let rapido = self.reloj_rapido_en(canal);
        if self.v.es_9003() {
            let mut m = if canal.es_5g() { p3::AR_PHY_MODE_OFDM } else { p3::AR_PHY_MODE_DYNAMIC };
            if rapido {
                m |= p3::AR_PHY_MODE_DYNAMIC | p3::AR_PHY_MODE_DYN_CCK_DISABLE;
            }
            self.r.escribir(p3::AR_PHY_MODE, m);
            return;
        }
        let mut m = if canal.es_5g() { p2::AR_PHY_MODE_OFDM } else { p2::AR_PHY_MODE_DYNAMIC };
        if !self.v.desde_9280() {
            m |= if canal.es_5g() { p2::AR_PHY_MODE_RF5GHZ } else { p2::AR_PHY_MODE_RF2GHZ };
        }
        if rapido {
            m |= p2::AR_PHY_MODE_DYNAMIC | p2::AR_PHY_MODE_DYN_CCK_DISABLE;
        }
        self.r.escribir(p2::AR_PHY_MODE, m);
    }

    /// La relación entre el reloj de la banda base y la portadora, para el
    /// seguimiento del desfase de muestreo (con GI largo y corto).
    pub(crate) fn fijar_pendiente_delta(&mut self, canal: CanalAth) {
        const RELOJ: u32 = 0x6400_0000;
        let coef = RELOJ / u32::from(canal.centro().max(1));
        let (man, exp) = pendiente(coef);
        let (man_corto, exp_corto) = pendiente(9 * coef / 10);
        if self.v.es_9003() {
            self.r.fijar_campo(p3::AR_PHY_TIMING3, p3::AR_PHY_TIMING3_DSC_MAN, man);
            self.r.fijar_campo(p3::AR_PHY_TIMING3, p3::AR_PHY_TIMING3_DSC_EXP, exp);
            self.r.fijar_campo(p3::AR_PHY_SGI_DELTA, p3::AR_PHY_SGI_DSC_MAN, man_corto);
            self.r.fijar_campo(p3::AR_PHY_SGI_DELTA, p3::AR_PHY_SGI_DSC_EXP, exp_corto);
        } else {
            self.r.fijar_campo(p2::AR_PHY_TIMING3, p2::AR_PHY_TIMING3_DSC_MAN, man);
            self.r.fijar_campo(p2::AR_PHY_TIMING3, p2::AR_PHY_TIMING3_DSC_EXP, exp);
            self.r.fijar_campo(p2::AR_PHY_HALFGI, p2::AR_PHY_HALFGI_DSC_MAN, man_corto);
            self.r.fijar_campo(p2::AR_PHY_HALFGI, p2::AR_PHY_HALFGI_DSC_EXP, exp_corto);
        }
    }

    fn modo_20_40(&mut self, canal: CanalAth) {
        self.r.escribir(r::AR_2040_MODE, if canal.es_40() { r::AR_2040_JOINED_RX_CLEAR } else { 0 });
        self.r.escribir(r::AR_GTXTO, 25 << r::AR_GTXTO_TIMEOUT_LIMIT_S);
        self.r.escribir(r::AR_CST, 0xf << r::AR_CST_TIMEOUT_LIMIT_S);
    }

    pub(crate) fn poner_ancho_9002(&mut self, canal: CanalAth) {
        let fifo = if self.v.mac >= super::version::V9285 {
            self.r.leer(p2::AR_PHY_TURBO) & p2::AR_PHY_FC_ENABLE_DAC_FIFO
        } else {
            0
        };
        let mut m = p2::AR_PHY_FC_HT_EN
            | p2::AR_PHY_FC_SHORT_GI_40
            | p2::AR_PHY_FC_SINGLE_HT_LTF1
            | p2::AR_PHY_FC_WALSH
            | fifo;
        if canal.es_40() {
            m |= p2::AR_PHY_FC_DYN2040_EN;
            if canal.extension > 0 {
                m |= p2::AR_PHY_FC_DYN2040_PRI_CH;
            }
        }
        self.r.escribir(p2::AR_PHY_TURBO, m);
        self.modo_20_40(canal);
    }

    pub(crate) fn poner_ancho_9003(&mut self, canal: CanalAth) {
        let previo = self.r.leer(p3::AR_PHY_GEN_CTRL);
        let mut m = p3::AR_PHY_GC_HT_EN | p3::AR_PHY_GC_SHORT_GI_40 | p3::AR_PHY_GC_SINGLE_HT_LTF1;
        if canal.es_40() {
            m |= p3::AR_PHY_GC_DYN2040_EN;
            if canal.extension > 0 {
                m |= p3::AR_PHY_GC_DYN2040_PRI_CH;
            }
        }
        // Se conserva lo de las tablas, sin la detección de «greenfield».
        self.r.escribir(p3::AR_PHY_GEN_CTRL, (m | previo) & !p3::AR_PHY_GC_GF_DETECT_EN);
        self.modo_20_40(canal);
    }

    pub(crate) fn poner_cadenas_9002(&mut self) {
        let (rx, tx) = (u32::from(self.caps.rx), u32::from(self.caps.tx));
        if rx == 0x5 || tx == 0x5 {
            self.r.poner(p2::AR_PHY_ANALOG_SWAP, p2::AR_PHY_SWAP_ALT_CHAIN);
        }
        // AR5416 1.0 calibra con las tres cadenas aunque use dos.
        let en_uso = if self.v.es_5416() && self.v.rev == 0 && (rx == 0x3 || rx == 0x5) { 0x7 } else { rx };
        self.r.escribir(p2::AR_PHY_RX_CHAINMASK, en_uso);
        self.r.escribir(p2::AR_PHY_CAL_CHAINMASK, en_uso);
        self.r.escribir(r::AR_SELFGEN_MASK, tx);
    }

    pub(crate) fn poner_cadenas_9003(&mut self) {
        let (rx, tx) = (u32::from(self.caps.rx), u32::from(self.caps.tx));
        if rx == 0x5 || tx == 0x5 {
            self.r.poner(p3::AR_PHY_ANALOG_SWAP, p3::AR_PHY_SWAP_ALT_CHAIN);
        }
        self.r.escribir(p3::AR_PHY_RX_CHAINMASK, rx);
        self.r.escribir(p3::AR_PHY_CAL_CHAINMASK, rx);
        self.r.escribir(r::AR_SELFGEN_MASK, tx);
    }

    pub(crate) fn restaurar_cadenas(&mut self) {
        let rx = u32::from(self.caps.rx);
        if rx == 0x5 || rx == 0x3 {
            let (a, b) = if self.v.es_9003() {
                (p3::AR_PHY_RX_CHAINMASK, p3::AR_PHY_CAL_CHAINMASK)
            } else {
                (p2::AR_PHY_RX_CHAINMASK, p2::AR_PHY_CAL_CHAINMASK)
            };
            self.r.escribir(a, rx);
            self.r.escribir(b, rx);
        }
    }

    /// Pone el sintetizador en el canal.
    pub(crate) fn sintonizar(&mut self, canal: CanalAth) -> Result<(), controlador::Fallo> {
        if self.v.es_9003() {
            self.sintonizar_9003(canal);
        } else if self.v.desde_9280() {
            self.sintonizar_9280(canal)?;
        } else {
            self.sintonizar_5008(canal)?;
        }
        self.r.comprobar()
    }

    /// AR9280 a AR9287: radio en el mismo chip, sintetizador fraccionario.
    fn sintonizar_9280(&mut self, canal: CanalAth) -> Result<(), controlador::Fallo> {
        let f = u32::from(canal.centro());
        let previo = self.r.leer(p2::AR_PHY_SYNTH_CONTROL) & 0xc000_0000;
        let (modo_b, fraccion, referencia, sel) = if !canal.es_5g() {
            self.japon_2484(canal);
            (1u32, 1u32, 0u32, f * 0x10000 / 15)
        } else {
            let referencia = if !self.eep.datos().fraccion_5g && f % 20 == 0 {
                Some(3)
            } else if !self.eep.datos().fraccion_5g && f % 10 == 0 {
                Some(2)
            } else {
                None
            };
            match referencia {
                Some(a) => {
                    let ndiv = f * (24 >> a) / 60;
                    let sel = (ndiv & 0x1ff) << 17 | (ndiv & 0xffff_fe00).wrapping_mul(2);
                    (0, 0, a, sel)
                }
                None => {
                    self.r.cambiar(r::AR_AN_SYNTH9, r::AR_AN_SYNTH9_REFDIVA, crate::acceso::sm(1, r::AR_AN_SYNTH9_REFDIVA));
                    (0, 1, 0, f * 0x8000 / 15)
                }
            }
        };
        self.r.escribir(
            p2::AR_PHY_SYNTH_CONTROL,
            previo | modo_b << 29 | fraccion << 28 | referencia << 26 | sel,
        );
        Ok(())
    }

    /// El canal 14 usa otro filtro de CCK.
    fn japon_2484(&mut self, canal: CanalAth) {
        if self.v.es_9287() {
            return;
        }
        if canal.mhz == 2484 {
            self.r.poner(p2::AR_PHY_CCK_TX_CTRL, p2::AR_PHY_CCK_TX_CTRL_JAPAN);
        } else {
            self.r.quitar(p2::AR_PHY_CCK_TX_CTRL, p2::AR_PHY_CCK_TX_CTRL_JAPAN);
        }
    }

    /// AR5416 y AR9160: radio externa, programada por bancos serie.
    fn sintonizar_5008(&mut self, canal: CanalAth) -> Result<(), controlador::Fallo> {
        let f = u32::from(canal.centro());
        let malo = || controlador::Fallo::no_soportado(&alloc::format!("canal de {} MHz en la radio externa", f));
        let (sel, referencia, b_synth) = if f < 4800 {
            let (sel, b) = if f >= 2192 && (f - 2192) % 5 == 0 {
                (((f - 672) * 2 - 3040) / 10, 0u32)
            } else if f >= 2224 && (f - 2224) % 5 == 0 {
                (((f - 704) * 2 - 3040) / 10, 1u32)
            } else {
                return Err(malo());
            };
            self.japon_2484(canal);
            (invertir((sel << 2) & 0xff, 8), 0, b)
        } else if f % 20 == 0 && f >= 5120 {
            (invertir(((f - 4800) / 20) << 2, 8), invertir(1, 2), 0)
        } else if f % 10 == 0 {
            let a = if self.v.es_9160() { invertir(2, 2) } else { invertir(1, 2) };
            (invertir(((f - 4800) / 10) << 1, 8), a, 0)
        } else if f % 5 == 0 {
            (invertir((f - 4800) / 5, 8), invertir(1, 2), 0)
        } else {
            return Err(malo());
        };
        self.forzar_sesgo(f);
        self.r.escribir(p2::AR_PHY_BASE + (0x37 << 2), sel << 8 | referencia << 2 | b_synth << 1 | 1 << 5 | 1);
        Ok(())
    }

    /// AR5416 en 2,4 GHz: la corriente de sesgo del sintetizador según el canal.
    fn forzar_sesgo(&mut self, f: u32) {
        if !self.v.es_5416() || f >= 3000 {
            return;
        }
        let sesgo = if f < 2412 {
            0
        } else if f < 2422 {
            1
        } else {
            2
        };
        modificar_banco(&mut self.calibracion.banco6, invertir(sesgo, 3), 3, 181, 3);
        self.escribir_banco6();
    }

    fn escribir_banco6(&mut self) {
        let tabla = self.ini.banco6;
        self.r.agrupar();
        for (fila, valor) in tabla.recorrer().zip(self.calibracion.banco6.iter()) {
            self.r.escribir(fila.reg, *valor);
        }
        self.r.soltar();
    }

    /// Los bancos de la radio externa, con los ajustes de salida de la EEPROM.
    pub(crate) fn poner_bancos(&mut self, canal: CanalAth, modo: usize) {
        if self.v.desde_9280() {
            return;
        }
        let frecuencia = if canal.es_5g() { 1 } else { 2 };
        self.calibracion.banco6 = self.ini.banco6.recorrer().map(|f| f.col(frecuencia)).collect();
        if let Some((ob, db)) = self.eep.sesgo_salida(canal) {
            let (bit_ob, bit_db) = if canal.es_5g() { (203, 200) } else { (197, 194) };
            modificar_banco(&mut self.calibracion.banco6, ob, 3, bit_ob, 0);
            modificar_banco(&mut self.calibracion.banco6, db, 3, bit_db, 0);
        }
        use crate::tablas::ar9002 as t;
        for (tabla, columna) in [(t::AR5416BANK0, 1), (t::AR5416BANK1, 1), (t::AR5416BANK2, 1), (t::AR5416BANK3, modo.min(2))] {
            for fila in tabla.recorrer() {
                self.r.escribir(fila.reg, fila.col(columna));
            }
        }
        self.escribir_banco6();
        for fila in t::AR5416BANK7.recorrer() {
            self.r.escribir(fila.reg, fila.col(1));
        }
    }
}

/// Mete `valor` (de `bits` bits) a partir del bit `primero` (desde 1) de la
/// columna `columna` de un banco: cada palabra lleva cuatro columnas de 8 bits.
fn modificar_banco(banco: &mut [u32], valor: u32, bits: u32, primero: u32, columna: u32) {
    let mut resto = invertir(valor, bits);
    let mut entrada = ((primero - 1) / 8) as usize;
    let mut posicion = (primero - 1) % 8;
    let mut quedan = bits;
    while quedan > 0 {
        let aqui = quedan.min(8 - posicion);
        let mascara = (((1u32 << aqui) - 1) << posicion) << (8 * columna);
        if let Some(p) = banco.get_mut(entrada) {
            *p = *p & !mascara | (resto << posicion) << (8 * columna) & mascara;
        }
        quedan -= aqui;
        resto >>= aqui;
        posicion = 0;
        entrada += 1;
    }
}

impl Ath9 {
    /// Hace que la banda base entregue (o deje de entregar) los pulsos que
    /// parecen de radar. Se pide otra vez tras cada reinicio.
    pub fn detectar_radar(&mut self, activo: bool) {
        let Some(canal) = self.canal else { return };
        let ar9003 = self.v.es_9003();
        let (cero, uno, ext) = if ar9003 {
            (p3::AR_PHY_RADAR_0, p3::AR_PHY_RADAR_1, p3::AR_PHY_RADAR_EXT)
        } else {
            (p2::AR_PHY_RADAR_0, p2::AR_PHY_RADAR_1, p2::AR_PHY_RADAR_EXT)
        };
        if !activo {
            self.r.quitar(cero, p2::AR_PHY_RADAR_0_ENA);
            return;
        }
        // Potencia del filtro, RSSI de radar, altura y RSSI de pulso, dentro de
        // banda (dos veces).
        let (fir, rrssi, altura, prssi, dentro, paso, relativa): (i32, u32, u32, u32, u32, u32, u32) =
            if ar9003 { (-28, 0, 10, 15, 8, 12, 8) } else { (-33, 20, 10, 15, 15, 12, 8) };
        let v = p2::AR_PHY_RADAR_0_ENA
            | p2::AR_PHY_RADAR_0_FFT_ENA
            | sm(fir as u32, p2::AR_PHY_RADAR_0_FIRPWR)
            | sm(rrssi, p2::AR_PHY_RADAR_0_RRSSI)
            | sm(altura, p2::AR_PHY_RADAR_0_HEIGHT)
            | sm(prssi, p2::AR_PHY_RADAR_0_PRSSI)
            | sm(dentro, p2::AR_PHY_RADAR_0_INBAND);
        let mut segundo = self.r.leer(uno)
            & !(p2::AR_PHY_RADAR_1_MAXLEN | p2::AR_PHY_RADAR_1_RELSTEP_THRESH | p2::AR_PHY_RADAR_1_RELPWR_THRESH);
        segundo |= p2::AR_PHY_RADAR_1_MAX_RRSSI
            | p2::AR_PHY_RADAR_1_BLOCK_CHECK
            | sm(255, p2::AR_PHY_RADAR_1_MAXLEN)
            | sm(paso, p2::AR_PHY_RADAR_1_RELSTEP_THRESH)
            | sm(relativa, p2::AR_PHY_RADAR_1_RELPWR_THRESH);
        self.r.escribir(cero, v);
        self.r.escribir(uno, segundo);
        if canal.es_40() {
            self.r.poner(ext, p2::AR_PHY_RADAR_EXT_ENA);
        } else {
            self.r.quitar(ext, p2::AR_PHY_RADAR_EXT_ENA);
        }
        // AR9300 y AR9580 cambian además algunos umbrales de las tablas.
        if self.v.es_9380() {
            self.r.escribir(0x9824, 0x5ac6_68d0);
            self.r.escribir(0x9e0c, 0x6d40_00e2);
            self.r.escribir(0x9e14, 0x37b9_625e);
        } else if self.v.es_9580() {
            self.r.escribir(0x9814, 0x3400_c00f);
            self.r.escribir(0x9824, 0x5ac6_68d0);
            self.r.escribir(0x9828, 0x0690_3080);
            self.r.escribir(0x9e0c, 0x6d40_00e2);
            self.r.escribir(0x9e14, 0x37b9_625e);
        }
    }
}
