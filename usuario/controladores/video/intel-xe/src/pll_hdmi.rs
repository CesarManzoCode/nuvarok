//! El cálculo de un PLL Synopsys (MPLLB) para un reloj TMDS cualquiera: el de
//! los PHY de Arc y el de los C10 (I-090). La aritmética es la de los enteros
//! de 64 bits, con las mismas vueltas que da.

/// Los puntos de las curvas del fabricante, un juego por cada ganancia V2I.
pub struct Curvas {
    pub frecuencia: [[u64; 8]; 2],
    pub curva0: [[u64; 8]; 2],
    pub curva1: [[u64; 8]; 2],
    pub curva2: [[u64; 8]; 2],
}

pub struct Parametros {
    pub v2i: u32,
    pub vco: u32,
    pub tx_clk_div: u32,
    pub cp_int: u32,
    pub cp_prop: u32,
    pub fracn_quot: u32,
    pub fracn_rem: u32,
    pub fraccionario: bool,
    pub multiplicador: u32,
}

const MHZ_9999: u64 = 9_999_999_800;
const GHZ_16: u64 = 16_000_000_000;

fn arriba(a: u64, b: u64) -> u64 {
    a.wrapping_add(b).wrapping_sub(1).checked_div(b).unwrap_or(0)
}

fn interpolar(x: u64, x1: u64, x2: u64, y1: u64, y2: u64) -> u64 {
    let pendiente = arriba(y2.wrapping_sub(y1).wrapping_mul(100_000), x2.wrapping_sub(x1));
    y1.wrapping_add(arriba(pendiente.wrapping_mul(x.wrapping_sub(x1)), 100_000))
}

/// `khz` de píxel (25,175 a 600 MHz) con `referencia_hz` partida por
/// 2^`preescala`.
pub fn calcular(c: &Curvas, khz: u32, referencia_hz: u32, preescala: u32) -> Option<Parametros> {
    if !(25_175..=600_000).contains(&khz) {
        return None;
    }
    let datos = u64::from(khz) * 10_000;
    let (v2i, tope) = if datos <= MHZ_9999 { (2u32, MHZ_9999) } else { (3, GHZ_16) };
    let tx_clk_div = (tope / datos).max(1).ilog2();
    let vco = (datos << tx_clk_div) >> 1;
    let post = u64::from(referencia_hz >> preescala);
    let entero = vco.checked_div(post)?;
    let fraccion = ((vco % post) << 32) / post;
    let fracn_quot = (fraccion >> 16) as u32;
    let resto = (fraccion & 0xffff) as u32;
    let fracn_rem = resto - (resto >> 15);
    let juego = usize::from(v2i == 3);
    let frecuencia = &c.frecuencia[juego];
    let (mut tramo, mut banda) = (0, 0u32);
    for i in [0usize, 2, 4, 6] {
        if vco <= frecuencia[i + 1] {
            tramo = i;
            banda = 3 - (i as u32 >> 1);
            break;
        }
    }
    let (x1, x2) = (frecuencia[tramo], frecuencia[tramo + 1]);
    let en = |y: &[[u64; 8]; 2]| interpolar(vco, x1, x2, y[juego][tramo], y[juego][tramo + 1]);
    let curva0 = en(&c.curva0);
    let curva2 = en(&c.curva2);
    let curva1 = en(&c.curva1) / 100;

    // Las ganancias proporcional e integral del bombeo de carga.
    let vco_por_ref = vco.wrapping_mul(1_000_000_000_000 / post);
    let temp = curva2.wrapping_mul(u64::from(4 - v2i));
    let escala1 = temp / 16_000;
    let escala2 = temp / 160;
    let escalado1 = 112_008_301u64.wrapping_mul(vco_por_ref / 100_000);
    let producto = curva0.wrapping_mul(curva1 / 1_000_000_000);
    let ajustado1 = 1_000_000_000_000u64.wrapping_mul(escalado1.checked_div(producto)?);
    let cp_int = (ajustado1.checked_div(escala1)?.wrapping_add(500_000_000_000) / 1_000_000_000_000).clamp(1, 127);
    let escalado_int = escala1.wrapping_mul(cp_int);
    let interpolado = curva1.wrapping_mul(escalado_int.wrapping_mul(curva0 / 1_000_000_000));
    let raiz = arriba(interpolado, vco_por_ref).wrapping_mul(1_000_000_000_000 / 55).isqrt();
    let escalado2 = arriba(vco_por_ref, 1_000_000);
    let ajustado2 = 1_460_281u64.wrapping_mul(arriba(raiz.wrapping_mul(escalado2), curva1));
    let cp_prop = arriba(ajustado2, escala2).clamp(1, 127);

    Some(Parametros {
        v2i,
        vco: banda,
        tx_clk_div,
        cp_int: cp_int as u32,
        cp_prop: cp_prop as u32,
        fracn_quot,
        fracn_rem,
        fraccionario: fracn_quot != 0 || fracn_rem != 0,
        multiplicador: (entero.saturating_sub(16) as u32).wrapping_mul(2),
    })
}

/// Las curvas de los PHY de Arc, con reloj de 100 MHz partido por 2.
pub const DG2: Curvas = Curvas {
    frecuencia: [
        [2_500_000_000, 3_000_000_000, 3_000_000_000, 3_500_000_000, 3_500_000_000, 4_000_000_000, 4_000_000_000, 5_000_000_000],
        [4_000_000_000, 4_600_000_000, 4_601_000_000, 5_400_000_000, 5_401_000_000, 6_600_000_000, 6_601_000_000, 8_001_000_000],
    ],
    curva0: [
        [34_149_871, 39_803_269, 36_034_544, 40_601_014, 35_646_940, 40_016_109, 35_127_987, 41_889_522],
        [70_000_000, 78_770_454, 70_451_838, 80_427_119, 70_991_400, 84_230_173, 72_945_921, 87_064_218],
    ],
    curva1: [
        [85_177_000_000_000, 79_385_227_160_000, 95_672_603_580_000, 88_857_207_160_000, 109_379_790_900_000, 103_528_193_900_000, 131_941_242_400_000, 117_279_000_000_000],
        [60_255_000_000_000, 55_569_000_000_000, 72_036_000_000_000, 69_509_000_000_000, 81_785_000_000_000, 731_030_000_000_000, 96_591_000_000_000, 69_077_000_000_000],
    ],
    curva2: [
        [2_186_930_000, 2_835_287_134, 2_395_395_343, 2_932_270_687, 2_351_887_545, 2_861_031_697, 2_294_149_152, 3_091_730_000],
        [4_560_000_000, 5_570_000_000, 4_610_000_000, 5_770_000_000, 4_670_000_000, 6_240_000_000, 4_890_000_000, 6_600_000_000],
    ],
};

/// Las de los C10, con reloj de 38,4 MHz.
pub const C10: Curvas = Curvas {
    frecuencia: DG2.frecuencia,
    curva0: [
        [41_174_500, 48_605_500, 42_973_700, 49_433_100, 42_408_600, 47_681_900, 40_297_400, 49_131_400],
        [82_056_800, 94_420_700, 82_323_400, 96_370_600, 81_273_300, 98_630_100, 81_728_700, 99_105_700],
    ],
    curva1: [
        [73_300_000_000_000, 66_000_000_000_000, 83_100_000_000_000, 75_300_000_000_000, 99_700_000_000_000, 92_300_000_000_000, 125_000_000_000_000, 110_000_000_000_000],
        [53_700_000_000_000, 47_700_000_000_000, 62_200_000_000_000, 54_400_000_000_000, 75_100_000_000_000, 63_400_000_000_000, 90_600_000_000_000, 76_300_000_000_000],
    ],
    curva2: [
        [2_415_790_000, 3_136_460_000, 2_581_990_000, 3_222_670_000, 2_529_330_000, 3_042_020_000, 2_336_970_000, 3_191_460_000],
        [4_808_390_000, 5_994_250_000, 4_832_730_000, 6_193_730_000, 4_737_700_000, 6_428_750_000, 4_779_200_000, 6_479_340_000],
    ],
};
