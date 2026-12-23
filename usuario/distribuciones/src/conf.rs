//! `/linux/<id>.conf`: lo que se sabe de una distribución, un `clave = valor`
//! por renglón (`al_estrenar` puede repetirse).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use archivos::Cliente;
use biblioteca::tiempo::FechaHora;
use entorno::linux::{ESTADO_LISTA, RUTA};

use crate::catalogo::Distro;

pub const INSTALANDO: &str = "instalando";
pub const LISTA: &str = ESTADO_LISTA;

/// La raíz de una distribución y, con `sufijo`, lo que la acompaña.
pub fn ruta(id: &str, sufijo: &str) -> String {
    format!("{}/{}{}", RUTA, id, sufijo)
}

/// El `estado` anotado, si hay `.conf`.
pub fn estado(archivos: &Cliente, id: &str) -> Option<String> {
    let datos = archivos.leer_todo(&ruta(id, ".conf")).ok()?;
    core::str::from_utf8(&datos).ok()?.lines().find_map(|r| {
        let (clave, valor) = r.split_once('=')?;
        (clave.trim() == "estado").then(|| String::from(valor.trim()))
    })
}

/// Escribe el `.conf` entero de una vez (archivo aparte y cambio de nombre).
pub fn escribir(archivos: &Cliente, d: &Distro, estado: &str, al_estrenar: &[String]) -> Result<(), String> {
    let mut texto = format!("nombre = {}\ngestor = {}\nestado = {}\npath = {}\n", d.nombre, d.gestor, estado, d.path);
    if estado == LISTA {
        texto.push_str(&format!("instalada = {}\n", FechaHora::ahora()));
    }
    for orden in al_estrenar {
        texto.push_str(&format!("al_estrenar = {}\n", orden));
    }
    let (final_, nuevo) = (ruta(d.id, ".conf"), ruta(d.id, ".conf.nuevo"));
    let datos: Vec<u8> = texto.into_bytes();
    archivos
        .escribir_archivo(&nuevo, &datos, 0o644)
        .and_then(|()| archivos.renombrar(&nuevo, &final_))
        .and_then(|()| archivos.vaciar_todo())
        .map_err(|e| format!("no se pudo escribir {}: {}", final_, e))
}
