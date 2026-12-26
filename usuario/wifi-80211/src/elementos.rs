//! Los identificadores de los elementos y de sus extensiones.

pub use wifi_seguridad::{Elementos, elemento, elemento_extendido, poner_elemento, poner_extendido};

pub mod id {
    pub const SSID: u8 = 0;
    pub const TASAS: u8 = 1;
    pub const CANAL_DS: u8 = 3;
    pub const TIM: u8 = 5;
    pub const PAIS: u8 = 7;
    pub const CARGA: u8 = 11;
    pub const RETO: u8 = 16;
    pub const RESTAR_POTENCIA: u8 = 32;
    pub const POTENCIA: u8 = 33;
    pub const CANALES: u8 = 36;
    pub const CAMBIO_CANAL: u8 = 37;
    pub const PETICION_MEDIDA: u8 = 38;
    pub const INFORME_MEDIDA: u8 = 39;
    pub const ERP: u8 = 42;
    pub const HT: u8 = 45;
    pub const RSN: u8 = 48;
    pub const TASAS_MAS: u8 = 50;
    pub const VECINO: u8 = 52;
    pub const DOMINIO: u8 = 54;
    pub const TRANSICION: u8 = 55;
    pub const PLAZO: u8 = 56;
    pub const CLASES: u8 = 59;
    pub const CAMBIO_CANAL_EXTENDIDO: u8 = 60;
    pub const OPERACION_HT: u8 = 61;
    pub const SECUNDARIO: u8 = 62;
    pub const MEDIDAS_RADIO: u8 = 70;
    pub const VARIOS_BSSID: u8 = 71;
    pub const CAPACIDAD_NO_TRANSMITIDO: u8 = 83;
    pub const INDICE_BSSID: u8 = 85;
    pub const INACTIVIDAD: u8 = 90;
    pub const EXTENDIDAS: u8 = 127;
    pub const VHT: u8 = 191;
    pub const OPERACION_VHT: u8 = 192;
    pub const CAMBIO_ANCHO: u8 = 194;
    pub const ENVOLTURA_POTENCIA: u8 = 195;
    pub const CAMBIO_ENVUELTO: u8 = 196;
    pub const MODO_OPERACION: u8 = 199;
    pub const VECINOS_REDUCIDOS: u8 = 201;
    pub const TWT: u8 = 216;
    pub const FABRICANTE: u8 = 221;
    pub const TROZO: u8 = 242;
    pub const RSNX: u8 = 244;
}

/// Las del elemento 255.
pub mod ext {
    pub const HE: u8 = 35;
    pub const OPERACION_HE: u8 = 36;
    pub const MU_EDCA: u8 = 38;
    pub const NO_HEREDA: u8 = 56;
    pub const HE_6GHZ: u8 = 59;
    pub const OPERACION_EHT: u8 = 106;
    pub const MULTIENLACE: u8 = 107;
    pub const EHT: u8 = 108;
}

/// Bits del campo de capacidades.
pub mod capacidad {
    pub const RED: u16 = 1 << 0;
    pub const PRIVADA: u16 = 1 << 4;
    pub const PREAMBULO_CORTO: u16 = 1 << 5;
    pub const ESPECTRO: u16 = 1 << 8;
    pub const QOS: u16 = 1 << 9;
    pub const RANURA_CORTA: u16 = 1 << 10;
    pub const APSD: u16 = 1 << 11;
    pub const MEDIDAS: u16 = 1 << 12;
}

/// Posiciones de bit del elemento de capacidades extendidas.
pub mod extendida {
    pub const CAMBIO_CANAL: usize = 2;
    pub const TRANSICION: usize = 19;
    pub const VARIOS_BSSID: usize = 22;
    pub const MODO_OPERACION: usize = 62;
    pub const PIDE_TWT: usize = 77;
    pub const RESPONDE_TWT: usize = 78;
    pub const BALIZA_PROTEGIDA: usize = 84;
}

pub fn tiene_extendida(cuerpo: &[u8], bit: usize) -> bool {
    cuerpo.get(bit / 8).is_some_and(|b| b >> (bit % 8) & 1 != 0)
}

/// El cuerpo de las capacidades extendidas con estos bits.
pub fn extendidas(bits: &[usize]) -> alloc::vec::Vec<u8> {
    let largo = bits.iter().max().map_or(0, |b| b / 8 + 1);
    let mut r = alloc::vec![0u8; largo];
    for b in bits {
        r[b / 8] |= 1 << (b % 8);
    }
    r
}
