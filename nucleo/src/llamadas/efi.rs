//! Llamadas de las variables de UEFI (NVRAM): `EfiVariable*` y
//! `EfiVariablesInfo`.
//!
//! Todas exigen un recurso `TipoRecurso::VariablesEfi` (o el raíz) con
//! `objetos::recurso::exigir`. Copian de usuario a búferes del núcleo, llaman
//! a `efi` (que habla con el firmware) y copian el resultado de vuelta: el
//! firmware nunca ve memoria de usuario.

use comun::llamadas::{Error, GuidEfi, NombreVariableEfi, TipoRecurso, variable_efi};

use super::usuario;
use super::{Resultado, Salida, a_largo, a_u32, argumentos};
use crate::cpu::MarcoInterrupcion;
use crate::efi::{self, LecturaVariable, NombreEfi};
use crate::objetos::recurso;

fn exigir_recurso(valor: u64) -> Result<(), Error> {
    let manija = a_u32(valor).map_err(|_| Error::ManijaInvalida)?;
    recurso::exigir(manija, TipoRecurso::VariablesEfi).map(|_| ())
}

/// Lee de usuario un `NombreVariableEfi` y su nombre.
fn leer_nombre(direccion: u64) -> Result<(NombreEfi, GuidEfi), Error> {
    let pedido: NombreVariableEfi = usuario::leer(direccion)?;
    let largo = a_largo(pedido.largo_nombre)?;
    if largo > variable_efi::MAX_NOMBRE {
        return Err(Error::FueraDeRango);
    }
    if largo == 0 {
        return Err(Error::ArgumentoInvalido);
    }
    let unidades = usuario::leer_arreglo::<u16>(pedido.nombre, largo)?;
    Ok((NombreEfi::nuevo(&unidades)?, pedido.guid))
}

/// `EfiVariableLeer(recurso, *NombreVariableEfi, *buf, largo) -> bytes`;
/// `rdx` = atributos. Si no cabe: `BuferChico` con el tamaño en `rdx`.
pub fn efi_variable_leer(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, nombre, destino, largo, ..] = argumentos(marco);
    exigir_recurso(r)?;
    let (nombre, guid) = leer_nombre(nombre)?;
    let largo = a_largo(largo)?;
    match efi::leer_variable(&nombre, &guid, largo)? {
        LecturaVariable::Datos(datos, atributos) => {
            usuario::escribir_bytes(destino, &datos)?;
            Ok(Salida::dos(datos.len() as u64, u64::from(atributos)))
        }
        LecturaVariable::NoCabe(necesario) => {
            marco.rdx = necesario as u64;
            Err(Error::BuferChico)
        }
    }
}

/// `EfiVariableEscribir(recurso, *NombreVariableEfi, atributos, *datos, largo) -> 0`.
pub fn efi_variable_escribir(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, nombre, atributos, origen, largo, ..] = argumentos(marco);
    exigir_recurso(r)?;
    let (nombre, guid) = leer_nombre(nombre)?;
    let atributos = a_u32(atributos)?;
    let largo = a_largo(largo)?;
    if largo > variable_efi::MAX_DATOS {
        return Err(Error::FueraDeRango);
    }
    let datos = usuario::leer_bytes(origen, largo)?;
    efi::escribir_variable(&nombre, &guid, atributos, &datos)?;
    Ok(Salida::NADA)
}

/// `EfiVariableSiguiente(recurso, *NombreVariableEfi anterior, *nombre_u16,
/// capacidad_u16, *GuidEfi) -> largo del nombre`. Anterior con
/// `largo_nombre = 0`: la primera. Si no cabe: `BuferChico` con las unidades
/// en `rdx`. `NoEncontrado` al terminar.
pub fn efi_variable_siguiente(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, anterior, destino, capacidad, destino_guid, ..] = argumentos(marco);
    exigir_recurso(r)?;
    let pedido: NombreVariableEfi = usuario::leer(anterior)?;
    let anterior = if pedido.largo_nombre == 0 { None } else { Some(leer_nombre(anterior)?) };
    let capacidad = a_largo(capacidad)?;
    let (nombre, guid) = efi::siguiente_variable(anterior.as_ref().map(|(n, g)| (n, g)))?;
    if capacidad < nombre.len() {
        marco.rdx = nombre.len() as u64;
        return Err(Error::BuferChico);
    }
    usuario::escribir_arreglo(destino, &nombre)?;
    usuario::escribir(destino_guid, &guid)?;
    Ok(Salida::uno(nombre.len() as u64))
}

/// `EfiVariableBorrar(recurso, *NombreVariableEfi) -> 0`.
pub fn efi_variable_borrar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, nombre, ..] = argumentos(marco);
    exigir_recurso(r)?;
    let (nombre, guid) = leer_nombre(nombre)?;
    efi::borrar_variable(&nombre, &guid)?;
    Ok(Salida::NADA)
}

/// `EfiVariablesInfo(recurso, atributos, *InfoVariablesEfi) -> 0`.
pub fn efi_variables_info(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, atributos, destino, ..] = argumentos(marco);
    exigir_recurso(r)?;
    let info = efi::info_variables(a_u32(atributos)?)?;
    usuario::escribir(destino, &info)?;
    Ok(Salida::NADA)
}
