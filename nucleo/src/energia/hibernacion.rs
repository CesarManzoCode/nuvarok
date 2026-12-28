//! Hibernación (S4): instantánea atómica de toda la memoria en uso, entrega
//! de la imagen a un programa que la escribe y entrada a S4.
//!
//! La declaración es `docs/declaraciones/hibernacion.md`; el
//! formato de la imagen, `comun::hibernacion`; la investigación,
//! [I-024](../../../docs/investigacion/externa/I-024.md).
//!
//! # Orden
//! 1. `preparar` (llamada `HibernacionPreparar`), en el hilo del programa que
//!    escribe la imagen:
//!    - toma el turno de suspensión (nadie más suspende ni hiberna mientras
//!      haya imagen), comprueba que la imagen estimada quepa en la partición
//!      y que haya memoria libre para copiarla;
//!    - avisa a los programas (`SUSPENDIENDO`) y espera su conformidad;
//!    - congela todos los hilos de todos los procesos salvo el que llama, los
//!      que nombra la petición y los del núcleo (un hilo congelado no vuelve
//!      a modo usuario hasta descongelarlo);
//!    - reserva las páginas de la imagen (el «depósito»: encabezado, índice y
//!      copias) en bloques grandes; esas páginas no se copian a sí mismas;
//!    - corre la secuencia de S3 en modo S4 (`suspension::secuencia_instantanea`):
//!      con todas las CPU estacionadas e interrupciones apagadas, la de
//!      arranque copia cada página administrada en uso (estados `Nucleo`,
//!      `TablasPaginas`, `Monton`, `ObjetoMemoria`, `Fijada`, `Arranque`,
//!      `Retenida`) que no sea del depósito y anota su número en el índice;
//!    - con todo andando otra vez, calcula la suma de cada copia, el CRC del
//!      índice y el encabezado, y vuelve con `TOMADA`.
//! 2. El programa lee la imagen con `leer` (`HibernacionLeer`) y la escribe
//!    en la partición: datos primero, encabezado al final.
//! 3. `terminar` (`HibernacionTerminar`): `ENTRAR` hace `_PTS(4)` y escribe
//!    SLP_TYP de `\_S4` (sin `\_S4`, o si a los 3 s sigue encendida, apaga por
//!    S5); `APAGAR` apaga por S5; `CANCELAR` libera la imagen y descongela.
//!
//! Al restaurar, el cargador pone cada página en su lugar y salta a la
//! entrada de reanudación de S3 con el contexto de la CPU de arranque: la
//! secuencia sigue por el camino de despertar (IOAPIC, reloj, IOMMU,
//! participantes, modo ACPI, secundarias) y `preparar` vuelve, en el sistema
//! restaurado, con `RESTAURADA`: antes hace `_WAK(4)`, vuelve a quitar los
//! controladores USB al firmware, revisa los BAR, vuelve a aplicar la política
//! de ASPM, deja de usar los servicios de ejecución si el cargador avisó que
//! no valen, libera el depósito, descongela y entrega `REANUDADO`.
//!
//! # Si el dueño desaparece
//! La imagen tomada tiene dueño: el proceso que la preparó y el recurso con
//! que la pidió. Si ese proceso termina, o se cierra la última manija de ese
//! recurso, sin `HibernacionTerminar`, el hilo del núcleo «hibernacion»
//! (`hilo_vigia`) cancela la imagen y descongela todo, como `CANCELAR`. Los
//! avisos (`proceso_terminado`, `recurso_cerrado`) solo comparan un número y
//! despiertan al hilo: corren desde el final de un proceso y desde el cierre
//! de una manija, donde no se puede dormir.

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};

use comun::arranque::InfoArranque;
use comun::hibernacion::{
    self as formato, Buzon, ENTRADAS_POR_PAGINA, Encabezado, EntradaIndice, PantallaImagen, TramoMapa, bandera, buzon,
};
use comun::llamadas::{Error, InfoHibernacion, PLAZO_INFINITO, estado_hibernacion, evento_energia, modo_hibernacion};

use super::eventos::{self, SinConformidad};
use super::registros_acpi;
use super::suspension::{self, FinInstantanea, Turno};
use crate::acpi::aml;
use crate::cpu::registros;
use crate::memoria::fisica::{self, EstadoMarco, MAX_ORDEN, Zona};
use crate::memoria::{DirFisica, PAGINA, PAGINA_USIZE, fisica_a_virtual};
use crate::objetos::{Objeto, Recurso};
use crate::sinc::{Cerrojo, Una};
use crate::tareas::espera::{ColaEspera, Interrumpible};
use crate::tareas::{self, Proceso, Suspension};

const ESTADO_S4: u8 = 4;
/// Si tras escribir SLP_EN de `\_S4` la máquina sigue encendida este tiempo, se apaga por S5.
const ESPERA_ENTRADA_NS: u64 = 3_000_000_000;
/// Margen sobre las páginas en uso al reservar el depósito: lo que puede
/// crecer la memoria en uso entre la cuenta y la instantánea (los hilos del
/// núcleo y los procesos no congelados siguen).
const MARGEN_FIJO: u64 = 8192;
const MARGEN_DIVISOR: u64 = 16;
/// Páginas que deben quedar libres después de reservar el depósito.
const LIBRE_MINIMO: u64 = 8192;

// --- Lo que se anota al arrancar ------------------------------------------------------------

/// Lo que el cargador dio a este arranque y debe ser igual al restaurar.
struct DatosArranque {
    rsdp: u64,
    tabla_sistema_efi: u64,
    huella_acpi: u64,
    huella_ejecucion: u64,
    huella_reservada: u64,
    trampolin: u64,
    pantalla: PantallaImagen,
}

static ARRANQUE: Una<DatosArranque> = Una::new();

/// Anota lo del arranque que se compara al restaurar. Se llama una vez desde
/// `entrada_nucleo`, mientras `InfoArranque` todavía se puede leer.
pub fn anotar_arranque(info: &InfoArranque) {
    let regiones = &info.regiones[..(info.cantidad_regiones as usize).min(info.regiones.len())];
    let p = &info.pantalla;
    let _ = ARRANQUE.iniciar(DatosArranque {
        rsdp: info.rsdp,
        tabla_sistema_efi: info.tabla_sistema_efi,
        huella_acpi: formato::huella_acpi(regiones.iter().map(TramoMapa::desde_region)),
        huella_ejecucion: formato::huella_ejecucion(regiones.iter().map(TramoMapa::desde_region)),
        huella_reservada: formato::huella_reservada(
            regiones.iter().map(TramoMapa::desde_region),
            formato::paginas_de_pantalla(p.fisica, p.tamano),
        ),
        trampolin: info.trampolin_fisica,
        pantalla: PantallaImagen {
            fisica: p.fisica,
            tamano: p.tamano,
            ancho: p.ancho,
            alto: p.alto,
            pixeles_por_linea: p.pixeles_por_linea,
            formato: p.formato as u32,
        },
    });
}

// --- El depósito ----------------------------------------------------------------------------

/// Páginas de la imagen: bloques del asignador, ordenados por dirección. La
/// «ranura» `r` es la página `r` contando los bloques en ese orden.
struct Deposito {
    /// (primer pfn, orden).
    bloques: Vec<(u64, u32)>,
    /// Primera ranura de cada bloque.
    inicio: Vec<u64>,
}

impl Deposito {
    /// Reserva `paginas` páginas en bloques lo más grandes posible. Si no
    /// alcanzan, libera lo reservado y devuelve `SinMemoria`.
    fn reservar(paginas: u64) -> Result<Deposito, Error> {
        let mut bloques: Vec<(u64, u32)> = Vec::new();
        let mut faltan = paginas;
        let mut orden = MAX_ORDEN;
        let resultado = loop {
            if faltan == 0 {
                break Ok(());
            }
            while orden > 0 && (1u64 << orden) > faltan.next_power_of_two() {
                orden -= 1;
            }
            if bloques.try_reserve(1).is_err() {
                break Err(Error::SinMemoria);
            }
            match fisica::reservar(orden, Zona::Normal) {
                Ok(d) => {
                    bloques.push((d.0 / PAGINA, orden));
                    faltan = faltan.saturating_sub(1u64 << orden);
                }
                Err(_) if orden > 0 => orden -= 1,
                Err(e) => break Err(e),
            }
        };
        let deposito = Deposito::armar(bloques);
        match resultado {
            Ok(()) => deposito,
            Err(e) => {
                if let Ok(d) = deposito {
                    d.liberar();
                }
                Err(e)
            }
        }
    }

    fn armar(mut bloques: Vec<(u64, u32)>) -> Result<Deposito, Error> {
        bloques.sort_unstable();
        let mut inicio = Vec::new();
        if inicio.try_reserve_exact(bloques.len()).is_err() {
            for &(pfn, orden) in &bloques {
                fisica::liberar(DirFisica(pfn * PAGINA), orden);
            }
            return Err(Error::SinMemoria);
        }
        let mut total = 0;
        for &(_, orden) in &bloques {
            inicio.push(total);
            total += 1u64 << orden;
        }
        Ok(Deposito { bloques, inicio })
    }

    fn liberar(self) {
        for &(pfn, orden) in &self.bloques {
            fisica::liberar(DirFisica(pfn * PAGINA), orden);
        }
    }

    /// pfn de la ranura `r` (menor que la cantidad de páginas reservadas).
    fn pfn(&self, r: u64) -> u64 {
        let b = self.inicio.partition_point(|&i| i <= r) - 1;
        self.bloques[b].0 + (r - self.inicio[b])
    }

    fn puntero(&self, r: u64) -> *mut u8 {
        fisica_a_virtual(DirFisica(self.pfn(r) * PAGINA))
    }

    /// ¿La página `pfn` es del depósito?
    fn contiene(&self, pfn: u64) -> bool {
        let i = self.bloques.partition_point(|&(p, _)| p <= pfn);
        i > 0 && {
            let (p, orden) = self.bloques[i - 1];
            pfn < p + (1u64 << orden)
        }
    }
}

/// Lo que lee `tomar_instantanea` sin candados.
struct Plan {
    deposito: Deposito,
    /// Ranuras reservadas para el índice (empiezan en la ranura 1).
    indice_max: u64,
    /// Ranuras reservadas para las copias (empiezan en `1 + indice_max`).
    datos_max: u64,
}

impl Plan {
    fn ranura_indice(&self, pagina: u64) -> u64 {
        1 + pagina
    }

    fn ranura_dato(&self, k: u64) -> u64 {
        1 + self.indice_max + k
    }

    fn entrada(&self, k: u64) -> *mut EntradaIndice {
        let pagina = k / ENTRADAS_POR_PAGINA;
        let dentro = (k % ENTRADAS_POR_PAGINA) as usize;
        // La ranura existe: k < datos_max y el índice tiene páginas para datos_max.
        self.deposito.puntero(self.ranura_indice(pagina)).cast::<EntradaIndice>().wrapping_add(dentro)
    }
}

static PLAN: AtomicPtr<Plan> = AtomicPtr::new(core::ptr::null_mut());
static COPIADAS: AtomicU64 = AtomicU64::new(0);
static DESBORDE: AtomicBool = AtomicBool::new(false);
static TSC_DETENIDO: AtomicU64 = AtomicU64::new(0);

fn guarda_estado(estado: EstadoMarco) -> bool {
    matches!(
        estado,
        EstadoMarco::Nucleo
            | EstadoMarco::TablasPaginas
            | EstadoMarco::Monton
            | EstadoMarco::ObjetoMemoria
            | EstadoMarco::Fijada
            | EstadoMarco::Arranque
            | EstadoMarco::Retenida
    )
}

/// La instantánea. Corre en la CPU de arranque dentro de
/// `nuvarok_energia_guardar_y_llamar`, con las interrupciones apagadas y las
/// demás CPU estacionadas: no toma candados, no reserva memoria, no escribe
/// en el registro. Solo escribe en páginas del depósito y en estas
/// variables atómicas. Vuelve siempre con 1 (la máquina sigue); si la
/// imagen se restaura, la CPU de arranque vuelve a la misma
/// `nuvarok_energia_guardar_y_llamar` con 0.
pub(super) extern "C" fn tomar_instantanea(_generacion: usize) -> u64 {
    let inicio = registros::leer_tsc();
    let plan = PLAN.load(Ordering::Acquire);
    if plan.is_null() {
        DESBORDE.store(true, Ordering::Relaxed);
        return 1;
    }
    // SEGURIDAD: `preparar` dejó el plan en `PLAN` antes de la secuencia y no
    // lo suelta hasta que la secuencia terminó; nadie más lo escribe ahora.
    let plan = unsafe { &*plan };
    let mut k = 0u64;
    let mut desborde = false;
    fisica::recorrer_tramos(|primero, paginas| {
        for pfn in primero..primero + paginas {
            if desborde || !fisica::estado_pfn(pfn).is_some_and(guarda_estado) || plan.deposito.contiene(pfn) {
                continue;
            }
            if k >= plan.datos_max {
                desborde = true;
                continue;
            }
            // SEGURIDAD: `pfn` es RAM administrada (en el mapa directo) y la
            // ranura es una página propia del depósito; no se superponen
            // (el depósito se excluye arriba). Nadie más corre.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    fisica_a_virtual(DirFisica(pfn * PAGINA)).cast_const(),
                    plan.deposito.puntero(plan.ranura_dato(k)),
                    PAGINA_USIZE,
                );
                plan.entrada(k).write(EntradaIndice { pfn, suma: 0 });
            }
            k += 1;
        }
    });
    COPIADAS.store(k, Ordering::Relaxed);
    DESBORDE.store(desborde, Ordering::Relaxed);
    TSC_DETENIDO.store(registros::leer_tsc().wrapping_sub(inicio), Ordering::Relaxed);
    1
}

// --- La imagen tomada -----------------------------------------------------------------------

struct Imagen {
    _turno: Turno,
    plan: Box<Plan>,
    suspensiones: Vec<Arc<Suspension>>,
    buzon: DirFisica,
    encabezado: Encabezado,
    /// Mayor byte que se leyó (la imagen se leyó entera cuando llega al total).
    leido_hasta: u64,
    /// El proceso que la preparó.
    dueno: Arc<Proceso>,
    /// El recurso con que la preparó.
    recurso: Arc<Recurso>,
    /// `ENTRAR` o `APAGAR` en curso: el vigía no la cancela.
    entrando: bool,
}

static IMAGEN: Cerrojo<Option<Imagen>> = Cerrojo::new(None);

// --- El vigía del dueño ---------------------------------------------------------------------

/// Id del proceso dueño de la imagen tomada (0 si no hay imagen).
static DUENO_PROCESO: AtomicU64 = AtomicU64::new(0);
/// Id del recurso con que se tomó la imagen (0 si no hay imagen).
static DUENO_RECURSO: AtomicU64 = AtomicU64::new(0);
/// Hay que revisar si el dueño sigue.
static REVISAR_DUENO: AtomicBool = AtomicBool::new(false);
/// Cola donde duerme el hilo «hibernacion».
static VIGIA: ColaEspera = ColaEspera::nueva();
/// El hilo «hibernacion» ya existe.
static VIGIA_CREADO: AtomicBool = AtomicBool::new(false);

/// Crea el hilo «hibernacion» la primera vez que hace falta.
fn asegurar_vigia() -> Result<(), Error> {
    if VIGIA_CREADO.swap(true, Ordering::AcqRel) {
        return Ok(());
    }
    if let Err(e) = tareas::hilo_del_nucleo("hibernacion", hilo_vigia, 0) {
        VIGIA_CREADO.store(false, Ordering::Release);
        crate::error!(
            "hibernación: no se pudo crear el hilo que cancela la imagen si su dueño desaparece ({:?}); no se hiberna",
            e
        );
        return Err(e);
    }
    Ok(())
}

fn despertar_vigia() {
    REVISAR_DUENO.store(true, Ordering::Release);
    VIGIA.despertar_todos();
}

/// Aviso de `tareas` al finalizar el proceso `id`. No duerme ni toma candados
/// que duerman.
pub fn proceso_terminado(id: u64) {
    if id != 0 && DUENO_PROCESO.load(Ordering::Acquire) == id {
        despertar_vigia();
    }
}

/// Aviso de `objetos` al cerrarse la última manija del recurso `id`. No
/// duerme ni toma candados que duerman.
pub fn recurso_cerrado(id: u64) {
    if id != 0 && DUENO_RECURSO.load(Ordering::Acquire) == id {
        despertar_vigia();
    }
}

fn hilo_vigia(_dato: usize) {
    loop {
        let _ = VIGIA.esperar_mientras(|| !REVISAR_DUENO.load(Ordering::Acquire), PLAZO_INFINITO, Interrumpible::No);
        REVISAR_DUENO.store(false, Ordering::Release);
        revisar_dueno();
    }
}

/// Si el dueño de la imagen terminó o cerró su recurso sin terminarla, la
/// cancela y descongela todo.
fn revisar_dueno() {
    let mut guarda = IMAGEN.lock();
    let Some(imagen) = guarda.as_ref() else { return };
    if imagen.entrando {
        return;
    }
    let terminado = imagen.dueno.esta_terminado();
    let manijas = imagen.recurso.senales().manijas_abiertas();
    if !terminado && manijas != 0 {
        return;
    }
    let Some(imagen) = guarda.take() else { return };
    drop(guarda);
    crate::error!(
        "hibernación: el proceso «{}» ({}) que preparó la imagen {:#x} {} sin HibernacionTerminar; se cancela sola y se descongela todo",
        imagen.dueno.nombre(),
        imagen.dueno.id(),
        imagen.encabezado.identificador,
        if terminado { "terminó" } else { "cerró su recurso de hibernación" }
    );
    cancelar(imagen);
}

/// Congela los hilos de todos los procesos salvo los de `quedan` y los del
/// núcleo. Devuelve las suspensiones (soltarlas descongela) y cuántos
/// procesos tocó.
pub(super) fn congelar(quedan: &[u64]) -> Result<(Vec<Arc<Suspension>>, u32), Error> {
    let procesos: Vec<Arc<Proceso>> = tareas::grupo_raiz().procesos_de_todo()?;
    let mut suspensiones = Vec::new();
    let mut congelados = 0u32;
    for p in &procesos {
        if p.es_del_nucleo() || p.esta_terminado() || quedan.contains(&p.id()) {
            continue;
        }
        let hilos = p.hilos()?;
        suspensiones.try_reserve(hilos.len()).map_err(|_| Error::SinMemoria)?;
        let mut alguno = false;
        for h in &hilos {
            if let Ok(s) = h.suspender() {
                suspensiones.push(s);
                alguno = true;
            }
        }
        if alguno {
            congelados += 1;
        }
    }
    Ok((suspensiones, congelados))
}

/// Los procesos que corren durante la hibernación: los de `quedan`, el que la
/// pidió y los que tienen que contestar el aviso.
fn procesos_que_quedan(quedan: &[u64], dueno: &Arc<Proceso>) -> Result<Vec<Arc<Proceso>>, Error> {
    let mut procesos = super::eventos::procesos_suscritos()?;
    let todos = tareas::grupo_raiz().procesos_de_todo()?;
    procesos.try_reserve(quedan.len() + 1).map_err(|_| Error::SinMemoria)?;
    procesos.extend(todos.into_iter().filter(|p| quedan.contains(&p.id())));
    procesos.push(dueno.clone());
    Ok(procesos)
}

/// Páginas en uso que se copiarían ahora.
fn paginas_en_uso() -> u64 {
    let e = fisica::estadisticas();
    [
        EstadoMarco::Nucleo,
        EstadoMarco::TablasPaginas,
        EstadoMarco::Monton,
        EstadoMarco::ObjetoMemoria,
        EstadoMarco::Fijada,
        EstadoMarco::Arranque,
        EstadoMarco::Retenida,
    ]
    .iter()
    .map(|&s| e.por_estado[s as usize])
    .sum()
}

/// `true` si esta máquina puede tomar la instantánea (el disco es aparte).
pub fn disponible() -> bool {
    suspension::instantanea_disponible() && ARRANQUE.esta_iniciada() && registros_acpi::listos()
}

/// `HibernacionPreparar`. `quedan` son los id de los procesos que no se
/// congelan (además del que llama).
/// `recurso` es el recurso con que se pidió: si el proceso que llama termina,
/// o se cierra la última manija de `recurso`, sin `terminar`, la imagen se
/// cancela sola (ver «Si el dueño desaparece»).
pub fn preparar(capacidad: u64, quedan: &[u64], recurso: Arc<Recurso>) -> Result<InfoHibernacion, Error> {
    if capacidad == 0 {
        crate::error!("hibernación: no hay partición de hibernación de Nuvarok; no se hiberna");
        return Err(Error::NoEncontrado);
    }
    if !disponible() {
        crate::error!("hibernación: la máquina no puede tomar la instantánea (contextos de CPU, trampolín o registros de ACPI)");
        return Err(Error::NoSoportado);
    }
    let dueno = tareas::proceso_actual().ok_or(Error::EstadoIncorrecto)?;
    asegurar_vigia()?;
    let arranque = ARRANQUE.intentar_obtener().ok_or(Error::NoSoportado)?;
    let turno = suspension::tomar_turno()?;
    if IMAGEN.lock().is_some() {
        return Err(Error::Ocupado);
    }

    // Las ranuras del respaldo son parte de la imagen (la memoria del núcleo
    // las apunta): desde aquí no cambia ninguna. Y los que siguen corriendo
    // con todo lo demás congelado no pueden depender del respaldo.
    let quedan_todos = procesos_que_quedan(quedan, &dueno)?;
    suspension::detener_respaldo(&quedan_todos)?;

    // Tamaños estimados.
    let en_uso = paginas_en_uso();
    if formato::bytes_de_imagen(en_uso) > capacidad {
        crate::error!(
            "hibernación: la imagen (unos {} MiB) no cabe en la partición ({} MiB)",
            formato::bytes_de_imagen(en_uso) >> 20,
            capacidad >> 20
        );
        return Err(Error::FueraDeRango);
    }
    let datos_max = en_uso + en_uso / MARGEN_DIVISOR + MARGEN_FIJO;
    let indice_max = formato::paginas_de_indice(datos_max);
    let total = 1 + indice_max + datos_max;
    let libres = fisica::estadisticas().paginas_libres;
    if libres < total + LIBRE_MINIMO {
        crate::error!(
            "hibernación: hacen falta {} MiB libres para copiar la memoria en uso y hay {} MiB",
            (total + LIBRE_MINIMO) * PAGINA >> 20,
            libres * PAGINA >> 20
        );
        return Err(Error::SinMemoria);
    }

    // Aviso a los programas.
    let generacion = suspension::nueva_generacion(&turno);
    let excluido = tareas::proceso_actual().map_or(0, |p| p.id());
    crate::info!("hibernación: pedida; aviso a los programas");
    match eventos::avisar_suspension(generacion, excluido) {
        Ok(()) => {}
        Err(SinConformidad::Vencido(nombres)) => {
            crate::error!(
                "hibernación: cancelada: no confirmaron en {} s: {:?}",
                eventos::PLAZO_CONFORMIDAD_NS / 1_000_000_000,
                nombres
            );
            terminar_aviso();
            return Err(Error::PlazoVencido);
        }
        Err(SinConformidad::Error(e)) => {
            crate::aviso!("hibernación: cancelada mientras se esperaba a los programas: {:?}", e);
            terminar_aviso();
            return Err(e);
        }
    }

    // Congelar y reservar.
    let mut quedan_ids: Vec<u64> = Vec::new();
    quedan_ids.try_reserve(quedan.len() + 1).map_err(|_| Error::SinMemoria)?;
    quedan_ids.extend_from_slice(quedan);
    quedan_ids.push(excluido);
    let (suspensiones, procesos_congelados) = match congelar(&quedan_ids) {
        Ok(r) => r,
        Err(e) => {
            crate::error!("hibernación: no se pudieron congelar los procesos ({:?})", e);
            terminar_aviso();
            return Err(e);
        }
    };
    let hilos_congelados = suspensiones.len() as u32;
    let deshacer = |suspensiones: Vec<Arc<Suspension>>| {
        drop(suspensiones);
        terminar_aviso();
    };
    let deposito = match Deposito::reservar(total) {
        Ok(d) => d,
        Err(e) => {
            crate::error!("hibernación: no se pudieron reservar {} MiB para la imagen ({:?})", total * PAGINA >> 20, e);
            deshacer(suspensiones);
            return Err(e);
        }
    };
    let buzon_pagina = match fisica::reservar_pagina_cero() {
        Ok(p) => p,
        Err(e) => {
            deposito.liberar();
            deshacer(suspensiones);
            return Err(e);
        }
    };
    let identificador = crate::azar::u64_aleatorio();
    // SEGURIDAD: página propia recién reservada, en el mapa directo.
    unsafe {
        fisica_a_virtual(buzon_pagina)
            .cast::<Buzon>()
            .write(Buzon { firma: formato::FIRMA_BUZON_NUCLEO, identificador, ..Buzon::default() });
    }
    let plan = Box::new(Plan { deposito, indice_max, datos_max });

    // La instantánea.
    COPIADAS.store(0, Ordering::Relaxed);
    DESBORDE.store(false, Ordering::Relaxed);
    TSC_DETENIDO.store(0, Ordering::Relaxed);
    PLAN.store(core::ptr::from_ref::<Plan>(&plan).cast_mut(), Ordering::Release);
    crate::info!(
        "hibernación: {} procesos ({} hilos) congelados; instantánea de unas {} páginas en uso",
        procesos_congelados,
        hilos_congelados,
        en_uso
    );
    let fin = suspension::secuencia_instantanea(&turno, generacion);
    PLAN.store(core::ptr::null_mut(), Ordering::Release);

    match fin {
        Ok(FinInstantanea::Restaurada { iommu }) => {
            let info = InfoHibernacion { estado: estado_hibernacion::RESTAURADA, procesos_congelados, hilos_congelados, ..InfoHibernacion::default() };
            despues_de_restaurar(plan, buzon_pagina, suspensiones, iommu);
            drop(turno);
            Ok(info)
        }
        Err(e) => {
            plan.deposito.liberar();
            fisica::liberar_pagina(buzon_pagina);
            deshacer(suspensiones);
            Err(e)
        }
        Ok(FinInstantanea::Tomada) => {
            let copiadas = COPIADAS.load(Ordering::Relaxed);
            if DESBORDE.load(Ordering::Relaxed) || copiadas == 0 {
                crate::error!(
                    "hibernación: la memoria en uso creció más que el margen ({} páginas reservadas); no se tomó la imagen",
                    plan.datos_max
                );
                plan.deposito.liberar();
                fisica::liberar_pagina(buzon_pagina);
                deshacer(suspensiones);
                return Err(Error::SinMemoria);
            }
            let encabezado = match sellar(&plan, copiadas, identificador, buzon_pagina, arranque) {
                Ok(e) => e,
                Err(e) => {
                    plan.deposito.liberar();
                    fisica::liberar_pagina(buzon_pagina);
                    deshacer(suspensiones);
                    return Err(e);
                }
            };
            if encabezado.bytes_totales > capacidad {
                crate::error!(
                    "hibernación: la imagen mide {} MiB y la partición {} MiB; no se hiberna",
                    encabezado.bytes_totales >> 20,
                    capacidad >> 20
                );
                plan.deposito.liberar();
                fisica::liberar_pagina(buzon_pagina);
                deshacer(suspensiones);
                return Err(Error::FueraDeRango);
            }
            let detenido_ns = crate::reloj::tsc_a_ns(TSC_DETENIDO.load(Ordering::Relaxed));
            let info = InfoHibernacion {
                estado: estado_hibernacion::TOMADA,
                procesos_congelados,
                hilos_congelados,
                _relleno: 0,
                bytes_totales: encabezado.bytes_totales,
                paginas_datos: encabezado.paginas_datos,
                paginas_indice: encabezado.paginas_indice,
                identificador,
                detenido_ns,
            };
            crate::info!(
                "hibernación: imagen tomada: {} páginas ({} MiB en total), CPU detenidas {} ms",
                encabezado.paginas_datos,
                encabezado.bytes_totales >> 20,
                detenido_ns / 1_000_000
            );
            let (id_proceso, id_recurso) = (dueno.id(), recurso.id());
            *IMAGEN.lock() = Some(Imagen {
                _turno: turno,
                plan,
                suspensiones,
                buzon: buzon_pagina,
                encabezado,
                leido_hasta: 0,
                dueno,
                recurso,
                entrando: false,
            });
            DUENO_PROCESO.store(id_proceso, Ordering::Release);
            DUENO_RECURSO.store(id_recurso, Ordering::Release);
            // Por si el dueño terminó o cerró el recurso antes de que la
            // imagen quedara guardada.
            despertar_vigia();
            Ok(info)
        }
    }
}

fn terminar_aviso() {
    eventos::terminar_aviso();
    eventos::entregar(evento_energia::REANUDADO);
    eventos::revisar_notificaciones();
}

/// Sumas de cada copia, CRC del índice y encabezado (en la ranura 0).
fn sellar(plan: &Plan, copiadas: u64, identificador: u64, buzon_pagina: DirFisica, arranque: &DatosArranque) -> Result<Encabezado, Error> {
    for k in 0..copiadas {
        // SEGURIDAD: la ranura es una página propia del depósito, escrita por
        // la instantánea; nadie más la usa.
        let pagina = unsafe { core::slice::from_raw_parts(plan.deposito.puntero(plan.ranura_dato(k)).cast_const(), PAGINA_USIZE) };
        let suma = formato::suma_pagina(pagina);
        // SEGURIDAD: la entrada `k` está en una página de índice propia del depósito.
        unsafe { (*plan.entrada(k)).suma = suma };
        if k % 65536 == 65535 {
            crate::tareas::planificador::punto_de_preferencia();
        }
    }
    let paginas_indice = formato::paginas_de_indice(copiadas);
    // El final de la última página del índice, en cero.
    let usadas = (copiadas % ENTRADAS_POR_PAGINA) as usize;
    if usadas != 0 {
        let ultima = plan.deposito.puntero(plan.ranura_indice(paginas_indice - 1));
        // SEGURIDAD: página propia del depósito; se ponen en cero las entradas que sobran.
        unsafe {
            core::ptr::write_bytes(ultima.add(usadas * core::mem::size_of::<EntradaIndice>()), 0, PAGINA_USIZE - usadas * core::mem::size_of::<EntradaIndice>())
        };
    }
    let mut crc = formato::crc32_iniciar();
    for p in 0..paginas_indice {
        // SEGURIDAD: página propia del depósito.
        let pagina = unsafe { core::slice::from_raw_parts(plan.deposito.puntero(plan.ranura_indice(p)).cast_const(), PAGINA_USIZE) };
        crc = formato::crc32_continuar(crc, pagina);
    }
    let (entrada, contexto, cr3, apic) = suspension::datos_reanudacion().ok_or(Error::EstadoIncorrecto)?;
    let facs = crate::acpi::otras::facs();
    let mut banderas = 0;
    if facs.is_some() {
        banderas |= bandera::CON_FACS;
    }
    if crate::efi::disponible() && arranque.tabla_sistema_efi != 0 {
        banderas |= bandera::CON_SERVICIOS_EJECUCION;
    }
    let mut e = Encabezado {
        firma: formato::FIRMA_VALIDA,
        version: formato::VERSION,
        bytes_encabezado: core::mem::size_of::<Encabezado>() as u32,
        identificador,
        paginas_datos: copiadas,
        paginas_indice,
        bytes_totales: formato::bytes_de_imagen(copiadas),
        crc_indice: formato::crc32_terminar(crc),
        crc_encabezado: 0,
        entrada,
        contexto,
        cr3,
        apic_arranque: apic,
        firma_facs: facs.map_or(0, |f| f.firma_hardware()),
        banderas,
        _relleno: 0,
        rsdp: arranque.rsdp,
        tabla_sistema_efi: arranque.tabla_sistema_efi,
        huella_acpi: arranque.huella_acpi,
        huella_ejecucion: arranque.huella_ejecucion,
        huella_reservada: arranque.huella_reservada,
        trampolin: arranque.trampolin,
        buzon: buzon_pagina.0,
        pantalla: arranque.pantalla,
        hora_pared_ns: crate::reloj::pared(),
        paginas_ram: fisica::estadisticas().paginas_totales,
    };
    e.sellar();
    let cero = plan.deposito.puntero(0);
    // SEGURIDAD: la ranura 0 es una página propia del depósito.
    unsafe {
        core::ptr::write_bytes(cero, 0, PAGINA_USIZE);
        cero.cast::<Encabezado>().write_unaligned(e);
    }
    Ok(e)
}

/// `HibernacionLeer`: copia la imagen desde `desplazamiento` con `copiar(trozo,
/// posición en el destino)`; devuelve los bytes copiados (0 al final).
pub fn leer(desplazamiento: u64, largo: u64, mut copiar: impl FnMut(&[u8], u64) -> Result<(), Error>) -> Result<u64, Error> {
    let mut guarda = IMAGEN.lock();
    let imagen = guarda.as_mut().ok_or(Error::EstadoIncorrecto)?;
    let total = imagen.encabezado.bytes_totales;
    if desplazamiento >= total {
        return Ok(0);
    }
    let largo = largo.min(total - desplazamiento);
    let mut hecho = 0u64;
    while hecho < largo {
        let posicion = desplazamiento + hecho;
        let pagina = posicion / PAGINA;
        let dentro = (posicion % PAGINA) as usize;
        let trozo = (PAGINA_USIZE - dentro).min((largo - hecho) as usize);
        let indice = imagen.encabezado.paginas_indice;
        let ranura = if pagina == 0 {
            0
        } else if pagina <= indice {
            imagen.plan.ranura_indice(pagina - 1)
        } else {
            imagen.plan.ranura_dato(pagina - 1 - indice)
        };
        // SEGURIDAD: la ranura es una página propia del depósito, escrita y
        // sellada; nadie la cambia mientras la imagen exista.
        let bytes = unsafe { core::slice::from_raw_parts(imagen.plan.deposito.puntero(ranura).add(dentro).cast_const(), trozo) };
        copiar(bytes, hecho)?;
        hecho += trozo as u64;
    }
    imagen.leido_hasta = imagen.leido_hasta.max(desplazamiento + hecho);
    Ok(hecho)
}

/// Libera la imagen y descongela.
fn cancelar(imagen: Imagen) {
    DUENO_PROCESO.store(0, Ordering::Release);
    DUENO_RECURSO.store(0, Ordering::Release);
    let Imagen { _turno, plan, suspensiones, buzon, .. } = imagen;
    plan.deposito.liberar();
    fisica::liberar_pagina(buzon);
    drop(suspensiones);
    terminar_aviso();
    crate::info!("hibernación: cancelada; todo descongelado");
}

/// `HibernacionTerminar`.
pub fn terminar(modo: u32) -> Result<(), Error> {
    let mut guarda = IMAGEN.lock();
    match modo {
        modo_hibernacion::CANCELAR => {
            let imagen = guarda.take().ok_or(Error::EstadoIncorrecto)?;
            drop(guarda);
            cancelar(imagen);
            Ok(())
        }
        modo_hibernacion::ENTRAR | modo_hibernacion::APAGAR => {
            let imagen = guarda.as_mut().ok_or(Error::EstadoIncorrecto)?;
            if imagen.leido_hasta < imagen.encabezado.bytes_totales {
                crate::error!(
                    "hibernación: se pidió entrar con la imagen leída hasta el byte {} de {}; no se apaga",
                    imagen.leido_hasta,
                    imagen.encabezado.bytes_totales
                );
                return Err(Error::EstadoIncorrecto);
            }
            imagen.entrando = true;
            drop(guarda);
            let fallo = if modo == modo_hibernacion::ENTRAR && let Some(tipos) = aml::estado_reposo(ESTADO_S4) {
                entrar_s4(tipos)
            } else {
                if modo == modo_hibernacion::ENTRAR {
                    crate::aviso!("hibernación: el firmware no declara \\_S4; se apaga (S5)");
                }
                let Err(e) = super::apagado::apagar();
                Err(e)
            };
            // No se entró: la imagen sigue tomada y vuelve a quedar a cargo
            // del vigía (por si el dueño desapareció mientras tanto).
            if let Some(imagen) = IMAGEN.lock().as_mut() {
                imagen.entrando = false;
            }
            despertar_vigia();
            fallo
        }
        _ => Err(Error::ArgumentoInvalido),
    }
}

/// `_PTS(4)`, vector de la FACS en cero y SLP_TYP de `\_S4`. Si a los 3 s la
/// máquina sigue encendida, apaga por S5 (la imagen ya está en el disco).
fn entrar_s4((tipo_a, tipo_b): (u8, u8)) -> Result<(), Error> {
    if !registros_acpi::listos() {
        return Err(Error::EstadoIncorrecto);
    }
    eventos::armar_despertadores(ESTADO_S4, true);
    crate::aparatos::despertar::armar(ESTADO_S4);
    if let Err(e) = aml::preparar_reposo(ESTADO_S4) {
        crate::error!("hibernación: _PTS(4) falló ({}); se entra igual", e);
    }
    crate::info!("hibernación: entrando a S4 (SLP_TYP {}/{})", tipo_a, tipo_b);
    let quedan = crate::cpu::ipi::parar_las_demas();
    registros::deshabilitar_interrupciones();
    // Desde aquí no se escribe en el registro (su candado pudo quedar tomado
    // por una CPU detenida).
    let habilitado = eventos::habilitar_solo_despertar(ESTADO_S4, false);
    if let Some(f) = crate::acpi::otras::facs() {
        // S4 arranca desde cero: ningún vector de S3 debe quedar puesto.
        f.fijar_vector_reactivacion_32(0);
        let _ = f.fijar_vector_reactivacion_64(0);
    }
    crate::aparatos::iommu::apagar_para_salir();
    registros::wbinvd();
    let escrito = registros_acpi::escribir_reposo(tipo_a, tipo_b);
    if escrito.is_ok() {
        crate::reloj::esperar_ns(ESPERA_ENTRADA_NS);
    }
    // S4 no apagó: S5 por los registros (la imagen sigue válida en el disco).
    if let Some((a, b)) = aml::estado_reposo(5) {
        let _ = registros_acpi::pm1_fijar_habilitacion(registros_acpi::pm1::BOTON_ENCENDIDO);
        registros::wbinvd();
        if registros_acpi::escribir_reposo(a, b).is_ok() {
            crate::reloj::esperar_ns(ESPERA_ENTRADA_NS);
        }
    }
    let uefi = match crate::efi::apagar() {
        Ok(nunca) => match nunca {},
        Err(e) => e,
    };
    panic!(
        "hibernación: la máquina no entró a S4 (SLP_TYP {}/{}: {:?}; solo despertar: {:?}; CPU que no se detuvieron: {}) ni se apagó (ResetSystem de UEFI: {:?}); la imagen quedó en la partición",
        tipo_a, tipo_b, escrito, habilitado, quedan, uefi
    );
}

/// En el sistema restaurado, en el hilo que pidió la instantánea.
fn despues_de_restaurar(plan: Box<Plan>, buzon_pagina: DirFisica, suspensiones: Vec<Arc<Suspension>>, iommu: Option<Result<usize, Error>>) {
    // SEGURIDAD: el buzón es una página propia; el cargador la llenó en la copia.
    let b = unsafe { fisica_a_virtual(buzon_pagina).cast::<Buzon>().read() };
    crate::info!("hibernación: el sistema se restauró desde la imagen");
    if b.firma == formato::FIRMA_BUZON_CARGADOR {
        crate::info!(
            "hibernación: el cargador puso {} páginas en su lugar y {} por copia intermedia; {} funciones PCI sin bus maestro; mapa virtual de UEFI: {}",
            b.paginas_directas,
            b.paginas_copiadas,
            b.aparatos_sin_bus_maestro,
            if b.banderas & buzon::SERVICIOS_EJECUCION_LISTOS != 0 {
                "el mismo"
            } else if b.banderas & buzon::SERVICIOS_EJECUCION_PERDIDOS != 0 {
                "perdido"
            } else {
                "no hacía falta"
            }
        );
        if b.banderas & buzon::SERVICIOS_EJECUCION_PERDIDOS != 0 {
            crate::error!("hibernación: SetVirtualAddressMap no aceptó el mapa de antes (estado {:#x}); sin servicios de ejecución de UEFI", b.estado_mapa_virtual);
            crate::efi::olvidar_servicios();
        }
    } else {
        crate::error!("hibernación: el cargador no dejó su buzón (firma {:#x}); se siguen usando los servicios de ejecución sin saber si valen", b.firma);
    }
    match iommu {
        Some(Ok(n)) => crate::info!("hibernación: {} unidades de la IOMMU encendidas otra vez", n),
        Some(Err(e)) => crate::error!("hibernación: la IOMMU no se pudo volver a encender del todo ({:?})", e),
        None => {}
    }
    if let Err(e) = aml::al_despertar(ESTADO_S4) {
        crate::error!("hibernación: _WAK(4) falló: {}", e);
    }
    eventos::armar_despertadores(ESTADO_S4, false);
    crate::aparatos::quitar_controladores_del_firmware();
    let (bars, puentes) = crate::aparatos::revisar_tras_restaurar();
    if bars != 0 || puentes != 0 {
        crate::aviso!("hibernación: {} BAR vueltos a su dirección, {} puentes con otros buses", bars, puentes);
    }
    crate::aparatos::aspm::reaplicar();
    plan.deposito.liberar();
    fisica::liberar_pagina(buzon_pagina);
    // El firmware volvió a encender la pantalla en su superficie: la consola
    // vuelve a ella hasta que el manejador de video ponga otra.
    crate::consola::cambiar_superficie(None);
    drop(suspensiones);
    terminar_aviso();
    crate::info!("hibernación: todo descongelado; los manejadores deben volver a iniciar sus aparatos");
}
