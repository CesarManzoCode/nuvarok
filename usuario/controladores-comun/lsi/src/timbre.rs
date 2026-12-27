//! El timbre (doorbell) de las controladoras Fusion-MPT y MPI 2.x: su estado,
//! el saludo que pasa un mensaje de a palabras antes de que haya colas, y el
//! reinicio de la unidad de mensajes. Los registros son los mismos en las dos
//! generaciones.

use alloc::format;

use controlador::pci::Registros;
use controlador::{Causa, Fallo, espera};

pub const TIMBRE: usize = 0x00;
pub const SECUENCIA: usize = 0x04;
pub const DIAGNOSTICO: usize = 0x08;
pub const AVISO_ESTADO: usize = 0x30;
pub const AVISO_MASCARA: usize = 0x34;

pub const ESTADO_MASCARA: u32 = 0xf000_0000;
pub const ESTADO_REINICIO: u32 = 0x0000_0000;
pub const ESTADO_LISTA: u32 = 0x1000_0000;
pub const ESTADO_OPERANDO: u32 = 0x2000_0000;
pub const ESTADO_FALLA: u32 = 0x4000_0000;
/// El timbre está en medio de un saludo.
pub const EN_USO: u32 = 0x0800_0000;
pub const DUENO_MASCARA: u32 = 0x0700_0000;
/// Otro equipo en el bus es el dueño de la controladora.
pub const DUENO_OTRO_PCI: u32 = 0x0300_0000;
pub const CODIGO_FALLA: u32 = 0x0000_ffff;

const FUNCION_REINICIO_MENSAJES: u32 = 0x40 << 24;
const FUNCION_SALUDO: u32 = 0x42 << 24;

/// En `AVISO_ESTADO`: la controladora no ha recogido lo escrito en el timbre.
const AVISO_OCUPADO: u32 = 0x8000_0000;
/// La controladora dejó algo en el timbre.
const AVISO_TIMBRE: u32 = 0x0000_0001;
/// En `AVISO_MASCARA`: tapa el aviso del timbre y el de reinicio; con `TAPAR_RESPUESTAS`, todo.
const TAPAR_TIMBRE: u32 = 0x4000_0001;
const TAPAR_RESPUESTAS: u32 = 0x0000_0008;

const PLAZO_PALABRA_US: u64 = 5_000_000;

/// Deja pasar (o no) el aviso de respuestas.
pub fn avisos(r: &Registros, encendidos: bool) {
    r.escribir32(AVISO_MASCARA, if encendidos { TAPAR_TIMBRE } else { TAPAR_TIMBRE | TAPAR_RESPUESTAS });
    r.asentar(AVISO_MASCARA);
}

/// El registro de timbre, o el fallo de que la controladora no está.
pub fn leer(r: &Registros) -> Result<u32, Fallo> {
    let v = r.leer32(TIMBRE);
    if v == u32::MAX { Err(Fallo::ausente("el registro de timbre")) } else { Ok(v) }
}

fn falla(que: &str, timbre: u32) -> Fallo {
    Fallo::nuevo(Causa::Protocolo, format!("{}: el firmware está en falla, código {:#06x}", que, timbre & CODIGO_FALLA))
}

/// Espera a que la controladora recoja la palabra escrita.
fn recogida(r: &Registros, que: &str) -> Result<(), Fallo> {
    let mut en_falla = None;
    let bien = espera::hasta(PLAZO_PALABRA_US, || {
        let aviso = r.leer32(AVISO_ESTADO);
        if aviso & AVISO_OCUPADO == 0 {
            return true;
        }
        if aviso & AVISO_TIMBRE != 0 {
            let t = r.leer32(TIMBRE);
            if t & ESTADO_MASCARA == ESTADO_FALLA {
                en_falla = Some(t);
                return true;
            }
        }
        false
    });
    match (en_falla, bien) {
        (Some(t), _) => Err(falla(que, t)),
        (None, true) => Ok(()),
        (None, false) => Err(Fallo::plazo(&format!("{}: la controladora no recoge del timbre (aviso {:#010x})", que, r.leer32(AVISO_ESTADO)))),
    }
}

/// Espera a que la controladora deje algo en el timbre.
fn llegada(r: &Registros, que: &str) -> Result<(), Fallo> {
    if espera::hasta(PLAZO_PALABRA_US, || r.leer32(AVISO_ESTADO) & AVISO_TIMBRE != 0) {
        return Ok(());
    }
    Err(Fallo::plazo(&format!("{}: la controladora no contesta por el timbre ({:#010x})", que, r.leer32(TIMBRE))))
}

fn media_palabra(r: &Registros, que: &str) -> Result<u16, Fallo> {
    llegada(r, que)?;
    let v = r.leer32(TIMBRE) as u16;
    r.escribir32(AVISO_ESTADO, 0);
    Ok(v)
}

/// Pasa `pedido` por el timbre sin recoger nada: lo que conteste saldrá por la
/// cola de respuestas.
pub fn mandar(r: &Registros, que: &str, pedido: &[u8]) -> Result<(), Fallo> {
    r.escribir32(AVISO_ESTADO, 0);
    let t = leer(r)?;
    if t & EN_USO != 0 {
        return Err(Fallo::protocolo(format!("{}: el timbre está ocupado ({:#010x})", que, t)));
    }
    let palabras = pedido.len().div_ceil(4);
    r.escribir32(TIMBRE, FUNCION_SALUDO | (palabras as u32 & 0xff) << 16);
    llegada(r, que)?;
    if leer(r)? & EN_USO == 0 {
        return Err(Fallo::protocolo(format!("{}: el saludo no empezó", que)));
    }
    r.escribir32(AVISO_ESTADO, 0);
    recogida(r, que)?;
    for trozo in pedido.chunks(4) {
        let mut p = [0u8; 4];
        p[..trozo.len()].copy_from_slice(trozo);
        r.escribir32(TIMBRE, u32::from_le_bytes(p));
        recogida(r, que)?;
    }
    Ok(())
}

/// Manda `pedido` y deja la respuesta del propio timbre en `respuesta`.
/// Devuelve cuántos bytes dijo medir la controladora.
pub fn saludar(r: &Registros, que: &str, pedido: &[u8], respuesta: &mut [u8]) -> Result<usize, Fallo> {
    mandar(r, que, pedido)?;
    // La respuesta llega de a 16 bits; su tercer byte dice cuántas de 32 son.
    respuesta.fill(0);
    let mut total = 2;
    let mut n = 0;
    while n < total {
        let v = media_palabra(r, que)?;
        if let Some(destino) = respuesta.get_mut(n * 2..n * 2 + 2) {
            destino.copy_from_slice(&v.to_le_bytes());
        }
        if n == 1 {
            total = (usize::from(v & 0xff) * 2).max(2);
        }
        n += 1;
    }
    llegada(r, que)?;
    r.escribir32(AVISO_ESTADO, 0);
    Ok(total * 2)
}

/// Pide a la controladora que reinicie su unidad de mensajes y quede lista:
/// suelta las colas y las órdenes sin perder el enlace con los discos.
pub fn reiniciar_mensajes(r: &Registros) -> Result<(), Fallo> {
    let t = leer(r)?;
    if t & EN_USO != 0 {
        return Err(Fallo::protocolo(format!("reinicio de mensajes: el timbre está ocupado ({:#010x})", t)));
    }
    r.escribir32(TIMBRE, FUNCION_REINICIO_MENSAJES);
    recogida(r, "reinicio de la unidad de mensajes")?;
    esperar_lista(r, 30_000_000)
}

pub fn esperar_lista(r: &Registros, plazo_us: u64) -> Result<(), Fallo> {
    espera::bits("que la controladora quede lista", plazo_us, ESTADO_MASCARA, ESTADO_LISTA, || r.leer32(TIMBRE)).map(|_| ())
}
