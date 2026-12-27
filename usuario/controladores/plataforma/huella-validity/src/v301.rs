//! VFS300 y VFS301 (deslizar): líneas de 288 bytes que empiezan con `01 fe` y
//! traen 200 puntos desde el byte 8.

use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::plataforma::SucesoHuella;
use controlador::{Causa, Fallo};
use huella::Imagen;
use lector_huella::{Enlace, Ficha, SensorImagen};

use crate::guion::{correr, vaciar};

const INICIO: &[u8] = include_bytes!("datos/vfs301_inicio.bin");
const PEDIR: &[u8] = include_bytes!("datos/vfs301_pedir.bin");
const FIN: &[u8] = include_bytes!("datos/vfs301_fin.bin");

const SALIDA: u8 = 0x01;
const CONTROL: u8 = 0x81;
const DATOS: u8 = 0x82;
const PLAZO: u32 = 300;
const PLAZO_DATOS: u32 = 2000;
/// La primera lectura de una toma y las siguientes.
const PRIMERA: usize = 84032;
const TANDA: usize = 84096;
const LINEA: usize = 288;
const ANCHO: usize = 200;
const LINEAS_MAXIMAS: usize = 4000;
const ALTO_MINIMO: usize = 100;
/// Diferencia media por punto desde la que una línea es otra.
const DIFERENCIA: u32 = 15;
const SIN_SUCESO: [u8; 7] = [0; 7];
const HAY_SUCESO: [u8; 7] = [0, 0, 2, 0, 0, 0, 0];

pub struct V301;

impl V301 {
    async fn hay_toma(&mut self, e: &Enlace) -> Result<bool, Fallo> {
        e.escribir(SALIDA, &[0x17])?;
        let r = e.leer(CONTROL, 7, PLAZO).await?;
        if r == SIN_SUCESO {
            Ok(false)
        } else if r == HAY_SUCESO {
            Ok(true)
        } else {
            Err(Fallo::protocolo(alloc::format!("el VFS301 contestó {:02x?} al preguntar por el dedo", r)))
        }
    }

    /// Las líneas de la toma, ya sin las casi iguales.
    async fn bajar(&mut self, e: &Enlace) -> Result<Imagen, Fallo> {
        e.leer(DATOS, 64, PLAZO_DATOS).await?;
        let mut d = Vec::new();
        let mut pedido = PRIMERA;
        while d.len() < LINEAS_MAXIMAS * LINEA {
            let parte = match e.leer(DATOS, pedido, PLAZO_DATOS).await {
                Ok(v) => v,
                Err(f) if f.causa == Causa::PlazoVencido && !d.is_empty() => break,
                Err(f) => return Err(f),
            };
            let entera = parte.len() == pedido;
            d.extend_from_slice(&parte);
            if !entera {
                break;
            }
            pedido = TANDA;
        }
        let inicio = d.windows(2).take(LINEA).position(|v| v == [0x01, 0xfe]).unwrap_or(0);
        let mut puntos: Vec<u8> = Vec::new();
        for l in d[inicio..].chunks_exact(LINEA) {
            let l = &l[8..8 + ANCHO];
            let otra = puntos.len() < ANCHO || {
                let ultima = &puntos[puntos.len() - ANCHO..];
                ultima.iter().zip(l).map(|(&a, &b)| u32::from(a.abs_diff(b))).sum::<u32>() / ANCHO as u32 > DIFERENCIA
            };
            if otra {
                puntos.extend_from_slice(l);
            }
        }
        // Vienen de abajo arriba y en negativo.
        let puntos: Vec<u8> = puntos.chunks_exact(ANCHO).rev().flat_map(|l| l.iter().map(|&p| 255 - p)).collect();
        Ok(Imagen::nueva(ANCHO, puntos.len() / ANCHO, puntos))
    }
}

impl SensorImagen for V301 {
    async fn preparar(&mut self, e: &Enlace) -> Result<Ficha, Fallo> {
        e.reanudar().ok();
        correr(e, INICIO, PLAZO, true).await?;
        Ok(Ficha { nombre: String::from("lector de huella Validity VFS301"), capacidad: 0, detalle: String::from("deslizar") })
    }

    async fn capturar(&mut self, e: &Enlace) -> Result<Imagen, Fallo> {
        loop {
            correr(e, PEDIR, PLAZO, false).await?;
            while !self.hay_toma(e).await? {
                e.pausa(200).await?;
            }
            let imagen = self.bajar(e).await?;
            correr(e, FIN, PLAZO, true).await?;
            if imagen.alto >= ALTO_MINIMO {
                return Ok(imagen);
            }
            e.suceso(SucesoHuella::Repetir(String::from("deslice el dedo entero por el lector")));
            e.suceso(SucesoHuella::PonerDedo);
        }
    }

    async fn reposar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        vaciar(e, DATOS, TANDA, 100).await?;
        vaciar(e, CONTROL, 2368, 100).await
    }
}
