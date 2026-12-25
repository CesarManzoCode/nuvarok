//! Estados de reposo nativos de los procesadores Intel, por modelo: la pista
//! de MWAIT de cada uno, su latencia de salida y desde cuánto conviene.
//!
//! [I-062](../../../docs/investigacion/externa/I-062.md), sección 1. CPUID 5
//! solo dice cuántos subestados hay de cada clase; los tiempos no los da ni
//! CPUID ni, en muchas máquinas, el firmware. Un modelo que no está aquí usa
//! `_CST` o `_LPI`.
//!
//! Los perfiles de servidor llevan `confirmar`: el firmware puede haber
//! prohibido un estado a propósito, y entonces solo se usan los que él
//! también publica (salvo C1E, que nunca hace daño).

use crate::cpu::caracteristicas::Caracteristicas;
use crate::cpu::msr;
use crate::cpu::registros;

/// Un estado: pista de MWAIT, latencia de salida y residencia mínima, en µs.
type Estado = (u8, u32, u32);

/// Más estados que los de cualquier perfil.
pub(super) const MAX_NATIVOS: usize = 8;

const POWER_CTL: u32 = 0x1FC;
const POWER_CTL_PROMOVER_C1E: u64 = 1 << 1;
const CONFIGURACION_CST: u32 = 0xE2;
/// Nehalem: el procesador baja solo a C1 o C3 lo que se le pidió más hondo.
const DEGRADAR_A_C3: u64 = 1 << 25;
const DEGRADAR_A_C1: u64 = 1 << 26;
/// Lincroft: lo mismo para C6.
const DEGRADAR_C6_LINCROFT: u64 = 1 << 25;
/// Bay Trail y Cherry Trail: degradación de C6 por módulo y por núcleo.
const DEGRADACION_C6_SILVERMONT: [u32; 2] = [0x668, 0x669];

const NEHALEM: &[Estado] = &[(0x00, 3, 6), (0x01, 10, 20), (0x10, 20, 80), (0x20, 200, 800)];
const SANDYBRIDGE: &[Estado] = &[(0x00, 2, 2), (0x01, 10, 20), (0x10, 80, 211), (0x20, 104, 345), (0x30, 109, 345)];
const BAYTRAIL: &[Estado] =
    &[(0x00, 1, 1), (0x58, 300, 275), (0x52, 500, 560), (0x60, 1200, 4000), (0x64, 10_000, 20_000)];
const CHERRYTRAIL: &[Estado] =
    &[(0x00, 1, 1), (0x58, 80, 275), (0x52, 200, 560), (0x60, 1200, 4000), (0x64, 10_000, 20_000)];
const IVYBRIDGE: &[Estado] = &[(0x00, 1, 1), (0x01, 10, 20), (0x10, 59, 156), (0x20, 80, 300), (0x30, 87, 300)];
const IVYTOWN: &[Estado] = &[(0x00, 1, 1), (0x01, 10, 80), (0x10, 59, 156), (0x20, 82, 300)];
const IVYTOWN_4: &[Estado] = &[(0x00, 1, 1), (0x01, 10, 250), (0x10, 59, 300), (0x20, 84, 400)];
const IVYTOWN_8: &[Estado] = &[(0x00, 1, 1), (0x01, 10, 500), (0x10, 59, 600), (0x20, 88, 700)];
const HASWELL: &[Estado] = &[
    (0x00, 2, 2),
    (0x01, 10, 20),
    (0x10, 33, 100),
    (0x20, 133, 400),
    (0x32, 166, 500),
    (0x40, 300, 900),
    (0x50, 600, 1800),
    (0x60, 2600, 7700),
];
const BROADWELL: &[Estado] = &[
    (0x00, 2, 2),
    (0x01, 10, 20),
    (0x10, 40, 100),
    (0x20, 133, 400),
    (0x32, 166, 500),
    (0x40, 300, 900),
    (0x50, 600, 1800),
    (0x60, 2600, 7700),
];
const SKYLAKE: &[Estado] = &[
    (0x00, 2, 2),
    (0x01, 10, 20),
    (0x10, 70, 100),
    (0x20, 85, 200),
    (0x33, 124, 800),
    (0x40, 200, 800),
    (0x50, 480, 5000),
    (0x60, 890, 5000),
];
const SKYLAKE_X: &[Estado] = &[(0x00, 2, 2), (0x01, 10, 20), (0x20, 133, 600)];
const ICELAKE_X: &[Estado] = &[(0x00, 1, 1), (0x01, 4, 4), (0x20, 170, 600)];
const ALDERLAKE: &[Estado] = &[(0x01, 2, 4), (0x20, 220, 600), (0x40, 280, 800), (0x60, 680, 2000)];
const ALDERLAKE_L: &[Estado] = &[(0x01, 2, 4), (0x20, 170, 500), (0x40, 200, 600), (0x60, 230, 700)];
const METEORLAKE_L: &[Estado] = &[(0x01, 1, 1), (0x20, 140, 420), (0x60, 310, 930)];
const PANTHERLAKE_L: &[Estado] = &[(0x00, 1, 1), (0x01, 10, 10), (0x21, 300, 300), (0x60, 370, 2500)];
const GRACEMONT: &[Estado] = &[(0x01, 2, 4), (0x20, 195, 585), (0x40, 260, 1040), (0x60, 660, 1980)];
const SAPPHIRERAPIDS: &[Estado] = &[(0x00, 1, 1), (0x01, 2, 4), (0x20, 290, 800)];
const GRANITERAPIDS: &[Estado] = &[(0x00, 1, 1), (0x01, 4, 4), (0x20, 170, 650), (0x21, 210, 1000)];
const GRANITERAPIDS_D: &[Estado] = &[(0x00, 1, 1), (0x01, 4, 4), (0x20, 220, 650), (0x21, 240, 750)];
const BONNELL: &[Estado] = &[(0x00, 10, 20), (0x10, 20, 80), (0x30, 100, 400), (0x52, 140, 560)];
const TANGIER: &[Estado] =
    &[(0x00, 1, 4), (0x30, 100, 400), (0x52, 140, 560), (0x60, 1200, 4000), (0x64, 10_000, 20_000)];
const AVOTON: &[Estado] = &[(0x00, 2, 2), (0x51, 15, 45)];
const KNIGHTS: &[Estado] = &[(0x00, 1, 2), (0x10, 120, 500)];
const GOLDMONT: &[Estado] = &[
    (0x00, 2, 2),
    (0x01, 10, 20),
    (0x20, 133, 133),
    (0x31, 155, 155),
    (0x40, 1000, 1000),
    (0x50, 2000, 2000),
    (0x60, 10_000, 10_000),
];
const DENVERTON: &[Estado] = &[(0x00, 2, 2), (0x01, 10, 20), (0x20, 50, 500)];
const SNOWRIDGE: &[Estado] = &[(0x00, 2, 2), (0x01, 15, 25), (0x20, 130, 500)];
const GRANDRIDGE: &[Estado] = &[(0x00, 1, 1), (0x01, 2, 10), (0x22, 140, 500)];
const SIERRAFOREST: &[Estado] = &[(0x00, 1, 1), (0x01, 2, 10), (0x22, 270, 700), (0x23, 310, 900)];

/// Arreglo de la tabla que depende de cómo esté configurada la máquina.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ajuste {
    Ninguno,
    /// Los tiempos cambian con la cantidad de zócalos.
    PorZocalos,
    /// El firmware dejó en MSR la latencia que garantiza por estado de paquete.
    LatenciasDelFirmware,
    /// Con C10 de paquete, C8 y C9 estorban.
    SkylakeH,
    /// Tiempos de C6 si el paquete no puede bajar a PC6.
    SinPc6(u32, u32),
    /// Sin PC6 de paquete, el último estado no aporta.
    QuitarUltimoSinPc6,
}

struct Perfil {
    estados: &'static [Estado],
    /// Solo lo que el firmware también publica.
    confirmar: bool,
    /// Al confirmar, comparar solo la clase y no el subestado.
    confirmar_clase: bool,
    /// Apagar la promoción de C1 a C1E: C1E se pide aparte.
    separar_c1e: bool,
    /// Bits de `CONFIGURACION_CST` que apagan la degradación automática.
    sin_degradar: u64,
    ajuste: Ajuste,
}

const fn cliente(estados: &'static [Estado]) -> Perfil {
    Perfil {
        estados,
        confirmar: false,
        confirmar_clase: false,
        separar_c1e: true,
        sin_degradar: 0,
        ajuste: Ajuste::Ninguno,
    }
}

const fn servidor(estados: &'static [Estado]) -> Perfil {
    Perfil { confirmar: true, ..cliente(estados) }
}

/// Perfiles donde C1E no se separa de C1.
const fn sin_tocar_c1e(estados: &'static [Estado]) -> Perfil {
    Perfil { separar_c1e: false, ..cliente(estados) }
}

fn perfil(c: &Caracteristicas) -> Option<Perfil> {
    if c.familia != 6 || &c.fabricante != b"GenuineIntel" {
        return None;
    }
    let nehalem = DEGRADAR_A_C1 | DEGRADAR_A_C3;
    Some(match c.modelo {
        0x1E | 0x1F | 0x25 => Perfil { sin_degradar: nehalem, ..cliente(NEHALEM) },
        0x1A | 0x2C | 0x2E | 0x2F => Perfil { sin_degradar: nehalem, ..servidor(NEHALEM) },
        0x1C | 0x36 => sin_tocar_c1e(BONNELL),
        0x26 => Perfil { sin_degradar: DEGRADAR_C6_LINCROFT, ..sin_tocar_c1e(BONNELL) },
        0x2A => cliente(SANDYBRIDGE),
        0x2D => servidor(SANDYBRIDGE),
        0x37 => cliente(BAYTRAIL),
        0x4A => sin_tocar_c1e(TANGIER),
        0x4C => cliente(CHERRYTRAIL),
        0x3A => cliente(IVYBRIDGE),
        0x3E => Perfil { ajuste: Ajuste::PorZocalos, ..servidor(IVYTOWN) },
        0x3C | 0x45 | 0x46 => cliente(HASWELL),
        0x3F => servidor(HASWELL),
        0x4D => servidor(AVOTON),
        0x3D | 0x47 => cliente(BROADWELL),
        0x4F | 0x56 => servidor(BROADWELL),
        0x4E | 0x8E | 0x9E => cliente(SKYLAKE),
        0x5E => Perfil { ajuste: Ajuste::SkylakeH, ..cliente(SKYLAKE) },
        0x55 => Perfil { ajuste: Ajuste::SinPc6(92, 276), ..servidor(SKYLAKE_X) },
        0x6A | 0x6C => servidor(ICELAKE_X),
        0x97 => sin_tocar_c1e(ALDERLAKE),
        0x9A => sin_tocar_c1e(ALDERLAKE_L),
        0xAA => sin_tocar_c1e(METEORLAKE_L),
        0xCC => sin_tocar_c1e(PANTHERLAKE_L),
        0xBE => sin_tocar_c1e(GRACEMONT),
        0x8F | 0xCF => Perfil { ajuste: Ajuste::SinPc6(190, 600), ..servidor(SAPPHIRERAPIDS) },
        0xAD => Perfil { confirmar_clase: true, ajuste: Ajuste::QuitarUltimoSinPc6, ..servidor(GRANITERAPIDS) },
        0xAE => Perfil { confirmar_clase: true, ajuste: Ajuste::QuitarUltimoSinPc6, ..servidor(GRANITERAPIDS_D) },
        0x57 | 0x85 => Perfil { separar_c1e: false, ..servidor(KNIGHTS) },
        0x5C | 0x7A => Perfil { ajuste: Ajuste::LatenciasDelFirmware, ..cliente(GOLDMONT) },
        0x5F => servidor(DENVERTON),
        0x86 => servidor(SNOWRIDGE),
        0xB6 => servidor(GRANDRIDGE),
        0xAF | 0xDD => Perfil { confirmar_clase: true, ajuste: Ajuste::QuitarUltimoSinPc6, ..servidor(SIERRAFOREST) },
        _ => return None,
    })
}

/// Subestados que CPUID 5 EDX anuncia para la clase de una pista.
pub(super) fn subestados(c: &Caracteristicas, pista: u32) -> u8 {
    let clase = ((pista >> 4).wrapping_add(1) & 0xF) as usize;
    c.mwait_subestados.get(clase).copied().unwrap_or(0)
}

/// Los estados nativos de esta máquina, en `salida`, del más somero al más
/// hondo; 0 si el modelo no tiene tabla. `publica(pista, solo_clase)` dice si
/// el firmware publica ese estado; `zocalos`, cuántos hay.
pub(super) fn estados(
    c: &Caracteristicas,
    zocalos: usize,
    publica: impl Fn(u32, bool) -> bool,
    salida: &mut [Estado; MAX_NATIVOS],
) -> usize {
    if !c.mwait || !c.mwait_extensiones {
        return 0;
    }
    let Some(perfil) = perfil(c) else { return 0 };
    let mut tabla = perfil.estados;
    if perfil.ajuste == Ajuste::PorZocalos {
        tabla = match zocalos {
            0..=2 => IVYTOWN,
            3 | 4 => IVYTOWN_4,
            _ => IVYTOWN_8,
        };
    }
    let sin_pc6 = || msr::leer_aqui(CONFIGURACION_CST).is_some_and(|v| v & 0b111 < 2);
    let saltar_c8_y_c9 = perfil.ajuste == Ajuste::SkylakeH && skylake_h_con_c10(c);
    let mut n = 0;
    for (i, &(pista, mut latencia, mut residencia)) in tabla.iter().enumerate() {
        if subestados(c, u32::from(pista)) == 0 {
            continue;
        }
        let es_c1 = pista >> 4 == 0;
        if perfil.confirmar && !es_c1 && !publica(u32::from(pista), perfil.confirmar_clase) {
            continue;
        }
        if saltar_c8_y_c9 && matches!(pista, 0x40 | 0x50) {
            continue;
        }
        match perfil.ajuste {
            Ajuste::SinPc6(l, r) if pista == 0x20 && sin_pc6() => (latencia, residencia) = (l, r),
            Ajuste::QuitarUltimoSinPc6 if i + 1 == tabla.len() && sin_pc6() => continue,
            Ajuste::LatenciasDelFirmware => {
                if let Some(us) = latencia_del_firmware(pista) {
                    (latencia, residencia) = (us, us);
                }
            }
            _ => {}
        }
        if let Some(lugar) = salida.get_mut(n) {
            *lugar = (pista, latencia, residencia);
            n += 1;
        }
    }
    n
}

/// Skylake-H con C10 de paquete permitido y SGX sin usar: ahí no se usan C8 ni
/// C9 y se va directo a C10 (I-062).
fn skylake_h_con_c10(c: &Caracteristicas) -> bool {
    const FEATURE_CONTROL: u32 = 0x3A;
    const SGX_HABILITADO: u64 = 1 << 18;
    let sgx = registros::cpuid(7, 0).ebx & (1 << 2) != 0
        && msr::leer_aqui(FEATURE_CONTROL).is_some_and(|v| v & SGX_HABILITADO != 0);
    subestados(c, 0x60) != 0 && !sgx && msr::leer_aqui(CONFIGURACION_CST).is_some_and(|v| v & 0xF == 8)
}

/// Goldmont: la latencia que el firmware garantiza para el estado de paquete
/// de esa pista, en µs.
fn latencia_del_firmware(pista: u8) -> Option<u32> {
    let registro = match pista {
        0x20 => 0x60B,
        0x31 => 0x60C,
        0x40 => 0x633,
        0x50 => 0x634,
        0x60 => 0x635,
        _ => return None,
    };
    const UNIDADES_NS: [u64; 6] = [1, 32, 1024, 32_768, 1_048_576, 33_554_432];
    let valor = msr::leer_aqui(registro)?;
    let unidad = UNIDADES_NS.get(((valor >> 10) & 0b111) as usize)?;
    let us = (valor & 0x3FF) * unidad / 1000;
    u32::try_from(us).ok().filter(|&us| us != 0)
}

/// Ajusta los MSR de reposo de la CPU que ejecuta para que el procesador haga
/// lo que se le pide y no otra cosa. En cada CPU, al iniciar y tras S3; solo si
/// se usa la tabla nativa.
pub(super) fn preparar_esta_cpu(c: &Caracteristicas) {
    let Some(perfil) = perfil(c) else { return };
    let cambiar = |registro: u32, quitar: u64| {
        let Some(actual) = msr::leer_aqui(registro) else { return };
        // SEGURIDAD: solo apaga bits de promoción o degradación automática de
        // estados C, que este modelo define en ese registro.
        if actual & quitar != 0 && !unsafe { msr::escribir_aqui(registro, actual & !quitar) } {
            crate::aviso!("energía: el MSR {registro:#x} no admitió {:#x}", actual & !quitar);
        }
    };
    if perfil.separar_c1e {
        cambiar(POWER_CTL, POWER_CTL_PROMOVER_C1E);
    }
    if perfil.sin_degradar != 0 {
        cambiar(CONFIGURACION_CST, perfil.sin_degradar);
    }
    if matches!(c.modelo, 0x37 | 0x4C) {
        for registro in DEGRADACION_C6_SILVERMONT {
            // SEGURIDAD: en Bay Trail y Cherry Trail 0 apaga la degradación de
            // C6 (I-062); si el registro no está, el #GP se repara.
            if !unsafe { msr::escribir_aqui(registro, 0) } {
                crate::aviso!("energía: el MSR {registro:#x} no admitió 0");
            }
        }
    }
}

/// MSR de residencia de este procesador: (nombre, registro). Cuentan a la
/// velocidad del TSC. Los que no existan dan #GP y se saltan al leer.
pub(super) const RESIDENCIAS: [(&str, u32); 10] = [
    ("nucleo_c3", 0x3FC),
    ("nucleo_c6", 0x3FD),
    ("nucleo_c7", 0x3FE),
    ("paquete_c2", 0x60D),
    ("paquete_c3", 0x3F8),
    ("paquete_c6", 0x3F9),
    ("paquete_c7", 0x3FA),
    ("paquete_c8", 0x630),
    ("paquete_c9", 0x631),
    ("paquete_c10", 0x632),
];
