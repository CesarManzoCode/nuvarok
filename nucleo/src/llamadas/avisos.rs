//! Llamadas de avisos, modo huésped, rangos de reparo y canales de excepciones.

use comun::llamadas::{EXCEPCIONES_DEPURADOR, Error, derechos};

use super::objetos::{agregar_manija, con_manijas, proceso_actual};
use super::{Resultado, Salida, a_u32, argumentos};
use crate::avisos::{self, huesped};
use crate::cpu::MarcoInterrupcion;
use crate::objetos::Objeto;
use crate::tareas::{self, Grupo, Hilo, Proceso};

fn manija(valor: u64) -> Result<u32, Error> {
    a_u32(valor).map_err(|_| Error::ManijaInvalida)
}

/// `AvisoConfigurar(entrada, pila_alterna, tamano_pila) -> 0`.
pub fn aviso_configurar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [entrada, pila, tamano, ..] = argumentos(marco);
    tareas::hilo_actual().avisos().configurar(entrada, pila, tamano)?;
    Ok(Salida::NADA)
}

/// `AvisoMascara(bloquear, desbloquear) -> 0; rdx = máscara anterior`. La
/// máscara usa los 64 bits y no cabe en `rax` (ver la convención de llamada).
pub fn aviso_mascara(marco: &mut MarcoInterrupcion) -> Resultado {
    let [bloquear, desbloquear, ..] = argumentos(marco);
    let anterior = tareas::hilo_actual().avisos().cambiar_mascara(bloquear, desbloquear);
    Ok(Salida::dos(0, anterior))
}

/// `AvisoEnviar(hilo, numero, dato) -> 0`.
pub fn aviso_enviar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [hilo, numero, dato, ..] = argumentos(marco);
    let destino = con_manijas(|tabla| tabla.obtener_como::<Hilo>(manija(hilo)?, derechos::AVISAR))?;
    let remitente = Objeto::id(&*tareas::hilo_actual());
    avisos::enviar(&destino, a_u32(numero)?, dato, remitente)?;
    Ok(Salida::NADA)
}

/// `AvisoEnviarProceso(proceso, numero, dato) -> 0`.
pub fn aviso_enviar_proceso(marco: &mut MarcoInterrupcion) -> Resultado {
    let [proceso, numero, dato, ..] = argumentos(marco);
    let proceso = con_manijas(|tabla| tabla.obtener_como::<Proceso>(manija(proceso)?, derechos::AVISAR))?;
    let numero = a_u32(numero)?;
    let destino = avisos::elegir_hilo(&proceso, numero)?;
    let remitente = Objeto::id(&*tareas::hilo_actual());
    avisos::enviar(&destino, numero, dato, remitente)?;
    Ok(Salida::NADA)
}

/// `AvisoVolver(*MarcoAviso)`: no vuelve a quien llama; restaura el marco.
pub fn aviso_volver(marco: &mut MarcoInterrupcion) -> Resultado {
    let [direccion, ..] = argumentos(marco);
    avisos::volver(marco, direccion)?;
    Ok(Salida::MarcoCambiado)
}

/// `AvisoPendientes() -> 0; rdx = máscara de pendientes` (como en `AvisoMascara`).
pub fn aviso_pendientes(_marco: &mut MarcoInterrupcion) -> Resultado {
    Ok(Salida::dos(0, tareas::hilo_actual().avisos().pendientes()))
}

/// `AvisoTomar(mascara) -> número; rdx = dato`.
pub fn aviso_tomar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [mascara, ..] = argumentos(marco);
    let (numero, dato, _) = tareas::hilo_actual().avisos().tomar(mascara).ok_or(Error::NoEncontrado)?;
    Ok(Salida::dos(u64::from(numero), dato))
}

/// `HuespedEntrar(*EstadoHuesped, opciones) -> SalidaHuesped`.
pub fn huesped_entrar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [estado, opciones, ..] = argumentos(marco);
    huesped::entrar(marco, estado, a_u32(opciones)?)
}

/// `HuespedExpulsar(hilo) -> 0`.
pub fn huesped_expulsar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [hilo, ..] = argumentos(marco);
    let hilo = con_manijas(|tabla| tabla.obtener_como::<Hilo>(manija(hilo)?, derechos::AVISAR))?;
    huesped::expulsar(&hilo)?;
    Ok(Salida::NADA)
}

/// `RangoReparo(inicio, fin, reparo) -> 0`.
pub fn rango_reparo(marco: &mut MarcoInterrupcion) -> Resultado {
    let [inicio, fin, reparo, ..] = argumentos(marco);
    proceso_actual()?.rangos_reparo().fijar(inicio, fin, reparo)?;
    Ok(Salida::NADA)
}

/// `ProcesoCanalExcepciones(proceso, opciones) -> manija canal`. El canal
/// de depurador pide `DEPURAR`; el normal, `ADMINISTRAR`.
pub fn proceso_canal_excepciones(marco: &mut MarcoInterrupcion) -> Resultado {
    let [proceso, opciones, ..] = argumentos(marco);
    let opciones = a_u32(opciones)?;
    if opciones & !EXCEPCIONES_DEPURADOR != 0 {
        return Err(Error::ArgumentoInvalido);
    }
    let depurador = opciones & EXCEPCIONES_DEPURADOR != 0;
    let requeridos = if depurador { derechos::DEPURAR } else { derechos::ADMINISTRAR };
    let proceso = con_manijas(|tabla| tabla.obtener_como::<Proceso>(manija(proceso)?, requeridos))?;
    let canal = proceso.canales_excepcion().crear(depurador)?;
    let nueva = agregar_manija(canal)?;
    Ok(Salida::uno(u64::from(nueva)))
}

/// `HiloCanalExcepciones(hilo) -> manija canal`.
pub fn hilo_canal_excepciones(marco: &mut MarcoInterrupcion) -> Resultado {
    let [hilo, ..] = argumentos(marco);
    let hilo = con_manijas(|tabla| tabla.obtener_como::<Hilo>(manija(hilo)?, derechos::ADMINISTRAR))?;
    let canal = hilo.canales_excepcion().crear(false)?;
    let nueva = agregar_manija(canal)?;
    Ok(Salida::uno(u64::from(nueva)))
}

/// `GrupoCanalExcepciones(grupo) -> manija canal`.
pub fn grupo_canal_excepciones(marco: &mut MarcoInterrupcion) -> Resultado {
    let [grupo, ..] = argumentos(marco);
    let grupo = con_manijas(|tabla| tabla.obtener_como::<Grupo>(manija(grupo)?, derechos::ADMINISTRAR))?;
    let canal = grupo.canales_excepcion().crear(false)?;
    let nueva = agregar_manija(canal)?;
    Ok(Salida::uno(u64::from(nueva)))
}
