//! Aparatos que no cumplen la norma en algo, y qué se hace con cada uno. Los
//! identificadores y su defecto son hechos publicados de cada aparato (I-065).

/// Qué tiene de particular un aparato.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Particular {
    /// Contesta basura si se le habla apenas tiene dirección: en los reintentos
    /// se le da tiempo.
    pub tarda: bool,
    /// Se cuelga o se desconecta en U1, U2 o L1.
    pub sin_ahorro: bool,
    /// Se cuelga al pedirle el BOS.
    pub sin_bos: bool,
    /// Rechaza o se cuelga con `SET_INTERFACE`.
    pub sin_alternar: bool,
    /// Solo contesta los textos si se le piden 255 bytes.
    pub texto_255: bool,
    /// Elige cómo portarse según cómo se le pide la configuración: espera el
    /// primer pedido de 255 bytes.
    pub configuracion_255: bool,
    /// Necesita un respiro tras cada transferencia de control.
    pub control_lento: bool,
}

const TARDA: &[(u16, u16)] = &[
    (0x03f0, 0x3f40),
    (0x046d, 0x082d),
    (0x046d, 0x0841),
    (0x046d, 0x0843),
    (0x046d, 0x0847),
    (0x046d, 0x0848),
    (0x046d, 0x0853),
    (0x046d, 0x085b),
    (0x046d, 0x085c),
    (0x046d, 0xc122),
    (0x067b, 0x2731),
    (0x0781, 0x5596),
    (0x0781, 0x55a3),
    (0x090c, 0x1000),
    (0x090c, 0x2000),
    (0x0951, 0x1666),
    (0x1b1c, 0x1b13),
    (0x1b1c, 0x1b15),
    (0x1b1c, 0x1b20),
    (0x1b1c, 0x1b33),
    (0x1b1c, 0x1b36),
    (0x1b1c, 0x1b38),
];

const SIN_AHORRO: &[(u16, u16)] = &[
    (0x045e, 0x07c6),
    (0x046d, 0x0825),
    (0x046d, 0x086c),
    (0x04e8, 0x6200),
    (0x04f3, 0x0381),
    (0x056e, 0x0131),
    (0x056e, 0x0132),
    (0x05e3, 0x0612),
    (0x05e3, 0x0616),
    (0x067b, 0x2731),
    (0x0781, 0x5583),
    (0x0781, 0x5591),
    (0x0781, 0x55ae),
    (0x0853, 0x011b),
    (0x0951, 0x1666),
    (0x0951, 0x173c),
    (0x0930, 0x1408),
    (0x0bda, 0x0487),
    (0x0bda, 0x8153),
    (0x0fce, 0x0dde),
    (0x1532, 0x0e05),
    (0x17ef, 0x720c),
    (0x17ef, 0x721e),
    (0x17ef, 0xa387),
    (0x17ef, 0xa391),
    (0x17ef, 0xa392),
    (0x1de1, 0xc102),
    (0x1edb, 0xbd3b),
    (0x1edb, 0xbd4f),
    (0x1f75, 0x0917),
    (0x2109, 0x0711),
    (0x2109, 0x2817),
    (0x2386, 0x3114),
    (0x2386, 0x3119),
    (0x2386, 0x350e),
    (0x2ca3, 0x0031),
    (0x2ce3, 0x9563),
    (0x413c, 0xb062),
];

const SIN_BOS: &[(u16, u16)] = &[(0x07ca, 0x2553), (0x0b05, 0x1ab9), (0x0fd9, 0x009b), (0x2b89, 0x5871), (0x32ed, 0x0401)];
const SIN_ALTERNAR: &[(u16, u16)] = &[(0x0971, 0x2000), (0x1bc3, 0x0003)];
const TEXTO_255: &[(u16, u16)] = &[(0x03f0, 0x0701), (0x0638, 0x0a13), (0x10d6, 0x2200)];
const CONFIGURACION_255: &[(u16, u16)] = &[
    (0x03f0, 0x02cc),
    (0x03f0, 0x06be),
    (0x1532, 0x0576),
    (0x1532, 0x0577),
    (0x1532, 0x0579),
    (0x1532, 0x057a),
    (0x2563, 0x0575),
    (0x3537, 0x10a0),
];
const CONTROL_LENTO: &[(u16, u16)] = &[
    (0x05f3, 0x0007),
    (0x05f3, 0x0081),
    (0x09a1, 0x0028),
    (0x1b1c, 0x1b13),
    (0x1b1c, 0x1b15),
    (0x1b1c, 0x1b20),
    (0x1b1c, 0x1b38),
];

impl Particular {
    pub fn de(fabricante: u16, producto: u16) -> Particular {
        let esta = |lista: &[(u16, u16)]| lista.contains(&(fabricante, producto));
        Particular {
            tarda: esta(TARDA),
            sin_ahorro: esta(SIN_AHORRO),
            sin_bos: esta(SIN_BOS),
            sin_alternar: esta(SIN_ALTERNAR),
            texto_255: esta(TEXTO_255),
            configuracion_255: esta(CONFIGURACION_255),
            control_lento: esta(CONTROL_LENTO),
        }
    }
}

/// El concentrador tarda más en reiniciar un puerto (Terminus Technology).
pub fn reinicio_lento(fabricante: u16, producto: u16) -> bool {
    (fabricante, producto) == (0x1a40, 0x0101)
}
