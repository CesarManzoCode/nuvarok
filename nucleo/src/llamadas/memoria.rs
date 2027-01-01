//! Llamadas de memoria: objetos de memoria, espacios, paginadores, página de
//! tiempo y memoria de otros procesos.
//!
//! Derechos que pide cada una sobre sus manijas:
//! - Memoria: `MemoriaLeer` `LEER`; `MemoriaEscribir`, `MemoriaRedimensionar`
//!   y las operaciones que cambian contenido (`Confirmar`, `Descartar`,
//!   `Bloquear`, `Desbloquear`, `Cero`) `ESCRIBIR`; las demás operaciones y
//!   `MemoriaClonar` `LEER`; `MemoriaTamano` y `MemoriaOcupada` `LEER_PROPIEDADES`;
//!   `MemoriaCache` `ESCRIBIR_PROPIEDADES`; mapear `MAPEAR` (y los permisos
//!   del mapeo salen de `LEER`/`ESCRIBIR`/`EJECUTAR`).
//! - Espacio: los cambios piden `MAPEAR`; `EspacioConsultar` y
//!   `EspacioResidentes`, `LEER`.
//! - Paginador: `ESCRIBIR`; el puerto de `PaginadorCrearMemoria` `ESCRIBIR`;
//!   la memoria fuente de `PaginadorProveer` `LEER | ESCRIBIR`.
//! - `MemoriaContigua`: el dominio DMA `ESCRIBIR`.
//! - `ProcesoLeerMemoria` y `ProcesoEscribirMemoria`: `DEPURAR` sobre el proceso.
//!
//! Ninguna copia de o hacia memoria de usuario se hace con un cerrojo de
//! memoria tomado: se copia por tramos a un búfer del núcleo.

use alloc::sync::Arc;
use alloc::vec::Vec;

use comun::llamadas::{
    CONTIGUA_BAJA, CONTIGUA_BAJA_2G,
    CLON_COPIA_AL_ESCRIBIR, CLON_REBANADA, Cache, Error, InfoRegion, MEMORIA_REDIMENSIONABLE, Manija,
    OperacionMemoria, OperacionPaginador, TipoObjeto, TipoRecurso, derechos, proteccion_base,
};

use super::usuario::{self, MAX_BLOQUE};
use super::{Resultado, Salida, a_u32, argumentos};
use crate::cpu::MarcoInterrupcion;
use crate::memoria::nodos::Politica;
use crate::memoria::{DirFisica, fisica, Espacio, ObjetoMemoria, Paginador};
use crate::objetos::{Objeto, Puerto, como};
use crate::tareas::{self, Hilo, Proceso};

/// Bytes por tramo al copiar entre memoria de usuario y un objeto.
const TRAMO: usize = 64 * 1024;
/// Hasta estos bytes el búfer va en la pila del núcleo, sin pasar por el
/// montón: casi todas las copias son de unos pocos bytes. La pila mide 32 KiB
/// y la copia puede fallar una página encima: no conviene subirlo.
const COPIA_CHICA: usize = 256;

fn proceso() -> Result<Arc<Proceso>, Error> {
    tareas::proceso_actual().ok_or(Error::EstadoIncorrecto)
}

fn manija(valor: u64) -> Result<Manija, Error> {
    a_u32(valor)
}

fn memoria_con(proceso: &Proceso, m: u64, derechos_requeridos: u32) -> Result<Arc<ObjetoMemoria>, Error> {
    proceso.manijas().obtener_como::<ObjetoMemoria>(manija(m)?, derechos_requeridos)
}

fn espacio_con(proceso: &Proceso, m: u64, derechos_requeridos: u32) -> Result<Arc<Espacio>, Error> {
    proceso.manijas().obtener_como::<Espacio>(manija(m)?, derechos_requeridos)
}

fn paginador_con(proceso: &Proceso, m: u64) -> Result<Arc<Paginador>, Error> {
    proceso.manijas().obtener_como::<Paginador>(manija(m)?, derechos::ESCRIBIR)
}

fn agregar(proceso: &Proceso, objeto: Arc<dyn Objeto>, derechos_manija: u32) -> Result<Manija, Error> {
    proceso.manijas().agregar(objeto, derechos_manija)
}

fn derechos_de(objeto: &dyn Objeto) -> u32 {
    objeto.derechos_por_defecto()
}

fn operacion_memoria(valor: u64) -> Result<OperacionMemoria, Error> {
    Ok(match a_u32(valor)? {
        1 => OperacionMemoria::Confirmar,
        2 => OperacionMemoria::Descartar,
        3 => OperacionMemoria::Bloquear,
        4 => OperacionMemoria::Desbloquear,
        5 => OperacionMemoria::Precargar,
        6 => OperacionMemoria::NoNecesario,
        7 => OperacionMemoria::VaciarCache,
        8 => OperacionMemoria::Cero,
        _ => return Err(Error::ArgumentoInvalido),
    })
}

fn operacion_paginador(valor: u64) -> Result<OperacionPaginador, Error> {
    Ok(match a_u32(valor)? {
        1 => OperacionPaginador::Fallar,
        2 => OperacionPaginador::Escrito,
        3 => OperacionPaginador::ConsultarSucias,
        4 => OperacionPaginador::Invalidar,
        _ => return Err(Error::ArgumentoInvalido),
    })
}

fn politica_cache(valor: u64) -> Result<Cache, Error> {
    Ok(match a_u32(valor)? {
        0 => Cache::Normal,
        1 => Cache::SinCache,
        2 => Cache::CombinarEscrituras,
        3 => Cache::EscrituraDirecta,
        _ => return Err(Error::ArgumentoInvalido),
    })
}

/// Derechos de memoria que pide una operación.
fn derechos_operacion(operacion: OperacionMemoria) -> u32 {
    match operacion {
        OperacionMemoria::Confirmar
        | OperacionMemoria::Descartar
        | OperacionMemoria::Bloquear
        | OperacionMemoria::Desbloquear
        | OperacionMemoria::Cero => derechos::ESCRIBIR,
        OperacionMemoria::Precargar | OperacionMemoria::NoNecesario | OperacionMemoria::VaciarCache => derechos::LEER,
    }
}

/// Corre `copiar` con un búfer del núcleo de `largo` bytes, `TRAMO` como mucho.
fn con_bufer(largo: u64, copiar: impl FnOnce(&mut [u8]) -> Resultado) -> Resultado {
    if largo <= COPIA_CHICA as u64 {
        return copiar(&mut [0u8; COPIA_CHICA][..largo as usize]);
    }
    let n = largo.min(TRAMO as u64) as usize;
    let mut v = Vec::new();
    v.try_reserve_exact(n).map_err(|_| Error::SinMemoria)?;
    v.resize(n, 0);
    copiar(&mut v)
}

// ---------------------------------------------------------------------------
// Memoria
// ---------------------------------------------------------------------------

/// `MemoriaCrear(tamano, opciones) -> manija`.
pub fn memoria_crear(marco: &mut MarcoInterrupcion) -> Resultado {
    let [tamano, opciones, ..] = argumentos(marco);
    let opciones = a_u32(opciones)?;
    if opciones & !MEMORIA_REDIMENSIONABLE != 0 {
        return Err(Error::ArgumentoInvalido);
    }
    let proceso = proceso()?;
    let memoria = ObjetoMemoria::nueva_anonima(tamano, opciones & MEMORIA_REDIMENSIONABLE != 0)?;
    let d = derechos_de(&*memoria);
    Ok(Salida::uno(u64::from(agregar(&proceso, memoria, d)?)))
}

/// `MemoriaLeer(memoria, *buf, desplazamiento, largo) -> 0`.
pub fn memoria_leer(marco: &mut MarcoInterrupcion) -> Resultado {
    let [m, destino, desplazamiento, largo, ..] = argumentos(marco);
    let proceso = proceso()?;
    let memoria = memoria_con(&proceso, m, derechos::LEER)?;
    drop(proceso);
    desplazamiento.checked_add(largo).ok_or(Error::FueraDeRango)?;
    destino.checked_add(largo).ok_or(Error::DireccionInvalida)?;
    con_bufer(largo, |tramo| {
        let mut hecho = 0u64;
        while hecho < largo {
            let n = (largo - hecho).min(tramo.len() as u64) as usize;
            memoria.leer(desplazamiento + hecho, &mut tramo[..n])?;
            usuario::escribir_bytes(destino + hecho, &tramo[..n])?;
            hecho += n as u64;
            tareas::planificador::punto_de_preferencia();
        }
        Ok(Salida::NADA)
    })
}

/// `MemoriaEscribir(memoria, *buf, desplazamiento, largo) -> 0`.
pub fn memoria_escribir(marco: &mut MarcoInterrupcion) -> Resultado {
    let [m, origen, desplazamiento, largo, ..] = argumentos(marco);
    let proceso = proceso()?;
    let memoria = memoria_con(&proceso, m, derechos::ESCRIBIR)?;
    drop(proceso);
    desplazamiento.checked_add(largo).ok_or(Error::FueraDeRango)?;
    origen.checked_add(largo).ok_or(Error::DireccionInvalida)?;
    con_bufer(largo, |tramo| {
        let mut hecho = 0u64;
        while hecho < largo {
            let n = (largo - hecho).min(tramo.len() as u64) as usize;
            usuario::leer_en(origen + hecho, &mut tramo[..n])?;
            memoria.escribir(desplazamiento + hecho, &tramo[..n])?;
            hecho += n as u64;
            tareas::planificador::punto_de_preferencia();
        }
        Ok(Salida::NADA)
    })
}

/// `MemoriaTamano(memoria) -> tamaño`.
pub fn memoria_tamano(marco: &mut MarcoInterrupcion) -> Resultado {
    let [m, ..] = argumentos(marco);
    let memoria = memoria_con(&*proceso()?, m, derechos::LEER_PROPIEDADES)?;
    Ok(Salida::uno(memoria.tamano()))
}

/// `MemoriaOcupada(memoria, desplazamiento, largo) -> bytes`.
pub fn memoria_ocupada(marco: &mut MarcoInterrupcion) -> Resultado {
    let [m, desplazamiento, largo, ..] = argumentos(marco);
    let memoria = memoria_con(&*proceso()?, m, derechos::LEER_PROPIEDADES)?;
    Ok(Salida::uno(memoria.ocupada(desplazamiento, largo)?))
}

/// `MemoriaRedimensionar(memoria, tamano) -> 0`.
pub fn memoria_redimensionar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [m, tamano, ..] = argumentos(marco);
    let memoria = memoria_con(&*proceso()?, m, derechos::ESCRIBIR)?;
    memoria.redimensionar(tamano)?;
    Ok(Salida::NADA)
}

/// `MemoriaOperar(memoria, operacion, desplazamiento, largo) -> 0`.
pub fn memoria_operar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [m, operacion, desplazamiento, largo, ..] = argumentos(marco);
    let operacion = operacion_memoria(operacion)?;
    let memoria = memoria_con(&*proceso()?, m, derechos_operacion(operacion))?;
    memoria.operar(operacion, desplazamiento, largo)?;
    Ok(Salida::NADA)
}

/// `MemoriaClonar(memoria, opciones, desplazamiento, largo) -> manija`.
pub fn memoria_clonar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [m, opciones, desplazamiento, largo, ..] = argumentos(marco);
    let opciones = a_u32(opciones)?;
    let proceso = proceso()?;
    let (objeto, tiene) = proceso.manijas().obtener(manija(m)?)?;
    let memoria = como::<ObjetoMemoria>(objeto)?;
    if tiene & derechos::LEER == 0 {
        return Err(Error::SinDerechos);
    }
    let (hija, derechos_hija) = match opciones {
        CLON_COPIA_AL_ESCRIBIR => {
            let hija = memoria.clonar_copia(desplazamiento, largo)?;
            // La copia es propia: se puede escribir aunque el original no.
            let d = (tiene | derechos::ESCRIBIR) & derechos_de(&*hija);
            (hija, d)
        }
        CLON_REBANADA => {
            let hija = memoria.rebanar(desplazamiento, largo)?;
            let d = tiene & derechos_de(&*hija);
            (hija, d)
        }
        _ => return Err(Error::ArgumentoInvalido),
    };
    Ok(Salida::uno(u64::from(agregar(&proceso, hija, derechos_hija)?)))
}

/// `MemoriaCache(memoria, politica_cache) -> 0`.
pub fn memoria_cache(marco: &mut MarcoInterrupcion) -> Resultado {
    let [m, politica, ..] = argumentos(marco);
    let politica = politica_cache(politica)?;
    let memoria = memoria_con(&*proceso()?, m, derechos::ESCRIBIR_PROPIEDADES)?;
    memoria.fijar_cache(politica)?;
    Ok(Salida::NADA)
}

/// `MemoriaFisica(recurso, fisica, largo) -> manija`. Exige un recurso
/// `MemoriaFisica`. No acepta RAM administrada, salvo que el proceso tenga
/// levantada la protección `MEMORIA` (`AnclaLevantar`).
pub fn memoria_fisica(marco: &mut MarcoInterrupcion) -> Resultado {
    let [recurso, fisica, largo, ..] = argumentos(marco);
    crate::objetos::recurso::exigir(manija(recurso)?, TipoRecurso::MemoriaFisica)?;
    let proceso = proceso()?;
    let memoria = ObjetoMemoria::nueva_fisica(DirFisica(fisica), largo, proceso.levantada(proteccion_base::MEMORIA))?;
    let d = derechos_de(&*memoria);
    Ok(Salida::uno(u64::from(agregar(&proceso, memoria, d)?)))
}

/// `MemoriaContigua(dominio, largo, opciones) -> manija`. La memoria se
/// reserva contigua y en cero; el dominio DMA la autoriza.
pub fn memoria_contigua(marco: &mut MarcoInterrupcion) -> Resultado {
    let [dominio, largo, opciones, ..] = argumentos(marco);
    let (zona, tope) = match opciones {
        0 => (fisica::Zona::Normal, u64::MAX),
        o if o == u64::from(CONTIGUA_BAJA) => (fisica::Zona::Dma32, u64::MAX),
        o if o == u64::from(CONTIGUA_BAJA_2G) => (fisica::Zona::Dma32, 1u64 << 31),
        _ => return Err(Error::ArgumentoInvalido),
    };
    let proceso = proceso()?;
    let dominio = proceso.manijas().obtener_con(manija(dominio)?, derechos::ESCRIBIR)?;
    if dominio.tipo() != TipoObjeto::DominioDma {
        return Err(Error::TipoIncorrecto);
    }
    let memoria = ObjetoMemoria::nueva_contigua(largo, zona, tope)?;
    let d = derechos_de(&*memoria);
    Ok(Salida::uno(u64::from(agregar(&proceso, memoria, d)?)))
}

// ---------------------------------------------------------------------------
// Espacios
// ---------------------------------------------------------------------------

/// `EspacioMapear(espacio, opciones, desplazamiento_en_espacio, memoria,
/// desplazamiento, largo) -> dirección`.
pub fn espacio_mapear(marco: &mut MarcoInterrupcion) -> Resultado {
    let [e, opciones, direccion, m, desplazamiento, largo] = argumentos(marco);
    let opciones = a_u32(opciones)?;
    let proceso = proceso()?;
    let espacio = espacio_con(&proceso, e, derechos::MAPEAR)?;
    let (objeto, tiene) = proceso.manijas().obtener(manija(m)?)?;
    let memoria = como::<ObjetoMemoria>(objeto)?;
    if tiene & derechos::MAPEAR == 0 {
        return Err(Error::SinDerechos);
    }
    drop(proceso);
    let inicio = espacio.mapear(opciones, direccion, &memoria, tiene, desplazamiento, largo)?;
    Ok(Salida::uno(inicio))
}

/// `EspacioDesmapear(espacio, direccion, largo) -> 0`.
pub fn espacio_desmapear(marco: &mut MarcoInterrupcion) -> Resultado {
    let [e, direccion, largo, ..] = argumentos(marco);
    let espacio = espacio_con(&*proceso()?, e, derechos::MAPEAR)?;
    espacio.desmapear(direccion, largo)?;
    Ok(Salida::NADA)
}

/// `EspacioProteger(espacio, direccion, largo, permisos) -> 0`.
pub fn espacio_proteger(marco: &mut MarcoInterrupcion) -> Resultado {
    let [e, direccion, largo, permisos, ..] = argumentos(marco);
    let permisos = a_u32(permisos)?;
    let espacio = espacio_con(&*proceso()?, e, derechos::MAPEAR)?;
    espacio.proteger(direccion, largo, permisos)?;
    Ok(Salida::NADA)
}

/// `EspacioOperar(espacio, operacion, direccion, largo) -> 0`.
pub fn espacio_operar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [e, operacion, direccion, largo, ..] = argumentos(marco);
    let operacion = operacion_memoria(operacion)?;
    let espacio = espacio_con(&*proceso()?, e, derechos::MAPEAR)?;
    espacio.operar(operacion, direccion, largo)?;
    Ok(Salida::NADA)
}

/// `EspacioConsultar(espacio, direccion, *InfoRegion) -> 0`.
pub fn espacio_consultar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [e, direccion, destino, ..] = argumentos(marco);
    let espacio = espacio_con(&*proceso()?, e, derechos::LEER)?;
    let info: InfoRegion = espacio.consultar(direccion)?;
    usuario::escribir(destino, &info)?;
    Ok(Salida::NADA)
}

/// `EspacioResidentes(espacio, direccion, largo) -> bytes`.
pub fn espacio_residentes(marco: &mut MarcoInterrupcion) -> Resultado {
    let [e, direccion, largo, ..] = argumentos(marco);
    let espacio = espacio_con(&*proceso()?, e, derechos::LEER)?;
    let hasta = direccion.checked_add(largo).ok_or(Error::ArgumentoInvalido)?;
    Ok(Salida::uno(espacio.residentes_entre(direccion, hasta)?))
}

// ---------------------------------------------------------------------------
// Paginadores
// ---------------------------------------------------------------------------

/// `PaginadorCrear(opciones) -> manija`. El proceso pasa a ser crítico para
/// la memoria: sus fallos pueden usar la reserva de emergencia.
pub fn paginador_crear(marco: &mut MarcoInterrupcion) -> Resultado {
    let [opciones, ..] = argumentos(marco);
    if opciones != 0 {
        return Err(Error::ArgumentoInvalido);
    }
    let proceso = proceso()?;
    let paginador = Paginador::nuevo();
    let d = derechos_de(&*paginador);
    let m = agregar(&proceso, paginador, d)?;
    proceso.espacio().marcar_critico_memoria();
    Ok(Salida::uno(u64::from(m)))
}

/// `PaginadorCrearMemoria(paginador, puerto, clave, tamano, opciones) -> manija`.
pub fn paginador_crear_memoria(marco: &mut MarcoInterrupcion) -> Resultado {
    let [p, puerto, clave, tamano, opciones, ..] = argumentos(marco);
    let opciones = a_u32(opciones)?;
    let proceso = proceso()?;
    let paginador = paginador_con(&proceso, p)?;
    let puerto = proceso.manijas().obtener_como::<Puerto>(manija(puerto)?, derechos::ESCRIBIR)?;
    let memoria = paginador.crear_memoria(puerto, clave, tamano, opciones)?;
    let d = derechos_de(&*memoria);
    Ok(Salida::uno(u64::from(agregar(&proceso, memoria, d)?)))
}

/// `PaginadorProveer(paginador, memoria, desplazamiento, largo,
/// memoria_fuente, desplazamiento_fuente) -> 0`.
pub fn paginador_proveer(marco: &mut MarcoInterrupcion) -> Resultado {
    let [p, m, desplazamiento, largo, fuente, desplazamiento_fuente] = argumentos(marco);
    let proceso = proceso()?;
    let paginador = paginador_con(&proceso, p)?;
    let memoria = memoria_con(&proceso, m, derechos::ESCRIBIR)?;
    let fuente = memoria_con(&proceso, fuente, derechos::LEER | derechos::ESCRIBIR)?;
    drop(proceso);
    paginador.proveer(&memoria, desplazamiento, largo, &fuente, desplazamiento_fuente)?;
    Ok(Salida::NADA)
}

/// `PaginadorOperar(paginador, memoria, operacion, desplazamiento, largo, dato) -> 0`.
pub fn paginador_operar(marco: &mut MarcoInterrupcion) -> Resultado {
    let [p, m, operacion, desplazamiento, largo, dato] = argumentos(marco);
    let operacion = operacion_paginador(operacion)?;
    let proceso = proceso()?;
    let paginador = paginador_con(&proceso, p)?;
    let memoria = memoria_con(&proceso, m, derechos::LEER)?;
    drop(proceso);
    paginador.operar(&memoria, operacion, desplazamiento, largo, dato)?;
    Ok(Salida::NADA)
}

// ---------------------------------------------------------------------------
// Página de tiempo y memoria de otros procesos
// ---------------------------------------------------------------------------

/// `PaginaTiempo() -> dirección`; `rdx` = manija de memoria de solo lectura
/// con la página de tiempo.
pub fn pagina_tiempo(_marco: &mut MarcoInterrupcion) -> Resultado {
    let proceso = proceso()?;
    let direccion = proceso.espacio().direccion_pagina_tiempo()?;
    let memoria = crate::memoria::espacio::memoria_pagina_tiempo();
    let d = derechos_de(&*memoria);
    let m = agregar(&proceso, memoria, d)?;
    Ok(Salida::dos(direccion, u64::from(m)))
}

/// `ProcesoLeerMemoria(proceso, direccion, *buf, largo) -> bytes`. Lee
/// hasta el primer byte sin región legible.
pub fn proceso_leer_memoria(marco: &mut MarcoInterrupcion) -> Resultado {
    let [p, direccion, destino, largo, ..] = argumentos(marco);
    let espacio = espacio_de_proceso(p)?;
    let largo = largo.min(MAX_BLOQUE as u64);
    con_bufer(largo, |tramo| {
        let mut hecho = 0u64;
        while hecho < largo {
            let n = (largo - hecho).min(tramo.len() as u64) as usize;
            let origen = direccion.checked_add(hecho).ok_or(Error::FueraDeRango)?;
            let leidos = match espacio.leer_parcial(origen, &mut tramo[..n]) {
                Ok(l) => l,
                Err(e) if hecho == 0 => return Err(e),
                Err(_) => break,
            };
            usuario::escribir_bytes(destino.checked_add(hecho).ok_or(Error::DireccionInvalida)?, &tramo[..leidos])?;
            hecho += leidos as u64;
            if leidos < n {
                break;
            }
        }
        Ok(Salida::uno(hecho))
    })
}

/// `ProcesoEscribirMemoria(proceso, direccion, *buf, largo) -> bytes`.
/// Escribe hasta el primer byte sin región escribible.
pub fn proceso_escribir_memoria(marco: &mut MarcoInterrupcion) -> Resultado {
    let [p, direccion, origen, largo, ..] = argumentos(marco);
    let espacio = espacio_de_proceso(p)?;
    let largo = largo.min(MAX_BLOQUE as u64);
    con_bufer(largo, |tramo| {
        let mut hecho = 0u64;
        while hecho < largo {
            let n = (largo - hecho).min(tramo.len() as u64) as usize;
            usuario::leer_en(origen.checked_add(hecho).ok_or(Error::DireccionInvalida)?, &mut tramo[..n])?;
            let destino = direccion.checked_add(hecho).ok_or(Error::FueraDeRango)?;
            let escritos = match espacio.escribir_parcial(destino, &tramo[..n]) {
                Ok(l) => l,
                Err(e) if hecho == 0 => return Err(e),
                Err(_) => break,
            };
            hecho += escritos as u64;
            if escritos < n {
                break;
            }
        }
        Ok(Salida::uno(hecho))
    })
}

/// Espacio del proceso de la manija `p`, que debe tener `DEPURAR`.
fn espacio_de_proceso(p: u64) -> Result<Arc<Espacio>, Error> {
    let actual = proceso()?;
    let objetivo = actual.manijas().obtener_como::<Proceso>(manija(p)?, derechos::DEPURAR)?;
    Ok(objetivo.espacio().clone())
}

/// `MemoriaPolitica(manija, modo, nodos) -> 0`. Las páginas que ya existen no se mueven.
pub fn memoria_politica(marco: &mut MarcoInterrupcion) -> Resultado {
    let [m, modo, nodos, ..] = argumentos(marco);
    let politica = Politica::nueva(a_u32(modo)?, nodos)?;
    if m == 0 {
        tareas::hilo_actual().fijar_politica(politica);
        return Ok(Salida::NADA);
    }
    let actual = proceso()?;
    let (objeto, _) = actual.manijas().obtener(manija(m)?)?;
    if objeto.tipo() == TipoObjeto::Hilo {
        let hilo = actual.manijas().obtener_como::<Hilo>(manija(m)?, derechos::ESCRIBIR_PROPIEDADES)?;
        hilo.fijar_politica(politica);
    } else {
        memoria_con(&actual, m, derechos::ESCRIBIR)?.fijar_politica(politica)?;
    }
    Ok(Salida::NADA)
}
