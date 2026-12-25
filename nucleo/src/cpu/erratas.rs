//! Erratas publicadas por los fabricantes que congelan, corrompen o mienten,
//! y su arreglo por modelo (I-061). Las de ejecución especulativa están en
//! `mitigaciones`.
//!
//! `corregir()` quita de las características lo que ese modelo anuncia pero no
//! funciona; `aplicar_en_esta_cpu()` escribe en cada CPU los arreglos por MSR.
//! Los MSR de aquí son propios de cada modelo y bajo un hipervisor pueden
//! faltar: van con reparo de #GP. Ninguna fila toca la familia 19h modelo 50h
//! (la del Ryzen 5 5600G): su camino no cambia.

use super::caracteristicas::{Caracteristicas, caracteristicas};
use super::msr::{escribir_aqui, leer_aqui};
use super::registros::cpuid;

const HWCR: u32 = 0xC001_0015;
const MASCARA_MC4: u32 = 0xC001_0048;
const CPUID_FN_7: u32 = 0xC001_1002;
const CPUID_FN_1: u32 = 0xC001_1004;
const LS_CFG: u32 = 0xC001_1020;
const IC_CFG: u32 = 0xC001_1021;
const FP_CFG: u32 = 0xC001_1028;
const DE_CFG: u32 = 0xC001_1029;
const BU_CFG2: u32 = 0xC001_102A;
const BP_CFG: u32 = 0xC001_102E;
const MISC_ENABLE: u32 = 0x1A0;
const TME_ACTIVATE: u32 = 0x982;

/// Un modelo con un arreglo que llegó en cierta revisión de microcódigo:
/// (familia, modelo, paso, revisión).
type Revision = (u32, u32, u32, u32);

/// RDSEED que a veces da 0 como si fuera azar (Zen 5).
const RDSEED_ZEN5: [Revision; 9] = [
    (0x1A, 0x02, 0x1, 0x0B00_215A),
    (0x1A, 0x08, 0x1, 0x0B00_8121),
    (0x1A, 0x11, 0x0, 0x0B10_1054),
    (0x1A, 0x24, 0x0, 0x0B20_4037),
    (0x1A, 0x44, 0x0, 0x0B40_4035),
    (0x1A, 0x44, 0x1, 0x0B40_4108),
    (0x1A, 0x60, 0x0, 0x0B60_0037),
    (0x1A, 0x68, 0x0, 0x0B60_8038),
    (0x1A, 0x70, 0x0, 0x0B70_0037),
];

/// XSAVES que pierde estado (errata 1386, Zen 1 y Zen 2).
const XSAVES_ZEN: [Revision; 2] = [(0x17, 0x01, 0x2, 0x0800_126E), (0x17, 0x31, 0x0, 0x0830_1052)];

/// INVLPG no quita las traducciones globales con PCID encendido (Alder Lake y
/// Raptor Lake): (modelo, revisión que lo arregla).
const INVLPG_CON_PCID: [(u32, u32); 6] =
    [(0x97, 0x2E), (0x9A, 0x42C), (0xBE, 0x11), (0xB7, 0x118), (0xBA, 0x4117), (0xBF, 0x2E)];

/// Microcódigos que congelan la máquina al usar IBRS o IBPB: (modelo, paso,
/// última revisión mala).
const ESPECULACION_MALA: [(u32, u32, u32); 20] = [
    (0x9E, 0x0B, 0x80),
    (0x9E, 0x0A, 0x80),
    (0x9E, 0x09, 0x80),
    (0x8E, 0x0A, 0x80),
    (0x8E, 0x09, 0x80),
    (0x55, 0x03, 0x0100_013E),
    (0x55, 0x04, 0x0200_003C),
    (0x3D, 0x04, 0x28),
    (0x47, 0x01, 0x1B),
    (0x56, 0x02, 0x14),
    (0x56, 0x03, 0x0700_0011),
    (0x4F, 0x01, 0x0B00_0025),
    (0x45, 0x01, 0x21),
    (0x46, 0x01, 0x18),
    (0x3C, 0x03, 0x23),
    (0x3F, 0x02, 0x3B),
    (0x3F, 0x04, 0x10),
    (0x3E, 0x04, 0x42A),
    (0x2D, 0x06, 0x61B),
    (0x2D, 0x07, 0x712),
];

/// El procesador tiene una revisión que ya trae el arreglo de `tabla`.
pub(super) fn arreglado_en(c: &Caracteristicas, tabla: &[Revision]) -> bool {
    tabla
        .iter()
        .any(|&(familia, modelo, paso, revision)| {
            (c.familia, c.modelo, c.paso) == (familia, modelo, paso) && c.microcodigo >= revision
        })
}

fn es_zen1(c: &Caracteristicas) -> bool {
    c.es_hygon() && c.familia == 0x18 || c.es_amd() && c.familia == 0x17 && matches!(c.modelo, 0x00..=0x2F | 0x50..=0x5F)
}

fn es_zen2(c: &Caracteristicas) -> bool {
    c.es_amd() && c.familia == 0x17 && !es_zen1(c)
}

fn es_zen4(c: &Caracteristicas) -> bool {
    c.es_amd() && c.familia == 0x19 && matches!(c.modelo, 0x10..=0x1F | 0x60..=0xAF)
}

/// Zen 5 con RDSEED defectuoso, o Cyan Skillfish (Zen 2, 47h paso 0).
fn rdseed_malo(c: &Caracteristicas) -> bool {
    let zen5 = c.familia == 0x1A && matches!(c.modelo, 0x00..=0x2F | 0x40..=0x4F | 0x60..=0x7F | 0xD0..=0xD7);
    c.es_amd()
        && !c.hipervisor
        && (zen5 && !arreglado_en(c, &RDSEED_ZEN5) || (c.familia, c.modelo, c.paso) == (0x17, 0x47, 0))
}

/// Familias 15h y 16h: muchos BIOS no reponen RDRAND al despertar de S3 y
/// entonces da siempre el mismo número.
fn rdrand_malo(c: &Caracteristicas) -> bool {
    c.es_amd() && !c.hipervisor && matches!(c.familia, 0x15 | 0x16) && c.rdrand
}

/// Quita de `c` lo que este modelo anuncia y no funciona, y corrige lo que
/// CPUID dice mal. Corre una vez, al detectar.
pub(super) fn corregir(c: &mut Caracteristicas) {
    if c.es_intel() {
        let familia_modelo = (c.familia, c.modelo);
        if c.familia == 6 && !c.hipervisor {
            if INVLPG_CON_PCID.iter().any(|&(modelo, buena)| c.modelo == modelo && c.microcodigo < buena) {
                crate::aviso!("cpu: errata de INVLPG con PCID (microcódigo {:#x}); PCID queda apagado", c.microcodigo);
                c.pcid = false;
            }
            if c.ibrs && ESPECULACION_MALA.iter().any(|&(m, p, mala)| (c.modelo, c.paso) == (m, p) && c.microcodigo <= mala) {
                crate::aviso!("cpu: el microcódigo {:#x} se congela con IBRS e IBPB; quedan apagados hasta actualizarlo", c.microcodigo);
                c.ibrs = false;
                c.ibpb = false;
                c.stibp = false;
                c.ssbd = false;
            }
        }
        // Los primeros Nocona dicen 40 bits físicos y solo tienen 36.
        if familia_modelo == (15, 3) && matches!(c.paso, 3 | 4) {
            c.bits_fisicos = c.bits_fisicos.min(36);
        }
        // MONITOR no siempre despierta con una escritura (Goldmont, Lunar Lake).
        if matches!(familia_modelo, (6, 0x5C) | (6, 0xBD)) {
            c.mwait = false;
        }
        // La memoria cifrada (TME) usa los bits físicos altos para la clave.
        if cpuid_7(c).ecx & (1 << 13) != 0 {
            // El MSR existe porque CPUID anuncia TME.
            let tme = super::registros::leer_msr(TME_ACTIVATE);
            if tme & 0b11 == 0b11 {
                c.bits_fisicos = c.bits_fisicos.saturating_sub(((tme >> 32) & 0xF) as u8);
            }
        }
    }
    if c.es_amd() {
        if rdseed_malo(c) {
            crate::aviso!("cpu: RDSEED da números malos en este modelo con el microcódigo {:#x}; no se usa", c.microcodigo);
            c.rdseed = false;
        }
        if rdrand_malo(c) {
            crate::aviso!("cpu: RDRAND puede fallar al despertar de suspensión en este modelo; no se usa");
            c.rdrand = false;
        }
    }
    if (es_zen1(c) || es_zen2(c)) && !arreglado_en(c, &XSAVES_ZEN) {
        c.xsaves = false;
    }
    if c.es_amd() && !c.ssbd && !c.hipervisor {
        c.ssbd_ls_cfg = match c.familia {
            0x15 => 1 << 54,
            0x16 => 1 << 33,
            // En la 17h el bit es del núcleo entero: solo sirve sin hilos hermanos.
            0x17 if c.hilos_por_nucleo == 1 => 1 << 10,
            _ => 0,
        };
    }
}

fn cpuid_7(c: &Caracteristicas) -> super::registros::Cpuid {
    if c.hoja_maxima >= 7 { cpuid(7, 0) } else { Default::default() }
}

/// Pone y quita bits de un MSR de modelo, solo si cambia algo.
fn ajustar(msr: u32, poner: u64, quitar: u64) {
    let Some(antes) = leer_aqui(msr) else {
        crate::aviso!("cpu: la CPU {} no tiene el MSR {:#x} de una errata de su modelo", super::percpu::indice(), msr);
        return;
    };
    let despues = (antes | poner) & !quitar;
    // SEGURIDAD: son los bits que el fabricante documenta para la errata de
    // ese modelo; la IDT ya está cargada y un #GP se repara.
    if despues != antes && !unsafe { escribir_aqui(msr, despues) } {
        crate::aviso!("cpu: la CPU {} no admitió {:#x} en el MSR {:#x}", super::percpu::indice(), despues, msr);
    }
}

/// Escribe en esta CPU los arreglos de su modelo. Al encender y al volver de
/// S3, con la IDT cargada.
pub(super) fn aplicar_en_esta_cpu() {
    let c = caracteristicas();
    if c.hipervisor {
        return;
    }
    if c.es_intel() {
        // Xeon NetBurst paso C0, errata 37: el prebuscador deja datos viejos.
        if (c.familia, c.modelo, c.paso) == (15, 1, 1) {
            ajustar(MISC_ENABLE, 1 << 9, 0);
        }
        return;
    }
    if es_zen1(c) {
        // FPDSS: un dividendo desnormalizado deja ver datos de otro hilo.
        ajustar(FP_CFG, 1 << 9, 0);
    }
    if !c.es_amd() {
        return;
    }
    match c.familia {
        // Erratas 63 y 122: el filtro de vaciados de la TLB se salta algunos.
        0x0F => ajustar(HWCR, 1 << 6, 0),
        0x10 => {
            // El GART informa como error de hardware lo que no lo es.
            ajustar(MASCARA_MC4, 1 << 10, 0);
            // WC+ convertido en memoria sin caché en tablas anidadas.
            ajustar(BU_CFG2, 0, 1 << 24);
        }
        // Errata 665: una división entera puede dar un resultado malo.
        0x12 => ajustar(DE_CFG, 1 << 31, 0),
        // El filtro de vías de la caché de instrucciones de Piledriver.
        0x15 if matches!(c.modelo, 0x02..=0x1F) => ajustar(IC_CFG, 0x1E, 0),
        // Errata 793: una escritura combinada puede congelar el núcleo.
        0x16 if c.modelo <= 0x0F => ajustar(LS_CFG, 1 << 15, 0),
        _ => {}
    }
    // Zen 1: el contador de instrucciones retiradas cuenta mal (errata 1054).
    if es_zen1(c) {
        ajustar(HWCR, 0, 1 << 30);
    }
    if es_zen2(c) {
        ajustar(BP_CFG, 1 << 33, 0);
    }
    if es_zen4(c) {
        // El predictor compartido entre hilos puede ejecutar basura.
        ajustar(BP_CFG, 1 << 5, 0);
    }
    // También se esconden a los programas, que leen CPUID por su cuenta.
    if rdseed_malo(c) {
        ajustar(CPUID_FN_7, 0, 1 << 18);
    }
    if c.es_amd() && matches!(c.familia, 0x15 | 0x16) && cpuid(1, 0).ecx & (1 << 30) != 0 {
        ajustar(CPUID_FN_1, 0, 1 << 62);
    }
}
