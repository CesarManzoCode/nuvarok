//! QRTR, el encaminador de mensajes de Qualcomm: lo que va por los canales
//! «IPCR» del MHI. Solo lo que usa un cliente de un servicio QMI.

use alloc::vec::Vec;

use crate::le::{Armado, o16, o32};

pub const DATOS: u32 = 1;
pub const HOLA: u32 = 2;
pub const SERVIDOR_NUEVO: u32 = 4;
pub const SERVIDOR_FUERA: u32 = 5;
pub const SEGUIR: u32 = 7;

pub const PUERTO_CONTROL: u32 = 0xffff_fffe;
const TODOS: u32 = 0xffff_ffff;
/// El nodo del equipo y el puerto de su único cliente.
const NODO: u32 = 1;
pub const PUERTO: u32 = 0x4000;

pub struct Paquete {
    pub tipo: u32,
    pub nodo: u32,
    pub puerto: u32,
    pub destino: u32,
    /// El otro lado pide que se le avise de que se leyó.
    pub confirmar: bool,
    pub datos: Vec<u8>,
}

fn armar(tipo: u32, origen: u32, nodo: u32, puerto: u32, datos: &[u8]) -> Vec<u8> {
    let mut m = Armado::default();
    m.u32(1).u32(tipo).u32(NODO).u32(origen).u32(0).u32(datos.len() as u32).u32(nodo).u32(puerto).bytes(datos).alinear(4);
    m.0
}

pub fn hola() -> Vec<u8> {
    let mut c = Armado::default();
    c.u32(HOLA).ceros(16);
    armar(HOLA, PUERTO_CONTROL, TODOS, PUERTO_CONTROL, &c.0)
}

/// Un mensaje de datos al servicio en `(nodo, puerto)`.
pub fn datos(nodo: u32, puerto: u32, carga: &[u8]) -> Vec<u8> {
    armar(DATOS, PUERTO, nodo, puerto, carga)
}

/// «Ya lo leí»: deja que el otro lado siga mandando.
pub fn seguir(nodo: u32, puerto: u32) -> Vec<u8> {
    let mut c = Armado::default();
    c.u32(SEGUIR).u32(NODO).u32(PUERTO).ceros(8);
    armar(SEGUIR, PUERTO_CONTROL, nodo, puerto, &c.0)
}

/// Lee un paquete con cabecera de versión 1 o 3.
pub fn leer(p: &[u8]) -> Option<Paquete> {
    let version = *p.first()?;
    let (tipo, nodo, puerto, destino, confirmar, inicio, largo) = match version {
        1 => {
            if p.len() < 32 {
                return None;
            }
            (o32(p, 4), o32(p, 8), o32(p, 12), o32(p, 28), o32(p, 16) != 0, 32usize, o32(p, 20) as usize)
        }
        3 => {
            if p.len() < 16 {
                return None;
            }
            let puerto = |v: u16| if v == 0xfffe { PUERTO_CONTROL } else { u32::from(v) };
            let opcional = usize::from(p[3]);
            (
                u32::from(p[1]),
                u32::from(o16(p, 8)),
                puerto(o16(p, 10)),
                puerto(o16(p, 14)),
                p[2] & 1 != 0,
                16 + opcional,
                o32(p, 4) as usize,
            )
        }
        _ => return None,
    };
    let datos = p.get(inicio..inicio.checked_add(largo)?)?.to_vec();
    Some(Paquete { tipo, nodo, puerto, destino, confirmar, datos })
}

/// El servicio anunciado en un mensaje `SERVIDOR_NUEVO`:
/// `(servicio, instancia, nodo, puerto)`.
pub fn servidor(d: &[u8]) -> Option<(u32, u32, u32, u32)> {
    (d.len() >= 20).then(|| (o32(d, 4), o32(d, 8), o32(d, 12), o32(d, 16)))
}
