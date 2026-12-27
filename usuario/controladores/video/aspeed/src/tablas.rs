//! Los modos que la gráfica conoce (a 60 Hz) con su reloj ya partido en los
//! tres bytes de la PLL, y el número de modo que lee la consola remota.

/// Un modo de la tabla.
#[derive(Clone, Copy)]
pub struct Modo {
    pub ancho: u32,
    pub alto: u32,
    pub h_total: u32,
    pub h_frente: u32,
    pub h_pulso: u32,
    pub v_total: u32,
    pub v_frente: u32,
    pub v_pulso: u32,
    /// Borde alrededor de la imagen, en píxeles y líneas.
    pub borde: u32,
    pub h_positivo: bool,
    pub v_positivo: bool,
    pub reloj_khz: u32,
    /// CRC0, CRC1 y el dato de CRBB: igual en todas las generaciones para los
    /// relojes de estos modos, salvo donde `pll_6` dice otra cosa.
    pub pll: [u8; 3],
    /// Desde la sexta generación.
    pub pll_6: [u8; 3],
    /// Índice de refresco y número de modo del BIOS de video.
    pub refresco: u8,
    pub numero: u8,
    /// Lleva sus medidas en CR91 a CR97.
    pub nuevo: bool,
    /// Adelanta la lectura desde la sexta generación.
    pub adelanto: bool,
    /// Solo con pantalla ancha.
    pub ancha: bool,
}

#[allow(clippy::too_many_arguments)]
const fn m(
    ancho: u32,
    alto: u32,
    h: [u32; 3],
    v: [u32; 3],
    signos: (bool, bool),
    reloj_khz: u32,
    pll: [u8; 3],
    refresco: u8,
    numero: u8,
) -> Modo {
    Modo {
        ancho,
        alto,
        h_total: h[0],
        h_frente: h[1],
        h_pulso: h[2],
        v_total: v[0],
        v_frente: v[1],
        v_pulso: v[2],
        borde: 0,
        h_positivo: signos.0,
        v_positivo: signos.1,
        reloj_khz,
        pll,
        pll_6: pll,
        refresco,
        numero,
        nuevo: false,
        adelanto: false,
        ancha: false,
    }
}

const fn ancho(mut x: Modo, adelanto: bool) -> Modo {
    x.nuevo = true;
    x.ancha = true;
    x.adelanto = adelanto;
    x
}

const P: (bool, bool) = (true, true);
const N: (bool, bool) = (false, false);
/// Horizontal negativo y vertical positivo, y al revés.
const NP: (bool, bool) = (false, true);

pub const MODOS: &[Modo] = &[
    Modo { borde: 8, ..m(640, 480, [800, 8, 96], [525, 2, 2], N, 25_175, [0x2c, 0xe7, 0x03], 1, 0x2e) },
    m(800, 600, [1056, 40, 128], [628, 1, 4], P, 40_000, [0xee, 0x67, 0x01], 2, 0x30),
    m(1024, 768, [1344, 24, 136], [806, 3, 6], N, 65_000, [0x80, 0x64, 0x00], 1, 0x31),
    m(1280, 1024, [1688, 48, 112], [1066, 1, 3], P, 108_000, [0x8e, 0x62, 0x00], 1, 0x32),
    m(1600, 1200, [2160, 64, 192], [1250, 1, 3], P, 162_000, [0x6a, 0x22, 0x00], 1, 0x33),
    ancho(m(1280, 800, [1440, 48, 32], [823, 3, 6], NP, 71_000, [0x47, 0x6c, 0x80], 1, 0x35), true),
    ancho(m(1360, 768, [1792, 64, 112], [795, 3, 6], P, 85_500, [0x32, 0x67, 0x80], 1, 0x39), false),
    ancho(m(1440, 900, [1600, 48, 32], [926, 3, 6], NP, 88_750, [0x25, 0x65, 0x80], 1, 0x36), true),
    ancho(Modo { pll_6: [0x58, 0x01, 0x42], ..m(1680, 1050, [1840, 48, 32], [1080, 3, 6], NP, 119_000, [0x77, 0x58, 0x80], 1, 0x37) }, true),
    ancho(m(1600, 900, [1760, 48, 32], [926, 3, 5], NP, 97_750, [0x6a, 0x6d, 0x80], 1, 0x3a), true),
    ancho(m(1920, 1080, [2200, 88, 44], [1125, 4, 5], P, 148_500, [0x1f, 0x45, 0x80], 1, 0x38), true),
    ancho(m(1920, 1200, [2080, 48, 32], [1235, 3, 6], NP, 154_000, [0x4d, 0x4c, 0x80], 1, 0x34), true),
];

/// La tabla de texto de color verdadero: MISC, SEQ 1 a 4, AR 0 a 19 y GR 0 a 8.
pub const MISC: u8 = 0x2f;
pub const SEQ: [u8; 4] = [0x01, 0x0f, 0x00, 0x0e];
pub const AR: [u8; 20] = [0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f, 0x01, 0x00, 0x00, 0x00];
pub const GR: [u8; 9] = [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x05, 0x0f, 0xff];
