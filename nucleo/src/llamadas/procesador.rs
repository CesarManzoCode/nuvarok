//! Llamadas que describen el procesador. Son solo lectura y no piden recurso:
//! casi todo lo puede leer cualquier programa con CPUID.

use comun::llamadas::{AtaqueProcesador, Error};

use super::usuario;
use super::{Resultado, Salida, argumentos};
use crate::cpu::{MarcoInterrupcion, identidad, mitigaciones};

/// `ProcesadorInfo(cpu, *InfoProcesador) -> 0`.
pub fn procesador_info(marco: &mut MarcoInterrupcion) -> Resultado {
    let [cpu, destino, ..] = argumentos(marco);
    let indice = usize::try_from(cpu).map_err(|_| Error::FueraDeRango)?;
    let info = identidad::de(indice).ok_or(Error::FueraDeRango)?;
    usuario::escribir(destino, info)?;
    Ok(Salida::NADA)
}

/// `texto` recortado a `N` bytes sin partir una letra, con ceros al final.
fn texto<const N: usize>(texto: &str) -> [u8; N] {
    let mut salida = [0u8; N];
    let mut largo = texto.len().min(N);
    while !texto.is_char_boundary(largo) {
        largo -= 1;
    }
    salida[..largo].copy_from_slice(&texto.as_bytes()[..largo]);
    salida
}

/// `ProcesadorAtaques(índice, *AtaqueProcesador) -> cantidad`.
pub fn procesador_ataques(marco: &mut MarcoInterrupcion) -> Resultado {
    let [indice, destino, ..] = argumentos(marco);
    let informe = mitigaciones::informe();
    let linea = usize::try_from(indice).ok().and_then(|i| informe.get(i)).ok_or(Error::FueraDeRango)?;
    let ataque = AtaqueProcesador {
        estado: linea.estado as u32,
        _relleno: 0,
        nombre: texto(linea.nombre),
        opcion: texto(linea.opcion),
        detalle: texto(linea.detalle),
    };
    usuario::escribir(destino, &ataque)?;
    Ok(Salida::uno(informe.len() as u64))
}
