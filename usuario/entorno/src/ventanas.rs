//! Contrato del escritorio (punto 20, D-015 y D-019) con sus programas, y su
//! cliente. Una ventana es un objeto de memoria con píxeles ARGB (alfa sin
//! premultiplicar) que el programa dibuja y presenta; el escritorio pone el
//! marco, el lugar y los efectos que diga la configuración.

use alloc::string::String;

use biblioteca as nv;
use nv::interfaz::Instante;
use nv::{Canal, Error, Memoria};

use crate::codec::{Escritor, Lector};
use crate::llamar::{Conexion, R};
use crate::terminal::Tecla;

pub const NOMBRE_ARCHIVO: &str = "escritorio.elf";
/// Los programas con ventana del sistema; el primer argumento dice cuál:
/// `terminal`, `archivos`, `editor` (con una ruta), `monitor`.
pub const NOMBRE_APLICACIONES: &str = "aplicaciones.elf";

pub mod orden {
    /// Texto título, `u32` ancho, `u32` alto, `u32` `opcion::*`; adjunta el
    /// canal por el que llegan los `Suceso` → `u32` ventana, `u32` ancho y `u32` alto que le tocan.
    pub const CREAR: u32 = 1;
    /// `u32` ventana, `u32` ancho, `u32` alto, cuatro `u32` del rectángulo que
    /// cambió (x, y, ancho, alto); adjunta la memoria si es otra que la última.
    /// El escritorio ya terminó de leerla cuando contesta.
    pub const PRESENTAR: u32 = 2;
    /// `u32` ventana, texto.
    pub const TITULO: u32 = 3;
    /// `u32` ventana.
    pub const CERRAR: u32 = 4;
    /// → `Tema`.
    pub const TEMA: u32 = 5;
    /// Texto.
    pub const COPIAR: u32 = 6;
    /// → texto.
    pub const PEGAR: u32 = 7;
    /// Textos título y cuerpo: un aviso a la vista unos segundos.
    pub const AVISAR: u32 = 8;
}

pub mod opcion {
    /// Tamaño fijo y flotante.
    pub const DIALOGO: u32 = 1 << 0;
}

/// Lo que un programa necesita para verse como el resto.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tema {
    pub fondo: u32,
    pub texto: u32,
    pub tenue: u32,
    pub acento: u32,
    /// Fondo de lo elegido y de los botones.
    pub realce: u32,
    pub error: u32,
    /// Escala del texto (1 a 4): cada carácter mide 8×16 por ella.
    pub escala: u32,
    /// Radio de las esquinas de botones y campos.
    pub radio: u32,
}

impl Tema {
    pub fn escribir(&self, e: &mut Escritor) {
        for v in [self.fondo, self.texto, self.tenue, self.acento, self.realce, self.error, self.escala, self.radio] {
            e.u32(v);
        }
    }

    pub fn leer(l: &mut Lector<'_>) -> Result<Tema, Error> {
        Ok(Tema {
            fondo: l.u32()?,
            texto: l.u32()?,
            tenue: l.u32()?,
            acento: l.u32()?,
            realce: l.u32()?,
            error: l.u32()?,
            escala: l.u32()?,
            radio: l.u32()?,
        })
    }
}

/// Lo que le pasa a una ventana. Las posiciones son dentro de ella.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Suceso {
    Tecla(Tecla),
    /// x, y, botones presionados (`usb::boton`), los que cambiaron.
    Raton { x: i32, y: i32, botones: u32, cambiados: u32 },
    /// Renglones: positivo hacia arriba.
    Rueda { x: i32, y: i32, pasos: i32 },
    /// El puntero salió de la ventana.
    Fuera,
    /// Mide otra cosa: hay que presentarla de ese tamaño.
    Tamano { ancho: u32, alto: u32 },
    Foco(bool),
    /// Le piden cerrarse; ella decide cuándo.
    Cerrar,
    /// Cambió la configuración que da `TEMA`.
    Tema,
}

impl Suceso {
    pub fn bytes(&self) -> alloc::vec::Vec<u8> {
        let mut e = Escritor::default();
        match self {
            Suceso::Tecla(t) => {
                e.u32(1);
                t.escribir(&mut e);
            }
            Suceso::Raton { x, y, botones, cambiados } => {
                e.u32(2).i32(*x).i32(*y).u32(*botones).u32(*cambiados);
            }
            Suceso::Rueda { x, y, pasos } => {
                e.u32(3).i32(*x).i32(*y).i32(*pasos);
            }
            Suceso::Fuera => {
                e.u32(4);
            }
            Suceso::Tamano { ancho, alto } => {
                e.u32(5).u32(*ancho).u32(*alto);
            }
            Suceso::Foco(si) => {
                e.u32(6).u32(u32::from(*si));
            }
            Suceso::Cerrar => {
                e.u32(7);
            }
            Suceso::Tema => {
                e.u32(8);
            }
        }
        e.0
    }

    pub fn leer(datos: &[u8]) -> Result<Suceso, Error> {
        let mut l = Lector(datos);
        Ok(match l.u32()? {
            1 => Suceso::Tecla(Tecla::leer(&mut l)?),
            2 => Suceso::Raton { x: l.i32()?, y: l.i32()?, botones: l.u32()?, cambiados: l.u32()? },
            3 => Suceso::Rueda { x: l.i32()?, y: l.i32()?, pasos: l.i32()? },
            4 => Suceso::Fuera,
            5 => Suceso::Tamano { ancho: l.u32()?, alto: l.u32()? },
            6 => Suceso::Foco(l.u32()? != 0),
            7 => Suceso::Cerrar,
            8 => Suceso::Tema,
            _ => return Err(Error::FormatoInvalido),
        })
    }
}

/// Una ventana de este programa.
#[derive(Debug)]
pub struct Ventana {
    pub id: u32,
    pub ancho: u32,
    pub alto: u32,
    pub sucesos: Canal,
}

impl Ventana {
    /// Espera el suceso siguiente (y anota el tamaño nuevo si es ese).
    pub fn esperar(&mut self, plazo: Instante) -> Result<Suceso, Error> {
        let s = Suceso::leer(&self.sucesos.esperar_mensaje(plazo)?.datos)?;
        if let Suceso::Tamano { ancho, alto } = s {
            (self.ancho, self.alto) = (ancho, alto);
        }
        Ok(s)
    }
}

#[derive(Debug)]
pub struct Escritorio(pub Conexion);

impl Escritorio {
    pub fn nuevo(canal: Canal) -> Escritorio {
        Escritorio(Conexion::nueva(canal))
    }

    pub fn crear(&self, titulo: &str, ancho: u32, alto: u32, opciones: u32) -> R<Ventana> {
        let (sucesos, suyo) = Canal::crear()?;
        let v = self.0.pedir(orden::CREAR, Escritor::default().texto(titulo).u32(ancho).u32(alto).u32(opciones), &[&suyo])?;
        let mut l = v.lector();
        Ok(Ventana { id: l.u32()?, ancho: l.u32()?, alto: l.u32()?, sucesos })
    }

    /// `memoria` mide al menos `ancho * alto * 4`; se pasa solo cuando es otra.
    pub fn presentar(&self, v: &Ventana, memoria: Option<&Memoria>, ancho: u32, alto: u32, cambio: [u32; 4]) -> R<()> {
        let mut e = Escritor::default();
        e.u32(v.id).u32(ancho).u32(alto);
        for c in cambio {
            e.u32(c);
        }
        match memoria {
            Some(m) => self.0.pedir(orden::PRESENTAR, &e, &[m]),
            None => self.0.pedir(orden::PRESENTAR, &e, &[]),
        }
        .map(drop)
    }

    pub fn titulo(&self, v: &Ventana, titulo: &str) -> R<()> {
        self.0.pedir(orden::TITULO, Escritor::default().u32(v.id).texto(titulo), &[]).map(drop)
    }

    pub fn cerrar(&self, v: Ventana) -> R<()> {
        self.0.pedir(orden::CERRAR, Escritor::default().u32(v.id), &[]).map(drop)
    }

    pub fn tema(&self) -> R<Tema> {
        Ok(Tema::leer(&mut self.0.orden(orden::TEMA)?.lector())?)
    }

    pub fn copiar(&self, texto: &str) -> R<()> {
        self.0.pedir(orden::COPIAR, Escritor::default().texto(texto), &[]).map(drop)
    }

    pub fn pegar(&self) -> R<String> {
        Ok(self.0.orden(orden::PEGAR)?.lector().texto()?)
    }

    pub fn avisar(&self, titulo: &str, cuerpo: &str) -> R<()> {
        self.0.pedir(orden::AVISAR, Escritor::default().texto(titulo).texto(cuerpo), &[]).map(drop)
    }
}
