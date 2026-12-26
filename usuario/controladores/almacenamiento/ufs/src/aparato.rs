//! Lo que se le pregunta al aparato UFS: NOP, banderas, atributos y
//! descriptores, con las UPIU de consulta.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use controlador::{Causa, Fallo};

use crate::anfitrion::Anfitrion;
use crate::cola::{Cola, RESPUESTA, Via};

pub mod bandera {
    pub const INICIAR: u8 = 0x01;
    pub const ESCRITURA_RAPIDA: u8 = 0x0e;
    pub const VOLCAR_EN_HIBERN8: u8 = 0x10;
}

pub mod descriptor {
    pub const APARATO: u8 = 0x0;
    pub const UNIDAD: u8 = 0x2;
    pub const CADENA: u8 = 0x5;
    pub const GEOMETRIA: u8 = 0x7;
    pub const SALUD: u8 = 0x9;
}

mod consulta {
    pub const LEER_DESCRIPTOR: u8 = 0x1;
    pub const LEER_BANDERA: u8 = 0x5;
    pub const PONER_BANDERA: u8 = 0x6;
}

const LEER: u8 = 0x01;
const ESCRIBIR: u8 = 0x81;
const PLAZO_MS: u32 = 1_500;

fn intercambiar(anf: &Anfitrion, cola: &mut Cola, pedido: &[u8; 32], esperada: u8) -> Result<(), Fallo> {
    cola.orden.copiar_a(0, pedido);
    let ocs = cola.enviar(anf, Via::Ninguna, 0, PLAZO_MS)?;
    let mut h = [0u8; 8];
    cola.orden.copiar_de(RESPUESTA, &mut h);
    if ocs != 0 || h[0] != esperada {
        return Err(Fallo::protocolo(format!("UFS: OCS {:#x}, respuesta {:#04x} y se esperaba {:#04x}", ocs, h[0], esperada)));
    }
    Ok(())
}

pub fn nop(anf: &Anfitrion, cola: &mut Cola) -> Result<(), Fallo> {
    intercambiar(anf, cola, &[0; 32], 0x20)
}

/// Una consulta. Devuelve la respuesta entera (cabecera y datos).
#[allow(clippy::too_many_arguments)]
fn consultar(anf: &Anfitrion, cola: &mut Cola, funcion: u8, codigo: u8, idn: u8, indice: u8, largo: u16) -> Result<[u8; 32], Fallo> {
    let mut p = [0u8; 32];
    p[0] = 0x16;
    p[5] = funcion;
    p[12] = codigo;
    p[13] = idn;
    p[14] = indice;
    p[18..20].copy_from_slice(&largo.to_be_bytes());
    intercambiar(anf, cola, &p, 0x36)?;
    let mut r = [0u8; 32];
    cola.orden.copiar_de(RESPUESTA, &mut r);
    if r[6] != 0 {
        return Err(Fallo::nuevo(Causa::Rechazado, format!("UFS: consulta {:#x} de {:#04x} (índice {}): resultado {:#04x}", codigo, idn, indice, r[6])));
    }
    Ok(r)
}

pub fn leer_bandera(anf: &Anfitrion, cola: &mut Cola, idn: u8, indice: u8) -> Result<bool, Fallo> {
    let r = consultar(anf, cola, LEER, consulta::LEER_BANDERA, idn, indice, 0)?;
    Ok(r[23] & 1 != 0)
}

pub fn poner_bandera(anf: &Anfitrion, cola: &mut Cola, idn: u8, indice: u8) -> Result<(), Fallo> {
    consultar(anf, cola, ESCRIBIR, consulta::PONER_BANDERA, idn, indice, 0).map(|_| ())
}

pub fn leer_descriptor(anf: &Anfitrion, cola: &mut Cola, idn: u8, indice: u8) -> Result<Vec<u8>, Fallo> {
    let r = consultar(anf, cola, LEER, consulta::LEER_DESCRIPTOR, idn, indice, 255)?;
    let largo = usize::from(u16::from_be_bytes([r[18], r[19]])).min(255);
    let mut d = vec![0u8; largo];
    cola.orden.copiar_de(RESPUESTA + 32, &mut d);
    Ok(d)
}

pub fn octeto(d: &[u8], i: usize) -> u8 {
    d.get(i).copied().unwrap_or(0)
}

pub fn be32(d: &[u8], i: usize) -> u32 {
    u32::from_be_bytes([octeto(d, i), octeto(d, i + 1), octeto(d, i + 2), octeto(d, i + 3)])
}

/// Una cadena: UTF-16 en orden de red tras la cabecera.
pub fn cadena(anf: &Anfitrion, cola: &mut Cola, indice: u8) -> String {
    let Ok(d) = leer_descriptor(anf, cola, descriptor::CADENA, indice) else { return String::new() };
    let unidades = d.get(2..).unwrap_or(&[]).chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]]));
    let s: String = char::decode_utf16(unidades).map(|c| c.unwrap_or('?')).collect();
    String::from(s.trim_matches(|c: char| c == '\0' || c == ' '))
}
