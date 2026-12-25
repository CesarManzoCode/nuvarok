//! Lectura de la instrucción que el invitado estaba ejecutando.
//!
//! VT-x no deja los bytes de la instrucción en una salida, así que para
//! decodificar una escritura a una trampa el núcleo recorre las tablas del
//! invitado (SDM vol. 3, capítulo 5) y los lee de su memoria. El procesador
//! acaba de traer esa instrucción: aquí solo se traduce, sin comprobar permisos.

use comun::llamadas::Error;

use super::super::decodificar::Modo;
use super::super::maquina::Maquina;
use super::estado::{CS, Estado};
use crate::cpu::registros::{cr0, cr4};
use crate::memoria::PAGINA;

const PRESENTE: u64 = 1 << 0;
const GRANDE: u64 = 1 << 7;
const DIRECCION: u64 = 0x000F_FFFF_FFFF_F000;
/// Mayor largo de una instrucción x86.
pub const LARGO_MAXIMO: usize = 15;

/// Lee hasta 15 bytes de la instrucción actual del invitado. Devuelve cuántos
/// leyó (0 si no se pudo). Puede dormir.
pub fn leer_instruccion(maquina: &Maquina, e: &Estado, destino: &mut [u8; LARGO_MAXIMO]) -> Result<usize, Error> {
    let lineal = if e.modo() == Modo::Bits64 {
        e.rip
    } else {
        e.segmentos[CS].base.wrapping_add(e.rip) & 0xFFFF_FFFF
    };
    let mut leidos = 0;
    while leidos < LARGO_MAXIMO {
        let actual = lineal.wrapping_add(leidos as u64);
        let en_pagina = (PAGINA - actual % PAGINA) as usize;
        let hasta = LARGO_MAXIMO.min(leidos + en_pagina);
        let leido = traducir(maquina, e, actual).and_then(|gpa| maquina.leer_memoria(gpa, &mut destino[leidos..hasta]));
        match leido {
            Ok(()) => leidos = hasta,
            // La instrucción puede terminar antes de la página que falta.
            Err(Error::NoEncontrado | Error::NoSoportado) => break,
            Err(error) => return Err(error),
        }
    }
    Ok(leidos)
}

fn leer_entrada(maquina: &Maquina, gpa: u64, ancho: usize) -> Result<u64, Error> {
    let mut b = [0u8; 8];
    maquina.leer_memoria(gpa, &mut b[..ancho])?;
    let valor = u64::from_le_bytes(b);
    if valor & PRESENTE == 0 { Err(Error::NoEncontrado) } else { Ok(valor) }
}

/// Dirección lineal a física del invitado; `NoEncontrado` si no hay traducción.
fn traducir(maquina: &Maquina, e: &Estado, lineal: u64) -> Result<u64, Error> {
    if e.cr0 & cr0::PG == 0 {
        return Ok(lineal);
    }
    if e.cr4 & cr4::PAE == 0 {
        return traducir_32(maquina, e, lineal);
    }
    let (mut tabla, niveles) = if e.largo() {
        (e.cr3 & DIRECCION, if e.cr4 & CR4_LA57 != 0 { 5 } else { 4 })
    } else {
        // Con PAE de 32 bits el primer nivel son los PDPTE ya cargados.
        let pdpte = e.pdpte[((lineal >> 30) & 3) as usize];
        if pdpte & PRESENTE == 0 {
            return Err(Error::NoEncontrado);
        }
        (pdpte & DIRECCION, 2)
    };
    for nivel in (0..niveles).rev() {
        let desplazamiento = 12 + 9 * nivel;
        let indice = (lineal >> desplazamiento) & 0x1FF;
        let entrada = leer_entrada(maquina, tabla + indice * 8, 8)?;
        if nivel == 0 || (nivel <= 2 && entrada & GRANDE != 0) {
            let dentro = (1u64 << desplazamiento) - 1;
            return Ok((entrada & DIRECCION & !dentro) | (lineal & dentro));
        }
        tabla = entrada & DIRECCION;
    }
    Err(Error::NoEncontrado)
}

/// CR4.LA57: tablas de 5 niveles.
const CR4_LA57: u64 = 1 << 12;
/// CR4.PSE: páginas de 4 MiB.
const CR4_PSE: u64 = 1 << 4;

/// Paginación de 32 bits con entradas de 4 bytes.
fn traducir_32(maquina: &Maquina, e: &Estado, lineal: u64) -> Result<u64, Error> {
    let directorio = leer_entrada(maquina, (e.cr3 & 0xFFFF_F000) + ((lineal >> 22) & 0x3FF) * 4, 4)?;
    if directorio & GRANDE != 0 && e.cr4 & CR4_PSE != 0 {
        // Página de 4 MiB: los bits 20:13 son los 39:32 de la dirección (PSE-36).
        let alta = (directorio >> 13) & 0xFF;
        return Ok((alta << 32) | (directorio & 0xFFC0_0000) | (lineal & 0x3F_FFFF));
    }
    let entrada = leer_entrada(maquina, (directorio & 0xFFFF_F000) + ((lineal >> 12) & 0x3FF) * 4, 4)?;
    Ok((entrada & 0xFFFF_F000) | (lineal & 0xFFF))
}
