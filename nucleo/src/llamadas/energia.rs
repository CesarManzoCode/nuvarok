//! Llamadas de energía: apagar, reiniciar, suspender, política de
//! frecuencia, información y eventos. Todas piden una manija de recurso con
//! la parte `Energia`.

use comun::llamadas::{Error, InfoEnergia, PoliticaFrecuencia, Suspension, TipoRecurso, derechos};

use super::objetos::{agregar_manija, con_manijas};
use super::{Resultado, Salida, a_u32, argumentos, usuario};
use crate::cpu::MarcoInterrupcion;
use crate::energia;
use crate::objetos::recurso;

/// Exige que `manija` sea un recurso con la parte `Energia`.
fn exigir_energia(manija: u64) -> Result<(), Error> {
    recurso::exigir(a_u32(manija).map_err(|_| Error::ManijaInvalida)?, TipoRecurso::Energia)?;
    Ok(())
}

/// `EnergiaApagar(recurso)`: no vuelve si se apaga.
pub fn energia_apagar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [manija, ..] = argumentos(marco);
    exigir_energia(manija)?;
    let Err(e) = energia::apagar();
    Err(e)
}

/// `EnergiaReiniciar(recurso)`: no vuelve.
pub fn energia_reiniciar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [manija, ..] = argumentos(marco);
    exigir_energia(manija)?;
    energia::reiniciar()
}

/// `EnergiaSuspender(recurso, *Suspension) -> 0` después de despertar.
pub fn energia_suspender(marco: &mut MarcoInterrupcion) -> Resultado {
    let [manija, peticion, ..] = argumentos(marco);
    exigir_energia(manija)?;
    let peticion: Suspension = usuario::leer(peticion)?;
    energia::suspender(peticion)?;
    Ok(Salida::NADA)
}

/// `EnergiaFrecuencia(recurso, *PoliticaFrecuencia) -> 0`.
pub fn energia_frecuencia(marco: &mut MarcoInterrupcion) -> Resultado {
    let [manija, politica, ..] = argumentos(marco);
    exigir_energia(manija)?;
    let politica: PoliticaFrecuencia = usuario::leer(politica)?;
    energia::fijar_politica(politica)?;
    Ok(Salida::NADA)
}

/// `EnergiaInfo(recurso, *InfoEnergia) -> 0`.
pub fn energia_info(marco: &mut MarcoInterrupcion) -> Resultado {
    let [manija, destino, ..] = argumentos(marco);
    exigir_energia(manija)?;
    let info: InfoEnergia = energia::info();
    usuario::escribir(destino, &info)?;
    Ok(Salida::NADA)
}

/// `EnergiaEventosObtener(recurso) -> manija` del evento con `senales::ENERGIA`.
pub fn energia_eventos_obtener(marco: &mut MarcoInterrupcion) -> Resultado {
    let [manija, ..] = argumentos(marco);
    exigir_energia(manija)?;
    let evento = energia::suscribir()?;
    let nueva = agregar_manija(evento)?;
    Ok(Salida::uno(u64::from(nueva)))
}

/// `EnergiaEventos(recurso) -> máscara` de `evento_energia` pendientes (los limpia).
pub fn energia_eventos(marco: &mut MarcoInterrupcion) -> Resultado {
    let [manija, ..] = argumentos(marco);
    exigir_energia(manija)?;
    Ok(Salida::uno(u64::from(energia::leer_eventos()?)))
}

/// `EnergiaNotificaciones(recurso, puerto, clave)`: registra el puerto que recibe
/// las notificaciones del AML. Exige escribir en el puerto.
pub fn energia_notificaciones(marco: &mut MarcoInterrupcion) -> Resultado {
    let [manija, puerto, clave, ..] = argumentos(marco);
    exigir_energia(manija)?;
    let puerto = a_u32(puerto).map_err(|_| Error::ManijaInvalida)?;
    let puerto = con_manijas(|tabla| tabla.obtener_como::<crate::objetos::Puerto>(puerto, derechos::ESCRIBIR))?;
    energia::registrar_puerto_notificaciones(puerto, clave);
    Ok(Salida::NADA)
}
