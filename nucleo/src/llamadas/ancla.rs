//! Llamadas del ancla: `AnclaInfo`, `AnclaLevantar`, `MsrLeer` y `MsrEscribir`.
//! Todas piden un recurso `TipoRecurso::Ancla` (o el raíz).
//!
//! El núcleo solo guarda, por proceso, qué protecciones están levantadas; cada
//! una la mira la pieza que la aplica, siempre en el proceso que llama. Quién
//! puede levantarlas y por cuánto tiempo lo decide el programa que tiene el
//! recurso (D-021, D-032).

use alloc::sync::Arc;

use comun::llamadas::{Error, TipoRecurso, derechos, evento_seguridad, proteccion_base};

use super::objetos::proceso_actual;
use super::{Resultado, Salida, a_largo, a_u32, argumentos};
use crate::cpu::{MarcoInterrupcion, msr};
use crate::objetos::recurso;
use crate::tareas::Proceso;

fn exigir(r: u64) -> Result<(), Error> {
    recurso::exigir(a_u32(r).map_err(|_| Error::ManijaInvalida)?, TipoRecurso::Ancla).map(drop)
}

/// El proceso de la manija `p`, o el que llama si es 0. La manija solo dice
/// cuál: el poder lo da el recurso.
fn proceso_de(p: u64) -> Result<Arc<Proceso>, Error> {
    let actual = proceso_actual()?;
    if p == 0 {
        return Ok(actual);
    }
    let manija = a_u32(p).map_err(|_| Error::ManijaInvalida)?;
    actual.manijas().obtener_como::<Proceso>(manija, derechos::LEER_PROPIEDADES)
}

/// `AnclaInfo(recurso, proceso) -> máscara levantada`; `rdx` = las que se
/// pueden levantar.
pub fn ancla_info(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, p, ..] = argumentos(marco);
    exigir(r)?;
    let levantadas = proceso_de(p)?.protecciones_levantadas();
    Ok(Salida::dos(u64::from(levantadas), u64::from(proteccion_base::TODAS)))
}

/// `AnclaLevantar(recurso, proceso, máscara) -> máscara anterior`.
pub fn ancla_levantar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, p, mascara, ..] = argumentos(marco);
    exigir(r)?;
    let mascara = a_u32(mascara)?;
    if mascara & !proteccion_base::TODAS != 0 {
        return Err(Error::ArgumentoInvalido);
    }
    let proceso = proceso_de(p)?;
    if proceso.esta_terminado() {
        return Err(Error::EstadoIncorrecto);
    }
    let anterior = proceso.levantar_protecciones(mascara);
    if anterior != mascara {
        crate::seguridad::registrar_violacion(evento_seguridad::ANCLA, u64::from(mascara), u64::from(anterior), proceso.id());
    }
    Ok(Salida::uno(u64::from(anterior)))
}

/// Comprueba el recurso, y que quien llama tenga levantada `REGISTROS`.
fn exigir_registros(r: u64) -> Result<(), Error> {
    exigir(r)?;
    if !proceso_actual()?.levantada(proteccion_base::REGISTROS) {
        return Err(Error::SinDerechos);
    }
    Ok(())
}

/// `MsrLeer(recurso, cpu, registro) -> 0`; `rdx` = valor (usa los 64 bits).
pub fn msr_leer(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, cpu, registro, ..] = argumentos(marco);
    exigir_registros(r)?;
    Ok(Salida::dos(0, msr::leer(a_largo(cpu)?, a_u32(registro)?)?))
}

/// `MsrEscribir(recurso, cpu, registro, valor) -> 0`.
pub fn msr_escribir(marco: &mut MarcoInterrupcion) -> Resultado {
    let [r, cpu, registro, valor, ..] = argumentos(marco);
    exigir_registros(r)?;
    msr::escribir(a_largo(cpu)?, a_u32(registro)?, valor)?;
    Ok(Salida::NADA)
}
