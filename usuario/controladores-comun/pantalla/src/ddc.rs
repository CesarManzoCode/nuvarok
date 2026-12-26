//! El I²C del monitor (DDC): leer el EDID entero y los registros de control de
//! HDMI 2.x (SCDC). El módulo pone `Ddc` con su motor de I²C; por DisplayPort
//! lo pone `canal_aux::DdcPorAux`.

use alloc::format;
use alloc::vec::Vec;

use controlador::{Causa, Fallo, espera};

/// Direcciones de 7 bits.
const SEGMENTO: u8 = 0x30;
const EDID: u8 = 0x50;
const SCDC: u8 = 0x54;

const BLOQUE: usize = 128;
/// Veces que se lee un bloque cuya suma no cuadra.
const INTENTOS: usize = 4;

pub enum Datos<'a> {
    Escribir(&'a [u8]),
    Leer(&'a mut [u8]),
}

/// Un tramo de una transferencia, con su dirección de 7 bits.
pub struct Tramo<'a> {
    pub direccion: u8,
    pub datos: Datos<'a>,
}

/// Quien habla I²C con un monitor.
pub trait Ddc {
    /// Todos los tramos en una sola transacción: entre uno y otro se repite el
    /// inicio, sin soltar el bus. Con plazo; si algo falla, el bus queda libre.
    fn transferir(&mut self, tramos: &mut [Tramo<'_>]) -> Result<(), Fallo>;
}

/// Escribe y después lee, lo que haya de cada cosa.
pub fn hablar(ddc: &mut dyn Ddc, direccion: u8, escribir: &[u8], leer: &mut [u8]) -> Result<(), Fallo> {
    match (escribir.is_empty(), leer.is_empty()) {
        (_, true) => ddc.transferir(&mut [Tramo { direccion, datos: Datos::Escribir(escribir) }]),
        (true, false) => ddc.transferir(&mut [Tramo { direccion, datos: Datos::Leer(leer) }]),
        (false, false) => ddc.transferir(&mut [
            Tramo { direccion, datos: Datos::Escribir(escribir) },
            Tramo { direccion, datos: Datos::Leer(leer) },
        ]),
    }
}

fn bloque(ddc: &mut dyn Ddc, numero: usize) -> Result<[u8; BLOQUE], Fallo> {
    let mut b = [0u8; BLOQUE];
    let segmento = [(numero / 2) as u8];
    let posicion = [(numero % 2 * BLOQUE) as u8];
    if numero < 2 {
        hablar(ddc, EDID, &posicion, &mut b)?;
    } else {
        // El segmento se olvida al soltar el bus: va en la misma transacción.
        ddc.transferir(&mut [
            Tramo { direccion: SEGMENTO, datos: Datos::Escribir(&segmento) },
            Tramo { direccion: EDID, datos: Datos::Escribir(&posicion) },
            Tramo { direccion: EDID, datos: Datos::Leer(&mut b) },
        ])?;
    }
    Ok(b)
}

/// El EDID con sus extensiones. Cada bloque se reintenta hasta que su suma
/// cuadre; si no cuadra nunca, va como llegó y lo juzga `edid::Edid`. Sin una
/// extensión, el resto alcanza para mostrar imagen.
pub fn leer_edid(ddc: &mut dyn Ddc) -> Result<Vec<u8>, Fallo> {
    armar_edid(|n| bloque(ddc, n))
}

/// Lo mismo con cualquier forma de leer un bloque (`mst` lo hace por mensajes).
pub fn armar_edid(mut leer: impl FnMut(usize) -> Result<[u8; BLOQUE], Fallo>) -> Result<Vec<u8>, Fallo> {
    let mut todo = Vec::new();
    let mut cuantos = 1;
    while todo.len() / BLOQUE < cuantos {
        let numero = todo.len() / BLOQUE;
        let mut leido: Result<[u8; BLOQUE], Fallo> = Err(Fallo::plazo("leer el EDID"));
        for intento in 0..INTENTOS {
            if intento > 0 {
                espera::pausa_ms(5);
            }
            let r = leer(numero);
            let sano = r.as_ref().is_ok_and(|b| b.iter().fold(0u8, |a, x| a.wrapping_add(*x)) == 0);
            if r.is_ok() || leido.is_err() {
                leido = r;
            }
            if sano {
                break;
            }
        }
        match leido {
            Ok(b) => todo.extend_from_slice(&b),
            Err(_) if numero > 0 => break,
            Err(f) => return Err(f.en(&format!("bloque {} del EDID", numero))),
        }
        cuantos = crate::edid::bloques(&todo);
    }
    Ok(todo)
}

// --- SCDC (HDMI 2.0) ----------------------------------------------------------------------

const SCDC_VERSION_MONITOR: u8 = 0x01;
const SCDC_VERSION_FUENTE: u8 = 0x02;
const SCDC_CONFIGURACION: u8 = 0x20;
const SCDC_ESTADO: u8 = 0x21;
const ALEATORIZAR: u8 = 1 << 0;
/// El reloj va a un cuarto: un pulso cada 40 bits.
const RELOJ_POR_40: u8 = 1 << 1;

/// Le dice al monitor si la señal irá aleatorizada y con el reloj a un cuarto:
/// las dos cosas por encima de 340 MHz de TMDS. Va antes de cambiar la señal,
/// que tiene que empezar entre 1 y 100 ms después.
pub fn aleatorizar(ddc: &mut dyn Ddc, aleatorio: bool, reloj_por_40: bool) -> Result<(), Fallo> {
    let mut version = [0u8];
    hablar(ddc, SCDC, &[SCDC_VERSION_MONITOR], &mut version).map_err(|f| f.en("SCDC: el monitor no contesta"))?;
    hablar(ddc, SCDC, &[SCDC_VERSION_FUENTE, 1], &mut [])?;
    let valor = if aleatorio { ALEATORIZAR } else { 0 } | if reloj_por_40 { RELOJ_POR_40 } else { 0 };
    hablar(ddc, SCDC, &[SCDC_CONFIGURACION, valor], &mut [])
}

/// Espera a que el monitor entienda la señal aleatorizada que ya se le manda.
pub fn esperar_aleatorio(ddc: &mut dyn Ddc) -> Result<(), Fallo> {
    let mut estado = [0u8];
    for _ in 0..20 {
        hablar(ddc, SCDC, &[SCDC_ESTADO], &mut estado)?;
        if estado[0] & 1 != 0 {
            return Ok(());
        }
        espera::pausa_ms(10);
    }
    Err(Fallo::nuevo(Causa::PlazoVencido, format!("SCDC: el monitor no reconoce la señal aleatorizada; estado {:#04x}", estado[0])))
}
