//! SecuGen Hamster Pro 20 (1162:2200): se apoya el dedo. El sensor entrega un
//! cuadro crudo de 956x688; el controlador detecta el dedo contra un cuadro
//! sin él, lo reduce a 300x400 y lo corrige con la imagen de referencia que
//! guarda el aparato. Compara el equipo.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::familias::plataforma::{ControladorPlataforma, Plataforma};
use controlador::{Causa, Contexto, Fallo, Regla};
use huella::Imagen;
use lector_huella::{EnEquipo, Enlace, Ficha, SensorImagen, iniciar as iniciar_lector};

const DATOS: u8 = 0x82;
const PLAZO: u32 = 10_000;

const EMPEZAR_FLUJO: u8 = 1;
const PARAR_FLUJO: u8 = 2;
const CAPTURAR: u8 = 5;
const LEER_DATOS: u8 = 8;
const LUZ: u8 = 17;
const ESTADO: u8 = 22;
const REGISTRO: u8 = 34;
const APARATO: u8 = 37;
const EXPOSICION: u8 = 64;
const DIRECCION_REGISTROS: u16 = 0x37;

const ANCHO_CRUDO: usize = 956;
const ALTO_CRUDO: usize = 688;
const CRUDO: usize = ANCHO_CRUDO * ALTO_CRUDO;
/// El cuadro y los 192 bytes que lo siguen.
const FLUJO: usize = CRUDO + 192;
const TANDA: usize = 65536;
const ANCHO: usize = 300;
const ALTO: usize = 400;

const EXPOSICION_DE_CALIBRACION: u16 = 1000;
const EXPOSICION_NORMAL: u16 = 1116;

/// Los datos de fábrica: dónde empiezan, en trozos de cuánto y cuánto son.
const INICIO_DATOS: u16 = 0x2000;
const TROZO_DATOS: usize = 4096;
const DATOS_DE_FABRICA: usize = 22942;
const REFERENCIA: usize = 0x1df8;
const ANCHO_REFERENCIA: usize = 150;
const ALTO_REFERENCIA: usize = 100;
const GRIS_OBJETIVO: usize = 0x5892;
const GRIS_POR_OMISION: i32 = 240;

/// Brillo medio sobre el cuadro vacío desde el que hay dedo, y bajo el que el
/// cuadro sirve de referencia nueva.
const CON_DEDO: u32 = 25;
const SIN_NADA: u32 = 5;

/// Pares `registro, valor`.
const ARRANQUE: &[u8] = include_bytes!("datos/sido020a_init_regs.bin");
const ARRANQUE_TARDIO: &[u8] = include_bytes!("datos/late_init_regs.bin");
const VENTANA_DE_CAPTURA: &[u8] = include_bytes!("datos/capture_window_regs.bin");
const VENTANA_DE_CUADRO: &[u8] = include_bytes!("datos/frame_window_regs.bin");
const CURVA: &[u8; 256] = include_bytes!("datos/curva.bin");

#[derive(Default)]
struct Hamster {
    /// El último cuadro sin dedo.
    vacio: Vec<u8>,
    /// La referencia de fábrica llevada al tamaño de la imagen.
    referencia: Vec<u8>,
    gris: i32,
}

/// Lleva una imagen a otro tamaño por interpolación de los cuatro vecinos.
fn escalar(origen: &[u8], (a, h): (usize, usize), (na, nh): (usize, usize)) -> Vec<u8> {
    let mut v = Vec::with_capacity(na * nh);
    for y in 0..nh {
        let fy = y * (h - 1) * 256 / (nh - 1);
        let (y0, py) = (fy >> 8, (fy & 0xff) as u32);
        let y1 = (y0 + 1).min(h - 1);
        for x in 0..na {
            let fx = x * (a - 1) * 256 / (na - 1);
            let (x0, px) = (fx >> 8, (fx & 0xff) as u32);
            let x1 = (x0 + 1).min(a - 1);
            let p = |x: usize, y: usize| u32::from(origen[y * a + x]);
            let arriba = p(x0, y0) * (256 - px) + p(x1, y0) * px;
            let abajo = p(x0, y1) * (256 - px) + p(x1, y1) * px;
            v.push(((arriba * (256 - py) + abajo * py + 32768) >> 16).min(255) as u8);
        }
    }
    v
}

impl Hamster {
    fn orden(e: &Enlace, pedido: u8, valor: u16) -> Result<(), Fallo> {
        e.control_salida(pedido, valor, 0, &[])
    }

    fn registro(e: &Enlace, registro: u8, valor: u8) -> Result<(), Fallo> {
        e.control_salida(REGISTRO, DIRECCION_REGISTROS, u16::from(registro), &[valor])
    }

    /// Escribe cada registro y lo relee, como pide el sensor.
    fn tabla(e: &Enlace, t: &[u8]) -> Result<(), Fallo> {
        for par in t.chunks_exact(2) {
            Self::registro(e, par[0], par[1])?;
            if e.control_entrada(REGISTRO, DIRECCION_REGISTROS, u16::from(par[0]), 1)?.is_empty() {
                return Err(Fallo::protocolo(alloc::format!("el SecuGen no devolvió el registro {:#04x}", par[0])));
            }
        }
        Ok(())
    }

    fn exposicion(e: &Enlace, valor: u16) -> Result<(), Fallo> {
        let [alto, bajo] = valor.to_be_bytes();
        e.control_salida(EXPOSICION, 0, 0, &[alto, bajo, 0, 0])
    }

    /// Un cuadro crudo entero.
    async fn cuadro(&mut self, e: &Enlace, exposicion: Option<u16>) -> Result<Vec<u8>, Fallo> {
        Self::registro(e, 0x32, 0)?;
        if let Some(x) = exposicion {
            Self::exposicion(e, x)?;
        }
        Self::orden(e, CAPTURAR, 1)?;
        Self::orden(e, EMPEZAR_FLUJO, 0)?;
        let mut v = Vec::with_capacity(FLUJO);
        while v.len() < FLUJO {
            let pedido = TANDA.min(FLUJO - v.len());
            let t = e.leer(DATOS, pedido, PLAZO).await?;
            v.extend_from_slice(&t);
            if t.len() < pedido {
                break;
            }
        }
        Self::orden(e, PARAR_FLUJO, 0)?;
        if v.len() < CRUDO {
            return Err(Fallo::protocolo(alloc::format!("cuadro cortado del SecuGen: {} de {} bytes", v.len(), CRUDO)));
        }
        v.truncate(CRUDO);
        Ok(v)
    }

    /// Los datos de fábrica: la referencia y el gris al que se lleva.
    fn leer_fabrica(&mut self, e: &Enlace) -> Result<(), Fallo> {
        let mut datos = Vec::with_capacity(DATOS_DE_FABRICA);
        let mut donde = INICIO_DATOS;
        while datos.len() < DATOS_DE_FABRICA {
            let pedido = TROZO_DATOS.min(DATOS_DE_FABRICA - datos.len());
            let t = e.control_entrada(LEER_DATOS, 0, donde, pedido)?;
            if t.is_empty() {
                break;
            }
            datos.extend_from_slice(&t);
            donde = donde.wrapping_add(TROZO_DATOS as u16);
        }
        let referencia = datos.get(REFERENCIA..REFERENCIA + ANCHO_REFERENCIA * ALTO_REFERENCIA);
        self.referencia = referencia
            .map(|r| escalar(r, (ANCHO_REFERENCIA, ALTO_REFERENCIA), (ANCHO, ALTO)))
            .unwrap_or_default();
        self.gris = datos
            .get(GRIS_OBJETIVO..GRIS_OBJETIVO + 2)
            .map_or(GRIS_POR_OMISION, |g| i32::from(u16::from_le_bytes([g[0], g[1]])));
        Ok(())
    }

    /// Cuánto brilla el centro del cuadro por encima del vacío.
    fn brillo(&self, c: &[u8]) -> u32 {
        let (mut suma, mut n) = (0u64, 0u64);
        for y in ALTO_CRUDO / 4..3 * ALTO_CRUDO / 4 {
            for x in ANCHO_CRUDO / 4..3 * ANCHO_CRUDO / 4 {
                let i = y * ANCHO_CRUDO + x;
                suma += u64::from(c[i].saturating_sub(self.vacio.get(i).copied().unwrap_or(0)));
                n += 1;
            }
        }
        (suma / n.max(1)) as u32
    }

    /// Reduce, corrige, invierte y gira media vuelta.
    fn revelar(&self, crudo: &[u8]) -> Imagen {
        let mut puntos = escalar(crudo, (ANCHO_CRUDO, ALTO_CRUDO), (ANCHO, ALTO));
        for (p, &r) in puntos.iter_mut().zip(&self.referencia) {
            let correccion = ((self.gris - i32::from(r)) * i32::from(CURVA[usize::from(*p)])) >> 8;
            *p = (i32::from(*p) + correccion).clamp(0, 255) as u8;
        }
        puntos.reverse();
        let mut imagen = Imagen::nueva(ANCHO, ALTO, puntos);
        imagen.invertir();
        imagen
    }

    /// Un cuadro de sondeo; dice si hay dedo y renueva el vacío.
    async fn sondear(&mut self, e: &Enlace) -> Result<bool, Fallo> {
        let c = self.cuadro(e, Some(EXPOSICION_NORMAL)).await?;
        let brillo = self.brillo(&c);
        if brillo <= SIN_NADA {
            self.vacio = c;
        }
        Ok(brillo >= CON_DEDO)
    }
}

impl SensorImagen for Hamster {
    async fn preparar(&mut self, e: &Enlace) -> Result<Ficha, Fallo> {
        e.reanudar().ok();
        e.control_entrada(APARATO, 0, 0, 30)?;
        Self::tabla(e, ARRANQUE)?;
        Self::registro(e, 0x03, 0x05)?;
        Self::tabla(e, ARRANQUE_TARDIO)?;
        Self::tabla(e, VENTANA_DE_CAPTURA)?;
        Self::orden(e, CAPTURAR, 1)?;
        self.leer_fabrica(e)?;
        self.cuadro(e, Some(EXPOSICION_DE_CALIBRACION)).await?;
        Self::tabla(e, VENTANA_DE_CUADRO)?;
        // El paso de los valores de arranque a los de uso.
        Self::registro(e, 0x32, 0)?;
        Self::exposicion(e, EXPOSICION_NORMAL)?;
        for (r, v) in [(0x32, 0x00), (0x30, 0x04), (0x31, 0x5c), (0x32, 0x00), (0x32, 0x24)] {
            Self::registro(e, r, v)?;
        }
        Self::exposicion(e, EXPOSICION_NORMAL)?;
        self.vacio = self.cuadro(e, None).await?;
        let sin_referencia = if self.referencia.is_empty() { ", sin referencia de fábrica" } else { "" };
        Ok(Ficha {
            nombre: String::from("lector de huella SecuGen Hamster Pro 20"),
            capacidad: 0,
            detalle: alloc::format!("300x400{}", sin_referencia),
        })
    }

    async fn capturar(&mut self, e: &Enlace) -> Result<Imagen, Fallo> {
        Self::orden(e, LUZ, 1)?;
        while !self.sondear(e).await? {
            e.pausa(200).await?;
        }
        let c = self.cuadro(e, Some(EXPOSICION_NORMAL)).await?;
        e.control_entrada(ESTADO, 0, 0, 4)?;
        Self::orden(e, LUZ, 0)?;
        Ok(self.revelar(&c))
    }

    async fn levantar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        while self.sondear(e).await? {
            e.pausa(200).await?;
        }
        Ok(())
    }

    async fn reposar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        if let Err(f) = e.leer(DATOS, TANDA, 100).await
            && f.causa == Causa::Ausente
        {
            return Err(f);
        }
        Self::orden(e, PARAR_FLUJO, 0)?;
        Self::orden(e, LUZ, 0)
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    iniciar_lector(contexto, |_, _| Ok(EnEquipo(Hamster::default())))
}

controlador::modulo! {
    nombre: "ctl-plataforma-huella-secugen",
    familia: Plataforma,
    reglas: &[Regla::usb(0x1162, 0x2200).interfaz_usb(0xff, 0xff, 0xff)],
    firmware: &[],
    iniciar: iniciar,
}
