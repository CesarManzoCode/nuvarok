//! Llamadas de virtualización: máquinas virtuales y procesadores virtuales
//! (pieza `virtualizacion`).
//!
//! Derechos que pide cada una sobre sus manijas:
//! - `MaquinaCrear`: un recurso que permita `TipoRecurso::Virtualizacion`.
//! - `MaquinaMapear`, `MaquinaDesmapear`, `MaquinaTrampa` y
//!   `ProcesadorVirtualCrear`: `ESCRIBIR` sobre la máquina. La memoria de
//!   `MaquinaMapear` pide `MAPEAR | LEER`, más `ESCRIBIR` y `EJECUTAR` si el
//!   mapeo los da; el puerto de `MaquinaTrampa` pide `ESCRIBIR`.
//! - `ProcesadorVirtualCorrer`: `EJECUTAR`; `ProcesadorVirtualLeerEstado`:
//!   `LEER`; `ProcesadorVirtualEscribirEstado` y
//!   `ProcesadorVirtualInterrumpir`: `ESCRIBIR`.
//!
//! Sin SVM ni VT-x, o apagados por el firmware, todas devuelven `NoSoportado`
//! (el registro del arranque dice por qué).

use alloc::sync::Arc;

use comun::llamadas::{Error, Manija, SalidaInvitado, TipoRecurso, derechos, mapeo};

use super::usuario::{self, Plano};
use super::{Resultado, Salida, a_largo, a_u32, argumentos};
use crate::cpu::MarcoInterrupcion;
use crate::memoria::ObjetoMemoria;
use crate::objetos::{Objeto, Puerto, recurso};
use crate::tareas::{self, Proceso};
use crate::virtualizacion::interfaz::{
    ControlInvitado, EventosInvitado, RegistrosInvitado, SistemaInvitado, estado,
};
use crate::virtualizacion::{self as virt, Maquina, ProcesadorVirtual};

fn proceso() -> Result<Arc<Proceso>, Error> {
    tareas::proceso_actual().ok_or(Error::EstadoIncorrecto)
}

fn manija(valor: u64) -> Result<Manija, Error> {
    a_u32(valor)
}

fn maquina_con(proceso: &Proceso, m: u64, derechos_requeridos: u32) -> Result<Arc<Maquina>, Error> {
    proceso.manijas().obtener_como::<Maquina>(manija(m)?, derechos_requeridos)
}

fn procesador_con(proceso: &Proceso, m: u64, derechos_requeridos: u32) -> Result<Arc<ProcesadorVirtual>, Error> {
    proceso.manijas().obtener_como::<ProcesadorVirtual>(manija(m)?, derechos_requeridos)
}

/// `NoSoportado` si no hay virtualización.
fn exigir_soporte() -> Result<(), Error> {
    virt::soporte().map(|_| ())
}

/// `MaquinaCrear(recurso) -> manija`.
pub fn maquina_crear(marco: &mut MarcoInterrupcion) -> Resultado {
    let [recurso_manija, ..] = argumentos(marco);
    recurso::exigir(manija(recurso_manija)?, TipoRecurso::Virtualizacion)?;
    exigir_soporte()?;
    let p = proceso()?;
    let maquina = Maquina::crear()?;
    let derechos_manija = maquina.derechos_por_defecto();
    let m = p.manijas().agregar(maquina, derechos_manija)?;
    Ok(Salida::uno(u64::from(m)))
}

/// `MaquinaMapear(maquina, memoria, desplazamiento, direccion_invitado, largo, permisos) -> 0`.
pub fn maquina_mapear(marco: &mut MarcoInterrupcion) -> Resultado {
    let [m, memoria, desplazamiento, direccion, largo, permisos] = argumentos(marco);
    exigir_soporte()?;
    let permisos = a_u32(permisos)?;
    let p = proceso()?;
    let maquina = maquina_con(&p, m, derechos::ESCRIBIR)?;
    let mut derechos_memoria = derechos::MAPEAR | derechos::LEER;
    if permisos & mapeo::ESCRIBIR != 0 {
        derechos_memoria |= derechos::ESCRIBIR;
    }
    if permisos & mapeo::EJECUTAR != 0 {
        derechos_memoria |= derechos::EJECUTAR;
    }
    let objeto = p.manijas().obtener_como::<ObjetoMemoria>(manija(memoria)?, derechos_memoria)?;
    maquina.mapear(objeto, desplazamiento, direccion, largo, permisos)?;
    Ok(Salida::NADA)
}

/// `MaquinaDesmapear(maquina, direccion_invitado, largo) -> 0`.
pub fn maquina_desmapear(marco: &mut MarcoInterrupcion) -> Resultado {
    let [m, direccion, largo, ..] = argumentos(marco);
    exigir_soporte()?;
    let p = proceso()?;
    let maquina = maquina_con(&p, m, derechos::ESCRIBIR)?;
    maquina.desmapear(direccion, largo)?;
    Ok(Salida::NADA)
}

/// `MaquinaTrampa(maquina, tipo_trampa, direccion, largo, puerto, clave) -> 0`.
/// Con `puerto = 0` quita las trampas de ese tipo contenidas en el rango.
pub fn maquina_trampa(marco: &mut MarcoInterrupcion) -> Resultado {
    let [m, tipo, direccion, largo, puerto, clave] = argumentos(marco);
    exigir_soporte()?;
    let tipo = a_u32(tipo)?;
    let p = proceso()?;
    let maquina = maquina_con(&p, m, derechos::ESCRIBIR)?;
    if puerto == 0 {
        maquina.quitar_trampas(tipo, direccion, largo)?;
    } else {
        let puerto = p.manijas().obtener_como::<Puerto>(manija(puerto)?, derechos::ESCRIBIR)?;
        maquina.poner_trampa(tipo, direccion, largo, puerto, clave)?;
    }
    Ok(Salida::NADA)
}

/// `ProcesadorVirtualCrear(maquina, entrada) -> manija`. El procesador queda
/// ligado al hilo que lo crea: solo ese hilo lo corre y lee o escribe su estado.
pub fn procesador_virtual_crear(marco: &mut MarcoInterrupcion) -> Resultado {
    let [m, entrada, ..] = argumentos(marco);
    exigir_soporte()?;
    let p = proceso()?;
    let maquina = maquina_con(&p, m, derechos::ESCRIBIR)?;
    let procesador = ProcesadorVirtual::crear(maquina, entrada)?;
    let derechos_manija = procesador.derechos_por_defecto();
    let nueva = p.manijas().agregar(procesador, derechos_manija)?;
    Ok(Salida::uno(u64::from(nueva)))
}

/// `ProcesadorVirtualCorrer(procesador, *SalidaInvitado) -> 0`. Corre hasta
/// una salida que va al usuario y la deja en `*SalidaInvitado`.
pub fn procesador_virtual_correr(marco: &mut MarcoInterrupcion) -> Resultado {
    let [m, destino, ..] = argumentos(marco);
    exigir_soporte()?;
    let p = proceso()?;
    let procesador = procesador_con(&p, m, derechos::EJECUTAR)?;
    // El destino se comprueba antes de correr: una salida no se pierde por
    // un puntero malo (la del final solo puede fallar si el programa cambió
    // su memoria mientras tanto).
    if !crate::cpu::usuario::rango_de_usuario(destino, core::mem::size_of::<SalidaInvitado>()) {
        return Err(Error::DireccionInvalida);
    }
    drop(p);
    let salida = procesador.correr()?;
    usuario::escribir(destino, &salida)?;
    Ok(Salida::NADA)
}

/// Copia un estado de tipo `T` al usuario (`BuferChico` con el tamaño en `rdx`).
fn devolver<T: Plano>(marco: &mut MarcoInterrupcion, destino: u64, largo: usize, valor: &T) -> Resultado {
    let tamano = core::mem::size_of::<T>();
    if largo < tamano {
        marco.rdx = tamano as u64;
        return Err(Error::BuferChico);
    }
    if largo != tamano {
        return Err(Error::ArgumentoInvalido);
    }
    usuario::escribir(destino, valor)?;
    Ok(Salida::NADA)
}

/// Copia bytes de estado al usuario (`BuferChico` con el tamaño en `rdx`).
fn devolver_bytes(marco: &mut MarcoInterrupcion, destino: u64, largo: usize, bytes: &[u8]) -> Resultado {
    if largo < bytes.len() {
        marco.rdx = bytes.len() as u64;
        return Err(Error::BuferChico);
    }
    if largo != bytes.len() {
        return Err(Error::ArgumentoInvalido);
    }
    usuario::escribir_bytes(destino, bytes)?;
    Ok(Salida::NADA)
}

/// `ProcesadorVirtualLeerEstado(procesador, tipo_estado, *buf, largo) -> 0`.
pub fn procesador_virtual_leer_estado(marco: &mut MarcoInterrupcion) -> Resultado {
    let [m, tipo, destino, largo, ..] = argumentos(marco);
    exigir_soporte()?;
    let tipo = a_u32(tipo)?;
    let largo = a_largo(largo)?;
    ProcesadorVirtual::tamano_estado(tipo)?;
    let p = proceso()?;
    let procesador = procesador_con(&p, m, derechos::LEER)?;
    drop(p);
    match tipo {
        estado::GENERAL => devolver(marco, destino, largo, &procesador.leer_generales()?),
        estado::SISTEMA => devolver(marco, destino, largo, &procesador.leer_sistema()?),
        estado::CONTROL => devolver(marco, destino, largo, &procesador.leer_control()?),
        estado::EVENTOS => devolver(marco, destino, largo, &procesador.leer_eventos()?),
        estado::SALIDA => devolver(marco, destino, largo, &procesador.leer_salida()?),
        estado::VECTORIAL => devolver_bytes(marco, destino, largo, &procesador.leer_vectorial()?),
        estado::MSR => devolver_bytes(marco, destino, largo, &procesador.leer_mapa_msr()?),
        _ => Err(Error::ArgumentoInvalido),
    }
}

/// Lee de usuario un estado de tipo `T` de exactamente su tamaño.
fn leer_exacto<T: Plano>(origen: u64, largo: usize) -> Result<T, Error> {
    if largo != core::mem::size_of::<T>() {
        return Err(Error::ArgumentoInvalido);
    }
    usuario::leer::<T>(origen)
}

/// `ProcesadorVirtualEscribirEstado(procesador, tipo_estado, *buf, largo) -> 0`.
/// `estado::SALIDA` no se escribe.
pub fn procesador_virtual_escribir_estado(marco: &mut MarcoInterrupcion) -> Resultado {
    let [m, tipo, origen, largo, ..] = argumentos(marco);
    exigir_soporte()?;
    let tipo = a_u32(tipo)?;
    let largo = a_largo(largo)?;
    let tamano = ProcesadorVirtual::tamano_estado(tipo)?;
    if tipo == estado::SALIDA || largo != tamano {
        return Err(Error::ArgumentoInvalido);
    }
    let p = proceso()?;
    let procesador = procesador_con(&p, m, derechos::ESCRIBIR)?;
    drop(p);
    match tipo {
        estado::GENERAL => procesador.escribir_generales(&leer_exacto::<RegistrosInvitado>(origen, largo)?)?,
        estado::SISTEMA => procesador.escribir_sistema(&leer_exacto::<SistemaInvitado>(origen, largo)?)?,
        estado::CONTROL => procesador.escribir_control(&leer_exacto::<ControlInvitado>(origen, largo)?)?,
        estado::EVENTOS => procesador.escribir_eventos(&leer_exacto::<EventosInvitado>(origen, largo)?)?,
        estado::VECTORIAL => procesador.escribir_vectorial(&usuario::leer_bytes(origen, largo)?)?,
        estado::MSR => procesador.escribir_mapa_msr(&usuario::leer_bytes(origen, largo)?)?,
        _ => return Err(Error::ArgumentoInvalido),
    }
    Ok(Salida::NADA)
}

/// `ProcesadorVirtualInterrumpir(procesador, vector) -> 0`. `vector` es
/// 16..=255, `interrupcion::NMI` o `interrupcion::EXPULSAR`.
pub fn procesador_virtual_interrumpir(marco: &mut MarcoInterrupcion) -> Resultado {
    let [m, vector, ..] = argumentos(marco);
    exigir_soporte()?;
    let p = proceso()?;
    let procesador = procesador_con(&p, m, derechos::ESCRIBIR)?;
    procesador.interrumpir(vector)?;
    Ok(Salida::NADA)
}
