//! Desplazamientos, en octetos, de cada campo de las EEPROM de Atheros.
//! Generado por `extraer-eeprom.py` desde las estructuras de ath9k (ISC,
//! Qualcomm Atheros). No se edita a mano.

pub mod base_def {
    pub const TAM: usize = 64;
    pub const LENGTH: usize = 0;
    pub const CHECKSUM: usize = 2;
    pub const VERSION: usize = 4;
    pub const OP_CAP_FLAGS: usize = 6;
    pub const EEP_MISC: usize = 7;
    pub const REG_DMN: usize = 8;
    pub const MAC_ADDR: usize = 12;
    pub const RX_MASK: usize = 18;
    pub const TX_MASK: usize = 19;
    pub const RF_SILENT: usize = 20;
    pub const BLUE_TOOTH_OPTIONS: usize = 22;
    pub const DEVICE_CAP: usize = 24;
    pub const BIN_BUILD_NUMBER: usize = 26;
    pub const DEVICE_TYPE: usize = 30;
    pub const PWDCLKIND: usize = 31;
    pub const FAST_CLK5G: usize = 32;
    pub const DIV_CHAIN: usize = 33;
    pub const RX_GAIN_TYPE: usize = 34;
    pub const DAC_HI_PWR_MODE_5_G: usize = 35;
    pub const OPEN_LOOP_PWR_CNTL: usize = 36;
    pub const DAC_LP_MODE: usize = 37;
    pub const TX_GAIN_TYPE: usize = 38;
    pub const RC_CHAIN_MASK: usize = 39;
    pub const DESIRED_SCALE_CCK: usize = 40;
    pub const PWR_TABLE_OFFSET: usize = 41;
    pub const FRAC_N_5G: usize = 42;
}
pub mod modal_def {
    pub const TAM: usize = 104;
    pub const ANT_CTRL_CHAIN: usize = 0;
    pub const ANT_CTRL_COMMON: usize = 12;
    pub const ANTENNA_GAIN_CH: usize = 16;
    pub const SWITCH_SETTLING: usize = 19;
    pub const TX_RX_ATTEN_CH: usize = 20;
    pub const RX_TX_MARGIN_CH: usize = 23;
    pub const ADC_DESIRED_SIZE: usize = 26;
    pub const PGA_DESIRED_SIZE: usize = 27;
    pub const XLNA_GAIN_CH: usize = 28;
    pub const TX_END_TO_XPA_OFF: usize = 31;
    pub const TX_END_TO_RX_ON: usize = 32;
    pub const TX_FRAME_TO_XPA_ON: usize = 33;
    pub const THRESH62: usize = 34;
    pub const NOISE_FLOOR_THRESH_CH: usize = 35;
    pub const XPD_GAIN: usize = 38;
    pub const XPD: usize = 39;
    pub const IQ_CAL_I_CH: usize = 40;
    pub const IQ_CAL_Q_CH: usize = 43;
    pub const PD_GAIN_OVERLAP: usize = 46;
    pub const OB: usize = 47;
    pub const DB: usize = 48;
    pub const XPA_BIAS_LVL: usize = 49;
    pub const PWR_DECREASE_FOR2_CHAIN: usize = 50;
    pub const PWR_DECREASE_FOR3_CHAIN: usize = 51;
    pub const TX_FRAME_TO_DATA_START: usize = 52;
    pub const TX_FRAME_TO_PA_ON: usize = 53;
    pub const HT40_POWER_INC_FOR_PDADC: usize = 54;
    pub const BSW_ATTEN: usize = 55;
    pub const BSW_MARGIN: usize = 58;
    pub const SW_SETTLE_HT40: usize = 61;
    pub const XATTEN2_DB: usize = 62;
    pub const XATTEN2_MARGIN: usize = 65;
    pub const OB_CH1: usize = 68;
    pub const DB_CH1: usize = 69;
    pub const LNA_CTL: usize = 70;
    pub const MISC_BITS: usize = 71;
    pub const XPA_BIAS_LVL_FREQ: usize = 72;
    pub const SPUR_CHANS: usize = 84;
}
pub mod def {
    pub const TAM: usize = 3256;
    pub const BASE_EEP_HEADER: usize = 0;
    pub const CUST_DATA: usize = 64;
    pub const MODAL_HEADER: usize = 128;
    pub const CAL_FREQ_PIER5_G: usize = 336;
    pub const CAL_FREQ_PIER2_G: usize = 344;
    pub const CAL_PIER_DATA5_G: usize = 348;
    pub const CAL_PIER_DATA2_G: usize = 1308;
    pub const CAL_TARGET_POWER5_G: usize = 1788;
    pub const CAL_TARGET_POWER5_GHT20: usize = 1828;
    pub const CAL_TARGET_POWER5_GHT40: usize = 1900;
    pub const CAL_TARGET_POWER_CCK: usize = 1972;
    pub const CAL_TARGET_POWER2_G: usize = 1987;
    pub const CAL_TARGET_POWER2_GHT20: usize = 2007;
    pub const CAL_TARGET_POWER2_GHT40: usize = 2043;
    pub const CTL_INDEX: usize = 2079;
    pub const CTL_DATA: usize = 2103;
}
pub mod base_4k {
    pub const TAM: usize = 32;
    pub const LENGTH: usize = 0;
    pub const CHECKSUM: usize = 2;
    pub const VERSION: usize = 4;
    pub const OP_CAP_FLAGS: usize = 6;
    pub const EEP_MISC: usize = 7;
    pub const REG_DMN: usize = 8;
    pub const MAC_ADDR: usize = 12;
    pub const RX_MASK: usize = 18;
    pub const TX_MASK: usize = 19;
    pub const RF_SILENT: usize = 20;
    pub const BLUE_TOOTH_OPTIONS: usize = 22;
    pub const DEVICE_CAP: usize = 24;
    pub const BIN_BUILD_NUMBER: usize = 26;
    pub const DEVICE_TYPE: usize = 30;
    pub const TX_GAIN_TYPE: usize = 31;
}
pub mod modal_4k {
    pub const TAM: usize = 68;
    pub const ANT_CTRL_CHAIN: usize = 0;
    pub const ANT_CTRL_COMMON: usize = 4;
    pub const ANTENNA_GAIN_CH: usize = 8;
    pub const SWITCH_SETTLING: usize = 9;
    pub const TX_RX_ATTEN_CH: usize = 10;
    pub const RX_TX_MARGIN_CH: usize = 11;
    pub const ADC_DESIRED_SIZE: usize = 12;
    pub const PGA_DESIRED_SIZE: usize = 13;
    pub const XLNA_GAIN_CH: usize = 14;
    pub const TX_END_TO_XPA_OFF: usize = 15;
    pub const TX_END_TO_RX_ON: usize = 16;
    pub const TX_FRAME_TO_XPA_ON: usize = 17;
    pub const THRESH62: usize = 18;
    pub const NOISE_FLOOR_THRESH_CH: usize = 19;
    pub const XPD_GAIN: usize = 20;
    pub const XPD: usize = 21;
    pub const IQ_CAL_I_CH: usize = 22;
    pub const IQ_CAL_Q_CH: usize = 23;
    pub const PD_GAIN_OVERLAP: usize = 24;
    pub const OB_0: usize = 25;
    pub const OB_0_BITS: (u8, u8) = (0, 4);
    pub const OB_1: usize = 25;
    pub const OB_1_BITS: (u8, u8) = (4, 4);
    pub const DB1_0: usize = 26;
    pub const DB1_0_BITS: (u8, u8) = (0, 4);
    pub const DB1_1: usize = 26;
    pub const DB1_1_BITS: (u8, u8) = (4, 4);
    pub const XPA_BIAS_LVL: usize = 27;
    pub const TX_FRAME_TO_DATA_START: usize = 28;
    pub const TX_FRAME_TO_PA_ON: usize = 29;
    pub const HT40_POWER_INC_FOR_PDADC: usize = 30;
    pub const BSW_ATTEN: usize = 31;
    pub const BSW_MARGIN: usize = 32;
    pub const SW_SETTLE_HT40: usize = 33;
    pub const XATTEN2_DB: usize = 34;
    pub const XATTEN2_MARGIN: usize = 35;
    pub const DB2_0: usize = 36;
    pub const DB2_0_BITS: (u8, u8) = (0, 4);
    pub const DB2_1: usize = 36;
    pub const DB2_1_BITS: (u8, u8) = (4, 4);
    pub const VERSION: usize = 37;
    pub const OB_2: usize = 38;
    pub const OB_2_BITS: (u8, u8) = (0, 4);
    pub const OB_3: usize = 38;
    pub const OB_3_BITS: (u8, u8) = (4, 4);
    pub const OB_4: usize = 39;
    pub const OB_4_BITS: (u8, u8) = (0, 4);
    pub const ANTDIV_CTL1: usize = 39;
    pub const ANTDIV_CTL1_BITS: (u8, u8) = (4, 4);
    pub const DB1_2: usize = 40;
    pub const DB1_2_BITS: (u8, u8) = (0, 4);
    pub const DB1_3: usize = 40;
    pub const DB1_3_BITS: (u8, u8) = (4, 4);
    pub const DB1_4: usize = 41;
    pub const DB1_4_BITS: (u8, u8) = (0, 4);
    pub const ANTDIV_CTL2: usize = 41;
    pub const ANTDIV_CTL2_BITS: (u8, u8) = (4, 4);
    pub const DB2_2: usize = 42;
    pub const DB2_2_BITS: (u8, u8) = (0, 4);
    pub const DB2_3: usize = 42;
    pub const DB2_3_BITS: (u8, u8) = (4, 4);
    pub const DB2_4: usize = 43;
    pub const DB2_4_BITS: (u8, u8) = (0, 4);
    pub const TX_DIVERSITY: usize = 44;
    pub const FLC_PWR_THRESH: usize = 45;
    pub const BB_SCALE_SMRT_ANTENNA: usize = 46;
    pub const SPUR_CHANS: usize = 48;
}
pub mod cuatro_k {
    pub const TAM: usize = 376;
    pub const BASE_EEP_HEADER: usize = 0;
    pub const CUST_DATA: usize = 32;
    pub const MODAL_HEADER: usize = 52;
    pub const CAL_FREQ_PIER2_G: usize = 120;
    pub const CAL_PIER_DATA2_G: usize = 123;
    pub const CAL_TARGET_POWER_CCK: usize = 183;
    pub const CAL_TARGET_POWER2_G: usize = 198;
    pub const CAL_TARGET_POWER2_GHT20: usize = 213;
    pub const CAL_TARGET_POWER2_GHT40: usize = 240;
    pub const CTL_INDEX: usize = 267;
    pub const CTL_DATA: usize = 279;
}
pub mod base_9287 {
    pub const TAM: usize = 64;
    pub const LENGTH: usize = 0;
    pub const CHECKSUM: usize = 2;
    pub const VERSION: usize = 4;
    pub const OP_CAP_FLAGS: usize = 6;
    pub const EEP_MISC: usize = 7;
    pub const REG_DMN: usize = 8;
    pub const MAC_ADDR: usize = 12;
    pub const RX_MASK: usize = 18;
    pub const TX_MASK: usize = 19;
    pub const RF_SILENT: usize = 20;
    pub const BLUE_TOOTH_OPTIONS: usize = 22;
    pub const DEVICE_CAP: usize = 24;
    pub const BIN_BUILD_NUMBER: usize = 26;
    pub const DEVICE_TYPE: usize = 30;
    pub const OPEN_LOOP_PWR_CNTL: usize = 31;
    pub const PWR_TABLE_OFFSET: usize = 32;
    pub const TEMP_SENS_SLOPE: usize = 33;
    pub const TEMP_SENS_SLOPE_PAL_ON: usize = 34;
}
pub mod modal_9287 {
    pub const TAM: usize = 99;
    pub const ANT_CTRL_CHAIN: usize = 0;
    pub const ANT_CTRL_COMMON: usize = 8;
    pub const ANTENNA_GAIN_CH: usize = 12;
    pub const SWITCH_SETTLING: usize = 14;
    pub const TX_RX_ATTEN_CH: usize = 15;
    pub const RX_TX_MARGIN_CH: usize = 17;
    pub const ADC_DESIRED_SIZE: usize = 19;
    pub const TX_END_TO_XPA_OFF: usize = 20;
    pub const TX_END_TO_RX_ON: usize = 21;
    pub const TX_FRAME_TO_XPA_ON: usize = 22;
    pub const THRESH62: usize = 23;
    pub const NOISE_FLOOR_THRESH_CH: usize = 24;
    pub const XPD_GAIN: usize = 26;
    pub const XPD: usize = 27;
    pub const IQ_CAL_I_CH: usize = 28;
    pub const IQ_CAL_Q_CH: usize = 30;
    pub const PD_GAIN_OVERLAP: usize = 32;
    pub const XPA_BIAS_LVL: usize = 33;
    pub const TX_FRAME_TO_DATA_START: usize = 34;
    pub const TX_FRAME_TO_PA_ON: usize = 35;
    pub const HT40_POWER_INC_FOR_PDADC: usize = 36;
    pub const BSW_ATTEN: usize = 37;
    pub const BSW_MARGIN: usize = 39;
    pub const SW_SETTLE_HT40: usize = 41;
    pub const VERSION: usize = 42;
    pub const DB1: usize = 43;
    pub const DB2: usize = 44;
    pub const OB_CCK: usize = 45;
    pub const OB_PSK: usize = 46;
    pub const OB_QAM: usize = 47;
    pub const OB_PAL_OFF: usize = 48;
    pub const SPUR_CHANS: usize = 79;
}
pub mod ar9287 {
    pub const TAM: usize = 727;
    pub const BASE_EEP_HEADER: usize = 0;
    pub const CUST_DATA: usize = 64;
    pub const MODAL_HEADER: usize = 96;
    pub const CAL_FREQ_PIER2_G: usize = 195;
    pub const CAL_PIER_DATA2_G: usize = 198;
    pub const CAL_TARGET_POWER_CCK: usize = 438;
    pub const CAL_TARGET_POWER2_G: usize = 453;
    pub const CAL_TARGET_POWER2_GHT20: usize = 468;
    pub const CAL_TARGET_POWER2_GHT40: usize = 495;
    pub const CTL_INDEX: usize = 522;
    pub const CTL_DATA: usize = 534;
}
pub mod pier_def {
    pub const TAM: usize = 40;
    pub const PWR_PDG: usize = 0;
    pub const VPD_PDG: usize = 20;
}
pub mod pier_4k {
    pub const TAM: usize = 20;
    pub const PWR_PDG: usize = 0;
    pub const VPD_PDG: usize = 10;
}
pub mod pier_9287 {
    pub const TAM: usize = 8;
    pub const PWR_PDG: usize = 0;
    pub const VPD_PDG: usize = 4;
}
pub mod pier_9287_abierto {
    pub const TAM: usize = 40;
    pub const PWR_PDG: usize = 0;
    pub const VPD_PDG: usize = 10;
    pub const PCDAC: usize = 20;
    pub const EMPTY: usize = 30;
}
pub mod pier_abierto {
    pub const TAM: usize = 40;
    pub const PWR_PDG: usize = 0;
    pub const VPD_PDG: usize = 10;
    pub const PCDAC: usize = 20;
    pub const EMPTY: usize = 30;
}
pub mod objetivo_legado {
    pub const TAM: usize = 5;
    pub const B_CHANNEL: usize = 0;
    pub const T_POW2X: usize = 1;
}
pub mod objetivo_ht {
    pub const TAM: usize = 9;
    pub const B_CHANNEL: usize = 0;
    pub const T_POW2X: usize = 1;
}
pub mod borde {
    pub const TAM: usize = 2;
    pub const B_CHANNEL: usize = 0;
    pub const CTL: usize = 1;
}
pub mod ctl_def {
    pub const TAM: usize = 48;
    pub const CTL_EDGES: usize = 0;
}
pub mod ctl_4k {
    pub const TAM: usize = 8;
    pub const CTL_EDGES: usize = 0;
}
pub mod ctl_9287 {
    pub const TAM: usize = 16;
    pub const CTL_EDGES: usize = 0;
}
pub mod espurio {
    pub const TAM: usize = 4;
    pub const SPUR_CHAN: usize = 0;
    pub const SPUR_RANGE_LOW: usize = 2;
    pub const SPUR_RANGE_HIGH: usize = 3;
}
pub mod base_9300 {
    pub const TAM: usize = 25;
    pub const REG_DMN: usize = 0;
    pub const TXRX_MASK: usize = 4;
    pub const OP_CAP_FLAGS: usize = 5;
    pub const RF_SILENT: usize = 7;
    pub const BLUE_TOOTH_OPTIONS: usize = 8;
    pub const DEVICE_CAP: usize = 9;
    pub const DEVICE_TYPE: usize = 10;
    pub const PWR_TABLE_OFFSET: usize = 11;
    pub const PARAMS_FOR_TUNING_CAPS: usize = 12;
    pub const FEATURE_ENABLE: usize = 14;
    pub const MISC_CONFIGURATION: usize = 15;
    pub const EEPROM_WRITE_ENABLE_GPIO: usize = 16;
    pub const WLAN_DISABLE_GPIO: usize = 17;
    pub const WLAN_LED_GPIO: usize = 18;
    pub const RX_BAND_SELECT_GPIO: usize = 19;
    pub const TXRXGAIN: usize = 20;
    pub const SWREG: usize = 21;
}
pub mod modal_9300 {
    pub const TAM: usize = 71;
    pub const ANT_CTRL_COMMON: usize = 0;
    pub const ANT_CTRL_COMMON2: usize = 4;
    pub const ANT_CTRL_CHAIN: usize = 8;
    pub const XATTEN1_DB: usize = 14;
    pub const XATTEN1_MARGIN: usize = 17;
    pub const TEMP_SLOPE: usize = 20;
    pub const VOLT_SLOPE: usize = 21;
    pub const SPUR_CHANS: usize = 22;
    pub const NOISE_FLOOR_THRESH_CH: usize = 27;
    pub const QUICK_DROP: usize = 41;
    pub const XPA_BIAS_LVL: usize = 42;
    pub const TX_FRAME_TO_DATA_START: usize = 43;
    pub const TX_FRAME_TO_PA_ON: usize = 44;
    pub const TX_CLIP: usize = 45;
    pub const ANTENNA_GAIN: usize = 46;
    pub const SWITCH_SETTLING: usize = 47;
    pub const ADC_DESIRED_SIZE: usize = 48;
    pub const TX_END_TO_XPA_OFF: usize = 49;
    pub const TX_END_TO_RX_ON: usize = 50;
    pub const TX_FRAME_TO_XPA_ON: usize = 51;
    pub const THRESH62: usize = 52;
    pub const PAPD_RATE_MASK_HT20: usize = 53;
    pub const PAPD_RATE_MASK_HT40: usize = 57;
    pub const SWITCHCOMSPDT: usize = 61;
    pub const XLNA_BIAS_STRENGTH: usize = 63;
}
pub mod pier_9300 {
    pub const TAM: usize = 6;
    pub const REF_POWER: usize = 0;
    pub const VOLT_MEAS: usize = 1;
    pub const TEMP_MEAS: usize = 2;
    pub const RX_NOISEFLOOR_CAL: usize = 3;
    pub const RX_NOISEFLOOR_POWER: usize = 4;
    pub const RX_TEMP_MEAS: usize = 5;
}
pub mod extension_1 {
    pub const TAM: usize = 14;
    pub const ANT_DIV_CONTROL: usize = 0;
    pub const MISC_ENABLE: usize = 3;
    pub const TEMPSLOPEXTENSION: usize = 4;
    pub const QUICK_DROP_LOW: usize = 12;
    pub const QUICK_DROP_HIGH: usize = 13;
}
pub mod extension_2 {
    pub const TAM: usize = 14;
    pub const TEMP_SLOPE_LOW: usize = 0;
    pub const TEMP_SLOPE_HIGH: usize = 1;
    pub const XATTEN1_DB_LOW: usize = 2;
    pub const XATTEN1_MARGIN_LOW: usize = 5;
    pub const XATTEN1_DB_HIGH: usize = 8;
    pub const XATTEN1_MARGIN_HIGH: usize = 11;
}
pub mod ar9300 {
    pub const TAM: usize = 1088;
    pub const EEPROM_VERSION: usize = 0;
    pub const TEMPLATE_VERSION: usize = 1;
    pub const MAC_ADDR: usize = 2;
    pub const CUST_DATA: usize = 8;
    pub const BASE_EEP_HEADER: usize = 28;
    pub const MODAL_HEADER2_G: usize = 53;
    pub const BASE_EXT1: usize = 124;
    pub const CAL_FREQ_PIER2_G: usize = 138;
    pub const CAL_PIER_DATA2_G: usize = 141;
    pub const CAL_TARGET_FREQBIN_CCK: usize = 195;
    pub const CAL_TARGET_FREQBIN_2_G: usize = 197;
    pub const CAL_TARGET_FREQBIN_2_GHT20: usize = 200;
    pub const CAL_TARGET_FREQBIN_2_GHT40: usize = 203;
    pub const CAL_TARGET_POWER_CCK: usize = 206;
    pub const CAL_TARGET_POWER2_G: usize = 214;
    pub const CAL_TARGET_POWER2_GHT20: usize = 226;
    pub const CAL_TARGET_POWER2_GHT40: usize = 268;
    pub const CTL_INDEX_2_G: usize = 310;
    pub const CTL_FREQBIN_2_G: usize = 322;
    pub const CTL_POWER_DATA_2_G: usize = 370;
    pub const MODAL_HEADER5_G: usize = 418;
    pub const BASE_EXT2: usize = 489;
    pub const CAL_FREQ_PIER5_G: usize = 503;
    pub const CAL_PIER_DATA5_G: usize = 511;
    pub const CAL_TARGET_FREQBIN_5_G: usize = 655;
    pub const CAL_TARGET_FREQBIN_5_GHT20: usize = 663;
    pub const CAL_TARGET_FREQBIN_5_GHT40: usize = 671;
    pub const CAL_TARGET_POWER5_G: usize = 679;
    pub const CAL_TARGET_POWER5_GHT20: usize = 711;
    pub const CAL_TARGET_POWER5_GHT40: usize = 823;
    pub const CTL_INDEX_5_G: usize = 935;
    pub const CTL_FREQBIN_5_G: usize = 944;
    pub const CTL_POWER_DATA_5_G: usize = 1016;
}
