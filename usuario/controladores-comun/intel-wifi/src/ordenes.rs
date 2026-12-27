//! Las órdenes al firmware. Van por una cola propia; el firmware contesta cada
//! una con la misma secuencia.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::vec::Vec;

use controlador::espera;
use controlador::pci::Coherente;
use controlador::{Causa, Fallo};

use crate::chip::Familia;
use crate::colas::{Cola, PRIMERO};
use crate::recibir::Paq;
use crate::transporte::Transporte;

const PLAZO_US: u64 = 2_000_000;
/// La orden falló, en el grupo de la respuesta.
const FALLO: u8 = 0x40;
/// Lo que cabe en el buffer propio de cada lugar.
const HUECO: usize = 4096;

struct EnVuelo {
    indice: usize,
    grupo: u8,
    orden: u8,
    espera: bool,
    /// Para las que no caben en su hueco: tiene que vivir hasta la respuesta.
    _grande: Option<Coherente>,
}

pub(crate) struct ColaOrdenes {
    pub(crate) cola: Cola,
    huecos: Vec<Coherente>,
    en_vuelo: VecDeque<EnVuelo>,
    contestada: Option<(usize, Paq)>,
}

impl Transporte {
    /// La cola de órdenes, vacía. Se hace en cada arranque.
    pub(crate) fn preparar_ordenes(&mut self) -> Result<(), Fallo> {
        let mac = self.mac;
        if self.ordenes.is_none() {
            let mut huecos = Vec::new();
            for _ in 0..mac.ordenes() {
                huecos.push(self.dma.coherente(HUECO)?);
            }
            self.ordenes = Some(ColaOrdenes { cola: Cola::de_ordenes(&self.dma, &mac)?, huecos, en_vuelo: VecDeque::new(), contestada: None });
        }
        if let Some(o) = &mut self.ordenes {
            o.cola.reiniciar();
            o.en_vuelo.clear();
            o.contestada = None;
        }
        Ok(())
    }

    fn encolar(&mut self, grupo: u8, orden: u8, datos: &[u8], espera: bool) -> Result<usize, Fallo> {
        if !self.firmware_vivo {
            return Err(Fallo::nuevo(Causa::Suspendido, "el firmware del wifi no está cargado"));
        }
        if self.caido {
            return Err(Fallo::protocolo("el firmware del wifi falló y hay que volver a cargarlo"));
        }
        self.comprobar_presencia()?;
        let mac = self.mac;
        // Que quepa aunque haya que esperar a que conteste las anteriores.
        let lugares = mac.ordenes() - 2;
        let hay = espera::hasta(PLAZO_US, || {
            self.girar();
            self.ordenes.as_ref().is_none_or(|o| o.en_vuelo.len() < lugares) || self.vistas.error()
        });
        if !hay || self.vistas.error() {
            self.caido = true;
            return Err(Fallo::plazo("lugar en la cola de órdenes del firmware"));
        }
        let cola_ordenes = self.trato.cola_ordenes;
        let ancha = self.trato.cabecera_ancha;
        let Some(o) = &mut self.ordenes else {
            return Err(Fallo::protocolo("no hay cola de órdenes"));
        };
        let i = o.cola.puesto();
        let secuencia = (cola_ordenes << 8 | i & 0xff) as u16;
        let mut bytes = Vec::with_capacity(8 + datos.len());
        if ancha {
            // El grupo 0 no admite cabecera ancha: es el 1.
            bytes.extend_from_slice(&[orden, grupo.max(1)]);
            bytes.extend_from_slice(&secuencia.to_le_bytes());
            bytes.extend_from_slice(&(datos.len() as u16).to_le_bytes());
            bytes.extend_from_slice(&[0, 0]);
        } else {
            bytes.extend_from_slice(&[orden, 0]);
            bytes.extend_from_slice(&secuencia.to_le_bytes());
        }
        bytes.extend_from_slice(datos);

        let corto = bytes.len().min(PRIMERO);
        let primero = o.cola.poner_primero(i, &bytes[..corto]);
        let hueco = i % o.huecos.len();
        let grande = if bytes.len() > HUECO { Some(self.dma.coherente(bytes.len())?) } else { None };
        let memoria = grande.as_ref().unwrap_or(&o.huecos[hueco]);
        memoria.copiar_a(0, &bytes);
        // Un trozo de la primera generación mide hasta 4095 bytes.
        let maximo = if mac.gen2() { 65535 } else { 4092 };
        let mut trozos = Vec::with_capacity(4);
        trozos.push((primero, corto));
        let mut en = corto;
        while en < bytes.len() {
            let n = (bytes.len() - en).min(maximo);
            trozos.push((memoria.bus_en(en), n));
            en += n;
        }
        o.cola.describir(&mac, i, &trozos);
        o.contestada = None;
        o.en_vuelo.push_back(EnVuelo { indice: i, grupo, orden, espera, _grande: grande });
        o.cola.avanzar(&mac);
        let escribe = o.cola.escribe;
        if mac.despierto_con_orden {
            self.tomar()?;
        }
        self.publicar_indice(cola_ordenes, escribe);
        Ok(i)
    }

    /// Mira si el paquete contesta una orden. Devuelve el que no.
    pub(crate) fn contestar(&mut self, p: Paq) -> Option<Paq> {
        // La respuesta a un envío lleva la secuencia de su cola, y solo caben 5
        // bits de su número: en la segunda generación podría parecer la nuestra.
        let envio = p.orden == 0x1c && p.grupo & !FALLO <= 1;
        if p.suelto() || envio || p.cola() != self.trato.cola_ordenes & 0x1f {
            return Some(p);
        }
        let despierto = self.mac.despierto_con_orden;
        let Some(o) = &mut self.ordenes else { return Some(p) };
        let Some(donde) = o.en_vuelo.iter().position(|e| e.indice & 0xff == p.indice()) else {
            return Some(p);
        };
        let mut terminadas = 0;
        // Contestan en orden: si una se saltó, ya no va a llegar.
        while terminadas <= donde {
            let Some(e) = o.en_vuelo.pop_front() else { break };
            terminadas += 1;
            if terminadas <= donde {
                self.notas.push(format!("el firmware no contestó la orden {:#04x}/{:#04x}", e.grupo, e.orden));
            } else if e.espera {
                o.contestada = Some((e.indice, p.clone()));
            } else if p.grupo & FALLO != 0 {
                self.notas.push(format!("el firmware rechazó la orden {:#04x}/{:#04x}", e.grupo, e.orden));
            }
        }
        if despierto {
            for _ in 0..terminadas {
                self.soltar();
            }
        }
        None
    }

    /// Manda una orden y espera su respuesta.
    pub fn orden(&mut self, grupo: u8, orden: u8, datos: &[u8]) -> Result<Vec<u8>, Fallo> {
        let que = |f: Fallo| f.en(&format!("orden {:#04x}/{:#04x} al firmware", grupo, orden));
        let i = self.encolar(grupo, orden, datos, true).map_err(que)?;
        let mut respuesta = None;
        espera::hasta(PLAZO_US, || {
            self.girar();
            if let Some(o) = &mut self.ordenes
                && let Some((n, p)) = o.contestada.take()
                && n == i
            {
                respuesta = Some(p);
            }
            respuesta.is_some() || self.vistas.error() || self.ausente
        });
        match respuesta {
            Some(p) if p.grupo & FALLO != 0 => Err(que(Fallo::nuevo(Causa::Rechazado, "la rechazó"))),
            Some(p) => Ok(p.datos),
            None => {
                self.comprobar_presencia().map_err(que)?;
                self.caido = true;
                if self.vistas.error() {
                    return Err(que(Fallo::protocolo("el firmware falló al hacerla")));
                }
                let _ = self.forzar_nmi();
                Err(que(Fallo::plazo("respuesta en 2 s")))
            }
        }
    }

    /// Manda una orden cuya respuesta no interesa; si falla, queda en `notas`.
    pub fn orden_suelta(&mut self, grupo: u8, orden: u8, datos: &[u8]) -> Result<(), Fallo> {
        self.encolar(grupo, orden, datos, false).map(|_| ()).map_err(|f| f.en(&format!("orden {:#04x}/{:#04x} al firmware", grupo, orden)))
    }

    /// Manda una orden que contesta con una palabra de estado y la devuelve.
    pub fn orden_estado(&mut self, grupo: u8, orden: u8, datos: &[u8]) -> Result<u32, Fallo> {
        let r = self.orden(grupo, orden, datos)?;
        if r.len() < 4 {
            return Err(Fallo::protocolo(format!("la orden {:#04x}/{:#04x} contestó {} bytes y no un estado", grupo, orden, r.len())));
        }
        Ok(crate::datos::en32(&r, 0))
    }

    pub(crate) fn direccion_ordenes(&self) -> (u64, usize) {
        let n = if self.mac.familia >= Familia::Ax210 { 128 } else { 32 };
        (self.ordenes.as_ref().map_or(0, |o| o.cola.anillo.bus()), n)
    }
}
