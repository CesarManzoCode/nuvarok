//! La forma de los mensajes: cabecera de 16 bits y hasta siete objetos de 32.
//! Los extendidos llevan delante de sus datos otra cabecera de 16 bits.

use alloc::vec::Vec;

/// A quién va o de quién viene: al otro puerto o a las puntas del cable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sop {
    Sop,
    SopPrima,
    SopDoblePrima,
}

impl Sop {
    pub const fn indice(self) -> usize {
        match self {
            Sop::Sop => 0,
            Sop::SopPrima => 1,
            Sop::SopDoblePrima => 2,
        }
    }
}

/// Mensajes de control (sin objetos).
pub mod control {
    pub const GOOD_CRC: u8 = 1;
    pub const GOTO_MIN: u8 = 2;
    pub const ACCEPT: u8 = 3;
    pub const REJECT: u8 = 4;
    pub const PING: u8 = 5;
    pub const PS_RDY: u8 = 6;
    pub const GET_SOURCE_CAP: u8 = 7;
    pub const GET_SINK_CAP: u8 = 8;
    pub const DR_SWAP: u8 = 9;
    pub const PR_SWAP: u8 = 10;
    pub const VCONN_SWAP: u8 = 11;
    pub const WAIT: u8 = 12;
    pub const SOFT_RESET: u8 = 13;
    pub const DATA_RESET: u8 = 14;
    pub const DATA_RESET_COMPLETE: u8 = 15;
    pub const NOT_SUPPORTED: u8 = 16;
    pub const GET_SOURCE_CAP_EXTENDED: u8 = 17;
    pub const GET_STATUS: u8 = 18;
    pub const FR_SWAP: u8 = 19;
    pub const GET_PPS_STATUS: u8 = 20;
    pub const GET_COUNTRY_CODES: u8 = 21;
    pub const GET_SINK_CAP_EXTENDED: u8 = 22;
    pub const GET_SOURCE_INFO: u8 = 23;
    pub const GET_REVISION: u8 = 24;
}

/// Mensajes de datos.
pub mod datos {
    pub const SOURCE_CAPABILITIES: u8 = 1;
    pub const REQUEST: u8 = 2;
    pub const BIST: u8 = 3;
    pub const SINK_CAPABILITIES: u8 = 4;
    pub const BATTERY_STATUS: u8 = 5;
    pub const ALERT: u8 = 6;
    pub const GET_COUNTRY_INFO: u8 = 7;
    pub const ENTER_USB: u8 = 8;
    pub const EPR_REQUEST: u8 = 9;
    pub const EPR_MODE: u8 = 10;
    pub const SOURCE_INFO: u8 = 11;
    pub const REVISION: u8 = 12;
    pub const VENDOR_DEFINED: u8 = 15;
}

/// Mensajes extendidos.
pub mod extendido {
    pub const SOURCE_CAPABILITIES_EXTENDED: u8 = 1;
    pub const STATUS: u8 = 2;
    pub const GET_BATTERY_CAP: u8 = 3;
    pub const GET_BATTERY_STATUS: u8 = 4;
    pub const BATTERY_CAPABILITIES: u8 = 5;
    pub const GET_MANUFACTURER_INFO: u8 = 6;
    pub const MANUFACTURER_INFO: u8 = 7;
    pub const SECURITY_REQUEST: u8 = 8;
    pub const PPS_STATUS: u8 = 12;
    pub const SINK_CAPABILITIES_EXTENDED: u8 = 15;
    pub const EXTENDED_CONTROL: u8 = 16;
    pub const EPR_SOURCE_CAPABILITIES: u8 = 17;
    pub const EPR_SINK_CAPABILITIES: u8 = 18;
}

/// Lo que lleva `Extended_Control`.
pub mod control_extendido {
    pub const EPR_GET_SOURCE_CAP: u8 = 1;
    pub const EPR_GET_SINK_CAP: u8 = 2;
    pub const EPR_KEEP_ALIVE: u8 = 3;
    pub const EPR_KEEP_ALIVE_ACK: u8 = 4;
}

/// Acciones de `EPR_Mode`.
pub mod modo_epr {
    pub const ENTRAR: u8 = 1;
    pub const ENTRADA_RECONOCIDA: u8 = 2;
    pub const ENTRADA_LOGRADA: u8 = 3;
    pub const ENTRADA_FALLIDA: u8 = 4;
    pub const SALIR: u8 = 5;
}

/// Bytes de datos de un trozo de un mensaje extendido.
pub const TROZO: usize = 26;
/// Largo máximo de un mensaje extendido que se junta aquí.
pub const MAXIMO_EXTENDIDO: usize = 260;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cabecera(pub u16);

impl Cabecera {
    /// `energia`: en SOP, «es la fuente»; en SOP′ y SOP″, «lo manda el cable».
    pub const fn nueva(tipo: u8, objetos: usize, id: u8, energia: bool, datos: bool, revision: u8, extendido: bool) -> Cabecera {
        Cabecera(
            (tipo as u16 & 0x1f)
                | (datos as u16) << 5
                | (revision as u16 & 3) << 6
                | (energia as u16) << 8
                | (id as u16 & 7) << 9
                | (objetos as u16 & 7) << 12
                | (extendido as u16) << 15,
        )
    }
    pub const fn tipo(self) -> u8 {
        (self.0 & 0x1f) as u8
    }
    /// El que manda es DFP.
    pub const fn datos(self) -> bool {
        self.0 & (1 << 5) != 0
    }
    /// 0 = 1.0, 1 = 2.0, 2 = 3.x.
    pub const fn revision(self) -> u8 {
        ((self.0 >> 6) & 3) as u8
    }
    pub const fn energia(self) -> bool {
        self.0 & (1 << 8) != 0
    }
    pub const fn id(self) -> u8 {
        ((self.0 >> 9) & 7) as u8
    }
    pub const fn cuantos(self) -> usize {
        ((self.0 >> 12) & 7) as usize
    }
    pub const fn extendido(self) -> bool {
        self.0 & (1 << 15) != 0
    }
}

/// Cabecera de un mensaje extendido.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CabeceraExtendida(pub u16);

impl CabeceraExtendida {
    pub const fn nueva(largo: usize, trozo: u8, pide: bool) -> CabeceraExtendida {
        CabeceraExtendida((largo as u16 & 0x1ff) | (pide as u16) << 10 | (trozo as u16 & 0xf) << 11 | 1 << 15)
    }
    pub const fn largo(self) -> usize {
        (self.0 & 0x1ff) as usize
    }
    pub const fn pide_trozo(self) -> bool {
        self.0 & (1 << 10) != 0
    }
    pub const fn trozo(self) -> u8 {
        ((self.0 >> 11) & 0xf) as u8
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mensaje {
    pub sop: Sop,
    pub cabecera: Cabecera,
    pub objetos: Vec<u32>,
}

impl Mensaje {
    /// `bytes`: la cabecera y los objetos, sin CRC. `None` si no cuadran.
    pub fn de_bytes(sop: Sop, bytes: &[u8]) -> Option<Mensaje> {
        let cabecera = Cabecera(u16::from_le_bytes([*bytes.first()?, *bytes.get(1)?]));
        let resto = bytes.get(2..2 + 4 * cabecera.cuantos())?;
        let objetos = resto.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
        Some(Mensaje { sop, cabecera, objetos })
    }

    pub fn a_bytes(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(2 + 4 * self.objetos.len());
        b.extend_from_slice(&self.cabecera.0.to_le_bytes());
        for o in &self.objetos {
            b.extend_from_slice(&o.to_le_bytes());
        }
        b
    }

    pub fn es_control(&self, tipo: u8) -> bool {
        !self.cabecera.extendido() && self.cabecera.cuantos() == 0 && self.cabecera.tipo() == tipo
    }

    /// La cabecera extendida y los bytes que trae este trozo.
    pub fn trozo(&self) -> Option<(CabeceraExtendida, Vec<u8>)> {
        if !self.cabecera.extendido() {
            return None;
        }
        let mut todos = Vec::with_capacity(4 * self.objetos.len());
        for o in &self.objetos {
            todos.extend_from_slice(&o.to_le_bytes());
        }
        let ext = CabeceraExtendida(u16::from_le_bytes([*todos.first()?, *todos.get(1)?]));
        let datos = todos.get(2..)?.to_vec();
        Some((ext, datos))
    }
}

/// Los objetos de un trozo extendido: su cabecera, sus datos y relleno a 4.
pub fn objetos_extendidos(ext: CabeceraExtendida, datos: &[u8]) -> Vec<u32> {
    let mut b = Vec::with_capacity(2 + datos.len() + 3);
    b.extend_from_slice(&ext.0.to_le_bytes());
    b.extend_from_slice(&datos[..datos.len().min(TROZO)]);
    while b.len() % 4 != 0 {
        b.push(0);
    }
    b.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
}
