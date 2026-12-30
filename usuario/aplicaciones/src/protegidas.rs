//! Las claves protegidas que quedaron sin aprobar, para pedir el super sudo tras
//! guardar un archivo de la configuración. Cuáles son lo dice el servicio.

use alloc::string::String;
use alloc::vec::Vec;

use entorno::configuracion::PENDIENTE;

/// De los problemas, los de claves pendientes y los demás.
pub fn repartir(problemas: Vec<String>) -> (Vec<String>, Vec<String>) {
    problemas.into_iter().partition(|p| p.contains(PENDIENTE))
}
