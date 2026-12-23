//! Contrato de `distribuciones`, el servicio que descarga, instala y quita
//! las distribuciones de Linux y sus gestores de paquetes (puntos 24 y 25,
//! D-028, D-034 y D-044), y su cliente.
//!
//! Nuvarok no trae ninguna: se elige en la instalación o después. La primera
//! es libre; con una ya instalada, otra pide la protección `GESTORES` abierta
//! en la conexión con `ancla` que se adjunta. Quitar una pide `SISTEMA`.
//! Queda estrenada y probada al terminar de instalarse (D-057).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Instante;
use biblioteca::{Canal, Error};

use crate::ancla::Ancla;
use crate::codec::{Escritor, Lector};
use crate::linux::Linux;
use crate::llamar::{Conexion, Fallo, R};

pub const NOMBRE_ARCHIVO: &str = "distribuciones.elf";
pub const NOMBRE_CANAL: &str = "distribuciones";

pub mod orden {
    /// → `u32` cuántas y cada `Distribucion`.
    pub const CATALOGO: u32 = 1;
    /// Texto id; adjunta una conexión con `ancla` y otra con la `linux` de la
    /// sesión, que la estrena → canal con `Avance`.
    pub const INSTALAR: u32 = 2;
    /// Texto id; adjunta una conexión con `ancla` → canal con `Avance`.
    pub const QUITAR: u32 = 3;
}

/// En qué está una distribución.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Situacion {
    #[default]
    SinInstalar,
    Lista,
    EnCurso,
    /// Una instalación que no terminó; instalarla otra vez empieza de nuevo.
    AMedias,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Distribucion {
    /// Nombre corto (`arch`), el de `/linux/<id>`.
    pub id: String,
    pub nombre: String,
    /// Su gestor de paquetes (`pacman`).
    pub gestor: String,
    pub descripcion: String,
    pub situacion: Situacion,
}

impl Distribucion {
    pub fn escribir(&self, e: &mut Escritor) {
        let s = match self.situacion {
            Situacion::SinInstalar => 0,
            Situacion::Lista => 1,
            Situacion::EnCurso => 2,
            Situacion::AMedias => 3,
        };
        e.texto(&self.id).texto(&self.nombre).texto(&self.gestor).texto(&self.descripcion).u32(s);
    }

    pub fn leer(l: &mut Lector<'_>) -> Result<Distribucion, Error> {
        Ok(Distribucion {
            id: l.texto()?,
            nombre: l.texto()?,
            gestor: l.texto()?,
            descripcion: l.texto()?,
            situacion: match l.u32()? {
                0 => Situacion::SinInstalar,
                1 => Situacion::Lista,
                2 => Situacion::EnCurso,
                3 => Situacion::AMedias,
                _ => return Err(Error::FormatoInvalido),
            },
        })
    }
}

/// Lo que va diciendo una instalación. El último es `Lista`, `SinEstrenar` o
/// `Fallo`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Avance {
    /// En qué va; `total` 0 = no se sabe cuánto falta.
    Paso { texto: String, hecho: u64, total: u64 },
    Lista,
    /// Quedó instalada, pero no se pudo estrenar o no pasó la prueba: por qué.
    /// Se vuelve a intentar con el primer `sudo`.
    SinEstrenar(String),
    Fallo(String),
}

impl Avance {
    pub fn bytes(&self) -> Vec<u8> {
        let mut e = Escritor::default();
        match self {
            Avance::Paso { texto, hecho, total } => e.u32(1).texto(texto).u64(*hecho).u64(*total),
            Avance::Lista => e.u32(2),
            Avance::Fallo(t) => e.u32(3).texto(t),
            Avance::SinEstrenar(t) => e.u32(4).texto(t),
        };
        e.0
    }

    pub fn leer(datos: &[u8]) -> Result<Avance, Error> {
        let mut l = Lector(datos);
        match l.u32()? {
            1 => Ok(Avance::Paso { texto: l.texto()?, hecho: l.u64()?, total: l.u64()? }),
            2 => Ok(Avance::Lista),
            3 => Ok(Avance::Fallo(l.texto()?)),
            4 => Ok(Avance::SinEstrenar(l.texto()?)),
            _ => Err(Error::FormatoInvalido),
        }
    }
}

/// El avance de un paso en un renglón.
pub fn renglon_de_paso(texto: &str, hecho: u64, total: u64) -> String {
    match hecho.min(total).saturating_mul(100).checked_div(total) {
        Some(p) => format!("{}: {}%", texto, p),
        None => String::from(texto),
    }
}

/// Una instalación en curso; soltarla no la detiene.
#[derive(Debug)]
pub struct EnCurso(pub Canal);

impl EnCurso {
    pub fn siguiente(&self, plazo: Instante) -> Result<Avance, Error> {
        Avance::leer(&self.0.esperar_mensaje(plazo)?.datos)
    }
}

#[derive(Debug)]
pub struct Distribuciones(pub Conexion);

impl Distribuciones {
    pub fn nuevo(canal: Canal) -> Distribuciones {
        Distribuciones(Conexion::nueva(canal))
    }

    pub fn catalogo(&self) -> R<Vec<Distribucion>> {
        let v = self.0.orden(orden::CATALOGO)?;
        let mut l = v.lector();
        let n = l.u32()?;
        (0..n).map(|_| Distribucion::leer(&mut l).map_err(Fallo::from)).collect()
    }

    pub fn instalar(&self, id: &str, ancla: &Ancla, linux: &Linux) -> R<EnCurso> {
        let adjuntas = [ancla.0.canal().manija(), linux.0.canal().manija()];
        Ok(EnCurso(self.0.pedir(orden::INSTALAR, Escritor::default().texto(id), &adjuntas)?.canal()?))
    }

    pub fn quitar(&self, id: &str, ancla: &Ancla) -> R<EnCurso> {
        Ok(EnCurso(self.0.pedir(orden::QUITAR, Escritor::default().texto(id), &[ancla.0.canal()])?.canal()?))
    }

    pub fn conectar(&self) -> R<Distribuciones> {
        Ok(Distribuciones::nuevo(self.0.conectar_canal()?))
    }
}
