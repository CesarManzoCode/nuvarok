//! Baterías y adaptadores de corriente: la «Control Method Battery»
//! (`PNP0C0A`: `_BIF`/`_BIX`, `_BST`, `_BTP`), el adaptador (`ACPI0003`: `_PSR`)
//! (ACPI 6.5, capítulo 10) y la batería inteligente en un I²C (Smart Battery
//! Data Specification 1.1).

#![no_std]
#![no_main]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::buses::acpi::{AparatoAcpi, Valor};
use controlador::buses::i2c::AparatoI2c;
use controlador::familias::plataforma::{
    Bateria, Clase, ControladorPlataforma, EstadoCarga, IdParte, Lectura, Novedad, Orden, Parte, Plataforma, Respuesta,
    Suceso, UnidadCarga,
};
use controlador::familias::{Comun, Reanudacion};
use controlador::modulo::{AparatoModulo, Diario};
use controlador::{Contexto, Fallo, Regla};

controlador::modulo! {
    nombre: "ctl-plataforma-bateria-acpi",
    familia: Plataforma,
    reglas: &[Regla::acpi("PNP0C0A"), Regla::acpi("ACPI0003"), Regla::acpi("sbs,sbs-battery")],
    firmware: &[],
    iniciar: iniciar,
}

const AVISO: u32 = 0;
/// `Notify` sobre una batería: cambió su información (no solo su estado).
const CAMBIO_INFORMACION: u64 = 0x81;
/// Lo que el ACPI pone donde no sabe.
const DESCONOCIDO: u64 = 0xffff_ffff;
/// `_STA`: hay una batería puesta.
const CON_BATERIA: u64 = 1 << 4;

fn entero(v: Option<&Valor>) -> Option<u32> {
    match v {
        Some(Valor::Entero(n)) if *n < DESCONOCIDO => Some(*n as u32),
        _ => None,
    }
}

fn texto(v: Option<&Valor>) -> String {
    let t = match v {
        Some(Valor::Texto(t)) => t.clone(),
        Some(Valor::Bytes(b)) => String::from_utf8_lossy(b).into_owned(),
        _ => String::new(),
    };
    String::from(t.trim_end_matches('\0').trim())
}

// --- Por métodos del ACPI -----------------------------------------------------------------------

/// Lo fijo de una batería (`_BIX` o `_BIF`).
fn informacion(acpi: &dyn AparatoAcpi) -> Result<Bateria, Fallo> {
    let paquete = |m: &str| match acpi.evaluar(m, &[]) {
        Ok(Valor::Paquete(p)) => Ok(p),
        Ok(_) => Err(Fallo::protocolo(format!("{} no devuelve un paquete", m))),
        Err(f) => Err(f.en(m)),
    };
    // `_BIX` es `_BIF` con la revisión delante y más campos; hay firmware con uno
    // roto y entonces vale el otro.
    let bix = acpi.tiene("_BIX").then(|| paquete("_BIX")).and_then(Result::ok).filter(|p| p.len() >= 20);
    let (p, unidad, resto, texto_en) = match bix {
        Some(p) => (p, 1, 2, 16),
        None => {
            let p = paquete("_BIF")?;
            if p.len() < 13 {
                return Err(Fallo::protocolo(format!("_BIF trae {} campos y son 13", p.len())));
            }
            (p, 0, 1, 9)
        }
    };
    // Desde `resto`: diseño, llena, tecnología, tensión, aviso, bajo.
    let capacidad = |i: usize| entero(p.get(resto + i)).filter(|c| *c != 0);
    Ok(Bateria {
        unidad: if entero(p.get(unidad)) == Some(1) { UnidadCarga::MiliAmperioHora } else { UnidadCarga::MiliVatioHora },
        diseno: capacidad(0),
        llena: capacidad(1),
        tension_diseno_mv: capacidad(3),
        aviso: entero(p.get(resto + 4)),
        bajo: entero(p.get(resto + 5)),
        ciclos: if unidad == 1 { entero(p.get(8)) } else { None },
        modelo: texto(p.get(texto_en)),
        serie: texto(p.get(texto_en + 1)),
        quimica: texto(p.get(texto_en + 2)),
        fabricante: texto(p.get(texto_en + 3)),
        ..Bateria::default()
    })
}

struct PorAcpi {
    acpi: Box<dyn AparatoAcpi>,
    fija: Option<Bateria>,
}

impl PorAcpi {
    fn presente(&self) -> bool {
        match self.acpi.evaluar("_STA", &[]) {
            Ok(Valor::Entero(s)) => s & CON_BATERIA != 0,
            _ => true,
        }
    }

    fn leer(&mut self) -> Result<Bateria, Fallo> {
        if !self.presente() {
            self.fija = None;
            return Ok(Bateria::default());
        }
        if self.fija.is_none() {
            self.fija = Some(informacion(self.acpi.as_ref())?);
        }
        let mut b = self.fija.clone().unwrap_or_default();
        let p = match self.acpi.evaluar("_BST", &[]).map_err(|f| f.en("_BST"))? {
            Valor::Paquete(p) if p.len() >= 4 => p,
            otro => return Err(Fallo::protocolo(format!("_BST no devuelve cuatro enteros: {:?}", otro))),
        };
        let estado = entero(p.first()).unwrap_or(0);
        b.presente = true;
        b.tasa = entero(p.get(1)).map(|t| {
            // En mA hay firmware que da la tasa negativa, en 16 bits.
            if b.unidad == UnidadCarga::MiliAmperioHora && t <= 0xffff && t & 0x8000 != 0 {
                u32::from((t as u16 as i16).unsigned_abs())
            } else {
                t
            }
        });
        b.restante = entero(p.get(2));
        b.tension_mv = entero(p.get(3)).filter(|t| *t != 0);
        b.critica = estado & 4 != 0;
        let llena = matches!((b.restante, b.llena), (Some(r), Some(l)) if r >= l);
        b.estado = if estado & 1 != 0 {
            EstadoCarga::Descargando
        } else if estado & 2 != 0 {
            EstadoCarga::Cargando
        } else if llena {
            EstadoCarga::Llena
        } else {
            EstadoCarga::Quieta
        };
        Ok(b)
    }
}

// --- Batería inteligente --------------------------------------------------------------------------

/// Registros de la Smart Battery.
mod sbs {
    pub const ALARMA_CAPACIDAD: u8 = 0x01;
    pub const MODO: u8 = 0x03;
    pub const TEMPERATURA: u8 = 0x08;
    pub const TENSION: u8 = 0x09;
    pub const CORRIENTE: u8 = 0x0a;
    pub const RESTANTE: u8 = 0x0f;
    pub const LLENA: u8 = 0x10;
    pub const ESTADO: u8 = 0x16;
    pub const CICLOS: u8 = 0x17;
    pub const DISENO: u8 = 0x18;
    pub const TENSION_DISENO: u8 = 0x19;
    pub const ESPECIFICACION: u8 = 0x1a;
    pub const SERIE: u8 = 0x1c;
    pub const FABRICANTE: u8 = 0x20;
    pub const NOMBRE: u8 = 0x21;
    pub const QUIMICA: u8 = 0x22;
    /// En `MODO`: las capacidades van en 10 mWh y no en mAh.
    pub const EN_POTENCIA: u16 = 1 << 15;
    pub const LLENA_DEL_TODO: u16 = 0x0020;
    pub const DESCARGANDO: u16 = 0x0040;
    pub const DESCARGA_TERMINADA: u16 = 0x0800;
}
const PLAZO_MS: u32 = 100;

struct Inteligente {
    bus: Box<dyn AparatoI2c>,
}

impl Inteligente {
    fn palabra(&self, registro: u8) -> Result<u16, Fallo> {
        let mut b = [0u8; 2];
        self.bus.pedir(&[registro], &mut b, PLAZO_MS).map_err(|f| f.en(&format!("registro {:#04x} de la batería", registro)))?;
        Ok(u16::from_le_bytes(b))
    }

    fn nombre(&self, registro: u8) -> String {
        self.bus.leer_bloque(registro, PLAZO_MS).map(|b| String::from(String::from_utf8_lossy(&b).trim_end_matches('\0').trim())).unwrap_or_default()
    }

    /// mA·h tal cual, o 10 mW·h.
    fn factor(&self) -> Result<(UnidadCarga, u32), Fallo> {
        Ok(if self.palabra(sbs::MODO)? & sbs::EN_POTENCIA != 0 {
            (UnidadCarga::MiliVatioHora, 10)
        } else {
            (UnidadCarga::MiliAmperioHora, 1)
        })
    }

    fn leer(&mut self) -> Result<Bateria, Fallo> {
        let (unidad, factor) = self.factor()?;
        let estado = self.palabra(sbs::ESTADO)?;
        let capacidad = |r| self.palabra(r).ok().map(|v| u32::from(v) * factor);
        let tension = self.palabra(sbs::TENSION).ok().map(u32::from);
        // Con signo: negativa al descargar.
        let corriente = self.palabra(sbs::CORRIENTE).ok().map(|v| i32::from(v as i16));
        let tasa = corriente.map(|c| {
            let c = u64::from(c.unsigned_abs());
            if unidad == UnidadCarga::MiliVatioHora { (c * u64::from(tension.unwrap_or(0)) / 1000) as u32 } else { c as u32 }
        });
        Ok(Bateria {
            presente: true,
            estado: if estado & sbs::LLENA_DEL_TODO != 0 {
                EstadoCarga::Llena
            } else if corriente.is_some_and(|c| c > 0) {
                EstadoCarga::Cargando
            } else if estado & sbs::DESCARGANDO != 0 && corriente.is_some_and(|c| c < 0) {
                EstadoCarga::Descargando
            } else {
                EstadoCarga::Quieta
            },
            critica: estado & sbs::DESCARGA_TERMINADA != 0,
            unidad,
            diseno: capacidad(sbs::DISENO),
            llena: capacidad(sbs::LLENA),
            restante: capacidad(sbs::RESTANTE),
            tasa,
            tension_mv: tension,
            tension_diseno_mv: self.palabra(sbs::TENSION_DISENO).ok().map(u32::from),
            aviso: capacidad(sbs::ALARMA_CAPACIDAD),
            bajo: None,
            ciclos: self.palabra(sbs::CICLOS).ok().map(u32::from),
            // En décimas de kelvin.
            temperatura_mc: self.palabra(sbs::TEMPERATURA).ok().map(|t| i32::from(t) * 100 - 273_150),
            fabricante: self.nombre(sbs::FABRICANTE),
            modelo: self.nombre(sbs::NOMBRE),
            serie: self.palabra(sbs::SERIE).ok().map(|s| format!("{}", s)).unwrap_or_default(),
            quimica: self.nombre(sbs::QUIMICA),
        })
    }

    fn avisar_en(&self, punto: u32) -> Result<(), Fallo> {
        let (_, factor) = self.factor()?;
        let valor = u16::try_from(punto / factor).unwrap_or(u16::MAX);
        let [bajo, alto] = valor.to_le_bytes();
        self.bus.escribir(&[sbs::ALARMA_CAPACIDAD, bajo, alto], PLAZO_MS)
    }
}

// --- El controlador --------------------------------------------------------------------------------

enum Fuente {
    Bateria(PorAcpi),
    Inteligente(Inteligente),
    Adaptador(Box<dyn AparatoAcpi>),
}

struct Controlador {
    fuente: Fuente,
    parte: Parte,
    diario: Diario,
}

impl Comun for Controlador {
    fn describir(&self) -> String {
        match &self.fuente {
            Fuente::Bateria(b) => match &b.fija {
                Some(f) => format!("batería en {}: {} {} ({}), {:?}", b.acpi.ruta(), f.fabricante, f.modelo, f.quimica, f.unidad),
                None => format!("batería en {}: sin información todavía o sin batería puesta", b.acpi.ruta()),
            },
            Fuente::Inteligente(i) => format!("batería inteligente en la dirección {:#04x} de I²C", i.bus.direccion()),
            Fuente::Adaptador(a) => format!("adaptador de corriente en {}", a.ruta()),
        }
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        false
    }

    fn suspender(&mut self) -> Vec<String> {
        Vec::new()
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        // Pudo cambiarse de batería mientras dormía.
        if let Fuente::Bateria(b) = &mut self.fuente {
            b.fija = None;
        }
        Ok(Reanudacion::default())
    }
}

impl ControladorPlataforma for Controlador {
    fn partes(&self) -> Vec<Parte> {
        vec![self.parte.clone()]
    }

    fn leer(&mut self, _parte: IdParte) -> Result<Lectura, Fallo> {
        match &mut self.fuente {
            Fuente::Bateria(b) => b.leer().map(Lectura::Bateria),
            Fuente::Inteligente(i) => i.leer().map(Lectura::Bateria),
            Fuente::Adaptador(a) => match a.evaluar("_PSR", &[]).map_err(|f| f.en("_PSR"))? {
                Valor::Entero(n) => Ok(Lectura::Fuente(n != 0)),
                otro => Err(Fallo::protocolo(format!("_PSR no devuelve un entero: {:?}", otro))),
            },
        }
    }

    fn ordenar(&mut self, _parte: IdParte, orden: Orden) -> Result<Respuesta, Fallo> {
        let Orden::AvisoBateria(punto) = orden else {
            return Err(Fallo::no_soportado("esa orden en una batería o un adaptador"));
        };
        match &mut self.fuente {
            // La batería avisa con un `Notify` al cruzar ese nivel.
            Fuente::Bateria(b) if b.acpi.tiene("_BTP") => {
                b.acpi.evaluar("_BTP", &[Valor::Entero(u64::from(punto))]).map_err(|f| f.en("_BTP"))?;
                Ok(Respuesta::Hecho)
            }
            Fuente::Inteligente(i) => i.avisar_en(punto).map(|()| Respuesta::Hecho),
            _ => Err(Fallo::no_soportado("un nivel de aviso (sin _BTP)")),
        }
    }

    fn atender(&mut self, numero: u32, paquete: &Paquete) -> Vec<Suceso> {
        if numero != AVISO {
            return Vec::new();
        }
        if let Fuente::Bateria(b) = &mut self.fuente
            && paquete.datos[0] & 0xff == CAMBIO_INFORMACION
        {
            b.fija = None;
        }
        vec![Suceso { parte: 0, que: Novedad::Cambio }]
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorPlataforma>, Fallo> {
    let Contexto { aparato, avisos, mut diario, .. } = contexto;
    let (fuente, clase, nombre, ruta) = match aparato {
        AparatoModulo::I2c(bus) => {
            let i = Inteligente { bus };
            let version = i.palabra(sbs::ESPECIFICACION)?;
            diario.anotar(format!("batería inteligente, SpecificationInfo {:#06x}", version));
            (Fuente::Inteligente(i), Clase::Bateria, "batería", String::new())
        }
        otro => {
            let acpi = otro.acpi()?;
            let ruta = acpi.ruta();
            if let Err(f) = acpi.avisar_notificaciones(&avisos, AVISO) {
                diario.anotar(format!("sin avisos de cambios: {}", f));
            }
            if acpi.tiene("_PSR") {
                (Fuente::Adaptador(acpi), Clase::Fuente, "adaptador de corriente", ruta)
            } else if acpi.tiene("_BST") {
                let mut b = PorAcpi { acpi, fija: None };
                match b.leer() {
                    Ok(l) => diario.anotar(format!("_BST leído; presente: {}, {:?}", l.presente, l.porcentaje())),
                    Err(f) => diario.anotar(format!("la primera lectura falló: {}", f)),
                }
                (Fuente::Bateria(b), Clase::Bateria, "batería", ruta)
            } else {
                return Err(Fallo::no_soportado("un aparato sin _BST ni _PSR"));
            }
        }
    };
    let parte = Parte { id: 0, clase, nombre: String::from(nombre), ruta };
    Ok(Box::new(Controlador { fuente, parte, diario }))
}
