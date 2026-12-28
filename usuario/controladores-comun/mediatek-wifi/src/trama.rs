//! La cabecera 802.11 (IEEE 802.11-2020, 9.2): lo que un controlador necesita
//! mirar para armar el descriptor de envío y entregar lo recibido.

use alloc::vec::Vec;

use controlador::familias::wifi::Mac;

use crate::bytes;

pub const GESTION: u8 = 0;
pub const CONTROL: u8 = 1;
pub const DATOS: u8 = 2;

/// Subtipos de gestión.
pub mod gestion {
    pub const ASOCIAR: u8 = 0;
    pub const REASOCIAR: u8 = 2;
    pub const SONDA: u8 = 4;
    pub const RESPUESTA_SONDA: u8 = 5;
    pub const BALIZA: u8 = 8;
    pub const DESASOCIAR: u8 = 10;
    pub const AUTENTICAR: u8 = 11;
    pub const DESAUTENTICAR: u8 = 12;
    pub const ACCION: u8 = 13;
}

pub const PROTEGIDA: u16 = 1 << 14;

pub fn es_grupo(m: &Mac) -> bool {
    m[0] & 1 != 0
}

#[derive(Clone, Copy)]
pub struct Cabecera<'a> {
    d: &'a [u8],
}

impl<'a> Cabecera<'a> {
    /// La de una trama que al menos tiene control, duración y la primera dirección.
    pub fn de(d: &'a [u8]) -> Option<Cabecera<'a>> {
        (d.len() >= 10).then_some(Cabecera { d })
    }

    pub fn fc(&self) -> u16 {
        bytes::le16(self.d, 0).unwrap_or(0)
    }

    pub fn tipo(&self) -> u8 {
        ((self.fc() >> 2) & 3) as u8
    }

    pub fn subtipo(&self) -> u8 {
        ((self.fc() >> 4) & 15) as u8
    }

    pub fn es_gestion(&self) -> bool {
        self.tipo() == GESTION
    }

    pub fn es_datos(&self) -> bool {
        self.tipo() == DATOS
    }

    pub fn a_ds(&self) -> bool {
        self.fc() & (1 << 8) != 0
    }

    pub fn de_ds(&self) -> bool {
        self.fc() & (1 << 9) != 0
    }

    pub fn mas_fragmentos(&self) -> bool {
        self.fc() & (1 << 10) != 0
    }

    pub fn protegida(&self) -> bool {
        self.fc() & PROTEGIDA != 0
    }

    pub fn direccion1(&self) -> Mac {
        bytes::mac_en(self.d, 4).unwrap_or([0; 6])
    }

    pub fn direccion2(&self) -> Mac {
        bytes::mac_en(self.d, 10).unwrap_or([0; 6])
    }

    pub fn direccion3(&self) -> Mac {
        bytes::mac_en(self.d, 16).unwrap_or([0; 6])
    }

    /// El campo de secuencia entero (número y fragmento).
    pub fn secuencia(&self) -> u16 {
        bytes::le16(self.d, 22).unwrap_or(0)
    }

    pub fn fragmento(&self) -> u8 {
        (self.secuencia() & 15) as u8
    }

    pub fn con_qos(&self) -> bool {
        self.es_datos() && self.subtipo() & 8 != 0
    }

    /// El TID de una trama de datos con QoS.
    pub fn tid(&self) -> Option<u8> {
        if !self.con_qos() {
            return None;
        }
        let o = if self.a_ds() && self.de_ds() { 30 } else { 24 };
        bytes::byte(self.d, o).map(|v| v & 15)
    }

    /// Cuánto mide la cabecera, según su tipo y sus banderas.
    pub fn largo(&self) -> usize {
        match self.tipo() {
            CONTROL => {
                // CTS y ACK solo llevan la dirección del que los recibe.
                if matches!(self.subtipo(), 12 | 13) { 10 } else { 16 }
            }
            DATOS => {
                let mut n = 24;
                if self.a_ds() && self.de_ds() {
                    n += 6;
                }
                if self.con_qos() {
                    n += 2;
                    if self.fc() & (1 << 15) != 0 {
                        n += 4;
                    }
                }
                n
            }
            _ => {
                if self.fc() & (1 << 15) != 0 { 28 } else { 24 }
            }
        }
    }

    /// Una acción de la categoría de acuse por bloques que pide agregar
    /// (`ADDBA Request`): devuelve su TID.
    pub fn pide_agregar(&self) -> Option<u8> {
        if !self.es_gestion() || self.subtipo() != gestion::ACCION {
            return None;
        }
        let n = self.largo();
        let (categoria, accion) = (bytes::byte(self.d, n)?, bytes::byte(self.d, n + 1)?);
        if categoria != 3 || accion != 0 {
            return None;
        }
        Some(((bytes::le16(self.d, n + 3)? >> 2) & 15) as u8)
    }
}

/// La trama con las direcciones de un enlace en lugar de las de los MLD: el
/// receptor, el emisor y la tercera, si era la de alguno de los dos.
pub fn al_enlace(datos: &[u8], propia: ([u8; 6], [u8; 6]), otra: ([u8; 6], [u8; 6])) -> Vec<u8> {
    let mut copia = datos.to_vec();
    let ((propio_mld, propio), (su_mld, suyo)) = (propia, otra);
    for (desde, de, a) in [(4, su_mld, suyo), (10, propio_mld, propio), (16, su_mld, suyo), (16, propio_mld, propio)] {
        if let Some(x) = copia.get_mut(desde..desde + 6)
            && *x == de
        {
            x.copy_from_slice(&a);
        }
    }
    copia
}
