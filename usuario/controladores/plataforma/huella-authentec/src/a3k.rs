//! AES3500 y AES4000 (apoyar): la imagen entera llega sola cuando hay dedo.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use controlador::Fallo;
use huella::Imagen;
use lector_huella::{Enlace, Ficha, SensorImagen};

use crate::comun::{ENTRADA, registros, vaciar};
use crate::tablas::{AES3500_CAPTURE_REQS, AES3500_INIT_REQS, AES4000_CAPTURE_REQS, AES4000_INIT_REQS};

const ALTO_BLOQUE: usize = 16;

pub struct Modelo {
    nombre: &'static str,
    /// Lado de la imagen y cuánto se amplía.
    lado: usize,
    aumento: usize,
    largo: usize,
    inicio: &'static [(u8, u8)],
    captura: &'static [(u8, u8)],
}

pub const AES3500: Modelo = Modelo {
    nombre: "lector de huella AuthenTec AES3500",
    lado: 128,
    aumento: 2,
    largo: 0x2089,
    inicio: AES3500_INIT_REQS,
    captura: AES3500_CAPTURE_REQS,
};

pub const AES4000: Modelo = Modelo {
    nombre: "lector de huella AuthenTec AES4000",
    lado: 96,
    aumento: 3,
    largo: 0x1259,
    inicio: AES4000_INIT_REQS,
    captura: AES4000_CAPTURE_REQS,
};

pub struct A3k {
    modelo: &'static Modelo,
}

impl A3k {
    pub fn nuevo(modelo: &'static Modelo) -> A3k {
        A3k { modelo }
    }
}

impl SensorImagen for A3k {
    async fn preparar(&mut self, e: &Enlace) -> Result<Ficha, Fallo> {
        e.reanudar().ok();
        vaciar(e, self.modelo.largo).await?;
        registros(e, self.modelo.inicio)?;
        Ok(Ficha { nombre: String::from(self.modelo.nombre), capacidad: 0, detalle: String::new() })
    }

    async fn capturar(&mut self, e: &Enlace) -> Result<Imagen, Fallo> {
        let m = self.modelo;
        registros(e, m.captura)?;
        let d = e.leer(ENTRADA, m.largo, 0).await?;
        // Cada bloque: un byte de cabecera y 16 filas por columnas.
        let bytes = m.lado * ALTO_BLOQUE / 2;
        let bloques = m.lado / ALTO_BLOQUE;
        if d.len() < bloques * (bytes + 1) {
            return Err(Fallo::protocolo("el AuthenTec mandó una imagen cortada"));
        }
        let mut puntos = vec![0u8; m.lado * m.lado];
        for (n, bloque) in d.chunks_exact(bytes + 1).take(bloques).enumerate() {
            for (x, columna) in bloque[1..].chunks_exact(ALTO_BLOQUE / 2).enumerate() {
                for (i, &b) in columna.iter().enumerate() {
                    let y = n * ALTO_BLOQUE + 2 * i;
                    puntos[y * m.lado + x] = (b & 0x0f) * 17;
                    puntos[(y + 1) * m.lado + x] = (b >> 4) * 17;
                }
            }
        }
        // Viene girada media vuelta y en negativo.
        let puntos: Vec<u8> = puntos.iter().rev().map(|&p| 255 - p).collect();
        let lado = m.lado * m.aumento;
        let grande = (0..lado * lado).map(|i| puntos[(i / lado / m.aumento) * m.lado + (i % lado) / m.aumento]).collect();
        Ok(Imagen::nueva(lado, lado, grande))
    }

    async fn reposar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        vaciar(e, self.modelo.largo).await
    }
}
