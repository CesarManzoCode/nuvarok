//! Los de ELAN de deslizamiento: tiras de la imagen mientras el dedo pasa,
//! restado el fondo y normalizadas, y armadas con `huella::armado`.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use controlador::familias::plataforma::SucesoHuella;
use controlador::{Causa, Fallo};
use huella::Imagen;
use lector_huella::{Enlace, Ficha, SensorImagen};

pub const COMUN: u8 = 0;
pub const V0907: u8 = 1;
pub const V0C03: u8 = 2;
pub const V0C42: u8 = 3;
pub const V0C58: u8 = 4;

const ORDENES: u8 = 0x01;
const IMAGENES: u8 = 0x82;
const RESPUESTAS: u8 = 0x83;
const PLAZO: u32 = 10_000;
/// Sin otra tira en este tiempo, el dedo ya pasó.
const PLAZO_DEDO: u32 = 200;
const TIRAS_MINIMAS: usize = 7;
const TIRAS_MAXIMAS: usize = 30;
/// Las últimas salen con el dedo levantándose.
const TIRAS_DE_MAS: usize = 2;
/// Alto de tira que se arma.
const ALTO_MAXIMO: usize = 50;
/// Desde este firmware el lector sabe calibrarse.
const FIRMWARE_CALIBRA: u16 = 0x0138;
const DELTA_CALIBRACION: u32 = 500;
const INTENTOS: u8 = 8;

pub struct Imagenes {
    variante: u8,
    firmware: u16,
    ancho: usize,
    /// Alto que entrega el sensor y el que se usa.
    alto_crudo: usize,
    alto: usize,
}

fn mal(que: &str) -> Fallo {
    Fallo::protocolo(format!("el lector ELAN contestó mal a {}", que))
}

/// Reparte los valores en tres tramos (35, 35 y 30 %) a 0..255.
fn en_tercios(v: &[u16]) -> Vec<u8> {
    let mut orden = v.to_vec();
    orden.sort_unstable();
    let n = orden.len();
    if n == 0 {
        return Vec::new();
    }
    let l0 = u32::from(orden[0]);
    let l1 = u32::from(orden[n * 3 / 10]).max(l0 + 1);
    let l2 = u32::from(orden[n * 65 / 100]).max(l1 + 1);
    let l3 = u32::from(orden[n - 1]).max(l2 + 1);
    v.iter()
        .map(|&p| {
            let p = u32::from(p);
            let r = match () {
                () if p < l1 => p.saturating_sub(l0) * 99 / (l1 - l0),
                () if p < l2 => 99 + (p - l1) * 56 / (l2 - l1),
                () => 155 + p.saturating_sub(l2) * 100 / (l3 - l2),
            };
            r.min(255) as u8
        })
        .collect()
}

fn lineal(v: &[u16]) -> Vec<u8> {
    let menor = u32::from(v.iter().copied().min().unwrap_or(0));
    let mayor = u32::from(v.iter().copied().max().unwrap_or(0));
    v.iter().map(|&p| ((u32::from(p) - menor) * 255 / (mayor - menor).max(1)) as u8).collect()
}

impl Imagenes {
    pub fn nuevo(variante: u8) -> Imagenes {
        Imagenes { variante, firmware: 0, ancho: 0, alto_crudo: 0, alto: 0 }
    }

    async fn pedir(&mut self, e: &Enlace, orden: [u8; 2], largo: usize) -> Result<Vec<u8>, Fallo> {
        e.escribir(ORDENES, &orden)?;
        // El 0c42 agrega un byte a las respuestas de uno.
        let pedir = if self.variante == V0C42 && largo == 1 { 2 } else { largo };
        let r = e.leer(RESPUESTAS, pedir, PLAZO).await?;
        if r.len() < largo {
            return Err(mal("una orden: respuesta corta"));
        }
        Ok(r)
    }

    /// Una tira, ya acostada y sin los márgenes.
    async fn tira(&mut self, e: &Enlace) -> Result<Vec<u16>, Fallo> {
        e.escribir(ORDENES, &[0x00, 0x09])?;
        let largo = self.alto_crudo * self.ancho * 2;
        let crudo = e.leer(IMAGENES, largo, PLAZO).await?;
        if crudo.len() != largo {
            return Err(mal("una imagen: cortada"));
        }
        let margen = (self.alto_crudo - self.alto) / 2;
        let mut v = Vec::with_capacity(self.ancho * self.alto);
        for y in 0..self.alto {
            for x in 0..self.ancho {
                let i = if self.variante == V0C03 {
                    x + (y + margen) * self.ancho
                } else {
                    margen + y + x * self.alto_crudo
                };
                v.push(u16::from_le_bytes([crudo[i * 2], crudo[i * 2 + 1]]));
            }
        }
        Ok(v)
    }

    /// El fondo sin dedo, calibrando antes si el lector lo pide.
    async fn fondo(&mut self, e: &Enlace) -> Result<Vec<u16>, Fallo> {
        let fondo = self.tira(e).await?;
        if self.variante != V0C42 && self.firmware < FIRMWARE_CALIBRA {
            return Ok(fondo);
        }
        let m = self.pedir(e, [0x40, 0x24], 2).await?;
        let calibrada = u32::from(m[0]) * 0xff + u32::from(m[1]);
        let media = fondo.iter().map(|&p| u32::from(p)).sum::<u32>() / fondo.len().max(1) as u32;
        let forzar = self.variante == V0C42 && !(2500..=5500).contains(&calibrada);
        if !forzar && media.abs_diff(calibrada) <= DELTA_CALIBRACION {
            return Ok(fondo);
        }
        // Un ciclo entero pasa por 1 (calibrando) y vuelve a 3.
        let mut calibrando = false;
        let intentos = if self.variante == V0C58 { 30 } else { 10 };
        for _ in 0..intentos {
            match self.pedir(e, [0x40, 0x23], 1).await?[0] {
                0x03 if calibrando => return self.tira(e).await,
                0x01 => calibrando = true,
                _ => {}
            }
            e.pausa(50).await?;
        }
        Err(Fallo::nuevo(Causa::Rechazado, "el lector ELAN no terminó de calibrarse"))
    }

    /// Las tiras de una pasada del dedo.
    async fn pasada(&mut self, e: &Enlace) -> Result<Vec<Vec<u16>>, Fallo> {
        // Sin respuesta.
        e.escribir(ORDENES, &[0x40, 0x31])?;
        let mut tiras: Vec<Vec<u16>> = Vec::new();
        let mut esperas = 0;
        while tiras.len() < TIRAS_MAXIMAS {
            e.escribir(ORDENES, &[0x40, 0x3f])?;
            let plazo = if tiras.is_empty() { 0 } else { PLAZO_DEDO };
            let r = match e.leer(RESPUESTAS, 2, plazo).await {
                Ok(r) => r,
                Err(f) if f.causa == Causa::PlazoVencido => break,
                Err(f) => return Err(f),
            };
            match r.first() {
                Some(0x55) => tiras.push(self.tira(e).await?),
                // Todavía no, u ocupado.
                Some(0x00 | 0xaf) if self.variante == V0C58 && esperas < 500 => {
                    esperas += 1;
                    e.pausa(10).await?;
                }
                _ => return Err(mal("la espera del dedo")),
            }
        }
        e.escribir(ORDENES, &[0x00, 0x0b])?;
        Ok(tiras)
    }
}

impl SensorImagen for Imagenes {
    async fn preparar(&mut self, e: &Enlace) -> Result<Ficha, Fallo> {
        let v = self.pedir(e, [0x40, 0x19], 2).await?;
        self.firmware = u16::from_be_bytes([v[0], v[1]]);
        let d = self.pedir(e, [0x00, 0x0c], 4).await?;
        let (mut ancho, mut alto) = if self.variante == V0C03 {
            (usize::from(d[0]), usize::from(d[2]))
        } else {
            (usize::from(d[2]), usize::from(d[0]))
        };
        // Algunos dan el último índice en vez del tamaño.
        if ancho % 2 == 1 && alto % 2 == 1 {
            ancho += 1;
            alto += 1;
        }
        if ancho < 16 || alto < 16 {
            return Err(mal("el tamaño del sensor"));
        }
        self.ancho = ancho;
        self.alto_crudo = alto;
        self.alto = alto.min(ALTO_MAXIMO);
        if self.variante == V0907 {
            self.pedir(e, [0x40, 0x2a], 2).await?;
        }
        Ok(Ficha {
            nombre: String::from("lector de huella ELAN (deslizar)"),
            capacidad: 0,
            detalle: format!("firmware {:x}, {}x{}", self.firmware, ancho, alto),
        })
    }

    async fn capturar(&mut self, e: &Enlace) -> Result<Imagen, Fallo> {
        for _ in 0..INTENTOS {
            let fondo = self.fondo(e).await?;
            let mut tiras = self.pasada(e).await?;
            if tiras.len() < TIRAS_MINIMAS {
                e.suceso(SucesoHuella::Repetir(String::from("deslice el dedo entero por el lector")));
                e.suceso(SucesoHuella::PonerDedo);
                continue;
            }
            tiras.truncate(tiras.len() - TIRAS_DE_MAS);
            let mut listas = Vec::new();
            for t in &tiras {
                let sin_fondo: Vec<u16> = t.iter().zip(&fondo).map(|(a, b)| a.saturating_sub(*b)).collect();
                if sin_fondo.iter().all(|&p| p == 0) {
                    continue;
                }
                listas.push(if self.variante == V0907 { lineal(&sin_fondo) } else { en_tercios(&sin_fondo) });
            }
            if listas.is_empty() {
                e.suceso(SucesoHuella::Repetir(String::from("no apoye el dedo antes de que se lo pidan")));
                e.suceso(SucesoHuella::PonerDedo);
                continue;
            }
            return Ok(huella::armado::armar_tiras(&listas, self.ancho, self.alto));
        }
        // Imagen vacía: quien compara la cuenta como toma mala.
        Ok(Imagen::nueva(self.ancho, self.alto, vec![255; self.ancho * self.alto]))
    }

    async fn reposar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        e.escribir(ORDENES, &[0x00, 0x0b])
    }
}
