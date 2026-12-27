//! El protocolo del Surface Aggregator por puerto serie. Cada mensaje es
//! `AA 55`, una cabecera (tipo, largo, secuencia) con su CRC, y los datos con
//! el suyo; lo que lleva secuencia se contesta con un `ACK`. Fuentes: I-116.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::vec::Vec;

use biblioteca::tiempo::monotonico;
use controlador::buses::serie::PuertoSerie;
use controlador::{Causa, Fallo, espera};

const SINCRONIA: [u8; 2] = [0xaa, 0x55];
const DATOS_CON_ACUSE: u8 = 0x80;
const DATOS_SIN_ACUSE: u8 = 0x00;
const ACUSE: u8 = 0x40;
const RECHAZO: u8 = 0x04;
/// Los datos son una orden.
const ORDEN: u8 = 0x80;
const ANFITRION: u8 = 0x00;
/// Sincronía, cabecera y su CRC.
const CABECERA: usize = 8;
const LARGO_DE_ORDEN: usize = 8;
const DATOS_MAXIMOS: usize = 1024;
/// Los números de pedido hasta este son de sucesos (el de su categoría).
const ULTIMO_DE_SUCESOS: u16 = 38;
const PLAZO_ACUSE_NS: i64 = 1_000_000_000;
const PLAZO_RESPUESTA_NS: i64 = 3_000_000_000;
const INTENTOS: u32 = 3;
/// Para preguntar por lo que puede no estar.
const PLAZO_SONDEO_NS: i64 = 500_000_000;
const PLAZO_ESCRITURA_MS: u32 = 500;
const SUCESOS_EN_COLA: usize = 128;

/// A quién se pide qué.
#[derive(Clone, Copy)]
pub struct Destino {
    /// Categoría (`tc`).
    pub categoria: u8,
    /// Quién (`tid`): 1 el SAM, 2 el controlador del teclado.
    pub quien: u8,
    pub instancia: u8,
    pub orden: u8,
}

/// Lo que llegó con datos de orden.
pub struct Mensaje {
    pub categoria: u8,
    /// Quién lo manda (`sid`) y cuál de los suyos (`iid`).
    pub quien: u8,
    pub instancia: u8,
    pub orden: u8,
    pub pedido: u16,
    pub datos: Vec<u8>,
}

/// CRC-ITU-T: polinomio 0x1021, empieza en 0xFFFF, sin invertir.
fn crc(datos: &[u8]) -> u16 {
    datos.iter().fold(0xffff, |c, &b| {
        (0..8).fold(c ^ (u16::from(b) << 8), |c, _| if c & 0x8000 != 0 { (c << 1) ^ 0x1021 } else { c << 1 })
    })
}

fn trama(tipo: u8, secuencia: u8, datos: &[u8]) -> Vec<u8> {
    let largo = (datos.len().min(DATOS_MAXIMOS) as u16).to_le_bytes();
    let cabecera = [tipo, largo[0], largo[1], secuencia];
    let mut v = Vec::with_capacity(CABECERA + datos.len() + 2);
    v.extend_from_slice(&SINCRONIA);
    v.extend_from_slice(&cabecera);
    v.extend_from_slice(&crc(&cabecera).to_le_bytes());
    v.extend_from_slice(datos);
    v.extend_from_slice(&crc(datos).to_le_bytes());
    v
}

enum Trama {
    Acuse(u8),
    Rechazo,
    Datos(Option<u8>, Vec<u8>),
}

pub struct Sam {
    puerto: alloc::boxed::Box<dyn PuertoSerie>,
    recibido: Vec<u8>,
    secuencia: u8,
    pedido: u16,
    /// Sucesos que llegaron, por atender.
    pub sucesos: VecDeque<Mensaje>,
    /// La última secuencia recibida, para no repetir un reenvío.
    ultima: Option<u8>,
}

impl Sam {
    pub fn nuevo(puerto: alloc::boxed::Box<dyn PuertoSerie>) -> Sam {
        Sam { puerto, recibido: Vec::new(), secuencia: 0, pedido: ULTIMO_DE_SUCESOS, sucesos: VecDeque::new(), ultima: None }
    }

    pub fn puerto(&self) -> &dyn PuertoSerie {
        self.puerto.as_ref()
    }

    fn llenar(&mut self) -> Result<(), Fallo> {
        let mut b = [0u8; 256];
        // Con tope, por si el puerto no calla.
        for _ in 0..16 {
            let n = self.puerto.leer(&mut b)?;
            if n == 0 {
                break;
            }
            self.recibido.extend_from_slice(b.get(..n).unwrap_or(&b));
        }
        Ok(())
    }

    /// La primera trama entera de lo recibido; la basura y lo que no cuadra se
    /// descarta.
    fn sacar(&mut self) -> Option<Trama> {
        loop {
            let Some(i) = self.recibido.windows(2).position(|w| w == SINCRONIA) else {
                // Puede haber llegado solo el primer byte de la sincronía.
                let guardar = usize::from(self.recibido.last() == Some(&SINCRONIA[0]));
                self.recibido.drain(..self.recibido.len() - guardar);
                return None;
            };
            self.recibido.drain(..i);
            let cabecera = self.recibido.get(2..6)?;
            let (tipo, secuencia) = (cabecera[0], cabecera[3]);
            let largo = usize::from(u16::from_le_bytes([cabecera[1], cabecera[2]]));
            let suma = self.recibido.get(6..CABECERA)?;
            if largo > DATOS_MAXIMOS || crc(cabecera).to_le_bytes() != suma {
                self.recibido.drain(..2);
                continue;
            }
            let total = CABECERA + largo + 2;
            let datos = self.recibido.get(CABECERA..CABECERA + largo)?;
            if crc(datos).to_le_bytes() != self.recibido.get(CABECERA + largo..total)? {
                self.recibido.drain(..2);
                continue;
            }
            let datos = datos.to_vec();
            self.recibido.drain(..total);
            return Some(match tipo {
                ACUSE => Trama::Acuse(secuencia),
                RECHAZO => Trama::Rechazo,
                DATOS_CON_ACUSE => Trama::Datos(Some(secuencia), datos),
                DATOS_SIN_ACUSE => Trama::Datos(None, datos),
                _ => continue,
            });
        }
    }

    /// Acusa lo que lo pide y saca de sus datos la orden.
    fn recibir(&mut self, secuencia: Option<u8>, datos: &[u8]) -> Result<Option<Mensaje>, Fallo> {
        if let Some(s) = secuencia {
            self.puerto.escribir(&trama(ACUSE, s, &[]), PLAZO_ESCRITURA_MS)?;
            // Un reenvío de lo que ya llegó.
            if self.ultima.replace(s) == Some(s) {
                return Ok(None);
            }
        }
        if datos.len() < LARGO_DE_ORDEN || datos[0] != ORDEN {
            return Ok(None);
        }
        Ok(Some(Mensaje {
            categoria: datos[1],
            quien: datos[3],
            instancia: datos[4],
            pedido: u16::from_le_bytes([datos[5], datos[6]]),
            orden: datos[7],
            datos: datos[LARGO_DE_ORDEN..].to_vec(),
        }))
    }

    fn encolar(&mut self, m: Mensaje) {
        if (1..=ULTIMO_DE_SUCESOS).contains(&m.pedido) {
            if self.sucesos.len() == SUCESOS_EN_COLA {
                self.sucesos.pop_front();
            }
            self.sucesos.push_back(m);
        }
    }

    /// Lee lo que haya, sin esperar, y encola los sucesos.
    pub fn atender(&mut self) -> Result<(), Fallo> {
        self.llenar()?;
        while let Some(t) = self.sacar() {
            if let Trama::Datos(s, d) = t
                && let Some(m) = self.recibir(s, &d)?
            {
                self.encolar(m);
            }
        }
        Ok(())
    }

    /// Manda una orden, espera su acuse y, con `responde`, su respuesta.
    pub fn pedir(&mut self, a: Destino, carga: &[u8], responde: bool) -> Result<Vec<u8>, Fallo> {
        self.pedir_en(a, carga, responde, PLAZO_RESPUESTA_NS)
    }

    /// Como `pedir`, con poca espera: para saber si algo está.
    pub fn sondear(&mut self, a: Destino, carga: &[u8]) -> Result<Vec<u8>, Fallo> {
        self.pedir_en(a, carga, true, PLAZO_SONDEO_NS)
    }

    fn pedir_en(&mut self, a: Destino, carga: &[u8], responde: bool, plazo_respuesta: i64) -> Result<Vec<u8>, Fallo> {
        self.secuencia = self.secuencia.wrapping_add(1);
        self.pedido = if self.pedido == u16::MAX { ULTIMO_DE_SUCESOS + 1 } else { self.pedido + 1 };
        let pedido = self.pedido;
        let mut datos = Vec::with_capacity(LARGO_DE_ORDEN + carga.len());
        let [bajo, alto] = pedido.to_le_bytes();
        datos.extend_from_slice(&[ORDEN, a.categoria, a.quien, ANFITRION, a.instancia, bajo, alto, a.orden]);
        datos.extend_from_slice(carga);
        let salida = trama(DATOS_CON_ACUSE, self.secuencia, &datos);

        let mut acusado = false;
        let mut respuesta = None;
        'intentos: for _ in 0..INTENTOS {
            if !acusado {
                self.puerto.escribir(&salida, PLAZO_ESCRITURA_MS)?;
            }
            let plazo = monotonico().saturating_add(if acusado { plazo_respuesta } else { PLAZO_ACUSE_NS });
            loop {
                self.llenar()?;
                while let Some(t) = self.sacar() {
                    match t {
                        Trama::Acuse(s) if s == self.secuencia => acusado = true,
                        Trama::Acuse(_) => {}
                        Trama::Rechazo if !acusado => continue 'intentos,
                        Trama::Rechazo => {}
                        Trama::Datos(s, d) => match self.recibir(s, &d)? {
                            Some(m) if m.pedido == pedido && m.categoria == a.categoria && m.orden == a.orden => {
                                respuesta = Some(m.datos);
                            }
                            Some(m) => self.encolar(m),
                            None => {}
                        },
                    }
                }
                if acusado && (!responde || respuesta.is_some()) {
                    return Ok(respuesta.unwrap_or_default());
                }
                if monotonico() >= plazo {
                    break;
                }
                espera::pausa_ms(1);
            }
            if acusado {
                break;
            }
        }
        Err(Fallo::nuevo(
            Causa::PlazoVencido,
            format!("el SAM no {} la orden {:#04x}/{:#04x}", if acusado { "contestó" } else { "acusó" }, a.categoria, a.orden),
        ))
    }
}
