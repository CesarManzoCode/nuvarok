//! Los mensajes de la red de Hyper-V: los de NVS, que van en el paquete de
//! VMBus, y los de RNDIS, que van en los búferes compartidos (I-084). Todo lo
//! que llega del anfitrión se lee comprobando largos y desplazamientos.

use alloc::vec::Vec;

/// Los mensajes de NVS miden siempre esto.
pub const NVS: usize = 40;

pub const NVS_INICIAR: u32 = 1;
pub const NVS_INICIADO: u32 = 2;
pub const NVS_INICIAR_NDIS: u32 = 100;
pub const NVS_CONECTAR_RECEPCION: u32 = 101;
pub const NVS_RECEPCION_CONECTADA: u32 = 102;
pub const NVS_SOLTAR_RECEPCION: u32 = 103;
pub const NVS_CONECTAR_ENVIO: u32 = 104;
pub const NVS_ENVIO_CONECTADO: u32 = 105;
pub const NVS_SOLTAR_ENVIO: u32 = 106;
pub const NVS_RNDIS: u32 = 107;
pub const NVS_RNDIS_RECIBIDO: u32 = 108;
pub const NVS_CONFIGURAR_NDIS: u32 = 125;
pub const NVS_BIEN: u32 = 1;
/// Las versiones de NVS, de la más nueva a la más vieja.
pub const VERSIONES: [u32; 6] = [0x60001, 0x60000, 0x50000, 0x40000, 0x30002, 0x00002];
pub const VERSION_2: u32 = 0x30002;
pub const VERSION_4: u32 = 0x40000;
pub const FIRMA_RECEPCION: u16 = 0xCAFE;
pub const FIRMA_ENVIO: u16 = 0xFACE;
pub const SIN_SECCION: u32 = u32::MAX;
/// Se le quita y pone la etiqueta de VLAN.
pub const CAPACIDAD_VLAN: u64 = 0x08;
pub const RNDIS_DE_DATOS: u32 = 0;
pub const RNDIS_DE_CONTROL: u32 = 1;

pub const PAQUETE: u32 = 1;
pub const INICIALIZADO: u32 = 0x8000_0002;
pub const CONSULTADO: u32 = 0x8000_0004;
pub const FIJADO: u32 = 0x8000_0005;
pub const ESTADO: u32 = 7;
pub const ESTADO_CONECTADO: u32 = 0x4001_000B;
pub const ESTADO_DESCONECTADO: u32 = 0x4001_000C;
pub const ESTADO_CAMBIO_DE_VELOCIDAD: u32 = 0x4001_0013;
pub const ESTADO_CAMBIO_DE_RED: u32 = 0x4001_0018;

pub const OID_TRAMA_MAXIMA: u32 = 0x0001_0106;
pub const OID_VELOCIDAD: u32 = 0x0001_0107;
pub const OID_FILTRO: u32 = 0x0001_010E;
pub const OID_CONEXION: u32 = 0x0001_0114;
pub const OID_MAC: u32 = 0x0101_0101;
pub const OID_FIJAR_AYUDAS: u32 = 0xFC01_020C;
pub const OID_AYUDAS_DEL_CHIP: u32 = 0xFC01_020D;

pub const FILTRO_PROPIAS: u32 = 0x01;
pub const FILTRO_TODOS_LOS_GRUPOS: u32 = 0x04;
pub const FILTRO_DIFUSION: u32 = 0x08;
pub const FILTRO_PROMISCUO: u32 = 0x20;

pub const INFO_SUMA: u32 = 0;
pub const INFO_PARTIR: u32 = 2;
pub const INFO_VLAN: u32 = 6;
/// La cabecera de un paquete de datos, antes de sus anotaciones.
const CABECERA: usize = 44;
const ANOTACION: usize = 16;

pub fn u32_de(d: &[u8], en: usize) -> u32 {
    d.get(en..en + 4).and_then(|b| b.try_into().ok()).map_or(0, u32::from_le_bytes)
}

fn palabras(v: &[u32]) -> Vec<u8> {
    v.iter().flat_map(|p| p.to_le_bytes()).collect()
}

/// Un mensaje de NVS con sus palabras tras el tipo.
pub fn nvs(tipo: u32, campos: &[u32]) -> [u8; NVS] {
    let mut m = [0u8; NVS];
    for (i, p) in core::iter::once(&tipo).chain(campos).take(NVS / 4).enumerate() {
        m[4 * i..4 * i + 4].copy_from_slice(&p.to_le_bytes());
    }
    m
}

/// La configuración de NDIS: MTU con la cabecera Ethernet y lo que se pide.
pub fn configurar_ndis(mtu: u32, capacidades: u64) -> [u8; NVS] {
    // Tipo, MTU, reservado y las capacidades sin alinear.
    nvs(NVS_CONFIGURAR_NDIS, &[mtu, 0, capacidades as u32, (capacidades >> 32) as u32])
}

pub fn inicializar(pedido: u32) -> Vec<u8> {
    // Versión 1.0 y el mayor mensaje que se acepta del anfitrión.
    palabras(&[2, 24, pedido, 1, 0, 0x4000])
}

pub fn consultar(pedido: u32, oid: u32, datos: &[u8]) -> Vec<u8> {
    // Hyper-V exige el desplazamiento aunque no haya datos.
    let mut m = palabras(&[4, 28 + datos.len() as u32, pedido, oid, datos.len() as u32, 20, 0]);
    m.extend_from_slice(datos);
    m
}

pub fn fijar(pedido: u32, oid: u32, datos: &[u8]) -> Vec<u8> {
    let mut m = palabras(&[5, 28 + datos.len() as u32, pedido, oid, datos.len() as u32, 20, 0]);
    m.extend_from_slice(datos);
    m
}

pub fn parar(pedido: u32) -> Vec<u8> {
    palabras(&[3, 12, pedido])
}

/// Los datos que contestó una consulta.
pub fn respuesta(m: &[u8]) -> &[u8] {
    let (largo, desde) = (u32_de(m, 16) as usize, u32_de(m, 20) as usize);
    let desde = desde.saturating_add(8);
    m.get(desde..desde.saturating_add(largo)).unwrap_or_default()
}

/// Una trama envuelta, con sus anotaciones (tipo y valor).
pub fn paquete(anotaciones: &[(u32, u32)], datos: &[u8]) -> Vec<u8> {
    let infos = anotaciones.len() * ANOTACION;
    let todo = CABECERA + infos + datos.len();
    let mut m = Vec::with_capacity(todo);
    // Los desplazamientos se cuentan desde el tercer campo.
    let cabecera = [
        PAQUETE,
        todo as u32,
        (CABECERA + infos - 8) as u32,
        datos.len() as u32,
        0,
        0,
        0,
        (CABECERA - 8) as u32,
        infos as u32,
        0,
        0,
    ];
    m.extend_from_slice(&palabras(&cabecera));
    for &(tipo, valor) in anotaciones {
        m.extend_from_slice(&palabras(&[ANOTACION as u32, tipo, 12, valor]));
    }
    m.extend_from_slice(datos);
    m
}

pub struct Recibida<'a> {
    pub datos: &'a [u8],
    /// Las banderas de la suma, si las puso.
    pub suma: Option<u32>,
    /// La etiqueta de VLAN, en el orden de la trama (TCI).
    pub vlan: Option<u16>,
}

/// La trama de un paquete recibido; `None` si está mal formado.
pub fn leer_paquete(m: &[u8]) -> Option<Recibida<'_>> {
    let todo = u32_de(m, 4) as usize;
    let m = m.get(..todo).filter(|m| m.len() >= CABECERA)?;
    let desde = (u32_de(m, 8) as usize).checked_add(8)?;
    let datos = m.get(desde..desde.checked_add(u32_de(m, 12) as usize)?)?;
    let (mut suma, mut vlan) = (None, None);
    let mut en = (u32_de(m, 28) as usize).checked_add(8)?;
    let fin = en.checked_add(u32_de(m, 32) as usize)?;
    if fin > en && fin <= m.len() {
        while en + 12 <= fin {
            let largo = u32_de(m, en) as usize;
            let tipo = u32_de(m, en + 4);
            let valor = (u32_de(m, en + 8) as usize).checked_add(en)?;
            if largo < 12 || largo > fin - en {
                return None;
            }
            // El bit alto marca las internas.
            if valor + 4 <= en + largo {
                match tipo {
                    INFO_SUMA => suma = Some(u32_de(m, valor)),
                    INFO_VLAN => {
                        // Prioridad, CFI e identificador, en ese orden.
                        let v = u32_de(m, valor);
                        let tci = ((v >> 4) & 0xFFF) | ((v & 8) << 9) | ((v & 7) << 13);
                        vlan = Some(tci as u16);
                    }
                    _ => {}
                }
            }
            en += largo;
        }
    }
    Some(Recibida { datos, suma, vlan })
}

/// La anotación de VLAN de una etiqueta.
pub fn anotacion_vlan(tci: u16) -> u32 {
    let t = u32::from(tci);
    (t >> 13) | ((t >> 9) & 8) | ((t & 0xFFF) << 4)
}
