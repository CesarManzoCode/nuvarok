//! AES2501 y AES2500 (deslizar): registros, franjas pedidas de a una y la
//! ganancia ajustada según su histograma.

use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::plataforma::SucesoHuella;
use controlador::Fallo;
use huella::Imagen;
use lector_huella::{Enlace, Ficha, SensorImagen};

use crate::comun::{exactos, franja, registros, suma, vaciar};
use crate::tablas::{
    AES2501_CAPTURE_REQS_1, AES2501_CAPTURE_REQS_2, AES2501_FINGER_DET_REQS, AES2501_INIT_1, AES2501_INIT_2,
    AES2501_INIT_3, AES2501_INIT_4, AES2501_INIT_5, AES2501_STRIP_SCAN_REQS,
};

const ANCHO: usize = 192;
const ALTO_FRANJA: usize = 16;
const BYTES_IMAGEN: usize = ANCHO * ALTO_FRANJA / 2;
const LARGO_DEDO: usize = 20;
const LARGO_REGISTROS: usize = 126;
const LARGO_RESPUESTA: usize = 159;
const LARGO_FRANJA: usize = 1705;
/// Dónde empiezan el histograma y el volcado de registros en una franja.
const HISTOGRAMA: usize = 1 + BYTES_IMAGEN;
const VOLCADO: usize = HISTOGRAMA + 1 + 16 * 2 + 1 + 8;
const MARCA_HISTOGRAMA: u8 = 0xde;
const PRIMER_REGISTRO: u8 = 0x80;
const REGISTRO_LEER: (u8, u8) = (0x81, 0x02);
const REGISTRO_FORMATO: u8 = 0x97;
/// El volcado que dice que todavía no está listo.
const NO_LISTO: u8 = 0x6b;
/// En `STRIP_SCAN_REQS`, el par de la referencia alta, y sus topes.
const PAR_GANANCIA: usize = 4;
const GANANCIA_MINIMA: u8 = 0x28;
const GANANCIA_MAXIMA: u8 = 0x58;
const SUMA_BAJA: u32 = 700;
const SUMA_ALTA: u32 = 1000;
const FRANJAS_MAXIMAS: usize = 150;
const FRANJAS_MINIMAS: usize = 4;

#[derive(Default)]
pub struct A2501 {
    ganancia: u8,
}

impl A2501 {
    async fn hay_dedo(&mut self, e: &Enlace) -> Result<bool, Fallo> {
        registros(e, AES2501_FINGER_DET_REQS)?;
        let d = exactos(e, LARGO_DEDO).await?;
        Ok(suma(&d[1..9]) > 20)
    }

    /// Una franja y la suma de su histograma.
    async fn tira(&mut self, e: &Enlace) -> Result<(Vec<u8>, u32), Fallo> {
        let mut pares = AES2501_STRIP_SCAN_REQS.to_vec();
        if let Some(p) = pares.get_mut(PAR_GANANCIA) {
            p.1 = self.ganancia;
        }
        registros(e, &pares)?;
        let d = exactos(e, LARGO_FRANJA).await?;
        let formato = usize::from(REGISTRO_FORMATO - PRIMER_REGISTRO) * 2 + 1;
        if d[VOLCADO] != PRIMER_REGISTRO || d[HISTOGRAMA] != MARCA_HISTOGRAMA {
            return Err(Fallo::protocolo("franja mal formada del AES2501"));
        }
        let umbral = usize::from(d[VOLCADO + formato] & 0x0f);
        let s = d[HISTOGRAMA + 1..][..32]
            .chunks_exact(2)
            .skip(umbral)
            .map(|b| u32::from(u16::from_le_bytes([b[0], b[1]])))
            .sum();
        Ok((franja(&d[1..1 + BYTES_IMAGEN], ANCHO, ALTO_FRANJA), s))
    }
}

impl SensorImagen for A2501 {
    async fn preparar(&mut self, e: &Enlace) -> Result<Ficha, Fallo> {
        e.reanudar().ok();
        vaciar(e, LARGO_FRANJA).await?;
        registros(e, AES2501_INIT_1)?;
        exactos(e, LARGO_DEDO).await?;
        registros(e, AES2501_INIT_2)?;
        for _ in 0..13 {
            registros(e, &[REGISTRO_LEER])?;
            let d = exactos(e, LARGO_REGISTROS).await?;
            if d[0x5f] != NO_LISTO {
                break;
            }
            registros(e, AES2501_INIT_3)?;
        }
        registros(e, AES2501_INIT_4)?;
        registros(e, AES2501_INIT_5)?;
        Ok(Ficha { nombre: String::from("lector de huella AuthenTec AES2501"), capacidad: 0, detalle: String::from("deslizar") })
    }

    async fn capturar(&mut self, e: &Enlace) -> Result<Imagen, Fallo> {
        loop {
            while !self.hay_dedo(e).await? {
                e.pausa(10).await?;
            }
            self.ganancia = GANANCIA_MAXIMA;
            registros(e, AES2501_CAPTURE_REQS_1)?;
            exactos(e, LARGO_RESPUESTA).await?;
            registros(e, AES2501_CAPTURE_REQS_2)?;
            exactos(e, LARGO_RESPUESTA).await?;
            let mut franjas: Vec<Vec<u8>> = Vec::new();
            let mut vacias = 0;
            while vacias < 3 && franjas.len() < FRANJAS_MAXIMAS {
                let (f, s) = self.tira(e).await?;
                if s < SUMA_BAJA {
                    self.ganancia = self.ganancia.saturating_sub(8).max(GANANCIA_MINIMA);
                } else if s > SUMA_ALTA {
                    self.ganancia = self.ganancia.saturating_add(8).min(GANANCIA_MAXIMA);
                }
                if s == 0 {
                    vacias += 1;
                } else {
                    vacias = 0;
                    franjas.push(f);
                }
                e.pausa(0).await?;
            }
            if franjas.len() >= FRANJAS_MINIMAS {
                return Ok(huella::armado::armar_tiras(&franjas, ANCHO, ALTO_FRANJA));
            }
            e.suceso(SucesoHuella::Repetir(String::from("deslice el dedo entero por el lector")));
            e.suceso(SucesoHuella::PonerDedo);
        }
    }

    async fn reposar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        vaciar(e, LARGO_FRANJA).await
    }
}
