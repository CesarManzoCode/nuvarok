//! Registros del controlador Intel HD Audio y verbos de los códecs
//! (especificación High Definition Audio 1.0a). Los desplazamientos son
//! desde el comienzo del BAR 0. Es la tabla de la especificación: no todo se usa.

#![allow(dead_code)]

// --- Controlador ------------------------------------------------------------------------------

pub const GCAP: usize = 0x00;
pub const VMIN: usize = 0x02;
pub const VMAJ: usize = 0x03;
pub const GCTL: usize = 0x08;
pub const WAKEEN: usize = 0x0c;
pub const STATESTS: usize = 0x0e;
pub const GSTS: usize = 0x10;
pub const INTCTL: usize = 0x20;
pub const INTSTS: usize = 0x24;
pub const CORBLBASE: usize = 0x40;
pub const CORBUBASE: usize = 0x44;
pub const CORBWP: usize = 0x48;
pub const CORBRP: usize = 0x4a;
pub const CORBCTL: usize = 0x4c;
pub const CORBSTS: usize = 0x4d;
pub const CORBSIZE: usize = 0x4e;
pub const RIRBLBASE: usize = 0x50;
pub const RIRBUBASE: usize = 0x54;
pub const RIRBWP: usize = 0x58;
pub const RINTCNT: usize = 0x5a;
pub const RIRBCTL: usize = 0x5c;
pub const RIRBSTS: usize = 0x5d;
pub const RIRBSIZE: usize = 0x5e;
pub const ICOI: usize = 0x60;
pub const ICII: usize = 0x64;
pub const ICIS: usize = 0x68;
pub const DPLBASE: usize = 0x70;
pub const DPUBASE: usize = 0x74;

/// Tamaño del BAR 0 que se mapea (16 KiB: 30 descriptores de flujo caben).
pub const LARGO_REGISTROS: usize = 0x4000;

pub mod gctl {
    /// 0 = controlador en reinicio.
    pub const CRST: u32 = 1 << 0;
    pub const FCNTRL: u32 = 1 << 1;
    /// Aceptar respuestas no solicitadas.
    pub const UNSOL: u32 = 1 << 8;
}

pub mod intctl {
    pub const GIE: u32 = 1 << 31;
    pub const CIE: u32 = 1 << 30;
}

pub mod intsts {
    pub const GIS: u32 = 1 << 31;
    pub const CIS: u32 = 1 << 30;
    pub const FLUJOS: u32 = 0x3fff_ffff;
}

pub mod corbctl {
    pub const CMEIE: u8 = 1 << 0;
    pub const RUN: u8 = 1 << 1;
}

pub mod rirbctl {
    pub const RINTCTL: u8 = 1 << 0;
    pub const DMA: u8 = 1 << 1;
    pub const OIC: u8 = 1 << 2;
}

pub mod rirbsts {
    pub const RINTFL: u8 = 1 << 0;
    pub const OIS: u8 = 1 << 2;
}

pub const CORBRP_RESET: u16 = 1 << 15;
pub const RIRBWP_RESET: u16 = 1 << 15;

// --- Descriptores de flujo (a partir de 0x80, 0x20 bytes cada uno) ---------------------------

pub const SD_BASE: usize = 0x80;
pub const SD_TAMANO: usize = 0x20;
pub const SD_CTL: usize = 0x00;
/// Byte alto de SDCTL: bits 7:4 = número (etiqueta) de flujo.
pub const SD_CTL_FLUJO: usize = 0x02;
pub const SD_STS: usize = 0x03;
pub const SD_LPIB: usize = 0x04;
pub const SD_CBL: usize = 0x08;
pub const SD_LVI: usize = 0x0c;
pub const SD_FIFOS: usize = 0x10;
pub const SD_FMT: usize = 0x12;
pub const SD_BDPL: usize = 0x18;
pub const SD_BDPU: usize = 0x1c;

pub mod sdctl {
    pub const SRST: u8 = 1 << 0;
    pub const RUN: u8 = 1 << 1;
    pub const IOCE: u8 = 1 << 2;
    pub const FEIE: u8 = 1 << 3;
    pub const DEIE: u8 = 1 << 4;
}

pub mod sdsts {
    pub const BCIS: u8 = 1 << 2;
    pub const FIFOE: u8 = 1 << 3;
    pub const DESE: u8 = 1 << 4;
    pub const FIFORDY: u8 = 1 << 5;
}

// --- Verbos ----------------------------------------------------------------------------------
// Los de 12 bits llevan un dato de 8 bits; los de 4 bits, uno de 16.

pub const V_PARAMETRO: u32 = 0xf00;
pub const V_LEER_SELECCION: u32 = 0xf01;
pub const V_FIJAR_SELECCION: u32 = 0x701;
pub const V_LEER_CONEXION: u32 = 0xf02;
pub const V_LEER_POTENCIA: u32 = 0xf05;
pub const V_FIJAR_POTENCIA: u32 = 0x705;
pub const V_LEER_FLUJO_CANAL: u32 = 0xf06;
pub const V_FIJAR_FLUJO_CANAL: u32 = 0x706;
pub const V_LEER_CONTROL_PIN: u32 = 0xf07;
pub const V_FIJAR_CONTROL_PIN: u32 = 0x707;
pub const V_LEER_NO_SOLICITADA: u32 = 0xf08;
pub const V_FIJAR_NO_SOLICITADA: u32 = 0x708;
pub const V_LEER_SENSOR_PIN: u32 = 0xf09;
pub const V_DISPARAR_SENSOR_PIN: u32 = 0x709;
pub const V_LEER_EAPD: u32 = 0xf0c;
pub const V_FIJAR_EAPD: u32 = 0x70c;
pub const V_LEER_DIGITAL1: u32 = 0xf0d;
pub const V_FIJAR_DIGITAL1: u32 = 0x70d;
pub const V_LEER_CONFIG_PREDETERMINADA: u32 = 0xf1c;
/// Verbos de 4 bits.
pub const V4_FIJAR_FORMATO: u32 = 0x2;
pub const V4_FIJAR_AMP: u32 = 0x3;
pub const V4_LEER_FORMATO: u32 = 0xa;
pub const V4_LEER_AMP: u32 = 0xb;
/// HDMI y DisplayPort.
pub const V_HDMI_TAMANO_DIP: u32 = 0xf2e;
pub const V_HDMI_LEER_ELD: u32 = 0xf2f;
pub const V_HDMI_FIJAR_INDICE_DIP: u32 = 0x730;
pub const V_HDMI_FIJAR_DATO_DIP: u32 = 0x731;
pub const V_HDMI_FIJAR_ENVIO_DIP: u32 = 0x732;
pub const V_HDMI_FIJAR_CANAL_RANURA: u32 = 0x734;
pub const V_HDMI_FIJAR_CUENTA_CANALES: u32 = 0x72d;
pub const V_HDMI_LEER_CUENTA_CANALES: u32 = 0xf2d;

/// Verbos propios de los códecs HDMI/DP de AMD: en lugar de ELD dan los
/// altavoces, los descriptores de audio, la identificación del monitor y el
/// retraso por separado, y la asignación de canales y las ranuras se fijan
/// con los suyos.
pub mod amd {
    pub const LEER_ALTAVOCES: u32 = 0xf70;
    pub const FIJAR_DESCRIPTOR: u32 = 0x776;
    pub const LEER_DESCRIPTOR: u32 = 0xf76;
    pub const LEER_RETRASO: u32 = 0xf7b;
    pub const FIJAR_INDICE_MONITOR: u32 = 0x780;
    pub const LEER_DATO_MONITOR: u32 = 0xf81;
    pub const FIJAR_ASIGNACION: u32 = 0x771;
    pub const FIJAR_MEZCLA_ABAJO: u32 = 0x772;
    /// Ranuras pares: este más la ranura entre 2; impares: el mismo más 0x0e.
    pub const FIJAR_RANURA_PAR: u32 = 0x777;
    pub const SALTO_RANURA_IMPAR: u32 = 0x0e;
    pub const FIJAR_MODO_RANURAS: u32 = 0x789;
    pub const LEER_HBR: u32 = 0xf7c;
    pub const FIJAR_HBR: u32 = 0x77c;
    /// En el conversor.
    pub const FIJAR_RAMPA: u32 = 0x770;
}

// --- Parámetros (V_PARAMETRO) ----------------------------------------------------------------

pub const P_VENDEDOR: u32 = 0x00;
pub const P_REVISION: u32 = 0x02;
pub const P_NODOS: u32 = 0x04;
pub const P_TIPO_GRUPO: u32 = 0x05;
pub const P_CAPS_GRUPO: u32 = 0x08;
pub const P_CAPS_WIDGET: u32 = 0x09;
pub const P_PCM: u32 = 0x0a;
pub const P_FORMATOS: u32 = 0x0b;
pub const P_CAPS_PIN: u32 = 0x0c;
pub const P_CAP_AMP_ENTRADA: u32 = 0x0d;
pub const P_LARGO_CONEXION: u32 = 0x0e;
pub const P_POTENCIA: u32 = 0x0f;
pub const P_CAPS_VOLUMEN: u32 = 0x13;
pub const P_GPIO: u32 = 0x11;
pub const P_CAP_AMP_SALIDA: u32 = 0x12;

/// Tipos de widget (bits 23:20 de `P_CAPS_WIDGET`).
pub mod tipo_widget {
    pub const CONVERSOR_SALIDA: u8 = 0x0;
    pub const CONVERSOR_ENTRADA: u8 = 0x1;
    pub const MEZCLADOR: u8 = 0x2;
    pub const SELECTOR: u8 = 0x3;
    pub const PIN: u8 = 0x4;
    pub const POTENCIA: u8 = 0x5;
    pub const PERILLA: u8 = 0x6;
    pub const GENERADOR_PITIDO: u8 = 0x7;
    pub const FABRICANTE: u8 = 0xf;

    pub fn nombre(tipo: u8) -> &'static str {
        match tipo {
            CONVERSOR_SALIDA => "conversor de salida",
            CONVERSOR_ENTRADA => "conversor de entrada",
            MEZCLADOR => "mezclador",
            SELECTOR => "selector",
            PIN => "pin",
            POTENCIA => "potencia",
            PERILLA => "perilla de volumen",
            GENERADOR_PITIDO => "generador de pitido",
            FABRICANTE => "del fabricante",
            _ => "desconocido",
        }
    }
}

/// Bits de `P_CAPS_WIDGET`.
pub mod caps_widget {
    pub const CANALES_BAJO: u32 = 1 << 0;
    pub const AMP_ENTRADA: u32 = 1 << 1;
    pub const AMP_SALIDA: u32 = 1 << 2;
    pub const AMP_PROPIO: u32 = 1 << 3;
    pub const FORMATO_PROPIO: u32 = 1 << 4;
    pub const NO_SOLICITADA: u32 = 1 << 7;
    pub const LISTA_CONEXION: u32 = 1 << 8;
    pub const DIGITAL: u32 = 1 << 9;
    pub const POTENCIA: u32 = 1 << 10;
}

/// Bits de `P_CAPS_PIN`.
pub mod caps_pin {
    pub const SENSOR_IMPEDANCIA: u32 = 1 << 0;
    pub const DISPARO_NECESARIO: u32 = 1 << 1;
    pub const DETECTA_PRESENCIA: u32 = 1 << 2;
    pub const AUDIFONOS: u32 = 1 << 3;
    pub const SALIDA: u32 = 1 << 4;
    pub const ENTRADA: u32 = 1 << 5;
    pub const HDMI: u32 = 1 << 7;
    pub const EAPD: u32 = 1 << 16;
    pub const DISPLAYPORT: u32 = 1 << 24;
}

/// Bits del control de un pin.
pub mod control_pin {
    pub const AUDIFONOS: u8 = 1 << 7;
    pub const SALIDA: u8 = 1 << 6;
    pub const ENTRADA: u8 = 1 << 5;
}

/// Respuesta del sensor de pin.
pub mod sensor_pin {
    pub const PRESENCIA: u32 = 1 << 31;
    pub const ELD_VALIDO: u32 = 1 << 30;
}

/// `V_LEER_ELD`: bit de validez.
pub const ELD_VALIDO: u32 = 1 << 31;

/// Cuántas veces se prueba cada orden antes de rendirse.
pub const INTENTOS: usize = 3;
