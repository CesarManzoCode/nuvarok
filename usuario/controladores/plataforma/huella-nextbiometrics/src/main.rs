//! NextBiometrics NB-1010-U y NB-2020-U: se apoya el dedo; la imagen de
//! 256x180 llega de a dos líneas y la compara el equipo.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::plataforma::{ControladorPlataforma, Plataforma};
use controlador::{Contexto, Fallo, Regla};
use huella::Imagen;
use lector_huella::{EnEquipo, Enlace, Ficha, SensorImagen, iniciar as iniciar_lector};

const SALIDA: u8 = 0x02;
const ENTRADA: u8 = 0x83;
const PLAZO: u32 = 500;
const ANCHO: usize = 256;
const ALTO: usize = 180;
const RESPUESTA: usize = 16;
const TROZO: usize = 540;
const CABECERA: usize = 25;
const POR_TROZO: usize = 2 * ANCHO;
/// El byte de la respuesta que mide si hay dedo, y desde cuánto lo hay.
const BYTE_DEDO: usize = 12;
const CON_DEDO: u8 = 0x30;

const HAY_DEDO: [u8; 8] = [0x80, 0x38, 0x01, 0x00, 0x08, 0x00, 0x00, 0x00];
const PREPARAR_TOMA: [u8; 12] = [0x80, 0x0d, 0x03, 0x00, 0x0c, 0x00, 0x00, 0x00, 0x00, 0x04, 0x00, 0x00];
const TOMAR: [u8; 32] = [
    0x80, 0x12, 0x04, 0x00, 0x20, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x20, 0x00, 0x00, 0x00,
];

struct Nb1010;

impl Nb1010 {
    async fn hay_dedo(&mut self, e: &Enlace) -> Result<bool, Fallo> {
        e.escribir(SALIDA, &HAY_DEDO)?;
        let r = e.leer(ENTRADA, RESPUESTA, PLAZO).await?;
        r.get(BYTE_DEDO).map(|&v| v > CON_DEDO).ok_or_else(|| Fallo::protocolo("el lector NextBiometrics respondió corto"))
    }

    async fn orden(&mut self, e: &Enlace, o: &[u8]) -> Result<(), Fallo> {
        e.escribir(SALIDA, o)?;
        e.leer(ENTRADA, RESPUESTA, PLAZO).await.map(|_| ())
    }
}

impl SensorImagen for Nb1010 {
    async fn preparar(&mut self, e: &Enlace) -> Result<Ficha, Fallo> {
        e.reanudar().ok();
        self.hay_dedo(e).await?;
        Ok(Ficha { nombre: String::from("lector de huella NextBiometrics"), capacidad: 0, detalle: String::from("256x180") })
    }

    async fn capturar(&mut self, e: &Enlace) -> Result<Imagen, Fallo> {
        while !self.hay_dedo(e).await? {
            e.pausa(50).await?;
        }
        self.orden(e, &PREPARAR_TOMA).await?;
        self.orden(e, &TOMAR).await?;
        let mut puntos = Vec::with_capacity(ANCHO * ALTO);
        while puntos.len() < ANCHO * ALTO {
            let t = e.leer(ENTRADA, TROZO, PLAZO).await?;
            let linea = t
                .get(CABECERA..CABECERA + POR_TROZO)
                .ok_or_else(|| Fallo::protocolo("trozo de imagen NextBiometrics corto"))?;
            puntos.extend_from_slice(linea);
        }
        Ok(Imagen::nueva(ANCHO, ALTO, puntos))
    }

    async fn levantar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        while self.hay_dedo(e).await? {
            e.pausa(50).await?;
        }
        Ok(())
    }

    async fn reposar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        let _ = e.leer(ENTRADA, TROZO, 100).await;
        Ok(())
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    iniciar_lector(contexto, |_, _| Ok(EnEquipo(Nb1010)))
}

controlador::modulo! {
    nombre: "ctl-plataforma-huella-nextbiometrics",
    familia: Plataforma,
    reglas: &[Regla::usb(0x298d, 0x1010), Regla::usb(0x298d, 0x2020)],
    firmware: &[],
    iniciar: iniciar,
}
