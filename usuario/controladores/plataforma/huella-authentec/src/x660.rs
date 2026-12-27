//! AES1660 y AES2660 (deslizar): órdenes con respuesta `clase, largo, cuerpo`;
//! cada franja trae su corrimiento.

use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::plataforma::SucesoHuella;
use controlador::{Causa, Fallo};
use huella::Imagen;
use lector_huella::{Enlace, Ficha, SensorImagen};

use crate::comun::{ENTRADA, PLAZO, SALIDA, exactos, franja, juntar, vaciar};

const DESTELLO: [u8; 27] = [
    0x77, 0x18, 0x00, 0x00, 0x3f, 0x00, 0xff, 0x00, 0x01, 0x01, 0x00, 0x00, 0x00, 0xf3, 0x01, 0x00, 0x00, 0x00,
    0x01, 0x01, 0x00, 0x00, 0x00, 0xf3, 0x01, 0x00, 0x7f,
];
const LUZ: [u8; 27] = [
    0x77, 0x18, 0x00, 0x00, 0x3f, 0x00, 0xff, 0x00, 0x01, 0x01, 0x00, 0x00, 0x00, 0xe7, 0x03, 0x00, 0x00, 0x00,
    0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x7f,
];
const ESPERAR_DEDO: [u8; 8] = [0x20, 0x40, 0x04, 0x00, 0x02, 0x1e, 0x00, 0x32];
const QUIETO: [u8; 1] = [0x0d];
const IDENTIDAD: [u8; 6] = [0x44, 0x02, 0x00, 0x08, 0x00, 0x07];
const CALIBRAR: [u8; 6] = [0x44, 0x02, 0x00, 0x04, 0x00, 0x06];

const TRANSFERENCIA: usize = 4096;
const CABECERA: usize = 3;
const DATOS_DE_FRANJA: usize = 43;
const ALTO_FRANJA: usize = 8;
const IMAGEN_BIEN: u8 = 0x0d;
const FRANJAS_MAXIMAS: usize = 600;
const FRANJAS_MINIMAS: usize = 4;

pub struct Modelo {
    nombre: &'static str,
    ancho: usize,
    /// Las dos tandas de preparación: `largo (u16), orden`.
    inicio: [&'static [u8]; 2],
    tomar: &'static [u8],
}

pub const AES1660: Modelo = Modelo {
    nombre: "lector de huella AuthenTec AES1660",
    ancho: 128,
    inicio: [include_bytes!("datos/aes1660_inicio_1.bin"), include_bytes!("datos/aes1660_inicio_2.bin")],
    tomar: &[
        0x13, 0x20, 0x4c, 0x01, 0x00, 0x00, 0x4b, 0x04, 0x00, 0x78, 0x56, 0x34, 0x12, 0x55, 0x07, 0x00, 0x80, 0x42,
        0x00, 0x7f, 0x00, 0x00, 0x14, 0x49, 0x03, 0x00, 0x20, 0x00, 0xc8,
    ],
};

pub const AES2660: Modelo = Modelo {
    nombre: "lector de huella AuthenTec AES2660",
    ancho: 192,
    inicio: [include_bytes!("datos/aes2660_inicio_1.bin"), include_bytes!("datos/aes2660_inicio_2.bin")],
    tomar: &[
        0x13, 0x20, 0x4c, 0x01, 0x00, 0x00, 0x4b, 0x04, 0x00, 0x78, 0x56, 0x34, 0x12, 0x55, 0x07, 0x00, 0x80, 0x42,
        0x00, 0xbf, 0x00, 0x00, 0x18, 0x49, 0x03, 0x00, 0x20, 0x08, 0xc8,
    ],
};

pub struct X660 {
    modelo: &'static Modelo,
}

impl X660 {
    pub fn nuevo(modelo: &'static Modelo) -> X660 {
        X660 { modelo }
    }

    async fn identidad(&mut self, e: &Enlace) -> Result<(), Fallo> {
        e.escribir(SALIDA, &IDENTIDAD)?;
        match exactos(e, 8).await?.first() {
            Some(0x07) => Ok(()),
            r => Err(Fallo::protocolo(alloc::format!("el AuthenTec no dio su identidad: {:02x?}", r))),
        }
    }

    async fn tanda(&mut self, e: &Enlace, mut ordenes: &[u8]) -> Result<(), Fallo> {
        while let [a, b, resto @ ..] = ordenes {
            let largo = usize::from(u16::from_le_bytes([*a, *b]));
            let Some((orden, cola)) = resto.split_at_checked(largo) else {
                return Err(Fallo::protocolo("secuencia del sensor cortada"));
            };
            e.escribir(SALIDA, orden)?;
            let r = exactos(e, 4).await?;
            if r[0] != 0x42 || r[3] != 0x01 {
                return Err(Fallo::protocolo(alloc::format!("el AuthenTec rechazó una orden de preparación: {:02x?}", &r[..4])));
            }
            ordenes = cola;
        }
        Ok(())
    }
}

impl SensorImagen for X660 {
    async fn preparar(&mut self, e: &Enlace) -> Result<Ficha, Fallo> {
        e.reanudar().ok();
        vaciar(e, TRANSFERENCIA).await?;
        e.escribir(SALIDA, &QUIETO)?;
        self.identidad(e).await?;
        self.tanda(e, self.modelo.inicio[0]).await?;
        self.identidad(e).await?;
        e.escribir(SALIDA, &CALIBRAR)?;
        if exactos(e, 4).await?.first() != Some(&0x06) {
            return Err(Fallo::protocolo("el AuthenTec no pudo calibrar"));
        }
        self.tanda(e, self.modelo.inicio[1]).await?;
        Ok(Ficha { nombre: String::from(self.modelo.nombre), capacidad: 0, detalle: String::from("deslizar") })
    }

    async fn capturar(&mut self, e: &Enlace) -> Result<Imagen, Fallo> {
        let ancho = self.modelo.ancho;
        let bytes_franja = ancho * ALTO_FRANJA / 2;
        loop {
            e.escribir(SALIDA, &DESTELLO)?;
            loop {
                e.escribir(SALIDA, &ESPERAR_DEDO)?;
                let r = e.leer(ENTRADA, 4, 0).await?;
                if r.first() != Some(&0x40) {
                    return Err(Fallo::protocolo(alloc::format!("aviso de dedo inesperado: {:02x?}", r)));
                }
                if r.get(3) == Some(&0x01) {
                    break;
                }
            }
            e.escribir(SALIDA, &QUIETO)?;
            e.escribir(SALIDA, &LUZ)?;
            e.escribir(SALIDA, self.modelo.tomar)?;

            let mut franjas = Vec::new();
            let mut pendiente: Vec<u8> = Vec::new();
            let mut fin = false;
            while !fin {
                pendiente.extend_from_slice(&e.leer(ENTRADA, TRANSFERENCIA, PLAZO).await?);
                // Los paquetes llegan partidos como caiga.
                while let Some(&[_, a, b]) = pendiente.first_chunk::<CABECERA>() {
                    let largo = usize::from(u16::from_le_bytes([a, b]));
                    if largo > TRANSFERENCIA {
                        return Err(Fallo::protocolo("franja demasiado larga del AuthenTec"));
                    }
                    if pendiente.len() < CABECERA + largo {
                        break;
                    }
                    let p: Vec<u8> = pendiente.drain(..CABECERA + largo).collect();
                    let Some(datos) = p.get(DATOS_DE_FRANJA..DATOS_DE_FRANJA + bytes_franja) else { continue };
                    if p[3] == IMAGEN_BIEN {
                        franjas.push((p[16] as i8, (p[17] as i8).saturating_neg(), franja(datos, ancho, ALTO_FRANJA)));
                        fin = fin || p[4] & 1 != 0 || franjas.len() >= FRANJAS_MAXIMAS;
                    }
                }
            }
            e.escribir(SALIDA, &QUIETO)?;
            if franjas.len() >= FRANJAS_MINIMAS {
                return Ok(juntar(&franjas, ancho, ALTO_FRANJA, ancho + ancho / 2));
            }
            e.suceso(SucesoHuella::Repetir(String::from("deslice el dedo entero por el lector")));
            e.suceso(SucesoHuella::PonerDedo);
        }
    }

    async fn reposar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        if e.ausente() {
            return Err(Fallo::nuevo(Causa::Ausente, "el lector se quitó"));
        }
        e.escribir_igual(SALIDA, &QUIETO)?;
        vaciar(e, TRANSFERENCIA).await
    }
}
