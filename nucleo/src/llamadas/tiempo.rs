//! Llamadas de relojes, sueño y temporizadores.

use alloc::sync::Arc;

use comun::llamadas::{Error, TEMPORIZADOR_AVISA, TipoRecurso, derechos};

use super::objetos::{agregar_manija, con_manijas};
use super::{Resultado, Salida, a_u32, argumentos};
use crate::cpu::MarcoInterrupcion;
use crate::objetos::recurso;
use crate::objetos::temporizador::{TemporizadorUsuario, validar_numero_aviso};
use crate::reloj;
use crate::tareas::Hilo;
use crate::tareas::espera::{self, Interrumpible};

/// `RelojMonotonico() -> nanosegundos`.
pub fn reloj_monotonico(_marco: &mut MarcoInterrupcion) -> Resultado {
    Ok(Salida::uno(reloj::monotonico() as u64))
}

/// `RelojPared() -> nanosegundos desde 1970` (0 si el reloj marca antes).
pub fn reloj_pared(_marco: &mut MarcoInterrupcion) -> Resultado {
    Ok(Salida::uno(reloj::pared().max(0) as u64))
}

/// `RelojParedFijar(recurso, nanosegundos) -> 0`.
pub fn reloj_pared_fijar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [manija, nanosegundos, ..] = argumentos(marco);
    recurso::exigir(a_u32(manija).map_err(|_| Error::ManijaInvalida)?, TipoRecurso::Reloj)?;
    reloj::fijar_pared(nanosegundos as i64)?;
    Ok(Salida::NADA)
}

/// `RelojParedAjustar(recurso, ppb) -> 0`.
pub fn reloj_pared_ajustar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [manija, ppb, ..] = argumentos(marco);
    recurso::exigir(a_u32(manija).map_err(|_| Error::ManijaInvalida)?, TipoRecurso::Reloj)?;
    reloj::ajustar_pared(ppb as i64)?;
    Ok(Salida::NADA)
}

/// `RelojParedGuardar(recurso) -> 0`.
pub fn reloj_pared_guardar(marco: &mut MarcoInterrupcion) -> Resultado {
    let manija = marco.rdi;
    recurso::exigir(a_u32(manija).map_err(|_| Error::ManijaInvalida)?, TipoRecurso::Reloj)?;
    reloj::sincronizar_rtc()?;
    Ok(Salida::uno(0))
}

/// `Dormir(plazo) -> 0`. Interrumpible por avisos.
pub fn dormir(marco: &mut MarcoInterrupcion) -> Resultado {
    let [plazo, ..] = argumentos(marco);
    espera::dormir_hasta(plazo as i64, Interrumpible::Si)?;
    Ok(Salida::NADA)
}

/// `TemporizadorCrear(opciones, hilo, numero_aviso) -> manija`.
pub fn temporizador_crear(marco: &mut MarcoInterrupcion) -> Resultado {
    let [opciones, hilo, numero, ..] = argumentos(marco);
    let opciones = a_u32(opciones)?;
    if opciones & !TEMPORIZADOR_AVISA != 0 {
        return Err(Error::ArgumentoInvalido);
    }
    let aviso = if opciones & TEMPORIZADOR_AVISA != 0 {
        let numero = a_u32(numero)?;
        validar_numero_aviso(numero)?;
        let hilo = a_u32(hilo).map_err(|_| Error::ManijaInvalida)?;
        let hilo: Arc<Hilo> = con_manijas(|tabla| tabla.obtener_como::<Hilo>(hilo, derechos::AVISAR))?;
        Some((hilo, numero))
    } else {
        None
    };
    let manija = agregar_manija(TemporizadorUsuario::nuevo(aviso))?;
    Ok(Salida::uno(u64::from(manija)))
}

fn temporizador(manija: u64) -> Result<Arc<TemporizadorUsuario>, Error> {
    let manija = a_u32(manija).map_err(|_| Error::ManijaInvalida)?;
    con_manijas(|tabla| tabla.obtener_como::<TemporizadorUsuario>(manija, derechos::ESCRIBIR))
}

/// `TemporizadorArmar(temporizador, plazo, holgura_ns) -> 0`.
pub fn temporizador_armar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [manija, plazo, holgura, ..] = argumentos(marco);
    temporizador(manija)?.armar(plazo as i64, holgura);
    Ok(Salida::NADA)
}

/// `TemporizadorCancelar(temporizador) -> 0`.
pub fn temporizador_cancelar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [manija, ..] = argumentos(marco);
    temporizador(manija)?.cancelar();
    Ok(Salida::NADA)
}
