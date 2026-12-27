//! La tabla de nodos, las bases y el préstamo de un aparato a la capa de arriba.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use biblioteca as nv;
use comun::bloques::{AparatoBloques, ErrorBloques, comprobar_pedido};
use nv::{Error, Memoria};

/// Un aparato que comparten el nodo que lo tiene y la capa que está encima.
pub type Compartido = Rc<RefCell<dyn AparatoBloques>>;

/// Marca de la identidad de lo que sale de un nodo (`AparatoBloques::identidad`).
const MARCA: u64 = 0xCA7A_0000_0000_0000;

/// El aparato de un nodo tal como lo recibe la capa de arriba. La capa es dueña
/// de este préstamo, no del aparato: al cerrarse ella, el nodo de abajo sigue
/// entero sin depender de que la capa lo devuelva.
pub struct Prestado {
    abajo: Compartido,
    nodo: u32,
}

impl Prestado {
    pub fn nuevo(abajo: Compartido, nodo: u32) -> Box<dyn AparatoBloques> {
        Box::new(Prestado { abajo, nodo })
    }
}

/// De qué nodo salió un aparato que una capa devolvió.
pub fn nodo_de(a: &dyn AparatoBloques) -> Option<u32> {
    a.identidad().and_then(nodo_de_identidad)
}

pub fn nodo_de_identidad(identidad: u64) -> Option<u32> {
    (identidad & 0xFFFF_0000_0000_0000 == MARCA).then_some(identidad as u32)
}

impl AparatoBloques for Prestado {
    fn tamano_bloque(&self) -> usize {
        self.abajo.borrow().tamano_bloque()
    }

    fn cantidad_bloques(&self) -> u64 {
        self.abajo.borrow().cantidad_bloques()
    }

    fn leer(&mut self, bloque: u64, destino: &mut [u8]) -> Result<(), ErrorBloques> {
        self.abajo.borrow_mut().leer(bloque, destino)
    }

    fn escribir(&mut self, bloque: u64, origen: &[u8]) -> Result<(), ErrorBloques> {
        self.abajo.borrow_mut().escribir(bloque, origen)
    }

    fn vaciar(&mut self) -> Result<(), ErrorBloques> {
        self.abajo.borrow_mut().vaciar()
    }

    fn solo_lectura(&self) -> bool {
        self.abajo.borrow().solo_lectura()
    }

    fn identidad(&self) -> Option<u64> {
        Some(MARCA | u64::from(self.nodo))
    }
}

// --- Bases ------------------------------------------------------------------------------

/// Qué parte del mundo ocupa una base: dos bases que se pisan no se admiten.
/// La memoria no se puede reconocer (`None`).
#[derive(Clone, Copy, Debug)]
pub struct Ocupa {
    /// `clase::DISCO` o `clase::USB`.
    pub clase: u32,
    pub unidad: u32,
    pub desde: u64,
    pub hasta: u64,
}

impl Ocupa {
    pub fn pisa(&self, o: &Ocupa) -> bool {
        self.clase == o.clase && self.unidad == o.unidad && self.desde < o.hasta && o.desde < self.hasta
    }
}

fn a_bloques(e: Error) -> ErrorBloques {
    match e {
        Error::SinDerechos => ErrorBloques::SoloLectura,
        otro => ErrorBloques::Aparato(otro as u64),
    }
}

/// De dónde salen los bytes de una base.
pub enum Origen {
    Disco { cliente: disco::Cliente, objetivo: disco::Objetivo },
    Usb { cliente: usb::Cliente, id: u32, desde: u64 },
    Memoria(Memoria),
}

/// Una base como aparato de bloques.
pub struct Base {
    pub origen: Origen,
    pub tamano: usize,
    pub cantidad: u64,
    pub solo_lectura: bool,
    /// El último fallo completo del aparato (lo que dice el servicio de abajo).
    pub ultimo_fallo: Rc<RefCell<String>>,
}

impl Base {
    fn comprobar_escritura(&self) -> Result<(), ErrorBloques> {
        if self.solo_lectura { Err(ErrorBloques::SoloLectura) } else { Ok(()) }
    }

    /// El número de serie del disco entero; vacío si no es uno.
    pub fn serie(&self) -> Result<String, Error> {
        let Origen::Disco { cliente, objetivo } = &self.origen else { return Ok(String::new()) };
        let lista = cliente.listar()?;
        let info = lista.iter().find(|d| d.indice == objetivo.disco && objetivo.particion.is_none());
        Ok(info.map(|d| String::from(d.serie())).unwrap_or_default())
    }

    fn anotar(&self, que: String) {
        nv::eprintln!("capas: {}", que);
        *self.ultimo_fallo.borrow_mut() = que;
    }
}

impl AparatoBloques for Base {
    fn tamano_bloque(&self) -> usize {
        self.tamano
    }

    fn cantidad_bloques(&self) -> u64 {
        self.cantidad
    }

    fn leer(&mut self, bloque: u64, destino: &mut [u8]) -> Result<(), ErrorBloques> {
        comprobar_pedido(self.tamano, self.cantidad, bloque, destino.len())?;
        let r = match &self.origen {
            Origen::Disco { cliente, objetivo } => cliente.leer(*objetivo, bloque, destino).map_err(a_bloques),
            Origen::Usb { cliente, id, desde } => {
                let mut u = usb::BloquesUsb::nuevo(cliente, *id, self.tamano as u32, *desde, self.cantidad, true);
                let r = u.leer(bloque, destino);
                if let Some(e) = u.ultimo_error() {
                    self.anotar(alloc::format!("leer el bloque {} de la USB: {:?}: {}", bloque, e.error, e.texto));
                }
                r
            }
            Origen::Memoria(m) => m.leer(bloque * self.tamano as u64, destino).map_err(a_bloques),
        };
        if let Err(e) = r {
            if !matches!(self.origen, Origen::Usb { .. }) {
                self.anotar(alloc::format!("leer {} bytes desde el bloque {}: {:?}", destino.len(), bloque, e));
            }
        }
        r
    }

    fn escribir(&mut self, bloque: u64, origen: &[u8]) -> Result<(), ErrorBloques> {
        self.comprobar_escritura()?;
        comprobar_pedido(self.tamano, self.cantidad, bloque, origen.len())?;
        let r = match &self.origen {
            Origen::Disco { cliente, objetivo } => cliente.escribir(*objetivo, bloque, origen, false).map_err(a_bloques),
            Origen::Usb { cliente, id, desde } => {
                let mut u = usb::BloquesUsb::nuevo(cliente, *id, self.tamano as u32, *desde, self.cantidad, false);
                let r = u.escribir(bloque, origen);
                if let Some(e) = u.ultimo_error() {
                    self.anotar(alloc::format!("escribir el bloque {} de la USB: {:?}: {}", bloque, e.error, e.texto));
                }
                r
            }
            Origen::Memoria(m) => m.escribir(bloque * self.tamano as u64, origen).map_err(a_bloques),
        };
        if let Err(e) = r {
            if !matches!(self.origen, Origen::Usb { .. }) {
                self.anotar(alloc::format!("escribir {} bytes desde el bloque {}: {:?}", origen.len(), bloque, e));
            }
        }
        r
    }

    fn vaciar(&mut self) -> Result<(), ErrorBloques> {
        if self.solo_lectura {
            return Ok(());
        }
        match &self.origen {
            Origen::Disco { cliente, objetivo } => cliente.vaciar(objetivo.disco).map_err(a_bloques),
            Origen::Usb { cliente, id, desde } => {
                usb::BloquesUsb::nuevo(cliente, *id, self.tamano as u32, *desde, self.cantidad, false).vaciar()
            }
            Origen::Memoria(_) => Ok(()),
        }
    }

    fn solo_lectura(&self) -> bool {
        self.solo_lectura
    }
}

// --- La tabla ---------------------------------------------------------------------------

/// Un nodo: lo que es y sobre qué está.
pub struct Nodo {
    pub clase: u32,
    pub nombre: String,
    pub abajo: Vec<u32>,
    pub capa: crate::adaptadores::Capa,
}

/// Los nodos, por número. Los números no se repiten.
#[derive(Default)]
pub struct Tabla {
    pub nodos: BTreeMap<u32, Nodo>,
    siguiente: u32,
}

impl Tabla {
    /// El número que tendrá el próximo nodo.
    pub fn reservar(&mut self) -> u32 {
        self.siguiente += 1;
        self.siguiente
    }

    pub fn nodo(&self, id: u32) -> Result<&Nodo, Error> {
        self.nodos.get(&id).ok_or(Error::NoEncontrado)
    }

    /// Los nodos que están encima de `id`.
    pub fn encima(&self, id: u32) -> Vec<u32> {
        self.nodos.iter().filter(|(_, n)| n.abajo.contains(&id)).map(|(k, _)| *k).collect()
    }

    /// Todos los nodos, cada uno antes que aquellos sobre los que está.
    pub fn de_arriba_abajo(&self) -> Vec<u32> {
        let mut orden: Vec<u32> = Vec::with_capacity(self.nodos.len());
        while orden.len() < self.nodos.len() {
            let antes = orden.len();
            for &id in self.nodos.keys() {
                if !orden.contains(&id) && self.encima(id).iter().all(|e| orden.contains(e)) {
                    orden.push(id);
                }
            }
            if orden.len() == antes {
                break;
            }
        }
        orden
    }
}
