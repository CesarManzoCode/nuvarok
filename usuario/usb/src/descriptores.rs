//! Descriptores USB y solicitudes de control (especificación USB 2.0 cap. 9,
//! USB 3.2 cap. 9 y HID 1.11): su forma en bytes y su lectura.

use alloc::string::String;
use alloc::vec::Vec;

/// Tipos de descriptor.
pub mod tipo {
    pub const DISPOSITIVO: u8 = 1;
    pub const CONFIGURACION: u8 = 2;
    pub const CADENA: u8 = 3;
    pub const INTERFAZ: u8 = 4;
    pub const ENDPOINT: u8 = 5;
    pub const HID: u8 = 0x21;
    pub const REPORTE_HID: u8 = 0x22;
    pub const CONCENTRADOR: u8 = 0x29;
    pub const CONCENTRADOR_SUPER: u8 = 0x2a;
    pub const COMPANERO_SUPER: u8 = 0x30;
}

/// Solicitudes estándar (`bRequest`).
pub mod solicitud {
    pub const OBTENER_ESTADO: u8 = 0;
    pub const BORRAR_CARACTERISTICA: u8 = 1;
    pub const FIJAR_CARACTERISTICA: u8 = 3;
    pub const OBTENER_DESCRIPTOR: u8 = 6;
    pub const FIJAR_CONFIGURACION: u8 = 9;
    pub const FIJAR_INTERFAZ: u8 = 11;
    /// Concentradores: fijar la profundidad (USB 3).
    pub const FIJAR_PROFUNDIDAD: u8 = 12;
    /// HID.
    pub const HID_FIJAR_REPOSO: u8 = 0x0a;
    pub const HID_FIJAR_PROTOCOLO: u8 = 0x0b;
}

/// `bmRequestType`: dirección, tipo y destinatario.
pub mod tipo_solicitud {
    pub const SALIDA: u8 = 0x00;
    pub const ENTRADA: u8 = 0x80;
    pub const ESTANDAR: u8 = 0x00;
    pub const CLASE: u8 = 0x20;
    pub const DISPOSITIVO: u8 = 0x00;
    pub const INTERFAZ: u8 = 0x01;
    pub const ENDPOINT: u8 = 0x02;
    pub const OTRO: u8 = 0x03;
}

/// Una solicitud de control: los 8 bytes de la etapa de configuración.
#[derive(Clone, Copy, Debug)]
pub struct SolicitudControl {
    pub tipo: u8,
    pub solicitud: u8,
    pub valor: u16,
    pub indice: u16,
}

impl SolicitudControl {
    pub const fn nueva(tipo: u8, solicitud: u8, valor: u16, indice: u16) -> SolicitudControl {
        SolicitudControl { tipo, solicitud, valor, indice }
    }

    pub fn es_entrada(&self) -> bool {
        self.tipo & 0x80 != 0
    }

    /// Los 8 bytes como el parámetro del TRB (little endian), con `largo`.
    pub fn a_u64(&self, largo: u16) -> u64 {
        u64::from(self.tipo)
            | (u64::from(self.solicitud) << 8)
            | (u64::from(self.valor) << 16)
            | (u64::from(self.indice) << 32)
            | (u64::from(largo) << 48)
    }

    /// `GET_DESCRIPTOR` estándar del dispositivo.
    pub const fn descriptor(tipo_descriptor: u8, indice: u8, idioma: u16) -> SolicitudControl {
        SolicitudControl::nueva(
            tipo_solicitud::ENTRADA,
            solicitud::OBTENER_DESCRIPTOR,
            ((tipo_descriptor as u16) << 8) | indice as u16,
            idioma,
        )
    }
}

/// Tipos de transferencia de un endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TipoTransferencia {
    Control,
    Isocrono,
    Bulk,
    Interrupcion,
}

/// Descriptor de aparato.
#[derive(Clone, Copy, Debug, Default)]
pub struct DescAparato {
    pub bcd_usb: u16,
    pub clase: u8,
    pub subclase: u8,
    pub protocolo: u8,
    /// `bMaxPacketSize0` tal cual (en USB 3 es el exponente de 2).
    pub mps0: u8,
    pub fabricante: u16,
    pub producto: u16,
    pub bcd_dispositivo: u16,
    pub i_fabricante: u8,
    pub i_producto: u8,
    pub i_serie: u8,
    pub configuraciones: u8,
}

impl DescAparato {
    pub fn leer(b: &[u8]) -> Option<DescAparato> {
        if b.len() < 18 || b[1] != tipo::DISPOSITIVO {
            return None;
        }
        Some(DescAparato {
            bcd_usb: u16::from_le_bytes([b[2], b[3]]),
            clase: b[4],
            subclase: b[5],
            protocolo: b[6],
            mps0: b[7],
            fabricante: u16::from_le_bytes([b[8], b[9]]),
            producto: u16::from_le_bytes([b[10], b[11]]),
            bcd_dispositivo: u16::from_le_bytes([b[12], b[13]]),
            i_fabricante: b[14],
            i_producto: b[15],
            i_serie: b[16],
            configuraciones: b[17],
        })
    }
}

/// Complemento de endpoint SuperSpeed.
#[derive(Clone, Copy, Debug, Default)]
pub struct Companero {
    pub rafaga: u8,
    pub atributos: u8,
    pub bytes_por_intervalo: u16,
}

/// Un endpoint de una interfaz.
#[derive(Clone, Copy, Debug)]
pub struct EndpointUsb {
    /// `bEndpointAddress`: número en los 4 bits bajos, bit 7 = entrada.
    pub direccion: u8,
    pub atributos: u8,
    /// `wMaxPacketSize` tal cual.
    pub max_paquete_bruto: u16,
    pub intervalo: u8,
    pub companero: Option<Companero>,
}

impl EndpointUsb {
    pub fn numero(&self) -> u8 {
        self.direccion & 0x0f
    }

    pub fn es_entrada(&self) -> bool {
        self.direccion & 0x80 != 0
    }

    pub fn tipo(&self) -> TipoTransferencia {
        match self.atributos & 3 {
            0 => TipoTransferencia::Control,
            1 => TipoTransferencia::Isocrono,
            2 => TipoTransferencia::Bulk,
            _ => TipoTransferencia::Interrupcion,
        }
    }

    /// Bytes de un paquete.
    pub fn tamano_paquete(&self) -> u16 {
        self.max_paquete_bruto & 0x7ff
    }

    /// Transacciones extra por microtrama (aparatos de alta velocidad).
    pub fn rafagas_extra(&self) -> u8 {
        ((self.max_paquete_bruto >> 11) & 3) as u8
    }

    /// Índice de contexto del endpoint (DCI): 2 × número + 1 si es de entrada.
    pub fn dci(&self) -> u8 {
        self.numero() * 2 + u8::from(self.es_entrada())
    }
}

/// Una interfaz (con su configuración alterna) y lo que trae.
#[derive(Clone, Debug, Default)]
pub struct InterfazUsb {
    pub numero: u8,
    pub alterna: u8,
    pub clase: u8,
    pub subclase: u8,
    pub protocolo: u8,
    pub i_interfaz: u8,
    pub endpoints: Vec<EndpointUsb>,
    /// Descriptores propios de la clase (HID, CDC…) completos, en el orden en
    /// que vienen.
    pub extras: Vec<Vec<u8>>,
}

impl InterfazUsb {
    /// El primer descriptor extra de ese tipo.
    pub fn extra(&self, tipo_descriptor: u8) -> Option<&[u8]> {
        self.extras.iter().find(|e| e.get(1) == Some(&tipo_descriptor)).map(|e| e.as_slice())
    }

    /// El endpoint de interrupción de entrada, si lo hay.
    pub fn interrupcion_entrada(&self) -> Option<&EndpointUsb> {
        self.endpoints.iter().find(|e| e.es_entrada() && e.tipo() == TipoTransferencia::Interrupcion)
    }
}

/// Una configuración con todas sus interfaces (alternas incluidas).
#[derive(Clone, Debug, Default)]
pub struct ConfiguracionUsb {
    pub valor: u8,
    pub atributos: u8,
    pub potencia: u8,
    pub i_configuracion: u8,
    pub interfaces: Vec<InterfazUsb>,
}

impl ConfiguracionUsb {
    /// Las interfaces con la configuración alterna 0.
    pub fn principales(&self) -> impl Iterator<Item = &InterfazUsb> {
        self.interfaces.iter().filter(|i| i.alterna == 0)
    }

    pub fn interfaz(&self, numero: u8, alterna: u8) -> Option<&InterfazUsb> {
        self.interfaces.iter().find(|i| i.numero == numero && i.alterna == alterna)
    }

    /// Lee los bytes de `GET_DESCRIPTOR(configuración)` completos.
    pub fn leer(b: &[u8]) -> Option<ConfiguracionUsb> {
        if b.len() < 9 || b[1] != tipo::CONFIGURACION {
            return None;
        }
        let mut c = ConfiguracionUsb {
            valor: b[5],
            atributos: b[7],
            potencia: b[8],
            i_configuracion: b[6],
            interfaces: Vec::new(),
        };
        let total = (usize::from(u16::from_le_bytes([b[2], b[3]]))).min(b.len());
        let mut pos = usize::from(b[0]).max(2);
        let mut ultimo_endpoint = false;
        while pos + 2 <= total {
            let largo = usize::from(b[pos]);
            if largo < 2 || pos + largo > total {
                break;
            }
            let d = &b[pos..pos + largo];
            match d[1] {
                tipo::INTERFAZ if largo >= 9 => {
                    c.interfaces.push(InterfazUsb {
                        numero: d[2],
                        alterna: d[3],
                        clase: d[5],
                        subclase: d[6],
                        protocolo: d[7],
                        i_interfaz: d[8],
                        endpoints: Vec::new(),
                        extras: Vec::new(),
                    });
                    ultimo_endpoint = false;
                }
                tipo::ENDPOINT if largo >= 7 => {
                    if let Some(i) = c.interfaces.last_mut() {
                        i.endpoints.push(EndpointUsb {
                            direccion: d[2],
                            atributos: d[3],
                            max_paquete_bruto: u16::from_le_bytes([d[4], d[5]]),
                            intervalo: d[6],
                            companero: None,
                        });
                        ultimo_endpoint = true;
                    }
                }
                tipo::COMPANERO_SUPER if largo >= 6 && ultimo_endpoint => {
                    if let Some(e) = c.interfaces.last_mut().and_then(|i| i.endpoints.last_mut()) {
                        e.companero = Some(Companero {
                            rafaga: d[2],
                            atributos: d[3],
                            bytes_por_intervalo: u16::from_le_bytes([d[4], d[5]]),
                        });
                    }
                }
                _ => {
                    if let Some(i) = c.interfaces.last_mut() {
                        i.extras.push(d.to_vec());
                    }
                }
            }
            pos += largo;
        }
        Some(c)
    }
}

/// Convierte un descriptor de cadena (UTF-16 little endian) en texto.
pub fn cadena(descriptor: &[u8]) -> String {
    if descriptor.len() < 2 || descriptor[1] != tipo::CADENA {
        return String::new();
    }
    let largo = usize::from(descriptor[0]).min(descriptor.len());
    let unidades = descriptor[2..largo.max(2)].chunks_exact(2).map(|p| u16::from_le_bytes([p[0], p[1]]));
    core::char::decode_utf16(unidades).map(|c| c.unwrap_or('?')).filter(|c| !c.is_control()).collect()
}
