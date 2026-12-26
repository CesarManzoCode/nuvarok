//! El WMI de los AR600x: órdenes y avisos del firmware *FullMAC*. Es distinto
//! del de ath10k en adelante (no usa TLV).

use alloc::vec::Vec;

use controlador::familias::wifi::Mac;
use qualcomm_wifi::le::{Armado, o16, o32};

// Órdenes.
pub const CONECTAR: u16 = 0x0001;
pub const DESCONECTAR: u16 = 0x0003;
pub const BUSCAR: u16 = 0x0007;
pub const PARAMETROS_BUSQUEDA: u16 = 0x0008;
pub const FILTRO_BSS: u16 = 0x0009;
pub const NOMBRE_SONDEADO: u16 = 0x000a;
pub const INTERVALO_ESCUCHA: u16 = 0x000b;
pub const MODO_ENERGIA: u16 = 0x0012;
pub const PONER_CLAVE: u16 = 0x0016;
pub const QUITAR_CLAVE: u16 = 0x0017;
pub const PMKID: u16 = 0x001a;
pub const POTENCIA: u16 = 0x001b;
pub const ELEMENTOS_APP: u16 = 0x003f;
pub const MLME_PUNTO: u16 = 0xf010;
pub const CONFIRMAR_PUNTO: u16 = 0xf00f;
pub const MARCO_RX: u16 = 0xf024;

// Avisos.
const LISTO: u16 = 0x1001;
const CONECTADO: u16 = 0x1002;
const DESCONECTADO: u16 = 0x1003;
const INFO_BSS: u16 = 0x1004;
const ERROR_ORDEN: u16 = 0x1005;
const REGION: u16 = 0x1006;
const MIC_TKIP: u16 = 0x1009;
const FIN_BUSQUEDA: u16 = 0x100a;
const PIDE_ADDBA: u16 = 0x1020;
const PIDE_DELBA: u16 = 0x1022;

pub const RED_INFRAESTRUCTURA: u8 = 0x01;
pub const RED_PUNTO: u8 = 0x10;

pub const AUTH_ABIERTA: u8 = 0x01;
pub const AUTH_COMPARTIDA: u8 = 0x02;

pub const MODO_NINGUNO: u8 = 0x01;
pub const MODO_WPA: u8 = 0x02;
pub const MODO_WPA2: u8 = 0x04;
pub const MODO_WPA_PSK: u8 = 0x08;
pub const MODO_WPA2_PSK: u8 = 0x10;

pub const CRIPTO_NINGUNA: u8 = 0x01;
pub const CRIPTO_WEP: u8 = 0x02;
pub const CRIPTO_TKIP: u8 = 0x04;
pub const CRIPTO_AES: u8 = 0x08;

pub const USO_PAREJA: u8 = 0x00;
pub const USO_GRUPO: u8 = 0x01;
pub const USO_ENVIO: u8 = 0x02;
/// `key_op_ctrl`: instalar y reiniciar los contadores.
const CLAVE_INICIAR: u8 = 0x03;

pub const FILTRO_NINGUNO: u8 = 0x00;
pub const FILTRO_TODOS: u8 = 0x01;
pub const FILTRO_SONDEADOS: u8 = 0x06;

pub const NOMBRE_DESACTIVADO: u8 = 0x00;
pub const NOMBRE_DADO: u8 = 0x01;
pub const NOMBRE_CUALQUIERA: u8 = 0x02;

pub const AHORRAR: u8 = 0x01;
pub const RENDIR: u8 = 0x02;

pub const TRAMA_BALIZA: u8 = 0;
pub const TRAMA_RESPUESTA_SONDA: u8 = 2;
pub const TRAMA_PEDIDO_ASOCIACION: u8 = 3;

pub const MLME_DESAUTENTICAR: u8 = 3;
pub const MLME_AUTORIZAR: u8 = 4;
pub const MLME_DESAUTORIZAR: u8 = 5;

/// Motivo de desconexión «lo pidió el equipo».
pub const MOTIVO_PEDIDO: u8 = 3;

/// La orden con su cabecera (identificador, interfaz y reservado).
pub fn orden(id: u16, interfaz: u8, cuerpo: &[u8]) -> Vec<u8> {
    let mut m = Armado::nuevo();
    m.u16(id).u16(u16::from(interfaz & 0x0f)).u16(0).bytes(cuerpo);
    m.0
}

/// Lo que dice el firmware de una conexión que se pide.
pub struct Perfil<'a> {
    pub tipo_red: u8,
    pub auth_80211: u8,
    pub modo: u8,
    pub pareja: u8,
    pub largo_pareja: u8,
    pub grupo: u8,
    pub largo_grupo: u8,
    pub ssid: &'a [u8],
    pub mhz: u16,
    pub bssid: Mac,
    pub banderas: u32,
}

pub fn conectar(p: &Perfil<'_>) -> Vec<u8> {
    let mut m = Armado::nuevo();
    let ssid = &p.ssid[..p.ssid.len().min(32)];
    m.u8(p.tipo_red).u8(p.auth_80211).u8(p.modo);
    m.u8(p.pareja).u8(p.largo_pareja).u8(p.grupo).u8(p.largo_grupo);
    m.u8(ssid.len() as u8).fijo(ssid, 32).u16(p.mhz).bytes(&p.bssid).u32(p.banderas).u8(0);
    m.0
}

/// `corta`: un barrido rápido sin interrumpir mucho la conexión.
pub fn buscar(corta: bool, permanencia_ms: u32, canales: &[u16]) -> Vec<u8> {
    let mut m = Armado::nuevo();
    let n = canales.len().min(32);
    m.u32(0).u32(0).u32(permanencia_ms).u32(0).u8(u8::from(corta)).u8(n as u8);
    for &c in &canales[..n] {
        m.u16(c);
    }
    m.0
}

pub fn filtro(modo: u8) -> Vec<u8> {
    let mut m = Armado::nuevo();
    m.u8(modo).u8(0).u16(0).u32(0);
    m.0
}

pub fn nombre_sondeado(indice: u8, modo: u8, ssid: &[u8]) -> Vec<u8> {
    let mut m = Armado::nuevo();
    let ssid = &ssid[..ssid.len().min(32)];
    m.u8(indice).u8(modo).u8(ssid.len() as u8).fijo(ssid, 32);
    m.0
}

pub fn clave(indice: u8, cripto: u8, uso: u8, material: &[u8], rsc: u64, mac: &Mac) -> Vec<u8> {
    let mut m = Armado::nuevo();
    let material = &material[..material.len().min(32)];
    m.u8(indice).u8(cripto).u8(uso).u8(material.len() as u8);
    m.u64(rsc).fijo(material, 32).u8(CLAVE_INICIAR).bytes(mac);
    m.0
}

pub fn elementos_app(trama: u8, elementos: &[u8]) -> Vec<u8> {
    let mut m = Armado::nuevo();
    let n = elementos.len().min(255);
    m.u8(trama).u8(n as u8).bytes(&elementos[..n]);
    m.0
}

pub fn pmkid(bssid: &Mac, id: Option<&[u8; 16]>) -> Vec<u8> {
    let mut m = Armado::nuevo();
    m.bytes(bssid).u8(u8::from(id.is_some()));
    m.fijo(id.map_or(&[][..], |i| &i[..]), 16);
    m.0
}

pub fn mlme(mac: &Mac, motivo: u16, que: u8) -> Vec<u8> {
    let mut m = Armado::nuevo();
    m.bytes(mac).u16(motivo).u8(que);
    m.0
}

/// Un aviso del firmware.
pub enum Aviso<'a> {
    Listo { version: u32, abi: u32, mac: Mac, fases: u8 },
    /// Conectada como estación: con los elementos pedidos y contestados.
    Conectada { mhz: u16, bssid: Mac, intervalo: u16, pedido: &'a [u8], respuesta: &'a [u8] },
    /// Como punto de acceso: empezó a andar (`bssid` propio) o entró una estación.
    Entra { mhz: u16, mac: Mac, pedido: &'a [u8] },
    Desconectada { estado: u16, bssid: Mac, motivo: u8, elementos: &'a [u8] },
    Bss { mhz: u16, baliza: bool, snr: u8, bssid: Mac, cuerpo: &'a [u8] },
    FinBusqueda { estado: u32 },
    MicTkip { grupo: bool },
    Error { orden: u16, codigo: u8 },
    Region { codigo: u32 },
    /// El punto pide agregar: hay que reordenar ese TID desde `inicio`.
    AbreBa { tid: u8, ventana: u8, inicio: u16, estado: u8 },
    CierraBa { tid: u8 },
    Otro(u16),
}

fn mac_en(d: &[u8], i: usize) -> Mac {
    let mut m = [0u8; 6];
    if let Some(b) = d.get(i..i + 6) {
        m.copy_from_slice(b);
    }
    m
}

/// Lee un aviso; `punto` dice si la interfaz es un punto de acceso y `propia`
/// su dirección. Devuelve el número de interfaz.
pub fn leer<'a>(m: &'a [u8], punto: impl Fn(u8) -> bool, propia: &Mac) -> Option<(u8, Aviso<'a>)> {
    if m.len() < 6 {
        return None;
    }
    let id = o16(m, 0);
    let interfaz = (o16(m, 2) & 0x0f) as u8;
    let d = &m[6..];
    let trozo = |desde: usize, largo: usize| -> &'a [u8] { d.get(desde..desde.saturating_add(largo)).unwrap_or(&[]) };
    let aviso = match id {
        LISTO if d.len() >= 15 => Aviso::Listo { version: o32(d, 0), abi: o32(d, 4), mac: mac_en(d, 8), fases: d[14] },
        CONECTADO if d.len() >= 19 => {
            let (baliza, pedido, respuesta) = (usize::from(d[16]), usize::from(d[17]), usize::from(d[18]));
            let ped = trozo(19 + baliza, pedido);
            let resp = trozo(19 + baliza + pedido, respuesta);
            if punto(interfaz) {
                // El de una estación lleva su dirección en el byte 2; el del
                // punto al empezar, la propia.
                if mac_en(d, 2) == *propia {
                    Aviso::Entra { mhz: o16(d, 0), mac: *propia, pedido: &[] }
                } else {
                    Aviso::Entra { mhz: 0, mac: mac_en(d, 2), pedido: ped }
                }
            } else {
                Aviso::Conectada { mhz: o16(d, 0), bssid: mac_en(d, 2), intervalo: o16(d, 10), pedido: ped, respuesta: resp }
            }
        }
        DESCONECTADO if d.len() >= 10 => Aviso::Desconectada {
            estado: o16(d, 0),
            bssid: mac_en(d, 2),
            motivo: d[8],
            elementos: trozo(10, usize::from(d[9])),
        },
        INFO_BSS if d.len() >= 12 => Aviso::Bss {
            mhz: o16(d, 0),
            // 1 es baliza y 2 respuesta a sonda.
            baliza: d[2] == 1,
            snr: d[3],
            bssid: mac_en(d, 4),
            cuerpo: &d[12..],
        },
        FIN_BUSQUEDA if d.len() >= 4 => Aviso::FinBusqueda { estado: o32(d, 0) },
        MIC_TKIP if d.len() >= 2 => Aviso::MicTkip { grupo: d[1] != 0 },
        ERROR_ORDEN if d.len() >= 3 => Aviso::Error { orden: o16(d, 0), codigo: d[2] },
        REGION if d.len() >= 4 => Aviso::Region { codigo: o32(d, 0) },
        PIDE_ADDBA if d.len() >= 5 => Aviso::AbreBa { tid: d[0], ventana: d[1], inicio: o16(d, 2), estado: d[4] },
        PIDE_DELBA if !d.is_empty() => Aviso::CierraBa { tid: d[0] },
        _ => Aviso::Otro(id),
    };
    Some((interfaz, aviso))
}
