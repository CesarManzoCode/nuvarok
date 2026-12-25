//! Qué CPUID ve el invitado: el del anfitrión sin lo que la máquina virtual no
//! tiene, con su propia topología.

use core::arch::x86_64::__cpuid_count;

/// Lo del procesador virtual que se refleja en CPUID.
#[derive(Clone, Copy, Debug)]
pub struct Vista {
    pub apic_id: u32,
    pub procesadores: u32,
    pub apic_activo: bool,
    /// CR4 del invitado (OSXSAVE y PKE se reflejan).
    pub cr4: u64,
    /// XCR0 del invitado.
    pub xcr0: u64,
    /// XCR0 del anfitrión: los componentes que se pueden ofrecer.
    pub xcr0_anfitrion: u64,
    /// El monitor emula `IA32_TSC_DEADLINE`.
    pub plazo_tsc: bool,
}

fn bit(n: u32) -> u32 {
    1 << n
}

fn bits(lista: &[u32]) -> u32 {
    lista.iter().fold(0, |m, &n| m | bit(n))
}

/// Bytes del área XSAVE en formato estándar para los componentes de `mascara`.
fn tamano_xsave(mascara: u64) -> u32 {
    let mut tamano = 576;
    for n in 2..63 {
        if mascara & (1 << n) != 0 {
            let r = __cpuid_count(0xD, n);
            tamano = tamano.max(r.ebx + r.eax);
        }
    }
    tamano
}

/// XCR0 del anfitrión (1, solo x87, si no hay XSAVE).
pub fn xcr0_anfitrion() -> u64 {
    if __cpuid_count(1, 0).ecx & bit(27) == 0 {
        return 1;
    }
    let (bajo, alto): (u32, u32);
    // SEGURIDAD: OSXSAVE está activo, así que XGETBV con ECX = 0 es válida en
    // modo usuario y solo lee.
    unsafe { core::arch::asm!("xgetbv", in("ecx") 0u32, out("eax") bajo, out("edx") alto, options(nomem, nostack)) };
    (u64::from(alto) << 32) | u64::from(bajo)
}

/// Bytes del área de estado vectorial que usa el núcleo: la de los
/// componentes activos en su XCR0 (`VECTORIAL` exige el largo exacto).
pub fn tamano_vectorial() -> usize {
    if __cpuid_count(1, 0).ecx & bit(27) == 0 {
        return 512;
    }
    __cpuid_count(0xD, 0).ebx as usize
}

/// Bits que hacen falta para numerar `n` procesadores.
fn bits_de_id(n: u32) -> u32 {
    n.next_power_of_two().trailing_zeros()
}

/// EAX, EBX, ECX y EDX de la hoja `hoja` y subhoja `sub`.
pub fn invitado(hoja: u32, sub: u32, v: &Vista) -> [u32; 4] {
    let maximo_basico = __cpuid_count(0, 0).eax.min(0xD);
    let maximo_extendido = __cpuid_count(0x8000_0000, 0).eax.min(0x8000_001F);
    let real = |h, s| {
        let r = __cpuid_count(h, s);
        [r.eax, r.ebx, r.ecx, r.edx]
    };
    // La firma del monitor, en la zona reservada a los hipervisores.
    if (0x4000_0000..0x5000_0000).contains(&hoja) {
        return match hoja {
            0x4000_0000 => [0x4000_0000, u32::from_le_bytes(*b"Nuva"), u32::from_le_bytes(*b"rokV"), u32::from_le_bytes(*b"MM  ")],
            _ => [0; 4],
        };
    }
    if hoja < 0x8000_0000 && hoja > maximo_basico || hoja >= 0x8000_0000 && hoja > maximo_extendido {
        return [0; 4];
    }
    let n = v.procesadores;
    match hoja {
        0 => {
            let mut r = real(0, 0);
            r[0] = maximo_basico;
            r
        }
        1 => {
            let [a, b, mut c, mut d] = real(1, 0);
            let b = (b & 0xFFFF) | (n.min(255) << 16) | (v.apic_id << 24);
            // DTES64, MONITOR, DS-CPL, VMX, SMX, EIST, TM2, SDBG, xTPR, PDCM,
            // DCA, OSXSAVE.
            c &= !bits(&[2, 3, 4, 5, 6, 7, 8, 11, 14, 15, 18, 27]);
            c |= bit(21) | bit(31);
            c = (c & !bit(24)) | if v.plazo_tsc { bit(24) } else { 0 };
            c |= if v.cr4 & (1 << 18) != 0 { bit(27) } else { 0 };
            // PSN, DS, ACPI térmico, SS, TM, PBE.
            d &= !bits(&[9, 18, 21, 22, 27, 29, 31]);
            d |= if v.apic_activo { bit(9) } else { 0 };
            d = (d & !bit(28)) | if n > 1 { bit(28) } else { 0 };
            [a, b, c, d]
        }
        2 => real(2, 0),
        // Sin MONITOR ni administración de energía; solo ARAT.
        5 => [0; 4],
        6 => [bit(2), 0, 0, 0],
        7 => {
            if sub != 0 {
                return [0; 4];
            }
            let [_, mut b, mut c, mut d] = real(7, 0);
            // TSC_ADJUST, SGX, PQM, MPX, PQE, Intel PT.
            b &= !bits(&[1, 2, 12, 14, 15, 25]);
            // OSPKE, WAITPKG, CET_SS, TME, LA57, Key Locker, aviso de bloqueo
            // del bus, ENQCMD, SGX_LC, PKS.
            c &= !bits(&[4, 5, 7, 13, 16, 23, 24, 29, 30, 31]);
            if v.xcr0_anfitrion & (1 << 9) == 0 {
                c &= !bit(3);
            } else if v.cr4 & (1 << 22) != 0 {
                c |= bit(4);
            }
            // UINTR, los MSR de microcódigo de Intel (SRBDS_CTRL, TSX_FORCE_ABORT),
            // procesador híbrido, PCONFIG, LBR, CET_IBT, AMX, FLUSH_CMD,
            // ARCH_CAPABILITIES y CORE_CAPABILITIES.
            d &= !bits(&[5, 9, 13, 15, 18, 19, 20, 22, 24, 25, 28, 29, 30]);
            [0, b, c, d]
        }
        0xB => {
            let (corrimiento, cuantos, tipo) = match sub {
                0 => (0, 1, 1),
                1 => (bits_de_id(n), n, 2),
                _ => (0, 0, 0),
            };
            [corrimiento, cuantos, (tipo << 8) | (sub & 0xFF), v.apic_id]
        }
        0xD => {
            let ofrecidos = v.xcr0_anfitrion;
            let [a, _, _, _] = real(0xD, 0);
            match sub {
                0 => [a & ofrecidos as u32, tamano_xsave(v.xcr0 & ofrecidos), tamano_xsave(ofrecidos), (ofrecidos >> 32) as u32],
                // XSAVEOPT, XSAVEC y XGETBV con ECX = 1; sin XSAVES ni XFD.
                1 => [real(0xD, 1)[0] & 0x7, tamano_xsave(v.xcr0 & ofrecidos), 0, 0],
                2..=62 if ofrecidos & (1 << sub) != 0 => {
                    let [a, b, c, _] = real(0xD, sub);
                    [a, b, c & !1, 0]
                }
                _ => [0; 4],
            }
        }
        // Lo que no se ofrece: DCA, rendimiento, RDT, SGX, PT...
        3 => real(3, sub),
        4 => {
            // Cachés de Intel (en AMD es cero): cuántos comparten cada una y
            // cuántos núcleos hay.
            let [mut a, b, c, d] = real(4, sub);
            if a & 0x1F != 0 {
                let comparten = if (a >> 5) & 7 >= 3 { n - 1 } else { 0 };
                a = (a & 0x3FFF) | (comparten.min(0xFFF) << 14) | ((n - 1).min(0x3F) << 26);
            }
            [a, b, c, d]
        }
        8..=0xC => [0; 4],
        0x8000_0000 => {
            let mut r = real(hoja, 0);
            r[0] = maximo_extendido;
            r
        }
        0x8000_0001 => {
            let [a, b, mut c, mut d] = real(hoja, 0);
            // SVM, ExtApic, OSVW, IBS, SKINIT, WDT, LWP, TCE, NodeId,
            // contadores de rendimiento, DBX, PerfTsc, MWAITX, AddrMask.
            c &= !bits(&[2, 3, 9, 10, 12, 13, 15, 17, 19, 23, 24, 26, 27, 28, 29, 30]);
            // FFXSR.
            d &= !bit(25);
            d = (d & !bit(9)) | if v.apic_activo { bit(9) } else { 0 };
            [a, b, c, d]
        }
        0x8000_0002..=0x8000_0006 => real(hoja, 0),
        // Solo el TSC invariante.
        0x8000_0007 => [0, 0, 0, real(hoja, 0)[3] & bit(8)],
        0x8000_0008 => {
            let [a, mut b, _, _] = real(hoja, 0);
            // INVLPGB, RDPRU, MCOMMIT, memoria en QoS, VIRT_SSBD, PPIN.
            b &= !bits(&[1, 3, 4, 6, 8, 20, 21, 23, 25]);
            let c = (n.saturating_sub(1) & 0xFF) | (bits_de_id(n) << 12);
            [a & 0xFFFF, b, c, 0]
        }
        0x8000_0019 | 0x8000_001A => real(hoja, 0),
        0x8000_001D => {
            let [mut a, b, c, d] = real(hoja, sub);
            if a & 0x1F != 0 {
                // Cuántos comparten: solo el último nivel es de todos.
                let comparten = if (a >> 5) & 7 >= 3 { n - 1 } else { 0 };
                a = (a & !0x03FF_C000) | (comparten << 14);
            }
            [a, b, c, d]
        }
        0x8000_001E => [v.apic_id, v.apic_id, 0, 0],
        _ => [0; 4],
    }
}
