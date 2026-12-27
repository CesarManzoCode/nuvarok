//! El bloque de intercambio con el firmware (FIB) y las órdenes que lleva.
//! Todos los enteros van en el orden de la máquina (little endian).

use alloc::vec;
use alloc::vec::Vec;

use controlador::pci::Tramo;
use hba::util::{pon8, pon16, pon32, pon_bytes};

/// Bytes de la cabecera.
pub const CABECERA: usize = 32;
/// Lo que ocupa una orden nativa entera.
pub const NATIVA: usize = 2048;
/// Dónde, dentro de la orden nativa, deja el firmware su respuesta.
pub const RESPUESTA_NATIVA: usize = NATIVA - 512;

/// Campos de la cabecera.
pub mod cab {
    pub const ESTADO: usize = 0;
    pub const ORDEN: usize = 4;
    pub const TIPO: usize = 6;
    pub const LARGO: usize = 8;
    pub const LARGO_EMISOR: usize = 10;
    pub const DIRECCION_EMISOR: usize = 12;
    pub const DIRECCION_RECEPTOR: usize = 16;
    pub const ASA: usize = 20;
}

pub const DEL_ANFITRION: u32 = 1 << 0;
pub const INICIADO: u32 = 1 << 2;
pub const VACIO: u32 = 1 << 3;
pub const ENVIADO_ANFITRION: u32 = 1 << 5;
pub const ESPERA_RESPUESTA: u32 = 1 << 7;
pub const PROCESADO_ANFITRION: u32 = 1 << 10;
pub const PRIORIDAD_NORMAL: u32 = 1 << 12;
pub const ASINCRONA: u32 = 1 << 13;
pub const RESPUESTA_RAPIDA: u32 = 1 << 19;
pub const NO_HAY_MAS_AVISOS: u32 = 1 << 21;

pub const MAGIA: u8 = 1;
pub const MAGIA_2: u8 = 4;

/// Órdenes de la cabecera.
pub const CONTENEDOR: u16 = 500;
pub const BRUTA: u16 = 502;
pub const BRUTA_2: u16 = 503;
pub const SCSI_32: u16 = 600;
pub const SCSI_64: u16 = 601;
pub const PEDIR_AVISO: u16 = 700;
pub const DATOS_ADAPTADOR: u16 = 703;
pub const DATOS_AMPLIADOS: u16 = 706;

/// Sub-órdenes de `CONTENEDOR`.
const LEER_BLOQUES: u32 = 7;
const ESCRIBIR_BLOQUES: u32 = 8;
const CONFIGURAR: u32 = 2;
const PEDIDO: u32 = 3;
const CERRAR_TODO: u32 = 5;
const NOMBRAR: u32 = 1;
const NOMBRAR_64: u32 = 22;
const NOMBRAR_BLOQUES: u32 = 30;
const CONTAR: u32 = 4;
const VACIAR_CACHE: u32 = 129;
const SISTEMA_DE_ARCHIVOS: u32 = 8;
const UNIDAD_FISICA: u32 = 9;
const INFORMAR_BUS: u32 = 9;
/// Pedir los sucesos.
pub const PEDIR_SUCESO: u32 = 200;

/// Funciones de una orden SCSI (SRB).
pub const SRB_EJECUTAR: u32 = 0;
pub const SRB_REINICIAR_APARATO: u32 = 0x13;

fn palabras(v: &[u32]) -> Vec<u8> {
    let mut b = vec![0u8; v.len() * 4];
    for (n, p) in v.iter().enumerate() {
        pon32(&mut b, n * 4, *p);
    }
    b
}

pub fn contar() -> Vec<u8> {
    palabras(&[CONFIGURAR, CONTAR])
}

#[derive(Clone, Copy)]
pub enum Nombre {
    Corto,
    Largo,
    Bloques,
}

pub fn nombrar(cual: Nombre, contenedor: u32) -> Vec<u8> {
    let orden = match cual {
        Nombre::Corto => NOMBRAR,
        Nombre::Largo => NOMBRAR_64,
        Nombre::Bloques => NOMBRAR_BLOQUES,
    };
    palabras(&[orden, SISTEMA_DE_ARCHIVOS, contenedor])
}

pub fn vaciar(contenedor: u32) -> Vec<u8> {
    // La cuenta es lo que mide la respuesta útil.
    palabras(&[CONFIGURAR, VACIAR_CACHE, contenedor, 0, 0, 0, 0, 16])
}

pub fn cerrar_todo() -> Vec<u8> {
    palabras(&[CERRAR_TODO, 0xffff_fffe])
}

/// Canales y objetivos físicos; contesta en el mismo sitio.
pub fn informar_bus() -> Vec<u8> {
    let mut b = palabras(&[PEDIDO, UNIDAD_FISICA, 1, 0, INFORMAR_BUS]);
    b.resize(52, 0);
    b
}

/// Lectura o escritura de un volumen con la interfaz de 64 bits de bloques y
/// tramos IEEE 1212 (series 7 y 8 y la comunicación de tipo 2).
pub fn bruta_2(contenedor: u16, lba: u64, bytes: u32, escribir: bool, forzada: bool, tramos: &[Tramo]) -> Vec<u8> {
    let mut b = vec![0u8; 32 + tramos.len() * 16];
    pon32(&mut b, 0, lba as u32);
    pon32(&mut b, 4, (lba >> 32) as u32);
    pon32(&mut b, 8, bytes);
    pon16(&mut b, 12, contenedor);
    let mut banderas: u16 = if escribir { 0 } else { 1 };
    if escribir && forzada {
        banderas |= 0x8;
    }
    banderas |= 0x2000;
    // «Conforme»: todos los del medio miden lo mismo.
    let nominal = tramos.get(1).map_or(0, |t| t.largo);
    if tramos.iter().skip(1).rev().skip(1).all(|t| t.largo == nominal) {
        banderas |= 0x10;
    }
    pon16(&mut b, 14, banderas);
    pon32(&mut b, 16, tramos.first().map_or(0, |t| t.largo as u32));
    pon32(&mut b, 20, nominal as u32);
    pon8(&mut b, 24, tramos.len() as u8);
    for (n, t) in tramos.iter().enumerate() {
        let d = 32 + n * 16;
        pon32(&mut b, d, t.bus as u32);
        pon32(&mut b, d + 4, (t.bus >> 32) as u32);
        pon32(&mut b, d + 8, t.largo as u32);
    }
    b
}

/// La orden bruta anterior (serie 6 y «mensajes» de las series 2 a 5).
pub fn bruta(contenedor: u16, lba: u64, bytes: u32, escribir: bool, forzada: bool, tramos: &[Tramo]) -> Vec<u8> {
    let mut b = vec![0u8; 24 + tramos.len() * 24];
    pon32(&mut b, 0, lba as u32);
    pon32(&mut b, 4, (lba >> 32) as u32);
    pon32(&mut b, 8, bytes);
    pon16(&mut b, 12, contenedor);
    let mut banderas: u16 = if escribir { 0 } else { 1 };
    if escribir && forzada {
        banderas |= 0x8;
    }
    pon16(&mut b, 14, banderas);
    pon32(&mut b, 20, tramos.len() as u32);
    for (n, t) in tramos.iter().enumerate() {
        let d = 24 + n * 24;
        pon32(&mut b, d + 8, t.bus as u32);
        pon32(&mut b, d + 12, (t.bus >> 32) as u32);
        pon32(&mut b, d + 16, t.largo as u32);
    }
    b
}

/// Lectura o escritura de bloques, para el firmware sin interfaz bruta.
pub fn bloques(contenedor: u32, lba: u32, bytes: u32, escribir: bool, tramos: &[Tramo]) -> Vec<u8> {
    let base = if escribir { 20 } else { 16 };
    let mut b = vec![0u8; base + 4 + tramos.len() * 8];
    pon32(&mut b, 0, if escribir { ESCRIBIR_BLOQUES } else { LEER_BLOQUES });
    pon32(&mut b, 4, contenedor);
    pon32(&mut b, 8, lba);
    pon32(&mut b, 12, bytes);
    pon32(&mut b, base, tramos.len() as u32);
    for (n, t) in tramos.iter().enumerate() {
        pon32(&mut b, base + 4 + n * 8, t.bus as u32);
        pon32(&mut b, base + 8 + n * 8, t.largo as u32);
    }
    b
}

pub struct Srb<'a> {
    pub funcion: u32,
    pub canal: u32,
    pub objetivo: u32,
    pub lun: u32,
    pub plazo_s: u32,
    /// 0x40 datos del aparato, 0x80 hacia él.
    pub banderas: u32,
    pub cdb: &'a [u8],
}

impl Srb<'_> {
    /// Con direcciones de 64 bits (`SCSI_64`) o de 32 (`SCSI_32`).
    pub fn armar(&self, tramos: &[Tramo], larga: bool) -> Vec<u8> {
        let paso = if larga { 12 } else { 8 };
        let mut b = vec![0u8; 56 + tramos.len() * paso];
        pon32(&mut b, 0, self.funcion);
        pon32(&mut b, 4, self.canal);
        pon32(&mut b, 8, self.objetivo);
        pon32(&mut b, 12, self.lun);
        pon32(&mut b, 16, self.plazo_s);
        pon32(&mut b, 20, self.banderas);
        pon32(&mut b, 24, tramos.iter().fold(0u32, |s, t| s.wrapping_add(t.largo as u32)));
        pon32(&mut b, 32, self.cdb.len().min(16) as u32);
        pon_bytes(&mut b, 36, &self.cdb[..self.cdb.len().min(16)]);
        pon32(&mut b, 52, tramos.len() as u32);
        for (n, t) in tramos.iter().enumerate() {
            let d = 56 + n * paso;
            pon32(&mut b, d, t.bus as u32);
            if larga {
                pon32(&mut b, d + 4, (t.bus >> 32) as u32);
                pon32(&mut b, d + 8, t.largo as u32);
            } else {
                pon32(&mut b, d + 4, t.largo as u32);
            }
        }
        b.truncate(56 + tramos.len() * paso);
        b
    }
}

/// Tramos que caben en la propia orden nativa y en total.
pub const NATIVA_DENTRO: usize = 28;
pub const NATIVA_TRAMOS: usize = 90;

/// Una orden SCSI directa a un disco (modo HBA de la serie 8). `bus` es la
/// dirección de la propia orden; devuelve también cuánto lee el firmware.
pub fn nativa(asa: u32, contexto: u32, cdb: &[u8], direccion: u8, bytes: u32, tramos: &[Tramo], bus: u64) -> (Vec<u8>, usize) {
    let fuera = tramos.len() > NATIVA_DENTRO;
    let primero = if fuera { 2 } else { 0 };
    let mut b = vec![0u8; 64 + (primero + tramos.len().max(1)) * 16];
    pon8(&mut b, 0, 0x40);
    pon8(&mut b, 1, direccion);
    pon32(&mut b, 4, asa);
    pon32(&mut b, 8, contexto);
    pon_bytes(&mut b, 16, &cdb[..cdb.len().min(16)]);
    pon32(&mut b, 40, bytes);
    let respuesta = bus.wrapping_add(RESPUESTA_NATIVA as u64);
    pon32(&mut b, 48, respuesta as u32);
    pon32(&mut b, 52, (respuesta >> 32) as u32);
    pon32(&mut b, 56, 512);
    for (n, t) in tramos.iter().enumerate() {
        let d = 64 + (primero + n) * 16;
        pon32(&mut b, d, t.bus as u32);
        pon32(&mut b, d + 4, (t.bus >> 32) as u32);
        pon32(&mut b, d + 8, t.largo as u32);
        if !fuera && n + 1 == tramos.len() {
            pon32(&mut b, d + 12, 0x4000_0000);
        }
    }
    let leidos = if fuera {
        let lista = bus.wrapping_add(64 + 2 * 16);
        pon32(&mut b, 64, lista as u32);
        pon32(&mut b, 68, (lista >> 32) as u32);
        pon32(&mut b, 76, 0x8000_0000);
        pon8(&mut b, 45, 1);
        64 + 16
    } else {
        pon8(&mut b, 45, tramos.len() as u8);
        64 + tramos.len() * 16
    };
    (b, leidos)
}

/// Reinicio de la unidad lógica de un disco en modo HBA.
pub fn reinicio_nativo(asa: u32, contexto: u32, bus: u64) -> Vec<u8> {
    let mut b = vec![0u8; 44];
    pon8(&mut b, 0, 0x41);
    pon8(&mut b, 2, 0x08);
    pon32(&mut b, 4, asa);
    pon32(&mut b, 16, contexto);
    let respuesta = bus.wrapping_add(RESPUESTA_NATIVA as u64);
    pon32(&mut b, 32, respuesta as u32);
    pon32(&mut b, 36, (respuesta >> 32) as u32);
    pon32(&mut b, 40, 512);
    b
}
