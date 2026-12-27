//! Veridicom 5thSense (061a:0110): se apoya el dedo; el equipo pide cuadros
//! de 300x288 hasta ver uno con dedo y compara.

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

const ENTRADA: u8 = 0x81;
const PLAZO: u32 = 1000;
const ANCHO: usize = 300;
const ALTO: usize = 288;
/// Doce líneas por pedido.
const TANDA: usize = ANCHO * 12;
const REG_CONTRASTE: u8 = 0x02;
const REG_GANANCIA: u8 = 0x03;
const ESCANEAR: u8 = 0xc1;
/// El cuadro central de 64x64 que decide si hay dedo, y su gris máximo.
const CUADRO: (usize, usize, usize) = (111, 117, 64);
const CON_DEDO: u32 = 100;

struct Vcom5s;

impl Vcom5s {
    async fn cuadro(&mut self, e: &Enlace) -> Result<Imagen, Fallo> {
        e.control_entrada(ESCANEAR, 0, 0, 0)?;
        let mut puntos = Vec::with_capacity(ANCHO * ALTO);
        while puntos.len() < ANCHO * ALTO {
            let t = e.leer(ENTRADA, TANDA, PLAZO).await?;
            if t.len() != TANDA {
                return Err(Fallo::protocolo("el lector Veridicom mandó una tanda cortada"));
            }
            puntos.extend_from_slice(&t);
        }
        Ok(Imagen::nueva(ANCHO, ALTO, puntos))
    }

    fn hay_dedo(im: &Imagen) -> bool {
        let (fila, columna, lado) = CUADRO;
        let suma: u32 = (fila..fila + lado)
            .flat_map(|y| (columna..columna + lado).map(move |x| (y, x)))
            .map(|(y, x)| im.pixeles.get(y * ANCHO + x).map_or(u32::from(u8::MAX), |&p| u32::from(p)))
            .sum();
        suma / (lado * lado) as u32 <= CON_DEDO
    }
}

impl SensorImagen for Vcom5s {
    async fn preparar(&mut self, e: &Enlace) -> Result<Ficha, Fallo> {
        e.reanudar().ok();
        e.control_salida(REG_CONTRASTE, 0x01, 0, &[])?;
        e.control_salida(REG_GANANCIA, 0x29, 0, &[])?;
        Ok(Ficha { nombre: String::from("lector de huella Veridicom 5thSense"), capacidad: 0, detalle: String::from("300x288") })
    }

    async fn capturar(&mut self, e: &Enlace) -> Result<Imagen, Fallo> {
        loop {
            let im = self.cuadro(e).await?;
            if Self::hay_dedo(&im) {
                return self.cuadro(e).await;
            }
            e.pausa(10).await?;
        }
    }

    async fn levantar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        while Self::hay_dedo(&self.cuadro(e).await?) {
            e.pausa(50).await?;
        }
        Ok(())
    }

    async fn reposar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        let _ = e.leer(ENTRADA, ANCHO * ALTO, 100).await;
        Ok(())
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    iniciar_lector(contexto, |_, _| Ok(EnEquipo(Vcom5s)))
}

controlador::modulo! {
    nombre: "ctl-plataforma-huella-veridicom",
    familia: Plataforma,
    reglas: &[Regla::usb(0x061a, 0x0110)],
    firmware: &[],
    iniciar: iniciar,
}
