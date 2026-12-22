//! Los MSR que ve el invitado. Los que no existen dan #GP, como en un
//! procesador.

use biblioteca::interfaz::virtualizacion::SistemaInvitado;

use super::Cuenta;
use super::paginacion::EFER_LMA;
use super::procesador::{VECTOR_GP, Vcpu};

const TSC: u32 = 0x10;
const BASE_APIC: u32 = 0x1B;
const CAPACIDADES_MTRR: u32 = 0xFE;
const PAT: u32 = 0x277;
const PLAZO_TSC: u32 = 0x6E0;
const EFER: u32 = 0xC000_0080;
const TSC_AUX: u32 = 0xC000_0103;

const EFER_SCE: u64 = 1;
const EFER_LME: u64 = 1 << 8;
const EFER_NXE: u64 = 1 << 11;
const CR0_PG: u64 = 1 << 31;

/// El TSC del anfitrión.
pub fn tsc() -> u64 {
    // SEGURIDAD: RDTSC no toca memoria; el núcleo la deja en modo usuario.
    unsafe { core::arch::x86_64::_rdtsc() }
}

/// MTRR variables, fijos y tipo por omisión: se guardan (con paginación
/// anidada no cambian nada).
fn es_mtrr(n: u32) -> bool {
    matches!(n, 0x200..=0x20F | 0x250 | 0x258 | 0x259 | 0x268..=0x26F | 0x2FF)
}

/// MSR de la configuración de AMD y de Intel que se aceptan y no hacen nada.
fn sin_efecto(n: u32) -> bool {
    matches!(
        n,
        // Microcódigo, MISC_ENABLE, MCG_STATUS, MCG_CTL y los bancos de MCA.
        0x79 | 0x8B | 0x1A0 | 0x17A | 0x17B | 0x400..=0x47F
        // SYSCFG, HWCR, mensajes SMM, configuración de MMIO, TSEG y NB_CFG.
        | 0xC001_0010 | 0xC001_0015 | 0xC001_001F | 0xC001_0055 | 0xC001_0058 | 0xC001_0112 | 0xC001_0113
        // Contadores de rendimiento (no se ofrecen).
        | 0xC001_0000..=0xC001_0007 | 0xC001_0200..=0xC001_020B
        // LS_CFG, DC_CFG, DE_CFG, BU_CFG2 y OSVW.
        | 0xC001_1020 | 0xC001_1022 | 0xC001_1029 | 0xC001_102A | 0xC001_0140 | 0xC001_0141
    )
}

fn pat_valida(v: u64) -> bool {
    v.to_le_bytes().iter().all(|&t| matches!(t, 0 | 1 | 4 | 5 | 6 | 7))
}

impl Vcpu<'_> {
    fn leer_msr_invitado(&mut self, n: u32) -> Option<u64> {
        let tejido = &self.placa.tejido;
        Some(match n {
            TSC => tsc().wrapping_add(self.desplazamiento_tsc()),
            BASE_APIC => tejido.base_apic(self.id),
            // 8 variables, fijos y combinación de escrituras.
            CAPACIDADES_MTRR => 0x508,
            // MCG_CAP: ningún banco.
            0x179 => 0,
            // Cadenas rápidas.
            0x1A0 => 1,
            // Cuenta de SMI.
            0x34 => 0,
            // IA32_FEATURE_CONTROL trabado.
            0x3A => 1,
            PAT => self.s.pat,
            PLAZO_TSC if self.placa.tsc_hz != 0 => tejido.plazo_tsc(self.id),
            0x800..=0x8FF => return tejido.leer_apic_msr(self.id, n),
            EFER => self.s.efer,
            TSC_AUX => self.s.tsc_aux,
            // TOP_MEM y TOM2.
            0xC001_001A => self.placa.ram.fin_bajo(),
            0xC001_001D => self.placa.ram.tramos().iter().map(|t| t.inicio + t.largo).max().unwrap_or(0),
            // VM_CR: SVM deshabilitado.
            0xC001_0114 => 1 << 4,
            // DE_CFG: LFENCE serializa.
            0xC001_1029 => *self.msr.get(&n).unwrap_or(&2),
            // HWCR: el TSC va a la frecuencia P0.
            0xC001_0015 => *self.msr.get(&n).unwrap_or(&(1 << 24)),
            n if es_mtrr(n) || sin_efecto(n) => *self.msr.get(&n).unwrap_or(&0),
            _ => return None,
        })
    }

    fn escribir_msr_invitado(&mut self, n: u32, v: u64) -> Option<()> {
        let tejido = &self.placa.tejido;
        match n {
            TSC => self.ajuste_tsc = v.wrapping_sub(tsc()).wrapping_sub(self.placa.desfase_tsc.load(core::sync::atomic::Ordering::SeqCst)),
            BASE_APIC => return tejido.fijar_base_apic(self.id, v, true),
            PAT => {
                if !pat_valida(v) {
                    return None;
                }
                self.s.pat = v;
                self.s_sucio = true;
            }
            PLAZO_TSC if self.placa.tsc_hz != 0 => {
                let ahora = tsc().wrapping_add(self.desplazamiento_tsc());
                tejido.fijar_plazo_tsc(self.id, v, ahora, self.placa.tsc_hz);
            }
            0x800..=0x8FF => return tejido.escribir_apic_msr(self.id, n, v),
            EFER => return self.escribir_efer(v),
            TSC_AUX => {
                if v >> 32 != 0 {
                    return None;
                }
                self.s.tsc_aux = v;
                self.s_sucio = true;
            }
            n if es_mtrr(n) || sin_efecto(n) => {
                self.msr.insert(n, v);
            }
            _ => return None,
        }
        Some(())
    }

    fn escribir_efer(&mut self, v: u64) -> Option<()> {
        let s: &SistemaInvitado = &self.s;
        // LMA es de solo lectura; cambiar LME con paginación es #GP.
        if v & !(EFER_SCE | EFER_LME | EFER_LMA | EFER_NXE) != 0 || (s.cr0 & CR0_PG != 0 && (v ^ s.efer) & EFER_LME != 0) {
            return None;
        }
        self.s.efer = (v & !EFER_LMA) | (s.efer & EFER_LMA);
        self.s_sucio = true;
        Some(())
    }

    /// Salida por RDMSR o WRMSR.
    pub fn atender_msr(&mut self, escritura: bool, siguiente: u64) {
        let n = self.g.rcx as u32;
        let hecho = if escritura {
            let v = (self.g.rax & 0xFFFF_FFFF) | (self.g.rdx << 32);
            self.escribir_msr_invitado(n, v).is_some()
        } else {
            match self.leer_msr_invitado(n) {
                Some(v) => {
                    self.g.rax = v & 0xFFFF_FFFF;
                    self.g.rdx = v >> 32;
                    self.g_sucio = true;
                    true
                }
                None => false,
            }
        };
        if hecho {
            self.avanzar(siguiente);
        } else {
            self.placa.contar(Cuenta::MsrDesconocidos);
            self.excepcion(VECTOR_GP, Some(0));
        }
    }
}
