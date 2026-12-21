//! Llamadas del registro de seguridad y de las protecciones del núcleo
//! (`SeguridadLeer`, `SeguridadSuscribir`, `SeguridadInfo`, `SeguridadProbar`,
//! `HiloPilaSombra`). Las cuatro primeras piden un recurso
//! `TipoRecurso::Seguridad` (o el raíz).

use alloc::vec::Vec;

use comun::llamadas::{Error, EventoSeguridad, TipoRecurso, derechos, prueba_seguridad};

use super::objetos::{con_manijas, proceso_actual};
use super::{Resultado, Salida, a_largo, a_u32, argumentos, usuario};
use crate::cpu::MarcoInterrupcion;
use crate::objetos::recurso;
use crate::objetos::{Objeto, Puerto};
use crate::seguridad;
use crate::tareas::Hilo;

/// Eventos como mucho por `SeguridadLeer`.
const MAX_LEER: usize = 256;

fn manija(valor: u64) -> Result<u32, Error> {
    a_u32(valor).map_err(|_| Error::ManijaInvalida)
}

/// `SeguridadLeer(recurso, desde, *EventoSeguridad, capacidad) -> copiados`;
/// `rdx` = secuencia desde la que seguir.
pub fn seguridad_leer(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, desde, destino, capacidad, ..] = argumentos(marco);
    recurso::exigir(manija(r)?, TipoRecurso::Seguridad)?;
    let capacidad = a_largo(capacidad)?.min(MAX_LEER);
    if capacidad == 0 {
        return Err(Error::ArgumentoInvalido);
    }
    let mut eventos: Vec<EventoSeguridad> = Vec::new();
    eventos.try_reserve_exact(capacidad).map_err(|_| Error::SinMemoria)?;
    eventos.resize(capacidad, EventoSeguridad::default());
    let (copiados, siguiente) = seguridad::leer(desde, &mut eventos);
    usuario::escribir_arreglo(destino, &eventos[..copiados])?;
    Ok(Salida::dos(copiados as u64, siguiente))
}

/// `SeguridadSuscribir(recurso, puerto, clave) -> secuencia del próximo evento`.
pub fn seguridad_suscribir(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, puerto, clave, ..] = argumentos(marco);
    recurso::exigir(manija(r)?, TipoRecurso::Seguridad)?;
    let puerto = proceso_actual()?.manijas().obtener_como::<Puerto>(manija(puerto)?, derechos::ESCRIBIR)?;
    let proximo = seguridad::suscribir(puerto, clave)?;
    Ok(Salida::uno(proximo & (u64::MAX >> 1)))
}

/// `SeguridadInfo(recurso, *InfoSeguridad) -> 0`.
pub fn seguridad_info(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, destino, ..] = argumentos(marco);
    recurso::exigir(manija(r)?, TipoRecurso::Seguridad)?;
    usuario::escribir(destino, &seguridad::info())?;
    Ok(Salida::NADA)
}

/// `SeguridadProbar(recurso, prueba, argumento) -> resultado`.
pub fn seguridad_probar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, prueba, argumento, ..] = argumentos(marco);
    recurso::exigir(manija(r)?, TipoRecurso::Seguridad)?;
    let valor = match a_u32(prueba).map_err(|_| Error::ArgumentoInvalido)? {
        prueba_seguridad::CANARIO => seguridad::pruebas::canario()?,
        prueba_seguridad::CANARIO_PILAS => seguridad::pruebas::canario_pilas(),
        // La dirección es del núcleo: con el bit 63 se leería como error.
        prueba_seguridad::PILA_SOMBRA_NUCLEO => seguridad::pruebas::pila_sombra_nucleo()? & (u64::MAX >> 1),
        prueba_seguridad::VOLCADO => {
            let memoria = crate::fallos::volcado::armar_prueba()?;
            let derechos_manija = memoria.derechos_por_defecto() & !(derechos::ESCRIBIR | derechos::EJECUTAR);
            u64::from(con_manijas(|tabla| tabla.agregar(memoria, derechos_manija))?)
        }
        prueba_seguridad::EVENTO => seguridad::pruebas::evento(argumento),
        prueba_seguridad::FALLO_CANARIO => seguridad::pruebas::fallo_canario()?,
        prueba_seguridad::FALLO_PILA_SOMBRA => seguridad::pruebas::fallo_pila_sombra()?,
        _ => return Err(Error::ArgumentoInvalido),
    };
    Ok(Salida::uno(valor))
}

/// `HiloPilaSombra(hilo, *InfoPilaSombra) -> 0`.
pub fn hilo_pila_sombra(marco: &mut MarcoInterrupcion) -> Resultado {
    let [h, destino, ..] = argumentos(marco);
    let hilo = con_manijas(|tabla| tabla.obtener_como::<Hilo>(manija(h)?, derechos::LEER))?;
    let actual = core::ptr::eq(alloc::sync::Arc::as_ptr(&hilo), crate::tareas::hilo_actual_crudo());
    usuario::escribir(destino, &hilo.cet().info(actual))?;
    Ok(Salida::NADA)
}
