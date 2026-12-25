//! La forma de UCSI: la zona de datos, las órdenes, los bits de CCI y las
//! estructuras que contesta el PPM, con lo que cambia entre versiones.

/// Desplazamientos de la zona de datos.
pub const VERSION: usize = 0;
pub const CCI: usize = 4;
pub const CONTROL: usize = 8;
pub const MENSAJE_ENTRADA: usize = 16;

/// Desde 2.0 los mensajes miden 256 bytes y el de salida se corre.
pub const V1_0: u16 = 0x0100;
pub const V1_1: u16 = 0x0110;
pub const V1_2: u16 = 0x0120;
pub const V2_0: u16 = 0x0200;
pub const V2_1: u16 = 0x0210;
pub const V3_0: u16 = 0x0300;

pub fn largo_de_mensaje(version: u16) -> usize {
    if version < V2_0 { 16 } else { 256 }
}

/// Bytes que mide la zona entera.
pub fn largo_de_zona(version: u16) -> usize {
    MENSAJE_ENTRADA + 2 * largo_de_mensaje(version)
}

pub mod orden {
    pub const PPM_RESET: u8 = 0x01;
    pub const CANCEL: u8 = 0x02;
    pub const CONNECTOR_RESET: u8 = 0x03;
    pub const ACK_CC_CI: u8 = 0x04;
    pub const SET_NOTIFICATION_ENABLE: u8 = 0x05;
    pub const GET_CAPABILITY: u8 = 0x06;
    pub const GET_CONNECTOR_CAPABILITY: u8 = 0x07;
    pub const SET_UOR: u8 = 0x09;
    pub const SET_PDR: u8 = 0x0b;
    pub const GET_ALTERNATE_MODES: u8 = 0x0c;
    pub const GET_CURRENT_CAM: u8 = 0x0e;
    pub const SET_NEW_CAM: u8 = 0x0f;
    pub const GET_PDOS: u8 = 0x10;
    pub const GET_CABLE_PROPERTY: u8 = 0x11;
    pub const GET_CONNECTOR_STATUS: u8 = 0x12;
    pub const GET_ERROR_STATUS: u8 = 0x13;
    pub const SET_POWER_LEVEL: u8 = 0x14;
}

pub mod cci {
    pub const NO_SOPORTADA: u32 = 1 << 25;
    pub const CANCELADA: u32 = 1 << 26;
    pub const REINICIADO: u32 = 1 << 27;
    pub const OCUPADO: u32 = 1 << 28;
    pub const ACK_COMPLETO: u32 = 1 << 29;
    pub const ERROR: u32 = 1 << 30;
    pub const COMPLETA: u32 = 1 << 31;

    /// El conector que cambió (0 = ninguno).
    pub fn conector(v: u32) -> u8 {
        ((v >> 1) & 0x7f) as u8
    }
    /// Bytes que dejó en el mensaje de entrada.
    pub fn largo(v: u32) -> usize {
        ((v >> 8) & 0xff) as usize
    }
}

/// Bits de `SET_NOTIFICATION_ENABLE`, ya en su lugar de la orden.
pub mod aviso {
    pub const ORDEN_COMPLETA: u64 = 1 << 16;
    pub const FUENTE_EXTERNA: u64 = 1 << 17;
    pub const MODO_DE_ENERGIA: u64 = 1 << 18;
    pub const CAPACIDADES: u64 = 1 << 21;
    pub const NIVEL_DE_ENERGIA: u64 = 1 << 22;
    pub const REINICIO_PD: u64 = 1 << 23;
    pub const MODO_ALTERNO: u64 = 1 << 24;
    pub const BATERIA: u64 = 1 << 25;
    pub const SOCIO: u64 = 1 << 27;
    pub const DIRECCION_DE_ENERGIA: u64 = 1 << 28;
    pub const CONEXION: u64 = 1 << 30;
    pub const FALLO: u64 = 1 << 31;
}

/// Bytes de una respuesta, con bits contados desde el primero.
#[derive(Clone, Copy)]
pub struct Bits<'a>(pub &'a [u8]);

impl Bits<'_> {
    /// Los `ancho` (hasta 32) bits desde `desde`; lo que no llegó vale cero.
    pub fn leer(&self, desde: usize, ancho: usize) -> u32 {
        let mut v = 0u32;
        for i in 0..ancho.min(32) {
            let bit = desde.saturating_add(i);
            if self.0.get(bit / 8).is_some_and(|b| b & (1 << (bit % 8)) != 0) {
                v |= 1 << i;
            }
        }
        v
    }
    pub fn bit(&self, n: usize) -> bool {
        self.leer(n, 1) != 0
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Capacidad {
    pub atributos: u32,
    pub conectores: u8,
    pub opciones: u32,
    pub modos_alternos: u8,
    pub version_pd: u16,
}

/// Opciones (`bmOptionalFeatures`).
pub mod opcion {
    pub const DETALLE_DE_MODOS: u32 = 1 << 2;
    pub const CAMBIO_DE_MODO: u32 = 1 << 3;
    pub const DETALLE_DE_PDO: u32 = 1 << 4;
    pub const DETALLE_DE_CABLE: u32 = 1 << 5;
    pub const AVISO_DE_FUENTE_EXTERNA: u32 = 1 << 6;
    pub const REINICIO_PD: u32 = 1 << 7;
    pub const CAMBIO_DE_NIVEL: u32 = 1 << 11;
}

impl Capacidad {
    pub fn leer(b: &[u8]) -> Capacidad {
        let v = Bits(b);
        Capacidad {
            atributos: v.leer(0, 32),
            conectores: v.leer(32, 8) as u8 & 0x7f,
            opciones: v.leer(40, 24),
            modos_alternos: v.leer(64, 8) as u8,
            version_pd: v.leer(96, 16) as u16,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct CapacidadConector {
    pub dfp: bool,
    pub ufp: bool,
    pub drp: bool,
    pub usb3: bool,
    pub usb4: bool,
    pub modos_alternos: bool,
    pub proveedor: bool,
    pub consumidor: bool,
    /// Canjes que admite (desde 1.1; antes se suponen con DRP).
    pub a_dfp: bool,
    pub a_ufp: bool,
    pub a_fuente: bool,
    pub a_sumidero: bool,
}

impl CapacidadConector {
    pub fn leer(b: &[u8], version: u16) -> CapacidadConector {
        let v = Bits(b);
        let drp = v.bit(2);
        let nuevos = version >= V1_1;
        CapacidadConector {
            dfp: v.bit(0),
            ufp: v.bit(1),
            drp,
            usb3: v.bit(6),
            // 17 y 18 son Gen 3 y Gen 4 hasta 3.0; 3.2 los da por retirados.
            usb4: version >= V2_0 && (v.bit(14) || v.bit(17) || v.bit(18)),
            modos_alternos: v.bit(7),
            proveedor: v.bit(8),
            consumidor: v.bit(9),
            a_dfp: if nuevos { v.bit(10) } else { drp },
            a_ufp: if nuevos { v.bit(11) } else { drp },
            a_fuente: if nuevos { v.bit(12) } else { drp },
            a_sumidero: if nuevos { v.bit(13) } else { drp },
        }
    }
}

/// Cambios de `GET_CONNECTOR_STATUS`.
pub mod cambio {
    pub const MODO_DE_ENERGIA: u32 = 1 << 2;
    pub const CAPACIDADES_DE_FUENTE: u32 = 1 << 5;
    pub const NIVEL_DE_ENERGIA: u32 = 1 << 6;
    pub const MODO_ALTERNO: u32 = 1 << 8;
    pub const SOCIO: u32 = 1 << 11;
    pub const DIRECCION: u32 = 1 << 12;
    pub const CONEXION: u32 = 1 << 14;
    pub const FALLO: u32 = 1 << 15;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct EstadoConector {
    pub cambios: u32,
    /// 1 USB, 2 BC, 3 PD, 4 Type-C 1,5 A, 5 Type-C 3 A.
    pub modo_de_energia: u8,
    pub conectado: bool,
    /// Esta punta entrega energía.
    pub proveedor: bool,
    pub socio_usb: bool,
    pub socio_alterno: bool,
    pub socio_usb4: bool,
    /// 1 DFP, 2 UFP, 3 cable, 4 cable y UFP, 5 depuración, 6 audio.
    pub tipo_de_socio: u8,
    pub rdo: u32,
    pub invertida: Option<bool>,
}

impl EstadoConector {
    pub fn leer(b: &[u8], version: u16) -> EstadoConector {
        let v = Bits(b);
        let banderas = v.leer(21, 8);
        EstadoConector {
            cambios: v.leer(0, 16),
            modo_de_energia: v.leer(16, 3) as u8,
            conectado: v.bit(19),
            proveedor: v.bit(20),
            socio_usb: banderas & 1 != 0,
            socio_alterno: banderas & 2 != 0,
            socio_usb4: version >= V2_0 && banderas & 0xc != 0,
            tipo_de_socio: v.leer(29, 3) as u8,
            rdo: v.leer(32, 32),
            invertida: (version >= V2_0).then(|| v.bit(86)),
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct PropiedadCable {
    pub ma: u32,
    pub activo: bool,
    pub lleva_vbus: bool,
}

impl PropiedadCable {
    pub fn leer(b: &[u8]) -> PropiedadCable {
        let v = Bits(b);
        PropiedadCable { ma: v.leer(16, 8) * 50, lleva_vbus: v.bit(24), activo: v.bit(25) }
    }
}
