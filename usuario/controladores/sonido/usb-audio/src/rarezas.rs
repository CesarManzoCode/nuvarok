//! Lo que algunos modelos hacen distinto de la norma. Datos de `sound/usb/quirks.c`
//! e `implicit.c` de Linux (I-113).

use controlador::buses::usb::{AparatoUsb, Pedido, tipo};
use controlador::{Fallo, espera};

/// No contesta a la lectura de la frecuencia: no se le pregunta.
pub const SIN_LEER_FRECUENCIA: u16 = 1 << 0;
/// Pide una pausa entre pedidos de control (20 ms).
pub const PAUSA_LARGA: u16 = 1 << 1;
/// Igual, de 2 ms.
pub const PAUSA_CORTA: u16 = 1 << 2;
/// Y al cambiar de alternativa (50 ms).
pub const PAUSA_ALTERNATIVA: u16 = 1 << 3;
/// Antes de poner una alternativa hay que volver a la 0.
pub const DESDE_CERO: u16 = 1 << 4;
/// Algunos pedidos de sus mandos fallan y no importa.
pub const IGNORAR_ERRORES: u16 = 1 << 5;
/// Tocar su selector de reloj lo descompone.
pub const SIN_SELECTOR_RELOJ: u16 = 1 << 6;
/// La reproducción sigue el ritmo de su captura aunque no lo diga.
pub const RETRO_IMPLICITA: u16 = 1 << 7;
/// Siempre hay que mandarle la frecuencia, aunque ya la tenga.
pub const FRECUENCIA_SIEMPRE: u16 = 1 << 8;

struct Modelo {
    fabricante: u16,
    /// 0: todos los del fabricante.
    producto: u16,
    marcas: u16,
}

const fn m(fabricante: u16, producto: u16, marcas: u16) -> Modelo {
    Modelo { fabricante, producto, marcas }
}

const DESCOLGADOS: u16 = DESDE_CERO | PAUSA_ALTERNATIVA;

const MODELOS: &[Modelo] = &[
    m(0x001f, 0x0b21, DESCOLGADOS),
    m(0x001f, 0x0b23, DESCOLGADOS),
    m(0x0020, 0x0b21, DESCOLGADOS),
    m(0x0124, 0x0c21, DESCOLGADOS),
    m(0x0124, 0x0c36, DESCOLGADOS),
    m(0x0624, 0x3d3f, DESCOLGADOS),
    m(0x0bda, 0x8808, DESCOLGADOS),
    m(0x1237, 0x17b8, DESCOLGADOS),
    m(0x05ac, 0x110b, DESCOLGADOS),
    m(0x12d1, 0x3a07, DESCOLGADOS),
    m(0x041e, 0x3000, IGNORAR_ERRORES),
    m(0x06f8, 0xb000, IGNORAR_ERRORES),
    m(0x06f8, 0xd002, IGNORAR_ERRORES),
    m(0x08bb, 0x2702, IGNORAR_ERRORES),
    m(0x13e5, 0x0001, IGNORAR_ERRORES),
    m(0x2708, 0, IGNORAR_ERRORES),
    m(0x046d, 0, PAUSA_CORTA),
    m(0x046d, 0x0af7, PAUSA_CORTA | PAUSA_ALTERNATIVA),
    m(0x047f, 0, SIN_LEER_FRECUENCIA | PAUSA_LARGA),
    m(0x0644, 0, PAUSA_LARGA | PAUSA_ALTERNATIVA),
    m(0x23ba, 0, PAUSA_LARGA | PAUSA_ALTERNATIVA),
    m(0x0951, 0x16ad, PAUSA_CORTA),
    m(0x0b0e, 0x0349, PAUSA_CORTA),
    m(0x07fd, 0x000b, PAUSA_CORTA),
    m(0x1235, 0, SIN_SELECTOR_RELOJ),
    m(0x04e8, 0xa051, SIN_SELECTOR_RELOJ | PAUSA_CORTA),
    m(0x045e, 0, SIN_LEER_FRECUENCIA),
    m(0x1de7, 0, SIN_LEER_FRECUENCIA),
    m(0x03f0, 0x654a, SIN_LEER_FRECUENCIA),
    m(0x041e, 0x4080, SIN_LEER_FRECUENCIA),
    m(0x046d, 0x084c, SIN_LEER_FRECUENCIA | PAUSA_CORTA),
    m(0x046d, 0x08e5, SIN_LEER_FRECUENCIA),
    m(0x04d8, 0xfeea, SIN_LEER_FRECUENCIA),
    m(0x05a7, 0x1020, SIN_LEER_FRECUENCIA),
    m(0x05a3, 0x9420, SIN_LEER_FRECUENCIA),
    m(0x0763, 0x2084, SIN_LEER_FRECUENCIA),
    m(0x0c45, 0x6340, SIN_LEER_FRECUENCIA),
    m(0x0d8c, 0x0102, SIN_LEER_FRECUENCIA),
    m(0x1101, 0x0003, SIN_LEER_FRECUENCIA),
    m(0x1395, 0x740a, SIN_LEER_FRECUENCIA),
    m(0x1415, 0x2000, SIN_LEER_FRECUENCIA),
    m(0x0499, 0x1764, FRECUENCIA_SIEMPRE),
    m(0x0499, 0x1773, FRECUENCIA_SIEMPRE),
    m(0x0a73, 0x003a, FRECUENCIA_SIEMPRE),
    m(0x0499, 0x1506, RETRO_IMPLICITA),
    m(0x0499, 0x1509, RETRO_IMPLICITA),
    m(0x0499, 0x1516, RETRO_IMPLICITA),
    m(0x0fd9, 0x0070, RETRO_IMPLICITA),
    m(0x0fd9, 0x00a6, RETRO_IMPLICITA),
    m(0x1397, 0x0507, RETRO_IMPLICITA),
    m(0x1397, 0x0508, RETRO_IMPLICITA),
    m(0x1397, 0x0509, RETRO_IMPLICITA),
    m(0x1397, 0x0510, RETRO_IMPLICITA),
];

/// Modelos cuya reproducción sigue a una captura que no está junto a ella en los
/// descriptores: `(fabricante, producto, punto de captura, su interfaz)`.
const CAPTURA_DE_RITMO: &[(u16, u16, u8, u8)] = &[
    (0x0763, 0x2030, 0x81, 3),
    (0x0763, 0x2031, 0x81, 3),
    (0x0763, 0x2080, 0x81, 2),
    (0x0763, 0x2081, 0x81, 2),
    (0x2466, 0x8010, 0x81, 2),
    (0x31e9, 0x0001, 0x81, 2),
    (0x31e9, 0x0002, 0x81, 2),
    (0x0499, 0x172f, 0x81, 2),
    (0x0d9a, 0x00df, 0x81, 2),
    (0x19f7, 0x000a, 0x84, 3),
    (0x22f0, 0x0006, 0x81, 3),
    (0x1686, 0xf029, 0x82, 2),
    (0x2466, 0x8003, 0x86, 2),
    (0x0499, 0x172a, 0x86, 2),
];

pub struct Rarezas {
    marcas: u16,
    pub captura_de_ritmo: Option<(u8, u8)>,
}

impl Rarezas {
    pub fn de(fabricante: u16, producto: u16) -> Rarezas {
        let marcas = MODELOS
            .iter()
            .filter(|x| x.fabricante == fabricante && (x.producto == 0 || x.producto == producto))
            .fold(0, |a, x| a | x.marcas);
        let captura_de_ritmo = CAPTURA_DE_RITMO.iter().find(|x| x.0 == fabricante && x.1 == producto).map(|x| (x.2, x.3));
        Rarezas { marcas, captura_de_ritmo }
    }

    pub fn tiene(&self, marca: u16) -> bool {
        self.marcas & marca != 0
    }

    pub fn tras_control(&self) {
        if self.tiene(PAUSA_LARGA) {
            espera::pausa_ms(20);
        } else if self.tiene(PAUSA_CORTA) {
            espera::pausa_ms(2);
        }
    }

    pub fn tras_alternativa(&self) {
        if self.tiene(PAUSA_ALTERNATIVA) {
            espera::pausa_ms(50);
        }
    }
}

/// Los C-Media CM106 y CM6206 arrancan sin sus salidas de línea: sus registros
/// se escriben con un informe HID (`SET_REPORT`) al punto 0.
pub fn preparar_modelo(aparato: &dyn AparatoUsb) -> Result<bool, Fallo> {
    let registros: &[(u8, u16)] = match (aparato.fabricante(), aparato.producto()) {
        (0x10f5, 0x0200) => &[(2, 0x8004)],
        (0x0d8c, 0x0102) | (0x0ccd, 0x00b1) => &[(0, 0x2004), (1, 0x3000), (2, 0xf800), (3, 0x143f), (4, 0x0000), (5, 0x3000)],
        _ => return Ok(false),
    };
    for &(registro, valor) in registros {
        let [bajo, alto] = valor.to_le_bytes();
        let pedido = Pedido { tipo: tipo::CLASE | tipo::PUNTO, pedido: 0x09, valor: 0, indice: 0 };
        aparato.control_salida(pedido, &[0x20, bajo, alto, registro], 1000)?;
    }
    Ok(true)
}
