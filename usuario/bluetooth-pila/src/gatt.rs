//! La base de atributos del servidor GATT (volumen 3, parte G): servicios,
//! características y descriptores que este equipo ofrece.

use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;

use crate::datos::{Uuid, juntar};
use crate::l2cap::Nivel;

/// Propiedades de una característica (parte G, 3.3.1.1).
pub mod propiedad {
    pub const LEER: u8 = 0x02;
    pub const ESCRIBIR_SIN_RESPUESTA: u8 = 0x04;
    pub const ESCRIBIR: u8 = 0x08;
    pub const NOTIFICAR: u8 = 0x10;
    pub const INDICAR: u8 = 0x20;
    pub const ESCRITURA_FIRMADA: u8 = 0x40;
}

pub const SERVICIO_PRIMARIO: Uuid = Uuid::de16(0x2800);
pub const SERVICIO_SECUNDARIO: Uuid = Uuid::de16(0x2801);
pub const CARACTERISTICA: Uuid = Uuid::de16(0x2803);
/// Configuración de avisos de cada cliente.
pub const CCCD: Uuid = Uuid::de16(0x2902);

/// Una característica por ofrecer.
pub struct Caracteristica {
    pub uuid: Uuid,
    pub propiedades: u8,
    /// La seguridad que exige leerla y escribirla.
    pub nivel: Nivel,
    pub valor: Vec<u8>,
    pub descriptores: Vec<(Uuid, Vec<u8>)>,
}

impl Caracteristica {
    pub fn nueva(uuid: Uuid, propiedades: u8, valor: &[u8]) -> Caracteristica {
        Caracteristica { uuid, propiedades, nivel: Nivel::Libre, valor: valor.to_vec(), descriptores: Vec::new() }
    }
}

pub struct Servicio {
    pub uuid: Uuid,
    pub caracteristicas: Vec<Caracteristica>,
}

pub struct Atributo {
    pub handle: u16,
    pub tipo: Uuid,
    pub valor: Vec<u8>,
    pub lee: bool,
    pub escribe: bool,
    pub propiedades: u8,
    pub nivel: Nivel,
}

#[derive(Default)]
pub struct Base {
    pub atributos: Vec<Atributo>,
    /// Lo que cada enlace pidió que se le avise: `(enlace, handle del CCCD)`.
    pub suscritos: BTreeMap<(u16, u16), u16>,
}

impl Base {
    fn poner(&mut self, tipo: Uuid, valor: Vec<u8>, lee: bool, escribe: bool, propiedades: u8, nivel: Nivel) -> u16 {
        let handle = self.atributos.last().map_or(1, |a| a.handle.saturating_add(1));
        self.atributos.push(Atributo { handle, tipo, valor, lee, escribe, propiedades, nivel });
        handle
    }

    /// Agrega un servicio primario; devuelve el handle del valor de cada
    /// característica, en orden.
    pub fn agregar(&mut self, servicio: Servicio) -> Vec<u16> {
        self.poner(SERVICIO_PRIMARIO, servicio.uuid.a_att(), true, false, 0, Nivel::Libre);
        let mut handles = Vec::new();
        for c in servicio.caracteristicas {
            // La declaración lleva el handle del valor, que es el siguiente.
            let declaracion = self.atributos.last().map_or(1, |a| a.handle.saturating_add(1));
            let valor = declaracion.saturating_add(1);
            let cuerpo = juntar(&[&[c.propiedades], &valor.to_le_bytes(), &c.uuid.a_att()]);
            self.poner(CARACTERISTICA, cuerpo, true, false, 0, Nivel::Libre);
            let lee = c.propiedades & propiedad::LEER != 0;
            let escribe = c.propiedades
                & (propiedad::ESCRIBIR | propiedad::ESCRIBIR_SIN_RESPUESTA | propiedad::ESCRITURA_FIRMADA)
                != 0;
            handles.push(self.poner(c.uuid, c.valor, lee, escribe, c.propiedades, c.nivel));
            if c.propiedades & (propiedad::NOTIFICAR | propiedad::INDICAR) != 0 {
                self.poner(CCCD, vec![0, 0], true, true, c.propiedades, c.nivel);
            }
            for (tipo, v) in c.descriptores {
                self.poner(tipo, v, true, false, 0, c.nivel);
            }
        }
        handles
    }

    pub fn buscar(&self, handle: u16) -> Option<&Atributo> {
        self.atributos.binary_search_by_key(&handle, |a| a.handle).ok().and_then(|i| self.atributos.get(i))
    }

    pub fn fijar(&mut self, handle: u16, valor: &[u8]) {
        if let Ok(i) = self.atributos.binary_search_by_key(&handle, |a| a.handle)
            && let Some(a) = self.atributos.get_mut(i)
        {
            a.valor = valor.to_vec();
        }
    }

    /// El CCCD de la característica cuyo valor es `handle`.
    pub fn cccd_de(&self, handle: u16) -> Option<u16> {
        self.atributos
            .iter()
            .skip_while(|a| a.handle <= handle)
            .take_while(|a| a.tipo != CARACTERISTICA && a.tipo != SERVICIO_PRIMARIO)
            .find(|a| a.tipo == CCCD)
            .map(|a| a.handle)
    }

    /// El último handle del servicio que empieza en `inicio`.
    pub fn fin_de_grupo(&self, inicio: u16) -> u16 {
        self.atributos
            .iter()
            .skip_while(|a| a.handle <= inicio)
            .take_while(|a| a.tipo != SERVICIO_PRIMARIO && a.tipo != SERVICIO_SECUNDARIO)
            .last()
            .map_or(inicio, |a| a.handle)
    }

    pub fn olvidar_enlace(&mut self, enlace: u16) {
        self.suscritos.retain(|&(e, _), _| e != enlace);
    }
}

/// Lo que se supo de un servicio de otro aparato.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServicioRemoto {
    pub uuid: Uuid,
    pub inicio: u16,
    pub fin: u16,
    pub caracteristicas: Vec<CaracteristicaRemota>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaracteristicaRemota {
    pub uuid: Uuid,
    pub propiedades: u8,
    pub declaracion: u16,
    pub valor: u16,
    pub cccd: Option<u16>,
    /// Los demás descriptores: handle y UUID.
    pub descriptores: Vec<(u16, Uuid)>,
}
