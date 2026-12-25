//! Frecuencia en Intel: HWP (el procesador elige dentro de lo que se le pide)
//! y, donde no lo hay, la razón que se escribe en `PERF_CTL` (SpeedStep).
//!
//! [I-062](../../../../docs/investigacion/externa/I-062.md), sección 2.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use super::Capacidades;
use crate::cpu::caracteristicas::{self, Caracteristicas};
use crate::cpu::msr;
use crate::cpu::registros::cpuid;

// HWP.
const PM_ENABLE: u32 = 0x770;
const HWP_CAPACIDADES: u32 = 0x771;
const HWP_INTERRUPCION: u32 = 0x773;
const HWP_PEDIDO: u32 = 0x774;
const HWP_ESTADO: u32 = 0x777;
/// En `HWP_INTERRUPCION`: avisar si cambia lo garantizado o el máximo.
const AVISAR_GARANTIZADO: u64 = 1 << 0;
const AVISAR_MAXIMO: u64 = 1 << 2;
/// En `HWP_PEDIDO`: los campos valen los del pedido del paquete.
const PEDIDO_DEL_PAQUETE: u64 = 1 << 42;

// SpeedStep.
const PLATFORM_INFO: u32 = 0xCE;
const PERF_CTL: u32 = 0x199;
const MISC_ENABLE: u32 = 0x1A0;
const TURBO_RATIO_LIMIT: u32 = 0x1AD;
const ENERGY_PERF_BIAS: u32 = 0x1B0;
/// En `MISC_ENABLE`: SpeedStep encendido, y Turbo prohibido por el firmware.
const SPEEDSTEP: u64 = 1 << 16;
const SIN_TURBO: u64 = 1 << 38;
/// En `PERF_CTL`: no pasar al Turbo.
const NO_TURBO: u64 = 1 << 32;

/// kHz por unidad de rendimiento.
const KHZ_POR_RAZON: u32 = 100_000;

static CON_AVISOS: AtomicBool = AtomicBool::new(false);

/// EAX y ECX de la hoja 6, guardadas: dentro de una máquina virtual cada CPUID
/// sale al anfitrión, y el gobernador pregunta en cada vuelta.
static HOJA_6: AtomicU64 = AtomicU64::new(u64::MAX);

fn hoja6() -> (u32, u32) {
    let mut v = HOJA_6.load(Ordering::Relaxed);
    if v == u64::MAX {
        let r = cpuid(6, 0);
        v = u64::from(r.ecx) << 32 | u64::from(r.eax);
        HOJA_6.store(v, Ordering::Relaxed);
    }
    (v as u32, (v >> 32) as u32)
}

/// El procesador tiene HWP (CPUID 6 EAX bit 7).
pub(super) fn hay_hwp(c: &Caracteristicas) -> bool {
    c.hoja_maxima >= 6 && hoja6().0 & (1 << 7) != 0
}

/// Enciende HWP en esta CPU y devuelve sus capacidades. Una vez encendido solo
/// un reinicio lo apaga.
pub(super) fn encender_hwp() -> Option<Capacidades> {
    let (eax, _) = hoja6();
    // Bit 8: puede avisar. Se apaga mientras se configura.
    let avisa = eax & (1 << 8) != 0;
    // SEGURIDAD: registros de HWP, que CPUID anuncia; 1 en `PM_ENABLE` es la
    // forma definida de encenderlo.
    unsafe {
        if avisa {
            msr::escribir_aqui(HWP_INTERRUPCION, 0);
        }
        if !msr::escribir_aqui(PM_ENABLE, 1) {
            crate::error!("energía: HWP no se dejó encender (MSR {PM_ENABLE:#x})");
            return None;
        }
    }
    capacidades_hwp()
}

/// Pide que el procesador avise de sus cambios de capacidad por el vector
/// térmico del APIC. Con ese vector ya puesto.
pub(super) fn encender_avisos_hwp() {
    let (eax, _) = hoja6();
    if eax & (1 << 8) == 0 {
        return;
    }
    let mascara = AVISAR_GARANTIZADO | if eax & (1 << 15) != 0 { AVISAR_MAXIMO } else { 0 };
    // SEGURIDAD: CPUID anuncia los avisos y el vector ya tiene manejador.
    let bien = unsafe { msr::escribir_aqui(HWP_ESTADO, 0) && msr::escribir_aqui(HWP_INTERRUPCION, mascara) };
    if bien {
        CON_AVISOS.store(true, Ordering::Relaxed);
    } else {
        crate::aviso!("energía: HWP no admitió avisar de sus cambios (MSR {HWP_INTERRUPCION:#x} = {mascara:#x})");
    }
}

/// Hubo una interrupción térmica: si es de HWP, devuelve las capacidades nuevas.
pub(super) fn atender_aviso_hwp() -> Option<Capacidades> {
    if !CON_AVISOS.load(Ordering::Relaxed) {
        return None;
    }
    let estado = msr::leer_aqui(HWP_ESTADO)?;
    // Bit 0: cambió lo garantizado; bit 3: cambió el máximo.
    if estado & (1 << 0 | 1 << 3) == 0 {
        return None;
    }
    // SEGURIDAD: escribir 0 da por vistos los cambios; sin eso no vuelve a avisar.
    unsafe { msr::escribir_aqui(HWP_ESTADO, 0) };
    capacidades_hwp()
}

pub(super) fn capacidades_hwp() -> Option<Capacidades> {
    let v = msr::leer_aqui(HWP_CAPACIDADES)?;
    let campo = |bit: u32| ((v >> bit) & 0xFF) as u32;
    let c = Capacidades { mas_alto: campo(0), nominal: campo(8), no_lineal: campo(16), mas_bajo: campo(24) };
    if c.mas_alto == 0 || c.mas_bajo > c.mas_alto {
        crate::aviso!("energía: capacidades de HWP sin sentido ({v:#x})");
        return None;
    }
    Some(c)
}

/// Pide a HWP trabajar entre `minimo` y `maximo`; `deseado` 0 deja que elija él.
pub(super) fn pedir_hwp(minimo: u32, maximo: u32, deseado: u32, preferencia: u32) {
    let campo = |v: u32| u64::from(v.min(255));
    let Some(actual) = msr::leer_aqui(HWP_PEDIDO) else { return };
    let mut nuevo = actual & !(0xFFFF_FFFF | PEDIDO_DEL_PAQUETE);
    nuevo |= campo(minimo) | campo(maximo) << 8 | campo(deseado) << 16;
    if hoja6().0 & (1 << 10) != 0 {
        nuevo |= campo(preferencia) << 24;
    } else {
        // Sin preferencia propia, HWP toma la de `ENERGY_PERF_BIAS`.
        nuevo |= actual & 0xFF00_0000;
        sesgar(preferencia);
    }
    // SEGURIDAD: `HWP_PEDIDO` existe con HWP encendido; los campos son de 8
    // bits y los que no se tocan se conservan.
    if nuevo != actual && !unsafe { msr::escribir_aqui(HWP_PEDIDO, nuevo) } {
        crate::aviso!("energía: HWP no admitió el pedido {nuevo:#x}");
    }
}

/// Pasa la preferencia (0..=255) a la escala 0..=15 de `ENERGY_PERF_BIAS`.
fn sesgar(preferencia: u32) {
    if hoja6().1 & (1 << 3) == 0 {
        return;
    }
    let Some(actual) = msr::leer_aqui(ENERGY_PERF_BIAS) else { return };
    let nuevo = actual & !0xF | u64::from(preferencia.min(255) / 17);
    if nuevo != actual {
        // SEGURIDAD: CPUID 6 ECX bit 3 anuncia el registro; solo cambia su campo.
        unsafe { msr::escribir_aqui(ENERGY_PERF_BIAS, nuevo) };
    }
}

/// kHz por unidad de rendimiento de HWP de la CPU que ejecuta. En los híbridos
/// los núcleos de rendimiento cuentan en otra unidad que los de eficiencia.
pub(super) fn khz_por_unidad_hwp(c: &Caracteristicas) -> u32 {
    let hibrido = c.hoja_maxima >= 0x1A && cpuid(7, 0).edx & (1 << 15) != 0;
    if !hibrido || cpuid(0x1A, 0).eax >> 24 == 0x20 {
        return KHZ_POR_RAZON;
    }
    match c.modelo {
        // Alder Lake, Raptor Lake y Bartlett Lake.
        0x97 | 0x9A | 0xB7 | 0xBA | 0xBF | 0xD7 => 78_741,
        0xAA => 80_000,
        0xBD => 86_957,
        // Sin dato: 0, y la frecuencia se informa como desconocida.
        _ => 0,
    }
}

/// SpeedStep con razones de 100 MHz: las capacidades de este procesador.
/// `None` si no es uno de los que se manejan así (los demás, por `_PSS`).
pub(super) fn capacidades_speedstep(c: &Caracteristicas) -> Option<Capacidades> {
    // Bit 7 de CPUID 1 ECX: SpeedStep mejorado.
    if &c.fabricante != b"GenuineIntel" || c.familia != 6 || cpuid(1, 0).ecx & (1 << 7) == 0 {
        return None;
    }
    // Dónde está la razón máxima de Turbo dentro de su registro.
    let bit_turbo = match c.modelo {
        0x2A | 0x2D | 0x3A | 0x3E | 0x3C | 0x3F | 0x45 | 0x46 | 0x3D | 0x47 | 0x4F | 0x56 | 0x4E | 0x5E | 0x55
        | 0x8E | 0x9E | 0xA5 | 0xA6 | 0x5C | 0x7A | 0x6A | 0x6C | 0x8C | 0x8D | 0x8F | 0xCF | 0xAD | 0xAE => 0,
        0x57 | 0x85 => 8,
        _ => return None,
    };
    let habilitado = msr::leer_aqui(MISC_ENABLE)?;
    if habilitado & SPEEDSTEP == 0 {
        crate::aviso!("energía: el firmware dejó SpeedStep apagado; la frecuencia no se maneja");
        return None;
    }
    let informacion = msr::leer_aqui(PLATFORM_INFO)?;
    let nominal = ((informacion >> 8) & 0xFF) as u32;
    let mas_bajo = ((informacion >> 40) & 0xFF) as u32;
    let turbo = msr::leer_aqui(TURBO_RATIO_LIMIT).map_or(0, |v| ((v >> bit_turbo) & 0xFF) as u32);
    if nominal == 0 || mas_bajo == 0 || mas_bajo > nominal {
        crate::aviso!("energía: razones de SpeedStep sin sentido (PLATFORM_INFO = {informacion:#x})");
        return None;
    }
    let mas_alto = if habilitado & SIN_TURBO != 0 { nominal } else { turbo.max(nominal) };
    Some(Capacidades { mas_bajo, no_lineal: mas_bajo, nominal, mas_alto })
}

/// Pide una razón por `PERF_CTL`.
pub(super) fn pedir_razon(razon: u32, impulso: bool, preferencia: u32) {
    let hay_turbo = hoja6().0 & (1 << 1) != 0;
    let mut valor = u64::from(razon.min(255)) << 8;
    if !impulso && hay_turbo {
        valor |= NO_TURBO;
    }
    // SEGURIDAD: `PERF_CTL` existe con SpeedStep, y la razón está entre la
    // mínima y la máxima que declaró el procesador (lo asegura quien llama).
    if !unsafe { msr::escribir_aqui(PERF_CTL, valor) } {
        crate::aviso!("energía: PERF_CTL no admitió {valor:#x}");
    }
    sesgar(preferencia);
}

/// kHz por unidad de una razón de SpeedStep.
pub(super) const fn khz_por_razon() -> u32 {
    KHZ_POR_RAZON
}

/// Turbo Boost Max 3.0 (CPUID 6 EAX bit 14): hay núcleos que llegan más alto.
pub(super) fn hay_nucleos_preferidos() -> bool {
    let c = caracteristicas::caracteristicas();
    &c.fabricante == b"GenuineIntel" && c.hoja_maxima >= 6 && hoja6().0 & (1 << 14) != 0
}
