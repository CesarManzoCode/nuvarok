//! La interfaz del firmware de Broadcom: números de sus órdenes y la forma de
//! las estructuras que se le pasan y que devuelve. Todo en orden de red del
//! equipo (little endian).

use alloc::vec;
use alloc::vec::Vec;

use controlador::familias::wifi::{Banda, Cifrado, Clave, Mac, mhz_de, numero_de};

pub const VERSION: u32 = 1;
pub const SUBIR: u32 = 2;
pub const BAJAR: u32 = 3;
pub const INFRA: u32 = 20;
pub const BSSID: u32 = 23;
pub const PONER_SSID: u32 = 26;
pub const INTERVALO_BALIZA: u32 = 76;
pub const DTIM: u32 = 78;
pub const AHORRO: u32 = 86;
pub const DISOCIAR: u32 = 52;
pub const PUNTO_ACCESO: u32 = 118;
pub const MONITOR: u32 = 108;
pub const AUTORIZAR: u32 = 121;
pub const DESAUTORIZAR: u32 = 122;
pub const RSSI: u32 = 127;
pub const TIEMPO_CANAL: u32 = 185;
pub const TIEMPO_SIN_UNIR: u32 = 187;
pub const EXPULSAR: u32 = 201;
pub const TIEMPO_PASIVO: u32 = 258;
pub const LEER_VAR: u32 = 262;
pub const ESCRIBIR_VAR: u32 = 263;
pub const PMK: u32 = 268;

/// Bits de `wsec`.
pub const CON_WEP: u32 = 0x1;
pub const CON_TKIP: u32 = 0x2;
pub const CON_AES: u32 = 0x4;

/// Valores de `wpa_auth`.
pub const WPA_1X: u32 = 0x2;
pub const WPA_PSK: u32 = 0x4;
pub const WPA2_1X: u32 = 0x40;
pub const WPA2_PSK: u32 = 0x80;
pub const WPA2_1X_SHA256: u32 = 0x1000;
pub const WPA2_FT: u32 = 0x4000;
pub const WPA2_PSK_SHA256: u32 = 0x8000;
pub const WPA3_SAE: u32 = 0x40000;

/// La PMK es en realidad la contraseña.
pub const CONTRASENA: u16 = 1;

pub fn le16(d: &[u8], en: usize) -> Option<u16> {
    Some(u16::from_le_bytes(d.get(en..en.checked_add(2)?)?.try_into().ok()?))
}

pub fn le32(d: &[u8], en: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(en..en.checked_add(4)?)?.try_into().ok()?))
}

fn poner(d: &mut [u8], en: usize, valor: &[u8]) {
    if let Some(hueco) = d.get_mut(en..en.saturating_add(valor.len())) {
        hueco.copy_from_slice(valor);
    }
}

/// Una variable con nombre: el nombre, su NUL y los datos.
pub fn variable(nombre: &str, datos: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(nombre.len() + 1 + datos.len());
    v.extend_from_slice(nombre.as_bytes());
    v.push(0);
    v.extend_from_slice(datos);
    v
}

/// Una variable de un BSS que no es el primero: `bsscfg:`, el nombre, su NUL,
/// el índice del BSS y los datos.
pub fn variable_de_bss(nombre: &str, bss: u8, datos: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(12 + nombre.len() + datos.len());
    v.extend_from_slice(b"bsscfg:");
    v.extend_from_slice(nombre.as_bytes());
    v.push(0);
    v.extend_from_slice(&u32::from(bss).to_le_bytes());
    v.extend_from_slice(datos);
    v
}

/// El parámetro de una orden con forma `id, largo, valor` (`xtlv`), rellenado a
/// múltiplo de 4.
pub fn xtlv(id: u16, largo: u16) -> Vec<u8> {
    let mut v = vec![0u8; (usize::from(largo) + 4).next_multiple_of(4)];
    poner(&mut v, 0, &id.to_le_bytes());
    poner(&mut v, 2, &largo.to_le_bytes());
    v
}

/// Cómo codifica un chip sus canales (lo dice `VERSION`): los 802.11n de una
/// forma y los 802.11ac de otra.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Codigo {
    N,
    Ac,
}

/// El código de un canal de 20 MHz.
pub fn chanspec(codigo: Codigo, mhz: u16) -> Option<u16> {
    let numero = u16::from(numero_de(mhz)?);
    let alta = match (Banda::de_mhz(mhz)?, codigo) {
        (Banda::G2, Codigo::N) => 0x2000 | 0x0800 | 0x0300,
        (Banda::G5, Codigo::N) => 0x1000 | 0x0800 | 0x0300,
        (Banda::G2, Codigo::Ac) => 0x1000,
        (Banda::G5, Codigo::Ac) => 0xC000 | 0x1000,
        // Solo los chips de la codificación de 802.11ac tienen 6 GHz.
        (Banda::G6, Codigo::Ac) => 0x4000 | 0x1000,
        (Banda::G6, Codigo::N) => return None,
    };
    Some(alta | numero)
}

/// La frecuencia del canal primario de un código.
pub fn mhz_de_chanspec(codigo: Codigo, c: u16) -> Option<u16> {
    let centro = i32::from(c & 0xFF);
    // En números de canal: 10 MHz son 2.
    let (banda, corrido) = match codigo {
        Codigo::N => {
            let corrido = match (c & 0x0C00, c & 0x0300) {
                (0x0C00, 0x0100) => -2,
                (0x0C00, _) => 2,
                _ => 0,
            };
            (match c & 0x3000 {
                0x2000 => Banda::G2,
                0x1000 => Banda::G5,
                _ => return None,
            }, corrido)
        }
        Codigo::Ac => {
            let lado = i32::from((c & 0x0700) >> 8);
            let corrido = match c & 0x3800 {
                0x1800 => if lado == 0 { -2 } else { 2 },
                0x2000 => -6 + 4 * lado,
                0x2800 => -14 + 4 * lado,
                _ => 0,
            };
            (match c & 0xC000 {
                0x0000 => Banda::G2,
                0x4000 => Banda::G6,
                0xC000 => Banda::G5,
                _ => return None,
            }, corrido)
        }
    };
    mhz_de(banda, u8::try_from(centro + corrido).ok()?)
}

/// El número de canal del centro de un código.
pub fn numero_de_centro(c: u16) -> u16 {
    c & 0xFF
}

/// El ancho de un código, en MHz.
pub fn ancho_de_chanspec(codigo: Codigo, c: u16) -> Option<u16> {
    match (codigo, c) {
        (Codigo::N, c) => match c & 0x0C00 {
            0x0800 => Some(20),
            0x0C00 => Some(40),
            _ => None,
        },
        (Codigo::Ac, c) => match c & 0x3800 {
            0x1000 => Some(20),
            0x1800 => Some(40),
            0x2000 => Some(80),
            0x2800 => Some(160),
            _ => None,
        },
    }
}

/// Lo que el chip dice de una red que oyó.
pub struct Red<'a> {
    pub bssid: Mac,
    pub intervalo: u16,
    pub capacidades: u16,
    pub mhz: u16,
    pub senal: i8,
    pub ruido: i8,
    pub elementos: &'a [u8],
}

/// Una descripción de red del firmware (`bss_info`).
pub fn red(codigo: Codigo, d: &[u8]) -> Option<Red<'_>> {
    let largo = usize::try_from(le32(d, 4)?).ok()?;
    let d = d.get(..largo)?;
    let desde = usize::from(le16(d, 116)?);
    let cuantos = usize::try_from(le32(d, 120)?).ok()?;
    let elementos = d.get(desde..desde.checked_add(cuantos)?)?;
    let mhz = if *d.get(81)? != 0 {
        let canal = *d.get(88)?;
        // Los números de 6 GHz se repiten en las otras bandas: la banda la dice
        // el código.
        let banda = match mhz_de_chanspec(codigo, le16(d, 72)?).and_then(Banda::de_mhz) {
            Some(Banda::G6) => Banda::G6,
            _ if canal <= 14 => Banda::G2,
            _ => Banda::G5,
        };
        mhz_de(banda, canal)?
    } else {
        mhz_de_chanspec(codigo, le16(d, 72)?)?
    };
    let senal = le16(d, 78)? as i16;
    Some(Red {
        bssid: d.get(8..14)?.try_into().ok()?,
        intervalo: le16(d, 14)?,
        capacidades: le16(d, 16)?,
        mhz,
        senal: senal.clamp(-128, 0) as i8,
        ruido: *d.get(80)? as i8,
        elementos,
    })
}

/// La red como la respuesta a una sonda que el servicio sabe leer.
pub fn como_trama(red: &Red<'_>, propia: Mac) -> Vec<u8> {
    let mut t = Vec::with_capacity(36 + red.elementos.len());
    t.extend_from_slice(&[0x50, 0, 0, 0]);
    t.extend_from_slice(&propia);
    t.extend_from_slice(&red.bssid);
    t.extend_from_slice(&red.bssid);
    t.extend_from_slice(&[0; 2]);
    t.extend_from_slice(&[0; 8]);
    t.extend_from_slice(&red.intervalo.to_le_bytes());
    t.extend_from_slice(&red.capacidades.to_le_bytes());
    t.extend_from_slice(red.elementos);
    t
}

/// Lo que se le pide a una búsqueda.
pub struct Busqueda<'a> {
    /// Vacía: todos los canales.
    pub canales: &'a [u16],
    /// Vacía: solo se escucha.
    pub nombres: &'a [Vec<u8>],
    pub bssid: Mac,
    pub activa_ms: u32,
    pub pasiva_ms: u32,
}

fn ssid_en(d: &mut [u8], en: usize, ssid: &[u8]) {
    let ssid = ssid.get(..ssid.len().min(32)).unwrap_or(&[]);
    poner(d, en, &(ssid.len() as u32).to_le_bytes());
    poner(d, en.saturating_add(4), ssid);
}

/// El argumento de la variable `escan` en la versión 1 a 4 de los parámetros.
pub fn escan(version: u16, sync: u16, b: &Busqueda<'_>) -> Vec<u8> {
    // Dónde empiezan los parámetros y sus campos, por versión.
    let base = 8;
    let (cabecera, tipo, sondas, lista) = match version {
        1 => (0, 43, 44, 64),
        2 | 3 => (4, 48, 52, 72),
        _ => (4, 48, 56, 76),
    };
    let canales = b.canales.len().min(64);
    // Con uno solo, el nombre va en el campo principal y no en la cola.
    let extra: &[Vec<u8>] = if b.nombres.len() > 1 { b.nombres } else { &[] };
    let nombres_en = (lista + canales * 2 + 3) & !3;
    let largo = if extra.is_empty() { (lista + canales * 2 + 3) & !3 } else { nombres_en + extra.len().min(10) * 36 };
    let mut d = vec![0u8; base + largo];
    poner(&mut d, 0, &u32::from(version.clamp(1, 4)).to_le_bytes());
    poner(&mut d, 4, &1u16.to_le_bytes());
    poner(&mut d, 6, &sync.to_le_bytes());
    if version != 1 {
        poner(&mut d, base, &version.to_le_bytes());
        poner(&mut d, base + 2, &(largo as u16).to_le_bytes());
    }
    let p = base + cabecera;
    if let [uno] = b.nombres {
        ssid_en(&mut d, p, uno);
    }
    poner(&mut d, p + 36, &b.bssid);
    poner(&mut d, p + 42, &[2]);
    let pasiva = u8::from(b.nombres.is_empty());
    poner(&mut d, base + tipo, &[pasiva]);
    let tiempos = base + sondas;
    for (i, valor) in [u32::MAX, b.activa_ms, b.pasiva_ms, u32::MAX].into_iter().enumerate() {
        poner(&mut d, tiempos + 4 * i, &valor.to_le_bytes());
    }
    let cuantos = canales as u32 | (extra.len().min(10) as u32) << 16;
    poner(&mut d, tiempos + 16, &cuantos.to_le_bytes());
    for (i, c) in b.canales.iter().take(canales).enumerate() {
        poner(&mut d, base + lista + 2 * i, &c.to_le_bytes());
    }
    for (i, n) in extra.iter().take(10).enumerate() {
        ssid_en(&mut d, base + nombres_en + 36 * i, n);
    }
    d
}

/// Los parámetros de la variable `join`.
pub fn unirse(ssid: &[u8], bssid: Mac, canal: Option<u16>) -> Vec<u8> {
    let mut d = vec![0u8; if canal.is_some() { 70 } else { 68 }];
    ssid_en(&mut d, 0, ssid);
    poner(&mut d, 36, &[0xFF]);
    for en in [40, 44, 48, 52] {
        poner(&mut d, en, &u32::MAX.to_le_bytes());
    }
    poner(&mut d, 56, &bssid);
    if let Some(c) = canal {
        poner(&mut d, 64, &1u32.to_le_bytes());
        poner(&mut d, 68, &c.to_le_bytes());
    }
    d
}

/// Los de la orden `PONER_SSID`.
pub fn ssid_con_bssid(ssid: &[u8], bssid: Mac, canal: Option<u16>) -> Vec<u8> {
    let mut d = vec![0u8; if canal.is_some() { 50 } else { 48 }];
    ssid_en(&mut d, 0, ssid);
    poner(&mut d, 36, &bssid);
    if let Some(c) = canal {
        poner(&mut d, 44, &1u32.to_le_bytes());
        poner(&mut d, 48, &c.to_le_bytes());
    }
    d
}

/// La PMK, o la contraseña con `CONTRASENA` en `marcas`.
pub fn pmk(clave: &[u8], marcas: u16) -> Vec<u8> {
    let largo = clave.len().min(128);
    let mut d = vec![0u8; 132];
    poner(&mut d, 0, &(largo as u16).to_le_bytes());
    poner(&mut d, 2, &marcas.to_le_bytes());
    poner(&mut d, 4, clave.get(..largo).unwrap_or(&[]));
    d
}

/// La contraseña de SAE para la variable `sae_password`.
pub fn contrasena_sae(clave: &[u8]) -> Vec<u8> {
    let largo = clave.len().min(128);
    let mut d = vec![0u8; 130];
    poner(&mut d, 0, &(largo as u16).to_le_bytes());
    poner(&mut d, 2, clave.get(..largo).unwrap_or(&[]));
    d
}

/// Un valor y una dirección (`scb_val`): desautenticar, autorizar.
pub fn valor_y_mac(valor: u32, mac: Mac) -> [u8; 12] {
    let mut d = [0u8; 12];
    poner(&mut d, 0, &valor.to_le_bytes());
    poner(&mut d, 4, &mac);
    d
}

/// La variable `wsec_key` de una clave y los bits de `wsec` que pide. `None`: el
/// firmware no sabe ese cifrado. `peer` es la estación a la que pertenece.
pub fn clave(c: &Clave, peer: Option<Mac>, como_punto: bool) -> Option<(Vec<u8>, u32)> {
    let (algoritmo, bits) = match c.cifrado {
        Cifrado::Wep40 => (1u32, CON_WEP),
        Cifrado::Wep104 => (3, CON_WEP),
        Cifrado::Tkip => (2, CON_TKIP),
        Cifrado::Ccmp128 | Cifrado::BipCmac128 => (4, CON_AES),
        _ => return None,
    };
    if c.clave.len() > 32 {
        return None;
    }
    let mut d = vec![0u8; 164];
    poner(&mut d, 0, &u32::from(c.indice).to_le_bytes());
    poner(&mut d, 4, &(c.clave.len() as u32).to_le_bytes());
    poner(&mut d, 8, &c.clave);
    if c.cifrado == Cifrado::Tkip && !como_punto && c.clave.len() == 32 {
        // El firmware quiere las dos claves de Michael al revés.
        let (a, b) = (c.clave.get(16..24)?, c.clave.get(24..32)?);
        poner(&mut d, 8 + 16, b);
        poner(&mut d, 8 + 24, a);
    }
    poner(&mut d, 112, &algoritmo.to_le_bytes());
    let de_grupo = c.estacion.is_none();
    if (de_grupo && c.para_enviar) || bits == CON_WEP {
        // La clave con la que se envía.
        poner(&mut d, 116, &2u32.to_le_bytes());
    }
    if c.rsc != 0 {
        poner(&mut d, 132, &1u32.to_le_bytes());
        poner(&mut d, 140, &((c.rsc >> 16) as u32).to_le_bytes());
        poner(&mut d, 144, &(c.rsc as u16).to_le_bytes());
    }
    if let Some(mac) = peer {
        poner(&mut d, 156, &mac);
    }
    Some((d, bits))
}
