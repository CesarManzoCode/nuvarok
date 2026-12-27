//! El microcontrolador de la pantalla (DMC): se valida su firmware y se carga el
//! programa principal. Los estados DC no se habilitan, así que queda cargado y
//! quieto. Formato y rangos: I-090.

use alloc::format;
use alloc::vec::Vec;

use controlador::fallo::{Causa, Fallo};

use crate::chip::{Chip, Familia};
use crate::mmio::Mmio;

const DC_ESTADO_DEPURACION: u32 = 0x45520;
/// `DMC_EVT_CTL` y `DMC_EVT_HTP` del programa principal; ocho manejadores.
const EVT_CTL: u32 = 0x8f034;
const EVT_HTP: u32 = 0x8f004;
/// Tipo «flanco 0 a 1» y evento «falso»: el manejador no se dispara.
const EVT_APAGADO: u32 = 3 << 16 | 1 << 8;
const EVENTO_MILISEGUNDO: u32 = 0xbf;

pub struct Programa {
    inicio: u32,
    carga: Vec<u32>,
    mmio: Vec<(u32, u32)>,
}

fn corto() -> Fallo {
    Fallo::nuevo(Causa::Protocolo, "el firmware DMC está truncado")
}

fn raro(que: &str) -> Fallo {
    Fallo::nuevo(Causa::Protocolo, format!("el firmware DMC no se entiende: {que}"))
}

fn u32en(d: &[u8], i: usize) -> Result<u32, Fallo> {
    let b = i.checked_add(4).and_then(|f| d.get(i..f)).ok_or_else(corto)?;
    Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn u8en(d: &[u8], i: usize) -> Result<u8, Fallo> {
    d.get(i).copied().ok_or_else(corto)
}

/// El programa principal que hay en el archivo. De las variantes por revisión
/// de la pastilla solo se toma la genérica (`**`).
pub fn leer(datos: &[u8]) -> Result<Programa, Fallo> {
    // Cabecera CSS: 32 palabras, con su largo en la segunda.
    const CSS: usize = 128;
    if u32en(datos, 4)? as usize != CSS / 4 {
        return Err(raro("el largo de la cabecera CSS"));
    }
    let version = u8en(datos, CSS + 1)?;
    let maximo: usize = match version {
        1 => 20,
        2 => 32,
        _ => return Err(raro("la versión del paquete")),
    };
    let paquete = 16 + maximo * 12;
    if usize::from(u8en(datos, CSS)?) * 4 != paquete {
        return Err(raro("el largo del paquete"));
    }
    let entradas = (u32en(datos, CSS + 12)? as usize).min(maximo);
    let mut desplazamiento = None;
    for n in 0..entradas {
        let e = CSS + 16 + n * 12;
        // La versión 1 no numera: todo es del programa principal.
        let id = if version == 1 { 0 } else { u8en(datos, e + 1)? };
        let generica = u8en(datos, e + 2)? == b'*' && u8en(datos, e + 3)? == b'*';
        if id == 0 && generica {
            desplazamiento = Some(u32en(datos, e + 4)? as usize);
            break;
        }
    }
    let desplazamiento = desplazamiento.ok_or_else(|| raro("no trae una variante genérica del programa principal"))?;
    let base = desplazamiento.checked_mul(4).and_then(|d| d.checked_add(CSS + paquete)).ok_or_else(corto)?;
    if u32en(datos, base)? != 0x4040_3e3e {
        return Err(raro("la firma de la cabecera"));
    }
    let largo = usize::from(u8en(datos, base + 4)?);
    // (inicio, cuántos, direcciones, datos, máximo, bytes de cabecera, rango)
    let (inicio, cuantos, direcciones, valores, tope, cabecera, rango) = match u8en(datos, base + 5)? {
        1 => (0x8_0000, u32en(datos, base + 20)?, base + 24, base + 24 + 32, 8, 24 + 64 + 32 + 8, 0x8_0000..=0x8_ffff),
        3 => {
            let c = base + 20 + 4 + 36 + 32;
            (u32en(datos, base + 20)?, u32en(datos, c)?, c + 4, c + 4 + 80, 20, c - base + 4 + 160, 0x8_f000..=0x8_ffff)
        }
        _ => return Err(raro("la versión de la cabecera")),
    };
    // En la versión 1 el largo va en bytes; en la 3, en palabras.
    let dice = if u8en(datos, base + 5)? == 1 { largo } else { largo * 4 };
    if dice != cabecera || cuantos > tope {
        return Err(raro("el largo o las escrituras de la cabecera"));
    }
    let palabras = u32en(datos, base + 12)? as usize;
    let comienzo = base + cabecera;
    let fin = palabras.checked_mul(4).and_then(|b| b.checked_add(comienzo)).ok_or_else(corto)?;
    if palabras == 0 || fin > datos.len() {
        return Err(corto());
    }
    let ultimo = u64::from(inicio) + (palabras as u64) * 4 - 1;
    if !(0x8_0000..=0x8_6fff).contains(&inicio) || ultimo > 0x8_6fff {
        return Err(raro("la dirección de carga"));
    }
    let mut carga = Vec::with_capacity(palabras);
    for i in 0..palabras {
        carga.push(u32en(datos, comienzo + i * 4)?);
    }
    let mut mmio = Vec::new();
    for i in 0..cuantos as usize {
        let direccion = u32en(datos, direcciones + i * 4)?;
        if !rango.contains(&direccion) {
            return Err(raro("una escritura fuera de sus registros"));
        }
        mmio.push((direccion, u32en(datos, valores + i * 4)?));
    }
    Ok(Programa { inicio, carga, mmio })
}

pub fn cargar(m: &Mmio, chip: &Chip, p: &Programa) {
    if chip.pantalla >= 12 {
        for n in 0..8 {
            m.escribir(EVT_CTL + n * 4, EVT_APAGADO);
            m.escribir(EVT_HTP + n * 4, 0);
        }
    }
    for (i, &v) in p.carga.iter().enumerate() {
        m.escribir(p.inicio + i as u32 * 4, v);
    }
    for &(direccion, mut valor) in &p.mmio {
        let es_control = (EVT_CTL..EVT_CTL + 32).contains(&direccion);
        // En Tiger Lake el evento de cada milisegundo queda apagado.
        if es_control && chip.familia == Familia::TigerLake && valor >> 8 & 0xff == EVENTO_MILISEGUNDO {
            valor = valor & 1 << 31 | EVT_APAGADO;
        }
        m.escribir(direccion, valor);
    }
    m.cambiar(DC_ESTADO_DEPURACION, 0, 3);
    m.asentar(DC_ESTADO_DEPURACION);
}
