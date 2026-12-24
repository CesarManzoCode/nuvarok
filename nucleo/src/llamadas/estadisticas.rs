//! Llamadas de las estadísticas del núcleo: recorrer el árbol de nodos y leer
//! el valor de un nodo (declaración `estadisticas`).
//!
//! Las dos exigen un recurso `Estadisticas` (el raíz o uno derivado de ese
//! tipo) antes de leer nada de usuario. Escriben bytes en el formato de
//! `comun::estadisticas`. Ninguna toma un candado con espera: lo que no se
//! pueda leer sin esperar devuelve `DebeEsperar`.

use alloc::vec::Vec;

use comun::estadisticas::{Escritor, MAX_RUTA};
use comun::llamadas::{Error, TipoRecurso};

use super::{Resultado, Salida, a_largo, a_u32, argumentos, usuario};
use crate::cpu::MarcoInterrupcion;
use crate::estadisticas;
use crate::objetos::recurso::exigir;

/// Más bytes que se arman para una respuesta, aunque el programa dé un búfer
/// mayor. Una respuesta que necesita más es `FueraDeRango`.
const MAX_BYTES_RESPUESTA: usize = 256 * 1024;
/// Bytes con que se arma primero: casi toda respuesta cabe, y así no se pone en
/// cero el búfer entero que ofrezca el programa.
const BYTES_PRIMERO: usize = 1024;

/// Lee la ruta de usuario y arma la respuesta con `producir`, que escribe en
/// el `Escritor` y devuelve un número que va en `rdx` (la cantidad de hijos).
/// Si lo escrito no cabe en `largo` bytes: `BuferChico` con los bytes
/// necesarios en `rdx`.
fn responder(
    marco: &mut MarcoInterrupcion,
    producir: impl Fn(&str, &mut Escritor) -> Result<usize, Error>,
) -> Resultado {
    // `rdx` trae el tercer argumento: se lee antes de ponerlo en 0, porque
    // solo dice algo en `BuferChico` (los bytes necesarios).
    let [recurso, ruta, largo_ruta, destino, largo, ..] = argumentos(marco);
    marco.rdx = 0;
    exigir(a_u32(recurso)?, TipoRecurso::Estadisticas)?;
    let largo_ruta = a_largo(largo_ruta)?;
    if largo_ruta > MAX_RUTA {
        return Err(Error::ArgumentoInvalido);
    }
    let ruta = usuario::leer_texto(ruta, largo_ruta)?;
    let capacidad = a_largo(largo)?.min(MAX_BYTES_RESPUESTA);
    let mut reservado = capacidad.min(BYTES_PRIMERO);
    let (bytes, necesario, extra) = loop {
        let mut bytes: Vec<u8> = Vec::new();
        bytes.try_reserve_exact(reservado).map_err(|_| Error::SinMemoria)?;
        bytes.resize(reservado, 0);
        let mut escritor = Escritor::nuevo(&mut bytes);
        let extra = producir(&ruta, &mut escritor)?;
        let necesario = escritor.necesario();
        if necesario <= reservado || reservado == capacidad {
            break (bytes, necesario, extra);
        }
        // No cupo en lo primero y el programa dio más: se arma de nuevo entero.
        reservado = capacidad;
    };
    if necesario > capacidad {
        if necesario > MAX_BYTES_RESPUESTA {
            return Err(Error::FueraDeRango);
        }
        marco.rdx = necesario as u64;
        return Err(Error::BuferChico);
    }
    usuario::escribir_bytes(destino, &bytes[..necesario])?;
    Ok(Salida::dos(necesario as u64, extra as u64))
}

/// `EstadisticasListar(recurso, *ruta, largo_ruta, *buf, largo) -> bytes`;
/// `rdx` = cantidad de hijos.
pub fn estadisticas_listar(marco: &mut MarcoInterrupcion) -> Resultado {
    responder(marco, estadisticas::listar)
}

/// `EstadisticasLeer(recurso, *ruta, largo_ruta, *buf, largo) -> bytes`.
pub fn estadisticas_leer(marco: &mut MarcoInterrupcion) -> Resultado {
    responder(marco, |ruta, salida| estadisticas::leer(ruta, salida).map(|()| 0))
}
