//! Lo que se dice de un módem, sea cual sea el protocolo.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

/// Qué clase de fallo fue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clase {
    /// El módem o este código no saben hacerlo.
    NoSoportado,
    /// No contestó a tiempo.
    Plazo,
    /// Contestó algo que no tiene sentido.
    Formato,
    /// Rechazó la orden.
    Rechazado,
    /// Falta el PIN o el PUK.
    Pin,
    /// El módem ya no está.
    Ausente,
    Argumento,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ErrorModem {
    pub clase: Clase,
    pub texto: String,
}

impl ErrorModem {
    pub fn nuevo(clase: Clase, texto: impl Into<String>) -> ErrorModem {
        ErrorModem { clase, texto: texto.into() }
    }

    pub fn formato(texto: impl Into<String>) -> ErrorModem {
        ErrorModem::nuevo(Clase::Formato, texto)
    }

    pub fn rechazado(texto: impl Into<String>) -> ErrorModem {
        ErrorModem::nuevo(Clase::Rechazado, texto)
    }

    pub fn plazo(que: &str) -> ErrorModem {
        ErrorModem::nuevo(Clase::Plazo, format!("{}: el módem no contestó a tiempo", que))
    }

    pub fn no_soportado(que: &str) -> ErrorModem {
        ErrorModem::nuevo(Clase::NoSoportado, format!("{}: no está soportado", que))
    }

    pub fn en(mut self, donde: &str) -> ErrorModem {
        self.texto = format!("{}: {}", donde, self.texto);
        self
    }
}

impl fmt::Display for ErrorModem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.texto)
    }
}

pub type R<T> = Result<T, ErrorModem>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum EstadoSim {
    #[default]
    Desconocido,
    Ausente,
    Mala,
    /// Con los intentos que quedan, si se saben.
    PinRequerido(Option<u8>),
    PukRequerido(Option<u8>),
    /// Bloqueada de otra forma (por operador, por aparato…).
    Bloqueada(String),
    /// eUICC sin ningún perfil habilitado.
    SinPerfil,
    Lista,
}

impl EstadoSim {
    pub fn texto(&self) -> String {
        let quedan = |n: &Option<u8>| n.map(|n| format!(" (quedan {} intentos)", n)).unwrap_or_default();
        match self {
            EstadoSim::Desconocido => String::from("desconocida"),
            EstadoSim::Ausente => String::from("sin SIM"),
            EstadoSim::Mala => String::from("la SIM no sirve"),
            EstadoSim::PinRequerido(n) => format!("pide el PIN{}", quedan(n)),
            EstadoSim::PukRequerido(n) => format!("pide el PUK{}", quedan(n)),
            EstadoSim::Bloqueada(m) => format!("bloqueada: {}", m),
            EstadoSim::SinPerfil => String::from("eSIM sin perfil habilitado"),
            EstadoSim::Lista => String::from("lista"),
        }
    }
}

/// Lo que se le pide a la SIM sobre su PIN.
#[derive(Clone, Debug)]
pub enum OpPin {
    Ingresar(String),
    Desbloquear { puk: String, nuevo: String },
    Cambiar { viejo: String, nuevo: String },
    /// Pedir o no el PIN al encender.
    Exigir { pin: String, exigir: bool },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Registro {
    #[default]
    Desconocido,
    SinRegistro,
    Buscando,
    Local,
    Itinerancia,
    Denegado,
}

impl Registro {
    pub fn registrado(self) -> bool {
        matches!(self, Registro::Local | Registro::Itinerancia)
    }

    pub fn texto(self) -> &'static str {
        match self {
            Registro::Desconocido => "desconocido",
            Registro::SinRegistro => "sin registro",
            Registro::Buscando => "buscando red",
            Registro::Local => "en la red propia",
            Registro::Itinerancia => "en itinerancia",
            Registro::Denegado => "registro denegado",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tecnologia {
    #[default]
    Ninguna,
    Gsm,
    Gprs,
    Edge,
    Umts,
    Hspa,
    Cdma,
    Lte,
    /// LTE con una portadora 5G (modo NSA).
    NrNoAutonomo,
    Nr,
}

impl Tecnologia {
    pub fn texto(self) -> &'static str {
        match self {
            Tecnologia::Ninguna => "-",
            Tecnologia::Gsm => "GSM",
            Tecnologia::Gprs => "GPRS",
            Tecnologia::Edge => "EDGE",
            Tecnologia::Umts => "UMTS",
            Tecnologia::Hspa => "HSPA",
            Tecnologia::Cdma => "CDMA",
            Tecnologia::Lte => "LTE",
            Tecnologia::NrNoAutonomo => "5G NSA",
            Tecnologia::Nr => "5G",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InfoRegistro {
    pub estado: Registro,
    /// MCC y MNC.
    pub operador: String,
    pub nombre: String,
    pub tecnologia: Tecnologia,
    /// La red dijo por qué (causa de 3GPP TS 24.008), 0 si nada.
    pub causa: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RedVisible {
    pub operador: String,
    pub nombre: String,
    pub actual: bool,
    pub prohibida: bool,
    pub tecnologia: Tecnologia,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Senal {
    pub rssi_dbm: Option<i32>,
    pub rsrp_dbm: Option<i32>,
    pub rsrq_db: Option<i32>,
    /// En décimas de dB.
    pub snr_db_x10: Option<i32>,
}

impl Senal {
    /// De 0 a 5, por RSRP si lo hay y si no por RSSI.
    pub fn barras(&self) -> u8 {
        let (v, cortes) = match (self.rsrp_dbm, self.rssi_dbm) {
            (Some(p), _) => (p, [-125, -115, -105, -95, -85]),
            (None, Some(s)) => (s, [-113, -105, -95, -85, -75]),
            _ => return 0,
        };
        cortes.iter().filter(|c| v >= **c).count() as u8
    }

    pub fn texto(&self) -> String {
        let mut t = format!("{}/5", self.barras());
        if let Some(v) = self.rssi_dbm {
            t += &format!(", RSSI {} dBm", v);
        }
        if let Some(v) = self.rsrp_dbm {
            t += &format!(", RSRP {} dBm", v);
        }
        if let Some(v) = self.rsrq_db {
            t += &format!(", RSRQ {} dB", v);
        }
        if let Some(v) = self.snr_db_x10 {
            t += &format!(", SNR {}{}.{} dB", if v < 0 { "-" } else { "" }, v.unsigned_abs() / 10, v.unsigned_abs() % 10);
        }
        t
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Identidad {
    pub fabricante: String,
    pub modelo: String,
    pub revision: String,
    pub imei: String,
    pub iccid: String,
    pub imsi: String,
    pub numero: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TipoIp {
    V4,
    V6,
    #[default]
    V4V6,
}

impl TipoIp {
    pub fn quiere_v4(self) -> bool {
        self != TipoIp::V6
    }

    pub fn quiere_v6(self) -> bool {
        self != TipoIp::V4
    }

    pub fn texto(self) -> &'static str {
        match self {
            TipoIp::V4 => "IPv4",
            TipoIp::V6 => "IPv6",
            TipoIp::V4V6 => "IPv4 e IPv6",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Autenticacion {
    #[default]
    Ninguna,
    Pap,
    Chap,
}

/// Con qué se pide una conexión de datos.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Apn {
    /// Vacío: el que la red o el módem tengan por omisión.
    pub nombre: String,
    pub usuario: String,
    pub clave: String,
    pub autenticacion: Autenticacion,
    pub tipo: TipoIp,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConfigIp4 {
    pub direccion: [u8; 4],
    pub prefijo: u8,
    pub puerta: [u8; 4],
    pub dns: Vec<[u8; 4]>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConfigIp6 {
    pub direccion: [u8; 16],
    pub prefijo: u8,
    pub puerta: [u8; 16],
    pub dns: Vec<[u8; 16]>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConfigIp {
    pub v4: Option<ConfigIp4>,
    pub v6: Option<ConfigIp6>,
    pub mtu: Option<u16>,
}

impl ConfigIp {
    pub fn texto(&self) -> String {
        let mut t = String::new();
        if let Some(c) = &self.v4 {
            t += &format!(
                "IPv4 {}.{}.{}.{}/{}",
                c.direccion[0], c.direccion[1], c.direccion[2], c.direccion[3], c.prefijo
            );
        }
        if let Some(c) = &self.v6 {
            if !t.is_empty() {
                t += ", ";
            }
            t += "IPv6 ";
            for p in c.direccion.chunks_exact(2) {
                t += &format!("{:x}:", u16::from_be_bytes([p[0], p[1]]));
            }
            t.pop();
            t += &format!("/{}", c.prefijo);
        }
        if let Some(m) = self.mtu {
            t += &format!(", MTU {}", m);
        }
        t
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Trafico {
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    pub rx_paquetes: u64,
    pub tx_paquetes: u64,
}

/// Qué tecnologías y bandas se le permiten al módem. Vacío = no cambiarlo.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Preferencia {
    pub tecnologias: Vec<Tecnologia>,
    pub bandas_lte: Vec<u16>,
    pub bandas_nr: Vec<u16>,
}

/// Un SMS guardado en el módem, sin decodificar.
#[derive(Clone, Debug)]
pub struct SmsGuardado {
    pub indice: u32,
    pub leido: bool,
    /// La PDU de TS 27.005: dirección del centro de servicio y la TPDU.
    pub pdu: Vec<u8>,
}

/// Algo que el módem avisó solo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Evento {
    Sim,
    Registro,
    Senal(Senal),
    Radio,
    /// La sesión de datos se cayó.
    Desconectado(u8),
    /// Cambió la configuración IP de una sesión.
    Configuracion(u8),
    SmsNuevo,
}

/// Cómo viajan los datos por el aparato, cuando el protocolo lo tiene que acordar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FormatoDatos {
    /// Versión de QMAP: 0 sin multiplexar, 1 o 5.
    pub qmap: u8,
    /// Lo más que puede juntar el módem en una transferencia hacia el equipo.
    pub max_descarga: u32,
    pub max_datagramas: u32,
    /// Tipo de enlace de QMI (2 USB, 3 PCIe) y su número de interfaz.
    pub enlace: u32,
    pub interfaz: u32,
    /// Lo contesta el módem que no sabe de IP desnuda: los datos van en tramas
    /// 802.3.
    pub ethernet: bool,
}
