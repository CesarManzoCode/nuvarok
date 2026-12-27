//! VFS7552 (apoyar): imagen de 112x112 en trozos, a la que se le resta una
//! toma de fondo.

use alloc::string::String;
use alloc::vec::Vec;

use controlador::{Causa, Fallo};
use huella::Imagen;
use lector_huella::{Enlace, Ficha, SensorImagen};

use crate::guion::{correr, vaciar};

const INICIO: &[u8] = include_bytes!("datos/vfs7552_inicio.bin");
const TOMAR: &[u8] = include_bytes!("datos/vfs7552_tomar.bin");
const PARAR: &[u8] = include_bytes!("datos/vfs7552_parar.bin");
const LISTA: &[u8] = include_bytes!("datos/vfs7552_is_image_ready.bin");
const TROZO: &[u8] = include_bytes!("datos/vfs7552_read_image_chunk.bin");

const SALIDA: u8 = 0x01;
const ENTRADA: u8 = 0x81;
const AVISO: u8 = 0x83;
const PLAZO: u32 = 3000;
const BUFER: usize = 4806;
const LADO: usize = 112;
const CONTROL_POR_LINEA: usize = 8;
const LINEA: usize = LADO + CONTROL_POR_LINEA;

/// Estado de la toma: su primer byte.
const LISTO: u8 = 0x00;
const NO_LISTO: u8 = 0x01;
const SIN_DEDO: u8 = 0x12;

/// Varianzas: entre estas hay dedo; bajo la última, ya no.
const CON_DEDO: u32 = 1200;
const RUIDO: u32 = 4000;
const LEVANTADO: u32 = 100;

fn varianza(l: &[u8]) -> u32 {
    let n = l.len().max(1) as u64;
    let media = l.iter().map(|&p| u64::from(p)).sum::<u64>() / n;
    (l.iter().map(|&p| (u64::from(p)).abs_diff(media).pow(2)).sum::<u64>() / n) as u32
}

#[derive(Default)]
pub struct V7552 {
    fondo: Vec<u8>,
}

impl V7552 {
    /// Una toma entera, o nada si el sensor dice que no hay dedo.
    async fn toma(&mut self, e: &Enlace) -> Result<Option<Vec<u8>>, Fallo> {
        loop {
            e.escribir(SALIDA, LISTA)?;
            match e.leer(ENTRADA, 64, PLAZO).await?.first() {
                Some(&LISTO) => break,
                Some(&NO_LISTO) => e.pausa(10).await?,
                Some(&SIN_DEDO) => return Ok(None),
                otro => return Err(Fallo::protocolo(alloc::format!("el VFS7552 dio un estado desconocido: {:?}", otro))),
            }
        }
        let mut imagen = Vec::with_capacity(LADO * LADO);
        while imagen.len() < LADO * LADO {
            e.escribir(SALIDA, TROZO)?;
            let r = e.leer(ENTRADA, BUFER, PLAZO).await?;
            let largo = r.get(2..4).map(|b| usize::from(u16::from_le_bytes([b[0], b[1]])));
            let datos = largo.and_then(|n| r.get(6..6 + n));
            let datos = datos.filter(|d| d.len() >= LINEA);
            let datos = datos.ok_or_else(|| Fallo::protocolo("el VFS7552 mandó un trozo mal formado"))?;
            for l in datos.chunks_exact(LINEA) {
                imagen.extend_from_slice(&l[CONTROL_POR_LINEA..]);
            }
            if imagen.len() > LADO * LADO {
                return Err(Fallo::protocolo("el VFS7552 mandó más líneas que la imagen"));
            }
        }
        Ok(Some(imagen))
    }

    /// Una toma sin el fondo; la primera es el fondo y no sale.
    async fn limpia(&mut self, e: &Enlace) -> Result<Option<Vec<u8>>, Fallo> {
        let Some(mut t) = self.toma(e).await? else { return Ok(None) };
        if self.fondo.len() != t.len() {
            self.fondo = t;
            return Ok(None);
        }
        for (p, &f) in t.iter_mut().zip(&self.fondo) {
            *p = f.saturating_sub(*p).saturating_mul(4);
        }
        Ok(Some(t))
    }

    async fn armar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        correr(e, TOMAR, PLAZO, false).await.map(drop)
    }
}

impl SensorImagen for V7552 {
    async fn preparar(&mut self, e: &Enlace) -> Result<Ficha, Fallo> {
        if let Err(f) = e.reiniciar()
            && f.causa == Causa::Ausente
        {
            return Err(f);
        }
        self.fondo.clear();
        correr(e, INICIO, PLAZO, false).await?;
        Ok(Ficha { nombre: String::from("lector de huella Validity VFS7552"), capacidad: 0, detalle: String::from("112x112") })
    }

    async fn capturar(&mut self, e: &Enlace) -> Result<Imagen, Fallo> {
        loop {
            self.armar(e).await?;
            // El aviso en cero dice que todavía no hay nada.
            while e.leer(AVISO, 8, 0).await?.first() == Some(&0) {}
            for _ in 0..8 {
                let Some(t) = self.limpia(e).await? else { continue };
                let v = varianza(&t);
                if v > CON_DEDO && v < RUIDO {
                    return Ok(Imagen::nueva(LADO, LADO, t).ampliar());
                }
            }
            correr(e, PARAR, PLAZO, false).await?;
        }
    }

    async fn levantar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        loop {
            match self.limpia(e).await? {
                Some(t) if varianza(&t) >= LEVANTADO => e.pausa(20).await?,
                _ => break,
            }
        }
        correr(e, PARAR, PLAZO, false).await.map(drop)
    }

    async fn reposar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        vaciar(e, ENTRADA, BUFER, 100).await?;
        correr(e, PARAR, PLAZO, false).await.map(drop)
    }
}
