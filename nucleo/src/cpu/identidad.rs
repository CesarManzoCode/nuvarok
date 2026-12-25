//! Quién es cada procesador: microarquitectura, tipo de núcleo, cachés, TLB y
//! lugar en la topología. Es información (para el registro y para
//! `llamadas::procesador`): ninguna decisión del núcleo depende del nombre.
//!
//! Lo escribe cada CPU de sí misma al ponerse en línea, porque en los
//! procesadores híbridos cambia de una a otra. Hojas de CPUID en I-061:
//! cachés en la 4 (Intel, Zhaoxin) y la 0x8000001D (AMD), o las 0x80000005 y
//! 0x80000006 en los AMD viejos; TLB en la 0x18, la 2 y esas mismas dos;
//! topología en la 0x1F, la 0xB y la 0x8000001E, o el reparto de bits del ID
//! del APIC en los anteriores.

use comun::llamadas::{CacheProcesador, InfoProcesador, TipoNucleo};

use super::caracteristicas::{Caracteristicas, caracteristicas};
use super::percpu::{self, MAX_CPUS, PorCpu};
use super::registros::{Cpuid, cpuid};
use crate::sinc::Una;

static IDENTIDADES: PorCpu<Una<InfoProcesador>> = PorCpu([const { Una::new() }; MAX_CPUS]);

/// Lo que se sabe de la CPU `indice`, si ya está en línea.
pub fn de(indice: usize) -> Option<&'static InfoProcesador> {
    IDENTIDADES.de(indice)?.intentar_obtener()
}

/// Guarda la identidad de esta CPU (una vez; al volver de S3 no cambia).
pub(super) fn anotar_esta_cpu() {
    IDENTIDADES.actual().obtener_o_iniciar(leer);
}

/// Familia 6 de Intel: (modelo, microarquitectura).
const INTEL_6: [(u32, &str); 76] = [
    (0x0F, "Merom (Core 2)"),
    (0x16, "Merom-L (Core 2)"),
    (0x17, "Penryn (Core 2)"),
    (0x1D, "Dunnington (Core 2)"),
    (0x1A, "Nehalem-EP"),
    (0x1E, "Nehalem"),
    (0x1F, "Nehalem"),
    (0x2E, "Nehalem-EX"),
    (0x25, "Westmere"),
    (0x2C, "Westmere-EP"),
    (0x2F, "Westmere-EX"),
    (0x2A, "Sandy Bridge"),
    (0x2D, "Sandy Bridge-E"),
    (0x3A, "Ivy Bridge"),
    (0x3E, "Ivy Bridge-E"),
    (0x3C, "Haswell"),
    (0x3F, "Haswell-E"),
    (0x45, "Haswell-U"),
    (0x46, "Haswell con eDRAM"),
    (0x3D, "Broadwell-U"),
    (0x47, "Broadwell con eDRAM"),
    (0x4F, "Broadwell-E"),
    (0x56, "Broadwell-DE"),
    (0x4E, "Skylake-U"),
    (0x5E, "Skylake"),
    (0x55, "Skylake-SP"),
    (0x8E, "Kaby Lake-U"),
    (0x9E, "Kaby Lake"),
    (0xA5, "Comet Lake"),
    (0xA6, "Comet Lake-U"),
    (0x66, "Cannon Lake"),
    (0x6A, "Ice Lake-SP"),
    (0x6C, "Ice Lake-D"),
    (0x7D, "Ice Lake"),
    (0x7E, "Ice Lake-U"),
    (0x9D, "Ice Lake NNPI"),
    (0xA7, "Rocket Lake"),
    (0x8C, "Tiger Lake-U"),
    (0x8D, "Tiger Lake-H"),
    (0x8F, "Sapphire Rapids"),
    (0xCF, "Emerald Rapids"),
    (0xAD, "Granite Rapids"),
    (0xAE, "Granite Rapids-D"),
    (0xD7, "Bartlett Lake"),
    (0x8A, "Lakefield"),
    (0x97, "Alder Lake"),
    (0x9A, "Alder Lake-P"),
    (0xB7, "Raptor Lake"),
    (0xBA, "Raptor Lake-P"),
    (0xBF, "Raptor Lake-S"),
    (0xAC, "Meteor Lake"),
    (0xAA, "Meteor Lake-L"),
    (0xC5, "Arrow Lake-H"),
    (0xC6, "Arrow Lake"),
    (0xB5, "Arrow Lake-U"),
    (0xBD, "Lunar Lake"),
    (0xCC, "Panther Lake"),
    (0xD5, "Wildcat Lake"),
    (0x1C, "Bonnell (Atom)"),
    (0x26, "Bonnell (Atom)"),
    (0x36, "Saltwell (Atom)"),
    (0x27, "Saltwell (Atom)"),
    (0x35, "Saltwell (Atom)"),
    (0x37, "Silvermont"),
    (0x4D, "Silvermont (servidor)"),
    (0x4C, "Airmont"),
    (0x5C, "Goldmont"),
    (0x5F, "Goldmont (servidor)"),
    (0x7A, "Goldmont Plus"),
    (0x86, "Tremont (servidor)"),
    (0x96, "Tremont"),
    (0x9C, "Tremont"),
    (0xBE, "Gracemont (Alder Lake-N)"),
    (0xAF, "Sierra Forest"),
    (0xB6, "Grand Ridge"),
    (0xDD, "Clearwater Forest"),
];

/// Nombre de la microarquitectura, o cómo nombrar lo que no está en la tabla.
pub fn microarquitectura(c: &Caracteristicas) -> &'static str {
    if c.es_intel() {
        return match (c.familia, c.modelo) {
            (6, 0x57) => "Knights Landing",
            (6, 0x85) => "Knights Mill",
            (6, modelo) => INTEL_6.iter().find(|f| f.0 == modelo).map_or("Intel sin nombre conocido", |f| f.1),
            (15, 0..=2) => "NetBurst",
            (15, 3 | 4) => "Prescott / Nocona (NetBurst)",
            (15, _) => "Cedar Mill / Presler (NetBurst)",
            (18, 0x01 | 0x03) => "Nova Lake",
            (19, 0x01) => "Diamond Rapids",
            _ => "Intel sin nombre conocido",
        };
    }
    if c.es_hygon() {
        return "Dhyana (Zen 1)";
    }
    if c.es_amd() {
        return match (c.familia, c.modelo) {
            (0x0F, _) => "K8",
            (0x10, _) => "K10",
            (0x11, _) => "K8 Griffin",
            (0x12, _) => "K10 Llano",
            (0x14, _) => "Bobcat",
            (0x15, 0x00..=0x01) => "Bulldozer",
            (0x15, 0x02..=0x1F) => "Piledriver",
            (0x15, 0x30..=0x3F) => "Steamroller",
            (0x15, _) => "Excavator",
            (0x16, 0x00..=0x0F) => "Jaguar",
            (0x16, _) => "Puma",
            (0x17, 0x00..=0x2F | 0x50..=0x5F) => "Zen 1",
            (0x17, _) => "Zen 2",
            (0x19, 0x10..=0x1F | 0x60..=0xAF) => "Zen 4",
            (0x19, _) => "Zen 3",
            (0x1A, 0x00..=0x2F | 0x40..=0x4F | 0x60..=0x7F | 0xD0..=0xD7) => "Zen 5",
            (0x1A, 0x50..=0x5F | 0x80..=0xAF | 0xC0..=0xCF | 0xD8..=0xEF) => "Zen 6",
            _ => "AMD sin nombre conocido",
        };
    }
    if c.es_zhaoxin() { "Zhaoxin o VIA" } else { "fabricante sin tabla" }
}

fn hoja(c: &Caracteristicas, numero: u32, sub: u32) -> Cpuid {
    let maxima = if numero >= 0x8000_0000 { c.hoja_extendida_maxima } else { c.hoja_maxima };
    if maxima >= numero { cpuid(numero, sub) } else { Default::default() }
}

/// Cachés por las hojas 4 u 0x8000001D, que tienen el mismo formato.
fn caches_por_subhojas(c: &Caracteristicas, numero: u32, info: &mut InfoProcesador) -> usize {
    let mut cuantas = 0;
    for sub in 0..16 {
        let r = hoja(c, numero, sub);
        let tipo = r.eax & 0x1F;
        if tipo == 0 || cuantas == info.caches.len() {
            break;
        }
        let vias = (r.ebx >> 22) + 1;
        let particiones = ((r.ebx >> 12) & 0x3FF) + 1;
        let linea = (r.ebx & 0xFFF) + 1;
        let conjuntos = u64::from(r.ecx) + 1;
        let bytes = u64::from(vias) * u64::from(particiones) * u64::from(linea) * conjuntos;
        info.caches[cuantas] = CacheProcesador {
            nivel: ((r.eax >> 5) & 7) as u8,
            tipo: tipo as u8,
            linea: linea as u16,
            vias: vias as u16,
            hilos: (((r.eax >> 14) & 0xFFF) + 1) as u16,
            kib: (bytes >> 10) as u32,
        };
        cuantas += 1;
    }
    cuantas
}

/// Vías según el código de 4 bits de la hoja 0x80000006.
const fn vias_amd(codigo: u32) -> u16 {
    match codigo {
        1 => 1,
        2 => 2,
        3 => 3,
        4 => 4,
        5 => 6,
        6 => 8,
        8 => 16,
        0xA => 32,
        0xB => 48,
        0xC => 64,
        0xD => 96,
        0xE => 128,
        // 0xF es asociativa entera.
        0xF => u16::MAX,
        _ => 0,
    }
}

/// Cachés de los AMD anteriores a la hoja 0x8000001D (y de VIA).
fn caches_heredadas(c: &Caracteristicas, info: &mut InfoProcesador) {
    let l1 = hoja(c, 0x8000_0005, 0);
    let l2 = hoja(c, 0x8000_0006, 0);
    let primera = |r: u32, tipo: u8| CacheProcesador {
        nivel: 1,
        tipo,
        linea: (r & 0xFF) as u16,
        vias: ((r >> 16) & 0xFF) as u16,
        hilos: 1,
        kib: r >> 24,
    };
    let filas = [
        primera(l1.ecx, 1),
        primera(l1.edx, 2),
        CacheProcesador {
            nivel: 2,
            tipo: 3,
            linea: (l2.ecx & 0xFF) as u16,
            vias: vias_amd((l2.ecx >> 12) & 0xF),
            hilos: 1,
            kib: l2.ecx >> 16,
        },
        CacheProcesador {
            nivel: 3,
            tipo: 3,
            linea: (l2.edx & 0xFF) as u16,
            vias: vias_amd((l2.edx >> 12) & 0xF),
            hilos: c.hilos_del_paquete.min(u32::from(u16::MAX)) as u16,
            // En unidades de 512 KiB.
            kib: (l2.edx >> 18) * 512,
        },
    ];
    for (destino, fila) in info.caches.iter_mut().zip(filas.into_iter().filter(|f| f.kib != 0)) {
        *destino = fila;
    }
}

/// TLB por la hoja 0x18 de Intel. Devuelve si la hoja existe.
fn tlb_por_hoja_18(c: &Caracteristicas, info: &mut InfoProcesador) -> bool {
    let primera = hoja(c, 0x18, 0);
    let mut hay = false;
    for sub in 0..=primera.eax.min(31) {
        let r = if sub == 0 { primera } else { hoja(c, 0x18, sub) };
        let tipo = r.edx & 0x1F;
        if tipo == 0 {
            continue;
        }
        hay = true;
        let entradas = (r.ebx >> 16).saturating_mul(r.ecx).min(u32::from(u16::MAX)) as u16;
        let nivel = (r.edx >> 5) & 7;
        let (de_4k, de_2m) = (r.ebx & 1 != 0, r.ebx & 2 != 0);
        // Tipos: 1 datos, 2 instrucciones, 3 las dos, 4 solo cargas, 5 solo escrituras.
        let sumar = |donde: &mut u16| *donde = (*donde).max(entradas);
        if nivel >= 2 {
            if de_4k {
                sumar(&mut info.tlb_segundo_nivel);
            }
        } else if tipo == 2 {
            if de_4k {
                sumar(&mut info.tlb_instrucciones);
            }
            if de_2m {
                sumar(&mut info.tlb_instrucciones_2m);
            }
        } else if tipo != 5 {
            if de_4k {
                sumar(&mut info.tlb_datos);
            }
            if de_2m {
                sumar(&mut info.tlb_datos_2m);
            }
        }
    }
    hay
}

/// Dónde va el número de entradas de un descriptor de la hoja 2.
#[derive(Clone, Copy)]
enum Destino {
    Instrucciones,
    Instrucciones2m,
    Datos,
    Datos2m,
    Segundo,
}

/// Descriptores de TLB de la hoja 2 (tabla de CPUID del manual de Intel).
const DESCRIPTORES: [(u8, Destino, u16); 42] = [
    (0x01, Destino::Instrucciones, 32),
    (0x02, Destino::Instrucciones2m, 2),
    (0x03, Destino::Datos, 64),
    (0x04, Destino::Datos2m, 8),
    (0x05, Destino::Datos2m, 32),
    (0x0B, Destino::Instrucciones2m, 4),
    (0x4F, Destino::Instrucciones, 32),
    (0x50, Destino::Instrucciones, 64),
    (0x51, Destino::Instrucciones, 128),
    (0x52, Destino::Instrucciones, 256),
    (0x55, Destino::Instrucciones2m, 7),
    (0x56, Destino::Datos2m, 16),
    (0x57, Destino::Datos, 16),
    (0x59, Destino::Datos, 16),
    (0x5A, Destino::Datos2m, 32),
    (0x5B, Destino::Datos, 64),
    (0x5C, Destino::Datos, 128),
    (0x5D, Destino::Datos, 256),
    (0x61, Destino::Instrucciones, 48),
    (0x63, Destino::Datos2m, 32),
    (0x64, Destino::Datos, 512),
    (0x6A, Destino::Datos, 64),
    (0x6B, Destino::Datos, 256),
    (0x6C, Destino::Datos2m, 128),
    (0x76, Destino::Instrucciones2m, 8),
    (0xA0, Destino::Datos, 32),
    (0xB0, Destino::Instrucciones, 128),
    (0xB1, Destino::Instrucciones2m, 8),
    (0xB2, Destino::Instrucciones, 64),
    (0xB3, Destino::Datos, 128),
    (0xB4, Destino::Datos, 256),
    (0xB5, Destino::Instrucciones, 64),
    (0xB6, Destino::Instrucciones, 128),
    (0xBA, Destino::Datos, 64),
    (0xC0, Destino::Datos, 8),
    (0xC1, Destino::Segundo, 1024),
    (0xC2, Destino::Datos2m, 16),
    (0xC3, Destino::Segundo, 1536),
    (0xC4, Destino::Datos2m, 32),
    (0xCA, Destino::Segundo, 512),
    // Datos en los dos tamaños (el mismo descriptor que 0x5B a 0x5D para 4 MiB).
    (0x5B, Destino::Datos2m, 64),
    (0x5C, Destino::Datos2m, 128),
];

fn tlb_por_hoja_2(c: &Caracteristicas, info: &mut InfoProcesador) {
    let r = hoja(c, 2, 0);
    for (n, registro) in [r.eax, r.ebx, r.ecx, r.edx].into_iter().enumerate() {
        // Bit 31: el registro no trae descriptores. El byte bajo de EAX no lo es.
        if registro & (1 << 31) != 0 {
            continue;
        }
        for (i, byte) in registro.to_le_bytes().into_iter().enumerate() {
            if n == 0 && i == 0 {
                continue;
            }
            for &(_, destino, entradas) in DESCRIPTORES.iter().filter(|d| d.0 == byte) {
                let donde = match destino {
                    Destino::Instrucciones => &mut info.tlb_instrucciones,
                    Destino::Instrucciones2m => &mut info.tlb_instrucciones_2m,
                    Destino::Datos => &mut info.tlb_datos,
                    Destino::Datos2m => &mut info.tlb_datos_2m,
                    Destino::Segundo => &mut info.tlb_segundo_nivel,
                };
                *donde = (*donde).max(entradas);
            }
        }
    }
}

/// TLB de AMD: hojas 0x80000005 (primer nivel) y 0x80000006 (segundo).
fn tlb_amd(c: &Caracteristicas, info: &mut InfoProcesador) {
    let primero = hoja(c, 0x8000_0005, 0);
    let segundo = hoja(c, 0x8000_0006, 0);
    info.tlb_instrucciones = (primero.ebx & 0xFF) as u16;
    info.tlb_datos = ((primero.ebx >> 16) & 0xFF) as u16;
    info.tlb_instrucciones_2m = (primero.eax & 0xFF) as u16;
    info.tlb_datos_2m = ((primero.eax >> 16) & 0xFF) as u16;
    info.tlb_segundo_nivel = ((segundo.ebx >> 16) & 0xFFF) as u16;
}

/// Bits necesarios para numerar `n` cosas.
const fn bits_para(n: u32) -> u32 {
    if n <= 1 { 0 } else { 32 - (n - 1).leading_zeros() }
}

/// Hilo, núcleo y paquete a partir del ID del APIC.
fn topologia(c: &Caracteristicas, info: &mut InfoProcesador) {
    let mut bits_hilo = 0;
    let mut bits_paquete = 0;
    for numero in [0x1F, 0xB] {
        // Cada nivel dice cuántos bits quitar para llegar al siguiente; el
        // último da el paquete.
        for sub in 0..8 {
            let r = hoja(c, numero, sub);
            let tipo = (r.ecx >> 8) & 0xFF;
            if tipo == 0 || r.ebx & 0xFFFF == 0 {
                break;
            }
            let quitar = r.eax & 0x1F;
            if tipo == 1 {
                bits_hilo = quitar;
            }
            bits_paquete = quitar;
            info.apic = r.edx;
        }
        if bits_paquete != 0 {
            break;
        }
    }
    if bits_paquete == 0 {
        info.apic = if c.topoext { hoja(c, 0x8000_001E, 0).eax } else { cpuid(1, 0).ebx >> 24 };
        bits_hilo = bits_para(u32::from(c.hilos_por_nucleo));
        bits_paquete = if c.sigue_a_amd() {
            if c.bits_id_apic != 0 { u32::from(c.bits_id_apic) } else { bits_para(c.hilos_del_paquete) }
        } else {
            // HTT dice cuántos IDs reserva el paquete.
            let h1 = cpuid(1, 0);
            if h1.edx & (1 << 28) != 0 { bits_para((h1.ebx >> 16) & 0xFF) } else { 0 }
        };
    }
    let mascara = |bits: u32| (1u32 << bits.min(31)) - 1;
    info.hilo = info.apic & mascara(bits_hilo);
    info.nucleo = (info.apic & mascara(bits_paquete)) >> bits_hilo.min(31);
    info.paquete = info.apic >> bits_paquete.min(31);
    // El complejo son los que comparten la última caché.
    let comparten = info.caches.iter().filter(|x| x.nivel >= 2).max_by_key(|x| x.nivel).map_or(1, |x| u32::from(x.hilos));
    info.complejo = info.apic >> bits_para(comparten).min(31);
    if c.topoext {
        info.nodo = hoja(c, 0x8000_001E, 0).ecx & 0xFF;
    }
}

fn leer() -> InfoProcesador {
    let c = caracteristicas();
    let mut info = InfoProcesador::VACIA;
    let version = cpuid(1, 0);
    info.firma = version.eax;
    info.familia = c.familia as u16;
    info.modelo = c.modelo as u8;
    info.paso = c.paso as u8;
    info.fabricante = c.fabricante;
    info.marca = c.marca;
    let nombre = microarquitectura(c).as_bytes();
    let largo = nombre.len().min(info.microarquitectura.len());
    info.microarquitectura[..largo].copy_from_slice(&nombre[..largo]);
    info.microcodigo = super::microcodigo::revision_actual();
    info.bits_fisicos = c.bits_fisicos;
    info.bits_virtuales = c.bits_virtuales;
    info.xcr0 = super::fpu::xcr0();
    // CPUID 0x1A: 0x20 = Atom (eficiente), 0x40 = Core (rendimiento).
    info.tipo_nucleo = match hoja(c, 0x1A, 0).eax >> 24 {
        0x20 if c.es_intel() => TipoNucleo::EFICIENTE,
        0x40 if c.es_intel() => TipoNucleo::RENDIMIENTO,
        _ => TipoNucleo::UNICO,
    };

    let por_subhojas = if c.sigue_a_amd() {
        if c.topoext { caches_por_subhojas(c, 0x8000_001D, &mut info) } else { 0 }
    } else {
        caches_por_subhojas(c, 4, &mut info)
    };
    if por_subhojas == 0 {
        caches_heredadas(c, &mut info);
    }
    if c.sigue_a_amd() {
        tlb_amd(c, &mut info);
    } else if !tlb_por_hoja_18(c, &mut info) {
        tlb_por_hoja_2(c, &mut info);
    }
    topologia(c, &mut info);
    info
}

/// Dice en el registro qué procesador es (en la CPU de arranque).
pub(super) fn informar() {
    let Some(i) = de(percpu::indice()) else { return };
    let c = caracteristicas();
    crate::info!(
        "cpu: {}, microcódigo {:#x}, direcciones de {} bits físicos y {} virtuales",
        microarquitectura(c),
        i.microcodigo,
        i.bits_fisicos,
        i.bits_virtuales
    );
    for cache in i.caches.iter().filter(|x| x.kib != 0) {
        crate::info!(
            "cpu: caché L{} de {}: {} KiB, línea de {} bytes, la comparten hasta {} hilos",
            cache.nivel,
            match cache.tipo {
                1 => "datos",
                2 => "instrucciones",
                _ => "todo",
            },
            cache.kib,
            cache.linea,
            cache.hilos
        );
    }
    crate::info!(
        "cpu: TLB de 4 KiB: {} de instrucciones, {} de datos, {} de segundo nivel; hilos por núcleo {}",
        i.tlb_instrucciones,
        i.tlb_datos,
        i.tlb_segundo_nivel,
        c.hilos_por_nucleo
    );
    // Lo que el procesador trae y el núcleo no enciende, para que se sepa.
    for (nombre, hay) in [
        ("SGX", c.sgx),
        ("LA57 (paginación de 5 niveles)", c.la57),
        ("LAM", c.lam),
        ("LASS", c.lass),
        ("interrupciones de usuario", c.interrupciones_usuario),
    ] {
        if hay {
            crate::info!("cpu: el procesador trae {}; el núcleo no lo enciende", nombre);
        }
    }
}
