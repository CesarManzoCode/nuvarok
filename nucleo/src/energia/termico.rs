//! Calor: avisos térmicos del procesador, zonas térmicas de ACPI y freno.
//!
//! [I-062](../../../docs/investigacion/externa/I-062.md), sección 3.
//!
//! # Avisos del procesador
//! En Intel la entrada térmica del APIC avisa de cuatro cosas: el procesador
//! empezó o dejó de frenarse por calor, HWP cambió lo que un núcleo puede dar,
//! y hay una tabla nueva de la interfaz de realimentación (`hfi`). El freno del
//! propio procesador siempre está puesto; aquí solo se cuenta y se dice.
//!
//! # Zonas térmicas
//! El hilo «calor» existe si el firmware declara una zona con temperatura
//! crítica o pasiva. Duerme hasta que el firmware avisa; con una zona sobre su
//! temperatura pasiva la mira cada periodo y baja el tope de frecuencia de a un
//! paso, y si no alcanza, detiene el reloj por ratos (`_TSS`). Dos lecturas
//! seguidas sobre la crítica apagan la máquina.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};

use comun::llamadas::{Error, PLAZO_INFINITO};

use crate::acpi::aml::procesador::{self, ZonaTermica};
use crate::acpi::fadt::{DireccionGenerica, ESPACIO_MEMORIA, ESPACIO_PUERTOS};
use crate::cpu::caracteristicas;
use crate::cpu::MarcoInterrupcion;
use crate::cpu::idt;
use crate::cpu::percpu::{self, MAX_CPUS, PorCpu};
use crate::cpu::registros::cpuid;
use crate::cpu::{apic, ipi, msr};
use crate::sinc::Una;
use crate::tareas::espera::{ColaEspera, Interrumpible, dormir_ns};

use super::{frecuencia, hfi};

const TERMICO_CONTROL: u32 = 0x19A;
const TERMICO_INTERRUPCION: u32 = 0x19B;
const TERMICO_ESTADO: u32 = 0x19C;
pub(super) const ESTADO_PAQUETE: u32 = 0x1B1;
const TERMICO_INTERRUPCION_PAQUETE: u32 = 0x1B2;
/// En los dos registros de interrupción: avisar al empezar y al dejar de frenar.
const AVISAR_CALOR: u64 = 0b11;
/// En los dos de estado: se está frenando, y se frenó desde la última limpieza.
const FRENANDO: u64 = 1 << 0;
const SE_FRENO: u64 = 1 << 1;
/// En `TERMICO_CONTROL`: encendido y proporción.
const CICLO_DE_TRABAJO: u64 = 0x1F;

const ESPACIO_FFH: u8 = 0x7F;

/// Vector de los avisos (0: no hay).
static VECTOR: AtomicU8 = AtomicU8::new(0);
/// Veces que cada CPU se frenó por calor.
static FRENADAS: PorCpu<AtomicU64> = PorCpu([const { AtomicU64::new(0) }; MAX_CPUS]);
/// Cuándo se dijo por última vez en el registro.
static DICHO_NS: AtomicU64 = AtomicU64::new(0);
const ENTRE_AVISOS_NS: u64 = 300_000_000_000;

fn hoja6() -> u32 {
    if caracteristicas::caracteristicas().hoja_maxima >= 6 { cpuid(6, 0).eax } else { 0 }
}

/// Reserva el vector de los avisos y arranca el hilo «calor». Antes de
/// `iniciar_en_esta_cpu`.
pub fn iniciar() -> Result<(), Error> {
    let c = caracteristicas::caracteristicas();
    // CPUID 1 EDX: bit 22, registros térmicos; bit 29, control térmico.
    let hay = cpuid(1, 0).edx & (1 << 22 | 1 << 29) == (1 << 22 | 1 << 29);
    if &c.fabricante == b"GenuineIntel" && hay && VECTOR.load(Ordering::Relaxed) == 0 {
        let vector = idt::reservar_vector()?;
        idt::registrar(vector, atender, 0)?;
        VECTOR.store(vector, Ordering::Release);
        hfi::iniciar();
    }
    crate::tareas::hilo_del_nucleo("calor", hilo_de_zonas, 0).map(drop)
}

/// Enciende los avisos de esta CPU, al arrancar y tras S3. Interrupciones
/// apagadas.
pub fn iniciar_en_esta_cpu() {
    let vector = VECTOR.load(Ordering::Acquire);
    if vector == 0 {
        return;
    }
    if !apic::programar_lvt_termico(vector) {
        crate::aviso!("energía: el APIC de la CPU {} no tiene entrada térmica", percpu::indice());
        return;
    }
    let registros = [(TERMICO_INTERRUPCION, true), (TERMICO_INTERRUPCION_PAQUETE, hoja6() & (1 << 6) != 0)];
    for (registro, existe) in registros {
        if !existe {
            continue;
        }
        if let Some(actual) = msr::leer_aqui(registro) {
            // SEGURIDAD: CPUID anuncia el registro, solo se encienden sus dos
            // avisos de calor y el vector ya tiene manejador.
            unsafe { msr::escribir_aqui(registro, actual | AVISAR_CALOR) };
        }
    }
    hfi::iniciar_en_esta_cpu();
    frecuencia::encender_avisos_en_esta_cpu();
}

/// Da por visto lo que dice `mascara` en el estado del paquete. Los bits de
/// registro se borran con 0 y se conservan con 1; los demás son de lectura.
pub(super) fn limpiar_estado_paquete(mascara: u64) {
    let eax = hoja6();
    let mut conservar = 0;
    if eax & (1 << 6) != 0 {
        conservar |= 1 << 1 | 1 << 3 | 1 << 5 | 1 << 7 | 1 << 9 | 1 << 11;
    }
    if eax & (1 << 19) != 0 {
        conservar |= 1 << 26;
    }
    // SEGURIDAD: el registro existe (lo mira quien llama) y solo se borran
    // avisos ya vistos.
    unsafe { msr::escribir_aqui(ESTADO_PAQUETE, conservar & !mascara) };
}

fn limpiar_estado_nucleo() {
    let mut conservar = 1 << 3 | 1 << 5;
    // CPUID 1 ECX bit 8: umbrales; hoja 6 EAX bit 4, límite de potencia; bit
    // 7, límites de corriente y de otros dominios.
    if cpuid(1, 0).ecx & (1 << 8) != 0 {
        conservar |= 1 << 7 | 1 << 9;
    }
    let eax = hoja6();
    if eax & (1 << 4) != 0 {
        conservar |= 1 << 11;
    }
    if eax & (1 << 7) != 0 {
        conservar |= 1 << 13 | 1 << 15;
    }
    // SEGURIDAD: igual que en `limpiar_estado_paquete`; solo se borra `SE_FRENO`.
    unsafe { msr::escribir_aqui(TERMICO_ESTADO, conservar) };
}

fn atender(_marco: &mut MarcoInterrupcion, _dato: usize) {
    frecuencia::al_aviso_del_procesador();
    let con_paquete = hoja6() & (1 << 6) != 0;
    let paquete = if con_paquete { msr::leer_aqui(ESTADO_PAQUETE).unwrap_or(0) } else { 0 };
    hfi::atender(paquete);
    let Some(nucleo) = msr::leer_aqui(TERMICO_ESTADO) else { return };
    if nucleo & SE_FRENO != 0 {
        limpiar_estado_nucleo();
    }
    if paquete & SE_FRENO != 0 {
        limpiar_estado_paquete(SE_FRENO);
    }
    if (nucleo | paquete) & FRENANDO == 0 {
        return;
    }
    let cpu = percpu::indice();
    FRENADAS.0[cpu].fetch_add(1, Ordering::Relaxed);
    let ahora = crate::reloj::monotonico() as u64;
    let antes = DICHO_NS.load(Ordering::Relaxed);
    if (antes == 0 || ahora.saturating_sub(antes) >= ENTRE_AVISOS_NS)
        && DICHO_NS.compare_exchange(antes, ahora, Ordering::Relaxed, Ordering::Relaxed).is_ok()
    {
        crate::aviso!(
            "energía: el procesador se frena por calor (CPU {cpu}; estado del núcleo {nucleo:#x}, del paquete {paquete:#x})"
        );
    }
}

/// Veces que la CPU `cpu` se frenó por calor desde el arranque.
pub fn frenadas(cpu: usize) -> u64 {
    FRENADAS.de(cpu).map_or(0, |f| f.load(Ordering::Relaxed))
}

// ---------------------------------------------------------------------------
// Detener el reloj por ratos (`_TSS`)
// ---------------------------------------------------------------------------

struct Ciclos {
    control: DireccionGenerica,
    /// (porcentaje de rendimiento, valor de control), del mayor al menor.
    estados: Vec<(u32, u64)>,
}

static CICLOS: PorCpu<Una<Ciclos>> = PorCpu([const { Una::new() }; MAX_CPUS]);
static HAY_CICLOS: AtomicBool = AtomicBool::new(false);
/// Estado más rápido que deja el firmware en cada CPU (`_TPC`).
static LIMITE_CICLOS: PorCpu<AtomicU32> = PorCpu([const { AtomicU32::new(0) }; MAX_CPUS]);

fn preparar_ciclos() {
    for datos in percpu::todas() {
        let Some(e) = procesador::estrangulamiento(datos.uid_acpi()) else { continue };
        let sirve = match e.control.espacio {
            // El registro de hardware fijo es el de Intel.
            ESPACIO_FFH => &caracteristicas::caracteristicas().fabricante == b"GenuineIntel",
            ESPACIO_MEMORIA | ESPACIO_PUERTOS => e.control.leer().is_ok(),
            _ => false,
        };
        if !sirve {
            continue;
        }
        let mut estados: Vec<(u32, u64)> = e.estados.iter().map(|x| (x.porcentaje, x.control)).collect();
        estados.sort_by(|a, b| b.0.cmp(&a.0));
        LIMITE_CICLOS.0[datos.indice()].store(e.limite, Ordering::Relaxed);
        if CICLOS.0[datos.indice()].iniciar(Ciclos { control: e.control, estados }).is_ok() {
            HAY_CICLOS.store(true, Ordering::Release);
        }
    }
}

/// Deja esta CPU con el reloj andando `porcentaje` del tiempo o menos.
fn frenar_esta_cpu(porcentaje: usize) {
    let cpu = percpu::indice();
    let Some(c) = CICLOS.0[cpu].intentar_obtener() else { return };
    let ultimo = c.estados.len().saturating_sub(1);
    let pedido = c.estados.iter().position(|e| e.0 as usize <= porcentaje).unwrap_or(ultimo);
    let i = pedido.max(LIMITE_CICLOS.0[cpu].load(Ordering::Relaxed) as usize).min(ultimo);
    let Some(&(_, valor)) = c.estados.get(i) else { return };
    let resultado = if c.control.espacio == ESPACIO_FFH {
        match msr::leer_aqui(TERMICO_CONTROL) {
            Some(actual) => {
                let nuevo = actual & !CICLO_DE_TRABAJO | valor & CICLO_DE_TRABAJO;
                // SEGURIDAD: el firmware dio el valor en `_TSS` para este
                // registro; los demás bits se conservan.
                if unsafe { msr::escribir_aqui(TERMICO_CONTROL, nuevo) } { Ok(()) } else { Err(Error::Hardware) }
            }
            None => Err(Error::Hardware),
        }
    } else {
        c.control.escribir(valor)
    };
    if let Err(e) = resultado {
        crate::aviso!("energía: la CPU {cpu} no pudo frenar su reloj ({valor:#x}): {e:?}");
    }
}

/// El firmware cambió `_TPC`. Desde un hilo.
pub fn al_cambiar_limite() {
    if !HAY_CICLOS.load(Ordering::Acquire) {
        return;
    }
    for datos in percpu::todas() {
        if let Some(e) = procesador::estrangulamiento(datos.uid_acpi()) {
            LIMITE_CICLOS.0[datos.indice()].store(e.limite, Ordering::Relaxed);
        }
    }
    ipi::llamar_en_todas(frenar_esta_cpu, CICLOS_AHORA.load(Ordering::Relaxed) as usize, true);
}

/// Porcentaje de tiempo que el reloj anda ahora en todas las CPU.
static CICLOS_AHORA: AtomicU32 = AtomicU32::new(100);

// ---------------------------------------------------------------------------
// Zonas térmicas
// ---------------------------------------------------------------------------

/// Lo que sube o baja el freno en cada vuelta, en puntos.
const PASO: u32 = 10;
/// Hasta aquí el freno es de frecuencia; lo que pasa es de reloj detenido.
const FRENO_DE_FRECUENCIA: u32 = 80;
const FRENO_MAXIMO: u32 = 150;
/// Periodo de muestreo si el firmware no da uno, y el menor que se acepta.
const PERIODO_MS: u32 = 5000;
const PERIODO_MINIMO_MS: u32 = 500;

static AVISADO: AtomicBool = AtomicBool::new(false);
static RELEER: AtomicBool = AtomicBool::new(false);
static COLA: ColaEspera = ColaEspera::nueva();

struct Zona {
    datos: ZonaTermica,
    previa: Option<i32>,
    freno: u32,
    sobre_critica: u32,
}

/// El firmware avisó de una zona. `puntos`: cambiaron sus temperaturas límite.
pub fn al_notificar_zona(puntos: bool) {
    if puntos {
        RELEER.store(true, Ordering::Release);
    }
    AVISADO.store(true, Ordering::Release);
    COLA.despertar_todos();
}

fn leer_zonas() -> Vec<Zona> {
    procesador::zonas_termicas()
        .into_iter()
        .filter(|z| z.critica_mc.is_some() || z.pasiva_mc.is_some())
        .map(|datos| Zona { datos, previa: None, freno: 0, sobre_critica: 0 })
        .collect()
}

impl Zona {
    /// Mira la zona. Devuelve en cuántos ms hay que volver, si hay que volver.
    fn revisar(&mut self) -> Option<u32> {
        let Some(ahora) = procesador::temperatura_de_zona(&self.datos.ruta) else {
            // Sin lectura no se frena a ciegas; el procesador se cuida solo.
            self.freno = 0;
            return None;
        };
        if self.datos.critica_mc.is_some_and(|critica| ahora >= critica) {
            self.sobre_critica += 1;
            crate::error!(
                "energía: la zona {} está a {} °C, sobre su temperatura crítica",
                self.datos.ruta,
                ahora / 1000
            );
            if self.sobre_critica >= 2 {
                crate::error!("energía: se apaga la máquina por calor");
                let Err(e) = super::apagado::apagar();
                crate::error!("energía: no se pudo apagar: {e:?}");
            }
            return Some(1000);
        }
        self.sobre_critica = 0;
        let pasiva = self.datos.pasiva_mc?;
        let previa = self.previa.replace(ahora).unwrap_or(ahora);
        if ahora < pasiva && self.freno == 0 {
            return None;
        }
        // La fórmula pasiva de ACPI: cuánto cambia y cuánto falta para el límite.
        let (tc1, tc2) = match (self.datos.tc1.min(1000), self.datos.tc2.min(1000)) {
            // El firmware no dio la fórmula: manda la distancia al límite.
            (0, 0) => (0, 1),
            (a, b) => (i64::from(a), i64::from(b)),
        };
        let tendencia = tc1 * i64::from(ahora.saturating_sub(previa)) + tc2 * i64::from(ahora.saturating_sub(pasiva));
        if tendencia > 0 {
            if self.freno == 0 {
                crate::aviso!("energía: la zona {} está a {} °C; se frena el procesador", self.datos.ruta, ahora / 1000);
            }
            self.freno = (self.freno + PASO).min(FRENO_MAXIMO);
        } else if tendencia < 0 || ahora < pasiva {
            self.freno = self.freno.saturating_sub(PASO);
            if self.freno == 0 {
                crate::info!("energía: la zona {} bajó a {} °C; se suelta el freno", self.datos.ruta, ahora / 1000);
            }
        }
        let periodo = if self.datos.periodo_ms == 0 { PERIODO_MS } else { self.datos.periodo_ms };
        Some(periodo.max(PERIODO_MINIMO_MS))
    }
}

fn aplicar_freno(freno: u32) {
    let techo = 100 - freno.min(FRENO_DE_FRECUENCIA);
    let maneja = frecuencia::fijar_techo(techo as u8);
    // Sin control de frecuencia, todo el freno es de reloj detenido.
    let resto = if maneja { freno.saturating_sub(FRENO_DE_FRECUENCIA) } else { freno };
    let ciclos = 100 - resto.min(90);
    if HAY_CICLOS.load(Ordering::Acquire) && CICLOS_AHORA.swap(ciclos, Ordering::Relaxed) != ciclos {
        ipi::llamar_en_todas(frenar_esta_cpu, ciclos as usize, true);
    }
}

/// El hilo «calor».
fn hilo_de_zonas(_: usize) {
    let mut zonas = leer_zonas();
    if zonas.is_empty() {
        return;
    }
    for z in &zonas {
        crate::info!(
            "energía: zona térmica {}: crítica {:?}, pasiva {:?} (milésimas de °C)",
            z.datos.ruta,
            z.datos.critica_mc,
            z.datos.pasiva_mc
        );
    }
    if zonas.iter().any(|z| z.datos.pasiva_mc.is_some()) {
        preparar_ciclos();
    }
    let mut freno_puesto = 0;
    loop {
        if RELEER.swap(false, Ordering::AcqRel) {
            zonas = leer_zonas();
        }
        let vuelta = zonas.iter_mut().filter_map(Zona::revisar).min();
        let freno = zonas.iter().map(|z| z.freno).max().unwrap_or(0);
        if freno != freno_puesto {
            aplicar_freno(freno);
            freno_puesto = freno;
        }
        let plazo = match vuelta {
            Some(ms) => crate::reloj::monotonico().saturating_add(i64::from(ms) * 1_000_000),
            None => PLAZO_INFINITO,
        };
        let _ = COLA.esperar_mientras(|| !AVISADO.load(Ordering::Acquire), plazo, Interrumpible::No);
        AVISADO.store(false, Ordering::Release);
        // Un firmware que avisa sin parar no se lleva una CPU.
        dormir_ns(100_000_000);
    }
}
