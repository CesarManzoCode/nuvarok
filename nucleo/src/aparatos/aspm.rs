//! Ahorro de energía de los enlaces PCIe (ASPM: L0s, L1 y los subestados
//! L1.1 y L1.2).
//!
//! Un enlace es un puerto de bajada (puerto raíz, puerto de bajada de un
//! conmutador o puente PCI→PCIe) y el componente que cuelga de él (todas las
//! funciones cuyo `padre` es ese puerto). La base solo aplica una de cuatro
//! políticas que elige un programa (`EnergiaAspm`); lo que se aplica sale de
//! los registros de los dos extremos (PCIe Base 6.0: Link Capabilities
//! 7.5.3.6, Link Control 7.5.3.7, Device Capabilities 7.5.3.3, Device
//! Control 2 7.5.3.16 y la capacidad extendida L1 PM Substates 7.8.3):
//!
//! - Solo se enciende lo que los dos extremos admiten.
//! - L0s solo si su latencia de salida (la mayor de los dos extremos) cabe en
//!   lo aceptable de cada punto final de abajo; L1 igual, sumando 1 µs por
//!   cada conmutador entre el enlace y el punto final (PCIe 5.4.1.3).
//! - Un componente anterior a PCIe 1.1 (sin «Role-Based Error Reporting») no
//!   se toca: su ASPM no es de fiar.
//! - L1.1 y L1.2 de ASPM solo en `AHORRO_MAXIMO`, con la capacidad en los dos
//!   extremos; L1.2 además con LTR encendido en los dos. Los tiempos
//!   (T_POWER_ON, Common_Mode_Restore_Time, LTR_L1.2_THRESHOLD) se programan
//!   con lo mayor de los dos extremos. Los subestados de PCI-PM no se tocan.
//! - Orden: ASPM se apaga primero abajo y después arriba; los subestados se
//!   programan con L1 apagado (PCIe 5.5.4); ASPM se enciende primero arriba y
//!   después abajo. Todas las funciones del componente de abajo reciben el
//!   mismo valor.
//! - La política `FIRMWARE` repone exactamente lo que había al arrancar (se
//!   guarda en `iniciar`, antes de que nadie toque nada).
//! - De lo que se conecta después se guarda como lo dejó el núcleo al
//!   repartirle recursos (`agregar_tardias`), y su enlace recibe la última
//!   política pedida.
//!
//! Aquí no se cambia el reloj común ni se reentrena ningún enlace (de los
//! enlaces nuevos se encarga `caliente`).
//!
//! Las listas de funciones traen también las idas: el lugar de cada una es su
//! índice en el registro.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use comun::llamadas::{EnlaceAspm, Error, estado_aspm, motivo_aspm, politica_aspm};

use super::pci::{Funcion, pcie};
use super::registro;
use crate::sinc::Candado;

/// Tipos de puerto (PCI Express Capabilities, bits 7:4).
const PUNTO_FINAL: u8 = 0x0;
const PUNTO_FINAL_ANTIGUO: u8 = 0x1;
const PUERTO_RAIZ: u8 = 0x4;
const PUERTO_BAJADA: u8 = 0x6;
const PUENTE_PCI_A_PCIE: u8 = 0x8;

/// Registros de la capacidad PCIe que no están en `pci::pcie`.
const CAP_ENLACE: u16 = 0x0C;
const CAP_APARATO_RBER: u32 = 1 << 15;
const CONTROL_ASPM: u16 = 0b11;
const CONTROL_2_LTR: u16 = 1 << 10;

/// Capacidad extendida L1 PM Substates.
const CAP_EXT_L1SS: u16 = 0x001E;
const L1SS_CAP: u16 = 0x04;
const L1SS_CONTROL_1: u16 = 0x08;
const L1SS_CONTROL_2: u16 = 0x0C;
/// Bits de capacidad y de control 1 de los subestados de ASPM.
const L1SS_ASPM_L1_2: u32 = 1 << 2;
const L1SS_ASPM_L1_1: u32 = 1 << 3;
const L1SS_ADMITIDO: u32 = 1 << 4;
/// Todos los bits de encendido de control 1 (los de PCI-PM se conservan).
const L1SS_HABILITAR_ASPM: u32 = L1SS_ASPM_L1_2 | L1SS_ASPM_L1_1;

/// Lo que dejó el firmware en una función.
#[derive(Clone, Copy)]
struct Guardado {
    indice: usize,
    control_enlace: u16,
    l1ss: Option<(u32, u32)>,
}

/// Hoja en el orden de candados.
static FIRMWARE: Candado<Vec<Guardado>> = Candado::new(Vec::new());
static CANDADO: Candado<()> = Candado::new(());
/// Última política aplicada (`CONSULTAR` si ninguna).
static ULTIMA: AtomicU32 = AtomicU32::new(politica_aspm::CONSULTAR);

/// Un enlace hallado en la lista de funciones.
struct Enlace {
    puerto: usize,
    /// Funciones de abajo (la primera es la de menor número de función).
    abajo: Vec<usize>,
}

fn offset_pcie(f: &Funcion) -> Option<u16> {
    f.caps.pcie
}

fn offset_l1ss(f: &Funcion) -> Option<u16> {
    let mut encontrado = None;
    super::pci::recorrer_extendidas(f.direccion, |id, o| {
        if id == CAP_EXT_L1SS && encontrado.is_none() {
            encontrado = Some(o);
        }
    });
    encontrado
}

fn es_puerto_de_bajada(f: &Funcion) -> bool {
    f.caps.pcie.is_some() && matches!(f.caps.tipo_puerto, PUERTO_RAIZ | PUERTO_BAJADA | PUENTE_PCI_A_PCIE)
}

fn enlaces(lista: &[&Funcion]) -> Vec<Enlace> {
    let mut resultado = Vec::new();
    for (i, f) in lista.iter().enumerate() {
        if !es_puerto_de_bajada(f) || f.ausente() {
            continue;
        }
        let mut abajo: Vec<usize> = lista
            .iter()
            .enumerate()
            .filter(|(_, h)| h.padre == Some(i) && !h.ausente() && h.virtual_de.is_none())
            .map(|(k, _)| k)
            .collect();
        if abajo.is_empty() {
            continue;
        }
        abajo.sort_unstable_by_key(|&k| (lista[k].direccion.dispositivo, lista[k].direccion.funcion));
        resultado.push(Enlace { puerto: i, abajo });
    }
    resultado
}

/// Guarda lo que dejó el firmware en todos los extremos de enlaces. Se llama
/// una vez, con la lista recién enumerada y antes de que nadie la toque.
pub(super) fn iniciar(lista: &[&Funcion]) {
    let mut guardados = Vec::new();
    let mut cuenta = 0usize;
    for e in enlaces(lista) {
        cuenta += 1;
        for &k in core::iter::once(&e.puerto).chain(e.abajo.iter()) {
            guardados.extend(leer_guardado(k, lista[k]));
        }
    }
    *FIRMWARE.lock() = guardados;
    crate::info!("aspm: {} enlaces PCIe; se guardó lo que dejó el firmware", cuenta);
}

fn leer_guardado(indice: usize, f: &Funcion) -> Option<Guardado> {
    let o = offset_pcie(f)?;
    let l1ss = offset_l1ss(f).map(|s| (f.leer32(s + L1SS_CONTROL_1), f.leer32(s + L1SS_CONTROL_2)));
    Some(Guardado { indice, control_enlace: f.leer16(o + pcie::CONTROL_ENLACE), l1ss })
}

/// Funciones publicadas después del arranque: guarda cómo están (y su puerto,
/// si no se había guardado) y aplica a sus enlaces la última política.
pub(super) fn agregar_tardias(indices: &[usize]) {
    let lista: Vec<&Funcion> = registro::todas().collect();
    let _candado = CANDADO.lock();
    let todos = enlaces(&lista);
    let nuevos: Vec<&Enlace> = todos.iter().filter(|e| e.abajo.iter().any(|k| indices.contains(k))).collect();
    {
        let mut guardados = FIRMWARE.lock();
        guardados.retain(|g| !indices.contains(&g.indice));
        for e in &nuevos {
            for &k in core::iter::once(&e.puerto).chain(e.abajo.iter()) {
                if !guardados.iter().any(|g| g.indice == k) {
                    guardados.extend(leer_guardado(k, lista[k]));
                }
            }
        }
    }
    let politica = ULTIMA.load(Ordering::Relaxed);
    if politica != politica_aspm::CONSULTAR {
        for e in nuevos {
            aplicar_uno(&lista, &todos, e, politica);
        }
    }
}

/// Latencia de salida de L0s codificada (Link Capabilities 14:12), en ns.
fn salida_l0s(codigo: u32) -> u32 {
    if codigo >= 7 { 5_000 } else { 64 << codigo }
}

/// Latencia de salida de L1 codificada (Link Capabilities 17:15), en ns.
fn salida_l1(codigo: u32) -> u32 {
    if codigo >= 7 { 65_000 } else { 1_000 << codigo }
}

/// Latencia aceptable de L0s (Device Capabilities 8:6), en ns.
fn aceptable_l0s(codigo: u32) -> u32 {
    if codigo >= 7 { u32::MAX } else { 64 << codigo }
}

/// Latencia aceptable de L1 (Device Capabilities 11:9), en ns.
fn aceptable_l1(codigo: u32) -> u32 {
    if codigo >= 7 { u32::MAX } else { 1_000 << codigo }
}

/// Lo que se sabe de un extremo.
#[derive(Clone, Copy, Default)]
struct Extremo {
    admite: u32,
    salida_l0s: u32,
    salida_l1: u32,
    rber: bool,
    ltr: bool,
    l1ss: Option<u16>,
    l1ss_cap: u32,
}

fn leer_extremo(f: &Funcion) -> Option<Extremo> {
    let o = offset_pcie(f)?;
    let cap_enlace = f.leer32(o + CAP_ENLACE);
    let cap_aparato = f.leer32(o + pcie::CAP_APARATO);
    let mut e = Extremo {
        admite: 0,
        salida_l0s: salida_l0s((cap_enlace >> 12) & 7),
        salida_l1: salida_l1((cap_enlace >> 15) & 7),
        rber: cap_aparato & CAP_APARATO_RBER != 0,
        ltr: f.leer16(o + pcie::CONTROL_APARATO_2) & CONTROL_2_LTR != 0,
        l1ss: offset_l1ss(f),
        l1ss_cap: 0,
    };
    if cap_enlace & (1 << 10) != 0 {
        e.admite |= estado_aspm::L0S;
    }
    if cap_enlace & (1 << 11) != 0 {
        e.admite |= estado_aspm::L1;
    }
    if let Some(s) = e.l1ss {
        let c = f.leer32(s + L1SS_CAP);
        e.l1ss_cap = c;
        if c & L1SS_ADMITIDO != 0 {
            if c & L1SS_ASPM_L1_1 != 0 {
                e.admite |= estado_aspm::L1_1;
            }
            if c & L1SS_ASPM_L1_2 != 0 {
                e.admite |= estado_aspm::L1_2;
            }
        }
    }
    Some(e)
}

/// Estado de ASPM encendido en una función (`estado_aspm`), del hardware.
fn activos_en(f: &Funcion, con_l1ss: bool) -> u32 {
    let Some(o) = offset_pcie(f) else { return 0 };
    let c = f.leer16(o + pcie::CONTROL_ENLACE);
    let mut bits = 0;
    if c & 1 != 0 {
        bits |= estado_aspm::L0S;
    }
    if c & 2 != 0 {
        bits |= estado_aspm::L1;
    }
    if con_l1ss && let Some(s) = offset_l1ss(f) {
        let c1 = f.leer32(s + L1SS_CONTROL_1);
        if c1 & L1SS_ASPM_L1_1 != 0 {
            bits |= estado_aspm::L1_1;
        }
        if c1 & L1SS_ASPM_L1_2 != 0 {
            bits |= estado_aspm::L1_2;
        }
    }
    bits
}

fn bits_de_control(control: u16, l1ss: Option<(u32, u32)>) -> u32 {
    let mut bits = 0;
    if control & 1 != 0 {
        bits |= estado_aspm::L0S;
    }
    if control & 2 != 0 {
        bits |= estado_aspm::L1;
    }
    if let Some((c1, _)) = l1ss {
        if c1 & L1SS_ASPM_L1_1 != 0 {
            bits |= estado_aspm::L1_1;
        }
        if c1 & L1SS_ASPM_L1_2 != 0 {
            bits |= estado_aspm::L1_2;
        }
    }
    bits
}

fn guardado(indice: usize) -> Option<Guardado> {
    FIRMWARE.lock().iter().find(|g| g.indice == indice).copied()
}

/// Cálculo de un enlace: lo admitido, lo permitido y por qué no.
struct Calculo {
    info: EnlaceAspm,
    arriba: Extremo,
    abajo0: Extremo,
    /// Se puede escribir en el enlace (los dos extremos con capacidad PCIe y
    /// de PCIe 1.1 o posterior).
    tocable: bool,
}

fn calcular(lista: &[&Funcion], e: &Enlace, todos: &[Enlace]) -> Calculo {
    let puerto = &lista[e.puerto];
    let mut info = EnlaceAspm {
        puerto: puerto.direccion.empacada(),
        aparato: lista[e.abajo[0]].direccion.empacada(),
        funciones: e.abajo.len() as u32,
        aceptable_l0s_ns: u32::MAX,
        aceptable_l1_ns: u32::MAX,
        ..EnlaceAspm::default()
    };
    let arriba = leer_extremo(puerto);
    let mut abajo: Vec<Option<Extremo>> = e.abajo.iter().map(|&k| leer_extremo(&lista[k])).collect();
    let (Some(arriba), true) = (arriba, abajo.iter().all(Option::is_some)) else {
        info.motivos |= motivo_aspm::SIN_CAPACIDAD;
        return Calculo { info, arriba: Extremo::default(), abajo0: Extremo::default(), tocable: false };
    };
    let abajo: Vec<Extremo> = abajo.drain(..).flatten().collect();
    let abajo0 = abajo[0];
    // Lo admitido: el puerto y todas las funciones de abajo para L0s y L1;
    // los subestados se programan en la función 0 de abajo.
    let mut admitidos = arriba.admite & (estado_aspm::L0S | estado_aspm::L1);
    for x in &abajo {
        admitidos &= x.admite | estado_aspm::L1_1 | estado_aspm::L1_2;
    }
    admitidos |= arriba.admite & abajo0.admite & (estado_aspm::L1_1 | estado_aspm::L1_2);
    if admitidos & estado_aspm::L1 == 0 {
        admitidos &= !(estado_aspm::L1_1 | estado_aspm::L1_2);
    }
    info.admitidos = admitidos;
    info.salida_l0s_ns = abajo.iter().fold(arriba.salida_l0s, |m, x| m.max(x.salida_l0s));
    let salida_l1 = abajo.iter().fold(arriba.salida_l1, |m, x| m.max(x.salida_l1));
    info.salida_l1_ns = salida_l1;

    let mut tocable = true;
    let mut permitidos = admitidos;
    if !arriba.rber || abajo.iter().any(|x| !x.rber) {
        info.motivos |= motivo_aspm::ANTERIOR_A_1_1;
        permitidos = 0;
        tocable = false;
    }

    // Latencias: cada punto final debajo de este enlace, con los
    // conmutadores que hay entre el enlace y él.
    let mut peor_l1: u32 = salida_l1;
    for (k, f) in lista.iter().enumerate() {
        if f.ausente() || f.caps.pcie.is_none() || !matches!(f.caps.tipo_puerto, PUNTO_FINAL | PUNTO_FINAL_ANTIGUO) {
            continue;
        }
        // Subir desde el punto final hasta el puerto del enlace, contando
        // los enlaces que se cruzan antes de llegar a este.
        let mut actual = k;
        let mut saltos = 0u32;
        let mut debajo = false;
        while let Some(p) = lista[actual].padre {
            if p == e.puerto {
                debajo = true;
                break;
            }
            if todos.iter().any(|x| x.puerto == p) {
                saltos += 1;
            }
            actual = p;
        }
        if !debajo {
            continue;
        }
        let Some(o) = offset_pcie(f) else { continue };
        let cap = f.leer32(o + pcie::CAP_APARATO);
        let acept_l0s = aceptable_l0s((cap >> 6) & 7);
        let acept_l1 = aceptable_l1((cap >> 9) & 7);
        info.aceptable_l0s_ns = info.aceptable_l0s_ns.min(acept_l0s);
        info.aceptable_l1_ns = info.aceptable_l1_ns.min(acept_l1);
        if info.salida_l0s_ns > acept_l0s {
            info.motivos |= motivo_aspm::LATENCIA_L0S;
        }
        let total_l1 = salida_l1.saturating_add(saltos.saturating_mul(1_000));
        peor_l1 = peor_l1.max(total_l1);
        if total_l1 > acept_l1 {
            info.motivos |= motivo_aspm::LATENCIA_L1;
        }
    }
    info.salida_l1_ns = peor_l1;
    if info.motivos & motivo_aspm::LATENCIA_L0S != 0 {
        permitidos &= !estado_aspm::L0S;
    }
    if info.motivos & motivo_aspm::LATENCIA_L1 != 0 {
        permitidos &= !(estado_aspm::L1 | estado_aspm::L1_1 | estado_aspm::L1_2);
    }
    if permitidos & estado_aspm::L1_2 != 0 && !(arriba.ltr && abajo0.ltr) {
        info.motivos |= motivo_aspm::SIN_LTR;
        permitidos &= !estado_aspm::L1_2;
    }
    info.permitidos = permitidos;

    // Lo que dejó el firmware y lo que hay ahora.
    let firmware_arriba = guardado(e.puerto).map_or(0, |g| bits_de_control(g.control_enlace, g.l1ss));
    let firmware_abajo = guardado(e.abajo[0]).map_or(0, |g| bits_de_control(g.control_enlace, g.l1ss));
    info.firmware = firmware_arriba & firmware_abajo;
    let mut activos = activos_en(puerto, true) & activos_en(&lista[e.abajo[0]], true);
    for &k in &e.abajo[1..] {
        activos &= activos_en(&lista[k], false) | estado_aspm::L1_1 | estado_aspm::L1_2;
    }
    info.activos = activos;
    Calculo { info, arriba, abajo0, tocable }
}

/// Microsegundos de un T_POWER_ON codificado (escala 17:16 o 1:0, valor
/// 23:19 o 7:3); una escala reservada cuenta como la mayor.
fn t_power_on_us(escala: u32, valor: u32) -> u32 {
    let por = match escala {
        0 => 2,
        1 => 10,
        _ => 100,
    };
    valor * por
}

/// Codifica microsegundos en (escala, valor) de T_POWER_ON, redondeando hacia arriba.
fn codificar_t_power_on(us: u32) -> (u32, u32) {
    if us <= 31 * 2 {
        (0, us.div_ceil(2))
    } else if us <= 31 * 10 {
        (1, us.div_ceil(10))
    } else {
        (2, us.div_ceil(100).min(31))
    }
}

/// Codifica nanosegundos en (escala, valor) de LTR_L1.2_THRESHOLD.
fn codificar_umbral_ltr(ns: u64) -> (u32, u32) {
    const ESCALAS: [u64; 6] = [1, 32, 1_024, 32_768, 1_048_576, 33_554_432];
    for (i, &por) in ESCALAS.iter().enumerate() {
        let valor = ns.div_ceil(por);
        if valor <= 0x3FF {
            return (i as u32, valor as u32);
        }
    }
    (5, 0x3FF)
}

fn escribir_aspm(f: &Funcion, bits: u32) {
    let Some(o) = offset_pcie(f) else { return };
    let mut poner = 0;
    if bits & estado_aspm::L0S != 0 {
        poner |= 1;
    }
    if bits & estado_aspm::L1 != 0 {
        poner |= 2;
    }
    f.modificar16(o + pcie::CONTROL_ENLACE, CONTROL_ASPM, poner);
}

fn poner_aspm_control(f: &Funcion, control: u16) {
    let Some(o) = offset_pcie(f) else { return };
    f.modificar16(o + pcie::CONTROL_ENLACE, CONTROL_ASPM, control & CONTROL_ASPM);
}

fn limpiar_l1ss(f: &Funcion, s: u16) {
    let c1 = f.leer32(s + L1SS_CONTROL_1);
    if c1 & L1SS_HABILITAR_ASPM != 0 {
        f.escribir32(s + L1SS_CONTROL_1, c1 & !L1SS_HABILITAR_ASPM);
    }
}

/// Aplica `deseado` a un enlace ya calculado (con `CANDADO` tomado).
fn aplicar_enlace(lista: &[&Funcion], e: &Enlace, c: &Calculo, deseado: u32) {
    let puerto = &lista[e.puerto];
    let abajo0 = &lista[e.abajo[0]];
    // 1. ASPM apagado: primero abajo, después arriba.
    for &k in &e.abajo {
        escribir_aspm(&lista[k], 0);
    }
    escribir_aspm(puerto, 0);
    // 2. Subestados, con L1 apagado.
    if let (Some(sa), Some(sb)) = (c.arriba.l1ss, c.abajo0.l1ss) {
        limpiar_l1ss(abajo0, sb);
        limpiar_l1ss(puerto, sa);
        let subestados = deseado & (estado_aspm::L1_1 | estado_aspm::L1_2);
        if subestados != 0 {
            let cmrt = ((c.arriba.l1ss_cap >> 8) & 0xFF).max((c.abajo0.l1ss_cap >> 8) & 0xFF);
            let tpo = t_power_on_us((c.arriba.l1ss_cap >> 16) & 3, (c.arriba.l1ss_cap >> 19) & 0x1F)
                .max(t_power_on_us((c.abajo0.l1ss_cap >> 16) & 3, (c.abajo0.l1ss_cap >> 19) & 0x1F));
            let (escala_tpo, valor_tpo) = codificar_t_power_on(tpo);
            let control_2 = (valor_tpo << 3) | escala_tpo;
            let umbral_us = 2 + 4 + u64::from(cmrt) + u64::from(tpo);
            let (escala_ltr, valor_ltr) = codificar_umbral_ltr(umbral_us * 1_000);
            // T_POWER_ON en los dos (abajo primero).
            for (f, s) in [(abajo0, sb), (puerto, sa)] {
                let c2 = f.leer32(s + L1SS_CONTROL_2);
                f.escribir32(s + L1SS_CONTROL_2, (c2 & !0xFB) | control_2);
            }
            // Common_Mode_Restore_Time solo arriba; umbral de LTR en los dos.
            for (f, s, con_cmrt) in [(puerto, sa, true), (abajo0, sb, false)] {
                let mut c1 = f.leer32(s + L1SS_CONTROL_1);
                c1 &= !((0x3FF << 16) | (0x7 << 29));
                c1 |= (valor_ltr << 16) | (escala_ltr << 29);
                if con_cmrt {
                    c1 = (c1 & !(0xFF << 8)) | (cmrt << 8);
                }
                f.escribir32(s + L1SS_CONTROL_1, c1);
            }
            // Encendido: arriba primero.
            let mut habilitar = 0;
            if subestados & estado_aspm::L1_1 != 0 {
                habilitar |= L1SS_ASPM_L1_1;
            }
            if subestados & estado_aspm::L1_2 != 0 {
                habilitar |= L1SS_ASPM_L1_2;
            }
            for (f, s) in [(puerto, sa), (abajo0, sb)] {
                let c1 = f.leer32(s + L1SS_CONTROL_1);
                f.escribir32(s + L1SS_CONTROL_1, c1 | habilitar);
            }
        }
    }
    // 3. ASPM encendido: primero arriba, después abajo.
    let base = deseado & (estado_aspm::L0S | estado_aspm::L1);
    escribir_aspm(puerto, base);
    for &k in &e.abajo {
        escribir_aspm(&lista[k], base);
    }
}

/// Repone lo que dejó el firmware en un enlace (con `CANDADO` tomado).
fn reponer_firmware(lista: &[&Funcion], e: &Enlace) {
    let puerto = &lista[e.puerto];
    for &k in &e.abajo {
        escribir_aspm(&lista[k], 0);
    }
    escribir_aspm(puerto, 0);
    let todos: Vec<usize> = core::iter::once(e.puerto).chain(e.abajo.iter().copied()).collect();
    // Subestados: apagar abajo y arriba, reponer tiempos, reponer encendidos arriba y abajo.
    for &k in todos.iter().rev() {
        if let (Some(s), Some(_)) = (offset_l1ss(&lista[k]), guardado(k).and_then(|g| g.l1ss)) {
            limpiar_l1ss(&lista[k], s);
        }
    }
    for &k in &todos {
        if let (Some(s), Some((c1, c2))) = (offset_l1ss(&lista[k]), guardado(k).and_then(|g| g.l1ss)) {
            lista[k].escribir32(s + L1SS_CONTROL_2, c2);
            lista[k].escribir32(s + L1SS_CONTROL_1, c1 & !L1SS_HABILITAR_ASPM);
        }
    }
    for &k in &todos {
        if let (Some(s), Some((c1, _))) = (offset_l1ss(&lista[k]), guardado(k).and_then(|g| g.l1ss)) {
            lista[k].escribir32(s + L1SS_CONTROL_1, c1);
        }
    }
    if let Some(g) = guardado(e.puerto) {
        poner_aspm_control(puerto, g.control_enlace);
    }
    for &k in &e.abajo {
        if let Some(g) = guardado(k) {
            poner_aspm_control(&lista[k], g.control_enlace);
        }
    }
}

/// Un enlace: aplica la política (con `CANDADO` tomado) y devuelve cómo quedó
/// y si es distinto de lo pedido.
fn aplicar_uno(lista: &[&Funcion], todos: &[Enlace], e: &Enlace, politica: u32) -> (EnlaceAspm, bool) {
    let mut distinto = false;
    let c = calcular(lista, e, todos);
    let esperado = match politica {
        politica_aspm::CONSULTAR => None,
        _ if !c.tocable => None,
        politica_aspm::FIRMWARE => {
            reponer_firmware(lista, e);
            Some(c.info.firmware)
        }
        politica_aspm::RENDIMIENTO => {
            aplicar_enlace(lista, e, &c, 0);
            Some(0)
        }
        politica_aspm::AHORRO => {
            let d = c.info.permitidos & (estado_aspm::L0S | estado_aspm::L1);
            aplicar_enlace(lista, e, &c, d);
            Some(d)
        }
        _ => {
            let d = c.info.permitidos;
            aplicar_enlace(lista, e, &c, d);
            Some(d)
        }
    };
    let info = if esperado.is_some() { calcular(lista, e, todos).info } else { c.info };
    if let Some(d) = esperado
        && info.activos != d
    {
        distinto = true;
        crate::aviso!(
            "aspm: el enlace {} → {} quedó con {:#x} y se pidió {:#x}",
            lista[e.puerto].direccion,
            lista[e.abajo[0]].direccion,
            info.activos,
            d
        );
    }
    (info, distinto)
}

/// Aplica `politica` (o solo lee con `politica_aspm::CONSULTAR`) y escribe en
/// `salida` el estado de cada enlace. Devuelve la cantidad de enlaces y si
/// alguno quedó distinto de lo pedido.
pub fn aplicar(politica: u32, salida: &mut Vec<EnlaceAspm>) -> Result<(usize, bool), Error> {
    if !matches!(
        politica,
        politica_aspm::FIRMWARE | politica_aspm::RENDIMIENTO | politica_aspm::AHORRO | politica_aspm::AHORRO_MAXIMO | politica_aspm::CONSULTAR
    ) {
        return Err(Error::ArgumentoInvalido);
    }
    let lista: Vec<&Funcion> = registro::todas().collect();
    let _candado = CANDADO.lock();
    let todos = enlaces(&lista);
    let mut distinto = false;
    for e in &todos {
        let (info, mal) = aplicar_uno(&lista, &todos, e, politica);
        distinto |= mal;
        salida.push(info);
    }
    if politica != politica_aspm::CONSULTAR {
        ULTIMA.store(politica, Ordering::Relaxed);
        crate::info!("aspm: política {} aplicada a {} enlaces", nombre(politica), todos.len());
    }
    Ok((todos.len(), distinto))
}

fn nombre(politica: u32) -> &'static str {
    match politica {
        politica_aspm::FIRMWARE => "firmware",
        politica_aspm::RENDIMIENTO => "rendimiento",
        politica_aspm::AHORRO => "ahorro",
        politica_aspm::AHORRO_MAXIMO => "ahorro máximo",
        _ => "consulta",
    }
}

/// Vuelve a aplicar la última política pedida, si hubo alguna. Para después
/// de restaurar una imagen de hibernación: el firmware del arranque que la
/// restauró dejó sus propios valores.
pub fn reaplicar() {
    let ultima = ULTIMA.load(Ordering::Relaxed);
    if ultima == politica_aspm::CONSULTAR {
        return;
    }
    let mut salida = Vec::new();
    if let Err(e) = aplicar(ultima, &mut salida) {
        crate::error!("aspm: no se pudo volver a aplicar la política {} ({:?})", nombre(ultima), e);
    }
}
