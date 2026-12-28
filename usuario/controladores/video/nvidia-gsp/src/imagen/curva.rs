//! Las curvas y matrices de color de la pantalla, en el formato de Turing en
//! adelante.

use alloc::rc::Rc;
use alloc::vec::Vec;

use controlador::familias::video::{Codificacion, Colorimetria, Gama};
use controlador::{Causa, Fallo};

use crate::memoria::{BuferVideo, Video};

/// Pasos de una curva; hay una entrada más, para interpolar la última.
pub const ENTRADAS: usize = 1024;
const CABECERA: usize = 0x20;
const LARGO: u64 = (CABECERA + (ENTRADAS + 1) * 8) as u64;
/// Lo que se le dice al motor: cuenta también la cabecera, de cuatro entradas.
pub const MEDIDA: u32 = (4 + ENTRADAS + 1) as u32;

pub struct Curva {
    memoria: BuferVideo,
}

impl Curva {
    pub fn direccion(&self) -> u64 {
        self.memoria.inicio()
    }

    fn armar(video: &Rc<Video>, mut valor: impl FnMut(usize) -> [u16; 3]) -> Result<Curva, Fallo> {
        let memoria = video.reservar(LARGO, 0x1000)?;
        for n in 0..=ENTRADAS {
            let [r, v, a] = valor(n.min(ENTRADAS - 1));
            memoria.escribir64(CABECERA + n * 8, u64::from(r) | u64::from(v) << 16 | u64::from(a) << 32);
        }
        video.asentar();
        Ok(Curva { memoria })
    }

    /// Lo que entra sale igual, en coma flotante de 16 bits: la de entrada de
    /// una ventana.
    pub fn identidad_entrada(video: &Rc<Video>) -> Result<Curva, Fallo> {
        Curva::armar(video, |n| [medio(recta(n)); 3])
    }

    /// La de salida de una cabeza; sin `gama`, la identidad.
    pub fn salida(video: &Rc<Video>, gama: Option<&Gama>) -> Result<Curva, Fallo> {
        let Some(g) = gama else { return Curva::armar(video, |n| [recta(n); 3]) };
        Curva::armar(video, |n| [&g.rojo, &g.verde, &g.azul].map(|c| estirar(c, n)))
    }
}

/// Comprueba que una gama se pueda poner.
pub fn revisar(g: &Gama) -> Result<(), Fallo> {
    let n = g.rojo.len();
    if n < 2 || n > ENTRADAS || g.verde.len() != n || g.azul.len() != n {
        return Err(Fallo::nuevo(Causa::Argumento, alloc::format!("una gama de {}, {} y {} entradas: van de 2 a {} e iguales", n, g.verde.len(), g.azul.len(), ENTRADAS)));
    }
    Ok(())
}

fn recta(n: usize) -> u16 {
    (n * 65_535 / (ENTRADAS - 1)) as u16
}

/// El valor `n` de `ENTRADAS` de una curva con menos puntos.
fn estirar(c: &[u16], n: usize) -> u16 {
    let ultimo = c.len().saturating_sub(1);
    let lugar = n * ultimo;
    let (i, resto) = (lugar / (ENTRADAS - 1), lugar % (ENTRADAS - 1));
    let de = |i: usize| c.get(i.min(ultimo)).map_or(0, |v| i64::from(*v));
    let (a, b) = (de(i), de(i + 1));
    (a + (b - a) * resto as i64 / (ENTRADAS as i64 - 1)) as u16
}

/// `v / 65536` en coma flotante de 16 bits.
fn medio(v: u16) -> u16 {
    if v == 0 {
        return 0;
    }
    let alto = 15 - v.leading_zeros() as i32;
    // El 1 más alto queda implícito y siguen 10 bits.
    let exponente = alto - 16 + 15;
    if exponente <= 0 {
        // Subnormal: la unidad vale 2^-24.
        return v << 8;
    }
    let mantisa = if alto > 10 { u32::from(v) >> (alto - 10) } else { u32::from(v) << (10 - alto) } & 0x3ff;
    (exponente as u32) as u16 * 0x400 + mantisa as u16
}

/// Una fila es rojo, verde, azul y constante, con 16 bits de fracción en complemento a dos.
pub type Matriz = [[u32; 4]; 3];

/// Los 21 bits de un coeficiente de la salida; los dos últimos no se usan.
const BITS_COEFICIENTE: u32 = 0x1f_fffc;

/// La matriz de color de un cambio (32 bits de fracción) como la pide la salida.
pub fn matriz(m: &[i64; 9]) -> Result<Matriz, Fallo> {
    let mut r = [[0; 4]; 3];
    for (fila, m) in r.iter_mut().zip(m.chunks_exact(3)) {
        for (c, v) in fila.iter_mut().zip(m) {
            let corto = (v >> 16) + 2;
            // Entre -16 y 16, que es lo que cabe.
            if !(-(1 << 20)..1 << 20).contains(&corto) {
                return Err(Fallo::nuevo(Causa::Argumento, "un coeficiente de la matriz de color no cabe"));
            }
            *c = corto as u32 & BITS_COEFICIENTE;
        }
    }
    Ok(r)
}

/// Cómo salen los colores por el cable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Salida {
    pub ycc: Option<Colorimetria>,
    pub limitado: bool,
    pub a_la_mitad: bool,
}

impl Salida {
    pub fn de(codificacion: Codificacion, colorimetria: Colorimetria, alto: u32, limitado: bool) -> Salida {
        let ycc = match codificacion {
            Codificacion::Automatica | Codificacion::Rgb => None,
            _ => Some(match colorimetria {
                // CTA-861: las de definición normal van en BT.601.
                Colorimetria::Normal if alto < 720 => Colorimetria::Bt601,
                Colorimetria::Normal | Colorimetria::DciP3 => Colorimetria::Bt709,
                c => c,
            }),
        };
        Salida { ycc, limitado: limitado || ycc.is_some(), a_la_mitad: codificacion == Codificacion::Ycc420 }
    }

    /// El código de espacio de color del motor.
    pub fn espacio(&self) -> u32 {
        match self.ycc {
            None => 0,
            Some(Colorimetria::Bt601) => 1,
            Some(Colorimetria::Bt2020) => 3,
            Some(_) => 2,
        }
    }

    /// De RGB a lo que sale, o `None` si sale igual. En YCbCr las filas son Cr, Y y Cb.
    pub fn conversion(&self) -> Option<Matriz> {
        Some(match self.ycc {
            None if !self.limitado => return None,
            None => [[0xdb04, 0, 0, 0x1000], [0, 0xdb04, 0, 0x1000], [0, 0, 0xdb04, 0x1000]],
            Some(Colorimetria::Bt601) => {
                [[0x7000, 0x1f_a234, 0x1f_edc8, 0x8000], [0x417c, 0x8090, 0x18f8, 0x1000], [0x1f_da34, 0x1f_b5cc, 0x7000, 0x8000]]
            }
            Some(Colorimetria::Bt2020) => {
                [[0x7000, 0x1f_9900, 0x1f_f700, 0x8000], [0x3988, 0x947c, 0xcfc, 0x1000], [0x1f_e0b8, 0x1f_af44, 0x7000, 0x8000]]
            }
            Some(_) => {
                [[0x7000, 0x1f_9a44, 0x1f_f5bc, 0x8000], [0x2e90, 0x9ca4, 0xfd0, 0x1000], [0x1f_e654, 0x1f_a9a8, 0x7000, 0x8000]]
            }
        })
    }

    /// Entre qué valores se recorta el verde (o Y) y los otros dos, de 12 bits.
    pub fn recorte(&self) -> [u32; 2] {
        match (self.limitado, self.ycc) {
            (false, _) => [0xfff << 16; 2],
            (true, None) => [0xeb0 << 16 | 0x100; 2],
            (true, Some(_)) => [0xeb0 << 16 | 0x100, 0xf00 << 16 | 0x100],
        }
    }
}

/// De YCbCr a RGB en una ventana: Cr, Y y Cb por fila, y la constante. Sin
/// decir otra cosa, BT.709.
pub fn entrada_ycc(bits: u8, completo: bool, c: Colorimetria) -> [u32; 12] {
    match (c, completo, bits) {
        (Colorimetria::Bt601, false, _) => [0x19a2e, 0x12b3f, 0, 0x1f_2035, 0x1f_2f11, 0x12b3f, 0x1f_9b51, 0x881b, 0, 0x12b3f, 0x2066e, 0x1e_ea15],
        (Colorimetria::Bt601, true, 10) => [0x16742, 0x1003f, 0, 0x1f_4cb9, 0x1f_4901, 0x1003f, 0x1f_a7d1, 0x8753, 0, 0x1003f, 0x1c612, 0x1f_1d69],
        (Colorimetria::Bt601, true, 12..) => [0x166ff, 0x1000f, 0, 0x1f_4c97, 0x1f_4924, 0x1000f, 0x1f_a7e2, 0x876c, 0, 0x1000f, 0x1c5bc, 0x1f_1d3e],
        (Colorimetria::Bt601, true, _) => [0x16850, 0x10100, 0, 0x1f_4d40, 0x1f_4878, 0x10100, 0x1f_a78f, 0x86ed, 0, 0x10100, 0x1c767, 0x1f_1e14],
        (Colorimetria::Bt2020, false, _) => [0x1af6b, 0x12b3f, 0, 0x1f_1596, 0x1f_58d7, 0x12b3f, 0x1f_cfdb, 0x58f3, 0, 0x12b3f, 0x2266f, 0x1e_da14],
        (Colorimetria::Bt2020, true, 10) => [0x179dc, 0x1003f, 0, 0x1f_4370, 0x1f_6d98, 0x1003f, 0x1f_d5d5, 0x5e1a, 0, 0x1003f, 0x1e21a, 0x1f_0f6b],
        (Colorimetria::Bt2020, true, 12..) => [0x17996, 0x1000f, 0, 0x1f_434d, 0x1f_6db3, 0x1000f, 0x1f_d5dd, 0x5e2c, 0, 0x1000f, 0x1e1c0, 0x1f_0f3e],
        (Colorimetria::Bt2020, true, _) => [0x17af9, 0x10100, 0, 0x1f_43ff, 0x1f_6d2a, 0x10100, 0x1f_d5b6, 0x5dd3, 0, 0x10100, 0x1e385, 0x1f_1021],
        (_, false, _) => [0x1ccb7, 0x12b3c, 0, 0x1f_06f1, 0x1f_770c, 0x12b3c, 0x1f_c933, 0x4d2d, 0, 0x12b3c, 0x21edd, 0x1e_ddde],
        (_, true, 10) => [0x19385, 0x1003c, 0, 0x1f_36a3, 0x1f_880d, 0x1003c, 0x1f_d000, 0x53cf, 0, 0x1003c, 0x1db78, 0x1f_12bb],
        (_, true, 12..) => [0x19339, 0x1000c, 0, 0x1f_367d, 0x1f_8823, 0x1000c, 0x1f_d009, 0x53df, 0, 0x1000c, 0x1db1f, 0x1f_128e],
        (_, true, _) => [0x194b4, 0x100fd, 0, 0x1f_373a, 0x1f_87b3, 0x100fd, 0x1f_cfdc, 0x5390, 0, 0x100fd, 0x1dcde, 0x1f_136e],
    }
}

pub const IDENTIDAD: [u32; 12] = [0x1_0000, 0, 0, 0, 0, 0x1_0000, 0, 0, 0, 0, 0x1_0000, 0];

/// Los doce valores de una matriz, por filas.
pub fn en_fila(m: &Matriz) -> Vec<u32> {
    m.iter().flatten().copied().collect()
}
