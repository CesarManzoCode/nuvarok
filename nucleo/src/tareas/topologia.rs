//! Dónde está cada CPU lógica: núcleo, módulo, caché de último nivel, dado,
//! paquete y nodo de memoria; de qué tipo es su núcleo y cuánto rinde.
//!
//! [I-062](../../../docs/investigacion/externa/I-062.md), sección 4.
//!
//! # De dónde sale
//! Cada CPU lee **su propio** CPUID al preparar su cola: en un procesador
//! híbrido las hojas de caché y de tipo cambian de un núcleo a otro.
//! - Niveles: hoja 0x1F de Intel, 0x80000026 de AMD, 0xB, y si no hay ninguna,
//!   0x8000001E con 0x80000008 (AMD) o las hojas 1 y 4 (Intel). Cada nivel da
//!   cuántos bits del ID del APIC hay que quitar para llegar al siguiente.
//! - Caché de último nivel: la más honda de la hoja 4 (Intel) o 0x8000001D
//!   (AMD), por cuántos ID del APIC la comparten.
//! - Tipo de núcleo: hoja 0x1A (Intel híbrido) y 0x80000026 EBX (AMD).
//! - Nodo: la SRAT (`memoria::nodos`).
//!
//! # Capacidad y preferencia
//! La capacidad (0..=1024, 1024 = el núcleo que más rinde) la publica
//! `energia` solo en máquinas con núcleos desiguales; el orden de preferencia
//! (Turbo Boost Max 3.0) también. Mientras todas las CPU rindan igual y
//! compartan caché y nodo, `plana()` es cierto y el equilibrio no mira nada de
//! esto: cuesta una lectura.

use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::cpu::caracteristicas::{self, Caracteristicas};
use crate::cpu::percpu::{self, MAX_CPUS, PorCpu};
use crate::cpu::registros::cpuid;
use crate::sinc::{Candado, Una};

/// Capacidad del núcleo que más rinde.
pub const CAPACIDAD_MAXIMA: u32 = 1024;

/// Tipo de núcleo de un procesador híbrido.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tipo {
    /// Todos los núcleos son iguales, o el procesador no lo dice.
    Unico,
    Rendimiento,
    Eficiencia,
}

/// Lugar de una CPU lógica. Los identificadores son el ID del APIC sin los bits
/// de los niveles de adentro: dos CPU están juntas si el suyo es igual.
#[derive(Clone, Copy, Debug)]
pub struct Lugar {
    pub nucleo: u32,
    /// Grupo de núcleos con L2 común (módulo de Atom).
    pub modulo: u32,
    /// Caché de último nivel (CCX en AMD).
    pub cache: u32,
    /// Dado (CCD en AMD).
    pub dado: u32,
    pub paquete: u32,
    /// Índice del nodo de memoria (`memoria::nodos`).
    pub nodo: u32,
    pub tipo: Tipo,
    /// Modelo nativo del núcleo (hoja 0x1A EAX 23:0), 0 si no se sabe.
    pub modelo_nativo: u32,
}

static LUGARES: PorCpu<Una<Lugar>> = PorCpu([const { Una::new() }; MAX_CPUS]);
static CAPACIDADES: [AtomicU32; MAX_CPUS] = [const { AtomicU32::new(CAPACIDAD_MAXIMA) }; MAX_CPUS];
/// Orden de preferencia entre núcleos de igual capacidad (mayor = antes).
static PREFERENCIAS: [AtomicU32; MAX_CPUS] = [const { AtomicU32::new(0) }; MAX_CPUS];
/// La siguiente CPU del mismo núcleo físico, en círculo (ella misma si es la
/// única): para recorrer a los hermanos sin mirar a todas.
static SIGUIENTE_HERMANA: [AtomicU32; MAX_CPUS] = [const { AtomicU32::new(u32::MAX) }; MAX_CPUS];
/// Uno se registra a la vez.
static REGISTRO: Candado<()> = Candado::new(());
/// Todas las CPU son equivalentes. Solo pasa de cierto a falso.
static PLANA: AtomicBool = AtomicBool::new(true);
/// Hay núcleos de distinta capacidad.
static DESIGUAL: AtomicBool = AtomicBool::new(false);

/// Bits del ID del APIC que hay por debajo de cada nivel.
#[derive(Clone, Copy)]
struct Niveles {
    nucleo: u32,
    modulo: u32,
    dado: u32,
    paquete: u32,
}

/// Bits que hacen falta para numerar `n` cosas.
fn bits_para(n: u32) -> u32 {
    n.max(1).next_power_of_two().trailing_zeros()
}

/// `id >> bits`, con 0 si se quitan todos.
fn sin_bits(id: u32, bits: u32) -> u32 {
    id.checked_shr(bits).unwrap_or(0)
}

/// Niveles de una hoja con el formato de 0xB (0x1F, 0x80000026). `None` si la
/// hoja no describe nada.
fn niveles_de_hoja(hoja: u32) -> Option<Niveles> {
    /// Tipos de nivel que define la arquitectura (1 = hilos de un núcleo …
    /// 6 = grupo de dados) y, por eso, subhojas que se miran como mucho.
    const TIPOS: usize = 7;
    // Bits que numeran todo lo que hay dentro de un dominio de cada tipo: quitarlos
    // da el dominio que lo contiene (los hilos de un núcleo dan el núcleo).
    let mut bits_de = [None::<u32>; TIPOS];
    let mut paquete = 0;
    for sub in 0..TIPOS as u32 {
        let r = cpuid(hoja, sub);
        let tipo = ((r.ecx >> 8) & 0xFF) as usize;
        if tipo == 0 || r.ebx & 0xFFFF == 0 {
            break;
        }
        let mut bits = r.eax & 0x1F;
        // Hay firmware que declara dos hilos por núcleo con 0 bits.
        if sub == 0 && bits == 0 {
            bits = bits_para(r.ebx & 0xFFFF);
        }
        if let Some(celda) = bits_de.get_mut(tipo) {
            *celda = Some(bits);
        }
        paquete = paquete.max(bits);
    }
    if bits_de.iter().all(Option::is_none) {
        return None;
    }
    let nucleo = bits_de[1].unwrap_or(0);
    // El nivel de afuera de `tipo` es lo que queda al quitar el más hondo que
    // va por dentro de él.
    let dentro_de = |tipo: usize| bits_de[tipo].and_then(|_| bits_de[..tipo].iter().rev().find_map(|b| *b));
    let (modulo, dado) = if hoja == 0x8000_0026 {
        // En AMD el tipo 3 es el CCD y sus bits ya dan su identificador.
        (nucleo, bits_de[3].unwrap_or(paquete))
    } else {
        (dentro_de(3).unwrap_or(nucleo), dentro_de(5).or_else(|| dentro_de(4)).unwrap_or(paquete))
    };
    Some(Niveles { nucleo, modulo, dado, paquete })
}

/// Niveles sin hojas de topología extendida.
fn niveles_heredados(c: &Caracteristicas) -> Niveles {
    let logicos = if cpuid(1, 0).edx & (1 << 28) != 0 { (cpuid(1, 0).ebx >> 16) & 0xFF } else { 1 };
    let (nucleo, paquete) = if c.es_amd() {
        let nucleo = if c.topoext { bits_para(u32::from(c.hilos_por_nucleo)) } else { 0 };
        let paquete = if c.bits_id_apic != 0 { u32::from(c.bits_id_apic) } else { bits_para(c.hilos_del_paquete) };
        (nucleo, paquete)
    } else {
        let nucleos = if c.hoja_maxima >= 4 { (cpuid(4, 0).eax >> 26) + 1 } else { 1 };
        let paquete = bits_para(logicos).max(bits_para(nucleos));
        (paquete - bits_para(nucleos), paquete)
    };
    Niveles { nucleo, modulo: nucleo, dado: paquete, paquete }
}

fn niveles(c: &Caracteristicas) -> Niveles {
    let mut n = None;
    if c.es_amd() {
        if c.hoja_extendida_maxima >= 0x8000_0026 {
            n = niveles_de_hoja(0x8000_0026);
        } else if c.topoext {
            // 0x8000001E dice los hilos por núcleo sin rodeos.
            return niveles_heredados(c);
        }
    } else if c.hoja_maxima >= 0x1F {
        n = niveles_de_hoja(0x1F);
    }
    if n.is_none() && c.hoja_maxima >= 0xB {
        n = niveles_de_hoja(0xB);
    }
    n.unwrap_or_else(|| niveles_heredados(c))
}

/// Bits del ID del APIC que numeran las CPU que comparten la caché más honda.
fn bits_de_cache(c: &Caracteristicas) -> Option<u32> {
    /// Cachés que se miran como mucho.
    const MAX_CACHES: u32 = 16;
    let hoja = if c.es_amd() {
        if !c.topoext || c.hoja_extendida_maxima < 0x8000_001D {
            return None;
        }
        0x8000_001D
    } else {
        if c.hoja_maxima < 4 {
            return None;
        }
        4
    };
    let mut mejor: Option<(u32, u32)> = None;
    for sub in 0..MAX_CACHES {
        let r = cpuid(hoja, sub);
        if r.eax & 0x1F == 0 {
            break;
        }
        let nivel = (r.eax >> 5) & 0b111;
        let comparten = ((r.eax >> 14) & 0xFFF) + 1;
        if mejor.is_none_or(|(n, _)| nivel >= n) {
            mejor = Some((nivel, bits_para(comparten)));
        }
    }
    mejor.map(|(_, bits)| bits)
}

/// Tipo y modelo nativo del núcleo que ejecuta.
fn tipo_de_nucleo(c: &Caracteristicas) -> (Tipo, u32) {
    if c.es_amd() {
        if c.hoja_extendida_maxima >= 0x8000_0026 {
            let r = cpuid(0x8000_0026, 0);
            // EAX bit 30: el procesador tiene núcleos distintos; EBX 31:28: tipo.
            if r.eax & (1 << 30) != 0 {
                return match r.ebx >> 28 {
                    0 => (Tipo::Rendimiento, 0),
                    1 => (Tipo::Eficiencia, 0),
                    _ => (Tipo::Unico, 0),
                };
            }
        }
        return (Tipo::Unico, 0);
    }
    let hibrido = c.hoja_maxima >= 0x1A && cpuid(7, 0).edx & (1 << 15) != 0;
    if !hibrido {
        return (Tipo::Unico, 0);
    }
    let r = cpuid(0x1A, 0).eax;
    let tipo = match r >> 24 {
        0x40 => Tipo::Rendimiento,
        0x20 => Tipo::Eficiencia,
        _ => Tipo::Unico,
    };
    (tipo, r & 0x00FF_FFFF)
}

/// Lee el lugar de la CPU que ejecuta y lo publica. La llama cada CPU una vez,
/// al preparar su cola; las siguientes devuelven lo mismo.
pub(super) fn registrar_esta_cpu() -> Lugar {
    let indice = percpu::indice();
    let una = &LUGARES.0[indice];
    if let Some(l) = una.intentar_obtener() {
        return *l;
    }
    let c = caracteristicas::caracteristicas();
    let id = percpu::actual().id_apic();
    let n = niveles(c);
    let (tipo, modelo_nativo) = tipo_de_nucleo(c);
    let lugar = Lugar {
        nucleo: sin_bits(id, n.nucleo),
        modulo: sin_bits(id, n.modulo),
        cache: sin_bits(id, bits_de_cache(c).unwrap_or(n.dado)),
        dado: sin_bits(id, n.dado),
        paquete: sin_bits(id, n.paquete),
        nodo: crate::memoria::nodos::de_apic(id) as u32,
        tipo,
        modelo_nativo,
    };
    let _registro = REGISTRO.lock();
    let hermana = (0..MAX_CPUS).find(|&cpu| de(cpu).is_some_and(|l| l.nucleo == lugar.nucleo));
    let _ = una.iniciar(lugar);
    // Primero apunta la nueva y después se entra al círculo.
    let sigue = hermana.map_or(indice as u32, |h| SIGUIENTE_HERMANA[h].load(Ordering::Relaxed));
    SIGUIENTE_HERMANA[indice].store(sigue, Ordering::Release);
    if let Some(h) = hermana {
        SIGUIENTE_HERMANA[h].store(indice as u32, Ordering::Release);
    }
    let distinta = (0..MAX_CPUS)
        .filter_map(de)
        .any(|o| o.cache != lugar.cache || o.nodo != lugar.nodo || o.paquete != lugar.paquete || o.tipo != lugar.tipo);
    if distinta {
        PLANA.store(false, Ordering::Release);
    }
    lugar
}

/// Lugar de la CPU `cpu`, si ya se registró.
pub fn de(cpu: usize) -> Option<&'static Lugar> {
    LUGARES.de(cpu)?.intentar_obtener()
}

/// Las CPU del mismo núcleo físico que `cpu`, empezando por ella.
pub fn hermanas(cpu: usize) -> impl Iterator<Item = usize> {
    let mut actual = cpu;
    let mut sigue = true;
    core::iter::from_fn(move || {
        if !sigue {
            return None;
        }
        let esta = actual;
        actual = SIGUIENTE_HERMANA.get(esta).map_or(cpu, |s| s.load(Ordering::Acquire) as usize);
        // `u32::MAX`: todavía sin registrar.
        sigue = actual != cpu && actual < MAX_CPUS;
        Some(esta)
    })
}

/// Todas las CPU comparten caché y nodo y rinden igual.
#[inline]
pub fn plana() -> bool {
    PLANA.load(Ordering::Relaxed)
}

/// Hay núcleos que rinden distinto.
#[inline]
pub fn desigual() -> bool {
    DESIGUAL.load(Ordering::Relaxed)
}

/// Capacidad de la CPU `cpu` (1..=1024).
#[inline]
pub fn capacidad(cpu: usize) -> u32 {
    CAPACIDADES.get(cpu).map_or(CAPACIDAD_MAXIMA, |c| c.load(Ordering::Relaxed))
}

/// Orden de preferencia de la CPU `cpu` (mayor = antes).
#[inline]
pub fn preferencia(cpu: usize) -> u32 {
    PREFERENCIAS.get(cpu).map_or(0, |p| p.load(Ordering::Relaxed))
}

/// Publica cuánto rinde una CPU respecto de la que más rinde. Se puede llamar
/// desde una interrupción (la tabla del procesador cambia con la temperatura).
pub fn fijar_capacidad(cpu: usize, capacidad: u32) {
    let Some(celda) = CAPACIDADES.get(cpu) else { return };
    // Nunca 0: un núcleo que el procesador desaconseja sigue pudiendo correr.
    let capacidad = capacidad.clamp(1, CAPACIDAD_MAXIMA);
    celda.store(capacidad, Ordering::Relaxed);
    if capacidad != CAPACIDAD_MAXIMA {
        DESIGUAL.store(true, Ordering::Release);
        PLANA.store(false, Ordering::Release);
    }
}

/// Publica el orden de preferencia de una CPU entre las de su capacidad.
pub fn fijar_preferencia(cpu: usize, valor: u32) {
    let Some(celda) = PREFERENCIAS.get(cpu) else { return };
    celda.store(valor, Ordering::Relaxed);
    if valor != 0 {
        PLANA.store(false, Ordering::Release);
    }
}

/// Qué tan lejos están dos CPU: 0 el mismo núcleo, 1 el mismo módulo, 2 la
/// misma caché de último nivel, 3 el mismo nodo, 4 el mismo paquete, 5 otro.
pub fn lejania(a: usize, b: usize) -> u32 {
    let (Some(a), Some(b)) = (de(a), de(b)) else { return 0 };
    if a.nucleo == b.nucleo {
        0
    } else if a.modulo == b.modulo {
        1
    } else if a.cache == b.cache {
        2
    } else if a.nodo == b.nodo && a.paquete == b.paquete {
        3
    } else if a.paquete == b.paquete {
        4
    } else {
        5
    }
}

/// Cuántos paquetes hay entre las CPU registradas.
pub fn paquetes() -> usize {
    let primera = |cpu: usize, l: &Lugar| (0..cpu).filter_map(de).all(|o| o.paquete != l.paquete);
    (0..MAX_CPUS).filter_map(|cpu| de(cpu).map(|l| (cpu, l))).filter(|&(cpu, l)| primera(cpu, l)).count()
}
