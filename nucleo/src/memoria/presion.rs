//! Presión de memoria y recuperación de páginas.
//!
//! # Niveles
//! Se miden sobre `fisica::memoria_libre()` (sin la reserva de emergencia):
//! - **normal**;
//! - **presión:** menos del 5 % de la RAM libre (al menos `MINIMO_PRESION`
//!   páginas); se sale con un 25 % de margen para no oscilar;
//! - **crítica:** menos del 2 % (al menos `MINIMO_CRITICO`) o la reserva de
//!   emergencia en uso.
//!
//! Con presión, todos los grupos registrados reciben `PRESION_MEMORIA`; con
//! nivel crítico, además `MEMORIA_CRITICA`. Al volver a normal se limpian
//! (`PRESION_MEMORIA` queda en los grupos que pasan su propio límite blando).
//! El núcleo nunca elige a quién matar (D-029): eso lo decide la pieza de
//! política del usuario, que con los paginadores puede usar la reserva de
//! emergencia (`Espacio::marcar_critico_memoria`) para seguir funcionando.
//! Un fallo de página sin memoria, después de una recuperación directa,
//! llega al programa como excepción con `motivo_fallo::SIN_MEMORIA`.
//!
//! # Recuperación
//! Solo se recuperan páginas limpias de memorias paginadas (las anónimas no
//! tienen dónde guardarse). Dos listas, activa e inactiva, con segunda
//! oportunidad: las páginas nuevas entran al final de la activa; cuando la
//! inactiva queda chica se pasan las más viejas de la activa; al recuperar,
//! una página con el bit ACCEDIDA puesto en algún mapeo (que se limpia) o
//! sucia, fijada o compartida vuelve al final de la activa. Recupera un hilo
//! del núcleo (`iniciar`), y también el fallo que se quedó sin memoria
//! (`recuperar_directo`).

use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};

use comun::llamadas::{Error, senales};

use super::fisica::{self, ListaMarcos};
use super::objeto::{ObjetoMemoria, Recuperacion};
use super::{DirFisica, PAGINA};
use crate::sinc::Candado;
use crate::tareas::Grupo;
use crate::tareas::espera::{ColaEspera, Interrumpible};

/// Bandera del dueño en `Marco::banderas`: el marco está en la lista activa.
const LISTA_ACTIVA: u16 = 1 << 0;
const _: () = assert!(LISTA_ACTIVA & fisica::banderas::DEL_DUENO == LISTA_ACTIVA);

const MINIMO_PRESION: u64 = 1024;
const MINIMO_CRITICO: u64 = 256;
/// Páginas que intenta liberar cada pasada del hilo con presión.
const LOTE_HILO: u64 = 256;
/// Páginas que intenta liberar un fallo sin memoria.
const LOTE_DIRECTO: u64 = 32;
/// Páginas que se miran como mucho por cada una que se quiere liberar.
const REVISIONES_POR_PAGINA: u64 = 4;
/// Páginas que se pasan de la activa a la inactiva de una vez.
const LOTE_DESACTIVAR: u64 = 32;
/// Cada cuántas llamadas a `revisar` se mide la memoria libre.
const CADA_REVISION: u64 = 32;
/// Periodo del hilo de recuperación cuando no lo despiertan (ns).
const PERIODO_NS: i64 = 1_000_000_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Nivel {
    Normal = 0,
    Presion = 1,
    Critica = 2,
}

struct Listas {
    activa: ListaMarcos,
    inactiva: ListaMarcos,
}

static LISTAS: Candado<Listas> = Candado::new(Listas { activa: ListaMarcos::nueva(), inactiva: ListaMarcos::nueva() });
/// Grupos a los que se avisa la presión del sistema.
static GRUPOS: Candado<Vec<Weak<Grupo>>> = Candado::new(Vec::new());
static NIVEL: AtomicU8 = AtomicU8::new(Nivel::Normal as u8);
static REVISIONES: AtomicU64 = AtomicU64::new(0);
static PEDIDO: AtomicBool = AtomicBool::new(false);
static COLA: ColaEspera = ColaEspera::nueva();
static RECUPERADAS: AtomicU64 = AtomicU64::new(0);

fn nivel_de(valor: u8) -> Nivel {
    match valor {
        1 => Nivel::Presion,
        2 => Nivel::Critica,
        _ => Nivel::Normal,
    }
}

/// Nivel actual.
pub fn nivel() -> Nivel {
    nivel_de(NIVEL.load(Ordering::Acquire))
}

/// Veces que se pidió mirar si había presión (cada toma de páginas lo pide;
/// solo una de cada `CADA_REVISION` mide de verdad). No toma candados.
pub fn revisiones() -> u64 {
    REVISIONES.load(Ordering::Relaxed)
}

/// Páginas recuperadas desde el arranque.
pub fn paginas_recuperadas() -> u64 {
    RECUPERADAS.load(Ordering::Relaxed)
}

/// Registra un grupo para avisarle la presión del sistema (al crear memoria
/// cargada a él). Ya registrado no hace nada.
pub(super) fn registrar_grupo(grupo: &Arc<Grupo>) -> Result<(), Error> {
    let mut lista = GRUPOS.lock();
    if lista.iter().any(|g| core::ptr::eq(g.as_ptr(), Arc::as_ptr(grupo))) {
        return Ok(());
    }
    // Los grupos que ya no existen se quitan sin subir referencias.
    lista.retain(|g| g.strong_count() > 0);
    lista.try_reserve(1).map_err(|_| Error::SinMemoria)?;
    lista.push(Arc::downgrade(grupo));
    Ok(())
}

// ---------------------------------------------------------------------------
// Listas
// ---------------------------------------------------------------------------

fn marco(dir: DirFisica) -> &'static fisica::Marco {
    fisica::marco(dir).unwrap_or_else(|| panic!("memoria: {dir:?} en las listas de recuperación no es RAM administrada"))
}

fn en_lista(m: &fisica::Marco) -> bool {
    m.banderas().load(Ordering::Acquire) & fisica::banderas::EN_LISTA != 0
}

/// Agrega una página nueva de una memoria paginada (su dueño la tiene con
/// su cerrojo tomado). Si ya está en una lista no hace nada.
pub(super) fn agregar_pagina(dir: DirFisica) {
    let m = marco(dir);
    let mut l = LISTAS.lock();
    if en_lista(m) {
        return;
    }
    m.banderas().fetch_or(LISTA_ACTIVA, Ordering::Relaxed);
    l.activa.poner_final(dir.marco());
}

/// Vuelve a poner al final de la activa una página que la recuperación sacó
/// y su dueño conserva (con su cerrojo tomado).
pub(super) fn volver_a_activa(dir: DirFisica) {
    agregar_pagina(dir);
}

/// Quita una página de las listas (su dueño la suelta, con su cerrojo tomado).
pub(super) fn quitar_pagina(dir: DirFisica) {
    let m = marco(dir);
    let mut l = LISTAS.lock();
    if !en_lista(m) {
        return;
    }
    if m.banderas().fetch_and(!LISTA_ACTIVA, Ordering::Relaxed) & LISTA_ACTIVA != 0 {
        l.activa.quitar(dir.marco());
    } else {
        l.inactiva.quitar(dir.marco());
    }
}

/// Pasa una página al frente de la inactiva: será la primera que se mire.
pub(super) fn marcar_no_necesaria(dir: DirFisica) {
    let m = marco(dir);
    let mut l = LISTAS.lock();
    if !en_lista(m) {
        return;
    }
    if m.banderas().fetch_and(!LISTA_ACTIVA, Ordering::Relaxed) & LISTA_ACTIVA != 0 {
        l.activa.quitar(dir.marco());
    } else {
        l.inactiva.quitar(dir.marco());
    }
    l.inactiva.poner_frente(dir.marco());
}

/// Saca la próxima página a revisar y su dueño. `None` si no queda ninguna.
fn siguiente_candidata() -> Option<(DirFisica, Option<Arc<ObjetoMemoria>>)> {
    let mut l = LISTAS.lock();
    if l.inactiva.cuenta() < l.activa.cuenta() / 2 || l.inactiva.esta_vacia() {
        for _ in 0..LOTE_DESACTIVAR {
            let Some(n) = l.activa.sacar_frente() else {
                break;
            };
            marco(n.direccion()).banderas().fetch_and(!LISTA_ACTIVA, Ordering::Relaxed);
            l.inactiva.poner_final(n);
        }
    }
    let n = l.inactiva.sacar_frente()?;
    let dir = n.direccion();
    let dueno = marco(dir).dueno().load(Ordering::Acquire);
    // SEGURIDAD: el marco estaba en una lista y el candado de las listas
    // sigue tomado: su dueño no terminó de destruirse (lo saca de las listas
    // antes, con este candado).
    let objeto = unsafe { ObjetoMemoria::desde_dueno(dueno) };
    Some((dir, objeto))
}

/// Intenta liberar `objetivo` páginas. Devuelve las liberadas. Se llama sin
/// cerrojos de memoria tomados (toma los de los dueños).
pub fn recuperar(objetivo: u64) -> u64 {
    let mut liberadas = 0;
    let mut revisadas = 0;
    let limite = objetivo.saturating_mul(REVISIONES_POR_PAGINA).max(LOTE_DESACTIVAR);
    while liberadas < objetivo && revisadas < limite {
        let Some((dir, objeto)) = siguiente_candidata() else {
            break;
        };
        revisadas += 1;
        // Sin dueño vivo el marco queda fuera de las listas: su dueño lo
        // está soltando.
        if let Some(objeto) = objeto
            && objeto.intentar_recuperar(dir) == Recuperacion::Recuperada
        {
            liberadas += 1;
        }
        if revisadas % 32 == 0 {
            super::objeto::preferencia();
        }
    }
    RECUPERADAS.fetch_add(liberadas, Ordering::Relaxed);
    liberadas
}

/// Recuperación directa de un fallo que se quedó sin memoria.
pub(super) fn recuperar_directo() -> u64 {
    despertar();
    recuperar(LOTE_DIRECTO)
}

// ---------------------------------------------------------------------------
// Niveles y avisos
// ---------------------------------------------------------------------------

/// Nivel según las páginas libres.
fn medir(previo: Nivel) -> Nivel {
    let total = fisica::memoria_total() / PAGINA;
    let libres = fisica::memoria_libre() / PAGINA;
    let umbral_presion = (total / 20).max(MINIMO_PRESION);
    let umbral_critico = (total / 50).max(MINIMO_CRITICO);
    let e = fisica::estadisticas();
    if libres < umbral_critico || e.paginas_emergencia < e.paginas_emergencia_objetivo {
        Nivel::Critica
    } else if libres < umbral_presion || (previo != Nivel::Normal && libres < umbral_presion + umbral_presion / 4) {
        Nivel::Presion
    } else {
        Nivel::Normal
    }
}

/// Mide la memoria de vez en cuando (barato: se llama al tomar páginas) y
/// despierta al hilo si el nivel debería cambiar.
pub(super) fn revisar() {
    if REVISIONES.fetch_add(1, Ordering::Relaxed) % CADA_REVISION != 0 {
        return;
    }
    let total = fisica::memoria_total() / PAGINA;
    let libres = fisica::memoria_libre() / PAGINA;
    let umbral = (total / 20).max(MINIMO_PRESION);
    let hay_presion = libres < umbral;
    if hay_presion != (nivel() != Nivel::Normal) {
        despertar();
    }
}

/// Despierta al hilo de recuperación.
pub(super) fn despertar() {
    PEDIDO.store(true, Ordering::Release);
    COLA.despertar_todos();
}

/// Avisa el nivel a los grupos registrados.
fn avisar(nuevo: Nivel) -> Result<(), Error> {
    let grupos: Vec<Arc<Grupo>> = {
        let lista = GRUPOS.lock();
        let mut v = Vec::new();
        v.try_reserve_exact(lista.len()).map_err(|_| Error::SinMemoria)?;
        v.extend(lista.iter().filter_map(Weak::upgrade));
        v
    };
    // Las referencias se sueltan fuera del candado.
    for g in &grupos {
        match nuevo {
            Nivel::Critica => g.senales().activar(senales::PRESION_MEMORIA | senales::MEMORIA_CRITICA),
            Nivel::Presion => {
                g.senales().activar(senales::PRESION_MEMORIA);
                g.senales().limpiar(senales::MEMORIA_CRITICA);
            }
            Nivel::Normal => {
                g.senales().limpiar(senales::MEMORIA_CRITICA);
                if g.memoria() <= g.limite_memoria_blando() {
                    g.senales().limpiar(senales::PRESION_MEMORIA);
                }
            }
        }
    }
    Ok(())
}

fn bucle_recuperacion(_dato: usize) {
    loop {
        let plazo = crate::reloj::monotonico().saturating_add(PERIODO_NS);
        // Despierta por pedido o por periodo; el plazo vencido no es error aquí.
        let _ = COLA.esperar_mientras(|| !PEDIDO.load(Ordering::Acquire), plazo, Interrumpible::No);
        PEDIDO.store(false, Ordering::Release);
        let previo = nivel();
        let nuevo = medir(previo);
        if nuevo != previo {
            NIVEL.store(nuevo as u8, Ordering::Release);
            match nuevo {
                Nivel::Normal => crate::info!("memoria: la presión de memoria terminó"),
                Nivel::Presion => crate::aviso!(
                    "memoria: presión de memoria ({} KiB libres)",
                    fisica::memoria_libre() / 1024
                ),
                Nivel::Critica => {
                    let e = fisica::estadisticas();
                    crate::error!(
                        "memoria: memoria crítica ({} KiB libres, reserva de emergencia {}/{} páginas)",
                        fisica::memoria_libre() / 1024,
                        e.paginas_emergencia,
                        e.paginas_emergencia_objetivo
                    );
                }
            }
        }
        if (nuevo != previo || nuevo != Nivel::Normal)
            && let Err(e) = avisar(nuevo)
        {
            crate::aviso!("memoria: no se pudo avisar la presión a los grupos: {}", e.nombre());
            PEDIDO.store(true, Ordering::Release);
        }
        if nuevo != Nivel::Normal {
            recuperar(LOTE_HILO);
        }
    }
}

/// Arranca el hilo del núcleo de recuperación. Después de `tareas`.
pub fn iniciar() -> Result<(), Error> {
    crate::tareas::hilo_del_nucleo("memoria-recuperacion", bucle_recuperacion, 0)?;
    Ok(())
}
