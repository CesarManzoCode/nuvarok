//! El FSP: en Blackwell es quien comprueba y arranca al GSP. Se le habla con
//! mensajes MCTP por su memoria externa.

use alloc::format;
use alloc::vec::Vec;

use controlador::pci::dma::Coherente;
use controlador::{Causa, Fallo, espera};

use crate::base::Base;
use crate::chip::Generacion;
use crate::datos::Datos;
use crate::falcon::FSP;
use crate::fw::seccion;

const COLA_CABEZA: usize = 0x8f_2c00;
const COLA_FIN: usize = 0x8f_2c04;
const RESPUESTA_CABEZA: usize = 0x8f_2c80;
const RESPUESTA_FIN: usize = 0x8f_2c84;

/// Un mensaje entero en un paquete.
const MCTP: u32 = 1 << 31 | 1 << 30;
const NVDM: u32 = 0x7e | 0x10de << 8;
const CADENA_DE_CONFIANZA: u32 = 0x14;
const RESPUESTA: u32 = 0x15;

/// El programa que arranca al GSP, con lo que el FSP necesita para creerle.
pub struct Fmc {
    imagen: Coherente,
    suma: Vec<u8>,
    clave: Vec<u8>,
    firma: Vec<u8>,
}

impl Fmc {
    pub fn cargar(b: &Base, archivo: &[u8]) -> Result<Fmc, Fallo> {
        let parte = |nombre: &str, largo: usize| -> Result<Vec<u8>, Fallo> {
            let d = seccion(archivo, nombre)?;
            if d.len() != largo {
                return Err(Fallo::protocolo(format!("la sección «{}» mide {} y tocan {} bytes", nombre, d.len(), largo)));
            }
            Ok(d.to_vec())
        };
        let programa = seccion(archivo, "image")?;
        let imagen = b.dma.coherente(programa.len())?;
        imagen.copiar_a(0, programa);
        Ok(Fmc { imagen, suma: parte("hash", 48)?, clave: parte("publickey", 97)?, firma: parte("signature", 96)? })
    }
}

/// Espera a que el FSP termine su propio arranque.
pub fn esperar(b: &Base) -> Result<(), Fallo> {
    let registro = if b.chip.generacion == Generacion::Gb10x { 0x2_00bc } else { 0xad_00bc };
    espera::bits("que el FSP termine de arrancar", 4_000_000, 0xff, 0xff, || b.r.leer32(registro)).map(|_| ())
}

/// Pide arrancar el GSP. `reserva`: lo que queda al final de la memoria de
/// video detrás de la región protegida; sin ella se retoma una suspensión.
pub fn arrancar_gsp(b: &Base, fmc: &Fmc, argumentos: u64, reserva: Option<u64>) -> Result<(), Fallo> {
    const LARGO: usize = 8 + 860;
    const COT: usize = 8;
    let mut m = Datos::nuevos(LARGO);
    m.p32(0, MCTP);
    m.p32(4, NVDM | CADENA_DE_CONFIANZA << 24);
    m.p16(COT, 2);
    m.p16(COT + 2, (LARGO - COT) as u16);
    m.p64(COT + 4, fmc.imagen.bus());
    if let Some(r) = reserva {
        m.p64(COT + 24, r.next_multiple_of(0x20_0000));
        m.p32(COT + 32, 0x10_0000);
    }
    m.poner(COT + 36, &fmc.suma);
    m.poner(COT + 84, &fmc.clave);
    m.poner(COT + 468, &fmc.firma);
    m.p64(COT + 852, argumentos);
    hablar(b, CADENA_DE_CONFIANZA, &m.0)
}

fn hablar(b: &Base, tipo: u32, mensaje: &[u8]) -> Result<(), Fallo> {
    espera::exigir("que el FSP tome el mensaje anterior", 1_000_000, || b.r.leer32(COLA_CABEZA) == b.r.leer32(COLA_FIN))?;
    FSP.escribir_externa(b, mensaje);
    b.r.escribir32(COLA_FIN, (mensaje.len() - 4) as u32);
    b.r.escribir32(COLA_CABEZA, 0);
    espera::exigir("la respuesta del FSP", 1_000_000, || b.r.leer32(RESPUESTA_CABEZA) != b.r.leer32(RESPUESTA_FIN))?;
    let (cabeza, fin) = (b.r.leer32(RESPUESTA_CABEZA), b.r.leer32(RESPUESTA_FIN));
    let largo = fin.wrapping_sub(cabeza).wrapping_add(4);
    if largo != 20 {
        return Err(Fallo::protocolo(format!("el FSP contestó {} bytes en vez de 20", largo)));
    }
    let mut r = Datos::nuevos(20);
    FSP.leer_externa(b, &mut r.0);
    b.r.escribir32(RESPUESTA_FIN, 0);
    b.r.escribir32(RESPUESTA_CABEZA, 0);
    if r.n32(0) & MCTP != MCTP || r.n32(4) & 0xffff_ff7f != NVDM | RESPUESTA << 24 {
        return Err(Fallo::protocolo(format!("el FSP contestó otra cosa: {:#x} {:#x}", r.n32(0), r.n32(4))));
    }
    if r.n32(12) != tipo {
        return Err(Fallo::protocolo(format!("el FSP contestó al mensaje {:#x} y se le mandó {:#x}", r.n32(12), tipo)));
    }
    match r.n32(16) {
        0 => Ok(()),
        e => Err(Fallo::nuevo(Causa::Rechazado, format!("el FSP rechazó arrancar el GSP: error {:#x}", e))),
    }
}
