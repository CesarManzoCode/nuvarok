//! Llamadas del transporte del depurador del núcleo en modo usuario
//! (declaración `depurador`, I-030).
//!
//! `DepuracionConectar` exige un recurso `Depuracion` (o el raíz) y entrega
//! el objeto `TransporteDepuracion`; `DepuracionIntercambiar` pasa bytes en
//! los dos sentidos. Lo que hace el depurador con esos bytes está en
//! `depurador::transporte`.

use alloc::vec::Vec;

use comun::llamadas::{Error, MAX_CLAVE_DEPURACION_RED, MAX_INTERCAMBIO_DEPURACION, TipoRecurso, derechos, modo_depurador};

use super::objetos::{agregar_manija, con_manijas};
use super::{Resultado, Salida, a_largo, a_u32, argumentos, usuario};
use crate::cpu::MarcoInterrupcion;
use crate::depurador::transporte::{self, Transporte};
use crate::objetos::recurso::exigir;

/// Espera más larga que se acepta en un intercambio.
const MAX_ESPERA_NS: u64 = 100_000_000;

/// `DepuracionConectar(recurso, modo, *clave, capacidad_clave) -> manija`;
/// `rdx` = largo de la clave entregada (solo con `modo_depurador::RED`).
pub fn depuracion_conectar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [recurso, modo, clave, capacidad, ..] = argumentos(marco);
    exigir(a_u32(recurso)?, TipoRecurso::Depuracion)?;
    let modo = a_u32(modo)?;
    // Por la red solo con la opción de arranque `depuracion_red=<clave>`.
    let clave_red = if modo & modo_depurador::RED != 0 {
        let clave_red = transporte::clave_red().ok_or(Error::NoEncontrado)?;
        if a_largo(capacidad)? < MAX_CLAVE_DEPURACION_RED {
            return Err(Error::ArgumentoInvalido);
        }
        Some(clave_red)
    } else {
        None
    };
    let objeto = transporte::conectar(modo)?;
    if let Some(bytes) = clave_red
        && let Err(error) = usuario::escribir_bytes(clave, bytes)
    {
        transporte::desconectar(&objeto);
        return Err(error);
    }
    match agregar_manija(objeto.clone()) {
        Ok(manija) => Ok(Salida::dos(u64::from(manija), clave_red.map_or(0, |c| c.len() as u64))),
        Err(error) => {
            // Nadie tiene la manija: se suelta el transporte.
            transporte::desconectar(&objeto);
            Err(error)
        }
    }
}

/// `DepuracionIntercambiar(transporte, *entrada, largo_entrada, *salida,
/// capacidad_salida, espera_ns) -> bytes de salida`; `rdx` = bytes de entrada tomados.
pub fn depuracion_intercambiar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [manija, entrada, largo_entrada, salida, capacidad, espera_ns] = argumentos(marco);
    let objeto = con_manijas(|tabla| tabla.obtener_como::<Transporte>(a_u32(manija)?, derechos::LEER | derechos::ESCRIBIR))?;
    let largo_entrada = a_largo(largo_entrada)?.min(MAX_INTERCAMBIO_DEPURACION);
    let capacidad = a_largo(capacidad)?.min(MAX_INTERCAMBIO_DEPURACION);
    // Lo de usuario se copia antes de entrar a la parte sin interrupciones.
    let bytes_entrada = if largo_entrada > 0 { usuario::leer_bytes(entrada, largo_entrada)? } else { Vec::new() };
    let mut bytes_salida: Vec<u8> = Vec::new();
    bytes_salida.try_reserve_exact(capacidad).map_err(|_| Error::SinMemoria)?;
    bytes_salida.resize(capacidad, 0);
    let (tomados, entregados) =
        transporte::intercambiar(&objeto, &bytes_entrada, &mut bytes_salida, espera_ns.min(MAX_ESPERA_NS))?;
    if entregados > 0 {
        usuario::escribir_bytes(salida, &bytes_salida[..entregados])?;
    }
    Ok(Salida::dos(entregados as u64, tomados as u64))
}
