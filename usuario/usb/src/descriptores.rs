//! Descriptores USB y solicitudes de control (especificación USB 2.0 cap. 9,
//! USB 3.2 cap. 9 y HID 1.11): su forma en bytes y su lectura.

use alloc::string::String;
use alloc::vec::Vec;

use controlador::buses::usb::{Punto, TipoPunto, Velocidad};
use controlador::familias::usb::PuntoNuevo;

/// Tipos de descriptor.
pub mod tipo {
    pub const DISPOSITIVO: u8 = 1;
    pub const CONFIGURACION: u8 = 2;
    pub const CADENA: u8 = 3;
    pub const INTERFAZ: u8 = 4;
    pub const ENDPOINT: u8 = 5;
    /// Asociación de interfaces: las que forman una sola función.
    pub const ASOCIACION: u8 = 0x0b;
    pub const BOS: u8 = 0x0f;
    pub const CAPACIDAD: u8 = 0x10;
    pub const HID: u8 = 0x21;
    pub const REPORTE_HID: u8 = 0x22;
    pub const CONCENTRADOR: u8 = 0x29;
    pub const CONCENTRADOR_SUPER: u8 = 0x2a;
    pub const COMPANERO_SUPER: u8 = 0x30;
    pub const COMPANERO_ISO_PLUS: u8 = 0x31;
}

/// Solicitudes estándar (`bRequest`).
pub mod solicitud {
    pub const OBTENER_ESTADO: u8 = 0;
    pub const BORRAR_CARACTERISTICA: u8 = 1;
    pub const FIJAR_CARACTERISTICA: u8 = 3;
    pub const FIJAR_DIRECCION: u8 = 5;
    pub const OBTENER_DESCRIPTOR: u8 = 6;
    pub const FIJAR_CONFIGURACION: u8 = 9;
    pub const FIJAR_INTERFAZ: u8 = 11;
    /// USB 3: cuánto tarda el camino en salir de U1 y U2.
    pub const FIJAR_LATENCIAS: u8 = 48;
    /// Concentradores: fijar la profundidad (USB 3).
    pub const FIJAR_PROFUNDIDAD: u8 = 12;
    /// HID.
    pub const HID_FIJAR_REPORTE: u8 = 0x09;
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

/// Características de `SET_FEATURE` y `CLEAR_FEATURE`.
pub mod caracteristica {
    pub const PUNTO_DETENIDO: u16 = 0;
    pub const DESPERTAR: u16 = 1;
    pub const U1: u16 = 48;
    pub const U2: u16 = 49;
    /// USB 3: suspender una función (destinatario, la interfaz).
    pub const SUSPENDER_FUNCION: u16 = 0;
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
    /// `dwBytesPerInterval` del complemento de SuperSpeedPlus; 0 si no viene.
    pub bytes_plus: u32,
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

    /// Como lo abre un anfitrión, sin pasar de lo que permite la velocidad `v`.
    pub fn punto(&self, v: Velocidad) -> PuntoNuevo {
        let tipo = match self.tipo() {
            TipoTransferencia::Control => TipoPunto::Control,
            TipoTransferencia::Isocrono => TipoPunto::Isocrono,
            TipoTransferencia::Bulk => TipoPunto::Bulk,
            TipoTransferencia::Interrupcion => TipoPunto::Interrupcion,
        };
        let tope = match (v, tipo) {
            (Velocidad::Baja, _) => 8,
            (Velocidad::Completa, TipoPunto::Isocrono) => 1023,
            (Velocidad::Completa, _) => 64,
            (Velocidad::Alta, TipoPunto::Bulk) => 512,
            _ => 1024,
        };
        let periodico = matches!(tipo, TipoPunto::Isocrono | TipoPunto::Interrupcion);
        let companero = self.companero.filter(|_| v >= Velocidad::Super);
        let por_intervalo = match (v, companero) {
            (Velocidad::Alta, _) if periodico => (self.rafagas_extra() + 1).min(3),
            (_, Some(c)) if tipo == TipoPunto::Isocrono => (c.atributos & 3) + 1,
            _ => 1,
        };
        let corrientes = match companero {
            Some(c) if tipo == TipoPunto::Bulk && c.atributos & 0x1f != 0 => 1u32 << (c.atributos & 0x1f).min(16),
            _ => 0,
        };
        PuntoNuevo {
            punto: Punto {
                direccion: self.direccion,
                tipo,
                atributos: self.atributos,
                paquete_maximo: self.tamano_paquete().clamp(1, tope),
                por_intervalo,
                intervalo: self.intervalo,
                rafaga: companero.map_or(1, |c| c.rafaga.min(15) + 1),
                corrientes,
            },
            bytes_por_intervalo: match companero {
                Some(c) if periodico && c.bytes_plus != 0 => c.bytes_plus,
                Some(c) if periodico => u32::from(c.bytes_por_intervalo),
                _ => 0,
            },
        }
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
    /// Asociaciones de interfaces: la primera y cuántas.
    pub asociaciones: Vec<(u8, u8)>,
    /// Tal como la dio el aparato.
    pub crudo: Vec<u8>,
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
            asociaciones: Vec::new(),
            crudo: b.to_vec(),
        };
        let total = (usize::from(u16::from_le_bytes([b[2], b[3]]))).min(b.len());
        let mut pos = usize::from(b[0]).max(2);
        let mut ultimo_endpoint = false;
        // La alternativa que se lee es otra copia de una que ya vino: se ignora.
        let mut repetida = false;
        while pos + 2 <= total {
            let largo = usize::from(b[pos]);
            if largo < 2 || pos + largo > total {
                break;
            }
            let d = &b[pos..pos + largo];
            match d[1] {
                tipo::ASOCIACION if largo >= 4 => {
                    c.asociaciones.push((d[2], d[3]));
                    ultimo_endpoint = false;
                }
                tipo::INTERFAZ if largo >= 9 => {
                    ultimo_endpoint = false;
                    repetida = c.interfaz(d[2], d[3]).is_some();
                    if repetida {
                        pos += largo;
                        continue;
                    }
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
                }
                _ if repetida => {}
                tipo::ENDPOINT if largo >= 7 => {
                    ultimo_endpoint = false;
                    // Ni el 0 ni uno que ya vino en esta alternativa.
                    if let Some(i) = c.interfaces.last_mut()
                        && d[2] & 0x0f != 0
                        && !i.endpoints.iter().any(|e| e.direccion == d[2] & 0x8f)
                    {
                        i.endpoints.push(EndpointUsb {
                            direccion: d[2] & 0x8f,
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
                            bytes_plus: 0,
                        });
                    }
                }
                tipo::COMPANERO_ISO_PLUS if largo >= 8 && ultimo_endpoint => {
                    if let Some(x) = c.interfaces.last_mut().and_then(|i| i.endpoints.last_mut()).and_then(|e| e.companero.as_mut()) {
                        x.bytes_plus = u32::from_le_bytes([d[4], d[5], d[6], d[7]]);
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

/// Lo que se usa del BOS (USB 3.2, 9.6.2).
#[derive(Clone, Debug, Default)]
pub struct Bos {
    /// LPM de USB 2, con el `BESL` recomendado si lo dice.
    pub l1: Option<Option<u8>>,
    /// Microsegundos que el aparato tarda en salir de U1 y de U2.
    pub salida_u1: u8,
    pub salida_u2: u16,
    /// Velocidades de SuperSpeedPlus: identificador y Mbit/s por carril.
    pub velocidades: Vec<(u8, u32)>,
}

impl Bos {
    pub fn leer(b: &[u8]) -> Bos {
        let mut bos = Bos::default();
        let mut resto = b.get(usize::from(*b.first().unwrap_or(&0)).max(5)..).unwrap_or_default();
        while let Some(&largo) = resto.first() {
            let largo = usize::from(largo);
            let Some((d, sigue)) = resto.split_at_checked(largo).filter(|_| largo >= 3) else { break };
            resto = sigue;
            if d[1] != tipo::CAPACIDAD {
                continue;
            }
            match d[2] {
                // Extensión de USB 2.0: LPM en el bit 1, BESL en el 2, y con el 3 vale el de los bits 8..=11.
                2 if largo >= 7 => {
                    let a = u32::from_le_bytes([d[3], d[4], d[5], d[6]]);
                    if a & 2 != 0 {
                        bos.l1 = Some((a & 0xc == 0xc).then_some(((a >> 8) & 0xf) as u8));
                    }
                }
                3 if largo >= 10 => {
                    bos.salida_u1 = d[7];
                    bos.salida_u2 = u16::from_le_bytes([d[8], d[9]]);
                }
                // SuperSpeedPlus: un atributo de 4 bytes por velocidad, desde el 12.
                0x0a if largo >= 12 => {
                    let cuantos = usize::from(d[4] & 0x1f) + 1;
                    for a in d[12..].chunks_exact(4).take(cuantos) {
                        let v = u32::from_le_bytes([a[0], a[1], a[2], a[3]]);
                        // Bits por segundo por 1000 elevado al exponente.
                        let bps = u64::from(v >> 16) * 1000u64.pow((v >> 4) & 3);
                        let id = (v & 0xf) as u8;
                        if !bos.velocidades.iter().any(|x| x.0 == id) {
                            bos.velocidades.push((id, (bps / 1_000_000) as u32));
                        }
                    }
                }
                _ => {}
            }
        }
        bos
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
