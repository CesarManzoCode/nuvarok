//! Las calibraciones: la del arranque de cada familia (desfases, fuga de
//! portadora y del amplificador), el ruido de fondo y las que se repiten
//! mientras la tarjeta trabaja (IQ, ganancia y continua de los convertidores).

use alloc::format;
use alloc::vec::Vec;

use biblioteca::tiempo::Instante;

use controlador::Fallo;

use super::regs::{p2, p3, r};
use super::{Ath9, ModoMac};
use crate::canal::CanalAth;

const PLAZO_CAL_US: u64 = 100_000;
/// Lo más que puede tardar una medida repetida antes de volver a pedirla.
const PLAZO_MEDIDA_MS: u64 = 30_000;
const CORTA_MS: u64 = 1_000;
const CORTA_AP_MS: u64 = 100;
const LARGA_MS: u64 = 30_000;
const DE_NUEVO_MS: u64 = 20 * 60 * 1_000;

/// Lecturas de ruido: control y extensión de tres cadenas.
const LECTURAS: usize = 6;
const HISTORIA: usize = 5;
const RUIDO_POR_OMISION: i16 = -95;
/// Canales de los que se guarda la historia del ruido.
const CANALES_GUARDADOS: usize = 64;

#[derive(Clone, Copy, Default)]
struct Historia {
    valores: [i16; HISTORIA],
    indice: usize,
    /// Lecturas que aún faltan para fiarse de la mediana.
    sin_llenar: u8,
    ruido: i16,
}

struct Canal {
    mhz: u16,
    historia: [Historia; LECTURAS],
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Medida {
    Iq,
    Ganancia,
    Continua,
}

#[derive(Default)]
struct Repetida {
    pendientes: Vec<Medida>,
    /// La medida y cuándo se pidió, en ms.
    en_curso: Option<(Medida, u64)>,
    muestras: u32,
    suma: [[u32; 4]; 3],
}

#[derive(Default)]
pub(crate) struct Estado {
    pub(crate) banco6: Vec<u32>,
    pub(crate) sesgo_addac: Option<(usize, (u32, u32))>,
    pub(crate) ganancias_originales: [u32; 22],
    pub(crate) delta_pdadc: i32,
    pub(crate) pdadc_inicial: u32,
    /// Ruido de cada cadena medido en fábrica: de calibración y de potencia.
    pub(crate) ruido_de_fabrica: [(i16, i16); 3],
    canales: Vec<Canal>,
    ruido: i16,
    pa_previo: u32,
    pa_tope: u32,
    pa_saltos: u32,
    repetida: Repetida,
    hechas: bool,
    inicio: Option<Instante>,
    corta_ms: u64,
    larga_ms: u64,
    validas_ms: u64,
}

/// Los límites creíbles del ruido de fondo en dBm: máximo, mínimo y habitual.
fn limites(ah: &Ath9, cinco: bool) -> (i16, i16, i16) {
    let v = ah.v;
    if v.es_9003() {
        // La FCC obliga a un máximo más estricto.
        let fcc = ah.eep.datos().dominio & 0xf0 == 0x10;
        let max = match (fcc, cinco) {
            (false, _) => -60,
            (true, false) => -95,
            (true, true) => -100,
        };
        return if v.es_9462() || v.es_9565() {
            (max, -127, -127)
        } else {
            (max, -125, if cinco { -115 } else { -110 })
        };
    }
    if !v.desde_9280() {
        return if cinco { (-90, -110, -100) } else { (-80, -100, -90) };
    }
    if v.es_9285() {
        (-108, -127, -118)
    } else if v.es_9287() {
        (-97, -127, -112)
    } else if v.es_9271() {
        (-116, -127, -118)
    } else if cinco {
        (-102, -122, -112)
    } else {
        (-97, -127, -112)
    }
}

fn con_signo_9(v: u32) -> i16 {
    ((v << 23) as i32 >> 23) as i16
}

fn mediana(mut v: [i16; HISTORIA]) -> i16 {
    v.sort_unstable_by(|a, b| b.cmp(a));
    v[(HISTORIA - 1) / 2]
}

impl Ath9 {
    fn reg_agc(&self) -> u32 {
        if self.v.es_9003() { p3::AR_PHY_AGC_CONTROL } else { p2::AR_PHY_AGC_CONTROL }
    }

    fn ahora_ms(&mut self) -> u64 {
        let inicio = *self.calibracion.inicio.get_or_insert_with(Instante::ahora);
        inicio.transcurrido().como_ms()
    }

    fn calibrar_agc(&mut self, que: &str) -> Result<(), Fallo> {
        let agc = self.reg_agc();
        self.r.poner(agc, r::AR_PHY_AGC_CONTROL_CAL);
        self.r.esperar(que, agc, r::AR_PHY_AGC_CONTROL_CAL, 0, PLAZO_CAL_US)
    }

    /// La calibración que sigue a cada reinicio.
    pub(crate) fn calibrar_al_reiniciar(&mut self, canal: CanalAth) -> Result<(), Fallo> {
        if self.v.es_9003() {
            self.calibrar_9003(canal)?;
        } else {
            self.calibrar_9002(canal)?;
        }
        let mut medidas = Vec::new();
        if self.v.es_9003() {
            medidas.push(Medida::Iq);
        } else if self.v.mac >= super::version::V9160 {
            // Los convertidores pares e impares solo se igualan en 40 MHz.
            if canal.es_40() {
                if !self.v.es_9287() {
                    medidas.push(Medida::Ganancia);
                }
                medidas.push(Medida::Continua);
            }
            medidas.push(Medida::Iq);
        }
        // Se sacan por el final.
        medidas.reverse();
        let ahora = self.ahora_ms();
        let c = &mut self.calibracion;
        c.repetida = Repetida { pendientes: medidas, ..Repetida::default() };
        c.hechas = false;
        c.corta_ms = ahora;
        c.larga_ms = ahora;
        c.validas_ms = ahora;
        Ok(())
    }

    fn calibrar_9003(&mut self, canal: CanalAth) -> Result<(), Fallo> {
        self.poner_cadenas_9003();
        let medir_iq = self.pedir_iq_de_envio();
        // Las tarjetas sueltas (AR9485, AR9462, QCA9565) buscan el pico después
        // de la calibración; las demás, antes.
        let suelta = self.v.es_9485() || self.v.es_9462() || self.v.es_9565();
        if !suelta {
            self.picos_manuales(canal);
        }
        let fuga = self.r.leer(p3::AR_PHY_CL_CAL_CTL) & p3::AR_PHY_CL_CAL_ENABLE != 0;
        let mut retardo = 0;
        if fuga {
            retardo = self.r.leer(p3::AR_PHY_RX_DELAY);
            self.r.escribir(p3::AR_PHY_ACTIVE, p3::AR_PHY_ACTIVE_DIS);
            self.r.pausa_us(5);
            self.r.escribir(p3::AR_PHY_RX_DELAY, p3::AR_PHY_RX_DELAY_DELAY);
            self.r.escribir(p3::AR_PHY_ACTIVE, p3::AR_PHY_ACTIVE_EN);
        }
        let hecha = self.calibrar_agc("calibración de desfases");
        if suelta {
            self.picos_manuales(canal);
        }
        if fuga {
            self.r.escribir(p3::AR_PHY_RX_DELAY, retardo);
            self.r.pausa_us(5);
        }
        if hecha.is_ok() && medir_iq {
            self.aplicar_iq_de_envio();
        }
        hecha
    }

    fn picos_manuales(&mut self, canal: CanalAth) {
        for cadena in 0..3 {
            if self.caps.rx >> cadena & 1 != 0 {
                self.pico_manual(cadena, !canal.es_5g());
            }
        }
    }

    fn calibrar_9002(&mut self, canal: CanalAth) -> Result<(), Fallo> {
        let v = self.v;
        if v.es_9271() {
            self.fuga_9285(canal)?;
        } else if v.es_9285() && v.mac >= super::version::V9285 {
            self.fuga_con_reintento(canal)?;
        } else {
            let adc = v.desde_9280();
            let apagar = adc && v.mac < super::version::V9287;
            if apagar {
                self.r.quitar(p2::AR_PHY_ADC_CTL, p2::AR_PHY_ADC_CTL_OFF_PWDADC);
            }
            if adc {
                self.r.poner(p2::AR_PHY_AGC_CONTROL, r::AR_PHY_AGC_CONTROL_FLTR_CAL);
            }
            self.calibrar_agc("calibración de desfases")?;
            if apagar {
                self.r.poner(p2::AR_PHY_ADC_CTL, p2::AR_PHY_ADC_CTL_OFF_PWDADC);
            }
            if adc {
                self.r.quitar(p2::AR_PHY_AGC_CONTROL, r::AR_PHY_AGC_CONTROL_FLTR_CAL);
            }
        }
        self.amplificador(true);
        if let Err(f) = self.cargar_ruido(canal) {
            self.anotar(f.texto);
        }
        self.iniciar_ruido(true);
        Ok(())
    }

    /// Fuga de portadora de AR9285 y AR9271.
    fn fuga_9285(&mut self, canal: CanalAth) -> Result<(), Fallo> {
        self.r.poner(p2::AR_PHY_CL_CAL_CTL, p2::AR_PHY_CL_CAL_ENABLE);
        if !canal.es_40() {
            self.r.poner(p2::AR_PHY_CL_CAL_CTL, p2::AR_PHY_PARALLEL_CAL_ENABLE);
            self.r.poner(p2::AR_PHY_TURBO, p2::AR_PHY_FC_DYN2040_EN);
            self.r.quitar(p2::AR_PHY_AGC_CONTROL, r::AR_PHY_AGC_CONTROL_FLTR_CAL);
            self.r.quitar(p2::AR_PHY_TPCRG1, p2::AR_PHY_TPCRG1_PD_CAL_ENABLE);
            self.calibrar_agc("calibración de fuga de portadora")?;
            self.r.quitar(p2::AR_PHY_TURBO, p2::AR_PHY_FC_DYN2040_EN);
            self.r.quitar(p2::AR_PHY_CL_CAL_CTL, p2::AR_PHY_PARALLEL_CAL_ENABLE);
            self.r.quitar(p2::AR_PHY_CL_CAL_CTL, p2::AR_PHY_CL_CAL_ENABLE);
        }
        self.r.quitar(p2::AR_PHY_ADC_CTL, p2::AR_PHY_ADC_CTL_OFF_PWDADC);
        self.r.poner(p2::AR_PHY_AGC_CONTROL, r::AR_PHY_AGC_CONTROL_FLTR_CAL);
        self.r.poner(p2::AR_PHY_TPCRG1, p2::AR_PHY_TPCRG1_PD_CAL_ENABLE);
        self.calibrar_agc("calibración de desfases")?;
        self.r.poner(p2::AR_PHY_ADC_CTL, p2::AR_PHY_ADC_CTL_OFF_PWDADC);
        self.r.quitar(p2::AR_PHY_CL_CAL_CTL, p2::AR_PHY_CL_CAL_ENABLE);
        self.r.quitar(p2::AR_PHY_AGC_CONTROL, r::AR_PHY_AGC_CONTROL_FLTR_CAL);
        Ok(())
    }

    /// AR9285 1.2: si la corrección de fuga sale a cero en demasiadas
    /// ganancias, se repite con otra corriente en el amplificador.
    fn fuga_con_reintento(&mut self, canal: CanalAth) -> Result<(), Fallo> {
        self.fuga_9285(canal)?;
        let ultima = self.r.campo(p2::AR_PHY_TX_PWRCTRL7, p2::AR_PHY_TX_PWRCTRL_TX_GAIN_TAB_MAX);
        let mut vistas = 0u32;
        for i in 0..=ultima.min(63) {
            let c = self.r.campo(p2::AR_PHY_TX_GAIN_TBL1 + 4 * i, p2::AR_PHY_TX_GAIN_CLC);
            vistas |= 1u32.checked_shl(c).unwrap_or(0);
        }
        let mut ceros = 0;
        for i in 0..vistas.count_ones() {
            let v = self.r.leer(p2::AR_PHY_CLC_TBL1 + 4 * i);
            ceros += u32::from(v & p2::AR_PHY_CLC_I0 == 0) + u32::from(v & p2::AR_PHY_CLC_Q0 == 0);
        }
        if ceros <= 1 {
            return Ok(());
        }
        let antes = self.r.leer(r::AR9285_RF2G5);
        let synth9 = self.r.leer(r::AR_AN_SYNTH9);
        let corriente =
            if synth9 & 0x7 == 1 { r::AR9285_RF2G5_IC50TX_XE_SET } else { r::AR9285_RF2G5_IC50TX_SET };
        self.r.escribir(r::AR9285_RF2G5, antes & r::AR9285_RF2G5_IC50TX | corriente);
        let hecha = self.fuga_9285(canal);
        self.r.escribir(r::AR9285_RF2G5, antes);
        hecha
    }

    /// Calibra el desfase del amplificador de AR9285 y AR9271.
    fn amplificador(&mut self, al_reiniciar: bool) {
        let v = self.v;
        if !v.es_9271() && !(v.es_9285() && v.mac >= super::version::V9285) {
            return;
        }
        if !al_reiniciar && self.calibracion.pa_saltos > 0 {
            self.calibracion.pa_saltos -= 1;
            return;
        }
        let resultado = if v.es_9271() {
            self.amplificador_9271()
        } else {
            // La solución de alta potencia no la necesita.
            if self.eep.datos().ganancia_tx == 1 {
                return;
            }
            self.amplificador_9285()
        };
        let c = &mut self.calibracion;
        if !al_reiniciar && c.pa_previo == resultado {
            if c.pa_tope < 8 {
                c.pa_tope = (c.pa_tope * 2).max(1);
            }
            c.pa_saltos = c.pa_tope;
        } else {
            c.pa_tope = 1;
            c.pa_saltos = 0;
            c.pa_previo = resultado;
        }
    }

    fn amplificador_9285(&mut self) -> u32 {
        const GUARDADOS: [u32; 7] = [0x786c, 0x7854, 0x7820, 0x7824, 0x7868, 0x783c, 0x7838];
        let guardado = GUARDADOS.map(|reg| self.r.leer(reg));
        self.r.quitar(0x7834, 1);
        self.r.poner(0x9808, 1 << 27);
        for (reg, campo, valor) in [
            (r::AR9285_AN_TOP3, r::AR9285_AN_TOP3_PWDDAC, 1),
            (r::AR9285_AN_RXTXBB1, r::AR9285_AN_RXTXBB1_PDRXTXBB1, 1),
            (r::AR9285_AN_RXTXBB1, r::AR9285_AN_RXTXBB1_PDV2I, 1),
            (r::AR9285_AN_RXTXBB1, r::AR9285_AN_RXTXBB1_PDDACIF, 1),
            (r::AR9285_AN_RF2G2, r::AR9285_AN_RF2G2_OFFCAL, 0),
            (r::AR9285_AN_RF2G7, r::AR9285_AN_RF2G7_PWDDB, 0),
            (r::AR9285_AN_RF2G1, r::AR9285_AN_RF2G1_ENPACAL, 0),
            (r::AR9285_AN_RF2G1, r::AR9285_AN_RF2G1_PDPADRV1, 0),
            (r::AR9285_AN_RF2G1, r::AR9285_AN_RF2G1_PDPADRV2, 0),
            (r::AR9285_AN_RF2G1, r::AR9285_AN_RF2G1_PDPAOUT, 0),
            (r::AR9285_AN_RF2G8, r::AR9285_AN_RF2G8_PADRVGN2TAB0, 7),
            (r::AR9285_AN_RF2G7, r::AR9285_AN_RF2G7_PADRVGN2TAB0, 0),
        ] {
            self.r.fijar_campo(reg, campo, valor);
        }
        let ccomp = self.r.campo(r::AR9285_AN_RF2G6, r::AR9285_AN_RF2G6_CCOMP);
        self.r.fijar_campo(r::AR9285_AN_RF2G6, r::AR9285_AN_RF2G6_CCOMP, 0xf);
        self.r.escribir(r::AR9285_AN_TOP2, 0xca03_58a0);
        self.r.pausa_us(30);
        self.r.fijar_campo(r::AR9285_AN_RF2G6, r::AR9285_AN_RF2G6_OFFS, 0);
        self.r.fijar_campo(r::AR9285_AN_RF2G3, r::AR9285_AN_RF2G3_PDVCCOMP, 0);
        // Búsqueda bit a bit del desfase, del más alto al más bajo.
        for i in (1..=6).rev() {
            let bit = 1u32 << (19 + i);
            self.r.poner(0x7834, bit);
            self.r.pausa_us(1);
            let v = self.r.leer(0x7834) & !bit;
            let sobra = self.r.campo(r::AR9285_AN_RF2G9, r::AR9285_AN_RXTXBB1_SPARE9);
            self.r.escribir(0x7834, v | sobra << (19 + i));
        }
        self.r.fijar_campo(r::AR9285_AN_RF2G3, r::AR9285_AN_RF2G3_PDVCCOMP, 1);
        self.r.pausa_us(1);
        let sobra = self.r.campo(r::AR9285_AN_RF2G9, r::AR9285_AN_RXTXBB1_SPARE9);
        self.r.fijar_campo(r::AR9285_AN_RF2G3, r::AR9285_AN_RF2G3_PDVCCOMP, sobra);
        let desfase = self.r.campo(r::AR9285_AN_RF2G6, r::AR9285_AN_RF2G6_OFFS) << 1
            | self.r.campo(r::AR9285_AN_RF2G3, r::AR9285_AN_RF2G3_PDVCCOMP);
        self.r.fijar_campo(r::AR9285_AN_RF2G6, r::AR9285_AN_RF2G6_OFFS, desfase >> 1);
        self.r.fijar_campo(r::AR9285_AN_RF2G3, r::AR9285_AN_RF2G3_PDVCCOMP, desfase & 1);
        self.r.poner(0x7834, 1);
        self.r.quitar(0x9808, 1 << 27);
        for (reg, valor) in GUARDADOS.into_iter().zip(guardado) {
            self.r.escribir(reg, valor);
        }
        self.r.fijar_campo(r::AR9285_AN_RF2G6, r::AR9285_AN_RF2G6_CCOMP, ccomp);
        desfase
    }

    fn amplificador_9271(&mut self) -> u32 {
        let guardados = [
            r::AR9285_AN_TOP3,
            r::AR9285_AN_RXTXBB1,
            r::AR9285_AN_RF2G1,
            r::AR9285_AN_RF2G2,
            r::AR9285_AN_TOP2,
            r::AR9285_AN_RF2G8,
            r::AR9285_AN_RF2G7,
            r::AR9285_AN_RF2G3,
        ];
        let valores = guardados.map(|reg| self.r.leer(reg));
        self.r.quitar(r::AR9285_AN_RF2G6, 1);
        self.r.poner(0x9808, 1 << 27);
        self.r.poner(r::AR9285_AN_TOP3, r::AR9285_AN_TOP3_PWDDAC);
        self.r.poner(
            r::AR9285_AN_RXTXBB1,
            r::AR9285_AN_RXTXBB1_PDRXTXBB1 | r::AR9285_AN_RXTXBB1_PDV2I | r::AR9285_AN_RXTXBB1_PDDACIF,
        );
        self.r.quitar(r::AR9285_AN_RF2G2, r::AR9285_AN_RF2G2_OFFCAL);
        self.r.quitar(r::AR9285_AN_RF2G7, r::AR9285_AN_RF2G7_PWDDB);
        self.r.quitar(
            r::AR9285_AN_RF2G1,
            r::AR9285_AN_RF2G1_ENPACAL
                | r::AR9285_AN_RF2G1_PDPADRV1
                | r::AR9285_AN_RF2G1_PDPADRV2
                | r::AR9285_AN_RF2G1_PDPAOUT,
        );
        self.r.fijar_campo(r::AR9285_AN_RF2G8, r::AR9285_AN_RF2G8_PADRVGN2TAB0, 7);
        self.r.fijar_campo(r::AR9285_AN_RF2G7, r::AR9285_AN_RF2G7_PADRVGN2TAB0, 0);
        self.r.fijar_campo(r::AR9285_AN_RF2G3, r::AR9271_AN_RF2G3_CCOMP, 0xfff);
        self.r.escribir(r::AR9285_AN_TOP2, 0xca03_58a0);
        self.r.pausa_us(30);
        self.r.fijar_campo(r::AR9285_AN_RF2G6, r::AR9271_AN_RF2G6_OFFS, 0);
        let mut ultimo = 0;
        for i in (1..=6).rev() {
            let bit = 1u32 << (20 + i);
            let v = self.r.leer(r::AR9285_AN_RF2G6) | bit;
            self.r.escribir(r::AR9285_AN_RF2G6, v);
            self.r.pausa_us(1);
            let sobra = self.r.campo(r::AR9285_AN_RF2G9, r::AR9285_AN_RXTXBB1_SPARE9);
            ultimo = v & !bit | sobra << (20 + i);
            self.r.escribir(r::AR9285_AN_RF2G6, ultimo);
        }
        self.r.poner(r::AR9285_AN_RF2G6, 1);
        self.r.quitar(0x9808, 1 << 27);
        for (reg, valor) in guardados.into_iter().zip(valores) {
            self.r.escribir(reg, valor);
        }
        ultimo >> 20 & 0x7f
    }

    fn regs_ruido(&self) -> [u32; LECTURAS] {
        if self.v.es_9003() {
            [
                p3::AR_PHY_CCA_0,
                p3::AR_PHY_CCA_1,
                p3::AR_PHY_CCA_2,
                p3::AR_PHY_EXT_CCA,
                p3::AR_PHY_EXT_CCA_1,
                p3::AR_PHY_EXT_CCA_2,
            ]
        } else {
            [
                p2::AR_PHY_CCA,
                p2::AR_PHY_CH1_CCA,
                p2::AR_PHY_CH2_CCA,
                p2::AR_PHY_EXT_CCA,
                p2::AR_PHY_CH1_EXT_CCA,
                p2::AR_PHY_CH2_EXT_CCA,
            ]
        }
    }

    /// Qué lecturas cuentan en el canal.
    fn lecturas_en_uso(&self, canal: CanalAth) -> [bool; LECTURAS] {
        core::array::from_fn(|i| self.caps.rx & (1 << (i % 3)) != 0 && (i < 3 || canal.es_40()))
    }

    /// El ruido por omisión de una cadena: el de fábrica o el habitual.
    fn ruido_de_partida(&self, canal: CanalAth, cadena: usize) -> i16 {
        let fabrica = self.calibracion.ruido_de_fabrica.get(cadena).map_or(0, |v| v.0);
        if self.v.es_9003() && fabrica != 0 { fabrica } else { limites(self, canal.es_5g()).2 }
    }

    fn historia_de(&mut self, canal: CanalAth) -> usize {
        if let Some(i) = self.calibracion.canales.iter().position(|c| c.mhz == canal.mhz) {
            return i;
        }
        let historia = core::array::from_fn(|i| {
            let n = self.ruido_de_partida(canal, i % 3);
            Historia { valores: [n; HISTORIA], indice: 0, sin_llenar: HISTORIA as u8, ruido: n }
        });
        if self.calibracion.canales.len() >= CANALES_GUARDADOS {
            self.calibracion.canales.remove(0);
        }
        self.calibracion.canales.push(Canal { mhz: canal.mhz, historia });
        self.calibracion.canales.len() - 1
    }

    /// Pone en la banda base el ruido de fondo del canal para que calibre los
    /// umbrales con él.
    pub(crate) fn cargar_ruido(&mut self, canal: CanalAth) -> Result<(), Fallo> {
        let agc = self.reg_agc();
        let regs = self.regs_ruido();
        let usadas = self.lecturas_en_uso(canal);
        let h = self.historia_de(canal);
        let previo = self.r.leer(agc);
        for i in 0..LECTURAS {
            if usadas[i] {
                let nf = self.calibracion.canales.get(h).map_or(RUIDO_POR_OMISION, |c| c.historia[i].ruido);
                self.r.cambiar(regs[i], 0x1ff, ((nf as u32) << 1) & 0x1ff);
            }
        }
        if previo & r::AR_PHY_AGC_CONTROL_NF != 0 {
            self.r.quitar(agc, r::AR_PHY_AGC_CONTROL_NF);
        }
        self.r.quitar(agc, r::AR_PHY_AGC_CONTROL_ENABLE_NF);
        self.r.quitar(agc, r::AR_PHY_AGC_CONTROL_NO_UPDATE_NF);
        self.r.poner(agc, r::AR_PHY_AGC_CONTROL_NF);
        let cargado = self.r.esperar("carga del ruido de fondo", agc, r::AR_PHY_AGC_CONTROL_NF, 0, 222_000);
        // Se repone la medida que estuviera pedida.
        if previo & r::AR_PHY_AGC_CONTROL_NF != 0 {
            let de_antes = previo & (r::AR_PHY_AGC_CONTROL_ENABLE_NF | r::AR_PHY_AGC_CONTROL_NO_UPDATE_NF);
            self.r.poner(agc, de_antes);
            self.r.poner(agc, r::AR_PHY_AGC_CONTROL_NF);
        }
        cargado?;
        // Un valor alto para que la siguiente medida no quede limitada.
        for i in 0..LECTURAS {
            if usadas[i] {
                self.r.cambiar(regs[i], 0x1ff, ((-50i32) as u32) << 1 & 0x1ff);
            }
        }
        Ok(())
    }

    /// Pide una medida de ruido de fondo; `actualizar` deja que la banda base
    /// la use sola.
    pub(crate) fn iniciar_ruido(&mut self, actualizar: bool) {
        let agc = self.reg_agc();
        self.r.poner(agc, r::AR_PHY_AGC_CONTROL_ENABLE_NF);
        if actualizar {
            self.r.quitar(agc, r::AR_PHY_AGC_CONTROL_NO_UPDATE_NF);
        } else {
            self.r.poner(agc, r::AR_PHY_AGC_CONTROL_NO_UPDATE_NF);
        }
        self.r.poner(agc, r::AR_PHY_AGC_CONTROL_NF);
    }

    fn ruido_medido(&mut self, canal: CanalAth) -> [i16; LECTURAS] {
        let regs = self.regs_ruido();
        let usadas = self.lecturas_en_uso(canal);
        let mut nf = [0i16; LECTURAS];
        for i in 0..LECTURAS {
            if !usadas[i] {
                continue;
            }
            let ext = i >= 3;
            let campo = if self.v.es_9003() {
                if ext { 0x01ff_0000 } else { 0x1ff0_0000 }
            } else if self.v.desde_9280() {
                [
                    p2::AR9280_PHY_MINCCA_PWR,
                    p2::AR9280_PHY_CH1_MINCCA_PWR,
                    0,
                    p2::AR9280_PHY_EXT_MINCCA_PWR,
                    p2::AR9280_PHY_CH1_EXT_MINCCA_PWR,
                    0,
                ][i]
            } else {
                [
                    p2::AR_PHY_MINCCA_PWR,
                    p2::AR_PHY_CH1_MINCCA_PWR,
                    p2::AR_PHY_CH2_MINCCA_PWR,
                    p2::AR_PHY_EXT_MINCCA_PWR,
                    p2::AR_PHY_CH1_EXT_MINCCA_PWR,
                    p2::AR_PHY_CH2_EXT_MINCCA_PWR,
                ][i]
            };
            if campo != 0 {
                nf[i] = con_signo_9(self.r.campo(regs[i], campo));
            }
        }
        nf
    }

    /// Recoge la medida de ruido pedida, si ya terminó.
    pub(crate) fn leer_ruido(&mut self) -> bool {
        let Some(canal) = self.canal else { return false };
        let agc = self.reg_agc();
        if self.r.leer(agc) & r::AR_PHY_AGC_CONTROL_NF != 0 {
            return false;
        }
        let mut nf = self.ruido_medido(canal);
        let (max, min, habitual) = limites(self, canal.es_5g());
        for v in &mut nf {
            if *v == 0 {
                continue;
            }
            if *v > max {
                *v = max;
            } else if *v < min {
                *v = habitual;
            }
        }
        let usadas = self.lecturas_en_uso(canal);
        let h = self.historia_de(canal);
        let mut principal = 0;
        if let Some(c) = self.calibracion.canales.get_mut(h) {
            for i in 0..LECTURAS {
                if !usadas[i] {
                    continue;
                }
                let h = &mut c.historia[i];
                h.valores[h.indice % HISTORIA] = nf[i];
                h.indice = (h.indice + 1) % HISTORIA;
                if h.sin_llenar > 0 {
                    h.sin_llenar -= 1;
                    h.ruido = nf[i];
                } else {
                    h.ruido = mediana(h.valores);
                }
                h.ruido = h.ruido.min(max);
            }
            principal = c.historia.iter().zip(usadas).find(|(_, u)| *u).map_or(0, |(h, _)| h.ruido);
        }
        let partida = self.ruido_de_partida(canal, 0);
        let sobra = if principal == 0 { 0 } else { (principal - 6 - partida).max(0) };
        self.calibracion.ruido = RUIDO_POR_OMISION + sobra;
        true
    }

    /// Ruido de fondo del canal en dBm: con él se pasa de RSSI a señal.
    pub fn ruido(&self) -> i8 {
        let n = if self.calibracion.ruido == 0 { RUIDO_POR_OMISION } else { self.calibracion.ruido };
        n.clamp(-128, 0) as i8
    }

    fn pedir_medida(&mut self, medida: Medida) {
        // Muestras de 2^(cuenta+1) puntos.
        let cuenta = if self.v.es_9003() || self.v.desde_9280() { 10 } else { 2 };
        if self.v.es_9003() {
            self.r.fijar_campo(p3::AR_PHY_TIMING4, p3::AR_PHY_TIMING4_IQCAL_LOG_COUNT_MAX, cuenta);
            self.r.escribir(p3::AR_PHY_CALMODE, p3::AR_PHY_CALMODE_IQ);
            self.r.poner(p3::AR_PHY_TIMING4, p3::AR_PHY_TIMING4_DO_CAL);
            return;
        }
        let modo = match medida {
            Medida::Iq => p2::AR_PHY_CALMODE_IQ,
            Medida::Ganancia => p2::AR_PHY_CALMODE_ADC_GAIN,
            Medida::Continua => p2::AR_PHY_CALMODE_ADC_DC_PER,
        };
        self.r.fijar_campo(p2::AR_PHY_TIMING_CTRL4, p2::AR_PHY_TIMING_CTRL4_IQCAL_LOG_COUNT_MAX, cuenta);
        self.r.escribir(p2::AR_PHY_CALMODE, modo);
        self.r.poner(p2::AR_PHY_TIMING_CTRL4, p2::AR_PHY_TIMING_CTRL4_DO_CAL);
    }

    fn midiendo(&mut self) -> bool {
        if self.v.es_9003() {
            self.r.leer(p3::AR_PHY_TIMING4) & p3::AR_PHY_TIMING4_DO_CAL != 0
        } else {
            self.r.leer(p2::AR_PHY_TIMING_CTRL4) & p2::AR_PHY_TIMING_CTRL4_DO_CAL != 0
        }
    }

    fn recoger_medida(&mut self) {
        let base = if self.v.es_9003() {
            [p3::AR_PHY_CAL_MEAS_0, p3::AR_PHY_CAL_MEAS_1, p3::AR_PHY_CAL_MEAS_2, p3::AR_PHY_CAL_MEAS_3]
        } else {
            [p2::AR_PHY_CAL_MEAS_0, p2::AR_PHY_CAL_MEAS_1, p2::AR_PHY_CAL_MEAS_2, p2::AR_PHY_CAL_MEAS_3]
        };
        for cadena in 0..3u32 {
            for (j, reg) in base.into_iter().enumerate() {
                let v = self.r.leer(reg + 0x1000 * cadena);
                let suma = &mut self.calibracion.repetida.suma[cadena as usize][j];
                *suma = suma.wrapping_add(v);
            }
        }
    }

    fn aplicar_medida(&mut self, medida: Medida) {
        let cadenas = self.caps.rx.count_ones().min(3);
        let suma = self.calibracion.repetida.suma;
        match medida {
            Medida::Iq if self.v.es_9003() => self.corregir_iq_9003(&suma, cadenas),
            Medida::Iq => self.corregir_iq_9002(&suma, cadenas),
            Medida::Ganancia => {
                for i in 0..cadenas {
                    let [i_impar, i_par, q_impar, q_par] = suma[i as usize];
                    if i_impar == 0 || q_par == 0 {
                        continue;
                    }
                    let gi = (i_par.wrapping_mul(32) / i_impar) & 0x3f;
                    let gq = (q_impar.wrapping_mul(32) / q_par) & 0x3f;
                    let reg = p2::AR_PHY_NEW_ADC_DC_GAIN_CORR + 0x1000 * i;
                    self.r.cambiar(reg, 0xfff, gq | gi << 6);
                }
                self.r.poner(p2::AR_PHY_NEW_ADC_DC_GAIN_CORR, p2::AR_PHY_NEW_ADC_GAIN_CORR_ENABLE);
            }
            Medida::Continua => {
                // 2^(cuenta+5) muestras por medida.
                let muestras: u32 = if self.v.desde_9280() { 1 << 15 } else { (1 << 7) * 64 };
                for i in 0..cadenas {
                    let [i_impar, i_par, q_impar, q_par] = suma[i as usize];
                    let di = (i_par.wrapping_sub(i_impar).wrapping_mul(2) / muestras) & 0x1ff;
                    let dq = (q_impar.wrapping_sub(q_par).wrapping_mul(2) / muestras) & 0x1ff;
                    let reg = p2::AR_PHY_NEW_ADC_DC_GAIN_CORR + 0x1000 * i;
                    self.r.cambiar(reg, !0xc000_0fff, dq << 12 | di << 21);
                }
                self.r.poner(p2::AR_PHY_NEW_ADC_DC_GAIN_CORR, p2::AR_PHY_NEW_ADC_DC_OFFSET_CORR_ENABLE);
            }
        }
    }

    fn corregir_iq_9002(&mut self, suma: &[[u32; 4]; 3], cadenas: u32) {
        for i in 0..cadenas {
            let [pi, pq, corr, _] = suma[i as usize];
            let negativa = corr > 0x8000_0000;
            let corr = if negativa { corr.wrapping_neg() } else { corr };
            let di = (pi / 2 + pq / 2) / 128;
            let dq = pq / 64;
            if pq == 0 || di == 0 || dq == 0 {
                continue;
            }
            let mut ci = (corr / di) & 0x3f;
            let cq = ((pi / dq) as i32 - 64).clamp(-16, 15);
            if !negativa {
                ci = 0x40 - ci;
            }
            let reg = p2::AR_PHY_TIMING_CTRL4 + 0x1000 * i;
            self.r.fijar_campo(reg, p2::AR_PHY_TIMING_CTRL4_IQCORR_Q_I_COFF, ci);
            self.r.fijar_campo(reg, p2::AR_PHY_TIMING_CTRL4_IQCORR_Q_Q_COFF, cq as u32);
        }
        self.r.poner(p2::AR_PHY_TIMING_CTRL4, p2::AR_PHY_TIMING_CTRL4_IQCORR_ENABLE);
    }

    fn corregir_iq_9003(&mut self, suma: &[[u32; 4]; 3], cadenas: u32) {
        let regs = [p3::AR_PHY_RX_IQCAL_CORR_B0, p3::AR_PHY_RX_IQCAL_CORR_B1, p3::AR_PHY_RX_IQCAL_CORR_B2];
        for (i, reg) in regs.into_iter().enumerate().take(cadenas as usize) {
            let [pi, pq, corr, _] = suma[i];
            let negativa = corr > 0x8000_0000;
            let corr = if negativa { corr.wrapping_neg() } else { corr };
            let di = (pi / 2 + pq / 2) / 256;
            let dq = pq / 64;
            if di == 0 || dq == 0 {
                continue;
            }
            let mut ci = ((corr / di) as i32).clamp(-63, 63);
            if !negativa {
                ci = -ci;
            }
            let cq = ((pi / dq) as i32 - 64).clamp(-63, 63);
            // AR9565: un coeficiente en el tope es una medida mala.
            if self.v.es_9565() && (ci.abs() == 63 || cq.abs() == 63) {
                return;
            }
            self.r.fijar_campo(reg, p3::AR_PHY_RX_IQCAL_CORR_IQCORR_Q_I_COFF, ci as u32 & 0x7f);
            self.r.fijar_campo(reg, p3::AR_PHY_RX_IQCAL_CORR_IQCORR_Q_Q_COFF, cq as u32 & 0x7f);
        }
        self.r.poner(p3::AR_PHY_RX_IQCAL_CORR_B0, p3::AR_PHY_RX_IQCAL_CORR_IQCORR_ENABLE);
    }

    /// Un paso de la medida repetida en curso.
    fn avanzar_medidas(&mut self, ahora: u64) {
        let Some((medida, desde)) = self.calibracion.repetida.en_curso else {
            let Some(siguiente) = self.calibracion.repetida.pendientes.pop() else {
                self.calibracion.hechas = true;
                return;
            };
            let rep = &mut self.calibracion.repetida;
            rep.en_curso = Some((siguiente, ahora));
            rep.muestras = 0;
            rep.suma = [[0; 4]; 3];
            self.pedir_medida(siguiente);
            return;
        };
        if self.midiendo() {
            if ahora.saturating_sub(desde) > PLAZO_MEDIDA_MS {
                self.anotar(format!("una calibración no terminó en {} ms: se repetirá", PLAZO_MEDIDA_MS));
                self.calibracion.repetida.en_curso = None;
            }
            return;
        }
        self.recoger_medida();
        self.calibracion.repetida.muestras += 1;
        // AR9160 promedia 64 medidas cortas; los demás, una larga.
        let muestras = if self.v.es_9003() || self.v.desde_9280() { 1 } else { 64 };
        if self.calibracion.repetida.muestras >= muestras {
            self.aplicar_medida(medida);
            self.calibracion.repetida.en_curso = None;
        } else {
            self.pedir_medida(medida);
        }
    }

    /// El trabajo periódico de calibración. Se llama a menudo (cada 100 ms o
    /// menos); decide solo cuándo toca cada cosa. Un error pide reiniciar.
    pub fn mantener(&mut self) -> Result<(), Fallo> {
        let Some(canal) = self.canal else { return Ok(()) };
        let ahora = self.ahora_ms();
        let corta = if self.modo == ModoMac::PuntoAcceso { CORTA_AP_MS } else { CORTA_MS };
        let larga = ahora.saturating_sub(self.calibracion.larga_ms) >= LARGA_MS;
        let agc = self.reg_agc();
        let ocupado = self.r.leer(agc) & r::AR_PHY_AGC_CONTROL_NF != 0;
        if !ocupado && ahora.saturating_sub(self.calibracion.corta_ms) >= corta && !self.calibracion.hechas {
            self.calibracion.corta_ms = ahora;
            self.avanzar_medidas(ahora);
        }
        if larga {
            self.calibracion.larga_ms = ahora;
            if self.leer_ruido() {
                self.cargar_ruido(canal)?;
                self.iniciar_ruido(false);
            }
            if !self.v.es_9003() {
                self.amplificador(false);
                self.compensar_temperatura();
            }
        }
        self.ani_vigilar(ahora);
        // Cada 20 minutos las medidas dejan de valer.
        if self.calibracion.hechas && ahora.saturating_sub(self.calibracion.validas_ms) >= DE_NUEVO_MS {
            self.calibracion.validas_ms = ahora;
            self.calibracion.hechas = false;
            let mut medidas = Vec::new();
            if self.v.es_9003() {
                medidas.push(Medida::Iq);
            } else if self.v.mac >= super::version::V9160 {
                medidas.push(Medida::Iq);
                if canal.es_40() {
                    medidas.push(Medida::Continua);
                    if !self.v.es_9287() {
                        medidas.push(Medida::Ganancia);
                    }
                }
            }
            self.calibracion.repetida.pendientes = medidas;
        }
        self.r.comprobar()
    }
}
