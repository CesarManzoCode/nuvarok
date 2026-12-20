//! Los niveles del árbol cuyos hijos dependen de lo que haya: CPU, estados C,
//! procesos, hilos, grupos y aparatos.
//!
//! Cada uno sabe dos cosas: dar el nombre de todos sus hijos
//! (`enumerar`) y reconocer el nombre de uno (`resolver`). Ninguno espera un
//! candado: los recorridos de procesos, hilos y grupos usan las funciones
//! `*_sin_esperar` de `tareas`, y si una lista está tomada devuelven
//! `DebeEsperar`.

use core::fmt::Write;

use comun::llamadas::Error;

use super::arbol;
use super::nombre::{Nombre, decimal};
use super::{Contexto, Dinamico};
use crate::cpu::percpu;
use crate::tareas;

/// Entrega `numero` como el nombre de un hijo.
fn emitir_numero(emitir: &mut dyn FnMut(&str), numero: u64) {
    let mut nombre = Nombre::nuevo();
    // Un número de hasta 20 cifras siempre cabe en el nombre.
    let _ = write!(nombre, "{numero}");
    emitir(nombre.como_str());
}

// --- CPU ------------------------------------------------------------------------------

fn enumerar_cpus(_contexto: &Contexto, emitir: &mut dyn FnMut(&str)) -> Result<(), Error> {
    for cpu in 0..percpu::cantidad() {
        emitir_numero(emitir, cpu as u64);
    }
    Ok(())
}

fn resolver_cpu(nombre: &str, contexto: &mut Contexto) -> Result<(), Error> {
    let cpu = decimal(nombre).ok_or(Error::NoEncontrado)?;
    if cpu >= percpu::cantidad() as u64 {
        return Err(Error::NoEncontrado);
    }
    contexto.cpu = cpu as usize;
    Ok(())
}

/// `cpu/<n>`.
pub static CPUS: Dinamico = Dinamico { resolver: resolver_cpu, enumerar: enumerar_cpus, elemento: &arbol::CPU };

/// `traza/cpu/<n>`.
pub static CPUS_TRAZA: Dinamico = Dinamico { resolver: resolver_cpu, enumerar: enumerar_cpus, elemento: &arbol::CPU_TRAZA };

// --- Estados C de una CPU ---------------------------------------------------------------

/// Cuántos estados C tiene la CPU del contexto.
fn cantidad_estados_c(cpu: usize) -> usize {
    crate::energia::estadisticas_reposo(cpu).map_or(0, |(_, cantidad, _)| cantidad)
}

fn enumerar_estados_c(contexto: &Contexto, emitir: &mut dyn FnMut(&str)) -> Result<(), Error> {
    for indice in 0..cantidad_estados_c(contexto.cpu) {
        emitir_numero(emitir, indice as u64);
    }
    Ok(())
}

fn resolver_estado_c(nombre: &str, contexto: &mut Contexto) -> Result<(), Error> {
    let indice = decimal(nombre).ok_or(Error::NoEncontrado)?;
    if indice >= cantidad_estados_c(contexto.cpu) as u64 {
        return Err(Error::NoEncontrado);
    }
    contexto.indice = indice as usize;
    Ok(())
}

/// `cpu/<n>/reposo/<i>`.
pub static ESTADOS_C: Dinamico =
    Dinamico { resolver: resolver_estado_c, enumerar: enumerar_estados_c, elemento: &arbol::ESTADO_C };

// --- Procesos e hilos -------------------------------------------------------------------

fn enumerar_procesos(_contexto: &Contexto, emitir: &mut dyn FnMut(&str)) -> Result<(), Error> {
    for proceso in tareas::procesos_sin_esperar()? {
        emitir_numero(emitir, proceso.id());
    }
    Ok(())
}

fn resolver_proceso(nombre: &str, contexto: &mut Contexto) -> Result<(), Error> {
    let id = decimal(nombre).ok_or(Error::NoEncontrado)?;
    let proceso = tareas::procesos_sin_esperar()?.into_iter().find(|p| p.id() == id).ok_or(Error::NoEncontrado)?;
    contexto.proceso = Some(proceso);
    Ok(())
}

/// `procesos/<id>`.
pub static PROCESOS: Dinamico =
    Dinamico { resolver: resolver_proceso, enumerar: enumerar_procesos, elemento: &arbol::PROCESO };

fn enumerar_hilos(contexto: &Contexto, emitir: &mut dyn FnMut(&str)) -> Result<(), Error> {
    for hilo in contexto.proceso()?.hilos_sin_esperar()? {
        emitir_numero(emitir, hilo.id());
    }
    Ok(())
}

fn resolver_hilo(nombre: &str, contexto: &mut Contexto) -> Result<(), Error> {
    let id = decimal(nombre).ok_or(Error::NoEncontrado)?;
    let hilo = contexto.proceso()?.hilos_sin_esperar()?.into_iter().find(|h| h.id() == id).ok_or(Error::NoEncontrado)?;
    contexto.hilo = Some(hilo);
    Ok(())
}

/// `procesos/<id>/hilos/<id>`.
pub static HILOS: Dinamico = Dinamico { resolver: resolver_hilo, enumerar: enumerar_hilos, elemento: &arbol::HILO };

// --- Grupos -----------------------------------------------------------------------------

fn enumerar_grupos(_contexto: &Contexto, emitir: &mut dyn FnMut(&str)) -> Result<(), Error> {
    for grupo in tareas::grupos_sin_esperar()? {
        emitir_numero(emitir, grupo.id());
    }
    Ok(())
}

fn resolver_grupo(nombre: &str, contexto: &mut Contexto) -> Result<(), Error> {
    let id = decimal(nombre).ok_or(Error::NoEncontrado)?;
    let grupo = tareas::grupos_sin_esperar()?.into_iter().find(|g| g.id() == id).ok_or(Error::NoEncontrado)?;
    contexto.grupo = Some(grupo);
    Ok(())
}

/// `grupos/<id>`.
pub static GRUPOS: Dinamico = Dinamico { resolver: resolver_grupo, enumerar: enumerar_grupos, elemento: &arbol::GRUPO };

// --- Aparatos ---------------------------------------------------------------------------

fn enumerar_aparatos(_contexto: &Contexto, emitir: &mut dyn FnMut(&str)) -> Result<(), Error> {
    for funcion in crate::aparatos::funciones() {
        let mut nombre = Nombre::nuevo();
        // `0000:07:00.3` mide 12 bytes: siempre cabe.
        let _ = write!(nombre, "{}", funcion.direccion);
        emitir(nombre.como_str());
    }
    Ok(())
}

fn resolver_aparato(nombre: &str, contexto: &mut Contexto) -> Result<(), Error> {
    for funcion in crate::aparatos::funciones() {
        let mut esta = Nombre::nuevo();
        let _ = write!(esta, "{}", funcion.direccion);
        if esta.como_str() == nombre {
            contexto.funcion = Some(funcion);
            return Ok(());
        }
    }
    Err(Error::NoEncontrado)
}

/// `aparatos/<segmento>:<bus>:<dispositivo>.<función>`.
pub static APARATOS: Dinamico =
    Dinamico { resolver: resolver_aparato, enumerar: enumerar_aparatos, elemento: &arbol::APARATO };
