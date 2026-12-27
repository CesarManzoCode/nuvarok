//! Los aparatos que se apartan de la especificación, por fabricante y producto.

/// No se le piden los mínimos y máximos de la negociación.
pub const SIN_MIN_MAX: u32 = 1 << 1;
/// Cabecera propia de las iSight de Apple: un paquete por imagen.
pub const ISIGHT: u32 = 1 << 2;
/// No alterna el bit de cuadro: el fin lo marca EOF.
pub const SIN_FID: u32 = 1 << 3;
/// Pide menos ancho de banda del que usa: se calcula.
pub const ANCHO_DE_BANDA: u32 = 1 << 5;
/// Solo sirve su intervalo por defecto.
pub const UN_INTERVALO: u32 = 1 << 7;
/// Olvida los controles al empezar a transmitir.
pub const REPONER_CONTROLES: u32 = 1 << 8;
/// Dice YUY2 y manda gris de 8 bits con el doble de ancho.
pub const ES_GRIS: u32 = 1 << 9;
/// Dice mal los bits por punto.
pub const BPP_DEL_FORMATO: u32 = 1 << 10;
/// Hay que poner la alternativa dos veces para que despierte.
pub const DESPERTAR_AL_ELEGIR: u32 = 1 << 11;
/// Tras dormir no vuelve si no se reinicia.
pub const REINICIAR_AL_DESPERTAR: u32 = 1 << 12;
/// No marca el final de los cuadros MJPEG.
pub const MJPEG_SIN_EOF: u32 = 1 << 13;
/// Contesta la negociación con el índice de formato corrido (Cam Link 4K).
pub const INDICE_CORRIDO: u32 = 1 << 14;

pub struct Rareza {
    pub rarezas: u32,
    /// Versión de la clase que de verdad habla, si dice otra.
    pub version: Option<u16>,
}

/// `(fabricante, producto, rarezas, versión)`.
const TABLA: &[(u16, u16, u32, u16)] = &[
    (0x03f0, 0xe207, SIN_FID, 0),
    (0x0408, 0x4033, 0, 0x010a),
    (0x0408, 0x4035, 0, 0x010a),
    (0x0416, 0xa91a, SIN_MIN_MAX, 0),
    (0x0458, 0x706e, SIN_MIN_MAX, 0),
    (0x045e, 0x00f8, SIN_MIN_MAX, 0),
    (0x045e, 0x0723, SIN_MIN_MAX, 0),
    (0x046d, 0x0821, DESPERTAR_AL_ELEGIR, 0),
    (0x046d, 0x0823, DESPERTAR_AL_ELEGIR, 0),
    (0x046d, 0x082d, REPONER_CONTROLES, 0),
    (0x046d, 0x087c, REINICIAR_AL_DESPERTAR, 0),
    (0x046d, 0x089b, REINICIAR_AL_DESPERTAR, 0),
    (0x046d, 0x08d3, REINICIAR_AL_DESPERTAR, 0),
    (0x04f2, 0xb071, UN_INTERVALO, 0),
    (0x058f, 0x3820, SIN_MIN_MAX, 0),
    (0x05ac, 0x8501, SIN_MIN_MAX | ISIGHT, 0),
    (0x05c8, 0x0403, ANCHO_DE_BANDA, 0),
    (0x05e3, 0x0505, SIN_FID, 0),
    (0x06f8, 0x300c, ANCHO_DE_BANDA, 0),
    (0x07ca, 0x1515, 0, 0x0110),
    (0x0ac8, 0x332d, ANCHO_DE_BANDA, 0),
    (0x0ac8, 0x3410, ANCHO_DE_BANDA, 0),
    (0x0ac8, 0x3420, ANCHO_DE_BANDA, 0),
    (0x0bd3, 0x0555, SIN_MIN_MAX, 0),
    (0x0c45, 0x6366, MJPEG_SIN_EOF, 0),
    (0x0e8d, 0x0004, SIN_MIN_MAX, 0),
    (0x0fd9, 0x0066, INDICE_CORRIDO, 0),
    (0x13d3, 0x5103, SIN_FID, 0),
    (0x152d, 0x0310, SIN_MIN_MAX, 0),
    (0x16d0, 0x0ed1, MJPEG_SIN_EOF, 0),
    (0x174f, 0x5212, SIN_FID, 0),
    (0x174f, 0x5931, SIN_FID, 0),
    (0x174f, 0x8a12, SIN_FID, 0),
    (0x174f, 0x8a31, SIN_FID, 0),
    (0x174f, 0x8a33, SIN_FID, 0),
    (0x174f, 0x8a34, SIN_FID, 0),
    (0x17dc, 0x0202, SIN_FID, 0),
    (0x17ef, 0x480b, SIN_FID, 0),
    (0x1871, 0x0306, SIN_MIN_MAX, 0),
    (0x18ec, 0x3188, SIN_MIN_MAX, 0),
    (0x18ec, 0x3288, SIN_MIN_MAX, 0),
    (0x1b3b, 0x2951, SIN_MIN_MAX, 0),
    (0x1b3f, 0x2002, SIN_MIN_MAX, 0),
    (0x1bcf, 0x0b40, 0, 0x010a),
    (0x1c4f, 0x3000, SIN_MIN_MAX, 0),
    (0x1fc9, 0x009b, SIN_MIN_MAX, 0),
    (0x2833, 0x0201, ES_GRIS, 0),
    (0x2833, 0x0211, ES_GRIS, 0),
    (0x29fe, 0x4d53, BPP_DEL_FORMATO, 0),
];

pub fn de(fabricante: u16, producto: u16) -> Rareza {
    TABLA
        .iter()
        .find(|(f, p, ..)| *f == fabricante && *p == producto)
        .map_or(Rareza { rarezas: 0, version: None }, |&(_, _, rarezas, v)| Rareza { rarezas, version: (v != 0).then_some(v) })
}
