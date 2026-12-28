//! Los sensores de deslizar de ELAN por SPI (`ELAN7001`, `ELAN70A1`): puntos de
//! 16 bits, un sensor estrecho que hay que calibrar, un fondo sin dedo que se
//! resta y las tiras que se juntan mientras el dedo pasa.
//!
//! El sensor no dice en qué eje quedó montado: se arman las tiras de las dos
//! maneras y se toma la que mejor encaja.

use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::tiempo::monotonico;
use controlador::buses::spi::Tramo;
use controlador::familias::plataforma::SucesoHuella;
use controlador::{Causa, Fallo};
use huella::Imagen;
use huella::armado::armar_tiras_medido;
use lector_huella::{Enlace, Ficha, SensorImagen};

use crate::tablas::*;

const ORDEN_CAPTURAR: u8 = 0x01;
const ORDEN_ESTADO: u8 = 0x03;
const ORDEN_CALIBRAR: u8 = 0x04;
const ORDEN_PAGINA: u8 = 0x07;
const ORDEN_ALTO: u8 = 0x08;
const ORDEN_ANCHO: u8 = 0x09;
const ORDEN_VERSION: u8 = 0x0a;
const ORDEN_DATOS: u8 = 0x10;
const ORDEN_REINICIAR: u8 = 0x31;
const LEER_REGISTRO: u8 = 0x40;
const ESCRIBIR_REGISTRO: u8 = 0x80;
const CUADRO_LISTO: u8 = 0x04;

/// El modelo de dos páginas de registros y el cuadro entero de una vez.
const SENSOR_HV: u8 = 0x0e;

/// `(identificador, alto, ancho, versión, con memoria OTP)`.
const SENSORES: [(u8, usize, usize, u8, bool); 15] = [
    (0x0, 0x78, 0x78, 0, false), (0x1, 0x78, 0x78, 1, true), (0x2, 0xa0, 0xa0, 0, false),
    (0x3, 0xd0, 0x50, 0, false), (0x4, 0xc0, 0x38, 0, false), (0x5, 0x60, 0x60, 0, false),
    (0x6, 0x60, 0x60, 1, true), (0x7, 0x60, 0x60, 2, true), (0x8, 0xa0, 0x50, 1, true),
    (0x9, 0x90, 0x40, 1, true), (0xa, 0x90, 0x40, 2, true), (0xb, 0x40, 0x58, 1, true),
    (0xc, 0x50, 0x50, 1, false), (0xd, 0x47, 0x80, 1, true), (0xe, 0x50, 0x50, 2, false),
];

/// Alto máximo de una tira.
const ALTO_DE_TIRA: usize = 43;
const TIRAS_MINIMAS: usize = 8;
const TIRAS_MAXIMAS: usize = 21;
/// Cuadros iguales seguidos para darlos por ciertos.
const REPETIDOS: u8 = 2;
/// Porcentaje de puntos bajo el fondo que separa dedo de vacío.
const BAJO_FONDO_CON_DEDO: usize = 3;
const BAJO_FONDO_VACIO: usize = 6;
const VARIANZA_CON_DEDO: u64 = 592 * 592;
const VARIANZA_VACIA: u64 = 350 * 350;
/// Con menos diferencia que esto, el dedo no se movió entre dos cuadros.
const SIN_MOVERSE: u64 = 250 * 250;

/// Medias de calibración.
const MEDIA_SIN_DEDO: u32 = 1000;
const MEDIA_MINIMA: u32 = 3000;
const MEDIA_MAXIMA: u32 = 8000;
const MEDIA_HV: u32 = 3000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Parece {
    Dedo,
    Vacio,
    Dudoso,
}

#[derive(Default)]
pub struct ElanSpi {
    sensor: u8,
    ancho: usize,
    alto: usize,
    fondo: Vec<u16>,
}

fn media(v: &[u16]) -> u32 {
    (v.iter().map(|&p| u64::from(p)).sum::<u64>() / v.len().max(1) as u64) as u32
}

fn varianza(v: &[u64]) -> u64 {
    let n = v.len().max(1) as u64;
    let m = v.iter().sum::<u64>() / n;
    v.iter().map(|&p| p.abs_diff(m).saturating_mul(p.abs_diff(m))).sum::<u64>() / n
}

impl ElanSpi {
    fn mandar(e: &Enlace, bytes: &[u8]) -> Result<(), Fallo> {
        e.spi(&mut [Tramo::Escribir(bytes)])
    }

    fn pedir(e: &Enlace, orden: &[u8], respuesta: &mut [u8]) -> Result<(), Fallo> {
        e.spi(&mut [Tramo::Escribir(orden), Tramo::Leer(respuesta)])
    }

    fn consulta(e: &Enlace, orden: u8) -> Result<u8, Fallo> {
        let mut r = [0u8; 1];
        Self::pedir(e, &[orden, 0xff], &mut r)?;
        Ok(r[0])
    }

    fn registro(e: &Enlace, registro: u8) -> Result<u8, Fallo> {
        let mut r = [0u8; 1];
        Self::pedir(e, &[registro | LEER_REGISTRO], &mut r)?;
        Ok(r[0])
    }

    fn escribir(e: &Enlace, registro: u8, valor: u8) -> Result<(), Fallo> {
        Self::mandar(e, &[registro | ESCRIBIR_REGISTRO, valor])
    }

    fn tabla(e: &Enlace, t: &[(u8, u8)]) -> Result<(), Fallo> {
        t.iter().try_for_each(|&(r, v)| Self::escribir(e, r, v))
    }

    async fn reiniciar(e: &Enlace) -> Result<(), Fallo> {
        Self::mandar(e, &[ORDEN_REINICIAR])?;
        e.pausa(4).await
    }

    /// Averigua qué sensor es por sus medidas, su versión y el registro 0x17.
    fn reconocer(&mut self, e: &Enlace) -> Result<bool, Fallo> {
        let alto = usize::from(Self::consulta(e, ORDEN_ALTO)?) + 1;
        let ancho = usize::from(Self::consulta(e, ORDEN_ANCHO)?) + 1;
        let registro_17 = Self::registro(e, 0x17)?;
        let cruda = Self::consulta(e, ORDEN_VERSION)?;
        let (alto, ancho, version) = match (alto, ancho) {
            (0xa1, 0xa1) | (0xd1, 0x51) | (0xc1, 0x39) => (alto - 1, ancho - 1, 0),
            (0x60, 0x60) => (alto, ancho, u8::from(registro_17 & 0x80 != 0)),
            (0xa0, 0x50) | (0x90, 0x40) | (0x78, 0x78) => (alto, ancho, 1),
            (0x40, 0x58) | (0x50, 0x50) => (alto, ancho, (cruda & 0x70) >> 4),
            _ => (0x78, 0x78, 0),
        };
        let s = SENSORES.iter().find(|s| (s.1, s.2, s.3) == (alto, ancho, version)).ok_or_else(|| {
            Fallo::no_soportado(&alloc::format!("sensor ELAN SPI desconocido: {}x{}, versión {}", ancho, alto, version))
        })?;
        (self.sensor, self.alto, self.ancho) = (s.0, s.1, s.2);
        Ok(s.4)
    }

    /// Los ajustes de tensión que salen de la memoria OTP del sensor.
    async fn ajustar_otp(&mut self, e: &Enlace) -> Result<(), Fallo> {
        let vref = Self::registro(e, 0x3d)? & 0x3f;
        Self::escribir(e, 0x3d, vref)?;
        Self::escribir(e, 0x28, 0x78)?;
        let limite = monotonico().saturating_add(12_000_000);
        let modo = loop {
            let ocupado = Self::registro(e, 0x28)? & 0x40 != 0;
            if ocupado {
                if monotonico() > limite {
                    break 2;
                }
                e.pausa(1).await?;
                continue;
            }
            let r = Self::registro(e, 0x27)?;
            if r & 0x80 != 0 {
                break 2;
            }
            if r & 0x06 == 0x06 {
                let dac = Self::registro(e, 0x07)? | 0x80;
                Self::escribir(e, 0x07, dac)?;
                Self::escribir(e, 0x0a, 0x97)?;
                break (r & 1) + 1;
            }
            if monotonico() > limite {
                break 2;
            }
        };
        Self::escribir(e, 0x0b, if modo == 2 { 0x72 } else { 0x71 })?;
        Self::escribir(e, 0x0c, if modo == 2 { 0x62 } else { 0x49 })
    }

    async fn esperar_cuadro(e: &Enlace, ms: i64) -> Result<(), Fallo> {
        let limite = monotonico().saturating_add(ms.saturating_mul(1_000_000));
        let mut vueltas = 0u32;
        while Self::consulta(e, ORDEN_ESTADO)? & CUADRO_LISTO == 0 {
            if monotonico() > limite {
                return Err(Fallo::plazo("el sensor ELAN SPI no terminó la toma"));
            }
            vueltas += 1;
            if vueltas.is_multiple_of(64) {
                e.pausa(1).await?;
            }
        }
        Ok(())
    }

    /// Un cuadro de `ancho`×`alto` puntos.
    async fn cuadro(&mut self, e: &Enlace) -> Result<Vec<u16>, Fallo> {
        let n = self.ancho * self.alto;
        let mut puntos = Vec::with_capacity(n);
        Self::mandar(e, &[ORDEN_CAPTURAR])?;
        if self.sensor == SENSOR_HV {
            Self::esperar_cuadro(e, 50).await?;
            let mut r = alloc::vec![0u8; self.alto * (self.ancho * 2 + 48)];
            Self::pedir(e, &[ORDEN_DATOS, 0], &mut r)?;
            // Los 0xff son relleno.
            let mut alto_byte = None;
            for &b in r.iter().filter(|&&b| b != 0xff) {
                match alto_byte.take() {
                    None => alto_byte = Some(b),
                    Some(a) if puntos.len() < n => puntos.push(u16::from_be_bytes([a, b])),
                    Some(_) => break,
                }
            }
        } else {
            let mut linea = alloc::vec![0u8; self.ancho * 2];
            for _ in 0..self.alto {
                Self::esperar_cuadro(e, 100).await?;
                Self::pedir(e, &[ORDEN_DATOS, 0], &mut linea)?;
                puntos.extend(linea.chunks_exact(2).map(|p| u16::from_be_bytes([p[0], p[1]])));
            }
        }
        if puntos.len() != n {
            return Err(Fallo::protocolo("el sensor ELAN SPI no llenó el cuadro"));
        }
        Ok(puntos)
    }

    fn con_dedo_al_calibrar() -> Fallo {
        Fallo::nuevo(Causa::Rechazado, "quite el dedo del lector: no se pudo calibrar")
    }

    fn tabla_de_una_pagina(&self) -> &'static [(u8, u8)] {
        match self.sensor {
            0x0 => CALIBRACION_ID0,
            0x5 | 0x7 => CALIBRACION_ID57,
            0x6 => CALIBRACION_ID6,
            _ => CALIBRACION_DEFAULT,
        }
    }

    async fn calibrar_una_pagina(&mut self, e: &Enlace) -> Result<(), Fallo> {
        Self::escribir(e, 0x00, 0x5a)?;
        Self::mandar(e, &[ORDEN_CALIBRAR])?;
        e.pausa(1).await?;
        Self::tabla(e, self.tabla_de_una_pagina())?;
        let mut dac = ((media(&self.cuadro(e).await?) + 0x80) >> 8).min(0x3f) as u8;
        Self::escribir(e, 0x06, dac.wrapping_sub(0x40))?;
        if media(&self.cuadro(e).await?) >= MEDIA_SIN_DEDO {
            return Err(Self::con_dedo_al_calibrar());
        }
        Self::escribir(e, 0x05, 0x6f)?;
        let mut intentos = 0;
        loop {
            let m = media(&self.cuadro(e).await?);
            if (MEDIA_MINIMA..=MEDIA_MAXIMA).contains(&m) {
                return Ok(());
            }
            intentos += 1;
            if intentos > 2 {
                return Err(Self::con_dedo_al_calibrar());
            }
            dac = if m < (MEDIA_MINIMA + MEDIA_MAXIMA) / 2 { dac.wrapping_sub(1) } else { dac.wrapping_add(1) };
            Self::escribir(e, 0x06, dac.wrapping_sub(0x40))?;
        }
    }

    fn ganancia(e: &Enlace, valor: u16) -> Result<(), Fallo> {
        Self::escribir(e, 0x06, (valor >> 2) as u8)?;
        Self::escribir(e, 0x07, (valor & 3) as u8)
    }

    /// Busca por mitades la ganancia que deja la media en su sitio.
    async fn calibrar_hv(&mut self, e: &Enlace) -> Result<(), Fallo> {
        Self::mandar(e, &[ORDEN_PAGINA, 0])?;
        Self::mandar(e, &[ORDEN_CALIBRAR])?;
        Self::escribir(e, 0x00, 0x5a)?;
        Self::tabla(e, CALIBRACION_PAGE0_ID14)?;
        Self::mandar(e, &[ORDEN_PAGINA, 1])?;
        Self::tabla(e, CALIBRACION_PAGE1_ID14)?;
        Self::mandar(e, &[ORDEN_PAGINA, 0])?;
        let (mut valor, mut paso) = (0x100u16, 0x100u16);
        let mut mejor = (u32::MAX, 0u16);
        while paso != 0 {
            Self::ganancia(e, valor)?;
            let m = media(&self.cuadro(e).await?);
            let lejos = m.abs_diff(MEDIA_HV);
            if lejos < 100 {
                return Ok(());
            }
            if lejos < mejor.0 {
                mejor = (lejos, valor);
            }
            paso /= 2;
            valor = if m < MEDIA_HV { valor.saturating_sub(paso) } else { valor.saturating_add(paso) };
        }
        Self::ganancia(e, mejor.1)
    }

    /// Resta el fondo; devuelve cuántos puntos quedaron por debajo.
    fn restar_fondo(&self, cuadro: &mut [u16]) -> usize {
        let mut bajo = 0;
        for (p, &f) in cuadro.iter_mut().zip(&self.fondo) {
            bajo += usize::from(*p < f);
            *p = p.saturating_sub(f);
        }
        bajo
    }

    /// Las medidas de una tira al leer el sensor derecho o traspuesto.
    fn tira(&self, traspuesta: bool) -> (usize, usize) {
        let (a, h) = if traspuesta { (self.alto, self.ancho) } else { (self.ancho, self.alto) };
        (a, h.min(ALTO_DE_TIRA))
    }

    fn punto(&self, cuadro: &[u16], traspuesta: bool, x: usize, y: usize) -> u16 {
        let i = if traspuesta { x * self.ancho + y } else { y * self.ancho + x };
        cuadro.get(i).copied().unwrap_or(0)
    }

    fn parece(&self, cuadro: &[u16]) -> Parece {
        let mut c = cuadro.to_vec();
        let bajo = self.restar_fondo(&mut c) * 100 / c.len().max(1);
        let (ancho, alto) = self.tira(false);
        let puntos: Vec<u64> = (0..alto)
            .flat_map(|y| (0..ancho).map(move |x| (x, y)))
            .map(|(x, y)| u64::from(self.punto(&c, false, x, y)))
            .collect();
        let v = varianza(&puntos);
        let dedo = u8::from(bajo < BAJO_FONDO_CON_DEDO) + u8::from(v > VARIANZA_CON_DEDO);
        let vacio = u8::from(bajo > BAJO_FONDO_VACIO) + u8::from(v < VARIANZA_VACIA);
        match dedo.cmp(&vacio) {
            core::cmp::Ordering::Greater => Parece::Dedo,
            core::cmp::Ordering::Less => Parece::Vacio,
            core::cmp::Ordering::Equal => Parece::Dudoso,
        }
    }

    /// Una tira a 8 bits, repartiendo los grises por percentiles.
    fn revelar(&self, cuadro: &[u16], traspuesta: bool) -> Vec<u8> {
        let (ancho, alto) = self.tira(traspuesta);
        let puntos: Vec<u16> = (0..alto)
            .flat_map(|y| (0..ancho).map(move |x| (x, y)))
            .map(|(x, y)| self.punto(cuadro, traspuesta, x, y))
            .collect();
        let mut orden = puntos.clone();
        orden.sort_unstable();
        let n = orden.len();
        if n == 0 {
            return Vec::new();
        }
        let a = u32::from(orden[0]);
        let b = u32::from(orden[n * 3 / 10]).max(a + 1);
        let c = u32::from(orden[n * 65 / 100]).max(b + 1);
        let d = u32::from(orden[n - 1]).max(c + 1);
        puntos
            .iter()
            .map(|&p| {
                let p = u32::from(p);
                let v = match () {
                    () if p < b => p.saturating_sub(a) * 99 / (b - a),
                    () if p < c => 99 + (p - b) * 56 / (c - b),
                    () => 155 + (p - c) * 100 / (d - c),
                };
                v.min(255) as u8
            })
            .collect()
    }

    /// Espera dos cuadros seguidos que parezcan lo que se busca.
    async fn esperar(&mut self, e: &Enlace, cual: Parece) -> Result<(), Fallo> {
        let mut seguidos = 0;
        while seguidos < REPETIDOS {
            let c = self.cuadro(e).await?;
            match self.parece(&c) {
                p if p == cual => seguidos += 1,
                Parece::Dudoso => {}
                _ => seguidos = 0,
            }
            e.pausa(10).await?;
        }
        Ok(())
    }

    /// Los cuadros sin fondo de una pasada.
    async fn pasada(&mut self, e: &Enlace) -> Result<Vec<Vec<u16>>, Fallo> {
        let mut cuadros: Vec<Vec<u16>> = Vec::new();
        let mut vacios = 0;
        while vacios <= 1 && cuadros.len() <= TIRAS_MAXIMAS {
            let mut c = self.cuadro(e).await?;
            match self.parece(&c) {
                Parece::Vacio => vacios += 1,
                Parece::Dudoso => {}
                Parece::Dedo => {
                    vacios = 0;
                    self.restar_fondo(&mut c);
                    let movido = cuadros.last().is_none_or(|u| {
                        let d: Vec<u64> = c.iter().zip(u).map(|(&x, &y)| u64::from(x.abs_diff(y))).collect();
                        varianza(&d) >= SIN_MOVERSE
                    });
                    if movido {
                        cuadros.push(c);
                    }
                }
            }
            if self.sensor == SENSOR_HV {
                e.pausa(23).await?;
            }
        }
        Ok(cuadros)
    }

    fn juntar(&self, cuadros: &[Vec<u16>]) -> Imagen {
        let armar = |traspuesta: bool| {
            // El primer cuadro es del dedo llegando.
            let tiras: Vec<Vec<u8>> = cuadros.iter().skip(1).map(|c| self.revelar(c, traspuesta)).collect();
            let (ancho, alto) = self.tira(traspuesta);
            armar_tiras_medido(&tiras, ancho, alto)
        };
        let (derecha, costo_derecha) = armar(false);
        let (traspuesta, costo_traspuesta) = armar(true);
        let mut imagen = if costo_traspuesta < costo_derecha { traspuesta } else { derecha }.ampliar();
        imagen.invertir();
        imagen
    }
}

impl SensorImagen for ElanSpi {
    async fn preparar(&mut self, e: &Enlace) -> Result<Ficha, Fallo> {
        Self::consulta(e, ORDEN_ESTADO)?;
        Self::reiniciar(e).await?;
        let con_otp = self.reconocer(e)?;
        if self.sensor == SENSOR_HV && e.maximo_spi() < self.alto * (self.ancho * 2 + 48) + 2 {
            return Err(Fallo::no_soportado("el bus SPI no puede leer el cuadro de este sensor de una vez"));
        }
        Self::reiniciar(e).await?;
        if con_otp {
            self.ajustar_otp(e).await?;
        }
        let calibrado = if self.sensor == SENSOR_HV {
            self.calibrar_hv(e).await
        } else {
            self.calibrar_una_pagina(e).await
        };
        // Se cierra la calibración también si falló.
        Self::escribir(e, 0x00, 0x00)?;
        calibrado?;
        self.fondo = self.cuadro(e).await?;
        Ok(Ficha {
            nombre: String::from("lector de huella ELAN por SPI"),
            capacidad: 0,
            detalle: alloc::format!("sensor {}x{}, deslizar", self.ancho, self.alto),
        })
    }

    async fn capturar(&mut self, e: &Enlace) -> Result<Imagen, Fallo> {
        loop {
            self.esperar(e, Parece::Dedo).await?;
            let cuadros = self.pasada(e).await?;
            if cuadros.len() >= TIRAS_MINIMAS {
                return Ok(self.juntar(&cuadros));
            }
            e.suceso(SucesoHuella::Repetir(String::from("deslice el dedo entero por el lector")));
            self.esperar(e, Parece::Vacio).await?;
            e.suceso(SucesoHuella::PonerDedo);
        }
    }

    async fn levantar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        self.esperar(e, Parece::Vacio).await
    }

    async fn reposar(&mut self, e: &Enlace) -> Result<(), Fallo> {
        Self::reiniciar(e).await
    }
}
