//! Mensaje inicial de un programa (`inicio` o uno cargado con
//! `ProgramaCargar`): `MensajeInicial` seguido de un `ManijaInicial` por
//! manija, en el orden en que viajan las manijas (`comun::llamadas`).
//!
//! Los bytes se arman campo por campo, en little endian, con la disposición
//! `repr(C)` de las dos estructuras; las comprobaciones de abajo detienen la
//! compilación si esa disposición cambia sin cambiar también este archivo.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::mem::{offset_of, size_of};

use comun::arranque::MAX_PROGRAMAS;
use comun::llamadas::{
    Error, MAX_BYTES_MENSAJE, MAX_MANIJAS_MENSAJE, MAX_MANIJAS_PROGRAMA, ManijaInicial, MensajeInicial,
    VERSION_INTERFAZ, derechos,
};

use crate::memoria::ObjetoMemoria;
use crate::objetos::{ManijaEnVuelo, Objeto};

/// Manijas que no son archivos del paquete: proceso, hilo, espacio, grupo
/// raíz, recurso raíz y registro previo.
const MANIJAS_FIJAS: usize = 6;
/// Mayor cantidad de manijas del mensaje: las fijas y cada archivo del
/// paquete salvo `inicio.elf`.
pub(super) const MAX_ENTREGAS: usize = MANIJAS_FIJAS + MAX_PROGRAMAS - 1;
/// Manijas propias de un programa cargado con `ProgramaCargar`: proceso, hilo
/// y espacio.
pub(super) const MANIJAS_PROPIAS: usize = 3;

const _: () = {
    assert!(MAX_ENTREGAS <= MAX_MANIJAS_MENSAJE, "programas: el mensaje inicial no cabe en un mensaje de canal (manijas)");
    assert!(
        MANIJAS_PROPIAS + MAX_MANIJAS_PROGRAMA <= MAX_ENTREGAS,
        "programas: las manijas de ProgramaCargar no caben en el mensaje inicial"
    );
    assert!(
        size_of::<MensajeInicial>() + MAX_ENTREGAS * size_of::<ManijaInicial>() <= MAX_BYTES_MENSAJE,
        "programas: el mensaje inicial no cabe en un mensaje de canal (bytes)"
    );
    assert!(size_of::<MensajeInicial>() == 24, "programas: cambió el tamaño de MensajeInicial");
    assert!(offset_of!(MensajeInicial, version) == 0, "programas: cambió MensajeInicial");
    assert!(offset_of!(MensajeInicial, cantidad_manijas) == 4, "programas: cambió MensajeInicial");
    assert!(offset_of!(MensajeInicial, pagina_tiempo) == 8, "programas: cambió MensajeInicial");
    assert!(offset_of!(MensajeInicial, base_programa) == 16, "programas: cambió MensajeInicial");
    assert!(size_of::<ManijaInicial>() == 56, "programas: cambió el tamaño de ManijaInicial");
    assert!(offset_of!(ManijaInicial, papel) == 0, "programas: cambió ManijaInicial");
    assert!(offset_of!(ManijaInicial, indice) == 4, "programas: cambió ManijaInicial");
    assert!(offset_of!(ManijaInicial, nombre) == 8, "programas: cambió ManijaInicial");
};

/// Una manija que se entrega al programa: la manija ya en vuelo (cuenta
/// como abierta desde que se arma la entrega) y su descriptor en el mensaje.
pub(super) struct Entrega {
    manija: ManijaEnVuelo,
    descriptor: ManijaInicial,
}

impl Entrega {
    /// Entrega `objeto` con los derechos con que nace una manija suya.
    pub(super) fn nueva<T: Objeto>(objeto: Arc<T>, papel: u32, indice: u32, nombre: &str) -> Entrega {
        let derechos_manija = objeto.derechos_por_defecto();
        Entrega { manija: ManijaEnVuelo::nueva(objeto, derechos_manija), descriptor: descriptor(papel, indice, nombre) }
    }

    /// Entrega una memoria de solo lectura: sin escribir ni ejecutar.
    pub(super) fn solo_lectura(memoria: Arc<ObjetoMemoria>, papel: u32, indice: u32, nombre: &str) -> Entrega {
        let derechos_manija = memoria.derechos_por_defecto() & !(derechos::ESCRIBIR | derechos::EJECUTAR);
        Entrega { manija: ManijaEnVuelo::nueva(memoria, derechos_manija), descriptor: descriptor(papel, indice, nombre) }
    }

    /// Entrega una manija que ya está en vuelo (tomada de la tabla de quien
    /// carga el programa), con sus derechos.
    pub(super) fn en_vuelo(manija: ManijaEnVuelo, papel: u32, indice: u32) -> Entrega {
        Entrega { manija, descriptor: descriptor(papel, indice, "") }
    }

    pub(super) fn papel(&self) -> u32 {
        self.descriptor.papel
    }
}

/// Descriptor con el nombre recortado a lo que cabe, sin partir un carácter.
fn descriptor(papel: u32, indice: u32, nombre: &str) -> ManijaInicial {
    let mut descriptor = ManijaInicial { papel, indice, ..ManijaInicial::default() };
    let mut largo = nombre.len().min(descriptor.nombre.len());
    while !nombre.is_char_boundary(largo) {
        largo -= 1;
    }
    descriptor.nombre[..largo].copy_from_slice(&nombre.as_bytes()[..largo]);
    descriptor
}

/// Bytes del mensaje inicial: la cabecera y un descriptor por entrega.
pub(super) fn bytes(pagina_tiempo: u64, base_programa: u64, entregas: &[Entrega]) -> Result<Vec<u8>, Error> {
    if entregas.len() > MAX_ENTREGAS {
        crate::error!(
            "programas: se armaron {} manijas iniciales y el máximo es {MAX_ENTREGAS}",
            entregas.len()
        );
        return Err(Error::Interno);
    }
    let cabecera = MensajeInicial {
        version: VERSION_INTERFAZ,
        cantidad_manijas: entregas.len() as u32,
        pagina_tiempo,
        base_programa,
    };
    let largo = size_of::<MensajeInicial>() + entregas.len() * size_of::<ManijaInicial>();
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(largo).map_err(|_| Error::SinMemoria)?;
    bytes.extend_from_slice(&cabecera.version.to_le_bytes());
    bytes.extend_from_slice(&cabecera.cantidad_manijas.to_le_bytes());
    bytes.extend_from_slice(&cabecera.pagina_tiempo.to_le_bytes());
    bytes.extend_from_slice(&cabecera.base_programa.to_le_bytes());
    for entrega in entregas {
        let d = &entrega.descriptor;
        bytes.extend_from_slice(&d.papel.to_le_bytes());
        bytes.extend_from_slice(&d.indice.to_le_bytes());
        bytes.extend_from_slice(&d.nombre);
    }
    debug_assert_eq!(bytes.len(), largo, "programas: el mensaje inicial no mide lo calculado");
    Ok(bytes)
}

/// Las manijas de las entregas, en el mismo orden que sus descriptores.
pub(super) fn manijas(entregas: Vec<Entrega>) -> Result<Vec<ManijaEnVuelo>, Error> {
    let mut manijas = Vec::new();
    manijas.try_reserve_exact(entregas.len()).map_err(|_| Error::SinMemoria)?;
    manijas.extend(entregas.into_iter().map(|entrega| entrega.manija));
    Ok(manijas)
}
