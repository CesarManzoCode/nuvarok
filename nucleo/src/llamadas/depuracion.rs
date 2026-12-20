//! Llamadas del transporte del depurador del núcleo en modo usuario
//! (declaración `depurador`, I-030).
//!
//! `DepuracionConectar` exige un recurso `Depuracion` (o el raíz) y entrega
//! el objeto `TransporteDepuracion`; `DepuracionIntercambiar` pasa bytes en
//! los dos sentidos. Lo que hace el depurador con esos bytes está en
//! `depurador::transporte`.

use alloc::vec::Vec;

use comun::llamadas::{Error, MAX_INTERCAMBIO_DEPURACION, TipoRecurso, derechos};

use super::objetos::{agregar_manija, con_manijas};
use super::{Resultado, Salida, a_largo, a_u32, argumentos, usuario};
use crate::cpu::MarcoInterrupcion;
use crate::depurador::transporte::{self, Transporte};
use crate::objetos::recurso::exigir;

/// Espera más larga que se acepta en un intercambio.
const MAX_ESPERA_NS: u64 = 100_000_000;

/// `DepuracionConectar(recurso, modo) -> manija`.
pub fn depuracion_conectar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [recurso, modo, ..] = argumentos(marco);
    exigir(a_u32(recurso)?, TipoRecurso::Depuracion)?;
    let objeto = transporte::conectar(a_u32(modo)?)?;
    match agregar_manija(objeto.clone()) {
        Ok(manija) => Ok(Salida::uno(u64::from(manija))),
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
