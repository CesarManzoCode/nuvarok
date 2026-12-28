//! Lo del firmware del equipo que usan los módulos de sonido: la tabla NHLT, qué
//! equipo es (SMBIOS) y la calibración de fábrica de los altavoces en variables
//! de UEFI.
//!
//! El servicio no tiene los recursos del ACPI ni de las variables de UEFI, que
//! dejan hacer mucho más que leer: quien lo lanza lee solo esto (`reunir`) y se
//! lo pasa como un archivo más de su mensaje inicial, `ARCHIVO`.

use alloc::vec::Vec;

use biblioteca as nv;
use controlador::del_equipo;
use nv::acpi::AparatoAcpi;
use nv::interfaz::GuidEfi;
use nv::{Error, Memoria, Recurso, eprintln};

/// Con qué nombre va en el mensaje inicial (`papel::PROGRAMA`).
pub const ARCHIVO: &str = "sonido-del-equipo";

/// Lee lo que hay. `efi` es el recurso de las variables y `acpi` el del ACPI. Las
/// variables se piden solo si el ACPI describe un amplificador que las usa: en
/// las demás máquinas no se llama al firmware.
pub fn reunir(efi: Result<Recurso, Error>, acpi: Result<Recurso, Error>) -> Result<Memoria, Error> {
    let aparatos = match acpi.as_ref().map_err(|e| *e).and_then(AparatoAcpi::enumerar) {
        Ok(lista) => lista,
        Err(e) => {
            eprintln!("sonido: sin la lista de aparatos del ACPI no se lee la calibración de los altavoces: {} ({:?})", e.nombre(), e);
            Vec::new()
        }
    };
    let pedidas = codecs_soc::calibracion::variables(&aparatos);
    let variables: Vec<(&str, GuidEfi)> = pedidas.iter().map(|(n, g)| (n.as_str(), *g)).collect();
    del_equipo::reunir(efi, acpi, &variables, &[*b"NHLT"])
}
