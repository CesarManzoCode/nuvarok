//! Los mensajes HTT de los 802.11ax y 802.11be: la versión, los anillos que
//! lleva el firmware y el alta y la baja de los pares.

use alloc::vec::Vec;

use crate::le::{Armado, o16, o32};
use crate::monitor;

/// Lo que es un anillo para el firmware.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Clase {
    /// Buffers del equipo para el MAC (`HOST_BUF`).
    BufEquipo,
    EstadoMonitor,
    BufMonitor,
    DescMonitor,
    DestinoMonitor,
    /// Buffers del equipo que el firmware reparte entre sus MAC.
    BufReparto,
    /// Lo que el MAC devuelve sin entregar (errores).
    Errores,
    /// Los dos del monitor de los 802.11be.
    BufMonitorBe,
    DestinoMonitorBe,
}

impl Clase {
    /// Su número en HTT.
    pub fn numero(self) -> u32 {
        match self {
            Clase::BufEquipo => 0,
            Clase::EstadoMonitor => 1,
            Clase::BufMonitor => 2,
            Clase::DescMonitor => 3,
            Clase::DestinoMonitor => 4,
            Clase::BufReparto => 5,
            Clase::Errores => 7,
            Clase::BufMonitorBe => 11,
            Clase::DestinoMonitorBe => 12,
        }
    }
}

/// Quién escribe el anillo y quién lo lee.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Via {
    HwASw = 0,
    SwAHw = 1,
    SwASw = 2,
}

/// Un anillo que se le presenta al firmware.
#[derive(Clone, Copy, Debug)]
pub struct AnilloFw {
    /// El MAC, desde 0.
    pub mac: u8,
    pub clase: Clase,
    pub via: Via,
    pub base: u64,
    /// Palabras de cada entrada.
    pub palabras: u16,
    pub entradas: u32,
    pub cabeza: u64,
    pub cola: u64,
    /// Dirección y dato del aviso MSI.
    pub msi: Option<(u64, u32)>,
    /// Entradas y µs que juntan un aviso.
    pub lote: u32,
    pub espera_us: u32,
    /// Avisar cuando queden menos; 0 para no avisar.
    pub umbral_bajo: u32,
}

/// Pide la versión de HTT del firmware. `metadatos_v2` además le dice que las
/// órdenes de envío llevan los metadatos de la segunda versión.
pub fn pedir_version(metadatos_v2: bool) -> Vec<u8> {
    let mut a = Armado::nuevo();
    a.u32(0);
    if metadatos_v2 {
        // Opción 5, de 4 bytes: versión 2.
        a.u32(5 | 4 << 8 | 2 << 16);
    }
    a.0
}

/// Qué TLV y qué tramas pone el MAC en los búferes de un anillo de recepción
/// (802.11be).
#[derive(Clone, Copy, Debug)]
pub struct Seleccion {
    pub mac: u8,
    pub clase: Clase,
    pub via: Via,
    /// Largo de cada búfer.
    pub bufer: u16,
    /// Largo del descriptor que precede a la trama y dónde quedan en él la
    /// cabecera copiada, `mpdu_start` y `msdu_end`.
    pub descriptor: u16,
    pub cabecera: u16,
    pub inicio_mpdu: u16,
    pub fin_msdu: u16,
    /// Las palabras de `mpdu_start` y `msdu_end` que se piden en el formato
    /// compacto; 0 para el completo.
    pub palabras_mpdu: u16,
    pub palabras_msdu: u32,
    /// Todo lo que se oiga, para el monitor.
    pub todo: bool,
}

pub fn seleccion(s: &Seleccion) -> Vec<u8> {
    let pdev = match s.via {
        Via::SwASw => u32::from(s.mac),
        _ => u32::from(s.mac) + 1,
    };
    let compacto = s.palabras_mpdu != 0 && s.palabras_msdu != 0;
    // Gestión, ninguna; de control, los BAR; de datos, todas. O todo.
    let grupos = if s.todo { monitor::TODAS } else { [0, 0, 1 << 24, 1 << 18 | 1 << 21 | 1 << 24] };
    let mut m = Armado::nuevo();
    // Valen los desplazamientos, y el monitor de recepción encendido.
    m.u32(0xc | (pdev & 0xff) << 8 | s.clase.numero() << 16 | 1 << 26 | 1 << 28)
        .u32(u32::from(s.bufer))
        .u32(grupos[0])
        .u32(grupos[1])
        .u32(grupos[2])
        .u32(grupos[3])
        // `mpdu_start`, la trama y `msdu_end`.
        .u32(1 << 0 | 1 << 2 | 1 << 3)
        .u32(u32::from(s.descriptor) | u32::from(s.cabecera) << 16)
        .u32(u32::from(s.inicio_mpdu) << 16)
        .u32(u32::from(s.fin_msdu))
        .u32(0)
        .u32(if compacto { 1 << 23 } else { 0 })
        .u32(0)
        .u32(0)
        .u32(if compacto { u32::from(s.palabras_mpdu) } else { 0 })
        .u32(if compacto { s.palabras_msdu & 0x1_ffff } else { 0 })
        .u32(0);
    m.0
}

/// Qué tramas y qué TLV recibe un anillo (802.11ax), con la disposición propia
/// del chip. Sin nada en `tramas` ni en `tlv` lo apaga.
pub fn filtro(mac: u8, clase: Clase, bufer: u16, tramas: [u32; 4], tlv: u32) -> Vec<u8> {
    let pdev = u32::from(mac) + 1;
    let mut m = Armado::nuevo();
    m.u32(0xc | pdev << 8 | clase.numero() << 16).u32(u32::from(bufer));
    for v in tramas {
        m.u32(v);
    }
    m.u32(tlv);
    m.0
}

pub fn anillo(a: &AnilloFw) -> Vec<u8> {
    // Los que tocan al hardware numeran los MAC desde 1.
    let pdev = match a.via {
        Via::SwASw => u32::from(a.mac),
        _ => u32::from(a.mac) + 1,
    };
    let palabras = u32::from(a.palabras);
    let largo = a.entradas.saturating_mul(palabras).min(0xffff);
    let mut ancho = largo | palabras << 16;
    if a.via == Via::SwAHw {
        // Sin contar las vueltas.
        ancho |= 1 << 25;
    }
    let lote = a.lote.saturating_mul(palabras).min(0x7fff);
    let (msi, dato) = a.msi.unwrap_or((0, 0));
    let mut m = Armado::nuevo();
    m.u32(0xb | (pdev & 0xff) << 8 | a.clase.numero() << 16 | (a.via as u32) << 24)
        .u64(a.base)
        .u32(ancho)
        .u64(a.cabeza)
        .u64(a.cola)
        .u64(msi)
        .u32(dato)
        .u32(lote | (a.espera_us >> 3).min(0xffff) << 16)
        .u32(a.umbral_bajo.saturating_mul(palabras) & 0xffff);
    m.0
}

/// Lo que el firmware le cuenta al equipo.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mensaje {
    Version { mayor: u8, menor: u8 },
    /// El par quedó con este número; `marca` y `par_hw` son los de su búsqueda
    /// por índice (0 si el firmware no los da).
    ParAlta { vdev: u8, par: u16, mac: [u8; 6], marca: u16, par_hw: u16 },
    ParBaja { par: u16 },
    Otro(u8),
}

pub fn leer(d: &[u8]) -> Option<Mensaje> {
    if d.len() < 4 {
        return None;
    }
    let info = o32(d, 0);
    let tipo = info as u8;
    Some(match tipo {
        0x00 => Mensaje::Version { mayor: (info >> 16) as u8, menor: (info >> 8) as u8 },
        0x03 | 0x1e => {
            if d.len() < 12 {
                return None;
            }
            let bajo = o32(d, 4).to_le_bytes();
            let alto = o16(d, 8).to_le_bytes();
            let mac = [bajo[0], bajo[1], bajo[2], bajo[3], alto[0], alto[1]];
            let largo = tipo == 0x1e && d.len() >= 16;
            Mensaje::ParAlta {
                vdev: (info >> 8) as u8,
                par: (info >> 16) as u16,
                mac,
                marca: if largo { o16(d, 12) } else { 0 },
                par_hw: if largo { o16(d, 10) } else { 0 },
            }
        }
        0x2b => {
            // Como el anterior, con el par del hardware y la marca en la
            // última palabra.
            if d.len() < 16 {
                return None;
            }
            let bajo = o32(d, 4).to_le_bytes();
            let alto = o16(d, 8).to_le_bytes();
            let mac = [bajo[0], bajo[1], bajo[2], bajo[3], alto[0], alto[1]];
            Mensaje::ParAlta { vdev: (info >> 8) as u8, par: (info >> 16) as u16, mac, marca: o16(d, 14), par_hw: o16(d, 12) }
        }
        0x04 | 0x1f => Mensaje::ParBaja { par: (info >> 16) as u16 },
        _ => Mensaje::Otro(tipo),
    })
}
