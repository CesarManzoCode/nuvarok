//! MPEG-2 (ITU-T H.262) para UVD: cabeceras de secuencia, de imagen y sus
//! extensiones, matrices de cuantización y rebanadas. MPEG-1 no.

use alloc::vec::Vec;

use controlador::fallo::Fallo;
use video_flujo::bits::{Lector, unidades};

use super::{
    ALTERNO, Campos, Condiciones, Cuadro, Numeradas, TIPO_MPEG2, ZIGZAG, con_inicio, flujo_malo, imagen, sin_soporte,
};

#[derive(Default)]
pub struct Estado {
    ancho: u32,
    alto: u32,
    /// En el orden del flujo (zigzag); `None` mientras rigen las de la norma.
    intra: Option<[u8; 64]>,
    otra: Option<[u8; 64]>,
    referencias: Numeradas,
}

/// Una matriz de la cabecera, si la trae.
fn matriz(l: &mut Lector) -> Option<[u8; 64]> {
    l.si().then(|| core::array::from_fn(|_| l.bits(8) as u8))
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
            return Err(sin_soporte("MPEG-2 no se escribe en un destino P010"));
        }
        let mut tipo_imagen = 0;
        let mut extension = None;
        let mut rebanadas: Vec<&[u8]> = Vec::new();
        for u in unidades(datos) {
            let [codigo, cuerpo @ ..] = u else { continue };
            let mut l = Lector::nuevo(cuerpo);
            match *codigo {
                0xb3 => {
                    let (ancho, alto) = (l.bits(12), l.bits(12));
                    l.saltar(4 + 4 + 18 + 1 + 10 + 1);
                    (self.intra, self.otra) = (matriz(&mut l), matriz(&mut l));
                    l.fin().map_err(flujo_malo)?;
                    (self.ancho, self.alto) = (ancho, alto);
                }
                0xb5 => match l.bits(4) {
                    1 => {
                        l.saltar(8 + 1);
                        if l.bits(2) != 1 {
                            return Err(sin_soporte("UVD solo decodifica MPEG-2 4:2:0"));
                        }
                        let (h, v) = (l.bits(2), l.bits(2));
                        l.fin().map_err(flujo_malo)?;
                        self.ancho = (self.ancho & 0xfff) | h << 12;
                        self.alto = (self.alto & 0xfff) | v << 12;
                    }
                    3 => {
                        if let Some(m) = matriz(&mut l) {
                            self.intra = Some(m);
                        }
                        if let Some(m) = matriz(&mut l) {
                            self.otra = Some(m);
                        }
                        l.fin().map_err(flujo_malo)?;
                    }
                    8 => {
                        // f_code, precisión, estructura y las banderas.
                        let codigos: [u8; 4] = core::array::from_fn(|_| l.bits(4) as u8);
                        let precision = l.bits(2) as u8;
                        let estructura = l.bits(2) as u8;
                        let banderas: [u8; 6] = core::array::from_fn(|_| l.bits(1) as u8);
                        l.fin().map_err(flujo_malo)?;
                        extension = Some((codigos, precision, estructura, banderas));
                    }
                    _ => {}
                },
                0x00 => {
                    l.saltar(10);
                    tipo_imagen = l.bits(3) as u8;
                    l.fin().map_err(flujo_malo)?;
                }
                0x01..=0xaf => rebanadas.push(u),
                _ => {}
            }
        }
        if self.ancho == 0 || self.alto == 0 {
            return Err(flujo_malo("falta la cabecera de secuencia de MPEG-2"));
        }
        if !(1..=3).contains(&tipo_imagen) {
            return Err(flujo_malo("el cuadro no trae una cabecera de imagen I, P o B"));
        }
        let Some((codigos, precision, estructura, banderas)) = extension else {
            return Err(sin_soporte("sin extensión de imagen es MPEG-1, que no se decodifica"));
        };
        if rebanadas.is_empty() {
            return Err(flujo_malo("el cuadro no trae rebanadas"));
        }
        let [primera, fija, ocultos, escala, vlc, alterno] = banderas;

        let anteriores = if tipo_imagen == 1 { &[] } else { referencias };
        let [antes, despues] = self.referencias.referencias(anteriores)?;
        let numero = self.referencias.anotar(destino);

        // El firmware quiere las matrices en el recorrido de la imagen.
        let recorrido = if alterno != 0 { &ALTERNO } else { &ZIGZAG };
        let reordenada = |m: &[u8; 64]| {
            let mut raster = [0u8; 64];
            for (&destino, &v) in ZIGZAG.iter().zip(m) {
                raster[usize::from(destino)] = v;
            }
            core::array::from_fn::<u8, 64, _>(|i| raster[usize::from(recorrido[i])])
        };

        let mut c = Campos::default();
        c.u32(numero);
        c.u32(antes);
        c.u32(despues);
        c.bytes(&[u8::from(self.intra.is_some()), u8::from(self.otra.is_some()), 0, 0]);
        c.bytes(&self.intra.as_ref().map_or([0; 64], reordenada));
        c.bytes(&self.otra.as_ref().map_or([0; 64], reordenada));
        c.bytes(&[0, 1, tipo_imagen, 0]);
        c.bytes(&codigos);
        c.bytes(&[precision, estructura, primera, fija, ocultos, escala, vlc, alterno]);

        Ok(Cuadro {
            tipo: TIPO_MPEG2,
            ancho: self.ancho,
            alto: self.alto,
            cuerpo: c.0,
            tabla: None,
            datos: con_inicio(rebanadas.into_iter()),
            dpb: imagen(self.ancho, self.alto) * 6,
            contexto: 0,
            clave: tipo_imagen == 1,
        })
    }
}
