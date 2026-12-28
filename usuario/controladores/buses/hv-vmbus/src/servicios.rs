//! Los servicios de integración de Hyper-V: latido, apagado, hora, intercambio
//! de datos (KVP) y copias de respaldo (VSS). Cada uno es un canal con mensajes
//! de la misma forma: se contesta devolviendo el recibido con lo cambiado.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::buses::vmbus::CanalVmbus;
use controlador::{Avisos, Causa, Fallo};

use crate::canal::Canal;

/// Tipos en el orden de memoria.
pub const LATIDO: [u8; 16] = [0x39, 0x4f, 0x16, 0x57, 0x15, 0x91, 0x78, 0x4e, 0xab, 0x55, 0x38, 0x2f, 0x3b, 0xd5, 0x42, 0x2d];
pub const APAGADO: [u8; 16] = [0x31, 0x60, 0x0b, 0x0e, 0x13, 0x52, 0x34, 0x49, 0x81, 0x8b, 0x38, 0xd9, 0x0c, 0xed, 0x39, 0xdb];
pub const HORA: [u8; 16] = [0x30, 0xe6, 0x27, 0x95, 0xae, 0xd0, 0x7b, 0x49, 0xad, 0xce, 0xe8, 0x0a, 0xb0, 0x17, 0x5c, 0xaf];
pub const KVP: [u8; 16] = [0xe7, 0xf4, 0xa0, 0xa9, 0x45, 0x5a, 0x96, 0x4d, 0xb8, 0x27, 0x8a, 0x84, 0x1e, 0x8c, 0x03, 0xe6];
pub const VSS: [u8; 16] = [0x29, 0x2e, 0xfa, 0x35, 0x23, 0xea, 0x36, 0x42, 0x96, 0xae, 0x3a, 0x6e, 0xba, 0xcb, 0xa4, 0x40];
pub const MEMORIA_DINAMICA: [u8; 16] =
    [0xdc, 0x74, 0x50, 0x52, 0x85, 0x89, 0xe2, 0x46, 0x80, 0x57, 0xa3, 0x07, 0xdc, 0x18, 0xa5, 0x02];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Servicio {
    Latido,
    Apagado,
    Hora,
    Kvp,
    Vss,
}

impl Servicio {
    pub fn de(tipo: [u8; 16]) -> Option<Servicio> {
        Some(match tipo {
            LATIDO => Servicio::Latido,
            APAGADO => Servicio::Apagado,
            HORA => Servicio::Hora,
            KVP => Servicio::Kvp,
            VSS => Servicio::Vss,
            _ => return None,
        })
    }

    pub fn nombre(self) -> &'static str {
        match self {
            Servicio::Latido => "latido",
            Servicio::Apagado => "apagado",
            Servicio::Hora => "hora",
            Servicio::Kvp => "intercambio de datos",
            Servicio::Vss => "copias de respaldo",
        }
    }

    /// La versión más alta de los mensajes que se habla: mayor y menor.
    fn version(self) -> u32 {
        match self {
            Servicio::Latido | Servicio::Apagado => 3,
            Servicio::Hora | Servicio::Kvp => 4,
            Servicio::Vss => 5,
        }
    }
}

/// La del marco de los mensajes.
const VERSION_DEL_MARCO: u32 = 3;
const NEGOCIAR: u16 = 0;
const TIPO_LATIDO: u16 = 1;
const TIPO_KVP: u16 = 2;
const TIPO_APAGADO: u16 = 3;
const TIPO_HORA: u16 = 4;
const TIPO_VSS: u16 = 5;
const BIEN: u32 = 0;
const FALLO: u32 = 0x8000_4005;
const NO_HAY_MAS: u32 = 0x8007_0103;
/// Banderas de la respuesta: transacción y respuesta.
const RESPUESTA: u8 = 1 | 4;
/// Desplazamientos: cabecera de tubería (8) y cabecera del mensaje (20).
const TIPO: usize = 12;
const LARGO: usize = 18;
const ESTADO: usize = 20;
const BANDERAS: usize = 25;
const CUERPO: usize = 28;
/// 100 ns entre 1601 y 1970.
const EPOCA_1970: u64 = 116_444_736_000_000_000;
/// Cuánto puede apartarse la hora antes de corregirla con una muestra.
const UMBRAL_NS: u64 = 100_000_000;
const ANILLO: usize = 16 * 1024;

const LARGO_DE_CLAVE: usize = 512;
const LARGO_DE_VALOR: usize = 2048;
/// Valores que se guardan de los que manda el anfitrión.
const MAX_VALORES: usize = 64;
const POOL_EXTERNO: u8 = 0;
const POOL_DEL_ANFITRION_AUTOMATICO: u8 = 2;
const KVP_LEER: u8 = 0;
const KVP_PONER: u8 = 1;
const KVP_BORRAR: u8 = 2;
const KVP_ENUMERAR: u8 = 3;
const TEXTO: u32 = 1;

const VSS_HAY_RESPALDO: u8 = 2;
const VSS_DATOS: u8 = 3;
const SIN_RECUPERACION_AUTOMATICA: u32 = 5;

pub struct Integracion {
    pub que: Servicio,
    pub instancia: [u8; 16],
    canal: Canal,
    version: u32,
    /// Lo que el anfitrión dejó en el intercambio de datos.
    valores: Vec<(String, String)>,
}

fn u16_de(d: &[u8], en: usize) -> u16 {
    d.get(en..en + 2).and_then(|b| b.try_into().ok()).map_or(0, u16::from_le_bytes)
}

fn u32_de(d: &[u8], en: usize) -> u32 {
    d.get(en..en + 4).and_then(|b| b.try_into().ok()).map_or(0, u32::from_le_bytes)
}

fn u64_de(d: &[u8], en: usize) -> u64 {
    d.get(en..en + 8).and_then(|b| b.try_into().ok()).map_or(0, u64::from_le_bytes)
}

fn poner(d: &mut [u8], en: usize, v: &[u8]) {
    if let Some(destino) = d.get_mut(en..en + v.len()) {
        destino.copy_from_slice(v);
    }
}

/// Un texto UTF-16 terminado en cero, de `largo` bytes como mucho.
fn leer_texto(d: &[u8], en: usize, largo: usize) -> String {
    let bytes = d.get(en..en + largo).unwrap_or_default();
    let unidades = bytes.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).take_while(|&u| u != 0);
    char::decode_utf16(unidades).map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER)).collect()
}

/// Escribe `texto` en UTF-16 con su cero en `maximo` bytes y devuelve cuántos ocupa.
fn escribir_texto(d: &mut [u8], en: usize, maximo: usize, texto: &str) -> u32 {
    let mut n = 0;
    for u in texto.encode_utf16().take(maximo / 2 - 1).chain([0]) {
        poner(d, en + n, &u.to_le_bytes());
        n += 2;
    }
    n as u32
}

/// Elige la versión más alta que no pase de `tope`; las versiones van con la
/// mayor en los 16 bits bajos.
fn elegir(ofrecidas: impl Iterator<Item = u32>, tope: u32) -> Option<u32> {
    let orden = |v: u32| v.rotate_left(16);
    ofrecidas.filter(|&v| orden(v) <= tope << 16).max_by_key(|&v| orden(v))
}

impl Integracion {
    pub fn abrir(que: Servicio, instancia: [u8; 16], mut canal: Canal, avisos: &Avisos, aviso: u32) -> Result<Integracion, Fallo> {
        canal.abrir(ANILLO, ANILLO, &[], avisos, aviso)?;
        Ok(Integracion { que, instancia, canal, version: 0, valores: Vec::new() })
    }

    pub fn describir(&self) -> String {
        let mut t = format!("{} (mensajes {}.{})", self.que.nombre(), self.version & 0xFFFF, self.version >> 16);
        for (clave, valor) in &self.valores {
            t.push_str(&format!("; {} = {}", clave, valor));
        }
        t
    }

    pub fn atender(&mut self) -> Result<(), Fallo> {
        while let Some(p) = self.canal.recibir()? {
            let mut m = p.datos;
            if m.len() < CUERPO {
                continue;
            }
            let mut despues = None;
            let estado = match u16_de(&m, TIPO) {
                NEGOCIAR => self.negociar(&mut m),
                TIPO_LATIDO if self.que == Servicio::Latido => {
                    let siguiente = u64_de(&m, CUERPO).wrapping_add(1);
                    poner(&mut m, CUERPO, &siguiente.to_le_bytes());
                    BIEN
                }
                TIPO_APAGADO if self.que == Servicio::Apagado => {
                    // Bit 0: forzado; 0 apagar, 2 reiniciar, 4 hibernar.
                    match u32_de(&m, CUERPO + 8) & !1 {
                        0 => {
                            despues = Some(false);
                            BIEN
                        }
                        2 => {
                            despues = Some(true);
                            BIEN
                        }
                        _ => FALLO,
                    }
                }
                TIPO_HORA if self.que == Servicio::Hora => {
                    self.poner_hora(&m)?;
                    BIEN
                }
                TIPO_KVP if self.que == Servicio::Kvp => self.intercambiar(&mut m),
                TIPO_VSS if self.que == Servicio::Vss => match m.get(CUERPO).copied() {
                    // No hay cómo congelar los sistemas de archivos: se dice.
                    Some(VSS_HAY_RESPALDO) => {
                        poner(&mut m, CUERPO + 8, &SIN_RECUPERACION_AUTOMATICA.to_le_bytes());
                        FALLO
                    }
                    Some(VSS_DATOS) => {
                        poner(&mut m, CUERPO + 8, &0u32.to_le_bytes());
                        BIEN
                    }
                    _ => FALLO,
                },
                _ => FALLO,
            };
            poner(&mut m, ESTADO, &estado.to_le_bytes());
            poner(&mut m, BANDERAS, &[RESPUESTA]);
            self.canal.enviar(p.transaccion, &m, false)?;
            if let Some(reiniciar) = despues {
                nv::anfitrion::pedir_apagado(reiniciar).map_err(|e| Fallo::sistema("Anfitrion (apagado)", e))?;
            }
        }
        Ok(())
    }

    fn negociar(&mut self, m: &mut Vec<u8>) -> u32 {
        let (marcos, mensajes) = (usize::from(u16_de(m, CUERPO)), usize::from(u16_de(m, CUERPO + 2)));
        let lista = CUERPO + 8;
        if marcos == 0 || mensajes == 0 || m.len() < lista + 4 * (marcos + mensajes) {
            return FALLO;
        }
        let version = |i: usize| u32_de(m, lista + 4 * i);
        let marco = elegir((0..marcos).map(version), VERSION_DEL_MARCO);
        let mensaje = elegir((marcos..marcos + mensajes).map(version), self.que.version());
        let (Some(marco), Some(mensaje)) = (marco, mensaje) else {
            return FALLO;
        };
        self.version = mensaje;
        poner(m, CUERPO, &1u16.to_le_bytes());
        poner(m, CUERPO + 2, &1u16.to_le_bytes());
        poner(m, lista, &marco.to_le_bytes());
        poner(m, lista + 4, &mensaje.to_le_bytes());
        poner(m, LARGO, &16u16.to_le_bytes());
        BIEN
    }

    fn poner_hora(&mut self, m: &[u8]) -> Result<(), Fallo> {
        // Desde la versión 4 las banderas van en otro sitio.
        let banderas = m.get(if self.version & 0xFFFF >= 4 { CUERPO + 16 } else { CUERPO + 24 }).copied().unwrap_or(0);
        let Some(ns) = u64_de(m, CUERPO).checked_sub(EPOCA_1970).and_then(|c| c.checked_mul(100)) else {
            return Ok(());
        };
        let umbral = match banderas {
            b if b & 1 != 0 => 0,
            b if b & 2 != 0 => UMBRAL_NS,
            _ => return Ok(()),
        };
        nv::anfitrion::fijar_hora(ns, umbral).map(drop).map_err(|e| Fallo::sistema("Anfitrion (hora)", e))
    }

    /// Las operaciones del intercambio de datos sobre los valores que se guardan
    /// y los que se cuentan.
    fn intercambiar(&mut self, m: &mut [u8]) -> u32 {
        let (operacion, pool) = (m.get(CUERPO).copied().unwrap_or(0xFF), m.get(CUERPO + 1).copied().unwrap_or(0xFF));
        let base = CUERPO + 4;
        match operacion {
            KVP_PONER | KVP_LEER => {
                // Tipo, largo de clave, largo de valor, clave y valor.
                let clave = leer_texto(m, base + 12, (u32_de(m, base + 4) as usize).min(LARGO_DE_CLAVE));
                if operacion == KVP_PONER {
                    let valor = leer_texto(m, base + 12 + LARGO_DE_CLAVE, (u32_de(m, base + 8) as usize).min(LARGO_DE_VALOR));
                    if pool != POOL_EXTERNO {
                        return FALLO;
                    }
                    self.valores.retain(|(c, _)| *c != clave);
                    if self.valores.len() >= MAX_VALORES {
                        return FALLO;
                    }
                    self.valores.push((clave, valor));
                    return BIEN;
                }
                let Some((_, valor)) = self.valores.iter().find(|(c, _)| *c == clave) else { return FALLO };
                let n = escribir_texto(m, base + 12 + LARGO_DE_CLAVE, LARGO_DE_VALOR, valor);
                poner(m, base, &TEXTO.to_le_bytes());
                poner(m, base + 8, &n.to_le_bytes());
                BIEN
            }
            KVP_BORRAR => {
                let clave = leer_texto(m, base + 4, (u32_de(m, base) as usize).min(LARGO_DE_CLAVE));
                self.valores.retain(|(c, _)| *c != clave);
                BIEN
            }
            KVP_ENUMERAR => {
                if pool != POOL_DEL_ANFITRION_AUTOMATICO {
                    return NO_HAY_MAS;
                }
                let propios = [
                    ("OSName", "Nuvarok"),
                    ("OSVersion", env!("CARGO_PKG_VERSION")),
                    ("ProcessorArchitecture", "x86_64"),
                ];
                let Some((clave, valor)) = propios.get(u32_de(m, base) as usize) else { return NO_HAY_MAS };
                // Índice, tipo, largo de clave, largo de valor, clave y valor.
                let n_clave = escribir_texto(m, base + 16, LARGO_DE_CLAVE, clave);
                let n_valor = escribir_texto(m, base + 16 + LARGO_DE_CLAVE, LARGO_DE_VALOR, valor);
                poner(m, base + 4, &TEXTO.to_le_bytes());
                poner(m, base + 8, &n_clave.to_le_bytes());
                poner(m, base + 12, &n_valor.to_le_bytes());
                BIEN
            }
            _ => FALLO,
        }
    }

    pub fn cerrar(&mut self) -> Result<(), Fallo> {
        self.canal.cerrar()
    }

    pub fn retirado(&self) -> bool {
        self.canal.retirado()
    }

    /// Un fallo que se cuenta sin dejar de atender.
    pub fn explicar(&self, f: Fallo) -> Fallo {
        if f.causa == Causa::Lleno {
            Fallo::nuevo(Causa::Lleno, format!("el servicio de {} no pudo contestar: anillo lleno", self.que.nombre()))
        } else {
            f.en(self.que.nombre())
        }
    }
}
