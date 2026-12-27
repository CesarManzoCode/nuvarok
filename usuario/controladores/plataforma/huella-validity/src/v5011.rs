//! VFS5011 (deslizar): líneas de 240 bytes, con 160 puntos desde el byte 8.

use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::plataforma::SucesoHuella;
use controlador::{Causa, Fallo};
use huella::Imagen;
use lector_huella::{Enlace, Ficha, SensorImagen};

use crate::guion::{correr, vaciar};

const INICIO: &[u8] = include_bytes!("datos/vfs5011_inicio.bin");
const CAPTURA: &[u8] = include_bytes!("datos/vfs5011_captura.bin");
const DATOS: u8 = 0x82;
const LINEA: usize = 240;
const ANCHO: usize = 160;
const PRIMER_PUNTO: usize = 8;
const TANDA: usize = 256 * LINEA;
/// Varianza bajo la que una línea está vacía.
const VARIANZA_VACIA: u32 = 15 * 15;
/// Diferencia cuadrática media desde la que una línea es otra.
const DIFERENCIA: u32 = 600;
const VACIAS_PARA_PARAR: usize = 50;
const LINEAS_MAXIMAS: usize = 2000;
const LINEAS_LEIDAS_MAXIMAS: usize = 100_000;

fn varianza(l: &[u8]) -> u32 {
    let n = l.len().max(1) as u32;
    let media = l.iter().map(|&p| u32::from(p)).sum::<u32>() / n;
    l.iter().map(|&p| u32::from(p).abs_diff(media).pow(2)).sum::<u32>() / n
}

fn diferencia(a: &[u8], b: &[u8]) -> u32 {
    a.iter().zip(b).map(|(&x, &y)| u32::from(x.abs_diff(y)).pow(2)).sum::<u32>() / a.len().max(1) as u32
}

pub struct V5011;

impl V5011 {
    /// Las líneas de una pasada del dedo.
    async fn pasada(&mut self, e: &Enlace) -> Result<Vec<Vec<u8>>, Fallo> {
        let mut lineas: Vec<Vec<u8>> = Vec::new();
        let (mut leidas, mut vacias, mut empezada) = (0usize, 0usize, false);
        loop {
            // La primera espera al dedo; las demás, poco.
            let d = match e.leer(DATOS, TANDA, if empezada { 1000 } else { 0 }).await {
                Ok(d) => d,
                Err(f) if f.causa == Causa::PlazoVencido && empezada => return Ok(lineas),
                Err(f) => return Err(f),
            };
            for l in d.chunks_exact(LINEA) {
                let puntos = &l[PRIMER_PUNTO..PRIMER_PUNTO + ANCHO];
                if varianza(puntos) < VARIANZA_VACIA {
                    if !empezada {
                        continue;
                    }
                    vacias += 1;
                } else {
                    vacias = 0;
                }
                empezada = true;
                leidas += 1;
                if vacias >= VACIAS_PARA_PARAR || leidas > LINEAS_LEIDAS_MAXIMAS {
                    return Ok(lineas);
                }
                if lineas.last().is_none_or(|u| diferencia(u, puntos) >= DIFERENCIA) {
                    lineas.push(puntos.to_vec());
                    if lineas.len() >= LINEAS_MAXIMAS {
                        return Ok(lineas);
                    }
                }
            }
        }
    }
}

impl SensorImagen for V5011 {
    async fn preparar(&mut self, e: &Enlace) -> Result<Ficha, Fallo> {
        e.reanudar().ok();
        correr(e, INICIO, 3000, false).await?;
        Ok(Ficha { nombre: String::from("lector de huella Validity VFS5011"), capacidad: 0, detalle: String::from("deslizar") })
    }

    async fn capturar(&mut self, e: &Enlace) -> Result<Imagen, Fallo> {
        loop {
            correr(e, CAPTURA, 3000, false).await?;
            let lineas = self.pasada(e).await?;
            if lineas.len() >= ANCHO {
                let v: Vec<&[u8]> = lineas.iter().map(Vec::as_slice).collect();
                return Ok(huella::armado::armar_lineas(&v, ANCHO));
            }
            e.suceso(SucesoHuella::Repetir(String::from("deslice el dedo entero por el lector")));
            e.suceso(SucesoHuella::PonerDedo);
        }
    }

    async fn reposar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        // Lo que la captura cortada dejó en camino; la siguiente vuelve a armar.
        vaciar(e, DATOS, TANDA, 100).await
    }
}
