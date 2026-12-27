//! Datos de CS8409 con su códec acompañante CS42L42. Sacados con un programa de
//! los datos de hardware que otros sistemas publican: ver I-110. No se edita a
//! mano.

/// Cómo está cableado cada modelo de equipo.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Variante {
    Bullseye,
    Warlock,
    WarlockMlk,
    WarlockMlkDosMicros,
    Cyborg,
    Dolphin,
    Odin,
}
/// (subsistema, variante)
pub const EQUIPOS: &[(u32, Variante)] = &[
    (0x1028_0a11, Variante::Bullseye),
    (0x1028_0a12, Variante::Bullseye),
    (0x1028_0a23, Variante::Bullseye),
    (0x1028_0a24, Variante::Bullseye),
    (0x1028_0a25, Variante::Bullseye),
    (0x1028_0a29, Variante::Bullseye),
    (0x1028_0a2a, Variante::Bullseye),
    (0x1028_0a2b, Variante::Bullseye),
    (0x1028_0a77, Variante::Cyborg),
    (0x1028_0a78, Variante::Cyborg),
    (0x1028_0a79, Variante::Cyborg),
    (0x1028_0a7a, Variante::Cyborg),
    (0x1028_0a7d, Variante::Cyborg),
    (0x1028_0a7e, Variante::Cyborg),
    (0x1028_0a7f, Variante::Cyborg),
    (0x1028_0a80, Variante::Cyborg),
    (0x1028_0ab0, Variante::Warlock),
    (0x1028_0ab2, Variante::Warlock),
    (0x1028_0ab1, Variante::Warlock),
    (0x1028_0ab3, Variante::Warlock),
    (0x1028_0ab4, Variante::Warlock),
    (0x1028_0ab5, Variante::Warlock),
    (0x1028_0acf, Variante::Dolphin),
    (0x1028_0ad0, Variante::Dolphin),
    (0x1028_0ad1, Variante::Dolphin),
    (0x1028_0ad2, Variante::Dolphin),
    (0x1028_0ad3, Variante::Dolphin),
    (0x1028_0ad9, Variante::Warlock),
    (0x1028_0ada, Variante::Warlock),
    (0x1028_0adb, Variante::Warlock),
    (0x1028_0adc, Variante::Warlock),
    (0x1028_0adf, Variante::Cyborg),
    (0x1028_0ae0, Variante::Cyborg),
    (0x1028_0ae1, Variante::Cyborg),
    (0x1028_0ae2, Variante::Cyborg),
    (0x1028_0ae9, Variante::Cyborg),
    (0x1028_0aea, Variante::Cyborg),
    (0x1028_0aeb, Variante::Cyborg),
    (0x1028_0aec, Variante::Cyborg),
    (0x1028_0aed, Variante::Cyborg),
    (0x1028_0aee, Variante::Cyborg),
    (0x1028_0aef, Variante::Cyborg),
    (0x1028_0af0, Variante::Cyborg),
    (0x1028_0af4, Variante::Warlock),
    (0x1028_0af5, Variante::Warlock),
    (0x1028_0b92, Variante::WarlockMlk),
    (0x1028_0b93, Variante::WarlockMlkDosMicros),
    (0x1028_0b94, Variante::WarlockMlk),
    (0x1028_0b95, Variante::WarlockMlkDosMicros),
    (0x1028_0b96, Variante::WarlockMlk),
    (0x1028_0b97, Variante::WarlockMlkDosMicros),
    (0x1028_0ba5, Variante::Odin),
    (0x1028_0ba6, Variante::Odin),
    (0x1028_0ba8, Variante::Odin),
    (0x1028_0baa, Variante::Odin),
    (0x1028_0bae, Variante::Odin),
    (0x1028_0bb2, Variante::WarlockMlk),
    (0x1028_0bb3, Variante::WarlockMlk),
    (0x1028_0bb4, Variante::WarlockMlk),
    (0x1028_0bb5, Variante::Warlock),
    (0x1028_0bb6, Variante::Warlock),
    (0x1028_0bb8, Variante::WarlockMlk),
    (0x1028_0bb9, Variante::WarlockMlkDosMicros),
    (0x1028_0bba, Variante::WarlockMlk),
    (0x1028_0bbb, Variante::WarlockMlkDosMicros),
    (0x1028_0bbc, Variante::WarlockMlk),
    (0x1028_0bbd, Variante::WarlockMlkDosMicros),
    (0x1028_0bd4, Variante::Dolphin),
    (0x1028_0bd5, Variante::Dolphin),
    (0x1028_0bd6, Variante::Dolphin),
    (0x1028_0bd7, Variante::Dolphin),
    (0x1028_0bd8, Variante::Dolphin),
    (0x1028_0c43, Variante::Dolphin),
    (0x1028_0c50, Variante::Dolphin),
    (0x1028_0c51, Variante::Dolphin),
    (0x1028_0c52, Variante::Dolphin),
    (0x1028_0c73, Variante::Dolphin),
    (0x1028_0c75, Variante::Dolphin),
    (0x1028_0c7d, Variante::Dolphin),
    (0x1028_0c7f, Variante::Dolphin),
];

/// Arranque del CS42L42: (registro, valor, espera en µs).
pub const INICIO_42: &[(u16, u8, u32)] = &[
    (0x1010, 0xb0, 0),
    (0x1d01, 0x00, 0),
    (0x1d02, 0x06, 0),
    (0x1d03, 0x9f, 0),
    (0x1107, 0x01, 0),
    (0x1009, 0x02, 0),
    (0x1007, 0x03, 0),
    (0x1201, 0x00, 0),
    (0x1208, 0x13, 0),
    (0x1205, 0xff, 0),
    (0x1206, 0x00, 0),
    (0x1207, 0x20, 0),
    (0x1202, 0x0d, 0),
    (0x2a02, 0x02, 0),
    (0x2a03, 0x00, 0),
    (0x2a04, 0x00, 0),
    (0x2a05, 0x02, 0),
    (0x2a06, 0x00, 0),
    (0x2a07, 0x20, 0),
    (0x2a08, 0x02, 0),
    (0x2a09, 0x00, 0),
    (0x2a0a, 0x80, 0),
    (0x2a0b, 0x02, 0),
    (0x2a0c, 0x00, 0),
    (0x2a0d, 0xa0, 0),
    (0x2a01, 0x0c, 0),
    (0x2902, 0x01, 0),
    (0x2903, 0x02, 0),
    (0x2904, 0x00, 0),
    (0x2905, 0x00, 0),
    (0x2901, 0x01, 0),
    (0x1101, 0x0a, 0),
    (0x1102, 0x84, 0),
    (0x2301, 0x3f, 0),
    (0x2303, 0x3f, 0),
    (0x2302, 0x3f, 0),
    (0x2001, 0x0d, 0),
    (0x1b75, 0xb6, 0),
    (0x1b73, 0xc2, 0),
    (0x1129, 0x01, 0),
    (0x1121, 0xf3, 0),
    (0x1103, 0x20, 0),
    (0x1105, 0x00, 0),
    (0x1112, 0x00, 0),
    (0x1113, 0x80, 0),
    (0x1c03, 0xc0, 0),
    (0x1101, 0x02, 10000),
    (0x1316, 0xff, 0),
    (0x1317, 0xff, 0),
    (0x1318, 0xff, 0),
    (0x1319, 0xff, 0),
    (0x131a, 0xff, 0),
    (0x131b, 0xff, 0),
    (0x131c, 0xff, 0),
    (0x131e, 0xff, 0),
    (0x131f, 0xff, 0),
    (0x1320, 0xff, 0),
    (0x1b79, 0xff, 0),
    (0x1b7a, 0xff, 0),
];

/// Primer CS42L42 de Dolphin: (registro, valor, espera en µs).
pub const INICIO_DOLPHIN_0: &[(u16, u8, u32)] = &[
    (0x1010, 0xb0, 0),
    (0x1d01, 0x00, 0),
    (0x1d02, 0x06, 0),
    (0x1d03, 0x9f, 0),
    (0x1107, 0x01, 0),
    (0x1009, 0x02, 0),
    (0x1007, 0x03, 0),
    (0x1201, 0x00, 0),
    (0x1208, 0x13, 0),
    (0x1205, 0xff, 0),
    (0x1206, 0x00, 0),
    (0x1207, 0x20, 0),
    (0x1202, 0x0d, 0),
    (0x2a02, 0x02, 0),
    (0x2a03, 0x00, 0),
    (0x2a04, 0x00, 0),
    (0x2a05, 0x02, 0),
    (0x2a06, 0x00, 0),
    (0x2a07, 0x20, 0),
    (0x2a01, 0x0c, 0),
    (0x2902, 0x01, 0),
    (0x2903, 0x02, 0),
    (0x2904, 0x00, 0),
    (0x2905, 0x00, 0),
    (0x2901, 0x01, 0),
    (0x1101, 0x0a, 0),
    (0x1102, 0x84, 0),
    (0x2001, 0x0d, 0),
    (0x2301, 0x3f, 0),
    (0x2303, 0x3f, 0),
    (0x2302, 0x3f, 0),
    (0x1b75, 0xb6, 0),
    (0x1b73, 0xc2, 0),
    (0x1129, 0x01, 0),
    (0x1121, 0xf3, 0),
    (0x1103, 0x20, 0),
    (0x1105, 0x00, 0),
    (0x1112, 0x00, 0),
    (0x1113, 0x80, 0),
    (0x1c03, 0xc0, 0),
    (0x1101, 0x02, 10000),
    (0x1316, 0xff, 0),
    (0x1317, 0xff, 0),
    (0x1318, 0xff, 0),
    (0x1319, 0xff, 0),
    (0x131a, 0xff, 0),
    (0x131b, 0xff, 0),
    (0x131c, 0xff, 0),
    (0x131e, 0xff, 0),
    (0x131f, 0xff, 0),
    (0x1320, 0xff, 0),
    (0x1b79, 0xff, 0),
    (0x1b7a, 0xff, 0),
];

/// Segundo CS42L42 de Dolphin: (registro, valor, espera en µs).
pub const INICIO_DOLPHIN_1: &[(u16, u8, u32)] = &[
    (0x1010, 0xb0, 0),
    (0x1d01, 0x00, 0),
    (0x1d02, 0x06, 0),
    (0x1d03, 0x9f, 0),
    (0x1107, 0x01, 0),
    (0x1009, 0x02, 0),
    (0x1007, 0x03, 0),
    (0x1201, 0x00, 0),
    (0x1208, 0x13, 0),
    (0x1205, 0xff, 0),
    (0x1206, 0x00, 0),
    (0x1207, 0x20, 0),
    (0x1202, 0x0d, 0),
    (0x2a02, 0x02, 0),
    (0x2a03, 0x00, 0),
    (0x2a04, 0x80, 0),
    (0x2a05, 0x02, 0),
    (0x2a06, 0x00, 0),
    (0x2a07, 0xa0, 0),
    (0x2a01, 0x0c, 0),
    (0x2902, 0x00, 0),
    (0x2903, 0x02, 0),
    (0x2904, 0x00, 0),
    (0x2905, 0x00, 0),
    (0x2901, 0x00, 0),
    (0x1101, 0x0e, 0),
    (0x1102, 0x84, 0),
    (0x2001, 0x0d, 0),
    (0x2301, 0x3f, 0),
    (0x2303, 0x3f, 0),
    (0x2302, 0x3f, 0),
    (0x1b75, 0xb6, 0),
    (0x1b73, 0xc2, 0),
    (0x1129, 0x01, 0),
    (0x1121, 0xf3, 0),
    (0x1103, 0x20, 0),
    (0x1105, 0x00, 0),
    (0x1112, 0x00, 0),
    (0x1113, 0x80, 0),
    (0x1c03, 0xc0, 0),
    (0x1101, 0x06, 10000),
    (0x1316, 0xff, 0),
    (0x1317, 0xff, 0),
    (0x1318, 0xff, 0),
    (0x1319, 0xff, 0),
    (0x131a, 0xff, 0),
    (0x131b, 0xff, 0),
    (0x131c, 0xff, 0),
    (0x131e, 0xff, 0),
    (0x131f, 0xff, 0),
    (0x1320, 0xff, 0),
    (0x1b79, 0xff, 0),
    (0x1b7a, 0xff, 0),
];

/// Relojes y puertos serie del CS8409: (coeficiente del nodo 0x47, valor).
pub const PUENTE: &[(u16, u16)] = &[
    (0x0000, 0xb008),
    (0x0001, 0x0002),
    (0x0002, 0x0a80),
    (0x0019, 0x0800),
    (0x001a, 0x0820),
    (0x0029, 0x0800),
    (0x002a, 0x2800),
    (0x0039, 0x0800),
    (0x003a, 0x0800),
    (0x0003, 0x8000),
    (0x0004, 0x28ff),
    (0x0005, 0x0062),
    (0x0006, 0x801f),
    (0x0007, 0x283f),
    (0x0008, 0x805c),
    (0x0009, 0x0023),
    (0x000a, 0x0000),
    (0x0001, 0x0062),
    (0x0000, 0x9008),
    (0x0068, 0x0000),
    (0x0082, 0xfc03),
    (0x00c0, 0x9999),
    (0x00c5, 0x0000),
    (0x00c0, 0x0000),
];

/// Atenuación propia de Bullseye: (coeficiente del nodo 0x47, valor).
pub const PUENTE_BULLSEYE: &[(u16, u16)] = &[
    (0x0065, 0x4000),
    (0x0064, 0x4000),
    (0x0065, 0x4010),
    (0x0063, 0x0647),
    (0x0064, 0xc0c7),
    (0x0063, 0x0647),
    (0x0064, 0xc1c7),
    (0x0063, 0xf370),
    (0x0064, 0xc271),
    (0x0063, 0x1ef8),
    (0x0064, 0xc348),
    (0x0063, 0xc110),
    (0x0064, 0xc45a),
    (0x0063, 0x1f29),
    (0x0064, 0xc574),
    (0x0063, 0x1d7a),
    (0x0064, 0xc653),
    (0x0063, 0xc38c),
    (0x0064, 0xc714),
    (0x0063, 0x1ca3),
    (0x0064, 0xc8c7),
    (0x0063, 0xc38c),
    (0x0064, 0xc914),
    (0x0064, 0x0000),
];

/// Relojes y puertos serie en Dolphin: (coeficiente del nodo 0x47, valor).
pub const PUENTE_DOLPHIN: &[(u16, u16)] = &[
    (0x0000, 0xb008),
    (0x0001, 0x0002),
    (0x0002, 0x0a80),
    (0x0019, 0x0800),
    (0x001a, 0x0820),
    (0x001b, 0x0880),
    (0x001c, 0x08a0),
    (0x0039, 0x0800),
    (0x003a, 0x0800),
    (0x0003, 0x8000),
    (0x0004, 0x28ff),
    (0x0005, 0x0062),
    (0x000a, 0x0000),
    (0x0001, 0x0022),
    (0x0000, 0x9008),
    (0x0082, 0x5400),
    (0x00c0, 0x9999),
    (0x00c5, 0x0000),
    (0x00c0, 0x0000),
];

pub const PINES: &[(u16, u32)] = &[
    (0x24, 0x042120f0),
    (0x34, 0x04a12050),
    (0x2c, 0x901000f0),
    (0x44, 0x90a00090),
];

pub const PINES_SIN_DMIC: &[(u16, u32)] = &[
    (0x24, 0x042120f0),
    (0x34, 0x04a12050),
    (0x2c, 0x901000f0),
];

pub const PINES_DOLPHIN: &[(u16, u32)] = &[
    (0x24, 0x022210f0),
    (0x25, 0x010240f0),
    (0x34, 0x02a21050),
];

pub const C42_CODEC_STATUS: u16 = 0x1308;
pub const C42_DET_STATUS1: u16 = 0x1b77;
pub const C42_DET_INT_STATUS1: u16 = 0x1309;
pub const C42_DET_INT_STATUS2: u16 = 0x130a;
pub const C42_TSRS_PLUG_STATUS: u16 = 0x130f;
pub const C42_TSRS_PLUG_INT_MASK: u16 = 0x1320;
pub const C42_HSBIAS_SC_AUTOCTL: u16 = 0x1b70;
pub const C42_WAKE_CTL: u16 = 0x1b71;
pub const C42_PWR_CTL1: u16 = 0x1101;
pub const C42_PWR_CTL2: u16 = 0x1102;
pub const C42_DAC_CTL2: u16 = 0x1f06;
pub const C42_MISC_DET_CTL: u16 = 0x1b74;
pub const C42_CODEC_INT_MASK: u16 = 0x131b;
pub const C42_HSDET_CTL1: u16 = 0x111f;
pub const C42_HSDET_CTL2: u16 = 0x1120;
pub const C42_HS_DET_STATUS: u16 = 0x1124;
pub const C42_HS_SWITCH_CTL: u16 = 0x1121;
pub const C42_HS_CLAMP_DISABLE: u16 = 0x1129;
pub const C42_MIXER_CHA_VOL: u16 = 0x2301;
pub const C42_MIXER_CHB_VOL: u16 = 0x2303;
pub const C42_MIXER_ADC_VOL: u16 = 0x2302;
pub const C42_ADC_VOLUME: u16 = 0x1d03;
pub const C42_HP_CTL: u16 = 0x2001;
pub const C42_ASP_RX_DAI0_EN: u16 = 0x2a01;
pub const C42_ASP_CLK_CFG: u16 = 0x1207;
pub const C42_HSDET_COMP1_LVL_VAL: u16 = 0x000c;
pub const C42_HSDET_COMP2_LVL_VAL: u16 = 0x0002;
pub const C42_HSDET_COMP1_LVL_DEFAULT: u16 = 0x0007;
pub const C42_HSDET_COMP2_LVL_DEFAULT: u16 = 0x0007;
pub const C42_HSDET_COMP1_LVL_SHIFT: u16 = 0x0000;
pub const C42_HSDET_COMP2_LVL_SHIFT: u16 = 0x0004;
pub const C42_HSDET_CTRL_SHIFT: u16 = 0x0006;
pub const C42_HSDET_SW_COMP1: u16 = 0x00a6;
pub const C42_HSDET_SW_COMP2: u16 = 0x0059;
pub const C42_HSDET_SW_TYPE1: u16 = 0x00a6;
pub const C42_HSDET_SW_TYPE2: u16 = 0x0059;
pub const C42_HSDET_SW_TYPE3: u16 = 0x00f3;
pub const C42_HSDET_SW_TYPE4: u16 = 0x00a6;
pub const C42_HSDET_COMP_TYPE1: u16 = 0x0001;
pub const C42_HSDET_COMP_TYPE2: u16 = 0x0002;
pub const C42_HSDET_COMP_TYPE3: u16 = 0x0000;
pub const C42_HSDET_COMP1_OUT_MASK: u16 = 0x0040;
pub const C42_HSDET_COMP1_OUT_SHIFT: u16 = 0x0006;
pub const C42_HSDET_COMP2_OUT_MASK: u16 = 0x0080;
pub const C42_HSDET_COMP2_OUT_SHIFT: u16 = 0x0007;
pub const C42_PLUG_CTIA: u16 = 0x0000;
pub const C42_PLUG_OMTP: u16 = 0x0001;
pub const C42_PLUG_HEADPHONE: u16 = 0x0002;
pub const C42_PLUG_INVALID: u16 = 0x0003;
pub const C42_HSDET_TYPE_MASK: u16 = 0x0003;
pub const C42_HSDET_TYPE_SHIFT: u16 = 0x0000;
pub const C42_TS_PLUG_MASK: u16 = 0x0004;
pub const C42_TS_UNPLUG_MASK: u16 = 0x0008;
pub const C42_TS_PLUG_SHIFT: u16 = 0x0002;
pub const C42_TS_PLUG: u16 = 0x0003;
pub const C42_TS_UNPLUG: u16 = 0x0000;
pub const C42_HSDET_AUTO_DONE_MASK: u16 = 0x0002;
pub const C42_MIXER_CH_VOL_MASK: u16 = 0x003f;
pub const C42_REG_AMIC_VOL_MASK: u16 = 0x00ff;
pub const C42_FULL_SCALE_VOL_MASK: u16 = 0x0002;
pub const C42_I2C_ADDR: u16 = 0x0090;
pub const DOLPHIN_C0_I2C_ADDR: u16 = 0x0090;
pub const DOLPHIN_C1_I2C_ADDR: u16 = 0x0092;
pub const P_C42_RESET: u16 = 0x0020;
pub const P_C42_INT: u16 = 0x0010;
pub const DOLPHIN_C0_RESET: u16 = 0x0020;
pub const DOLPHIN_C1_RESET: u16 = 0x0002;
pub const DOLPHIN_C0_INT: u16 = 0x0010;
pub const DOLPHIN_C1_INT: u16 = 0x0001;
pub const P_CYBORG_SPEAKER_PDN: u16 = 0x0004;
pub const P_WARLOCK_SPEAKER_PDN: u16 = 0x0002;
pub const P_I2C_ADDR: u16 = 0x0059;
pub const P_I2C_STS: u16 = 0x005c;
pub const P_I2C_QWRITE: u16 = 0x005d;
pub const P_I2C_QREAD: u16 = 0x005e;
pub const P_DMIC_CFG: u16 = 0x0009;
pub const P_PAD_CFG_SLW_RATE_CTRL: u16 = 0x0082;
