//! AES2550 y AES2810 (deslizar): órdenes en bloque y franjas que el sensor
//! manda solo, con su corrimiento; los latidos dicen que el dedo se fue.

use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::plataforma::SucesoHuella;
use controlador::Fallo;
use huella::Imagen;
use lector_huella::{Enlace, Ficha, SensorImagen};

use crate::comun::{SALIDA, franja, juntar, leer, vaciar};
use crate::tablas::{
    AES2550_CALIBRATE_REQS, AES2550_CAPTURE_REQS, AES2550_CAPTURE_SET_IDLE_REQS, AES2550_FINGER_DET_REQS,
    AES2550_INIT_REQS,
};

const BUFER: usize = 8192;
const ANCHO: usize = 192;
const ALTO_FRANJA: usize = 8;
const LARGO_FRANJA: usize = 801;
const LARGO_LATIDO: usize = 7;
const LATIDO: u8 = 0xdb;
const DATOS_DE_IMAGEN: u8 = 0xe0;
const HAY_DEDO: u8 = 0x80;
const DATOS_DESDE: usize = 33;
const LATIDOS_PARA_PARAR: u32 = 3;
const FRANJAS_MAXIMAS: usize = 600;
const FRANJAS_MINIMAS: usize = 4;

pub struct A2550;

impl SensorImagen for A2550 {
    async fn preparar(&mut self, e: &Enlace) -> Result<Ficha, Fallo> {
        e.reanudar().ok();
        vaciar(e, BUFER).await?;
        e.escribir(SALIDA, AES2550_INIT_REQS)?;
        leer(e, BUFER).await?;
        e.escribir(SALIDA, AES2550_CALIBRATE_REQS)?;
        leer(e, BUFER).await?;
        Ok(Ficha { nombre: String::from("lector de huella AuthenTec AES2550"), capacidad: 0, detalle: String::from("deslizar") })
    }

    async fn capturar(&mut self, e: &Enlace) -> Result<Imagen, Fallo> {
        loop {
            loop {
                e.escribir(SALIDA, AES2550_FINGER_DET_REQS)?;
                let r = leer(e, BUFER).await?;
                if let Some(&[0x83, estado]) = r.first_chunk::<2>()
                    && estado & HAY_DEDO != 0
                {
                    break;
                }
                e.pausa(20).await?;
            }
            e.escribir(SALIDA, AES2550_CAPTURE_REQS)?;
            let mut franjas: Vec<(i8, i8, Vec<u8>)> = Vec::new();
            let mut latidos = 0;
            while latidos < LATIDOS_PARA_PARAR && franjas.len() < FRANJAS_MAXIMAS {
                let r = leer(e, BUFER).await?;
                if r.len() == LARGO_FRANJA {
                    if r[0] != DATOS_DE_IMAGEN || usize::from(u16::from_be_bytes([r[1], r[2]])) != LARGO_FRANJA - 3 {
                        return Err(Fallo::protocolo("franja mal formada del AES2550"));
                    }
                    let datos = &r[DATOS_DESDE..DATOS_DESDE + ANCHO * ALTO_FRANJA / 2];
                    franjas.push((r[6] as i8, (r[7] as i8).saturating_neg(), franja(datos, ANCHO, ALTO_FRANJA)));
                    latidos = 0;
                } else if r.len() == LARGO_LATIDO && r[0] == LATIDO {
                    latidos += 1;
                }
            }
            e.escribir(SALIDA, AES2550_CAPTURE_SET_IDLE_REQS)?;
            if franjas.len() >= FRANJAS_MINIMAS {
                return Ok(juntar(&franjas, ANCHO, ALTO_FRANJA, ANCHO + ANCHO / 2));
            }
            e.suceso(SucesoHuella::Repetir(String::from("deslice el dedo entero por el lector")));
            e.suceso(SucesoHuella::PonerDedo);
        }
    }

    async fn reposar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        e.escribir_igual(SALIDA, AES2550_CAPTURE_SET_IDLE_REQS)?;
        vaciar(e, BUFER).await
    }
}
