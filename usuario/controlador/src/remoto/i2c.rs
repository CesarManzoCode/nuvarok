//! Un aparato de I²C cuyo bus maneja otro servicio.
//!
//! Su aparato del ACPI y su interrupción llegan con la manija del núcleo: por el
//! canal solo van las transacciones.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::Canal;
use biblioteca::manija::Interrupcion;
use biblioteca::sinc::Mutex;
use biblioteca::{AparatoAcpi as AparatoNucleo, Manija};

use super::acpi::{FuenteGpio, Local};
use super::{
    EN_LINEA, Enlace, Escritor, Lector, Llegada, PLAZO_CORTO_MS, PRESENTAR, PRIMERA_ORDEN, Salida, Servidor, ceros,
    orden_desconocida, poner_acpi, tomar_acpi,
};
use crate::avisos::Avisos;
use crate::buses::acpi::AparatoAcpi;
use crate::buses::i2c::{AparatoI2c, BusI2c, Tramo};
use crate::fallo::{Causa, Con, Fallo};

const TRANSFERIR: u32 = PRIMERA_ORDEN;

/// Tramos de una transacción como mucho.
const MAX_TRAMOS: usize = 256;

/// La interrupción de un aparato que cuelga de un bus: la que declara su ACPI.
#[derive(Default)]
pub(super) struct SuInterrupcion(Mutex<Option<Interrupcion>>);

impl SuInterrupcion {
    pub(super) fn vincular(&self, acpi: Option<&Local>, avisos: &Avisos, aviso: u32) -> Result<(), Fallo> {
        let acpi = acpi.ok_or_else(|| Fallo::no_soportado("la interrupción de un aparato que no describe el ACPI"))?;
        let mut guardada = self.0.tomar();
        // La de antes se suelta primero: el pin tiene un solo dueño.
        *guardada = None;
        let irq = acpi.su_interrupcion()?.ok_or_else(|| {
            Fallo::nuevo(Causa::NoSoportado, format!("{} no declara ninguna interrupción", acpi.ruta()))
        })?;
        avisos.vincular(aviso, &irq)?;
        *guardada = Some(irq);
        Ok(())
    }

    pub(super) fn confirmar(&self) -> Result<(), Fallo> {
        match &*self.0.tomar() {
            Some(irq) => irq.confirmar().con("InterrupcionConfirmar"),
            None => Err(Fallo::nuevo(Causa::Argumento, "la interrupción no está vinculada")),
        }
    }
}

// --- Cliente -----------------------------------------------------------------------------

/// El aparato, del lado de su controlador.
pub struct Cliente {
    // Antes que el enlace: el pin se suelta con el bus todavía en marcha.
    interrupcion: SuInterrupcion,
    acpi: Option<Local>,
    enlace: Enlace,
    direccion: u16,
    velocidad: u32,
}

impl Cliente {
    pub fn nuevo(canal: Canal, gpio: Arc<dyn FuenteGpio>) -> Result<Cliente, Fallo> {
        let enlace = Enlace::nuevo(canal);
        let mut r = enlace.pedir(PRESENTAR, &Escritor::nuevo(), PLAZO_CORTO_MS)?;
        let manijas = core::mem::take(&mut r.manijas);
        let mut l = r.lector();
        let (direccion, velocidad) = (l.u16()?, l.u32()?);
        let acpi = tomar_acpi(&mut l, manijas)?.map(|a| Local::nuevo(a, None, gpio));
        Ok(Cliente { interrupcion: SuInterrupcion::default(), acpi, enlace, direccion, velocidad })
    }
}

impl AparatoI2c for Cliente {
    fn direccion(&self) -> u16 {
        self.direccion
    }

    fn velocidad(&self) -> u32 {
        self.velocidad
    }

    fn transferir(&self, tramos: &mut [Tramo<'_>], plazo_ms: u32) -> Result<(), Fallo> {
        let total: usize = tramos.iter().map(|t| largo(t)).fold(0, usize::saturating_add);
        let grande = total > EN_LINEA;
        let turno = if grande { Some(self.enlace.zona(total)?) } else { None };
        let zona = turno.as_ref().and_then(|t| (**t).as_ref());
        let mut p = Escritor::nuevo();
        p.u32(plazo_ms).logico(grande).u32(tramos.len() as u32);
        let mut d = 0;
        for t in tramos.iter() {
            p.logico(matches!(t, Tramo::Leer(_))).u32(largo(t) as u32);
            if let Tramo::Escribir(datos) = t {
                match zona {
                    Some(z) => z.copiar_a(d, datos)?,
                    None => {
                        p.crudo(datos);
                    }
                }
            }
            d += largo(t);
        }
        let r = self.enlace.pedir(TRANSFERIR, &p, plazo_ms)?;
        let mut l = r.lector();
        let mut d = 0;
        for t in tramos.iter_mut() {
            let n = largo(t);
            if let Tramo::Leer(destino) = t {
                match zona {
                    Some(z) => z.copiar_de(d, destino)?,
                    None => destino.copy_from_slice(l.crudo(n)?),
                }
            }
            d += n;
        }
        Ok(())
    }

    fn acpi(&self) -> Option<&dyn AparatoAcpi> {
        self.acpi.as_ref().map(|a| a as &dyn AparatoAcpi)
    }

    fn vincular_interrupcion(&self, avisos: &Avisos, aviso: u32) -> Result<(), Fallo> {
        self.interrupcion.vincular(self.acpi.as_ref(), avisos, aviso)
    }

    fn confirmar_interrupcion(&self) -> Result<(), Fallo> {
        self.interrupcion.confirmar()
    }
}

fn largo(t: &Tramo<'_>) -> usize {
    match t {
        Tramo::Escribir(d) => d.len(),
        Tramo::Leer(d) => d.len(),
    }
}

// --- Servidor ----------------------------------------------------------------------------

/// Qué aparato es, en su bus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lugar {
    pub direccion: u16,
    pub diez_bits: bool,
    pub velocidad: u32,
}

/// Atiende al controlador de un aparato con el bus local. Solo le deja hablar
/// con su dirección.
pub struct Atendido {
    bus: Arc<dyn BusI2c>,
    lugar: Lugar,
    acpi: Option<Arc<AparatoNucleo>>,
}

impl Atendido {
    pub fn nuevo(bus: Arc<dyn BusI2c>, lugar: Lugar, acpi: Option<Arc<AparatoNucleo>>) -> Atendido {
        Atendido { bus, lugar, acpi }
    }
}

impl Servidor for Atendido {
    fn atender(&mut self, orden: u32, p: &mut Lector<'_>, llega: &mut Llegada<'_>) -> Result<Salida, Fallo> {
        let mut e = Escritor::nuevo();
        let mut manijas: Vec<Manija> = Vec::new();
        match orden {
            PRESENTAR => {
                e.u16(self.lugar.direccion).u32(self.lugar.velocidad);
                poner_acpi(&mut e, &mut manijas, self.acpi.as_deref())?;
            }
            TRANSFERIR => {
                let (plazo_ms, grande, cuantos) = (p.u32()?, p.logico()?, p.u32()? as usize);
                if cuantos > MAX_TRAMOS {
                    return Err(Fallo::nuevo(Causa::Argumento, format!("{} tramos en una transacción", cuantos)));
                }
                let zona = if grande { Some(llega.zona()?) } else { None };
                // Cada tramo con sus bytes: los que manda y los que recibirá.
                let mut partes: Vec<(bool, Vec<u8>)> = Vec::with_capacity(cuantos);
                let tope = if grande { super::MAX_ZONA } else { EN_LINEA };
                let mut d = 0usize;
                for _ in 0..cuantos {
                    let (lee, n) = (p.logico()?, p.u32()? as usize);
                    if d.saturating_add(n) > tope {
                        return Err(Fallo::nuevo(Causa::Argumento, format!("un tramo de {} bytes", n)));
                    }
                    let datos = match (lee, zona) {
                        (true, _) => ceros(n)?,
                        (false, None) => p.crudo(n)?.to_vec(),
                        (false, Some(z)) => {
                            let mut b = ceros(n)?;
                            z.copiar_de(d, &mut b)?;
                            b
                        }
                    };
                    partes.push((lee, datos));
                    d = d.saturating_add(n);
                }
                let mut tramos: Vec<Tramo<'_>> = partes
                    .iter_mut()
                    .map(|(lee, b)| if *lee { Tramo::Leer(&mut b[..]) } else { Tramo::Escribir(&b[..]) })
                    .collect();
                let Lugar { direccion, diez_bits, velocidad } = self.lugar;
                self.bus.transferir(direccion, diez_bits, velocidad, &mut tramos, plazo_ms)?;
                drop(tramos);
                let mut d = 0usize;
                for (lee, b) in &partes {
                    match zona {
                        _ if !*lee => {}
                        Some(z) => z.copiar_a(d, b)?,
                        None => {
                            e.crudo(b);
                        }
                    }
                    d = d.saturating_add(b.len());
                }
            }
            _ => return Err(orden_desconocida(orden)),
        }
        Ok(Salida { datos: e, manijas })
    }
}

/// El nombre del hilo que atiende a un aparato.
pub fn nombre_hilo(lugar: &Lugar) -> String {
    format!("i2c {:02x}", lugar.direccion)
}

/// Para quien lo entrega dentro del mismo proceso.
pub fn en_caja(c: Cliente) -> Box<dyn AparatoI2c> {
    Box::new(c)
}
