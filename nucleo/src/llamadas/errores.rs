//! Llamadas de errores de hardware: contadores de memoria, machine check y
//! PCIe, suscripción a los avisos de memoria, estado AER de una función y
//! suscripción del dueño de un aparato a sus errores de PCIe.

use comun::llamadas::{TipoRecurso, derechos};

use super::objetos::proceso_actual;
use super::usuario;
use super::{Resultado, Salida, a_u32, argumentos};
use crate::aparatos::pci::Direccion;
use crate::aparatos::{Aparato, errores_pcie};
use crate::cpu::MarcoInterrupcion;
use crate::objetos::{Puerto, recurso};

fn manija(valor: u64) -> Result<u32, comun::llamadas::Error> {
    a_u32(valor).map_err(|_| comun::llamadas::Error::ManijaInvalida)
}

/// `ErroresContadores(recurso, *ContadoresErrores) -> 0`.
pub fn errores_contadores(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, destino, ..] = argumentos(marco);
    recurso::exigir(manija(r)?, TipoRecurso::ErroresHardware)?;
    let contadores = crate::errores::contadores();
    usuario::escribir(destino, &contadores)?;
    Ok(Salida::NADA)
}

/// `ErroresSuscribir(recurso, puerto, clave) -> generación actual`.
pub fn errores_suscribir(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, puerto, clave, ..] = argumentos(marco);
    recurso::exigir(manija(r)?, TipoRecurso::ErroresHardware)?;
    let puerto = proceso_actual()?.manijas().obtener_como::<Puerto>(manija(puerto)?, derechos::ESCRIBIR)?;
    let generacion = crate::errores::suscribir(puerto, clave)?;
    // Crece de a uno por aviso: nunca llega al bit 63.
    Ok(Salida::uno(generacion & (u64::MAX >> 1)))
}

/// `ErroresAer(recurso, dirección, *EstadoAer) -> 0`.
pub fn errores_aer(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, direccion, destino, ..] = argumentos(marco);
    recurso::exigir(manija(r)?, TipoRecurso::ErroresHardware)?;
    let estado = errores_pcie::estado(Direccion::desde_empacada(direccion)?)?;
    usuario::escribir(destino, &estado)?;
    Ok(Salida::NADA)
}

/// `AparatoErrores(aparato, puerto, clave) -> 0`.
pub fn aparato_errores(marco: &mut MarcoInterrupcion) -> Resultado {
    let [a, puerto, clave, ..] = argumentos(marco);
    let proceso = proceso_actual()?;
    let manijas = proceso.manijas();
    let a = manijas.obtener_como::<Aparato>(manija(a)?, derechos::LEER)?;
    let puerto = manijas.obtener_como::<Puerto>(manija(puerto)?, derechos::ESCRIBIR)?;
    Ok(Salida::uno(errores_pcie::suscribir_dueno(&a, puerto, clave)?))
}
