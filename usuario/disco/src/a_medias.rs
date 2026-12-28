//! Lo que queda a medias al retirar la conexión con una unidad.
//!
//! Cortar una grabación arruina el disco: quien tenía permiso y lo pierde puede
//! terminar lo que ya empezó, y nada más. El servicio lo sabe por las órdenes que
//! pasan, no porque el cliente lo diga.

use biblioteca as nv;
use controlador::familias::almacenamiento::{Cruda, FalloOrden, Respuesta as Resultado, RespuestaCruda};
use nv::tiempo::{Duracion, Instante};
use scsi::Sentido;
use scsi::sentido::clave;

use crate::mensajes::{self, Lector};
use crate::motor::Fruto;
use crate::{Peticion, medio, operacion};

/// Sin órdenes que lo sigan en este tiempo, lo empezado se da por terminado.
const SILENCIO: Duracion = Duracion::desde_s(60);
/// ASC «la unidad no está lista»: con clave 2, todavía hace algo.
const NO_LISTA: u8 = 0x04;

/// Lo que un pedido significa para lo que está a medias.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clase {
    /// Borrar o dar formato: cambia el medio y es un trabajo por sí sola.
    Empieza,
    /// Escribe, o cierra lo escrito.
    Graba,
    /// Lo que una grabación necesita entre pista y pista.
    Prepara,
    /// Lee datos del medio.
    Lee,
    /// Pregunta cómo está la unidad.
    Mira,
    /// Suelta el medio: lo que se grababa terminó.
    Suelta,
    Otra,
}

impl Clase {
    pub fn de(c: &Peticion, datos: &[u8]) -> Clase {
        match c.operacion {
            operacion::LEER | operacion::LEER_MEMORIA => Clase::Lee,
            operacion::ESCRIBIR | operacion::ESCRIBIR_MEMORIA | operacion::VACIAR => Clase::Graba,
            operacion::PARTICIONES | operacion::SALUD => Clase::Mira,
            operacion::MEDIO if matches!(c.particion, medio::EXPULSAR | medio::PERMITIR) => Clase::Suelta,
            operacion::MEDIO => Clase::Prepara,
            operacion::CRUDA => match mensajes::sacar_cruda(&mut Lector(datos)) {
                Some(Cruda::Scsi { cdb, .. }) => Clase::de_cdb(&cdb),
                _ => Clase::Otra,
            },
            _ => Clase::Otra,
        }
    }

    fn de_cdb(cdb: &[u8]) -> Clase {
        let Some(&codigo) = cdb.first() else { return Clase::Otra };
        match codigo {
            // FORMAT, ERASE de cinta y BLANK.
            0x04 | 0x19 | 0xa1 => Clase::Empieza,
            // WRITE de cinta y sus marcas, WRITE(10) y (12), SYNCHRONIZE CACHE, CLOSE
            // TRACK SESSION y SEND CUE SHEET.
            0x0a | 0x10 | 0x2a | 0xaa | 0x35 | 0x5b | 0x5d => Clase::Graba,
            // MODE SELECT, RESERVE TRACK, SEND OPC y SET CD SPEED.
            0x15 | 0x55 | 0x53 | 0x54 | 0xbb => Clase::Prepara,
            0x08 | 0x28 | 0xa8 | 0xbe => Clase::Lee,
            0x1e if cdb.get(4).is_some_and(|b| b & 1 != 0) => Clase::Prepara,
            0x1b | 0x1e => Clase::Suelta,
            0x00 | 0x03 | 0x05 | 0x12 | 0x1a | 0x23 | 0x25 | 0x34 | 0x43 | 0x44 | 0x46 | 0x4a | 0x4d | 0x51 | 0x52 | 0x5a | 0x5c | 0xad | 0xbd => Clase::Mira,
            _ => Clase::Otra,
        }
    }
}

/// La cuenta de una conexión que, retirada, termina lo suyo.
#[derive(Default)]
pub struct AMedias {
    /// Lo último que cambió el medio, si no lo soltó, y lo último que leyó.
    grabo: Option<Instante>,
    leyo: Option<Instante>,
    pub retirada: bool,
}

impl AMedias {
    fn sigue(cuando: Option<Instante>) -> bool {
        cuando.is_some_and(|t| !t.mas(SILENCIO).vencido())
    }

    /// Anota un pedido. `false` si ya no le toca: retirada, solo sigue con lo que
    /// tenía empezado.
    pub fn pedir(&mut self, clase: Clase) -> bool {
        if self.retirada {
            let puede = match clase {
                Clase::Graba | Clase::Prepara => Self::sigue(self.grabo),
                Clase::Lee | Clase::Mira | Clase::Suelta => true,
                Clase::Empieza | Clase::Otra => false,
            };
            if !puede {
                return false;
            }
        }
        match clase {
            Clase::Graba | Clase::Empieza => self.grabo = Some(Instante::ahora()),
            Clase::Lee => self.leyo = Some(Instante::ahora()),
            Clase::Suelta => self.grabo = None,
            Clase::Prepara | Clase::Mira | Clase::Otra => {}
        }
        true
    }

    /// Terminó un pedido. Mientras la unidad diga que sigue ocupada (borrar un disco
    /// tarda una hora), lo empezado no terminó.
    pub fn termino(&mut self, clase: Clase, resultado: &Result<Fruto, FalloOrden>) {
        match clase {
            Clase::Graba | Clase::Empieza => self.grabo = Some(Instante::ahora()),
            Clase::Lee => self.leyo = Some(Instante::ahora()),
            _ if Self::sigue(self.grabo) && ocupada(resultado) => self.grabo = Some(Instante::ahora()),
            _ => {}
        }
    }

    /// Hasta cuándo se le espera, si no pide nada más.
    pub fn vence(&self) -> Instante {
        self.grabo.max(self.leyo).map_or(Instante::desde_ns(0), |t| t.mas(SILENCIO))
    }
}

fn ocupada(resultado: &Result<Fruto, FalloOrden>) -> bool {
    let respuesta = match resultado {
        Ok(Fruto { respuesta: Resultado::Cruda { respuesta, .. }, .. }) => respuesta,
        Err(FalloOrden { respuesta: Some(r), .. }) => r,
        _ => return false,
    };
    let RespuestaCruda::Scsi { sentido, .. } = respuesta else { return false };
    Sentido::leer(sentido).is_some_and(|s| s.clave == clave::NO_LISTO && s.asc == NO_LISTA)
}
