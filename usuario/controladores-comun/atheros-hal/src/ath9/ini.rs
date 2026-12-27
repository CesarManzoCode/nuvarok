//! Las tablas iniciales: cuáles son las de cada chip y cómo se escriben.

use controlador::Fallo;

use super::regs::{p2, r};
use super::{Ath9, Version, eeprom};
use crate::canal::CanalAth;
use crate::tablas::{Tabla, ar9002 as t2, ar9003 as t3};

const NADA: Tabla = Tabla::VACIA;

#[derive(Clone, Copy)]
pub(crate) struct Seleccion {
    // AR5008 a AR9002.
    modos: Tabla,
    comun: Tabla,
    addac: Tabla,
    rfgain: Tabla,
    pub(crate) banco6: Tabla,
    cck_japon: Tabla,
    cck_normal: Tabla,
    // AR9003: MAC, banda base, radio y SoC, en el orden en que se escriben.
    previas: [Tabla; 4],
    nucleo: [Tabla; 4],
    posteriores: [Tabla; 4],
    radio_antenas: Tabla,
    // Todas.
    rx: Tabla,
    tx: Tabla,
    rapido: Tabla,
    pub(crate) pcie: Tabla,
}

const VACIA: Seleccion = Seleccion {
    modos: NADA,
    comun: NADA,
    addac: NADA,
    rfgain: NADA,
    banco6: NADA,
    cck_japon: NADA,
    cck_normal: NADA,
    previas: [NADA; 4],
    nucleo: [NADA; 4],
    posteriores: [NADA; 4],
    radio_antenas: NADA,
    rx: NADA,
    tx: NADA,
    rapido: NADA,
    pcie: NADA,
};

impl Seleccion {
    /// Lo que solo depende del chip. Las ganancias se eligen tras leer la EEPROM.
    pub(crate) fn de(v: &Version) -> Seleccion {
        if v.es_9003() { Seleccion::ar9003(v) } else { Seleccion::ar9002(v) }
    }

    fn ar9002(v: &Version) -> Seleccion {
        let mut s = VACIA;
        if v.es_9271() {
            s.modos = t2::AR9271MODES_9271;
            s.comun = t2::AR9271COMMON_9271;
            return s;
        }
        s.pcie = t2::AR9280PCIEPHY_CLKREQ_ALWAYS_ON_L1_9280;
        if v.es_9287() {
            s.modos = t2::AR9287MODES_9287_1_1;
            s.comun = t2::AR9287COMMON_9287_1_1;
            s.rx = t2::AR9287MODES_RX_GAIN_9287_1_1;
            s.tx = t2::AR9287MODES_TX_GAIN_9287_1_1;
            s.cck_normal = t2::AR9287COMMON_NORMAL_CCK_FIR_COEFF_9287_1_1;
            s.cck_japon = t2::AR9287COMMON_JAPAN_2484_CCK_FIR_COEFF_9287_1_1;
        } else if v.es_9285() {
            s.modos = t2::AR9285MODES_9285_1_2;
            s.comun = t2::AR9285COMMON_9285_1_2;
        } else if v.es_9280() {
            s.modos = t2::AR9280MODES_9280_2;
            s.comun = t2::AR9280COMMON_9280_2;
            s.rapido = t2::AR9280MODES_FAST_CLOCK_9280_2;
        } else if v.es_9160() {
            s.modos = t2::AR5416MODES_9160;
            s.comun = t2::AR5416COMMON_9160;
            s.addac = if v.rev == 1 { t2::AR5416ADDAC_9160_1_1 } else { t2::AR5416ADDAC_9160 };
            s.rfgain = t2::AR5416BB_RFGAIN;
            s.banco6 = t2::AR5416BANK6TPC_9100;
        } else {
            s.modos = t2::AR5416MODES;
            s.comun = t2::AR5416COMMON;
            s.addac = t2::AR5416ADDAC;
            s.rfgain = t2::AR5416BB_RFGAIN;
            s.banco6 = t2::AR5416BANK6TPC;
        }
        s
    }

    fn ar9003(v: &Version) -> Seleccion {
        let mut s = VACIA;
        if v.es_9485() {
            s.previas = [t3::AR9485_1_1_SOC_PREAMBLE, NADA, t3::AR9485_1_1, NADA];
            s.nucleo = [NADA, t3::AR9485_1_1_MAC_CORE, t3::AR9485_1_1_BASEBAND_CORE, t3::AR9485_1_1_RADIO_CORE];
            s.posteriores =
                [NADA, t3::AR9485_1_1_MAC_POSTAMBLE, t3::AR9485_1_1_BASEBAND_POSTAMBLE, t3::AR9485_1_1_RADIO_POSTAMBLE];
            s.cck_japon = t3::AR9485_1_1_BASEBAND_CORE_TXFIR_COEFF_JAPAN_2484;
            s.pcie = t3::AR9485_1_1_PCIE_PHY_CLKREQ_DISABLE_L1;
        } else if v.es_9462() && v.rev >= 3 {
            s.previas = [t3::AR9462_2P1_SOC_PREAMBLE, NADA, NADA, NADA];
            s.nucleo = [NADA, t3::AR9462_2P1_MAC_CORE, t3::AR9462_2P1_BASEBAND_CORE, t3::AR9462_2P1_RADIO_CORE];
            s.posteriores = [
                t3::AR9462_2P1_SOC_POSTAMBLE,
                t3::AR9462_2P1_MAC_POSTAMBLE,
                t3::AR9462_2P1_BASEBAND_POSTAMBLE,
                t3::AR9462_2P1_RADIO_POSTAMBLE,
            ];
            s.radio_antenas = t3::AR9462_2P1_RADIO_POSTAMBLE_SYS2ANT;
            s.rapido = t3::AR9462_2P1_MODES_FAST_CLOCK;
            s.cck_japon = t3::AR9462_2P1_BASEBAND_CORE_TXFIR_COEFF_JAPAN_2484;
            s.pcie = t3::AR9462_2P1_PCIEPHY_CLKREQ_DISABLE_L1;
        } else if v.es_9462() {
            s.previas = [t3::AR9462_2P0_SOC_PREAMBLE, NADA, NADA, NADA];
            s.nucleo = [NADA, t3::AR9462_2P0_MAC_CORE, t3::AR9462_2P0_BASEBAND_CORE, t3::AR9462_2P0_RADIO_CORE];
            s.posteriores = [
                t3::AR9462_2P0_SOC_POSTAMBLE,
                t3::AR9462_2P0_MAC_POSTAMBLE,
                t3::AR9462_2P0_BASEBAND_POSTAMBLE,
                t3::AR9462_2P0_RADIO_POSTAMBLE,
            ];
            s.radio_antenas = t3::AR9462_2P0_RADIO_POSTAMBLE_SYS2ANT;
            s.rapido = t3::AR9462_2P0_MODES_FAST_CLOCK;
            s.cck_japon = t3::AR9462_2P0_BASEBAND_CORE_TXFIR_COEFF_JAPAN_2484;
            s.pcie = t3::AR9462_2P0_PCIEPHY_CLKREQ_DISABLE_L1;
        } else if v.es_9580() {
            s.previas = [t3::AR9580_1P0_SOC_PREAMBLE, NADA, NADA, NADA];
            s.nucleo = [NADA, t3::AR9580_1P0_MAC_CORE, t3::AR9580_1P0_BASEBAND_CORE, t3::AR9580_1P0_RADIO_CORE];
            s.posteriores = [
                t3::AR9580_1P0_SOC_POSTAMBLE,
                t3::AR9580_1P0_MAC_POSTAMBLE,
                t3::AR9580_1P0_BASEBAND_POSTAMBLE,
                t3::AR9580_1P0_RADIO_POSTAMBLE,
            ];
            s.rapido = t3::AR9580_1P0_MODES_FAST_CLOCK;
            s.cck_japon = t3::AR9580_1P0_BASEBAND_CORE_TXFIR_COEFF_JAPAN_2484;
        } else if v.es_9565() && v.rev >= 2 {
            s.previas = [t3::AR9565_1P1_SOC_PREAMBLE, NADA, NADA, NADA];
            s.nucleo = [NADA, t3::AR9565_1P1_MAC_CORE, t3::AR9565_1P1_BASEBAND_CORE, t3::AR9565_1P1_RADIO_CORE];
            s.posteriores = [
                t3::AR9565_1P1_SOC_POSTAMBLE,
                t3::AR9565_1P1_MAC_POSTAMBLE,
                t3::AR9565_1P1_BASEBAND_POSTAMBLE,
                t3::AR9565_1P1_RADIO_POSTAMBLE,
            ];
            s.rapido = t3::AR9565_1P1_MODES_FAST_CLOCK;
            s.cck_japon = t3::AR9565_1P1_BASEBAND_CORE_TXFIR_COEFF_JAPAN_2484;
            s.pcie = t3::AR9565_1P1_PCIEPHY_CLKREQ_DISABLE_L1;
        } else if v.es_9565() {
            s.previas = [t3::AR9565_1P0_SOC_PREAMBLE, NADA, NADA, NADA];
            s.nucleo = [NADA, t3::AR9565_1P0_MAC_CORE, t3::AR9565_1P0_BASEBAND_CORE, t3::AR9565_1P0_RADIO_CORE];
            s.posteriores = [
                t3::AR9565_1P0_SOC_POSTAMBLE,
                t3::AR9565_1P0_MAC_POSTAMBLE,
                t3::AR9565_1P0_BASEBAND_POSTAMBLE,
                t3::AR9565_1P0_RADIO_POSTAMBLE,
            ];
            s.rapido = t3::AR9565_1P0_MODES_FAST_CLOCK;
            s.cck_japon = t3::AR9565_1P0_BASEBAND_CORE_TXFIR_COEFF_JAPAN_2484;
            s.pcie = t3::AR9565_1P0_PCIEPHY_CLKREQ_DISABLE_L1;
        } else {
            s.previas = [t3::AR9300_2P2_SOC_PREAMBLE, NADA, NADA, NADA];
            s.nucleo = [NADA, t3::AR9300_2P2_MAC_CORE, t3::AR9300_2P2_BASEBAND_CORE, t3::AR9300_2P2_RADIO_CORE];
            s.posteriores = [
                t3::AR9300_2P2_SOC_POSTAMBLE,
                t3::AR9300_2P2_MAC_POSTAMBLE,
                t3::AR9300_2P2_BASEBAND_POSTAMBLE,
                t3::AR9300_2P2_RADIO_POSTAMBLE,
            ];
            s.rapido = t3::AR9300MODES_FAST_CLOCK_2P2;
            s.cck_japon = t3::AR9300_2P2_BASEBAND_CORE_TXFIR_COEFF_JAPAN_2484;
            s.pcie = t3::AR9300PCIEPHY_PLL_ON_CLKREQ_DISABLE_L1_2P2;
        }
        s
    }

    /// Las tablas de ganancia que pide la EEPROM.
    pub(crate) fn elegir_ganancias(&mut self, v: &Version, d: &eeprom::Datos, synth9: u32) {
        if v.es_9003() {
            self.tx = ganancia_tx_9003(v, d.ganancia_tx);
            self.rx = ganancia_rx_9003(v, d.ganancia_rx);
        } else if v.es_9271() {
            self.tx = if d.ganancia_tx == 1 {
                t2::AR9271MODES_HIGH_POWER_TX_GAIN_9271
            } else {
                t2::AR9271MODES_NORMAL_POWER_TX_GAIN_9271
            };
        } else if v.es_9280() {
            self.rx = match d.ganancia_rx {
                0 => t2::AR9280MODES_BACKOFF_23DB_RXGAIN_9280_2,
                1 => t2::AR9280MODES_BACKOFF_13DB_RXGAIN_9280_2,
                _ => t2::AR9280MODES_ORIGINAL_RXGAIN_9280_2,
            };
            self.tx = if d.ganancia_tx == 1 {
                t2::AR9280MODES_HIGH_POWER_TX_GAIN_9280_2
            } else {
                t2::AR9280MODES_ORIGINAL_TX_GAIN_9280_2
            };
        } else if v.es_9285() {
            // El AR9285E 2.0 (XE2.0) lo dice el registro AN_SYNTH9.
            let xe = synth9 & 0x7 == 1;
            self.tx = match (d.ganancia_tx == 1, xe) {
                (true, true) => t2::AR9285MODES_XE2_0_HIGH_POWER,
                (true, false) => t2::AR9285MODES_HIGH_POWER_TX_GAIN_9285_1_2,
                (false, true) => t2::AR9285MODES_XE2_0_NORMAL_POWER,
                (false, false) => t2::AR9285MODES_ORIGINAL_TX_GAIN_9285_1_2,
            };
        }
    }
}

fn ganancia_tx_9003(v: &Version, tipo: u8) -> Tabla {
    let [baja, alta, poca, maxima, mixta] = if v.es_9485() {
        [
            t3::AR9485_MODES_LOWEST_OB_DB_TX_GAIN_1_1,
            t3::AR9485MODES_HIGH_OB_DB_TX_GAIN_1_1,
            t3::AR9485MODES_LOW_OB_DB_TX_GAIN_1_1,
            t3::AR9485MODES_HIGH_POWER_TX_GAIN_1_1,
            NADA,
        ]
    } else if v.es_9580() {
        [
            t3::AR9580_1P0_LOWEST_OB_DB_TX_GAIN_TABLE,
            t3::AR9580_1P0_HIGH_OB_DB_TX_GAIN_TABLE,
            t3::AR9580_1P0_LOW_OB_DB_TX_GAIN_TABLE,
            t3::AR9580_1P0_HIGH_POWER_TX_GAIN_TABLE,
            t3::AR9580_1P0_MIXED_OB_DB_TX_GAIN_TABLE,
        ]
    } else if v.es_9462() && v.rev >= 3 {
        [
            t3::AR9462_2P1_MODES_LOW_OB_DB_TX_GAIN,
            t3::AR9462_2P1_MODES_HIGH_OB_DB_TX_GAIN,
            NADA,
            NADA,
            t3::AR9462_2P1_MODES_MIX_OB_DB_TX_GAIN,
        ]
    } else if v.es_9462() {
        [
            t3::AR9462_2P0_MODES_LOW_OB_DB_TX_GAIN,
            t3::AR9462_2P0_MODES_HIGH_OB_DB_TX_GAIN,
            NADA,
            NADA,
            t3::AR9462_2P0_MODES_MIX_OB_DB_TX_GAIN,
        ]
    } else if v.es_9565() && v.rev >= 2 {
        [
            t3::AR9565_1P1_MODES_LOWEST_OB_DB_TX_GAIN_TABLE,
            t3::AR9565_1P1_MODES_HIGH_OB_DB_TX_GAIN_TABLE,
            t3::AR9565_1P1_MODES_LOW_OB_DB_TX_GAIN_TABLE,
            t3::AR9565_1P1_MODES_HIGH_POWER_TX_GAIN_TABLE,
            NADA,
        ]
    } else if v.es_9565() {
        [
            t3::AR9565_1P0_MODES_LOWEST_OB_DB_TX_GAIN_TABLE,
            t3::AR9565_1P0_MODES_HIGH_OB_DB_TX_GAIN_TABLE,
            t3::AR9565_1P0_MODES_LOW_OB_DB_TX_GAIN_TABLE,
            t3::AR9565_1P0_MODES_HIGH_POWER_TX_GAIN_TABLE,
            NADA,
        ]
    } else {
        [
            t3::AR9300MODES_LOWEST_OB_DB_TX_GAIN_TABLE_2P2,
            t3::AR9300MODES_HIGH_OB_DB_TX_GAIN_TABLE_2P2,
            t3::AR9300MODES_LOW_OB_DB_TX_GAIN_TABLE_2P2,
            t3::AR9300MODES_HIGH_POWER_TX_GAIN_TABLE_2P2,
            t3::AR9300MODES_MIXED_OB_DB_TX_GAIN_TABLE_2P2,
        ]
    };
    let elegida = match tipo {
        1 => alta,
        2 => poca,
        3 => maxima,
        4 => mixta,
        _ => baja,
    };
    if elegida.vacia() { baja } else { elegida }
}

fn ganancia_rx_9003(v: &Version, tipo: u8) -> Tabla {
    let (comun, sin_xlna) = if v.es_9485() {
        (t3::AR9485_COMMON_RX_GAIN_1_1, t3::AR9485COMMON_WO_XLNA_RX_GAIN_1_1)
    } else if v.es_9580() {
        (t3::AR9580_1P0_RX_GAIN_TABLE, t3::AR9580_1P0_WO_XLNA_RX_GAIN_TABLE)
    } else if v.es_9462() && v.rev >= 3 {
        (t3::AR9462_2P1_COMMON_RX_GAIN, t3::AR9462_2P1_COMMON_WO_XLNA_RX_GAIN)
    } else if v.es_9462() {
        (t3::AR9462_2P0_COMMON_RX_GAIN, t3::AR9462_2P0_COMMON_WO_XLNA_RX_GAIN)
    } else if v.es_9565() && v.rev >= 2 {
        (t3::AR9565_1P1_COMMON_RX_GAIN_TABLE, t3::AR9565_1P1_COMMON_WO_XLNA_RX_GAIN_TABLE)
    } else if v.es_9565() {
        (t3::AR9565_1P0_COMMON_RX_GAIN_TABLE, t3::AR9565_1P0_COMMON_WO_XLNA_RX_GAIN_TABLE)
    } else {
        (t3::AR9300COMMON_RX_GAIN_TABLE_2P2, t3::AR9300COMMON_WO_XLNA_RX_GAIN_TABLE_2P2)
    };
    if tipo == 1 { sin_xlna } else { comun }
}

impl Ath9 {
    /// Escribe una tabla. En PCI las escrituras al bloque analógico (0x7800 a
    /// 0x789f) de AR9280-9287 necesitan 100 us entre sí.
    fn escribir_tabla(&mut self, t: Tabla, columna: usize) {
        let analogico = !self.usb && !self.v.es_9003();
        self.r.agrupar();
        for fila in t.recorrer() {
            self.r.escribir(fila.reg, fila.col(columna));
            if analogico && (0x7800..0x78a0).contains(&fila.reg) {
                self.r.pausa_us(100);
            }
        }
        self.r.soltar();
    }

    /// Todo lo que va del reinicio a la sintonía: tablas, modo de 20/40,
    /// cadenas, potencia y bancos de la radio externa.
    pub(crate) fn poner_tablas(&mut self, canal: CanalAth) -> Result<(), Fallo> {
        if self.v.es_9003() { self.poner_tablas_9003(canal) } else { self.poner_tablas_9002(canal) }
    }

    /// La columna de las tablas de modos: 1 y 2 son 5 GHz (20 y 40), 3 y 4 son
    /// 2,4 GHz (40 y 20).
    fn columna_de_modo(canal: CanalAth) -> usize {
        match (canal.es_5g(), canal.es_40()) {
            (true, false) => 1,
            (true, true) => 2,
            (false, true) => 3,
            (false, false) => 4,
        }
    }

    fn poner_tablas_9002(&mut self, canal: CanalAth) -> Result<(), Fallo> {
        let v = self.v;
        let modo = Self::columna_de_modo(canal);
        let frecuencia = if canal.es_5g() { 1 } else { 2 };
        let s = self.ini;
        self.r.escribir(p2::AR_PHY_BASE, 0x7);
        if !s.addac.vacia() {
            self.r.escribir(p2::AR_PHY_ADC_SERIAL_CTL, p2::AR_PHY_SEL_EXTERNAL_RADIO);
            self.ajustar_addac(canal);
            self.escribir_addac(s.addac);
            self.r.escribir(p2::AR_PHY_ADC_SERIAL_CTL, p2::AR_PHY_SEL_INTERNAL_ADDAC);
        }
        // En los AR9280 PCI con EEPROM reciente hay que quitar un bit de AN_TOP2.
        let arreglo_top2 = self.devid == 0x0029 && self.eep.datos().revision > 0x0a && !self.eep.datos().reloj_pwd;
        let analogico = !self.usb;
        self.r.agrupar();
        for fila in s.modos.recorrer() {
            let mut valor = fila.col(modo);
            if arreglo_top2 && fila.reg == r::AR_AN_TOP2 {
                valor &= !r::AR_AN_TOP2_PWDCLKIND;
            }
            self.r.escribir(fila.reg, valor);
            if analogico && (0x7800..0x78a0).contains(&fila.reg) {
                self.r.pausa_us(100);
            }
        }
        self.r.soltar();
        self.escribir_tabla(s.rx, modo);
        self.escribir_tabla(s.tx, modo);
        if v.es_9271() && v.rev == 0 {
            self.r.poner(p2::AR_PHY_SPECTRAL_SCAN, p2::AR_PHY_SPECTRAL_SCAN_ENA);
            self.r.fijar_campo(p2::AR_PHY_RF_CTL3, p2::AR_PHY_TX_END_TO_ADC_ON, 0xa);
        }
        self.escribir_tabla(s.comun, 1);
        self.escribir_tabla(s.rfgain, frecuencia);
        if self.reloj_rapido_en(canal) {
            self.escribir_tabla(s.rapido, modo);
        }
        if canal.mhz == 2484 {
            self.escribir_tabla(s.cck_japon, 1);
        } else {
            self.escribir_tabla(s.cck_normal, 1);
        }
        self.pisar_tablas_9002();
        self.poner_ancho_9002(canal);
        self.poner_cadenas_9002();
        self.preparar_lazo_abierto();
        self.poner_potencia(canal)?;
        self.poner_bancos(canal, modo);
        self.r.comprobar()
    }

    /// El `addac` de AR5416 anterior a 2.2 lleva el divisor de reloj a cero.
    fn escribir_addac(&mut self, t: Tabla) {
        let sin_divisor = !self.v.desde_5416_22();
        for (n, fila) in t.recorrer().enumerate() {
            let mut valor = fila.col(1);
            if sin_divisor && n == 31 {
                valor = 0;
            }
            if let Some((fila_xpa, bits)) = self.calibracion.sesgo_addac
                && n == fila_xpa
            {
                valor = valor & !bits.0 | bits.1;
            }
            self.r.escribir(fila.reg, valor);
        }
    }

    fn pisar_tablas_9002(&mut self) {
        let v = self.v;
        // La recepción queda parada hasta que el reinicio termine.
        self.r.poner(r::AR_DIAG_SW, r::AR_DIAG_RX_DIS | r::AR_DIAG_RX_ABORT);
        if v.desde_9280() {
            let mut m = self.r.leer(r::AR_PCU_MISC_MODE2) & !r::AR_ADHOC_MCAST_KEYID_ENABLE;
            if !v.es_9271() {
                m &= !r::AR_PCU_MISC_MODE2_HWWAR1;
            }
            if v.es_9287() {
                m &= !r::AR_PCU_MISC_MODE2_HWWAR2;
            }
            self.r.escribir(r::AR_PCU_MISC_MODE2, m | r::AR_PCU_MISC_MODE2_CFP_IGNORE);
            return;
        }
        self.r.escribir(0x9800 + (651 << 2), 0x11);
        if v.es_9160() {
            self.r.quitar(p2::AR_PHY_HEAVY_CLIP_FACTOR_RIFS, p2::AR_PHY_RIFS_INIT_DELAY);
        }
    }

    fn poner_tablas_9003(&mut self, canal: CanalAth) -> Result<(), Fallo> {
        let modo = Self::columna_de_modo(canal);
        let s = self.ini;
        // Por etapas y, dentro de cada una, SoC, MAC, banda base y radio. Tras las
        // posteriores van las de antenas compartidas (AR9462).
        for etapa in [s.previas, s.nucleo, s.posteriores] {
            for t in etapa {
                self.escribir_tabla_9003(t, modo);
            }
        }
        self.escribir_tabla_9003(s.radio_antenas, modo);
        self.arreglar_doblador();
        self.escribir_tabla(s.rx, 1);
        self.escribir_tabla_9003(s.tx, modo);
        if self.reloj_rapido_en(canal) {
            self.escribir_tabla_9003(s.rapido, modo);
        }
        if canal.mhz == 2484 {
            self.escribir_tabla(s.cck_japon, 1);
        }
        self.pisar_tablas_9003();
        self.poner_ancho_9003(canal);
        if canal.mhz == 2484 {
            self.quitar_umbral_fcal();
        }
        self.poner_cadenas_9003();
        self.poner_potencia(canal)?;
        self.r.comprobar()
    }

    fn escribir_tabla_9003(&mut self, t: Tabla, modo: usize) {
        let columna = if t.columnas() <= modo { 1 } else { modo };
        self.escribir_tabla(t, columna);
    }
}
