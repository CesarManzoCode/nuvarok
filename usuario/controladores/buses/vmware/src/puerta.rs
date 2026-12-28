//! La puerta trasera de VMware: seis registros entran y salen (EAX, EBX, ECX,
//! EDX, ESI, EDI). El núcleo pone el puerto y solo deja pasar estas órdenes.

use alloc::vec::Vec;

use biblioteca as nv;
use controlador::{Con, Fallo};

pub const MAGIA: u32 = 0x564D_5868;
pub const MAGIA_GLOBO: u32 = 0x456C_6D6F;
pub const VERSION: u32 = 10;
pub const LARGO_SELECCION: u32 = 6;
pub const TROZO_SELECCION: u32 = 7;
pub const PONER_LARGO: u32 = 8;
pub const PONER_TROZO: u32 = 9;
pub const MENSAJE: u32 = 30;
pub const HORA_COMPLETA: u32 = 46;
pub const HORA_CON_ATRASO: u32 = 55;
pub const PUNTERO_DATOS: u32 = 39;
pub const PUNTERO_ESTADO: u32 = 40;
pub const PUNTERO_ORDEN: u32 = 41;

pub struct Registros {
    pub a: u32,
    pub b: u32,
    pub c: u32,
    pub d: u32,
    pub si: u32,
    pub di: u32,
}

pub fn llamar(r: Registros) -> Result<Registros, Fallo> {
    let mut v = [r.a, r.b, r.c, r.d, r.si, r.di];
    nv::anfitrion::vmware_puerta(&mut v).con("Anfitrion (puerta trasera de VMware)")?;
    let [a, b, c, d, si, di] = v;
    Ok(Registros { a, b, c, d, si, di })
}

/// Una orden sin más argumentos que su número.
pub fn orden(numero: u32) -> Result<Registros, Fallo> {
    llamar(Registros { a: MAGIA, b: 0, c: numero, d: 0, si: 0, di: 0 })
}

/// Lo que mide como mucho un texto del portapapeles en cualquier sentido.
const MAX_SELECCION: usize = 59 * 1024;

fn con_dato(numero: u32, dato: u32) -> Result<(), Fallo> {
    llamar(Registros { a: MAGIA, b: dato, c: numero, d: 0, si: 0, di: 0 }).map(drop)
}

/// El texto nuevo del portapapeles del anfitrión; `None` si no hay (o si no se
/// comparte). Cada cambio se entrega una sola vez.
pub fn leer_seleccion() -> Result<Option<Vec<u8>>, Fallo> {
    // −1 cuando no hay nada nuevo.
    let largo = orden(LARGO_SELECCION)?.a as i32;
    let Ok(largo) = usize::try_from(largo) else { return Ok(None) };
    if largo == 0 || largo > MAX_SELECCION {
        return Ok(None);
    }
    let mut texto = Vec::with_capacity(largo + 4);
    for _ in 0..largo.div_ceil(4) {
        texto.extend_from_slice(&orden(TROZO_SELECCION)?.a.to_le_bytes());
    }
    texto.truncate(largo);
    Ok(Some(texto))
}

/// Deja `texto` en el portapapeles del anfitrión.
pub fn poner_seleccion(texto: &[u8]) -> Result<(), Fallo> {
    if texto.len() > MAX_SELECCION {
        return Err(Fallo::no_soportado("un texto tan largo en el portapapeles"));
    }
    con_dato(PONER_LARGO, texto.len() as u32)?;
    for trozo in texto.chunks(4) {
        let mut palabra = [0u8; 4];
        for (d, o) in palabra.iter_mut().zip(trozo) {
            *d = *o;
        }
        con_dato(PONER_TROZO, u32::from_le_bytes(palabra))?;
    }
    Ok(())
}

/// La hora del anfitrión en nanosegundos desde 1970.
pub fn hora() -> Result<u64, Fallo> {
    let mut r = orden(HORA_CON_ATRASO)?;
    // Si sale bien no toca EAX, que vuelve con la magia.
    if r.a != MAGIA {
        r = orden(HORA_COMPLETA)?;
    }
    if r.a != MAGIA {
        return Err(Fallo::no_soportado("la hora por la puerta trasera de este VMware"));
    }
    let segundos = u64::from(r.si) << 32 | u64::from(r.d);
    segundos
        .checked_mul(1_000_000_000)
        .and_then(|s| s.checked_add(u64::from(r.b) * 1000))
        .filter(|_| r.b < 1_000_000)
        .ok_or_else(|| Fallo::protocolo("VMware dio una hora sin sentido"))
}
