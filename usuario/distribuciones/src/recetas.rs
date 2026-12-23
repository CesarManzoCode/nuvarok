//! Cómo llega cada distribución: una receta por forma de publicarse. Todas
//! verifican por firma, desempaquetan en el árbol nuevo y dicen qué falta por
//! correr con los programas de la propia distribución (`al_estrenar`).

mod arch;
mod debian;
mod fedora;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use archivos::Cliente;

use crate::arbol::{Arbol, DeArchivo};
use crate::avance::Progreso;
use crate::catalogo::{Distro, Receta};
use crate::fuentes::{Archivador, Compresion, Entrada, Flujo, R, descomprimir, tar};
use crate::web::Web;

/// Lo que una receta tiene a mano.
pub struct Obra<'a> {
    pub archivos: &'a Cliente,
    pub web: Web,
    pub progreso: &'a mut Progreso,
    /// Carpeta de lo descargado; sobrevive a un corte para seguir donde iba.
    pub descargas: String,
}

/// Arma la distribución en `arbol` y devuelve las órdenes `al_estrenar`.
pub fn traer(d: &Distro, obra: &mut Obra<'_>, arbol: &mut Arbol<'_>) -> R<Vec<String>> {
    match &d.receta {
        Receta::Arranque(r) => arch::traer(r, obra, arbol),
        Receta::Archivo(r) => debian::traer(r, obra, arbol),
        Receta::Contenedor(r) => fedora::traer(r, obra, arbol),
    }
}

/// Los datos de la entrada en curso de un archivador, como flujo.
struct Dentro<'a, 'b>(&'a mut (dyn Archivador + 'b));

impl Flujo for Dentro<'_, '_> {
    fn leer(&mut self, destino: &mut [u8]) -> R<usize> {
        self.0.leer(destino)
    }
}

/// Un archivo descargado como tar, descomprimido.
fn abrir_tar<'a>(archivos: &'a Cliente, ruta: &str, como: Compresion) -> R<Box<dyn Archivador + 'a>> {
    tar(descomprimir(como, Box::new(DeArchivo::abrir(archivos, ruta)?))?)
}

/// Pone en el árbol lo que da `de`. `ajustar` cambia cada entrada antes (o la
/// deja fuera con `false`).
fn desempaquetar(
    de: &mut (dyn Archivador + '_),
    arbol: &mut Arbol<'_>,
    progreso: &mut Progreso,
    ajustar: &mut dyn FnMut(&mut Entrada, &mut Arbol<'_>) -> R<bool>,
) -> R<()> {
    while let Some(mut e) = de.siguiente()? {
        progreso.seguir()?;
        if ajustar(&mut e, arbol)? {
            arbol.poner(&e, de, &mut |n| progreso.sumar(n))?;
        }
    }
    Ok(())
}
