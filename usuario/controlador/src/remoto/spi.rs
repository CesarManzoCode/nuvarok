//! Un aparato de SPI cuyo bus maneja otro servicio. Como en `i2c`, su aparato
//! del ACPI y su interrupción llegan con la manija del núcleo.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::{AparatoAcpi as AparatoNucleo, Canal, Manija};

use super::acpi::{FuenteGpio, Local};
use super::i2c::SuInterrupcion;
use super::{
    EN_LINEA, Enlace, Escritor, Lector, Llegada, MAX_ZONA, PLAZO_CORTO_MS, PRESENTAR, PRIMERA_ORDEN, Salida, Servidor,
    ceros, orden_desconocida, poner_acpi, tomar_acpi,
};
use crate::avisos::Avisos;
use crate::buses::acpi::AparatoAcpi;
use crate::buses::spi::{AparatoSpi, BusSpi, ModoSpi, Tramo};
use crate::fallo::{Causa, Fallo};

const TRANSFERIR: u32 = PRIMERA_ORDEN;

const MAX_TRAMOS: usize = 256;

/// Clases de tramo en el mensaje.
const ESCRIBE: u8 = 0;
const LEE: u8 = 1;
const AMBOS: u8 = 2;
const PAUSA: u8 = 3;

fn poner_modo(e: &mut Escritor, m: &ModoSpi) {
    e.u32(m.velocidad).logico(m.polaridad).logico(m.fase).u8(m.bits_por_palabra);
    e.logico(m.primero_bajo).logico(m.seleccion_alta);
}

fn leer_modo(l: &mut Lector<'_>) -> Result<ModoSpi, Fallo> {
    Ok(ModoSpi {
        velocidad: l.u32()?,
        polaridad: l.logico()?,
        fase: l.logico()?,
        bits_por_palabra: l.u8()?,
        primero_bajo: l.logico()?,
        seleccion_alta: l.logico()?,
    })
}

/// Bytes de un tramo en la zona.
fn largo(t: &Tramo<'_>) -> usize {
    match t {
        Tramo::Escribir(d) => d.len(),
        Tramo::Leer(d) => d.len(),
        Tramo::Ambos(d, _) => d.len(),
        Tramo::Pausa(_) => 0,
    }
}

// --- Cliente -----------------------------------------------------------------------------

/// El aparato, del lado de su controlador.
pub struct Cliente {
    // Antes que el enlace: el pin se suelta con el bus todavía en marcha.
    interrupcion: SuInterrupcion,
    acpi: Option<Local>,
    enlace: Enlace,
    modo: ModoSpi,
    velocidad_maxima: u32,
    maximo: usize,
}

impl Cliente {
    pub fn nuevo(canal: Canal, gpio: Arc<dyn FuenteGpio>) -> Result<Cliente, Fallo> {
        let enlace = Enlace::nuevo(canal);
        let mut r = enlace.pedir(PRESENTAR, &Escritor::nuevo(), PLAZO_CORTO_MS)?;
        let manijas = core::mem::take(&mut r.manijas);
        let mut l = r.lector();
        let modo = leer_modo(&mut l)?;
        let velocidad_maxima = l.u32()?;
        let maximo = usize::try_from(l.u64()?).unwrap_or(usize::MAX).min(MAX_ZONA);
        let acpi = tomar_acpi(&mut l, manijas)?.map(|a| Local::nuevo(a, None, gpio));
        Ok(Cliente { interrupcion: SuInterrupcion::default(), acpi, enlace, modo, velocidad_maxima, maximo })
    }
}

impl AparatoSpi for Cliente {
    fn modo(&self) -> ModoSpi {
        self.modo
    }

    fn fijar_modo(&mut self, modo: ModoSpi) -> Result<(), Fallo> {
        if modo.velocidad == 0 || modo.velocidad > self.velocidad_maxima {
            return Err(Fallo::nuevo(
                Causa::Argumento,
                format!("{} Hz en un bus SPI que llega a {} Hz", modo.velocidad, self.velocidad_maxima),
            ));
        }
        self.modo = modo;
        Ok(())
    }

    fn maximo(&self) -> usize {
        self.maximo
    }

    fn transferir(&self, tramos: &mut [Tramo<'_>], plazo_ms: u32) -> Result<(), Fallo> {
        if tramos.iter().any(|t| matches!(t, Tramo::Ambos(a, b) if a.len() != b.len())) {
            return Err(Fallo::nuevo(Causa::Argumento, "un tramo de SPI escribe y lee largos distintos"));
        }
        let total: usize = tramos.iter().map(|t| largo(t)).fold(0, usize::saturating_add);
        let grande = total > EN_LINEA;
        let turno = if grande { Some(self.enlace.zona(total)?) } else { None };
        let zona = turno.as_ref().and_then(|t| (**t).as_ref());
        let mut p = Escritor::nuevo();
        poner_modo(&mut p, &self.modo);
        p.u32(plazo_ms).logico(grande).u32(tramos.len() as u32);
        let mut d = 0;
        for t in tramos.iter() {
            let (clase, valor) = match t {
                Tramo::Escribir(b) => (ESCRIBE, b.len() as u32),
                Tramo::Leer(b) => (LEE, b.len() as u32),
                Tramo::Ambos(b, _) => (AMBOS, b.len() as u32),
                Tramo::Pausa(us) => (PAUSA, *us),
            };
            p.u8(clase).u32(valor);
            if let Tramo::Escribir(datos) | Tramo::Ambos(datos, _) = t {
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
            if let Tramo::Leer(destino) | Tramo::Ambos(_, destino) = t {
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

// --- Servidor ----------------------------------------------------------------------------

/// Atiende al controlador de un aparato con el bus local. Solo le deja usar su
/// selección.
pub struct Atendido {
    bus: Arc<dyn BusSpi>,
    seleccion: u8,
    /// El modo que dice el ACPI: con el que empieza.
    modo: ModoSpi,
    acpi: Option<Arc<AparatoNucleo>>,
}

/// Lo que se le pasa al bus por cada tramo.
struct Parte {
    clase: u8,
    envio: Vec<u8>,
    recibo: Vec<u8>,
    pausa: u32,
}

impl Atendido {
    pub fn nuevo(bus: Arc<dyn BusSpi>, seleccion: u8, modo: ModoSpi, acpi: Option<Arc<AparatoNucleo>>) -> Atendido {
        Atendido { bus, seleccion, modo, acpi }
    }

    fn transferir(&self, p: &mut Lector<'_>, llega: &Llegada<'_>) -> Result<Escritor, Fallo> {
        let modo = leer_modo(p)?;
        let (plazo_ms, grande, cuantos) = (p.u32()?, p.logico()?, p.u32()? as usize);
        if cuantos > MAX_TRAMOS {
            return Err(Fallo::nuevo(Causa::Argumento, format!("{} tramos en una transacción", cuantos)));
        }
        let zona = if grande { Some(llega.zona()?) } else { None };
        let tope = if grande { MAX_ZONA } else { EN_LINEA };
        let mut partes: Vec<Parte> = Vec::with_capacity(cuantos);
        let mut d = 0usize;
        for _ in 0..cuantos {
            let (clase, valor) = (p.u8()?, p.u32()?);
            let mut parte = Parte { clase, envio: Vec::new(), recibo: Vec::new(), pausa: 0 };
            if clase == PAUSA {
                parte.pausa = valor;
                partes.push(parte);
                continue;
            }
            let n = valor as usize;
            if clase > PAUSA || d.saturating_add(n) > tope {
                return Err(Fallo::nuevo(Causa::Argumento, format!("un tramo de clase {} y {} bytes", clase, n)));
            }
            if clase != LEE {
                parte.envio = match zona {
                    None => p.crudo(n)?.to_vec(),
                    Some(z) => {
                        let mut b = ceros(n)?;
                        z.copiar_de(d, &mut b)?;
                        b
                    }
                };
            }
            if clase != ESCRIBE {
                parte.recibo = ceros(n)?;
            }
            partes.push(parte);
            d = d.saturating_add(n);
        }
        let mut tramos: Vec<Tramo<'_>> = Vec::with_capacity(partes.len());
        for x in partes.iter_mut() {
            tramos.push(match x.clase {
                ESCRIBE => Tramo::Escribir(&x.envio),
                LEE => Tramo::Leer(&mut x.recibo),
                AMBOS => Tramo::Ambos(&x.envio, &mut x.recibo),
                _ => Tramo::Pausa(x.pausa),
            });
        }
        self.bus.transferir(self.seleccion, &modo, &mut tramos, plazo_ms)?;
        drop(tramos);
        let mut e = Escritor::nuevo();
        let mut d = 0usize;
        for x in &partes {
            if !x.recibo.is_empty() {
                match zona {
                    Some(z) => z.copiar_a(d, &x.recibo)?,
                    None => {
                        e.crudo(&x.recibo);
                    }
                }
            }
            d = d.saturating_add(x.envio.len().max(x.recibo.len()));
        }
        Ok(e)
    }
}

impl Servidor for Atendido {
    fn atender(&mut self, orden: u32, p: &mut Lector<'_>, llega: &mut Llegada<'_>) -> Result<Salida, Fallo> {
        match orden {
            PRESENTAR => {
                let mut e = Escritor::nuevo();
                let mut manijas: Vec<Manija> = Vec::new();
                poner_modo(&mut e, &self.modo);
                e.u32(self.bus.velocidad_maxima()).u64(self.bus.maximo() as u64);
                poner_acpi(&mut e, &mut manijas, self.acpi.as_deref())?;
                Ok(Salida { datos: e, manijas })
            }
            TRANSFERIR => Ok(self.transferir(p, llega)?.into()),
            _ => Err(orden_desconocida(orden)),
        }
    }
}

/// El nombre del hilo que atiende a un aparato.
pub fn nombre_hilo(seleccion: u8) -> String {
    format!("spi {}", seleccion)
}
