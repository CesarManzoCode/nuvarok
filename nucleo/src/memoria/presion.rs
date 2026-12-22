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
//! Se recuperan páginas limpias de memorias paginadas y, si hay un respaldo
//! (`respaldo`), se sacan anónimas frías. Cada clase tiene dos listas, activa
//! e inactiva, con segunda oportunidad: las páginas nuevas entran al final de
//! la activa; cuando la inactiva queda chica se pasan las más viejas de la
//! activa; al mirar una página, con el bit ACCEDIDA puesto en algún mapeo (que
//! se limpia) o sucia, fijada o compartida vuelve al final de la activa. Las
//! listas de las anónimas están partidas en `FRAGMENTOS` por dirección física:
//! todo programa que toca memoria nueva pasa por ellas. Recupera un hilo del
//! núcleo (`iniciar`), y también el fallo que se quedó sin memoria
//! (`recuperar_directo`).
//!
//! # Equilibrio con un respaldo
//! Por debajo de `empezar_milesimas` de memoria libre el hilo saca páginas
//! hasta llegar a `parar_milesimas`, contando como libres las que ya se están
//! guardando. `preferencia_anonimas` reparte cada tanda entre anónimas y
//! limpias de paginadas; lo que falte de unas se busca en las otras. Sin
//! respaldos nada de esto corre.

use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicI64, AtomicU8, AtomicU64, Ordering};

use comun::llamadas::{Error, senales};

use super::fisica::{self, ListaMarcos};
use super::objeto::{ObjetoMemoria, Recuperacion, Salida};
use super::{DirFisica, PAGINA, respaldo};
use crate::sinc::Candado;
use crate::tareas::Grupo;
use crate::tareas::espera::{ColaEspera, Interrumpible};

/// Bandera del dueño en `Marco::banderas`: el marco está en la lista activa.
const LISTA_ACTIVA: u16 = 1 << 0;
/// El marco es de una memoria anónima: está (o estará) en `ANONIMAS`.
const LISTA_ANONIMA: u16 = 1 << 1;
/// Un respaldo no quiso guardar esta página.
const RECHAZADA: u16 = 1 << 2;
const _: () = {
    let mias = LISTA_ACTIVA | LISTA_ANONIMA | RECHAZADA;
    assert!(mias & fisica::banderas::DEL_DUENO == mias);
};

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
/// Páginas anónimas que se miran por cada una que se quiere sacar: la
/// primera mirada casi siempre las encuentra usadas y solo limpia la marca.
const REVISIONES_POR_ANONIMA: u64 = 8;
/// Partes de las listas de anónimas, y páginas seguidas que van a la misma.
const FRAGMENTOS: usize = 16;
const PAGINAS_POR_FRAGMENTO: u64 = 32;
/// Descanso del equilibrio cuando no encontró nada que sacar (ns).
const DESCANSO_NS: i64 = 1_000_000_000;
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

impl Listas {
    const fn nuevas() -> Listas {
        Listas { activa: ListaMarcos::nueva(), inactiva: ListaMarcos::nueva() }
    }
}

/// Páginas de memorias paginadas.
static PAGINADAS: Candado<Listas> = Candado::new(Listas::nuevas());
/// Páginas de memorias anónimas.
static ANONIMAS: [Candado<Listas>; FRAGMENTOS] = [const { Candado::new(Listas::nuevas()) }; FRAGMENTOS];
/// Fragmento por el que empieza la próxima búsqueda de anónimas frías.
static TURNO: AtomicU64 = AtomicU64::new(0);
/// Grupos a los que se avisa la presión del sistema.
static GRUPOS: Candado<Vec<Weak<Grupo>>> = Candado::new(Vec::new());
static NIVEL: AtomicU8 = AtomicU8::new(Nivel::Normal as u8);
static REVISIONES: AtomicU64 = AtomicU64::new(0);
static PEDIDO: AtomicBool = AtomicBool::new(false);
static COLA: ColaEspera = ColaEspera::nueva();
static RECUPERADAS: AtomicU64 = AtomicU64::new(0);
/// El equilibrio empezó y todavía no llegó a `parar_milesimas`.
static SACANDO: AtomicBool = AtomicBool::new(false);
/// Hasta cuándo descansa el equilibrio por no haber encontrado qué sacar.
static DESCANSA: AtomicI64 = AtomicI64::new(0);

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

/// Listas donde va el marco según su clase (`LISTA_ANONIMA`, que solo cambia
/// su dueño, con su cerrojo y el marco fuera de las listas).
fn listas_de(dir: DirFisica, m: &fisica::Marco) -> &'static Candado<Listas> {
    if m.banderas().load(Ordering::Acquire) & LISTA_ANONIMA != 0 {
        &ANONIMAS[(dir.0 / PAGINA / PAGINAS_POR_FRAGMENTO) as usize % FRAGMENTOS]
    } else {
        &PAGINADAS
    }
}

/// Dónde entra una página a las listas.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Entrada {
    /// Final de la activa: nueva o recién usada.
    Activa,
    /// Final de la inactiva: se trajo sin que nadie la pidiera todavía.
    Inactiva,
    /// Frente de la inactiva: la primera que se vuelve a mirar.
    Primera,
}

/// Agrega una página de una memoria paginada o anónima (su dueño la tiene
/// con su cerrojo tomado). Si ya está en una lista no hace nada.
pub(super) fn agregar_pagina(dir: DirFisica, anonima: bool, donde: Entrada) {
    let m = marco(dir);
    if en_lista(m) {
        // Solo su dueño la agrega, y tiene su cerrojo. Si justo la están
        // sacando para mirarla, quien la mira la devuelve.
        return;
    }
    if anonima {
        m.banderas().fetch_or(LISTA_ANONIMA, Ordering::AcqRel);
    } else {
        m.banderas().fetch_and(!LISTA_ANONIMA, Ordering::AcqRel);
    }
    let mut l = listas_de(dir, m).lock();
    // Se vuelve a mirar con el candado: mientras `siguiente_candidata` pasa la
    // página de la activa a la inactiva, por un instante no figura en ninguna.
    if en_lista(m) {
        return;
    }
    match donde {
        Entrada::Activa => {
            m.banderas().fetch_or(LISTA_ACTIVA, Ordering::Relaxed);
            l.activa.poner_final(dir.marco());
        }
        Entrada::Inactiva => l.inactiva.poner_final(dir.marco()),
        Entrada::Primera => l.inactiva.poner_frente(dir.marco()),
    }
}

/// Saca el marco de la lista donde esté, con sus listas tomadas.
fn sacar(l: &mut Listas, dir: DirFisica, m: &fisica::Marco) {
    if m.banderas().fetch_and(!LISTA_ACTIVA, Ordering::Relaxed) & LISTA_ACTIVA != 0 {
        l.activa.quitar(dir.marco());
    } else {
        l.inactiva.quitar(dir.marco());
    }
}

/// Quita una página de las listas (su dueño la suelta, con su cerrojo tomado).
pub(super) fn quitar_pagina(dir: DirFisica) {
    let m = marco(dir);
    let mut l = listas_de(dir, m).lock();
    if en_lista(m) {
        sacar(&mut l, dir, m);
    }
}

/// Pasa una página al frente de la inactiva: será la primera que se mire.
pub(super) fn marcar_no_necesaria(dir: DirFisica) {
    let m = marco(dir);
    let mut l = listas_de(dir, m).lock();
    if en_lista(m) {
        sacar(&mut l, dir, m);
        l.inactiva.poner_frente(dir.marco());
    }
}

/// Anota si un respaldo rechazó la página (su dueño, con su cerrojo tomado).
pub(super) fn marcar_rechazada(dir: DirFisica, rechazada: bool) {
    let banderas = marco(dir).banderas();
    if rechazada {
        banderas.fetch_or(RECHAZADA, Ordering::Relaxed);
    } else {
        banderas.fetch_and(!RECHAZADA, Ordering::Relaxed);
    }
}

pub(super) fn fue_rechazada(dir: DirFisica) -> bool {
    marco(dir).banderas().load(Ordering::Relaxed) & RECHAZADA != 0
}

/// Saca la próxima página a revisar y su dueño. `None` si no queda ninguna.
fn siguiente_candidata(listas: &Candado<Listas>) -> Option<(DirFisica, Option<Arc<ObjetoMemoria>>)> {
    let mut l = listas.lock();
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
    // SEGURIDAD: el marco estaba en una lista y el candado de esas listas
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
        let Some((dir, objeto)) = siguiente_candidata(&PAGINADAS) else {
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

/// Lo que dio una búsqueda de anónimas frías.
pub(super) struct Expulsion {
    /// Páginas que empezaron a guardarse.
    pub(super) pedidas: u64,
    /// Páginas miradas.
    pub(super) revisadas: u64,
    /// No hay respaldo, ranura o vuelo para más.
    pub(super) sin_lugar: bool,
}

/// Empieza a guardar hasta `objetivo` anónimas frías de cualquiera. No espera
/// a nadie. `dirigida`: ver `respaldo::preparar_guardado`. Sin cerrojos de
/// memoria tomados.
pub(super) fn expulsar_frias(objetivo: u64, dirigida: bool) -> Expulsion {
    let mut r = Expulsion { pedidas: 0, revisadas: 0, sin_lugar: !respaldo::hay() };
    let limite = objetivo.saturating_mul(REVISIONES_POR_ANONIMA).max(LOTE_DESACTIVAR);
    let mut vacios = 0;
    while !r.sin_lugar && r.pedidas < objetivo && r.revisadas < limite && vacios < FRAGMENTOS {
        let fragmento = TURNO.fetch_add(1, Ordering::Relaxed) as usize % FRAGMENTOS;
        let Some((dir, objeto)) = siguiente_candidata(&ANONIMAS[fragmento]) else {
            vacios += 1;
            continue;
        };
        vacios = 0;
        r.revisadas += 1;
        if let Some(objeto) = objeto {
            match objeto.intentar_guardar(dir, dirigida) {
                Salida::Pedida => r.pedidas += 1,
                Salida::SinLugar => r.sin_lugar = true,
                Salida::EnUso | Salida::NoSale => {}
            }
        }
        if r.revisadas % 32 == 0 {
            super::objeto::preferencia();
        }
    }
    r
}

/// Páginas anónimas en las listas.
fn anonimas_en_listas() -> u64 {
    ANONIMAS
        .iter()
        .map(|l| {
            let l = l.lock();
            l.activa.cuenta() + l.inactiva.cuenta()
        })
        .sum()
}

/// `RespaldoExpulsar` sobre todos: mira como mucho dos veces cada página.
pub(super) fn expulsar_de_todos(paginas: u64) -> u64 {
    let limite = anonimas_en_listas().saturating_mul(2);
    let (mut pedidas, mut revisadas) = (0, 0);
    while pedidas < paginas && revisadas < limite {
        let r = expulsar_frias((paginas - pedidas).min(LOTE_HILO), true);
        pedidas += r.pedidas;
        revisadas += r.revisadas;
        if r.sin_lugar || r.revisadas == 0 {
            break;
        }
    }
    pedidas
}

/// Un guardado terminó: si se estaba sacando, puede haber que seguir.
pub(super) fn vuelo_terminado() {
    if SACANDO.load(Ordering::Acquire) {
        despertar();
    }
}

/// Un paso del equilibrio (lo corre el hilo). `infructuosas`: páginas miradas
/// sin sacar ninguna desde la última que salió. Devuelve si hay que seguir ya.
fn equilibrar(infructuosas: &mut u64) -> bool {
    if !respaldo::hay() {
        SACANDO.store(false, Ordering::Release);
        return false;
    }
    let ahora = crate::reloj::monotonico();
    if ahora < DESCANSA.load(Ordering::Relaxed) {
        return false;
    }
    let politica = respaldo::politica();
    let total = fisica::memoria_total() / PAGINA;
    let libres = fisica::memoria_libre() / PAGINA;
    let empezar = total * u64::from(politica.empezar_milesimas) / 1000;
    let parar = total * u64::from(politica.parar_milesimas) / 1000;
    if libres >= parar || (libres >= empezar && !SACANDO.load(Ordering::Acquire)) {
        SACANDO.store(false, Ordering::Release);
        return false;
    }
    SACANDO.store(true, Ordering::Release);
    let falta = parar.saturating_sub(libres + respaldo::guardando());
    if falta == 0 {
        // Alcanza con lo que ya se está guardando: al terminar cada una se
        // vuelve a mirar (`vuelo_terminado`).
        return false;
    }
    let lote = falta.min(LOTE_HILO);
    let preferencia = u64::from(politica.preferencia_anonimas);
    let limpias = lote - lote * preferencia / 200;
    let recuperadas = if limpias > 0 { recuperar(limpias) } else { 0 };
    let anonimas = if preferencia == 0 && recuperadas > 0 { 0 } else { lote - recuperadas };
    let r = expulsar_frias(anonimas, false);
    let mut avanzo = recuperadas + r.pedidas;
    if avanzo == 0 && limpias == 0 {
        // Con preferencia 200 las limpias son el último recurso.
        avanzo = recuperar(lote);
    }
    if avanzo > 0 {
        *infructuosas = 0;
    } else {
        *infructuosas += r.revisadas;
    }
    if r.sin_lugar && respaldo::guardando() > 0 {
        // Tabla llena: sigue cuando termine alguno.
        return false;
    }
    if avanzo == 0 && (r.sin_lugar || r.revisadas == 0 || *infructuosas > anonimas_en_listas() * 2) {
        // No hay qué sacar (o dónde): se vuelve a intentar más tarde.
        *infructuosas = 0;
        DESCANSA.store(ahora.saturating_add(DESCANSO_NS), Ordering::Relaxed);
        return false;
    }
    true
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
    } else if respaldo::hay() && !SACANDO.load(Ordering::Relaxed) {
        let empezar = total * u64::from(respaldo::politica().empezar_milesimas) / 1000;
        if libres < empezar && crate::reloj::monotonico() >= DESCANSA.load(Ordering::Relaxed) {
            despertar();
        }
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
    let mut infructuosas = 0u64;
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
        if equilibrar(&mut infructuosas) {
            PEDIDO.store(true, Ordering::Release);
        }
    }
}

/// Arranca el hilo del núcleo de recuperación. Después de `tareas`.
pub fn iniciar() -> Result<(), Error> {
    crate::tareas::hilo_del_nucleo("memoria-recuperacion", bucle_recuperacion, 0)?;
    Ok(())
}
