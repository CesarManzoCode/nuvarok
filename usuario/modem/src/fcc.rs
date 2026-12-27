//! El desbloqueo FCC: los módems que vienen con la radio bloqueada hasta que el
//! equipo lo pide. Solo lo publicado (los guiones de ModemManager, CC0, y
//! `xmm7360-pci`, BSD): qué módem, por dónde y con qué cuenta.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use cripto::sha256::sha256;

use crate::bytes::a_hex;
use crate::md5::md5;

/// Los tipos de versión de firmware de Foxconn (libqmi).
pub const FOXCONN_MCFG: u8 = 0;
pub const FOXCONN_APPS: u8 = 2;
/// El número que acompaña a la firma de Foxconn v2.
pub const FOXCONN_NUMERO: u8 = 48;

/// Los SHA-256 recortados de las cadenas de modelo que los fabricantes ponen
/// en SMBIOS (tipo 133), para cuando no se puede leer.
pub const HASH_LENOVO: [u8; 4] = [0x3d, 0xf8, 0xc7, 0x19];
pub const HASH_DW5931E: [u8; 4] = [0x49, 0x09, 0xb5, 0xa4];
pub const HASH_DW5823E: [u8; 4] = [0xbb, 0x23, 0xbe, 0x7f];
pub const HASH_DW5933E: [u8; 4] = [0x93, 0x55, 0x51, 0x46];

/// Cómo contesta cada módem de los que piden el reto por órdenes AT.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetoAt {
    /// Fibocom FM350: reto tal cual, respuesta en decimal.
    Fm350,
    /// Rolling RW101R: respuesta en hexadecimal y estado aparte.
    Rw101,
    /// Intel XMM7560 de Lenovo: reto y respuesta invertidos.
    Xmm7560,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Metodo {
    /// Sierra: una orden DMS de QMI.
    Dms,
    /// Foxconn SDX: DMS propio sobre QMI (o QMI sobre MBIM).
    Foxconn,
    /// Quectel: encender la radio por su servicio MBIM.
    Quectel,
    /// Servicio MBIM de autenticación mutua de Intel.
    Intel { hash: [u8; 4] },
    /// Con el resumen del modelo que dio el SMBIOS de este equipo, si lo dio.
    At(RetoAt, Option<[u8; 4]>),
    /// Intel XMM7360: el mismo reto que Intel, por sus llamadas XMMRPC.
    XmmRpc { hash: [u8; 4] },
}

/// La cadena de modelo que el fabricante del equipo pone en SMBIOS: la primera
/// de 14 caracteres en una estructura de tipo 133.
pub fn modelo_de_smbios(mut tabla: &[u8]) -> Option<&[u8]> {
    while let &[tipo, largo, ..] = tabla {
        let cadenas = tabla.get(usize::from(largo).max(4)..)?;
        // Las cadenas acaban con dos ceros.
        let fin = cadenas.windows(2).position(|p| p == [0, 0])?;
        if tipo == 133 {
            let primera = cadenas.split(|&b| b == 0).next().unwrap_or_default();
            if primera.len() == 14 {
                return Some(primera);
            }
        }
        if tipo == 127 {
            break;
        }
        tabla = cadenas.get(fin + 2..)?;
    }
    None
}

/// Qué desbloqueo pide el módem con ese identificador USB o PCI. `modelo`: la
/// cadena del SMBIOS de este equipo, que se prueba antes que las conocidas.
pub fn metodos(fabricante: u16, producto: u16, modelo: Option<&[u8]>) -> Vec<Metodo> {
    let equipo = modelo.map(hash_modelo);
    let m: &[Metodo] = match (fabricante, producto) {
        (0x105b, 0xe0ab | 0xe0c3) | (0x05c6, 0x90d5) => &[Metodo::Foxconn],
        (0x03f0, 0x4e1d) | (0x1199, 0x9079) | (0x413c, 0x81a3 | 0x81a8) => &[Metodo::Dms],
        (0x1eac, 0x1001 | 0x1004 | 0x1007 | 0x100d) | (0x2c7c, 0x030a | 0x0313 | 0x0314 | 0x0801 | 0x6008) => &[Metodo::Quectel],
        (0x8086, 0x7360) => &[Metodo::XmmRpc { hash: HASH_LENOVO }],
        (0x14c3, 0x4d75) => &[Metodo::At(RetoAt::Fm350, equipo)],
        (0x33f8, 0x01a4 | 0x01a8 | 0x01a9 | 0x0301 | 0x0302) => &[Metodo::At(RetoAt::Rw101, equipo)],
        // Lenovo por AT o Dell por MBIM: se prueba lo que el módem ofrezca.
        (0x8086, 0x7560) => &[Metodo::At(RetoAt::Xmm7560, equipo), Metodo::Intel { hash: HASH_DW5823E }],
        (0x14c0, 0x4d75) => &[Metodo::Intel { hash: HASH_DW5933E }],
        _ => &[],
    };
    let mut todos = Vec::new();
    for &m in m {
        // Los que llevan un resumen fijo se prueban antes con el de este equipo.
        match (m, equipo) {
            (Metodo::Intel { .. }, Some(hash)) => todos.push(Metodo::Intel { hash }),
            (Metodo::XmmRpc { .. }, Some(hash)) => todos.push(Metodo::XmmRpc { hash }),
            _ => {}
        }
        todos.push(m);
    }
    todos
}

/// Las cadenas de modelo que puede pedir cada reto AT, en el orden a probar.
pub fn hashes(tipo: RetoAt) -> &'static [[u8; 4]] {
    match tipo {
        RetoAt::Fm350 => &[HASH_LENOVO, HASH_DW5931E],
        RetoAt::Rw101 => &[HASH_LENOVO],
        RetoAt::Xmm7560 => &[HASH_LENOVO, HASH_DW5823E],
    }
}

/// El hash de una cadena de modelo leída de SMBIOS.
pub fn hash_modelo(cadena: &[u8]) -> [u8; 4] {
    let h = sha256(cadena);
    [h[0], h[1], h[2], h[3]]
}

fn resumen(reto: [u8; 4], hash: [u8; 4]) -> [u8; 4] {
    let mut d = [0u8; 8];
    d[..4].copy_from_slice(&reto);
    d[4..].copy_from_slice(&hash);
    hash_modelo(&d)
}

/// La respuesta del servicio de Intel: el reto viaja en sus 4 bytes y la
/// respuesta son los 4 primeros del resumen, también tal cual (como número, en
/// orden de menor a mayor).
pub fn respuesta_intel(reto: u32, hash: [u8; 4]) -> u32 {
    u32::from_le_bytes(resumen(reto.to_le_bytes(), hash))
}

/// El texto que va en `at+gtfcclockver=`.
pub fn respuesta_at(tipo: RetoAt, reto: u32, hash: [u8; 4]) -> String {
    match tipo {
        RetoAt::Fm350 => format!("{}", u32::from_be_bytes(resumen(reto.to_be_bytes(), hash))),
        RetoAt::Rw101 => format!("0x{}", a_hex(&resumen(reto.to_be_bytes(), hash)).to_ascii_lowercase()),
        RetoAt::Xmm7560 => format!("{}", u32::from_le_bytes(resumen(reto.to_le_bytes(), hash))),
    }
}

/// La firma de Foxconn v2: «salt» y el MD5 de versiones, IMEI, sal y «foxc».
/// A la versión de la configuración se le quitan sus dos últimos campos.
pub fn respuesta_foxconn(mcfg: &str, apps: &str, imei: &str) -> Option<String> {
    let corta = mcfg.rsplitn(3, '.').nth(2).unwrap_or(mcfg);
    if corta.is_empty() || apps.is_empty() || imei.is_empty() {
        return None;
    }
    let firmado = format!("{}{}{}saltfoxc", corta, apps, imei);
    Some(format!("salt{}", a_hex(&md5(firmado.as_bytes())).to_ascii_lowercase()))
}
