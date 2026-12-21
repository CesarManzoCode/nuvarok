//! NTFS 3.1: el formato de volumen de Windows, leído y escrito por completo
//! sobre cualquier aparato de bloques. Pieza del sistema de Nuvarok (D-030):
//! corre en modo usuario, sobre la interfaz de `comun::archivos`.
//!
//! Qué entiende: sector de arranque, `$MFT` y su espejo, registros con marcas
//! de actualización, atributos residentes y no residentes con listas de
//! ejecuciones, lista de atributos y registros de extensión, nombres Win32,
//! DOS y POSIX, flujos de datos con nombre, índices `$I30` (árbol B con
//! `$INDEX_ROOT`, `$INDEX_ALLOCATION` y `$BITMAP`), `$Bitmap`, `$UpCase`,
//! archivos dispersos, archivos comprimidos (LZNT1, solo lectura), cifrados
//! (se reconocen y se rechazan), puntos de reanálisis (enlaces simbólicos y
//! uniones se leen como enlaces simbólicos) y `$Secure`.
//!
//! Qué no hace: no reproduce el diario `$LogFile`. Un volumen que Windows dejó
//! sucio, con operaciones sin confirmar, o hibernado (inicio rápido), se monta
//! de solo lectura diciendo el motivo, sin tocarlo. Al montar con escritura se
//! marca sucio y se deja limpio al desmontar (`Volumen::en_aparato`).
//!
//! Uso: [`reconocer`], [`montar`], las operaciones de
//! [`comun::archivos::SistemaArchivos`], [`Volumen::en_aparato`]; [`formatear`]
//! crea un volumen nuevo y [`Volumen::comprobar`] lo revisa.

#![no_std]

extern crate alloc;

mod operaciones;
mod arbol;
mod asignacion;
mod bytes;
mod comprimidos;
mod comprobar;
mod cortos;
mod datos;
mod diario;
mod ejecuciones;
mod fichero;
mod formatear;
mod formato;
mod guardado;
mod indice;
mod lznt1;
mod registro;
mod seguridad;
mod texto;
mod volumen;

pub use operaciones::{InfoFlujo, InfoNtfs, NombreNtfs};
pub use comprobar::Revision;
pub use formatear::{ErrorFormato, MINIMO_FORMATO, OpcionesFormato, formatear};
pub use lznt1::{comprimir as comprimir_lznt1, descomprimir as descomprimir_lznt1};
pub use volumen::{ErrorMontaje, Geometria, Volumen};

pub use comun::archivos;
pub use comun::bloques::{AparatoBloques, DiscoMemoria, ErrorBloques};

use comun::archivos::{ErrorArchivos, OpcionesMontaje};

/// Si el aparato tiene un volumen NTFS (por su sector de arranque). Solo lee.
pub fn reconocer<B: AparatoBloques>(aparato: &mut B) -> bool {
    let bloque = aparato.tamano_bloque();
    if bloque == 0 || bloque > 65536 || aparato.cantidad_bloques() == 0 {
        return false;
    }
    let mut buf = alloc::vec![0u8; bloque.max(512)];
    if aparato.leer(0, &mut buf[..bloque]).is_err() {
        return false;
    }
    let total = aparato.cantidad_bloques().saturating_mul(bloque as u64);
    Geometria::leer(&buf[..512], total).is_ok()
}

/// Monta el volumen. Si está dañado, el error dice qué estructura y en qué
/// lugar (`Corrupto`); el detalle completo lo da [`Volumen::montar_detallado`].
pub fn montar<B: AparatoBloques>(aparato: B, opciones: OpcionesMontaje) -> Result<Volumen<B>, ErrorArchivos> {
    Volumen::montar_detallado(aparato, opciones).map_err(|e| e.error)
}
