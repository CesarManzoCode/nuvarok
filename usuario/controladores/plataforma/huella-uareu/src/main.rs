//! DigitalPersona U.are.U 4000 y 4000B y los lectores de Microsoft que llevan
//! el mismo sensor: registros por control, avisos por interrupción y una imagen
//! de 384x290 que puede venir cifrada. Compara el equipo.

#![no_std]
#![no_main]

extern crate alloc;

mod imagen;

use alloc::boxed::Box;
use alloc::string::String;

use biblioteca::llamada::azar_obtener;
use controlador::familias::plataforma::{ControladorPlataforma, Plataforma};
use controlador::{Causa, Contexto, Fallo, Regla};
use cripto::aes::Aes;
use huella::Imagen;
use lector_huella::{EnEquipo, Enlace, Ficha, SensorImagen, iniciar as iniciar_lector};

const AVISOS: u8 = 0x81;
const DATOS: u8 = 0x82;
const PEDIDO: u8 = 0x04;
const PLAZO: u32 = 5000;

const REG_ESTADO: u16 = 0x07;
const REG_INDICE_CLAVE: u16 = 0x33;
const REG_CLAVE: u16 = 0x34;
const REG_MODO: u16 = 0x4e;
const REG_APARATO: u16 = 0xf0;
const REG_RESPUESTA: u16 = 0x2000;
const REG_DESAFIO: u16 = 0x2010;

const ESPERAR_DEDO: u8 = 0x10;
const ESPERAR_SIN_DEDO: u8 = 0x12;
const CAPTURAR: u8 = 0x20;
const APAGADO: u8 = 0x70;

const AVISO_ENCENDIDO: u16 = 0x56aa;
const AVISO_DEDO: u16 = 0x0101;
const AVISO_SIN_DEDO: u16 = 0x0200;
const AVISO_MUERTO: u16 = 0x0800;

/// La clave con la que el equipo contesta el desafío del sensor.
const CLAVE_DESAFIO: [u8; 16] =
    [0x79, 0xac, 0x91, 0x79, 0x5c, 0xa1, 0x47, 0x8e, 0x98, 0xe0, 0x0f, 0x3c, 0x59, 0x8f, 0x5f, 0x4b];

/// `dato`: banderas del modelo.
const CON_DESAFIO: u64 = 1;
/// El 4000B entrega la imagen girada media vuelta.
const GIRADA: u64 = 2;

struct UareU {
    dato: u64,
}

impl UareU {
    fn escribir(e: &Enlace, registro: u16, datos: &[u8]) -> Result<(), Fallo> {
        e.control_salida(PEDIDO, registro, 0, datos)
    }

    fn leer(e: &Enlace, registro: u16, largo: usize) -> Result<alloc::vec::Vec<u8>, Fallo> {
        let r = e.control_entrada(PEDIDO, registro, 0, largo)?;
        if r.len() != largo {
            return Err(Fallo::protocolo(alloc::format!("el lector devolvió corto el registro {:#06x}", registro)));
        }
        Ok(r)
    }

    fn estado(e: &Enlace) -> Result<u8, Fallo> {
        Ok(Self::leer(e, REG_ESTADO, 1)?[0])
    }

    /// El próximo aviso del sensor.
    async fn aviso(e: &Enlace, plazo: u32) -> Result<u16, Fallo> {
        let a = e.leer(AVISOS, 64, plazo).await?;
        match a.get(..2) {
            Some(&[x, y]) if u16::from_be_bytes([x, y]) == AVISO_MUERTO => {
                Err(Fallo::protocolo("el sensor avisó que dejó de funcionar"))
            }
            Some(&[x, y]) => Ok(u16::from_be_bytes([x, y])),
            _ => Err(Fallo::protocolo("aviso del sensor demasiado corto")),
        }
    }

    async fn esperar_aviso(e: &Enlace, cual: u16) -> Result<(), Fallo> {
        while Self::aviso(e, 0).await? != cual {}
        Ok(())
    }

    fn contestar_desafio(e: &Enlace) -> Result<(), Fallo> {
        let aes = Aes::nuevo(&CLAVE_DESAFIO).map_err(|x| Fallo::protocolo(alloc::format!("AES: {:?}", x)))?;
        let d = Self::leer(e, REG_DESAFIO, 16)?;
        let mut bloque = [0u8; 16];
        bloque.copy_from_slice(&d);
        aes.cifrar_bloque(&mut bloque);
        Self::escribir(e, REG_RESPUESTA, &bloque)
    }

    /// Enciende el sensor; `false` si no avisó que el barrido está alimentado.
    async fn encender(&mut self, e: &Enlace) -> Result<bool, Fallo> {
        let mut estado = Self::estado(e)?;
        if estado & 0x84 == 0x84 {
            Self::escribir(e, REG_ESTADO, &[estado & 0x0f])?;
            let mut vueltas = 100;
            loop {
                estado = Self::estado(e)?;
                if estado & 0x01 != 0 {
                    break;
                }
                vueltas -= 1;
                if vueltas == 0 {
                    return Err(Fallo::plazo("el sensor no se reinició"));
                }
                e.pausa(10).await?;
            }
        }
        if estado & 0x80 == 0 {
            Self::escribir(e, REG_ESTADO, &[estado | 0x80])?;
        }
        let pedido = Self::estado(e)? & 0x0f;
        let mut vueltas = 100;
        loop {
            Self::escribir(e, REG_ESTADO, &[pedido])?;
            if Self::estado(e)? & 0x80 == 0 {
                break;
            }
            vueltas -= 1;
            if vueltas == 0 {
                return Err(Fallo::plazo("el sensor no enciende"));
            }
            e.pausa(10).await?;
            if self.dato & CON_DESAFIO != 0 {
                Self::contestar_desafio(e)?;
            }
        }
        for _ in 0..4 {
            match Self::aviso(e, 300).await {
                Ok(AVISO_ENCENDIDO) => return Ok(true),
                Ok(_) => {}
                Err(f) if f.causa == Causa::PlazoVencido => return Ok(false),
                Err(f) => return Err(f),
            }
        }
        Ok(false)
    }
}

impl SensorImagen for UareU {
    async fn preparar(&mut self, e: &Enlace) -> Result<Ficha, Fallo> {
        e.reanudar().ok();
        let mut intentos = 0;
        while !self.encender(e).await? {
            intentos += 1;
            if intentos == 3 {
                return Err(Fallo::plazo("el sensor no avisó que encendió"));
            }
        }
        let v = Self::leer(e, REG_APARATO, 16)?;
        Ok(Ficha {
            nombre: String::from("lector de huella DigitalPersona"),
            capacidad: 0,
            detalle: alloc::format!("versión {}.{}, firmware {}.{}", v[10], v[11], v[4], v[5]),
        })
    }

    async fn capturar(&mut self, e: &Enlace) -> Result<Imagen, Fallo> {
        loop {
            Self::escribir(e, REG_MODO, &[ESPERAR_DEDO])?;
            Self::esperar_aviso(e, AVISO_DEDO).await?;
            Self::escribir(e, REG_MODO, &[CAPTURAR])?;
            let cruda = e.leer(DATOS, imagen::LARGO, PLAZO).await?;
            if let Some(mut im) = imagen::armar(e, cruda)? {
                im.invertir();
                if self.dato & GIRADA != 0 {
                    im.pixeles.reverse();
                }
                return Ok(im);
            }
            e.pausa(20).await?;
        }
    }

    async fn levantar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        Self::escribir(e, REG_MODO, &[ESPERAR_SIN_DEDO])?;
        Self::esperar_aviso(e, AVISO_SIN_DEDO).await
    }

    async fn reposar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        Self::escribir(e, REG_MODO, &[APAGADO])?;
        let _ = e.leer(DATOS, imagen::LARGO, 100).await;
        Ok(())
    }
}

fn azar() -> Result<u32, Fallo> {
    let mut b = [0u8; 4];
    azar_obtener(&mut b).map_err(|x| Fallo::sistema("AzarObtener", x))?;
    Ok(u32::from_le_bytes(b) & 0x7fff_ffff)
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    iniciar_lector(contexto, |_, dato| Ok(EnEquipo(UareU { dato })))
}

const fn r(fabricante: u16, producto: u16, dato: u64) -> Regla {
    Regla::usb(fabricante, producto).interfaz_usb(0xff, 0xff, 0xff).dato(dato)
}

controlador::modulo! {
    nombre: "ctl-plataforma-huella-uareu",
    familia: Plataforma,
    reglas: &[
        r(0x045e, 0x00bb, 0), r(0x045e, 0x00bc, 0), r(0x045e, 0x00bd, 0), r(0x045e, 0x00ca, CON_DESAFIO),
        r(0x05ba, 0x0007, 0), r(0x05ba, 0x0008, 0), r(0x05ba, 0x000a, GIRADA),
    ],
    firmware: &[],
    iniciar: iniciar,
}
