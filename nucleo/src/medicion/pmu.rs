//! Contadores de rendimiento del procesador (PMU extendida de AMD Zen).
//!
//! Zen 3 tiene seis contadores de 48 bits por núcleo lógico: `PERF_CTL[n]` en
//! el MSR `0xC0010200 + 2n` y `PERF_CTR[n]` en `0xC0010201 + 2n`. El núcleo no
//! usa la PMU para nada propio (no hay muestreo por interrupción), así que se
//! la presta entera a los programas con permiso `Mediciones`.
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
//! - Un evento es el campo `PERF_CTL` sin sus bits de control: solo se admiten
//!   evento (bits 0..=15 y 32..=35), `USR`, `OS`, `EDGE`, `INV`, `CNTMASK` y
//!   `HG_ONLY`. El núcleo agrega `EN`, deja `INT` en 0 (nunca hay interrupción
//!   por desborde) y si no se pidió ni `USR` ni `OS` cuenta ambos.
//! - Exclusividad: dos conjuntos sobre la misma CPU, uno de CPU y uno de hilo,
//!   o dos sobre el mismo hilo, no pueden coexistir (`Ocupado`): comparten los
//!   mismos registros. Dos conjuntos de hilos distintos sí, porque cada uno
//!   está cargado solo mientras corre su hilo.
//! - Los contadores son de 48 bits: cada lectura suma la diferencia módulo
//!   2⁴⁸ con la lectura anterior, y el muestreador de `tiempos` pliega los
//!   conjuntos cargados una vez por segundo para que ninguno dé la vuelta sin
//!   que se note.
//!
//! # Candados
//! `LIGADOS` (registro de conjuntos) se toma antes que el `estado` de cada
//! conjunto. Nadie espera una llamada remota con alguno tomado: las funciones
//! que corren en otra CPU toman `estado`, así que `estado` se suelta antes de
//! pedirlas.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use comun::llamadas::{Error, TipoObjeto, derechos};

use crate::cpu::percpu::{self, MascaraCpus};
use crate::cpu::registros::{self, cpuid, leer_msr};
use crate::cpu::ipi;
use crate::objetos::{Objeto, Senales, nuevo_id};
use crate::sinc::Candado;

/// Contadores por núcleo lógico.
pub const CONTADORES: usize = 6;
const MSR_CTL: u32 = 0xC001_0200;
const MSR_CTR: u32 = 0xC001_0201;
const BIT_USR: u64 = 1 << 16;
const BIT_OS: u64 = 1 << 17;
const BIT_EN: u64 = 1 << 22;
/// Bits de un evento que los programas pueden fijar.
const MASCARA_EVENTO: u64 = ((1 << 19) - 1) | (0x1FFF << 23) | (3 << 40);
/// Los contadores son de 48 bits.
const MASCARA_CONTADOR: u64 = (1 << 48) - 1;
/// Valor de `cargado_en` cuando el conjunto no está en ninguna CPU.
const SIN_CPU: usize = usize::MAX;

/// La CPU tiene la PMU extendida (CPUID 0x80000001 ECX bit 23).
static DISPONIBLE: AtomicBool = AtomicBool::new(false);
/// Conjuntos de hilo registrados (para salir pronto de `al_cambiar_hilo`).
static CONJUNTOS_DE_HILO: AtomicUsize = AtomicUsize::new(0);
/// Todos los conjuntos vivos.
static LIGADOS: Candado<Vec<Arc<Contadores>>> = Candado::new(Vec::new());

/// Comprueba si hay PMU extendida y lo recuerda.
pub fn iniciar() {
    let maximo = cpuid(0x8000_0000, 0).eax;
    let hay = maximo >= 0x8000_0001 && cpuid(0x8000_0001, 0).ecx & (1 << 23) != 0;
    DISPONIBLE.store(hay, Ordering::Release);
}

/// Eventos de `muestreo`, en el orden de `comun::medicion::Procesador`: ciclos sin
/// dormir, instrucciones, fallos de la L2 (instrucciones y datos), recorridos de
/// tablas por el TLB de datos y saltos mal adivinados.
const EVENTOS_MUESTREO: [u64; 5] = [0x0076, 0x00C0, 0x0964, 0xF045, 0x00C3];
/// `muestreo` usa los contadores: no se prestan.
static TOMADA: AtomicBool = AtomicBool::new(false);

/// Pone los contadores de esta CPU a contar para `muestreo`, hasta el apagado.
pub fn tomar_cpu() {
    if !disponible() {
        return;
    }
    TOMADA.store(true, Ordering::Relaxed);
    for (n, evento) in EVENTOS_MUESTREO.iter().enumerate() {
        let desplazamiento = 2 * n as u32;
        // SEGURIDAD: la PMU extendida existe; se detiene el contador antes de
        // ponerlo en 0 y el control solo lleva evento, `USR`, `OS` y `EN`.
        unsafe {
            registros::escribir_msr(MSR_CTL + desplazamiento, 0);
            registros::escribir_msr(MSR_CTR + desplazamiento, 0);
            registros::escribir_msr(MSR_CTL + desplazamiento, evento | BIT_USR | BIT_OS | BIT_EN);
        }
    }
}

/// Los contadores de `tomar_cpu` en esta CPU, o ceros si no hay PMU.
pub fn leer_cpu() -> [u64; 5] {
    if !disponible() {
        return [0; 5];
    }
    core::array::from_fn(|n| leer_msr(MSR_CTR + 2 * n as u32) & MASCARA_CONTADOR)
}

/// `true` si esta máquina tiene los seis contadores extendidos.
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
    /// Valor de cada `PERF_CTR` al cargar o al plegar por última vez.
    base: [u64; CONTADORES],
}

/// Conjunto de contadores de rendimiento (objeto del núcleo).
pub struct Contadores {
    senales: Senales,
    id: u64,
    objetivo: Objetivo,
    cantidad: usize,
    /// `PERF_CTL` de cada contador, ya con `EN` y sin `INT`.
    controles: [u64; CONTADORES],
    estado: Candado<Estado>,
}

impl Contadores {
    /// Crea y registra un conjunto. `hilo_id` distinto de `None` lo hace de
    /// hilo; si no, de la CPU `cpu`.
    pub fn crear(cpu: usize, hilo_id: Option<u64>, eventos: &[u64]) -> Result<Arc<Contadores>, Error> {
        if !disponible() {
            return Err(Error::NoSoportado);
        }
        if TOMADA.load(Ordering::Relaxed) {
            return Err(Error::Ocupado);
        }
        if eventos.is_empty() || eventos.len() > CONTADORES {
            return Err(Error::ArgumentoInvalido);
        }
        let mut controles = [0u64; CONTADORES];
        for (control, &evento) in controles.iter_mut().zip(eventos) {
            if evento & !MASCARA_EVENTO != 0 {
                return Err(Error::ArgumentoInvalido);
            }
            let mut valor = evento | BIT_EN;
            if valor & (BIT_USR | BIT_OS) == 0 {
                valor |= BIT_USR | BIT_OS;
            }
            *control = valor;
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
        let conjunto = Arc::new(Contadores {
            senales: Senales::new(0),
            id: nuevo_id(),
            objetivo,
            cantidad: eventos.len(),
            controles,
            estado: Candado::new(Estado {
                habilitado: false,
                cargado_en: SIN_CPU,
                acumulado: [0; CONTADORES],
                base: [0; CONTADORES],
            }),
        });

        let mut registro = LIGADOS.lock();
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
        for indice in 0..self.cantidad {
            let desplazamiento = 2 * indice as u32;
            // SEGURIDAD: la PMU extendida existe (`disponible`); se detiene el
            // contador antes de leer su valor base y de programarlo, y el valor
            // de control solo lleva bits permitidos (`MASCARA_EVENTO`, `EN`).
            unsafe {
                registros::escribir_msr(MSR_CTL + desplazamiento, 0);
                estado.base[indice] = leer_msr(MSR_CTR + desplazamiento) & MASCARA_CONTADOR;
                registros::escribir_msr(MSR_CTL + desplazamiento, self.controles[indice]);
            }
        }
        estado.cargado_en = percpu::indice();
    }

    /// Suma lo contado desde la última lectura.
    fn plegar_aqui(&self, estado: &mut Estado) {
        for indice in 0..self.cantidad {
            let actual = leer_msr(MSR_CTR + 2 * indice as u32) & MASCARA_CONTADOR;
            let diferencia = actual.wrapping_sub(estado.base[indice]) & MASCARA_CONTADOR;
            estado.acumulado[indice] = estado.acumulado[indice].wrapping_add(diferencia);
            estado.base[indice] = actual;
        }
    }

    /// Pliega y detiene los contadores de esta CPU.
    fn descargar_aqui(&self, estado: &mut Estado) {
        self.plegar_aqui(estado);
        for indice in 0..self.cantidad {
            // SEGURIDAD: poner a 0 el control detiene el contador; 0 es válido.
            unsafe { registros::escribir_msr(MSR_CTL + 2 * indice as u32, 0) };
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

/// Pliega los conjuntos cargados en esta CPU (para que ninguno dé la vuelta de
/// 48 bits sin que se note). Lo llama el muestreador una vez por segundo.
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

/// Deja detenidos los seis contadores de la CPU que ejecuta (el firmware pudo
/// dejarlos corriendo). Se llama una vez por CPU al arrancar.
pub fn reiniciar_cpu() {
    if !disponible() {
        return;
    }
    for indice in 0..CONTADORES as u32 {
        // SEGURIDAD: la PMU extendida existe; escribir 0 en un control la detiene.
        unsafe { registros::escribir_msr(MSR_CTL + 2 * indice, 0) };
    }
}
