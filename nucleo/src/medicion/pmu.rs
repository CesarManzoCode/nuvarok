//! Contadores de rendimiento del procesador (PMU).
//!
//! Qué contadores hay y dónde va cada evento lo sabe `hardware`; aquí están los
//! conjuntos y sus reglas. El núcleo no usa la PMU para nada propio (no hay
//! muestreo por interrupción), así que se la presta entera a los programas con
//! permiso `Mediciones`.
//!
//! # Qué se mide
//! Un `Contadores` es un objeto del núcleo (`TipoObjeto::Contadores`) con hasta
//! seis eventos y un objetivo:
//! - **una CPU**: cuenta todo lo que pasa en ella mientras esté habilitado;
//! - **un hilo**: cuenta solo mientras ese hilo corre; el planificador avisa
//!   cada cambio de hilo con `al_cambiar_hilo` y los contadores se descargan y
//!   cargan ahí. Al habilitar un conjunto de hilo se carga enseguida en la CPU
//!   donde ese hilo corre, si corre en alguna; si no, cuando entre a una.
//!
//! # Reglas
//! - Un evento es el registro de control del procesador sin sus bits de
//!   control: en AMD, evento (bits 0..=15 y 32..=35), `USR`, `OS`, `EDGE`,
//!   `INV`, `CNTMASK` y `HG_ONLY`; en Intel, lo mismo sin los bits altos. Con
//!   `evento_generico::MARCA` es un evento por su nombre y el núcleo pone el
//!   código de cada procesador. El núcleo agrega `EN`, deja `INT` en 0 (nunca
//!   hay interrupción por desborde) y si no se pidió ni `USR` ni `OS` cuenta
//!   ambos.
//! - Exclusividad: dos conjuntos sobre la misma CPU, uno de CPU y uno de hilo,
//!   o dos sobre el mismo hilo, no pueden coexistir (`Ocupado`): comparten los
//!   mismos registros. Dos conjuntos de hilos distintos sí, porque cada uno
//!   está cargado solo mientras corre su hilo.
//! - Los contadores son de 32 a 48 bits: cada lectura suma la diferencia módulo
//!   su ancho con la lectura anterior, y el muestreador de `tiempos` pliega los
//!   conjuntos cargados una vez por segundo para que ninguno dé la vuelta sin
//!   que se note.
//!
//! # Candados
//! `LIGADOS` (registro de conjuntos) se toma antes que el `estado` de cada
//! conjunto. Nadie espera una llamada remota con alguno tomado: las funciones
//! que corren en otra CPU toman `estado`, así que `estado` se suelta antes de
//! pedirlas.

mod hardware;

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use comun::llamadas::{Error, TipoObjeto, derechos, evento_generico};

use crate::cpu::percpu::{self, MAX_CPUS, MascaraCpus, PorCpu};
use crate::cpu::ipi;
use crate::objetos::{Objeto, Senales, nuevo_id};
use crate::sinc::{Candado, Una};
use hardware::{Hardware, Puesto};

/// Eventos que caben en un conjunto.
pub const CONTADORES: usize = 6;
/// Valor de `cargado_en` cuando el conjunto no está en ninguna CPU.
const SIN_CPU: usize = usize::MAX;

/// Los contadores de cada CPU.
static HARDWARE: PorCpu<Una<Hardware>> = PorCpu([const { Una::new() }; MAX_CPUS]);
/// Hay contadores.
static DISPONIBLE: AtomicBool = AtomicBool::new(false);
/// Conjuntos de hilo registrados (para salir pronto de `al_cambiar_hilo`).
static CONJUNTOS_DE_HILO: AtomicUsize = AtomicUsize::new(0);
/// Todos los conjuntos vivos.
static LIGADOS: Candado<Vec<Arc<Contadores>>> = Candado::new(Vec::new());

/// Comprueba si hay contadores y lo recuerda.
pub fn iniciar() {
    DISPONIBLE.store(Hardware::detectar().is_some(), Ordering::Release);
}

/// Los contadores de la CPU que ejecuta.
fn aqui() -> Option<&'static Hardware> {
    HARDWARE.actual().intentar_obtener()
}

/// `(generales, fijos, porcentajes)` de la CPU de arranque.
pub fn cantidades() -> Option<(u32, u32, bool)> {
    Hardware::detectar().map(|h| h.cantidades())
}

/// Eventos de `muestreo` en Zen, en el orden de `comun::medicion::Procesador`:
/// ciclos sin dormir, instrucciones, fallos de la L2 (instrucciones y datos),
/// recorridos de tablas por el TLB de datos y saltos mal adivinados.
const EVENTOS_MUESTREO: [u64; 5] = [0x0076, 0x00C0, 0x0964, 0xF045, 0x00C3];
/// Los mismos por su nombre; en el tercero, los fallos de la última caché. El
/// recorrido de tablas no tiene evento común y queda en 0.
const EVENTOS_MUESTREO_GENERICOS: [u64; 5] = [
    evento_generico::MARCA | evento_generico::CICLOS as u64,
    evento_generico::MARCA | evento_generico::INSTRUCCIONES as u64,
    evento_generico::MARCA | evento_generico::FALLOS_CACHE as u64,
    evento_generico::MARCA | evento_generico::NINGUNO as u64,
    evento_generico::MARCA | evento_generico::SALTOS_FALLADOS as u64,
];
/// `muestreo` usa los contadores: no se prestan.
static TOMADA: AtomicBool = AtomicBool::new(false);
/// Dónde cuenta cada evento de `muestreo` en cada CPU.
static PUESTOS_MUESTREO: PorCpu<Una<[Puesto; CONTADORES]>> = PorCpu([const { Una::new() }; MAX_CPUS]);

/// Aparta los contadores para `muestreo`. Si un programa los está usando, se los
/// queda él y las muestras van sin ellos.
pub fn tomar() {
    let ligados = LIGADOS.lock();
    if ligados.is_empty() {
        TOMADA.store(true, Ordering::Release);
    }
}

/// Los vuelve a prestar. Antes, cada CPU pasó por `soltar_cpu`.
pub fn soltar() {
    TOMADA.store(false, Ordering::Release);
}

/// Detiene en esta CPU los de `tomar_cpu`.
pub fn soltar_cpu() {
    if TOMADA.load(Ordering::Acquire)
        && let (Some(hardware), Some(puestos)) = (aqui(), PUESTOS_MUESTREO.actual().intentar_obtener())
    {
        hardware.descargar(puestos);
    }
}

/// Tras `tomar`, pone los contadores de esta CPU a contar para `muestreo`.
pub fn tomar_cpu() {
    let Some(hardware) = aqui().filter(|_| TOMADA.load(Ordering::Acquire)) else { return };
    let c = crate::cpu::caracteristicas::caracteristicas();
    let eventos = if c.es_amd() && c.familia >= 0x17 { EVENTOS_MUESTREO } else { EVENTOS_MUESTREO_GENERICOS };
    let mut puestos = [Puesto::Nada; CONTADORES];
    hardware.repartir(&eventos, &mut puestos);
    hardware.cargar(&puestos, &mut [0; CONTADORES]);
    // La segunda vez ya están: el reparto depende solo de los eventos.
    let _ = PUESTOS_MUESTREO.actual().iniciar(puestos);
}

/// Los contadores de `tomar_cpu` en esta CPU, o ceros si no hay PMU.
pub fn leer_cpu() -> [u64; 5] {
    match (aqui(), PUESTOS_MUESTREO.actual().intentar_obtener()) {
        (Some(hardware), Some(puestos)) if TOMADA.load(Ordering::Relaxed) => core::array::from_fn(|n| hardware.valor(puestos[n])),
        _ => [0; 5],
    }
}

/// `true` si esta máquina tiene contadores que se pueden prestar.
pub fn disponible() -> bool {
    DISPONIBLE.load(Ordering::Acquire)
}

/// Qué cuenta un conjunto.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Objetivo {
    Cpu(usize),
    Hilo(u64),
}

struct Estado {
    habilitado: bool,
    /// CPU donde los contadores están cargados ahora.
    cargado_en: usize,
    acumulado: [u64; CONTADORES],
    /// Valor de cada contador al cargar o al plegar por última vez.
    base: [u64; CONTADORES],
    /// Dónde cuenta cada evento en la CPU en que está cargado.
    puestos: [Puesto; CONTADORES],
}

/// Conjunto de contadores de rendimiento (objeto del núcleo).
pub struct Contadores {
    senales: Senales,
    id: u64,
    objetivo: Objetivo,
    cantidad: usize,
    eventos: [u64; CONTADORES],
    estado: Candado<Estado>,
}

impl Contadores {
    /// Crea y registra un conjunto. `hilo_id` distinto de `None` lo hace de
    /// hilo; si no, de la CPU `cpu`.
    pub fn crear(cpu: usize, hilo_id: Option<u64>, eventos: &[u64]) -> Result<Arc<Contadores>, Error> {
        if !disponible() {
            return Err(Error::NoSoportado);
        }
        if eventos.is_empty() || eventos.len() > CONTADORES {
            return Err(Error::ArgumentoInvalido);
        }
        let objetivo = match hilo_id {
            Some(id) => Objetivo::Hilo(id),
            None => {
                if percpu::de(cpu).is_none_or(|datos| !datos.en_linea()) {
                    return Err(Error::FueraDeRango);
                }
                Objetivo::Cpu(cpu)
            }
        };
        // Un conjunto de CPU tiene que caber entero en la suya; uno de hilo, en
        // algún tipo de núcleo.
        let mut admitidos = false;
        let mut mejor = 0;
        for datos in percpu::todas() {
            let indice = datos.indice();
            if matches!(objetivo, Objetivo::Cpu(suya) if suya != indice) {
                continue;
            }
            let Some(hardware) = HARDWARE.de(indice).and_then(Una::intentar_obtener) else { continue };
            admitidos |= eventos.iter().all(|&e| hardware.admite(e));
            mejor = mejor.max(hardware.repartir(eventos, &mut [Puesto::Nada; CONTADORES]));
        }
        if !admitidos {
            return Err(Error::ArgumentoInvalido);
        }
        if mejor < eventos.len() {
            return Err(Error::NoSoportado);
        }
        let mut propios = [0u64; CONTADORES];
        propios[..eventos.len()].copy_from_slice(eventos);
        let conjunto = Arc::new(Contadores {
            senales: Senales::new(0),
            id: nuevo_id(),
            objetivo,
            cantidad: eventos.len(),
            eventos: propios,
            estado: Candado::new(Estado {
                habilitado: false,
                cargado_en: SIN_CPU,
                acumulado: [0; CONTADORES],
                base: [0; CONTADORES],
                puestos: [Puesto::Nada; CONTADORES],
            }),
        });

        let mut registro = LIGADOS.lock();
        if TOMADA.load(Ordering::Acquire) {
            return Err(Error::Ocupado);
        }
        let choca = registro.iter().any(|otro| match (otro.objetivo, objetivo) {
            (Objetivo::Cpu(a), Objetivo::Cpu(b)) => a == b,
            (Objetivo::Hilo(a), Objetivo::Hilo(b)) => a == b,
            _ => true,
        });
        if choca {
            return Err(Error::Ocupado);
        }
        registro.try_reserve(1).map_err(|_| Error::SinMemoria)?;
        registro.push(conjunto.clone());
        if matches!(objetivo, Objetivo::Hilo(_)) {
            CONJUNTOS_DE_HILO.fetch_add(1, Ordering::Release);
        }
        Ok(conjunto)
    }

    /// Cantidad de valores que devuelve `leer`.
    pub fn cantidad(&self) -> usize {
        self.cantidad
    }

    /// Activa o detiene la cuenta. Un conjunto de CPU empieza ya; uno de hilo,
    /// ya si su hilo corre ahora en alguna CPU, o cuando entre a una.
    pub fn controlar(&self, habilitar: bool) -> Result<(), Error> {
        let (cargado, era_habilitado) = {
            let mut estado = self.estado.lock();
            let era = estado.habilitado;
            estado.habilitado = habilitar;
            (estado.cargado_en, era)
        };
        if habilitar == era_habilitado {
            return Ok(());
        }
        match (habilitar, self.objetivo) {
            (true, Objetivo::Cpu(cpu)) => self.en_cpu(cpu, remoto_cargar),
            // El hilo puede estar corriendo ya (por ejemplo, el mismo que
            // habilita): se carga en la CPU donde corre. Si no corre en
            // ninguna, lo carga `al_cambiar_hilo` cuando entre.
            (true, Objetivo::Hilo(_)) => {
                ipi::llamar_en_todas(remoto_cargar_si_corre, core::ptr::from_ref(self) as usize, true);
                Ok(())
            }
            (false, _) if cargado != SIN_CPU => self.en_cpu(cargado, remoto_descargar),
            _ => Ok(()),
        }
    }

    /// Valores acumulados de cada contador, ya plegado lo que cuentan ahora.
    pub fn leer(&self, destino: &mut [u64; CONTADORES]) -> Result<usize, Error> {
        let cargado = self.estado.lock().cargado_en;
        if cargado != SIN_CPU {
            self.en_cpu(cargado, remoto_plegar)?;
        }
        let estado = self.estado.lock();
        destino[..self.cantidad].copy_from_slice(&estado.acumulado[..self.cantidad]);
        Ok(self.cantidad)
    }

    /// Pide a la CPU `cpu` que ejecute `funcion` sobre este conjunto.
    fn en_cpu(&self, cpu: usize, funcion: fn(usize)) -> Result<(), Error> {
        if percpu::de(cpu).is_none_or(|datos| !datos.en_linea()) {
            return Err(Error::EstadoIncorrecto);
        }
        ipi::llamar_en(&MascaraCpus::solo(cpu), funcion, core::ptr::from_ref(self) as usize, true);
        Ok(())
    }

    // --- Operaciones de la CPU que ejecuta (interrupciones apagadas) -------------------

    /// Programa los contadores y empieza a contar aquí.
    fn cargar_aqui(&self, estado: &mut Estado) {
        let Some(hardware) = aqui() else { return };
        hardware.repartir(&self.eventos[..self.cantidad], &mut estado.puestos);
        hardware.cargar(&estado.puestos[..self.cantidad], &mut estado.base);
        estado.cargado_en = percpu::indice();
    }

    /// Suma lo contado desde la última lectura.
    fn plegar_aqui(&self, estado: &mut Estado) {
        if let Some(hardware) = aqui() {
            hardware.plegar(&estado.puestos[..self.cantidad], &mut estado.base, &mut estado.acumulado);
        }
    }

    /// Pliega y detiene los contadores de esta CPU.
    fn descargar_aqui(&self, estado: &mut Estado) {
        self.plegar_aqui(estado);
        if let Some(hardware) = aqui() {
            hardware.descargar(&estado.puestos[..self.cantidad]);
        }
        estado.cargado_en = SIN_CPU;
    }
}

/// Convierte el dato de una llamada remota en el conjunto.
fn conjunto_de(dato: usize) -> &'static Contadores {
    // SEGURIDAD: `dato` lo armó `en_cpu` con la dirección de un `Contadores` que
    // quien llama mantiene vivo (lo sostiene un `Arc`) hasta que `llamar_en`,
    // con `esperar = true`, vuelve, es decir, después de esta función.
    unsafe { &*(dato as *const Contadores) }
}

fn remoto_cargar(dato: usize) {
    let conjunto = conjunto_de(dato);
    let mut estado = conjunto.estado.lock();
    if estado.habilitado && estado.cargado_en == SIN_CPU {
        conjunto.cargar_aqui(&mut estado);
    }
}

/// Carga un conjunto de hilo en esta CPU si su hilo es el que corre aquí.
/// Con interrupciones apagadas el hilo actual no cambia mientras se mira.
fn remoto_cargar_si_corre(dato: usize) {
    let conjunto = conjunto_de(dato);
    let Objetivo::Hilo(id) = conjunto.objetivo else {
        return;
    };
    let actual = crate::tareas::hilo_actual_crudo();
    // SEGURIDAD: el hilo actual vive mientras corre en esta CPU, y con las
    // interrupciones apagadas no deja de correr aquí.
    if actual.is_null() || unsafe { &*actual }.id() != id {
        return;
    }
    let mut estado = conjunto.estado.lock();
    if estado.habilitado && estado.cargado_en == SIN_CPU {
        conjunto.cargar_aqui(&mut estado);
    }
}

fn remoto_plegar(dato: usize) {
    let conjunto = conjunto_de(dato);
    let mut estado = conjunto.estado.lock();
    if estado.cargado_en == percpu::indice() {
        conjunto.plegar_aqui(&mut estado);
    }
}

fn remoto_descargar(dato: usize) {
    let conjunto = conjunto_de(dato);
    let mut estado = conjunto.estado.lock();
    if estado.cargado_en == percpu::indice() {
        conjunto.descargar_aqui(&mut estado);
    }
}

impl Objeto for Contadores {
    fn tipo(&self) -> TipoObjeto {
        TipoObjeto::Contadores
    }

    fn id(&self) -> u64 {
        self.id
    }

    fn senales(&self) -> &Senales {
        &self.senales
    }

    fn al_cerrar_ultima_manija(&self) {
        // Detener la cuenta y sacarlo del registro: sin manijas nadie lo lee.
        let _ = self.controlar(false);
        let mut registro = LIGADOS.lock();
        if let Some(posicion) = registro.iter().position(|otro| otro.id == self.id) {
            registro.swap_remove(posicion);
            if matches!(self.objetivo, Objetivo::Hilo(_)) {
                CONJUNTOS_DE_HILO.fetch_sub(1, Ordering::Release);
            }
        }
    }

    fn derechos_por_defecto(&self) -> u32 {
        derechos::LEER | derechos::ESCRIBIR | derechos::DUPLICAR | derechos::TRANSFERIR
    }
}

/// El planificador avisa que esta CPU deja de correr el hilo `saliente` y pasa
/// a correr `entrante` (identificadores de `Hilo::id`). Con interrupciones
/// apagadas. Sin conjuntos de hilo cuesta una lectura atómica.
pub fn al_cambiar_hilo(saliente: u64, entrante: u64) {
    if CONJUNTOS_DE_HILO.load(Ordering::Acquire) == 0 {
        return;
    }
    let yo = percpu::indice();
    let registro = LIGADOS.lock();
    for conjunto in registro.iter() {
        let Objetivo::Hilo(id) = conjunto.objetivo else {
            continue;
        };
        if id == saliente {
            let mut estado = conjunto.estado.lock();
            if estado.cargado_en == yo {
                conjunto.descargar_aqui(&mut estado);
            }
        } else if id == entrante {
            let mut estado = conjunto.estado.lock();
            if estado.habilitado && estado.cargado_en == SIN_CPU {
                conjunto.cargar_aqui(&mut estado);
            }
        }
    }
}

/// Pliega los conjuntos cargados en esta CPU (para que ninguno dé la vuelta sin
/// que se note). Lo llama el muestreador una vez por segundo.
pub fn plegar_periodico() {
    let yo = percpu::indice();
    let Some(registro) = LIGADOS.try_lock() else {
        return;
    };
    for conjunto in registro.iter() {
        if let Some(mut estado) = conjunto.estado.try_lock() {
            if estado.cargado_en == yo {
                conjunto.plegar_aqui(&mut estado);
            }
        }
    }
}

/// Reconoce los contadores de la CPU que ejecuta y los deja detenidos (el
/// firmware pudo dejarlos corriendo). Se llama una vez por CPU al arrancar.
pub fn reiniciar_cpu() {
    if !disponible() {
        return;
    }
    if let Some(hardware) = Hardware::detectar() {
        hardware.detener_todo();
        let _ = HARDWARE.actual().iniciar(hardware);
    }
}
