//! Los Egis 0570 y 0571, de deslizamiento: cada pedido trae cinco imágenes de
//! 114x57 y de cada una se usa la franja del medio.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use controlador::familias::plataforma::SucesoHuella;
use controlador::{Causa, Fallo};
use huella::Imagen;
use lector_huella::{Enlace, Ficha, SensorImagen};

const ORDENES: u8 = 0x04;
const RESPUESTAS: u8 = 0x83;
const PLAZO: u32 = 10_000;
const LARGO_ORDEN: usize = 7;
const ANCHO: usize = 114;
const ALTO: usize = 57;
/// La franja que se usa y dónde empieza.
const ALTO_FRANJA: usize = 17;
const PRIMERA_FILA: usize = (ALTO - ALTO_FRANJA) / 2;
const LARGO_IMAGEN: usize = ANCHO * ALTO;
const IMAGENES: usize = 5;
const LARGO_DATOS: usize = 32512;
/// Lo que un punto tiene que pasar al fondo para contar.
const MARGEN: u8 = 3;
/// La media desde la que hay dedo en la franja.
const MEDIA_MINIMA: u32 = 20;
const FRANJAS_MAXIMAS: usize = 120;
const FRANJAS_MINIMAS: usize = 4;

/// `EGIS`, tipo, registro y valor.
const fn o(a: u8, b: u8, c: u8) -> [u8; LARGO_ORDEN] {
    [0x45, 0x47, 0x49, 0x53, a, b, c]
}

/// La preparación; la última trae la primera tanda de imágenes.
const INICIO: [[u8; LARGO_ORDEN]; 23] = [
    o(1, 0x20, 0x3f), o(1, 0x58, 0x3f), o(1, 0x21, 0x09), o(1, 0x57, 0x09), o(1, 0x22, 0x03), o(1, 0x56, 0x03),
    o(1, 0x23, 0x01), o(1, 0x55, 0x01), o(1, 0x24, 0x01), o(1, 0x54, 0x01), o(1, 0x16, 0x3e), o(1, 0x09, 0x0b),
    o(1, 0x14, 0x03), o(1, 0x15, 0x00), o(1, 0x02, 0x0f), o(1, 0x10, 0x00), o(1, 0x11, 0x38), o(1, 0x12, 0x00),
    o(1, 0x13, 0x71), o(1, 0x03, 0x80), o(0, 0x02, 0x80), o(1, 0x02, 0x2f), o(6, 0x00, 0xfe),
];
/// Cada tanda siguiente.
const REPETIR: [[u8; LARGO_ORDEN]; 4] = [o(1, 0x02, 0x0f), o(0, 0x02, 0x0f), o(1, 0x02, 0x2f), o(6, 0x00, 0xfe)];

#[derive(Default)]
pub struct Imagenes {
    /// Lo que se ve sin dedo.
    fondo: Vec<u8>,
}

impl Imagenes {
    /// Manda una secuencia y devuelve las imágenes que trae la última.
    async fn tanda(&mut self, e: &Enlace, ordenes: &[[u8; LARGO_ORDEN]]) -> Result<Vec<u8>, Fallo> {
        let Some((ultima, antes)) = ordenes.split_last() else { return Ok(Vec::new()) };
        for orden in antes {
            e.escribir(ORDENES, orden)?;
            e.leer(RESPUESTAS, LARGO_ORDEN, PLAZO).await?;
        }
        e.escribir(ORDENES, ultima)?;
        let d = e.leer(RESPUESTAS, LARGO_DATOS, PLAZO).await?;
        if d.len() < IMAGENES * LARGO_IMAGEN {
            return Err(Fallo::protocolo("el lector Egis mandó imágenes cortadas"));
        }
        Ok(d)
    }

    fn franja(datos: &[u8], i: usize) -> &[u8] {
        &datos[i * LARGO_IMAGEN + PRIMERA_FILA * ANCHO..][..ANCHO * ALTO_FRANJA]
    }
}

impl SensorImagen for Imagenes {
    async fn preparar(&mut self, e: &Enlace) -> Result<Ficha, Fallo> {
        self.fondo.clear();
        e.reanudar().ok();
        let d = self.tanda(e, &INICIO).await?;
        let mut fondo = vec![255u8; ANCHO * ALTO_FRANJA];
        for i in 0..IMAGENES {
            for (f, p) in fondo.iter_mut().zip(Imagenes::franja(&d, i)) {
                *f = (*f).min(*p);
            }
        }
        self.fondo = fondo;
        Ok(Ficha { nombre: String::from("lector de huella Egis (deslizar)"), capacidad: 0, detalle: String::from("114x57") })
    }

    async fn capturar(&mut self, e: &Enlace) -> Result<Imagen, Fallo> {
        if self.fondo.is_empty() {
            return Err(Fallo::nuevo(Causa::Protocolo, "el lector Egis no tiene su fondo: hay que prepararlo"));
        }
        let mut franjas: Vec<Vec<u8>> = Vec::new();
        loop {
            let d = self.tanda(e, &REPETIR).await?;
            let mut se_fue = false;
            for i in 0..IMAGENES {
                let f: Vec<u8> = Imagenes::franja(&d, i)
                    .iter()
                    .zip(&self.fondo)
                    .map(|(&p, &b)| if p.saturating_sub(MARGEN) > b { p - b } else { 0 })
                    .collect();
                let media = f.iter().map(|&p| u32::from(p)).sum::<u32>() / f.len() as u32;
                if media <= MEDIA_MINIMA {
                    se_fue = true;
                    break;
                }
                franjas.push(f);
            }
            if !franjas.is_empty() && (se_fue || franjas.len() >= FRANJAS_MAXIMAS) {
                if franjas.len() >= FRANJAS_MINIMAS {
                    break;
                }
                e.suceso(SucesoHuella::Repetir(String::from("deslice el dedo entero por el lector")));
                e.suceso(SucesoHuella::PonerDedo);
                franjas.clear();
            }
            e.pausa(10).await?;
        }
        let mut im = huella::armado::armar_tiras(&franjas, ANCHO, ALTO_FRANJA);
        // Las crestas salen claras, y el lector es de la mitad de resolución.
        im.invertir();
        Ok(im.ampliar())
    }
}
