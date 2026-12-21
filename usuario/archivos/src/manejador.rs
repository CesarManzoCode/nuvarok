//! El servicio de archivos como función de biblioteca.
//!
//! `servir` es todo el servicio: lo usa `main.rs` y lo puede correr otro
//! programa (o un hilo de otro programa) que quiera tener el servicio
//! adentro. `servir_con` deja que quien integra el servicio le pase otros
//! formatos o prepare montajes de aparatos propios antes de atender.

use alloc::vec::Vec;

use biblioteca::{Canal, Grupo, eprintln};

use crate::formatos::{Formato, formatos_del_sistema};
use crate::servicio::Servicio;

/// Corre el servicio de archivos en el hilo que lo llama: atiende a sus
/// clientes por `canal` (su primera conexión, la del dueño de la máquina). Con
/// el `grupo` que lo paga, atiende la presión de memoria. No vuelve mientras
/// el servicio viva. Si no puede arrancar, lo escribe completo en pantalla y
/// devuelve `-(Error)`.
pub fn servir(canal: Canal, grupo: Option<Grupo>) -> i64 {
    servir_con(canal, grupo, formatos_del_sistema(), |_| {})
}

/// Como `servir`, con la lista de formatos que se pida y una función que se
/// llama antes de atender, con el servicio ya armado, para montar aparatos
/// propios (`Servicio::montar_aparato`).
pub fn servir_con(
    canal: Canal,
    grupo: Option<Grupo>,
    formatos: Vec<Formato>,
    preparar: impl FnOnce(&mut Servicio),
) -> i64 {
    match Servicio::nuevo(canal, grupo, formatos) {
        Ok(mut servicio) => {
            preparar(&mut servicio);
            servicio.atender()
        }
        Err((que, e)) => {
            eprintln!("archivos: {}: {} ({:?})", que, e.nombre(), e);
            -(e as i64)
        }
    }
}
