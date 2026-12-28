//! MPEG-4 parte 2 (ISO/IEC 14496-2) para UVD: perfiles simple y simple
//! avanzado. La cabecera VOL dice cómo leer cada VOP; lo que el firmware no
//! sabe (formas que no son rectángulos, sprites, partición de datos, más de 8
//! bits, estimación de complejidad y vídeo H.263 de cabecera corta) se niega.

use alloc::vec::Vec;

use controlador::fallo::Fallo;
use video_flujo::bits::{Lector, unidades};

use super::{Campos, Condiciones, Cuadro, Numeradas, TIPO_MPEG4, ZIGZAG, con_inicio, flujo_malo, imagen, macrobloques, sin_soporte};

/// Las matrices de la norma, en raster.
const INTRA: [u8; 64] = [
    8, 17, 18, 19, 21, 23, 25, 27, 17, 18, 19, 21, 23, 25, 27, 28, 20, 21, 22, 23, 24, 26, 28, 30, 21, 22, 23, 24, 26, 28, 30,
    32, 22, 23, 24, 26, 28, 30, 32, 35, 23, 24, 26, 28, 30, 32, 35, 38, 25, 26, 28, 30, 32, 35, 38, 41, 27, 28, 30, 32, 35,
    38, 41, 45,
];
const INTER: [u8; 64] = [
    16, 17, 18, 19, 20, 21, 22, 23, 17, 18, 19, 20, 21, 22, 23, 24, 18, 19, 20, 21, 22, 23, 24, 25, 19, 20, 21, 22, 23, 24,
    26, 27, 20, 21, 22, 23, 25, 26, 27, 28, 21, 22, 23, 24, 26, 27, 28, 30, 22, 23, 24, 26, 27, 28, 30, 31, 23, 24, 25, 27,
    28, 30, 31, 33,
];

#[derive(Clone, Copy)]
struct Capa {
    ancho: u32,
    alto: u32,
    resolucion: u16,
    entrelazado: bool,
    tipo_cuantizacion: bool,
    cuarto_de_pixel: bool,
    sin_marcas: bool,
    /// En el orden del flujo (zigzag).
    intra: [u8; 64],
    otra: [u8; 64],
}

#[derive(Default)]
pub struct Estado {
    capa: Option<Capa>,
    referencias: Numeradas,
}

/// Una matriz de la cabecera: valores en zigzag hasta un cero, y el último se
/// repite.
fn matriz(l: &mut Lector, norma: &[u8; 64]) -> [u8; 64] {
    if !l.si() {
        return core::array::from_fn(|i| norma[usize::from(ZIGZAG[i])]);
    }
    let mut m = [0u8; 64];
    let mut ultimo = 0;
    let mut sigue = true;
    for v in &mut m {
        if sigue {
            let leido = l.bits(8) as u8;
            if leido == 0 {
                sigue = false;
            } else {
                ultimo = leido;
            }
        }
        *v = ultimo;
    }
    m
}

fn capa(cuerpo: &[u8]) -> Result<Capa, Fallo> {
    let mut l = Lector::nuevo(cuerpo);
    // Acceso aleatorio y tipo de objeto.
    l.saltar(1 + 8);
    let mut version = 1;
    if l.si() {
        version = l.bits(4);
        l.saltar(3);
    }
    if l.bits(4) == 15 {
        l.saltar(16);
    }
    if l.si() {
        // Croma, poco retardo y, si los hay, los parámetros del VBV.
        l.saltar(2 + 1);
        if l.si() {
            l.saltar(15 + 1 + 15 + 1 + 15 + 1 + 3 + 11 + 1 + 15 + 1);
        }
    }
    if l.bits(2) != 0 {
        return Err(sin_soporte("UVD solo decodifica MPEG-4 rectangular"));
    }
    l.saltar(1);
    let resolucion = l.bits(16) as u16;
    l.saltar(1);
    if resolucion == 0 {
        return Err(flujo_malo("MPEG-4 con resolución de tiempo cero"));
    }
    if l.si() {
        l.saltar(bits_de_tiempo(resolucion));
    }
    l.saltar(1);
    let ancho = l.bits(13);
    l.saltar(1);
    let alto = l.bits(13);
    l.saltar(1);
    let entrelazado = l.si();
    // OBMC desactivado.
    l.saltar(1);
    if l.bits(if version == 1 { 1 } else { 2 }) != 0 {
        return Err(sin_soporte("UVD no decodifica sprites de MPEG-4"));
    }
    if l.si() {
        return Err(sin_soporte("UVD solo decodifica MPEG-4 de 8 bits"));
    }
    let tipo_cuantizacion = l.si();
    let (intra, otra) = if tipo_cuantizacion {
        (matriz(&mut l, &INTRA), matriz(&mut l, &INTER))
    } else {
        (core::array::from_fn(|i| INTRA[usize::from(ZIGZAG[i])]), core::array::from_fn(|i| INTER[usize::from(ZIGZAG[i])]))
    };
    let cuarto_de_pixel = version != 1 && l.si();
    if !l.si() {
        return Err(sin_soporte("UVD no decodifica MPEG-4 con estimación de complejidad"));
    }
    let sin_marcas = l.si();
    if l.si() {
        return Err(sin_soporte("UVD no decodifica MPEG-4 con partición de datos"));
    }
    if version != 1 {
        let prediccion_nueva = l.si();
        let reducida = l.si();
        if prediccion_nueva || reducida {
            return Err(sin_soporte("UVD no decodifica MPEG-4 con predicción nueva o resolución reducida"));
        }
    }
    if l.si() {
        return Err(sin_soporte("UVD no decodifica MPEG-4 escalable"));
    }
    l.fin().map_err(flujo_malo)?;
    if ancho == 0 || alto == 0 {
        return Err(flujo_malo("MPEG-4 de tamaño cero"));
    }
    Ok(Capa { ancho, alto, resolucion, entrelazado, tipo_cuantizacion, cuarto_de_pixel, sin_marcas, intra, otra })
}

fn bits_de_tiempo(resolucion: u16) -> u32 {
    (16 - resolucion.saturating_sub(1).leading_zeros()).max(1)
}

impl Estado {
    pub fn olvidar(&mut self) {
        self.referencias.olvidar();
    }

    pub fn cuadro(
        &mut self,
        cond: Condiciones,
        datos: &[u8],
        destino: u32,
        referencias: &[u32],
    ) -> Result<Cuadro, Fallo> {
        if cond.diez_bits {
            return Err(sin_soporte("MPEG-4 no se escribe en un destino P010"));
        }
        let mut tipo_vop = None;
        let mut enviar: Vec<&[u8]> = Vec::new();
        for u in unidades(datos) {
            let [codigo, cuerpo @ ..] = u else { continue };
            match *codigo {
                0x20..=0x2f => self.capa = Some(capa(cuerpo)?),
                0xb3 => enviar.push(u),
                0xb6 => {
                    let mut l = Lector::nuevo(cuerpo);
                    let tipo = l.bits(2) as u8;
                    l.fin().map_err(flujo_malo)?;
                    tipo_vop = Some(tipo);
                    enviar.push(u);
                }
                _ => {}
            }
        }
        let capa = self.capa.ok_or_else(|| flujo_malo("falta la cabecera VOL de MPEG-4"))?;
        let tipo = tipo_vop.ok_or_else(|| flujo_malo("el cuadro no trae un VOP (la cabecera corta no se admite)"))?;
        if tipo == 3 {
            return Err(sin_soporte("UVD no decodifica VOP de sprite"));
        }
        let anteriores = if tipo == 0 { &[] } else { referencias };
        let [antes, despues] = self.referencias.referencias(anteriores)?;
        let numero = self.referencias.anotar(destino);

        let mut c = Campos::default();
        c.u32(numero);
        c.u32(antes);
        c.u32(despues);
        c.u32(0);
        // Perfil simple avanzado, versión 5 y forma rectangular.
        c.bytes(&[0xf0, 0x5, 0, 0]);
        c.u16(capa.ancho as u16);
        c.u16(capa.alto as u16);
        c.u16(capa.resolucion);
        c.u16(0);
        c.u32(
            u32::from(capa.entrelazado) << 2
                | 1 << 3
                | 1 << 4
                | u32::from(capa.cuarto_de_pixel) << 5
                | 1 << 6
                | u32::from(capa.sin_marcas) << 7,
        );
        c.bytes(&[u8::from(capa.tipo_cuantizacion), 0, 0, 0]);
        c.bytes(&capa.intra);
        c.bytes(&capa.otra);

        let (ancho_mb, alto_mb) = macrobloques(capa.ancho, capa.alto);
        let dpb = imagen(capa.ancho, capa.alto) * 3 + ancho_mb * alto_mb * 64 + (ancho_mb * alto_mb * 32).next_multiple_of(64);
        Ok(Cuadro {
            tipo: TIPO_MPEG4,
            ancho: capa.ancho,
            alto: capa.alto,
            cuerpo: c.0,
            tabla: None,
            datos: con_inicio(enviar.into_iter()),
            dpb: dpb.max(30 << 20),
            contexto: 0,
            clave: tipo == 0,
        })
    }
}
