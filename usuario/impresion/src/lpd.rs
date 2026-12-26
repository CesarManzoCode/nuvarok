//! LPD (RFC 1179): la cola de impresión clásica, puerto 515. Una conexión por orden.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use red::cliente::Cliente as Red;

use crate::documento::Documento;
use crate::flujo::{Flujo, PLAZO_LARGO, TcpFlujo};
use crate::uri::Uri;

/// La RFC pide salir de uno de estos puertos; si no se puede, se usa otro (casi
/// ningún equipo lo exige).
const PROPIOS: [u16; 11] = [721, 722, 723, 724, 725, 726, 727, 728, 729, 730, 731];
const TOPE_ESTADO: usize = 16 * 1024;

static NUMERO: AtomicU32 = AtomicU32::new(1);

/// La cola de `lpd://equipo/cola`; sin nombre, «lp».
fn cola(uri: &Uri) -> &str {
    let c = uri.ruta.trim_start_matches('/');
    if c.is_empty() { "lp" } else { c }
}

/// Un texto que puede ir en una línea de las órdenes o del archivo de control.
fn en_linea(texto: &str, tope: usize) -> String {
    texto.chars().filter(|c| c.is_ascii_graphic() || *c == ' ').take(tope).collect()
}

fn confirmacion(flujo: &mut TcpFlujo, que: &str) -> Result<(), String> {
    let mut b = [0u8; 1];
    match flujo.leer(&mut b)? {
        0 => Err(format!("el servidor LPD cerró al {}", que)),
        _ if b[0] == 0 => Ok(()),
        _ => Err(format!("el servidor LPD rechazó {} (código {})", que, b[0])),
    }
}

/// Manda `documento` tal cual a la cola, `copias` veces dentro de un mismo trabajo.
pub fn imprimir(red: &Red, uri: &Uri, titulo: &str, documento: &Documento, copias: u16, cancelado: &AtomicBool) -> Result<(), String> {
    let cola = en_linea(cola(uri), 64);
    let mut flujo = TcpFlujo::conectar_desde(red, &uri.equipo, uri.puerto, &PROPIOS)?;
    flujo.plazo(PLAZO_LARGO);
    let numero = NUMERO.fetch_add(1, Ordering::Relaxed) % 1000;
    let datos = format!("dfA{:03}nuvarok", numero);
    let titulo = en_linea(titulo, 99);
    let mut control = String::from("Hnuvarok\nPusuario\n");
    control.push_str(&format!("J{}\n", titulo));
    // Una línea «l» (imprimir sin tocar) por copia.
    for _ in 0..copias.max(1) {
        control.push_str(&format!("l{}\n", datos));
    }
    control.push_str(&format!("U{}\nN{}\n", datos, titulo));

    flujo.escribir(format!("\x02{}\n", cola).as_bytes())?;
    confirmacion(&mut flujo, &format!("abrir un trabajo en la cola «{}»", cola))?;
    flujo.escribir(format!("\x02{} cfA{:03}nuvarok\n", control.len(), numero).as_bytes())?;
    confirmacion(&mut flujo, "anunciar el archivo de control")?;
    let mut fin: Vec<u8> = control.into_bytes();
    fin.push(0);
    flujo.escribir(&fin)?;
    confirmacion(&mut flujo, "recibir el archivo de control")?;
    flujo.escribir(format!("\x03{} {}\n", documento.largo(), datos).as_bytes())?;
    confirmacion(&mut flujo, "anunciar el documento")?;
    for trozo in documento.trozos() {
        if cancelado.load(Ordering::Acquire) {
            // Descarta lo que ya se mandó.
            return Err(String::from("cancelado"));
        }
        flujo.escribir(trozo)?;
    }
    flujo.escribir(&[0])?;
    confirmacion(&mut flujo, "recibir el documento")
}

/// El estado largo de la cola, como texto.
pub fn estado(red: &Red, uri: &Uri) -> Result<String, String> {
    let mut flujo = TcpFlujo::conectar(red, &uri.equipo, uri.puerto)?;
    flujo.escribir(format!("\x04{}\n", en_linea(cola(uri), 64)).as_bytes())?;
    let mut todo = Vec::new();
    let mut b = [0u8; 2048];
    while todo.len() < TOPE_ESTADO {
        let n = flujo.leer(&mut b)?;
        if n == 0 {
            break;
        }
        todo.extend_from_slice(&b[..n.min(b.len())]);
    }
    let texto = String::from_utf8_lossy(&todo).chars().filter(|&c| !c.is_control() || c == '\n' || c == '\t').collect();
    Ok(texto)
}
