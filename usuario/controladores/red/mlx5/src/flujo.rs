//! La dirección del tráfico recibido, con tres tablas de flujo del NIC (PRM,
//! «Flow Table»): la de VLAN (la raíz), la de direcciones MAC y la que separa
//! por protocolo hacia la TIR de cada uno. Lo que no encaja en ninguna entrada
//! se descarta.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::vec::Vec;

use controlador::Fallo;

use crate::campos::{self, Entrada};
use crate::fw::Firmware;
use crate::ordenes::op;

/// Tabla de recepción del NIC.
const TIPO_RECEPCION: u32 = 0;
/// `action`: reenviar al destino.
const REENVIAR: u32 = 4;
/// Las cabeceras exteriores de `fte_match_param`.
const CABECERAS: usize = 64;

pub type Valor = [u8; CABECERAS];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Destino {
    Tabla(u32),
    Tir(u32),
}

/// Un grupo: un rango de entradas que comparan los mismos campos.
struct Grupo {
    desde: u32,
    hasta: u32,
    numero: u32,
}

pub struct Tabla {
    pub id: u32,
    grupos: Vec<Grupo>,
    puestas: BTreeMap<u32, (Valor, Destino)>,
}

impl Tabla {
    /// Una tabla de `1 << log` entradas en el nivel `nivel`.
    pub fn crear(fw: &mut Firmware, nivel: u32, log: u32) -> Result<Tabla, Fallo> {
        let e = Entrada::nueva(op::CREATE_FLOW_TABLE, 0x40)
            .campo((0x80, 8), TIPO_RECEPCION)
            // level y log_size del contexto, en el byte 0x18.
            .campo((0xc0 + 0x08, 8), nivel)
            .campo((0xc0 + 0x18, 8), log);
        let r = fw.orden(e, 16)?;
        Ok(Tabla { id: campos::leer(&r, (0x48, 24)), grupos: Vec::new(), puestas: BTreeMap::new() })
    }

    /// Agrega un grupo para las entradas `desde..=hasta`, que comparan los bits
    /// puestos en `mascara`.
    pub fn grupo(&mut self, fw: &mut Firmware, desde: u32, hasta: u32, mascara: &Valor) -> Result<(), Fallo> {
        let mut e = Entrada::nueva(op::CREATE_FLOW_GROUP, 0x400)
            .campo((0x80, 8), TIPO_RECEPCION)
            .campo((0xa8, 24), self.id)
            .campo((0xe0, 32), desde)
            .campo((0x120, 32), hasta)
            .campo((0x1f8, 8), u32::from(mascara.iter().any(|&b| b != 0)));
        campos::bytes(&mut e.0, 0x40, mascara);
        let r = fw.orden(e, 16)?;
        self.grupos.push(Grupo { desde, hasta, numero: campos::leer(&r, (0x48, 24)) });
        Ok(())
    }

    fn poner(&mut self, fw: &mut Firmware, indice: u32, valor: &Valor, destino: Destino) -> Result<(), Fallo> {
        let Some(grupo) = self.grupos.iter().find(|g| (g.desde..=g.hasta).contains(&indice)).map(|g| g.numero) else {
            return Err(Fallo::protocolo(format!("la entrada de flujo {} no cae en ningún grupo", indice)));
        };
        let (tipo, id) = match destino {
            Destino::Tabla(t) => (1, t),
            Destino::Tir(t) => (2, t),
        };
        // El contexto del flujo empieza en el byte 0x40; el destino, 0x300 después.
        let contexto = 0x40 * 8;
        let mut e = Entrada::nueva(op::SET_FLOW_TABLE_ENTRY, 0x348)
            .campo((0x80, 8), TIPO_RECEPCION)
            .campo((0xa8, 24), self.id)
            .campo((0x100, 32), indice)
            .campo((contexto + 0x20, 32), grupo)
            .campo((contexto + 0x70, 16), REENVIAR)
            .campo((contexto + 0x88, 24), 1)
            .campo((0x340 * 8, 8), tipo)
            .campo((0x340 * 8 + 8, 24), id);
        campos::bytes(&mut e.0, 0x80, valor);
        fw.orden(e, 16)?;
        self.puestas.insert(indice, (*valor, destino));
        Ok(())
    }

    fn quitar(&mut self, fw: &mut Firmware, indice: u32) -> Result<(), Fallo> {
        let e = Entrada::nueva(op::DELETE_FLOW_TABLE_ENTRY, 0x40)
            .campo((0x80, 8), TIPO_RECEPCION)
            .campo((0xa8, 24), self.id)
            .campo((0x100, 32), indice);
        fw.orden(e, 16)?;
        self.puestas.remove(&indice);
        Ok(())
    }

    /// Vacía la tabla y la destruye.
    pub fn destruir(mut self, fw: &mut Firmware) -> Result<(), Fallo> {
        self.dejar(fw, &BTreeMap::new())?;
        for g in &self.grupos {
            let e = Entrada::nueva(op::DESTROY_FLOW_GROUP, 0x40)
                .campo((0x80, 8), TIPO_RECEPCION)
                .campo((0xa8, 24), self.id)
                .campo((0xc0, 32), g.numero);
            fw.orden(e, 16)?;
        }
        let e = Entrada::nueva(op::DESTROY_FLOW_TABLE, 0x40).campo((0x80, 8), TIPO_RECEPCION).campo((0xa8, 24), self.id);
        fw.orden(e, 16)?;
        Ok(())
    }

    /// Deja la tabla con estas entradas y ninguna más. Primero agrega las que
    /// faltan y al final quita las que sobran, para no dejar huecos de más.
    pub fn dejar(&mut self, fw: &mut Firmware, deseadas: &BTreeMap<u32, (Valor, Destino)>) -> Result<(), Fallo> {
        for (&indice, (valor, destino)) in deseadas {
            match self.puestas.get(&indice) {
                Some((v, d)) if v == valor && d == destino => continue,
                Some(_) => self.quitar(fw, indice)?,
                None => {}
            }
            self.poner(fw, indice, valor, *destino)?;
        }
        let sobran: Vec<u32> = self.puestas.keys().copied().filter(|i| !deseadas.contains_key(i)).collect();
        for indice in sobran {
            self.quitar(fw, indice)?;
        }
        Ok(())
    }
}

/// Hace de la tabla la raíz de la recepción.
pub fn raiz(fw: &mut Firmware, tabla: u32) -> Result<(), Fallo> {
    let e = Entrada::nueva(op::SET_FLOW_TABLE_ROOT, 0x40).campo((0x80, 8), TIPO_RECEPCION).campo((0xa8, 24), tabla);
    fw.orden(e, 16)?;
    Ok(())
}

// Los campos de las cabeceras exteriores (`fte_match_set_lyr_2_4`).

pub fn con_destino(mut v: Valor, mac: &[u8; 6]) -> Valor {
    v[8..14].copy_from_slice(mac);
    v
}

pub fn con_etiqueta(mut v: Valor, hay: bool) -> Valor {
    campos::poner(&mut v, (0x90, 1), u32::from(hay));
    v
}

pub fn con_vid(mut v: Valor, vid: u16) -> Valor {
    campos::poner(&mut v, (0x74, 12), u32::from(vid));
    v
}

pub fn con_tipo(mut v: Valor, ethertype: u16) -> Valor {
    v[6..8].copy_from_slice(&ethertype.to_be_bytes());
    v
}

pub fn con_protocolo(mut v: Valor, protocolo: u8) -> Valor {
    campos::poner(&mut v, (0x80, 8), u32::from(protocolo));
    v
}

pub const NADA: Valor = [0; CABECERAS];
