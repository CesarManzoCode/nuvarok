//! El lenguaje del firmware de mwifiex: órdenes, elementos con etiqueta (TLV),
//! respuestas y avisos. Solo arma y lee bytes; no habla con ningún bus. Todo lo
//! que viene del aparato se mide antes de usarse.

use alloc::vec;
use alloc::vec::Vec;

use controlador::familias::wifi::{Banda, Mac, mhz_de, numero_de};

/// Cabecera de una orden: código, largo, número y resultado.
pub const CABECERA: usize = 8;
/// La respuesta repite el código con este bit.
const BIT_RESPUESTA: u16 = 0x8000;

pub mod orden {
    pub const ESPECIFICACION: u16 = 0x0003;
    pub const BUSCAR: u16 = 0x0006;
    pub const ASOCIAR: u16 = 0x0012;
    pub const MIB: u16 = 0x0016;
    pub const DESAUTENTICAR: u16 = 0x0024;
    pub const CONTROL_MAC: u16 = 0x0028;
    pub const DIRECCION_MAC: u16 = 0x004D;
    pub const DOMINIO: u16 = 0x005B;
    pub const CLAVES: u16 = 0x005E;
    pub const SENAL: u16 = 0x00A4;
    pub const INICIAR: u16 = 0x00A9;
    pub const PARAR: u16 = 0x00AA;
    pub const AP_CONFIGURAR: u16 = 0x00B0;
    pub const AP_ARRANCAR: u16 = 0x00B1;
    pub const AP_PARAR: u16 = 0x00B2;
    pub const AP_EXPULSAR: u16 = 0x00B5;
    pub const ADDBA_PEDIR: u16 = 0x00CE;
    pub const ADDBA_CONTESTAR: u16 = 0x00CF;
    pub const BUFER_TX: u16 = 0x00D9;
    pub const AMSDU: u16 = 0x00DF;
    pub const AHORRO: u16 = 0x00E4;
    pub const MODO_BSS: u16 = 0x00F7;
    pub const ANILLOS_PCIE: u16 = 0x00FA;
    pub const BUSCAR_EXTENDIDO: u16 = 0x0107;
    pub const POTENCIA_RF: u16 = 0x001E;
    pub const POTENCIA_ENVIO: u16 = 0x00D1;
    pub const AVISAR_GESTION: u16 = 0x010C;
    pub const QUEDARSE_EN_CANAL: u16 = 0x010D;
    pub const CONFIGURAR_11AC: u16 = 0x0112;
}

pub mod accion {
    pub const LEER: u16 = 0;
    pub const PONER: u16 = 1;
    pub const QUITAR: u16 = 4;
}

/// Bits de `CONTROL_MAC`.
pub mod control_mac {
    pub const RECIBIR: u32 = 0x01;
    pub const ENVIAR: u32 = 0x02;
    pub const WEP: u32 = 0x08;
    pub const ETHERNET_II: u32 = 0x10;
    pub const PROMISCUO: u32 = 0x80;
    pub const TODA_MULTIDIFUSION: u32 = 0x100;
}

pub mod aviso {
    pub const ENLACE_PERDIDO: u16 = 0x03;
    pub const DESAUTENTICADO: u16 = 0x08;
    pub const DESASOCIADO: u16 = 0x09;
    pub const DESPIERTO: u16 = 0x0A;
    pub const A_DORMIR: u16 = 0x0B;
    pub const MIC_MALO_GRUPO: u16 = 0x0D;
    pub const MIC_MALO_PROPIO: u16 = 0x0E;
    pub const AP_SALE: u16 = 0x2C;
    pub const AP_ENTRA: u16 = 0x2D;
    pub const ADDBA: u16 = 0x33;
    pub const DELBA: u16 = 0x34;
    pub const BUSQUEDA: u16 = 0x58;
    pub const VOLCADO: u16 = 0x73;
}

/// A qué interfaz del firmware va una orden o de cuál viene un aviso.
pub const BSS_ESTACION: u8 = 0;
pub const BSS_PUNTO: u8 = 1;

/// Modos de `MODO_BSS`.
pub const CONEXION_ESTACION: u8 = 0;
pub const CONEXION_PUNTO: u8 = 2;

/// Base de los elementos propios del firmware.
const PROPIO: u16 = 0x0100;

pub mod tlv {
    use super::PROPIO;
    pub const SSID: u16 = 0;
    pub const TASAS: u16 = 1;
    pub const CANAL_DS: u16 = 3;
    pub const PARAMETROS_CF: u16 = 4;
    pub const PAIS: u16 = 7;
    pub const HT: u16 = 45;
    pub const RSN: u16 = 48;
    pub const VHT_CAPACIDADES: u16 = 191;
    pub const VHT_OPERACION: u16 = 192;
    pub const MODO_OPERACION: u16 = 199;
    pub const DEL_FABRICANTE: u16 = 221;
    pub const CANALES: u16 = PROPIO + 1;
    pub const SONDAS: u16 = PROPIO + 2;
    pub const TAL_CUAL: u16 = PROPIO + 10;
    pub const SSID_BUSCADO: u16 = PROPIO + 18;
    pub const TIPO_AUTENTICACION: u16 = PROPIO + 31;
    pub const MAC_ESTACION: u16 = PROPIO + 32;
    pub const AP_PERIODO: u16 = PROPIO + 44;
    pub const AP_DTIM: u16 = PROPIO + 45;
    pub const AP_SSID_OCULTO: u16 = PROPIO + 48;
    pub const AP_PROTOCOLO: u16 = PROPIO + 64;
    pub const AP_AKM: u16 = PROPIO + 65;
    pub const CLAVE: u16 = PROPIO;
    pub const CANAL_BANDA: u16 = PROPIO + 42;
    pub const BUSQUEDA_RED: u16 = PROPIO + 86;
    pub const BUSQUEDA_DATOS: u16 = PROPIO + 87;
    pub const DORMIR: u16 = PROPIO + 114;
    pub const CIFRADO_PAREJA: u16 = PROPIO + 145;
    pub const CIFRADO_GRUPO: u16 = PROPIO + 146;
    pub const CLAVE_NUEVA: u16 = PROPIO + 156;
    pub const API: u16 = PROPIO + 199;
    pub const MODO_BSS: u16 = PROPIO + 206;
    pub const GRUPO_POTENCIA: u16 = PROPIO + 84;
    pub const MLME_DEL_EQUIPO: u16 = PROPIO + 307;
    pub const SAE_PWE: u16 = PROPIO + 339;
}

// --- Lectura segura ---------------------------------------------------------------------------------

pub fn u8_en(d: &[u8], en: usize) -> u8 {
    d.get(en).copied().unwrap_or(0)
}

pub fn le16(d: &[u8], en: usize) -> u16 {
    u16::from_le_bytes([u8_en(d, en), u8_en(d, en.saturating_add(1))])
}

pub fn le32(d: &[u8], en: usize) -> u32 {
    u32::from(le16(d, en)) | u32::from(le16(d, en.saturating_add(2))) << 16
}

pub fn le64(d: &[u8], en: usize) -> u64 {
    u64::from(le32(d, en)) | u64::from(le32(d, en.saturating_add(4))) << 32
}

pub fn mac_en(d: &[u8], en: usize) -> Option<Mac> {
    d.get(en..en.checked_add(6)?)?.try_into().ok()
}

/// Añade un elemento con etiqueta.
pub fn poner(v: &mut Vec<u8>, tipo: u16, datos: &[u8]) {
    let datos = datos.get(..datos.len().min(u16::MAX as usize)).unwrap_or(&[]);
    v.extend_from_slice(&tipo.to_le_bytes());
    v.extend_from_slice(&(datos.len() as u16).to_le_bytes());
    v.extend_from_slice(datos);
}

/// Recorre elementos con etiqueta; se detiene en el primero que no cabe.
pub fn etiquetas(mut d: &[u8]) -> impl Iterator<Item = (u16, &[u8])> {
    core::iter::from_fn(move || {
        if d.len() < 4 {
            return None;
        }
        let tipo = le16(d, 0);
        let largo = usize::from(le16(d, 2));
        let datos = d.get(4..4 + largo)?;
        d = d.get(4 + largo..).unwrap_or(&[]);
        Some((tipo, datos))
    })
}

/// Recorre elementos de 802.11 (identificador y largo de un byte).
pub fn elementos(mut d: &[u8]) -> impl Iterator<Item = (u8, &[u8])> {
    core::iter::from_fn(move || {
        let [id, largo, ..] = *d else { return None };
        let datos = d.get(2..2 + usize::from(largo))?;
        d = d.get(2 + usize::from(largo)..).unwrap_or(&[]);
        Some((id, datos))
    })
}

// --- Órdenes y respuestas ---------------------------------------------------------------------------

pub fn mensaje(codigo: u16, numero: u8, bss: u8, cuerpo: &[u8]) -> Vec<u8> {
    let largo = CABECERA.saturating_add(cuerpo.len()).min(u16::MAX as usize);
    let secuencia = u16::from(numero) | u16::from(bss & 0x0F) << 12;
    let mut m = Vec::with_capacity(largo);
    m.extend_from_slice(&codigo.to_le_bytes());
    m.extend_from_slice(&(largo as u16).to_le_bytes());
    m.extend_from_slice(&secuencia.to_le_bytes());
    m.extend_from_slice(&[0; 2]);
    m.extend_from_slice(cuerpo);
    m
}

pub struct Respuesta<'a> {
    pub codigo: u16,
    pub numero: u8,
    pub resultado: u16,
    pub cuerpo: &'a [u8],
}

pub fn respuesta(d: &[u8]) -> Option<Respuesta<'_>> {
    let codigo = le16(d, 0);
    if codigo & BIT_RESPUESTA == 0 {
        return None;
    }
    let largo = usize::from(le16(d, 2));
    Some(Respuesta {
        codigo: codigo & !BIT_RESPUESTA,
        numero: le16(d, 4) as u8,
        resultado: le16(d, 6),
        cuerpo: d.get(CABECERA..largo)?,
    })
}

/// La confirmación de que el equipo deja dormir al firmware.
pub fn confirmar_sueno() -> Vec<u8> {
    // Acción «confirmar» y que conteste.
    let mut c = Vec::from(5u16.to_le_bytes());
    c.extend_from_slice(&1u16.to_le_bytes());
    mensaje(orden::AHORRO, 0, BSS_ESTACION, &c)
}

// --- Lo que es el chip ------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default)]
pub struct Equipo {
    pub mac: Mac,
    pub antenas: u8,
    pub version: u32,
    pub capacidades: u32,
    pub ht: u32,
    /// Flujos: 0x11 uno, 0x22 dos.
    pub mcs: u8,
    /// Puerto tras el último de envío (solo SDIO).
    pub puerto_final: u16,
    /// Las claves van en el formato nuevo.
    pub claves_nuevas: bool,
    /// Capacidades VHT, y sus mapas de MCS (recibir abajo, enviar arriba).
    pub vht: u32,
    pub vht_mcs: u32,
}

/// Bits de `Equipo::capacidades`.
pub mod capacidad {
    pub const N: u32 = 1 << 11;
    pub const AC: u32 = 1 << 13;
}

/// Formar haces (SU y MU) y sus sondeos: el equipo no los usa.
const VHT_SIN_HACES: u32 = 1 << 11 | 1 << 19 | 1 << 20 | 0x7 << 16;
/// La tasa más alta con intervalo largo, en Mbit/s, por flujos (1 a 8) y MCS
/// máximo (7, 8 o 9).
const VHT_80: [[u16; 3]; 8] = [
    [292, 351, 390],
    [585, 702, 780],
    [877, 1053, 1170],
    [1170, 1404, 1560],
    [1462, 1755, 1950],
    [1755, 2106, 2106],
    [2047, 2457, 2730],
    [2340, 2808, 3120],
];
const VHT_160: [[u16; 3]; 8] = [
    [585, 702, 780],
    [1170, 1404, 1560],
    [1755, 2106, 2106],
    [2340, 2808, 3120],
    [2925, 3510, 3900],
    [3510, 4212, 4680],
    [4095, 4914, 5460],
    [4680, 5616, 6240],
];

impl Equipo {
    pub fn leer(c: &[u8]) -> Option<Equipo> {
        if c.len() < 63 {
            return None;
        }
        let mut e = Equipo {
            mac: mac_en(c, 8)?,
            antenas: (le16(c, 16) & 0x0F) as u8,
            version: le32(c, 18),
            capacidades: le32(c, 34),
            ht: le32(c, 38),
            mcs: u8_en(c, 42),
            puerto_final: le16(c, 43),
            claves_nuevas: false,
            vht: le32(c, 55),
            vht_mcs: le32(c, 59),
        };
        for (tipo, d) in etiquetas(c.get(63..).unwrap_or(&[])) {
            // Identificador 1: la versión de la orden de claves.
            if tipo == tlv::API && le16(d, 0) == 1 {
                e.claves_nuevas = u8_en(d, 2) == 2;
            }
        }
        Some(e)
    }

    /// Lleva la banda de 5 GHz (802.11a, bit 10).
    pub fn cinco_ghz(&self) -> bool {
        self.capacidades & 0x0400 != 0
    }

    pub fn flujos(&self) -> usize {
        usize::from(self.mcs & 0x0F).clamp(1, 4)
    }

    /// 802.11ac: solo a 5 GHz y sobre HT.
    pub fn con_vht(&self) -> bool {
        self.cinco_ghz() && self.capacidades & capacidad::N != 0 && self.capacidades & capacidad::AC != 0
    }

    /// El ancho mayor que admite, como lo cuenta el elemento de operación VHT:
    /// 1 es 80 MHz, 2 160 y 3 80+80.
    fn vht_ancho(&self) -> u8 {
        match self.vht >> 2 & 3 {
            0 => 1,
            1 => 2,
            2 => 3,
            _ => 0,
        }
    }

    /// La tasa más alta de un mapa de MCS (dos bits por flujo; 3 es ninguno).
    fn vht_maxima(&self, mapa: u16) -> u16 {
        let de = |flujo: u16| mapa >> (2 * flujo) & 3;
        let flujos = (0..8u16).rev().find(|n| de(*n) != 3).unwrap_or(0);
        let mcs = if de(flujos) == 3 { 2 } else { usize::from(de(flujos)) };
        let tabla = if self.vht >> 2 & 3 != 0 { &VHT_160 } else { &VHT_80 };
        tabla.get(usize::from(flujos)).and_then(|f| f.get(mcs)).copied().unwrap_or(0)
    }

    /// El cuerpo del elemento de capacidades VHT, recortado a lo que admita
    /// `red` si se va a asociar con ella (su elemento 191).
    pub fn capacidad_vht(&self, red: Option<&[u8]>) -> [u8; 12] {
        let comun = |propio: u16, suyo: u16| -> u16 {
            (0..8u16).fold(0u16, |m, n| {
                let (a, b) = (propio >> (2 * n) & 3, suyo >> (2 * n) & 3);
                m | (if a == 3 || b == 3 { 3 } else { a.min(b) }) << (2 * n)
            })
        };
        let mut recibir = self.vht_mcs as u16;
        let mut enviar = (self.vht_mcs >> 16) as u16;
        // Cada lado se compara con el mismo sentido que anuncia la red.
        if let Some(r) = red.filter(|r| r.len() >= 12) {
            recibir = comun(recibir, le16(r, 4));
            enviar = comun(enviar, le16(r, 8));
        }
        let mut v = [0u8; 12];
        let mut escribir = |en: usize, d: &[u8]| {
            if let Some(x) = v.get_mut(en..en + d.len()) {
                x.copy_from_slice(d);
            }
        };
        escribir(0, &(self.vht & !VHT_SIN_HACES).to_le_bytes());
        escribir(4, &recibir.to_le_bytes());
        escribir(6, &self.vht_maxima(recibir).to_le_bytes());
        escribir(8, &enviar.to_le_bytes());
        escribir(10, &self.vht_maxima(enviar).to_le_bytes());
        v
    }

    /// El cuerpo del elemento de capacidades HT que anuncia este chip.
    pub fn capacidad_ht(&self, ancho_40: bool) -> [u8; 26] {
        let tiene = |bit: u32| self.ht & (1 << bit) != 0;
        // Sin ahorro por cadenas (bits 2 y 3) y AMSDU corta.
        let mut info: u16 = 0x000C;
        let mut pon = |si: bool, bit: u16| {
            if si {
                info |= bit;
            }
        };
        pon(tiene(22), 0x0001); // LDPC
        pon(tiene(17) && ancho_40, 0x0002); // 40 MHz
        pon(tiene(29), 0x0010); // campo verde
        pon(tiene(23), 0x0020); // intervalo corto a 20
        pon(tiene(24) && ancho_40, 0x0040); // intervalo corto a 40
        pon(tiene(25), 0x0080); // STBC al enviar
        pon(tiene(8), 0x4000); // intolerante a 40
        info |= (self.flujos().min(3) as u16) << 8; // STBC al recibir
        let mut h = [0u8; 26];
        let mut escribir = |en: usize, d: &[u8]| {
            if let Some(x) = h.get_mut(en..en + d.len()) {
                x.copy_from_slice(d);
            }
        };
        escribir(0, &info.to_le_bytes());
        // A-MPDU de 64 KiB sin separación.
        escribir(2, &[0x03]);
        for flujo in 0..self.flujos() {
            escribir(3 + flujo, &[0xFF]);
        }
        if ancho_40 && tiene(17) {
            escribir(7, &[0x01]); // MCS 32
        }
        // El juego de MCS de envío está definido.
        escribir(15, &[0x01]);
        h
    }
}

// --- Redes encontradas ------------------------------------------------------------------------------

/// Lo que se recuerda de una red oída, para asociarse a ella.
#[derive(Clone, Debug)]
pub struct Red {
    pub bssid: Mac,
    pub mhz: u16,
    pub senal: i8,
    pub tsf: u64,
    pub intervalo: u16,
    pub capacidades: u16,
    pub elementos: Vec<u8>,
}

impl Red {
    pub fn elemento(&self, id: u8) -> Option<&[u8]> {
        elementos(&self.elementos).find(|e| e.0 == id).map(|e| e.1)
    }

    /// El elemento del fabricante que empieza con esos bytes.
    pub fn del_fabricante(&self, principio: &[u8]) -> Option<&[u8]> {
        elementos(&self.elementos).find(|e| e.0 == 221 && e.1.starts_with(principio)).map(|e| e.1)
    }

    /// La respuesta de sonda con que el servicio conoce la red.
    pub fn como_trama(&self, propia: Mac) -> Vec<u8> {
        let mut t = Vec::with_capacity(36 + self.elementos.len());
        t.extend_from_slice(&[0x50, 0, 0, 0]);
        t.extend_from_slice(&propia);
        t.extend_from_slice(&self.bssid);
        t.extend_from_slice(&self.bssid);
        t.extend_from_slice(&[0; 2]);
        t.extend_from_slice(&self.tsf.to_le_bytes());
        t.extend_from_slice(&self.intervalo.to_le_bytes());
        t.extend_from_slice(&self.capacidades.to_le_bytes());
        t.extend_from_slice(&self.elementos);
        t
    }
}

/// El canal que la propia red anuncia, por si no vino en el informe.
fn mhz_anunciado(elementos_de: &[u8]) -> Option<u16> {
    let de = |id: u8| elementos(elementos_de).find(|e| e.0 == id).and_then(|e| e.1.first().copied());
    let canal = de(3).or_else(|| de(61))?;
    mhz_de(if canal <= 14 { Banda::G2 } else { Banda::G5 }, canal)
}

/// Lee `bssid`, los campos fijos de una baliza y sus elementos.
fn red_de(d: &[u8], fijos: usize) -> Option<Red> {
    let elementos = d.get(fijos.checked_add(12)?..)?;
    Some(Red {
        bssid: mac_en(d, 0)?,
        mhz: mhz_anunciado(elementos).unwrap_or(0),
        senal: -100,
        tsf: le64(d, fijos),
        intervalo: le16(d, fijos + 8),
        capacidades: le16(d, fijos + 10),
        elementos: elementos.to_vec(),
    })
}

/// La respuesta de la búsqueda corta: tamaño, cuántas y cada red con su señal.
pub fn redes_de_respuesta(c: &[u8]) -> Vec<Red> {
    let largo = usize::from(le16(c, 0));
    let cuantas = usize::from(u8_en(c, 2));
    let mut resto = c.get(3..3usize.saturating_add(largo)).unwrap_or(&[]);
    let mut redes = Vec::new();
    for _ in 0..cuantas {
        let este = usize::from(le16(resto, 0));
        let Some(d) = resto.get(2..2 + este) else { break };
        // La señal va tras el BSSID, como dBm sin signo.
        if let Some(mut r) = red_de(d, 7) {
            r.senal = -(u8_en(d, 6).min(127) as i8);
            redes.push(r);
        }
        resto = resto.get(2 + este..).unwrap_or(&[]);
    }
    redes
}

/// El informe de la búsqueda extendida: cada red y, tras ella, dónde se oyó.
/// El segundo valor dice si vienen más.
pub fn redes_de_aviso(c: &[u8]) -> (Vec<Red>, bool) {
    let mas = u8_en(c, 0) != 0;
    let largo = usize::from(le16(c, 4));
    let datos = c.get(7..7usize.saturating_add(largo).min(c.len())).unwrap_or(&[]);
    let mut redes: Vec<Red> = Vec::new();
    for (tipo, d) in etiquetas(datos) {
        match tipo {
            tlv::BUSQUEDA_RED => redes.extend(red_de(d, 6)),
            tlv::BUSQUEDA_DATOS => {
                let Some(r) = redes.last_mut() else { continue };
                r.senal = (le16(d, 0) as i16).clamp(-127, 0) as i8;
                let banda = if u8_en(d, 5) & 0x0F == 0 { Banda::G2 } else { Banda::G5 };
                if let Some(mhz) = mhz_de(banda, u8_en(d, 6)) {
                    r.mhz = mhz;
                }
            }
            _ => {}
        }
    }
    (redes, mas)
}

// --- Buscar -----------------------------------------------------------------------------------------

/// Canales que admite cada orden de búsqueda corta y la extendida.
pub const CANALES_CORTA: usize = 4;
pub const CANALES_EXTENDIDA: usize = 38;
const MS_PASIVA: u16 = 110;
const MS_ACTIVA: u16 = 40;

#[derive(Clone, Copy, Debug)]
pub struct CanalBuscado {
    pub banda: u8,
    pub numero: u8,
    pub escuchar: bool,
}

pub struct Busqueda<'a> {
    pub canales: &'a [CanalBuscado],
    pub nombres: &'a [Vec<u8>],
    pub bssid: Mac,
    pub activa_ms: u16,
    pub pasiva_ms: u16,
}

fn elementos_de_busqueda(v: &mut Vec<u8>, b: &Busqueda<'_>) {
    let activa = !b.nombres.is_empty() && b.canales.iter().any(|c| !c.escuchar);
    if activa {
        poner(v, tlv::SONDAS, &2u16.to_le_bytes());
    }
    let mut lista = Vec::with_capacity(b.canales.len() * 7);
    for c in b.canales {
        let pasiva = c.escuchar || b.nombres.is_empty();
        let ms = if pasiva {
            if b.pasiva_ms == 0 { MS_PASIVA } else { b.pasiva_ms }
        } else if b.activa_ms == 0 {
            MS_ACTIVA
        } else {
            b.activa_ms
        };
        // Banda, número, modo (bit 0: solo escuchar) y tiempos mínimo y máximo.
        lista.extend_from_slice(&[c.banda, c.numero, u8::from(pasiva)]);
        lista.extend_from_slice(&ms.to_le_bytes());
        lista.extend_from_slice(&ms.to_le_bytes());
    }
    poner(v, tlv::CANALES, &lista);
    for n in b.nombres {
        let n = n.get(..n.len().min(32)).unwrap_or(&[]);
        // El primer byte es el largo máximo: 0 busca ese nombre, 32 cualquiera.
        let mut d = vec![if n.is_empty() { 32 } else { 0 }];
        d.extend_from_slice(n);
        poner(v, tlv::SSID_BUSCADO, &d);
    }
}

pub fn buscar_extendida(b: &Busqueda<'_>) -> Vec<u8> {
    let mut v = vec![0; 4];
    // Cualquier clase de red.
    poner(&mut v, tlv::MODO_BSS, &[3]);
    elementos_de_busqueda(&mut v, b);
    v
}

pub fn buscar_corta(b: &Busqueda<'_>) -> Vec<u8> {
    let mut v = vec![3];
    v.extend_from_slice(&b.bssid);
    elementos_de_busqueda(&mut v, b);
    v
}

// --- Asociarse --------------------------------------------------------------------------------------

/// Tasas propias de cada banda, en unidades de 500 kbit/s.
const TASAS_G2: [u8; 12] = [2, 4, 11, 22, 12, 18, 24, 36, 48, 72, 96, 108];
const TASAS_G5: [u8; 8] = [12, 18, 24, 36, 48, 72, 96, 108];

/// Las que comparten la red y el chip, con la marca de básica que ponga la red.
fn tasas_comunes(red: &Red) -> Vec<u8> {
    let propias: &[u8] = if red.mhz < 3000 { &TASAS_G2 } else { &TASAS_G5 };
    let suyas = red.elemento(1).unwrap_or(&[]).iter().chain(red.elemento(50).unwrap_or(&[]));
    let comunes: Vec<u8> = suyas.copied().filter(|t| propias.contains(&(t & 0x7F))).take(14).collect();
    if comunes.is_empty() { propias.to_vec() } else { comunes }
}

pub struct Asociacion<'a> {
    pub red: &'a Red,
    pub ssid: &'a [u8],
    /// Elementos de la petición que da el servicio (RSN, WPA y demás).
    pub elementos: &'a [u8],
    pub clave_compartida: bool,
    /// Las capacidades HT propias, si se va a usar 802.11n.
    pub ht: Option<[u8; 26]>,
    /// El chip, si además se va a usar 802.11ac.
    pub vht: Option<&'a Equipo>,
    /// La autenticación la hizo el equipo (SAE o el cambio rápido).
    pub mlme_del_equipo: bool,
    pub sae: bool,
}

/// El bit de la RSNXE con que un punto anuncia SAE por «hash a elemento».
const RSNXE_H2E: u8 = 0x20;

pub fn asociar(a: &Asociacion<'_>) -> Vec<u8> {
    let red = a.red;
    let canal = numero_de(red.mhz).unwrap_or(0);
    let mut v = Vec::with_capacity(256);
    v.extend_from_slice(&red.bssid);
    // Sin los bits que la estación no anuncia.
    v.extend_from_slice(&(red.capacidades & !0xDA00).to_le_bytes());
    v.extend_from_slice(&10u16.to_le_bytes());
    v.extend_from_slice(&red.intervalo.to_le_bytes());
    v.push(0);
    poner(&mut v, tlv::SSID, a.ssid.get(..a.ssid.len().min(32)).unwrap_or(&[]));
    poner(&mut v, tlv::CANAL_DS, &[canal]);
    poner(&mut v, tlv::PARAMETROS_CF, &[0; 6]);
    poner(&mut v, tlv::TASAS, &tasas_comunes(red));
    // 6 es el SAE de este firmware.
    let tipo: u16 = if a.sae && a.mlme_del_equipo { 6 } else { u16::from(a.clave_compartida) };
    poner(&mut v, tlv::TIPO_AUTENTICACION, &tipo.to_le_bytes());
    if a.sae
        && a.mlme_del_equipo
        && let Some(&x) = red.elemento(244).and_then(|e| e.first())
        && x & RSNXE_H2E != 0
    {
        poner(&mut v, tlv::SAE_PWE, &[x]);
    }
    if a.mlme_del_equipo {
        poner(&mut v, tlv::MLME_DEL_EQUIPO, &[1]);
    }
    for (id, d) in elementos(a.elementos) {
        if id == 48 || id == 221 {
            poner(&mut v, u16::from(id), d);
        } else {
            let mut entero = vec![id, d.len() as u8];
            entero.extend_from_slice(d);
            poner(&mut v, tlv::TAL_CUAL, &entero);
        }
    }
    let ht_de_la_red = red.elemento(45).is_some();
    let radio = u8::from(red.mhz >= 3000);
    let mut lugar = radio;
    if let Some(mut ht) = a.ht
        && ht_de_la_red
    {
        // El segundo canal de 40 MHz que anuncia la red: 1 arriba, 3 abajo.
        let segundo = red.elemento(61).map_or(0, |o| {
            let b = u8_en(o, 1);
            if b & 0x04 != 0 { b & 0x03 } else { 0 }
        });
        if segundo == 0 || ht[0] & 0x02 == 0 {
            ht[0] &= !0x42;
        } else {
            lugar |= segundo << 4;
        }
        poner(&mut v, tlv::HT, &ht);
    }
    if let Some(eq) = a.vht
        && a.ht.is_some()
        && ht_de_la_red
        && red.mhz >= 3000
        && let Some(suyas) = red.elemento(191)
    {
        poner(&mut v, tlv::VHT_CAPACIDADES, &eq.capacidad_vht(Some(suyas)));
        if let Some(o) = red.elemento(192).filter(|o| o.len() >= 5) {
            // El ancho, el menor de los dos; los centros, los de la red.
            let mut op = [0u8; 5];
            if let Some(x) = o.get(..5) {
                op.copy_from_slice(x);
            }
            op[0] = op[0].min(eq.vht_ancho());
            poner(&mut v, tlv::VHT_OPERACION, &op);
        }
        if let Some(m) = red.elemento(199).and_then(|e| e.first()) {
            poner(&mut v, tlv::MODO_OPERACION, &[*m]);
        }
    }
    let mut c = [0u8; 7];
    c[0] = lugar;
    c[1] = canal;
    poner(&mut v, tlv::CANALES, &c);
    // WMM, sin U-APSD.
    if red.del_fabricante(&[0x00, 0x50, 0xF2, 0x02]).is_some() {
        poner(&mut v, tlv::DEL_FABRICANTE, &[0x00, 0x50, 0xF2, 0x02, 0x00, 0x01, 0x00]);
    }
    v
}

// --- Punto de acceso --------------------------------------------------------------------------------

/// Canal y banda del punto de acceso; `segundo`: 1 el de arriba, 3 el de abajo.
pub struct Punto<'a> {
    pub ssid: &'a [u8],
    pub oculto: bool,
    pub mhz: u16,
    pub segundo: u8,
    pub periodo: u16,
    pub dtim: u8,
    /// Con WPA2-PSK y CCMP; el saludo lo hace el equipo.
    pub protegido: bool,
    pub ht: Option<[u8; 26]>,
}

pub fn configurar_punto(p: &Punto<'_>) -> Vec<u8> {
    let mut v = Vec::from(accion::PONER.to_le_bytes());
    poner(&mut v, tlv::SSID, p.ssid.get(..p.ssid.len().min(32)).unwrap_or(&[]));
    poner(&mut v, tlv::AP_SSID_OCULTO, &[u8::from(!p.oculto)]);
    let banda = u8::from(p.mhz >= 3000) | p.segundo << 4;
    poner(&mut v, tlv::CANAL_BANDA, &[banda, numero_de(p.mhz).unwrap_or(0)]);
    poner(&mut v, tlv::AP_PERIODO, &p.periodo.to_le_bytes());
    poner(&mut v, tlv::AP_DTIM, &[p.dtim]);
    if p.protegido {
        // PSK, con las claves a cargo del equipo (0x03).
        let mut akm = Vec::from(2u16.to_le_bytes());
        akm.extend_from_slice(&3u16.to_le_bytes());
        poner(&mut v, tlv::AP_AKM, &akm);
        // WPA2 y CCMP (0x08) de pareja y de grupo.
        poner(&mut v, tlv::CIFRADO_PAREJA, &[0x20, 0x00, 0x08, 0x00]);
        poner(&mut v, tlv::CIFRADO_GRUPO, &[0x08, 0x00]);
    }
    poner(&mut v, tlv::TIPO_AUTENTICACION, &[0]);
    // Sin seguridad (1) o WPA2 (0x20).
    let protocolo: u16 = if p.protegido { 0x20 } else { 0x01 };
    poner(&mut v, tlv::AP_PROTOCOLO, &protocolo.to_le_bytes());
    if let Some(ht) = p.ht {
        poner(&mut v, tlv::HT, &ht);
    }
    v
}

/// Activa o desactiva 802.11ac en el punto de acceso, antes de arrancarlo.
pub fn configurar_11ac_punto(vht: u32, activo: bool, ancho_80: bool) -> Vec<u8> {
    let mut v = Vec::from(accion::PONER.to_le_bytes());
    // Banda de 5 GHz y «solo el punto de acceso»; el bit 2 pide 80 MHz o más.
    let extra = if activo && ancho_80 { 3 | 1 << 2 } else { 3 };
    v.extend_from_slice(&[1 << 1, extra]);
    v.extend_from_slice(&vht.to_le_bytes());
    let mapa: u32 = if activo { 0xFFFA } else { 0xFFFF };
    v.extend_from_slice(&mapa.to_le_bytes());
    v.extend_from_slice(&mapa.to_le_bytes());
    v
}

// --- Potencia ---------------------------------------------------------------------------------------

/// Fija la potencia de envío de todas las tasas en `dbm`.
pub fn potencia(dbm: i8) -> Vec<u8> {
    let mut v = Vec::from(accion::PONER.to_le_bytes());
    v.extend_from_slice(&0u16.to_le_bytes());
    v.extend_from_slice(&1u32.to_le_bytes());
    let mut grupos = Vec::with_capacity(32);
    // Clase de modulación, primera y última tasa, y ancho de HT (0: 20, 1: 40):
    // DSSS, OFDM, y HT a cada ancho.
    for (clase, primera, ultima, ancho) in [(0x03u8, 0u8, 0x03u8, 0u8), (0x07, 0, 0x07, 0), (0x08, 0, 0x20, 0), (0x08, 0, 0x20, 1)] {
        // Sin escalones; la mínima y la máxima, la misma.
        grupos.extend_from_slice(&[clase, primera, ultima, 0, dbm as u8, dbm as u8, ancho, 0]);
    }
    poner(&mut v, tlv::GRUPO_POTENCIA, &grupos);
    v
}

/// Quedarse en un canal para autenticarse, o dejar de hacerlo.
pub fn quedarse(canal: Option<(u8, u8)>, ms: u32) -> Vec<u8> {
    let mut v = Vec::from(if canal.is_some() { accion::PONER } else { accion::QUITAR }.to_le_bytes());
    let (banda, numero) = canal.unwrap_or((0, 0));
    v.extend_from_slice(&[0, 0, banda, numero]);
    v.extend_from_slice(&ms.to_le_bytes());
    v
}

// --- Claves -----------------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ClaseClave {
    Wep,
    Tkip,
    Ccmp,
    Gestion,
}

pub struct NuevaClave<'a> {
    pub clase: ClaseClave,
    pub clave: &'a [u8],
    pub indice: u8,
    /// Difusión si es de grupo.
    pub mac: Mac,
    pub grupo: bool,
    /// Último número de paquete visto.
    pub rsc: u64,
    /// Es la que se usa para enviar (WEP).
    pub usada: bool,
}

/// La orden de poner una clave, en el formato que entienda el firmware.
pub fn clave(k: &NuevaClave<'_>, nuevas: bool, punto: bool) -> Vec<u8> {
    const MULTI: u16 = 0x01;
    const UNICA: u16 = 0x02;
    const ACTIVA: u16 = 0x04;
    const PREDETERMINADA: u16 = 0x08;
    const ENVIA: u16 = 0x10;
    const RECIBE: u16 = 0x20;
    const DE_GESTION: u16 = 0x400;
    let tipo: u8 = match k.clase {
        ClaseClave::Wep => 0,
        ClaseClave::Tkip => 1,
        ClaseClave::Ccmp => 2,
        ClaseClave::Gestion => 4,
    };
    let material = k.clave.get(..k.clave.len().min(32)).unwrap_or(&[]);
    let largo = (material.len() as u16).to_le_bytes();
    let pn = k.rsc.to_le_bytes();
    let mut v = Vec::from(accion::PONER.to_le_bytes());
    let mut d = Vec::with_capacity(52);
    if nuevas {
        let mut info = ACTIVA;
        let mut parametros = Vec::new();
        match k.clase {
            ClaseClave::Wep => {
                info |= MULTI | UNICA;
                if k.usada {
                    info |= PREDETERMINADA;
                }
                parametros.extend_from_slice(&largo);
                parametros.extend_from_slice(material);
                parametros.resize(15, 0);
            }
            ClaseClave::Gestion => {
                info |= DE_GESTION | RECIBE;
                parametros.extend_from_slice(pn.get(..6).unwrap_or(&[]));
                parametros.extend_from_slice(&largo);
                parametros.extend_from_slice(material);
                parametros.resize(24, 0);
            }
            ClaseClave::Tkip | ClaseClave::Ccmp => {
                info |= if k.grupo { MULTI | RECIBE } else { UNICA | ENVIA | RECIBE };
                if !k.grupo {
                    info |= PREDETERMINADA;
                }
                if k.grupo && punto {
                    info |= ENVIA;
                }
                parametros.extend_from_slice(&pn);
                parametros.extend_from_slice(&largo);
                parametros.extend_from_slice(material);
                parametros.resize(42, 0);
            }
        }
        d.extend_from_slice(&k.mac);
        d.extend_from_slice(&[k.indice, tipo]);
        d.extend_from_slice(&info.to_le_bytes());
        d.extend_from_slice(&parametros);
        poner(&mut v, tlv::CLAVE_NUEVA, &d);
    } else {
        let mut info = ACTIVA | if k.grupo { MULTI } else { UNICA };
        if k.clase == ClaseClave::Gestion {
            info |= DE_GESTION;
        }
        if k.clase == ClaseClave::Wep {
            info = ACTIVA | MULTI | UNICA;
        }
        d.extend_from_slice(&u16::from(tipo).to_le_bytes());
        d.extend_from_slice(&info.to_le_bytes());
        d.extend_from_slice(&largo);
        if k.clase == ClaseClave::Wep {
            d.extend_from_slice(&[k.indice, u8::from(k.usada)]);
        }
        d.extend_from_slice(material);
        poner(&mut v, tlv::CLAVE, &d);
        if punto {
            poner(&mut v, tlv::MAC_ESTACION, &k.mac);
        }
    }
    v
}

/// La orden de quitar las claves de una dirección.
pub fn quitar_clave(indice: u8, mac: Mac, nuevas: bool) -> Vec<u8> {
    let mut v = Vec::from(accion::QUITAR.to_le_bytes());
    let mut d = Vec::with_capacity(10);
    if nuevas {
        d.extend_from_slice(&mac);
        d.extend_from_slice(&[indice, 0]);
        d.extend_from_slice(&3u16.to_le_bytes());
        poner(&mut v, tlv::CLAVE_NUEVA, &d);
    } else {
        d.extend_from_slice(&[0; 4]);
        d.extend_from_slice(&[0; 2]);
        poner(&mut v, tlv::CLAVE, &d);
        poner(&mut v, tlv::MAC_ESTACION, &mac);
    }
    v
}
