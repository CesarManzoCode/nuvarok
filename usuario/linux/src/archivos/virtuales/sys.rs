//! `/sys`: procesadores, nodo de memoria, los aparatos de la personalidad
//! (`aparatos`), los de la máquina (`vivos`) y las carpetas que los programas
//! esperan aunque estén vacías.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

use super::{aparatos, vivos};
use super::maquina::{self, Cache};
use super::motor::{Arbol, NodoV, magia};

/// `0-3,8` a partir de números en orden.
pub fn lista(cpus: &[usize]) -> String {
    let mut s = String::new();
    let mut i = 0;
    while let Some(&desde) = cpus.get(i) {
        let mut hasta = desde;
        while cpus.get(i + 1) == Some(&(hasta + 1)) {
            hasta += 1;
            i += 1;
        }
        if !s.is_empty() {
            s.push(',');
        }
        let _ = if hasta == desde { write!(s, "{desde}") } else { write!(s, "{desde}-{hasta}") };
        i += 1;
    }
    s
}

/// Máscara en hexadecimal, en palabras de 32 bits separadas por comas.
pub fn mascara(cpus: &[usize], total: usize) -> String {
    let mut palabras = alloc::vec![0u32; total.div_ceil(32).max(1)];
    for &c in cpus {
        if let Some(p) = palabras.get_mut(c / 32) {
            *p |= 1 << (c % 32);
        }
    }
    let cifras = total.saturating_sub((palabras.len() - 1) * 32).div_ceil(4).max(1);
    let mut s = String::new();
    for (i, p) in palabras.iter().rev().enumerate() {
        let _ = if i == 0 { write!(s, "{p:0cifras$x}") } else { write!(s, ",{p:08x}") };
    }
    s
}

pub fn fijo(a: &mut Arbol, ruta: &str, texto: impl core::fmt::Display) {
    a.poner(ruta, NodoV::fijo(0o444, format!("{texto}\n")));
}

fn procesadores(a: &mut Arbol) {
    let n = maquina::cpus();
    let apics: Vec<u32> = (0..n).map(maquina::apic).collect();
    let (smt, paquete) = maquina::desplazamientos();
    let todos: Vec<usize> = (0..n).collect();
    let base = "devices/system/cpu";
    for que in ["online", "possible", "present"] {
        fijo(a, &format!("{base}/{que}"), lista(&todos));
    }
    fijo(a, &format!("{base}/offline"), "");
    fijo(a, &format!("{base}/kernel_max"), 1023);
    let hermanos = |cpu: usize, bits: u32| -> Vec<usize> {
        let mio = apics.get(cpu).copied().unwrap_or(0) >> bits;
        (0..n).filter(|&c| apics.get(c).is_some_and(|a| a >> bits == mio)).collect()
    };
    let minima = maquina::o_cero("energia/frecuencia_minima_mhz");
    let maxima = maquina::o_cero("energia/frecuencia_maxima_mhz");
    let caches: Vec<Cache> = maquina::caches();
    for (cpu, &apic) in apics.iter().enumerate() {
        let c = format!("{base}/cpu{cpu}");
        fijo(a, &format!("{c}/online"), 1);
        aparatos::de_bus(a, &c, "cpu", &format!("cpu{cpu}"));
        let t = format!("{c}/topology");
        fijo(a, &format!("{t}/core_id"), (apic & ((1u32 << paquete) - 1)) >> smt);
        fijo(a, &format!("{t}/physical_package_id"), apic >> paquete);
        fijo(a, &format!("{t}/die_id"), 0);
        fijo(a, &format!("{t}/cluster_id"), 65535);
        for (nombres, bits) in [(["core_cpus", "thread_siblings"], smt), (["package_cpus", "core_siblings"], paquete)] {
            let grupo = hermanos(cpu, bits);
            for nombre in nombres {
                fijo(a, &format!("{t}/{nombre}"), mascara(&grupo, n));
                fijo(a, &format!("{t}/{nombre}_list"), lista(&grupo));
            }
        }
        for (i, k) in caches.iter().enumerate() {
            let d = format!("{c}/cache/index{i}");
            let grupo = hermanos(cpu, k.desplazamiento);
            fijo(a, &format!("{d}/level"), k.nivel);
            fijo(a, &format!("{d}/type"), k.tipo);
            fijo(a, &format!("{d}/size"), format!("{}K", k.bytes() / 1024));
            fijo(a, &format!("{d}/coherency_line_size"), k.linea);
            fijo(a, &format!("{d}/ways_of_associativity"), k.vias);
            fijo(a, &format!("{d}/number_of_sets"), k.juegos);
            fijo(a, &format!("{d}/physical_line_partition"), k.particiones);
            fijo(a, &format!("{d}/id"), apic >> k.desplazamiento);
            fijo(a, &format!("{d}/shared_cpu_list"), lista(&grupo));
            fijo(a, &format!("{d}/shared_cpu_map"), mascara(&grupo, n));
        }
        if maxima != 0 {
            let f = format!("{c}/cpufreq");
            for (nombre, mhz) in
                [("cpuinfo_min_freq", minima), ("cpuinfo_max_freq", maxima), ("scaling_min_freq", minima), ("scaling_max_freq", maxima)]
            {
                fijo(a, &format!("{f}/{nombre}"), mhz * 1000);
            }
            for nombre in ["cpuinfo_cur_freq", "scaling_cur_freq"] {
                a.poner(
                    &format!("{f}/{nombre}"),
                    NodoV::texto(0o444, move |_| {
                        let mhz = maquina::natural(&format!("cpu/{cpu}/frecuencia_mhz"))?;
                        Ok(format!("{}\n", mhz * 1000).into_bytes())
                    }),
                );
            }
            fijo(a, &format!("{f}/affected_cpus"), cpu);
            fijo(a, &format!("{f}/related_cpus"), cpu);
        }
    }
    let nodos = "devices/system/node";
    for que in ["online", "possible", "has_cpu", "has_memory", "has_normal_memory"] {
        fijo(a, &format!("{nodos}/{que}"), 0);
    }
    let nodo = format!("{nodos}/node0");
    aparatos::de_bus(a, &nodo, "node", "node0");
    fijo(a, &format!("{nodo}/cpulist"), lista(&todos));
    fijo(a, &format!("{nodo}/cpumap"), mascara(&todos, n));
    fijo(a, &format!("{nodo}/distance"), 10);
    a.poner(
        &format!("{nodo}/meminfo"),
        NodoV::texto(0o444, |_| {
            let total = maquina::natural("memoria/total")? / 1024;
            let libre = maquina::natural("memoria/libre")? / 1024;
            Ok(format!("Node 0 MemTotal: {total} kB\nNode 0 MemFree: {libre} kB\nNode 0 MemUsed: {} kB\n", total.saturating_sub(libre))
                .into_bytes())
        }),
    );
    for cpu in 0..n {
        a.poner(&format!("{nodo}/cpu{cpu}"), NodoV::enlace(format!("../../cpu/cpu{cpu}")));
    }
}

fn cgroup(c: &mut Arbol) {
    for (nombre, texto) in [
        ("cgroup.controllers", ""),
        ("cgroup.subtree_control", ""),
        ("cgroup.type", "domain\n"),
        ("cgroup.max.depth", "max\n"),
        ("cgroup.max.descendants", "max\n"),
        ("cgroup.stat", "nr_descendants 0\nnr_dying_descendants 0\n"),
    ] {
        c.poner(nombre, NodoV::fijo(0o444, texto));
    }
    c.poner(
        "cgroup.procs",
        NodoV::texto(0o444, |h| {
            let mut s = String::new();
            for n in crate::proceso::TABLA.todos().iter().map(|p| h.visto(p.pid)).filter(|n| *n != 0) {
                let _ = writeln!(s, "{n}");
            }
            Ok(s.into_bytes())
        }),
    );
}

/// La raíz de un `cgroup2` montado aparte.
pub fn raiz_cgroup() -> NodoV {
    let mut a = Arbol::default();
    cgroup(&mut a);
    NodoV::carpeta(a.entradas(), 0o555).en_volumen(magia::CGROUP2)
}

/// Si el reloj que usa el sistema es el TSC. Solo se sabe cuando la página de
/// tiempo lo da por bueno: si no, puede ser el TSC, el HPET u otro.
fn reloj_tsc() -> bool {
    // SEGURIDAD: el núcleo escribe el campo; se lee de una vez.
    biblioteca::tiempo::pagina().is_some_and(|p| unsafe { core::ptr::read_volatile(&raw const p.tsc_confiable) } != 0)
}

pub fn raiz() -> NodoV {
    let mut a = Arbol::default();
    procesadores(&mut a);
    if reloj_tsc() {
        let reloj = "devices/system/clocksource/clocksource0";
        for nombre in ["current_clocksource", "available_clocksource"] {
            fijo(&mut a, &format!("{reloj}/{nombre}"), "tsc");
        }
    }
    for vacia in [
        "bus", "dev/char", "devices/virtual", "firmware", "module", "class/power_supply", "class/thermal", "class/input",
        "class/sound", "class/tty",
    ] {
        a.rama(vacia);
    }
    aparatos::poner(&mut a);
    let gigantes = "kernel/mm/transparent_hugepage";
    fijo(&mut a, &format!("{gigantes}/enabled"), "always madvise [never]");
    fijo(&mut a, &format!("{gigantes}/defrag"), "always defer defer+madvise madvise [never]");
    fijo(&mut a, &format!("{gigantes}/hpage_pmd_size"), 2 << 20);
    fijo(&mut a, &format!("{gigantes}/use_zero_page"), 0);
    // Desde aquí no se suspende: la lista de estados va vacía.
    fijo(&mut a, "power/state", "");
    let grupos = a.rama("fs/cgroup");
    grupos.fijar_volumen(magia::CGROUP2);
    cgroup(grupos);
    vivos::mezclar(a).en_volumen(magia::SYS)
}
