//! La capa HCI del lado del equipo: la cola de órdenes (una a la vez) y el
//! control de flujo de los datos ACL e ISO con los créditos del controlador
//! Bluetooth.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec::Vec;

use controlador::familias::bluetooth::{PaqueteHci, TipoHci};

use crate::datos::juntar;

/// Lo que se espera la respuesta de una orden.
const PLAZO_ORDEN_NS: i64 = 6_000_000_000;
/// Paquetes en espera por enlace: quien los produce tiene que frenar antes.
const MAX_EN_COLA: usize = 512;

/// Códigos de las órdenes (grupo en los 6 bits altos).
pub mod orden {
    pub const INQUIRY: u16 = 0x0401;
    pub const INQUIRY_CANCEL: u16 = 0x0402;
    pub const CREATE_CONNECTION: u16 = 0x0405;
    pub const DISCONNECT: u16 = 0x0406;
    pub const CREATE_CONNECTION_CANCEL: u16 = 0x0408;
    pub const ACCEPT_CONNECTION: u16 = 0x0409;
    pub const REJECT_CONNECTION: u16 = 0x040a;
    pub const LINK_KEY_REPLY: u16 = 0x040b;
    pub const LINK_KEY_NEG_REPLY: u16 = 0x040c;
    pub const PIN_CODE_REPLY: u16 = 0x040d;
    pub const PIN_CODE_NEG_REPLY: u16 = 0x040e;
    pub const AUTHENTICATION_REQUESTED: u16 = 0x0411;
    pub const SET_CONNECTION_ENCRYPTION: u16 = 0x0413;
    pub const REMOTE_NAME_REQUEST: u16 = 0x0419;
    pub const SETUP_SYNCHRONOUS: u16 = 0x0428;
    pub const ACCEPT_SYNCHRONOUS: u16 = 0x0429;
    pub const REJECT_SYNCHRONOUS: u16 = 0x042a;
    pub const IO_CAPABILITY_REPLY: u16 = 0x042b;
    pub const USER_CONFIRM_REPLY: u16 = 0x042c;
    pub const USER_CONFIRM_NEG_REPLY: u16 = 0x042d;
    pub const USER_PASSKEY_REPLY: u16 = 0x042e;
    pub const USER_PASSKEY_NEG_REPLY: u16 = 0x042f;
    pub const OOB_DATA_NEG_REPLY: u16 = 0x0433;
    pub const IO_CAPABILITY_NEG_REPLY: u16 = 0x0434;
    pub const WRITE_DEFAULT_LINK_POLICY: u16 = 0x080f;
    pub const SET_EVENT_MASK: u16 = 0x0c01;
    pub const RESET: u16 = 0x0c03;
    pub const WRITE_LOCAL_NAME: u16 = 0x0c13;
    pub const WRITE_SCAN_ENABLE: u16 = 0x0c1a;
    pub const WRITE_CLASS_OF_DEVICE: u16 = 0x0c24;
    pub const WRITE_VOICE_SETTING: u16 = 0x0c26;
    pub const WRITE_INQUIRY_MODE: u16 = 0x0c45;
    pub const WRITE_EIR: u16 = 0x0c52;
    pub const WRITE_SIMPLE_PAIRING: u16 = 0x0c56;
    pub const WRITE_LE_HOST_SUPPORT: u16 = 0x0c6d;
    pub const WRITE_SECURE_CONNECTIONS: u16 = 0x0c7a;
    pub const READ_LOCAL_VERSION: u16 = 0x1001;
    pub const READ_LOCAL_COMMANDS: u16 = 0x1002;
    pub const READ_LOCAL_FEATURES: u16 = 0x1003;
    pub const READ_BUFFER_SIZE: u16 = 0x1005;
    pub const READ_BD_ADDR: u16 = 0x1009;
    pub const READ_ENCRYPTION_KEY_SIZE: u16 = 0x1408;
    pub const LE_SET_EVENT_MASK: u16 = 0x2001;
    pub const LE_READ_BUFFER_SIZE: u16 = 0x2002;
    pub const LE_READ_LOCAL_FEATURES: u16 = 0x2003;
    pub const LE_SET_RANDOM_ADDRESS: u16 = 0x2005;
    pub const LE_SET_ADV_PARAMETERS: u16 = 0x2006;
    pub const LE_SET_ADV_DATA: u16 = 0x2008;
    pub const LE_SET_SCAN_RSP_DATA: u16 = 0x2009;
    pub const LE_SET_ADV_ENABLE: u16 = 0x200a;
    pub const LE_SET_SCAN_PARAMETERS: u16 = 0x200b;
    pub const LE_SET_SCAN_ENABLE: u16 = 0x200c;
    pub const LE_CREATE_CONNECTION: u16 = 0x200d;
    pub const LE_CREATE_CONNECTION_CANCEL: u16 = 0x200e;
    pub const LE_CLEAR_ACCEPT_LIST: u16 = 0x2010;
    pub const LE_ADD_ACCEPT_LIST: u16 = 0x2011;
    pub const LE_ADD_RESOLVING_LIST: u16 = 0x2027;
    pub const LE_CLEAR_RESOLVING_LIST: u16 = 0x2029;
    pub const LE_SET_ADDRESS_RESOLUTION: u16 = 0x202d;
    pub const LE_SET_PRIVACY_MODE: u16 = 0x204e;
    pub const LE_CONNECTION_UPDATE: u16 = 0x2013;
    pub const LE_START_ENCRYPTION: u16 = 0x2019;
    pub const LE_LTK_REPLY: u16 = 0x201a;
    pub const LE_LTK_NEG_REPLY: u16 = 0x201b;
    pub const LE_CONN_PARAM_REPLY: u16 = 0x2020;
    pub const LE_SET_DATA_LENGTH: u16 = 0x2022;
    pub const LE_WRITE_DEFAULT_DATA_LENGTH: u16 = 0x2024;
    pub const LE_SET_DEFAULT_PHY: u16 = 0x2031;
    pub const LE_SET_EXT_ADV_PARAMETERS: u16 = 0x2036;
    pub const LE_SET_EXT_ADV_DATA: u16 = 0x2037;
    pub const LE_SET_EXT_ADV_ENABLE: u16 = 0x2039;
    pub const LE_SET_EXT_SCAN_PARAMETERS: u16 = 0x2041;
    pub const LE_SET_EXT_SCAN_ENABLE: u16 = 0x2042;
    pub const LE_EXT_CREATE_CONNECTION: u16 = 0x2043;
    pub const LE_READ_BUFFER_SIZE_V2: u16 = 0x2060;
    pub const LE_SET_CIG_PARAMETERS: u16 = 0x2062;
    pub const LE_CREATE_CIS: u16 = 0x2064;
    pub const LE_REMOVE_CIG: u16 = 0x2065;
    pub const LE_ACCEPT_CIS: u16 = 0x2066;
    pub const LE_REJECT_CIS: u16 = 0x2067;
    pub const LE_CREATE_BIG: u16 = 0x2068;
    pub const LE_TERMINATE_BIG: u16 = 0x206a;
    pub const LE_SETUP_ISO_PATH: u16 = 0x206e;
    pub const LE_SET_HOST_FEATURE: u16 = 0x2074;
}

/// Códigos de los eventos, y los subeventos de `LE_META`.
pub mod evento {
    pub const INQUIRY_COMPLETE: u8 = 0x01;
    pub const INQUIRY_RESULT: u8 = 0x02;
    pub const CONNECTION_COMPLETE: u8 = 0x03;
    pub const CONNECTION_REQUEST: u8 = 0x04;
    pub const DISCONNECTION_COMPLETE: u8 = 0x05;
    pub const AUTHENTICATION_COMPLETE: u8 = 0x06;
    pub const REMOTE_NAME_COMPLETE: u8 = 0x07;
    pub const ENCRYPTION_CHANGE: u8 = 0x08;
    pub const COMMAND_COMPLETE: u8 = 0x0e;
    pub const COMMAND_STATUS: u8 = 0x0f;
    pub const HARDWARE_ERROR: u8 = 0x10;
    pub const NUMBER_OF_COMPLETED_PACKETS: u8 = 0x13;
    pub const PIN_CODE_REQUEST: u8 = 0x16;
    pub const LINK_KEY_REQUEST: u8 = 0x17;
    pub const LINK_KEY_NOTIFICATION: u8 = 0x18;
    pub const INQUIRY_RESULT_RSSI: u8 = 0x22;
    pub const SYNCHRONOUS_COMPLETE: u8 = 0x2c;
    pub const EXTENDED_INQUIRY_RESULT: u8 = 0x2f;
    pub const KEY_REFRESH_COMPLETE: u8 = 0x30;
    pub const IO_CAPABILITY_REQUEST: u8 = 0x31;
    pub const IO_CAPABILITY_RESPONSE: u8 = 0x32;
    pub const USER_CONFIRMATION_REQUEST: u8 = 0x33;
    pub const USER_PASSKEY_REQUEST: u8 = 0x34;
    pub const REMOTE_OOB_REQUEST: u8 = 0x35;
    pub const SIMPLE_PAIRING_COMPLETE: u8 = 0x36;
    pub const USER_PASSKEY_NOTIFICATION: u8 = 0x3b;
    pub const LE_META: u8 = 0x3e;

    pub mod le {
        pub const CONNECTION_COMPLETE: u8 = 0x01;
        pub const ADVERTISING_REPORT: u8 = 0x02;
        pub const CONNECTION_UPDATE_COMPLETE: u8 = 0x03;
        pub const LTK_REQUEST: u8 = 0x05;
        pub const CONNECTION_PARAMETER_REQUEST: u8 = 0x06;
        pub const DATA_LENGTH_CHANGE: u8 = 0x07;
        pub const ENHANCED_CONNECTION_COMPLETE: u8 = 0x0a;
        pub const PHY_UPDATE_COMPLETE: u8 = 0x0c;
        pub const EXTENDED_ADVERTISING_REPORT: u8 = 0x0d;
        pub const ADVERTISING_SET_TERMINATED: u8 = 0x12;
        pub const CIS_ESTABLISHED: u8 = 0x19;
        pub const CIS_REQUEST: u8 = 0x1a;
        pub const CREATE_BIG_COMPLETE: u8 = 0x1b;
    }
}

/// El nombre de un código de error HCI (volumen 1, parte F).
pub fn texto_error(codigo: u8) -> &'static str {
    match codigo {
        0x01 => "orden desconocida",
        0x02 => "conexión desconocida",
        0x03 => "fallo del hardware",
        0x04 => "el otro no contestó a la llamada",
        0x05 => "fallo de autenticación",
        0x06 => "falta el PIN o la clave",
        0x07 => "sin memoria en el controlador Bluetooth",
        0x08 => "se perdió la conexión",
        0x09 => "demasiadas conexiones",
        0x0b => "la conexión ya existe",
        0x0c => "orden no permitida ahora",
        0x0d => "rechazada por falta de recursos",
        0x0e => "rechazada por seguridad",
        0x0f => "dirección no aceptada",
        0x10 => "plazo de aceptación vencido",
        0x11 => "función o valor no soportado",
        0x12 => "parámetros inválidos",
        0x13 => "el otro cerró la conexión",
        0x14 => "el otro cerró por falta de recursos",
        0x15 => "el otro se apagó",
        0x16 => "conexión cerrada por el equipo",
        0x17 => "intentos repetidos",
        0x18 => "emparejamiento no permitido",
        0x1a => "función remota no soportada",
        0x1f => "error sin especificar",
        0x22 => "plazo de respuesta LMP o LL vencido",
        0x28 => "instante pasado",
        0x2f => "seguridad insuficiente",
        0x3a => "controlador Bluetooth ocupado",
        0x3b => "parámetros de conexión inaceptables",
        0x3c => "plazo de anuncio dirigido vencido",
        0x3d => "MIC incorrecto",
        0x3e => "no se pudo establecer la conexión",
        _ => "error HCI",
    }
}

/// De qué búfer del controlador Bluetooth sale un dato.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Clase {
    Bredr,
    Le,
    Iso,
}

#[derive(Default, Clone, Copy)]
struct Bufer {
    largo: usize,
    libres: usize,
    total: usize,
}

struct Flujo {
    clase: Clase,
    en_vuelo: usize,
    cola: VecDeque<PaqueteHci>,
}

#[derive(Default)]
pub struct Hci {
    ordenes: VecDeque<(u16, Vec<u8>)>,
    pendiente: Option<(u16, i64)>,
    salida: VecDeque<PaqueteHci>,
    acl: Bufer,
    le: Bufer,
    iso: Bufer,
    enlaces: BTreeMap<u16, Flujo>,
    /// Por dónde sigue el turno entre enlaces.
    turno: u16,
}

impl Hci {
    pub fn olvidar_todo(&mut self) {
        *self = Hci::default();
    }

    /// Encola una orden.
    pub fn mandar(&mut self, codigo: u16, parametros: &[u8]) {
        let largo = parametros.len().min(255);
        let datos = juntar(&[&codigo.to_le_bytes(), &[largo as u8], &parametros[..largo]]);
        self.ordenes.push_back((codigo, datos));
    }

    /// Una orden ya armada (las de fabricante).
    pub fn mandar_armada(&mut self, datos: Vec<u8>) {
        if let Some(c) = datos.get(..2) {
            let codigo = u16::from_le_bytes([c[0], c[1]]);
            self.ordenes.push_back((codigo, datos));
        }
    }

    /// Llegó `Command_Complete` o `Command_Status` de `codigo`.
    pub fn contestada(&mut self, codigo: u16) {
        if self.pendiente.is_some_and(|(c, _)| c == codigo) {
            self.pendiente = None;
        }
    }

    /// La orden que no contestó a tiempo.
    pub fn vencida(&mut self, ahora: i64) -> Option<u16> {
        let (codigo, plazo) = self.pendiente?;
        (ahora >= plazo).then(|| {
            self.pendiente = None;
            codigo
        })
    }

    pub fn plazo(&self) -> Option<i64> {
        self.pendiente.map(|(_, p)| p)
    }

    pub fn fijar_bufer(&mut self, clase: Clase, largo: u16, total: u16) {
        let b = Bufer { largo: usize::from(largo), libres: usize::from(total), total: usize::from(total) };
        match clase {
            Clase::Bredr => self.acl = b,
            Clase::Le => self.le = b,
            Clase::Iso => self.iso = b,
        }
    }

    /// El siguiente paquete que hay que mandar al chip.
    pub fn salida(&mut self, ahora: i64) -> Option<PaqueteHci> {
        if self.pendiente.is_none()
            && let Some((codigo, datos)) = self.ordenes.pop_front()
        {
            self.pendiente = Some((codigo, ahora.saturating_add(PLAZO_ORDEN_NS)));
            return Some(PaqueteHci { tipo: TipoHci::Orden, datos });
        }
        if let Some(p) = self.salida.pop_front() {
            return Some(p);
        }
        self.repartir();
        self.salida.pop_front()
    }

    /// El transporte no tuvo lugar: el paquete vuelve a ir primero.
    pub fn devolver(&mut self, p: PaqueteHci) {
        if p.tipo == TipoHci::Orden {
            if let Some(c) = p.datos.get(..2) {
                let codigo = u16::from_le_bytes([c[0], c[1]]);
                self.pendiente = None;
                self.ordenes.push_front((codigo, p.datos));
            }
        } else {
            self.salida.push_front(p);
        }
    }

    /// Pone en la salida un fragmento por enlace mientras haya créditos.
    fn repartir(&mut self) {
        let ids: Vec<u16> = self.enlaces.range(self.turno..).chain(self.enlaces.range(..self.turno)).map(|(&h, _)| h).collect();
        for h in ids {
            let le_propio = self.le.total != 0;
            let Some(f) = self.enlaces.get_mut(&h) else { continue };
            let bufer = match f.clase {
                Clase::Le if le_propio => &mut self.le,
                Clase::Iso => &mut self.iso,
                _ => &mut self.acl,
            };
            if bufer.libres == 0 {
                continue;
            }
            let Some(p) = f.cola.pop_front() else { continue };
            bufer.libres -= 1;
            f.en_vuelo = f.en_vuelo.saturating_add(1);
            self.salida.push_back(p);
            self.turno = h.wrapping_add(1);
        }
    }

    pub fn abrir_enlace(&mut self, enlace: u16, clase: Clase) {
        self.enlaces.insert(enlace, Flujo { clase, en_vuelo: 0, cola: VecDeque::new() });
    }

    /// Un enlace cerrado devuelve sus créditos.
    pub fn cerrar_enlace(&mut self, enlace: u16) {
        if let Some(f) = self.enlaces.remove(&enlace) {
            let le_propio = self.le.total != 0;
            let bufer = match f.clase {
                Clase::Le if le_propio => &mut self.le,
                Clase::Iso => &mut self.iso,
                _ => &mut self.acl,
            };
            bufer.libres = bufer.libres.saturating_add(f.en_vuelo).min(bufer.total);
        }
        self.salida.retain(|p| {
            p.tipo == TipoHci::Orden
                || p.datos.get(..2).is_none_or(|c| u16::from_le_bytes([c[0], c[1]]) & 0x0fff != enlace)
        });
    }

    /// `Number_Of_Completed_Packets`.
    pub fn completados(&mut self, enlace: u16, cuantos: u16) {
        let le_propio = self.le.total != 0;
        let Some(f) = self.enlaces.get_mut(&enlace) else { return };
        let n = usize::from(cuantos).min(f.en_vuelo);
        f.en_vuelo -= n;
        let bufer = match f.clase {
            Clase::Le if le_propio => &mut self.le,
            Clase::Iso => &mut self.iso,
            _ => &mut self.acl,
        };
        bufer.libres = bufer.libres.saturating_add(n).min(bufer.total);
    }

    /// Cuántos fragmentos esperan en la cola de un enlace.
    pub fn en_cola(&self, enlace: u16) -> usize {
        self.enlaces.get(&enlace).map_or(0, |f| f.cola.len())
    }

    /// Parte un PDU de L2CAP en los paquetes ACL que admite el chip. `inicio` es
    /// la marca del primero (0, sin vaciado automático; 2, con él).
    pub fn enviar_acl(&mut self, enlace: u16, pdu: &[u8], inicio: u16) -> bool {
        let le_propio = self.le.total != 0;
        let Some(f) = self.enlaces.get_mut(&enlace) else { return false };
        let largo = match f.clase {
            Clase::Le if le_propio => self.le.largo,
            _ => self.acl.largo,
        }
        .clamp(27, 0xffff);
        if f.cola.len() >= MAX_EN_COLA {
            return false;
        }
        for (i, trozo) in pdu.chunks(largo).enumerate() {
            let marca = if i == 0 { inicio } else { 1 };
            let cabeza = (enlace & 0x0fff) | (marca << 12);
            let datos = juntar(&[&cabeza.to_le_bytes(), &(trozo.len() as u16).to_le_bytes(), trozo]);
            f.cola.push_back(PaqueteHci { tipo: TipoHci::Acl, datos });
        }
        true
    }

    /// Manda una SDU isócrona con su número de secuencia.
    pub fn enviar_iso(&mut self, enlace: u16, secuencia: u16, sdu: &[u8]) -> bool {
        let largo = self.iso.largo;
        let Some(f) = self.enlaces.get_mut(&enlace) else { return false };
        if largo < 8 || sdu.len() > 0x0fff || f.cola.len() >= 32 {
            return false;
        }
        // La carga del primer trozo lleva delante el número y el largo.
        let carga = juntar(&[&secuencia.to_le_bytes(), &(sdu.len() as u16).to_le_bytes(), sdu]);
        let trozos = carga.len().div_ceil(largo);
        for (i, trozo) in carga.chunks(largo).enumerate() {
            let marca: u16 = match (i == 0, i + 1 == trozos) {
                (true, true) => 2,
                (true, false) => 0,
                (false, false) => 1,
                (false, true) => 3,
            };
            let cabeza = (enlace & 0x0fff) | (marca << 12);
            let datos = juntar(&[&cabeza.to_le_bytes(), &(trozo.len() as u16).to_le_bytes(), trozo]);
            f.cola.push_back(PaqueteHci { tipo: TipoHci::Iso, datos });
        }
        true
    }

    /// Voz: va directa, sin créditos.
    pub fn enviar_voz(&mut self, enlace: u16, muestras: &[u8]) {
        for trozo in muestras.chunks(240) {
            let datos = juntar(&[&(enlace & 0x0fff).to_le_bytes(), &[trozo.len() as u8], trozo]);
            self.salida.push_back(PaqueteHci { tipo: TipoHci::Sco, datos });
        }
    }
}
