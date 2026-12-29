//! Lo que se sabe de la máquina: las estadísticas del núcleo, CPUID y los
//! textos de `/proc` que salen de ellos.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::arch::x86_64::__cpuid_count;
use core::fmt::Write;
use core::sync::atomic::{AtomicBool, Ordering};

use biblioteca as nv;
use nv::sinc::Una;
use nv::tiempo::{self, Instante};

use crate::errno::{Errno, Res};

/// Nanosegundos por tic de `/proc` (`USER_HZ` = 100).
pub const TIC: u64 = 10_000_000;

static ESTADISTICAS: Una<nv::Recurso> = Una::new();
static AVISADO: AtomicBool = AtomicBool::new(false);

/// Toma del mensaje inicial el recurso `Estadisticas` (`papel::RECURSO`,
/// nombre `estadisticas`). Lo llama `servicio` al arrancar.
pub fn tomar_recursos(inicio: &mut nv::Inicio) {
    if let Some(m) = inicio.tomar_papel(nv::interfaz::papel::RECURSO, Some("estadisticas")) {
        // Una segunda llamada no cambia el que ya está.
        let _ = ESTADISTICAS.iniciar(nv::Recurso::desde_manija(m.manija));
    }
}

fn recurso() -> Res<&'static nv::Recurso> {
    ESTADISTICAS.obtener().ok_or_else(|| {
        if !AVISADO.swap(true, Ordering::Relaxed) {
            nv::eprintln!("linux: el mensaje inicial no trae el recurso «estadisticas»: /proc no puede decir nada de la máquina");
        }
        Errno::EIO
    })
}

/// Un número del árbol de estadísticas.
pub fn natural(ruta: &str) -> Res<u64> {
    recurso()?.estadisticas_leer_natural(ruta).map_err(|e| {
        if e == nv::Error::NoEncontrado {
            Errno::ENOENT
        } else {
            nv::eprintln!("linux: no se pudo leer la estadística «{}»: {} ({:?})", ruta, e.nombre(), e);
            Errno::EIO
        }
    })
}

/// Lo mismo, 0 si el núcleo no lo tiene.
pub fn o_cero(ruta: &str) -> u64 {
    natural(ruta).unwrap_or(0)
}

/// El valor de un nodo de las estadísticas, del tipo que sea.
pub fn valor(ruta: &str) -> Option<nv::estadisticas::Valor> {
    ESTADISTICAS.obtener()?.estadisticas_leer(ruta).ok()
}

/// Los nombres de lo que cuelga de un nodo.
pub fn hijos(ruta: &str) -> Vec<String> {
    let lista = recurso().ok().and_then(|r| r.estadisticas_listar(ruta).ok());
    lista.unwrap_or_default().into_iter().map(|h| h.nombre).collect()
}

/// Si el procesador es de AMD (o de Hygon, que mide igual).
pub fn es_amd() -> bool {
    // «Auth» y «Hygo», el principio de su marca en CPUID.
    matches!(cpuid(0, 0).ebx, 0x6874_7541 | 0x6f67_7948)
}

/// Temperatura en milésimas de grado, si el núcleo ya leyó alguna.
pub fn temperatura() -> Option<i64> {
    ESTADISTICAS.obtener()?.estadisticas_leer("energia/temperatura_mc").ok()?.como_entero()
}

/// Los aparatos que el núcleo enumera, con sus interrupciones.
pub fn interrupciones_de_aparatos() -> Res<Vec<(String, u64)>> {
    let lista = recurso()?.estadisticas_listar("aparatos").map_err(|_| Errno::EIO)?;
    Ok(lista
        .into_iter()
        .filter_map(|h| {
            let n = o_cero(&format!("aparatos/{}/interrupciones", h.nombre));
            (n != 0).then_some((h.nombre, n))
        })
        .collect())
}

pub fn cpuid(hoja: u32, sub: u32) -> core::arch::x86_64::CpuidResult {
    __cpuid_count(hoja, sub)
}

/// Procesadores lógicos.
pub fn cpus() -> usize {
    let n = natural("sistema/cpus").unwrap_or_else(|_| u64::from(cpuid(1, 0).ebx >> 16 & 0xff));
    n.clamp(1, 1024) as usize
}

pub fn apic(cpu: usize) -> u32 {
    natural(&format!("cpu/{cpu}/apic")).map_or(cpu as u32, |a| a as u32)
}

/// Bits del APIC que ocupan los hilos de un núcleo y los de un paquete.
pub fn desplazamientos() -> (u32, u32) {
    let maximo = cpuid(0, 0).eax;
    if maximo >= 0xb {
        let hilos = cpuid(0xb, 0);
        if hilos.ebx != 0 {
            return (hilos.eax & 31, cpuid(0xb, 1).eax & 31);
        }
    }
    let n = (cpuid(1, 0).ebx >> 16 & 0xff).max(1);
    (0, n.next_power_of_two().trailing_zeros())
}

/// Una caché de las que describe CPUID.
pub struct Cache {
    pub nivel: u32,
    pub tipo: &'static str,
    /// Procesadores lógicos que la comparten, como potencia de dos en el APIC.
    pub desplazamiento: u32,
    pub linea: u32,
    pub vias: u32,
    pub juegos: u32,
    pub particiones: u32,
}

impl Cache {
    pub fn bytes(&self) -> u64 {
        u64::from(self.linea) * u64::from(self.vias) * u64::from(self.juegos) * u64::from(self.particiones)
    }
}

pub fn caches() -> Vec<Cache> {
    let amd = cpuid(0x8000_0000, 0).eax >= 0x8000_001d && cpuid(0x8000_0001, 0).ecx & 1 << 22 != 0;
    let hoja = if amd { 0x8000_001d } else { 4 };
    let mut v = Vec::new();
    if !amd && cpuid(0, 0).eax < 4 {
        return v;
    }
    for sub in 0..16 {
        let r = cpuid(hoja, sub);
        let tipo = match r.eax & 31 {
            1 => "Data",
            2 => "Instruction",
            3 => "Unified",
            _ => break,
        };
        let comparten = (r.eax >> 14 & 0xfff) + 1;
        v.push(Cache {
            nivel: r.eax >> 5 & 7,
            tipo,
            desplazamiento: comparten.next_power_of_two().trailing_zeros(),
            linea: (r.ebx & 0xfff) + 1,
            particiones: (r.ebx >> 12 & 0x3ff) + 1,
            vias: (r.ebx >> 22 & 0x3ff) + 1,
            juegos: r.ecx.saturating_add(1),
        });
    }
    v
}

/// `(bit, nombre)` de cada bandera, con los nombres de `/proc/cpuinfo`.
type Banderas = &'static [(u32, &'static str)];

const UNO_EDX: Banderas = &[
    (0, "fpu"), (1, "vme"), (2, "de"), (3, "pse"), (4, "tsc"), (5, "msr"), (6, "pae"), (7, "mce"), (8, "cx8"),
    (9, "apic"), (11, "sep"), (12, "mtrr"), (13, "pge"), (14, "mca"), (15, "cmov"), (16, "pat"), (17, "pse36"),
    (19, "clflush"), (23, "mmx"), (24, "fxsr"), (25, "sse"), (26, "sse2"), (28, "ht"),
];
const EXT_EDX: Banderas = &[
    (11, "syscall"), (20, "nx"), (22, "mmxext"), (25, "fxsr_opt"), (26, "pdpe1gb"), (27, "rdtscp"), (29, "lm"),
];
const UNO_ECX: Banderas = &[
    (0, "pni"), (1, "pclmulqdq"), (3, "monitor"), (9, "ssse3"), (12, "fma"), (13, "cx16"), (17, "pcid"),
    (19, "sse4_1"), (20, "sse4_2"), (21, "x2apic"), (22, "movbe"), (23, "popcnt"), (24, "tsc_deadline_timer"),
    (25, "aes"), (26, "xsave"), (28, "avx"), (29, "f16c"), (30, "rdrand"), (31, "hypervisor"),
];
const EXT_ECX: Banderas = &[
    (0, "lahf_lm"), (1, "cmp_legacy"), (2, "svm"), (5, "abm"), (6, "sse4a"), (7, "misalignsse"),
    (8, "3dnowprefetch"), (11, "xop"), (16, "fma4"), (22, "topoext"), (29, "mwaitx"),
];
const SIETE_EBX: Banderas = &[
    (0, "fsgsbase"), (3, "bmi1"), (5, "avx2"), (7, "smep"), (8, "bmi2"), (9, "erms"), (10, "invpcid"),
    (16, "avx512f"), (17, "avx512dq"), (18, "rdseed"), (19, "adx"), (20, "smap"), (21, "avx512ifma"),
    (23, "clflushopt"), (24, "clwb"), (28, "avx512cd"), (29, "sha_ni"), (30, "avx512bw"), (31, "avx512vl"),
];
const SIETE_ECX: Banderas = &[
    (1, "avx512vbmi"), (2, "umip"), (3, "pku"), (4, "ospke"), (5, "waitpkg"), (6, "avx512_vbmi2"), (8, "gfni"),
    (9, "vaes"), (10, "vpclmulqdq"), (11, "avx512_vnni"), (12, "avx512_bitalg"), (14, "avx512_vpopcntdq"),
    (22, "rdpid"), (25, "cldemote"), (27, "movdiri"), (28, "movdir64b"),
];
const SIETE_EDX: Banderas = &[
    (4, "fsrm"), (8, "avx512_vp2intersect"), (10, "md_clear"), (14, "serialize"), (22, "amx_bf16"),
    (24, "amx_tile"), (25, "amx_int8"), (26, "ibrs"), (27, "stibp"), (29, "arch_capabilities"), (31, "ssbd"),
];
const XSAVE_EAX: Banderas = &[(0, "xsaveopt"), (1, "xsavec"), (2, "xgetbv1"), (3, "xsaves")];

fn banderas() -> String {
    let maximo = cpuid(0, 0).eax;
    let extendido = cpuid(0x8000_0000, 0).eax;
    let mut s = String::new();
    let mut agregar = |valor: u32, lista: Banderas| {
        for (bit, nombre) in lista {
            if valor & 1 << bit != 0 {
                s.push_str(nombre);
                s.push(' ');
            }
        }
    };
    let uno = cpuid(1, 0);
    agregar(uno.edx, UNO_EDX);
    if extendido >= 0x8000_0001 {
        agregar(cpuid(0x8000_0001, 0).edx, EXT_EDX);
    }
    if extendido >= 0x8000_0007 && cpuid(0x8000_0007, 0).edx & 1 << 8 != 0 {
        agregar(3, &[(0, "constant_tsc"), (1, "nonstop_tsc")]);
    }
    // `rep` rápido y los `nop` largos: toda CPU de 64 bits.
    agregar(3, &[(0, "rep_good"), (1, "nopl")]);
    agregar(uno.ecx, UNO_ECX);
    if extendido >= 0x8000_0001 {
        agregar(cpuid(0x8000_0001, 0).ecx, EXT_ECX);
    }
    if maximo >= 7 {
        let r = cpuid(7, 0);
        agregar(r.ebx, SIETE_EBX);
        agregar(r.ecx, SIETE_ECX);
        agregar(r.edx, SIETE_EDX);
    }
    if maximo >= 0xd {
        agregar(cpuid(0xd, 1).eax, XSAVE_EAX);
    }
    s.pop();
    s
}

fn texto_cpuid(hojas: &[(u32, [u8; 4])], regs: &mut Vec<u8>) {
    for (hoja, orden) in hojas {
        let r = cpuid(*hoja, 0);
        let cuatro = [r.eax, r.ebx, r.ecx, r.edx];
        for i in orden {
            regs.extend_from_slice(&cuatro[usize::from(*i) & 3].to_le_bytes());
        }
    }
}

pub fn cpuinfo() -> Res<Vec<u8>> {
    let mut fabricante = Vec::new();
    let r = cpuid(0, 0);
    for v in [r.ebx, r.edx, r.ecx] {
        fabricante.extend_from_slice(&v.to_le_bytes());
    }
    let mut modelo = Vec::new();
    if cpuid(0x8000_0000, 0).eax >= 0x8000_0004 {
        let orden = [0, 1, 2, 3];
        texto_cpuid(&[(0x8000_0002, orden), (0x8000_0003, orden), (0x8000_0004, orden)], &mut modelo);
    }
    modelo.truncate(modelo.iter().position(|b| *b == 0).unwrap_or(modelo.len()));
    let fabricante = String::from_utf8_lossy(&fabricante);
    let modelo = String::from_utf8_lossy(&modelo);
    let modelo = modelo.trim();
    let uno = cpuid(1, 0);
    let familia_base = uno.eax >> 8 & 0xf;
    let familia = familia_base + if familia_base == 0xf { uno.eax >> 20 & 0xff } else { 0 };
    let mut numero = uno.eax >> 4 & 0xf;
    if familia_base == 6 || familia_base == 0xf {
        numero |= (uno.eax >> 16 & 0xf) << 4;
    }
    let paso = uno.eax & 0xf;
    let banderas = banderas();
    let (smt, paquete) = desplazamientos();
    let n = cpus();
    let apics: Vec<u32> = (0..n).map(apic).collect();
    let cache = caches().iter().map(Cache::bytes).max().unwrap_or(0) / 1024;
    let bogomips = tiempo::frecuencia_tsc_hz() / 500_000;
    let direcciones = if cpuid(0x8000_0000, 0).eax >= 0x8000_0008 { cpuid(0x8000_0008, 0).eax } else { 0x3028 };
    let linea = (uno.ebx >> 8 & 0xff) * 8;
    let mut s = String::new();
    for (cpu, a) in apics.iter().enumerate() {
        let mismos = apics.iter().filter(|b| *b >> paquete == a >> paquete);
        let hermanos = mismos.clone().count();
        let mut nucleos: Vec<u32> = mismos.map(|b| b >> smt).collect();
        nucleos.sort_unstable();
        nucleos.dedup();
        let mhz = o_cero(&format!("cpu/{cpu}/frecuencia_mhz"));
        let _ = write!(
            s,
            "processor\t: {cpu}\nvendor_id\t: {fabricante}\ncpu family\t: {familia}\nmodel\t\t: {numero}\n\
             model name\t: {modelo}\nstepping\t: {paso}\ncpu MHz\t\t: {mhz}.000\ncache size\t: {cache} KB\n\
             physical id\t: {}\nsiblings\t: {hermanos}\ncore id\t\t: {}\ncpu cores\t: {}\napicid\t\t: {a}\n\
             initial apicid\t: {a}\nfpu\t\t: yes\nfpu_exception\t: yes\ncpuid level\t: {}\nwp\t\t: yes\n\
             flags\t\t: {banderas}\nbugs\t\t:\nbogomips\t: {bogomips}.00\nclflush size\t: {linea}\n\
             cache_alignment\t: {linea}\naddress sizes\t: {} bits physical, {} bits virtual\npower management:\n\n",
            a >> paquete,
            (a & ((1u32 << paquete) - 1)) >> smt,
            nucleos.len(),
            r.eax,
            direcciones & 0xff,
            direcciones >> 8 & 0xff,
        );
    }
    Ok(s.into_bytes())
}

pub fn meminfo() -> Res<Vec<u8>> {
    let total = natural("memoria/total")?;
    let libre = natural("memoria/libre")?;
    let recuperable = o_cero("memoria/recuperable");
    let nucleo = o_cero("memoria/nucleo");
    let tablas = o_cero("memoria/tablas_paginas");
    let disponible = libre.saturating_add(recuperable).min(total);
    let anonima = o_cero("memoria/paginas/objeto_memoria").saturating_mul(o_cero("memoria/tamano_pagina"));
    let renglones: [(&str, u64); 24] = [
        ("MemTotal", total),
        ("MemFree", libre),
        ("MemAvailable", disponible),
        ("Buffers", 0),
        ("Cached", recuperable),
        ("SwapCached", 0),
        ("Active", total.saturating_sub(disponible)),
        ("Inactive", recuperable),
        // La compresión en memoria del núcleo no se ve como intercambio.
        ("SwapTotal", 0),
        ("SwapFree", 0),
        ("Dirty", 0),
        ("Writeback", 0),
        ("AnonPages", anonima),
        ("Mapped", anonima),
        ("Shmem", 0),
        ("KReclaimable", 0),
        ("Slab", nucleo),
        ("SReclaimable", 0),
        ("SUnreclaim", nucleo),
        ("PageTables", tablas),
        ("CommitLimit", total),
        ("Committed_AS", total.saturating_sub(disponible)),
        ("VmallocTotal", 34_359_738_367 << 10),
        ("Hugepagesize", 2 << 20),
    ];
    let mut s = String::new();
    for (nombre, bytes) in renglones {
        let _ = writeln!(s, "{:<16}{:>8} kB", format!("{nombre}:"), bytes / 1024);
    }
    s.push_str("HugePages_Total:       0\nHugePages_Free:        0\n");
    Ok(s.into_bytes())
}

/// Los tics de una CPU: usuario, sistema, inactivo e interrupciones.
fn tics(cpu: usize) -> Res<[u64; 4]> {
    let leer = |que: &str| natural(&format!("cpu/{cpu}/{que}")).map(|n| n / TIC);
    Ok([
        leer("tiempo_usuario_ns")?,
        leer("tiempo_nucleo_ns")?,
        leer("tiempo_inactivo_ns")?,
        leer("tiempo_interrupciones_ns")?,
    ])
}

/// Segundos desde 1970 en que arrancó la máquina.
pub fn arranque() -> i64 {
    (tiempo::pared() - tiempo::monotonico()) / 1_000_000_000
}

pub fn stat() -> Res<Vec<u8>> {
    let mut cada = Vec::new();
    let mut suma = [0u64; 4];
    for cpu in 0..cpus() {
        let t = tics(cpu)?;
        for (s, v) in suma.iter_mut().zip(t) {
            *s = s.saturating_add(v);
        }
        cada.push(t);
    }
    let mut s = String::new();
    let mut renglon = |nombre: &str, t: [u64; 4]| {
        let _ = writeln!(s, "{nombre} {} 0 {} {} 0 {} 0 0 0 0", t[0], t[1], t[2], t[3]);
    };
    renglon("cpu ", suma);
    for (i, t) in cada.iter().enumerate() {
        renglon(&format!("cpu{i}"), *t);
    }
    let interrupciones = o_cero("interrupciones/atendidas");
    let ultimo = crate::proceso::TABLA.todos().iter().map(|p| p.pid).max().unwrap_or(0);
    let listos = o_cero("planificador/hilos_listos");
    let _ = write!(
        s,
        "intr {interrupciones}\nctxt {}\nbtime {}\nprocesses {ultimo}\nprocs_running {}\nprocs_blocked 0\n\
         softirq 0 0 0 0 0 0 0 0 0 0 0\n",
        o_cero("planificador/cambios"),
        arranque(),
        listos.saturating_add(1),
    );
    Ok(s.into_bytes())
}

/// `corrido`: el desfase del espacio de tiempo de quien pregunta.
pub fn uptime(corrido: i64) -> Res<Vec<u8>> {
    let ns = Instante::ahora().como_ns().saturating_add(corrido).max(0) as u64;
    let inactivo: u64 = (0..cpus()).map(|c| o_cero(&format!("cpu/{c}/tiempo_inactivo_ns"))).fold(0, u64::saturating_add);
    let par = |ns: u64| (ns / 1_000_000_000, ns / 10_000_000 % 100);
    let ((a, b), (c, d)) = (par(ns), par(inactivo));
    Ok(format!("{a}.{b:02} {c}.{d:02}\n").into_bytes())
}

/// El núcleo no guarda promedios: la carga es la de ahora (la utilización ya
/// viene suavizada por el planificador) en los tres plazos.
pub fn carga() -> (u64, u64) {
    let utilizacion: u64 = (0..cpus()).map(|c| o_cero(&format!("cpu/{c}/utilizacion"))).sum();
    let centesimas = utilizacion * 100 / 1024 + o_cero("planificador/hilos_listos") * 100;
    (centesimas / 100, centesimas % 100)
}

pub fn loadavg() -> Res<Vec<u8>> {
    let (e, c) = carga();
    let procesos = crate::proceso::TABLA.todos();
    let hilos: usize = procesos.iter().map(|p| p.hilos.tomar().len()).sum();
    let ultimo = procesos.iter().map(|p| p.pid).max().unwrap_or(0);
    let corriendo = o_cero("planificador/hilos_listos") + 1;
    Ok(format!("{e}.{c:02} {e}.{c:02} {e}.{c:02} {corriendo}/{hilos} {ultimo}\n").into_bytes())
}

pub fn vmstat() -> Res<Vec<u8>> {
    let pagina = natural("memoria/tamano_pagina")?.max(1);
    let fallos: u64 = (0..cpus()).map(|c| o_cero(&format!("cpu/{c}/fallos_pagina"))).sum();
    let paginas = |ruta: &str| o_cero(ruta) / pagina;
    Ok(format!(
        "nr_free_pages {}\nnr_file_pages {}\nnr_anon_pages {}\nnr_page_table_pages {}\nnr_dirty 0\nnr_writeback 0\n\
         pgpgin 0\npgpgout 0\npswpin 0\npswpout 0\npgfault {fallos}\npgmajfault 0\noom_kill 0\n",
        paginas("memoria/libre"),
        paginas("memoria/recuperable"),
        o_cero("memoria/paginas/objeto_memoria"),
        paginas("memoria/tablas_paginas"),
    )
    .into_bytes())
}

/// El núcleo cuenta las interrupciones por CPU en total y por aparato sin
/// repartir: un renglón con las de cada CPU y uno por aparato en la primera.
pub fn interrupts() -> Res<Vec<u8>> {
    let n = cpus();
    let mut s = String::from("    ");
    for c in 0..n {
        let _ = write!(s, " {:>10}", format!("CPU{c}"));
    }
    s.push_str("\nTOT:");
    for c in 0..n {
        let _ = write!(s, " {:>10}", o_cero(&format!("cpu/{c}/interrupciones")));
    }
    s.push_str("   todas\n");
    for (i, (aparato, total)) in interrupciones_de_aparatos()?.into_iter().enumerate() {
        let _ = write!(s, "{i:>3}: {total:>10}");
        for _ in 1..n {
            s.push_str("          0");
        }
        let _ = writeln!(s, "   {aparato}");
    }
    Ok(s.into_bytes())
}
