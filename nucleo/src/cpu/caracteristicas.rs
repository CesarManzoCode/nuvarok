//! Características del procesador y su activación.
//!
//! `detectar()` lee CPUID una sola vez, en la CPU de arranque, y guarda todo lo
//! que usa el núcleo en `Caracteristicas`. `activar_en_esta_cpu()` deja cada
//! CPU con la misma configuración: CR0, CR4, EFER, PAT, XCR0 y las
//! mitigaciones que eligió `mitigaciones`. Lo que se detecta en la CPU de
//! arranque vale para todas: los núcleos de una misma máquina ofrecen las
//! mismas características (en los híbridos de Intel, el fabricante deja solo
//! las comunes); lo propio de cada CPU lo guarda `identidad`.
//!
//! Datos de I-008 (secciones 6, 7, 10 y 12) e I-061. Qué se mitiga en cada
//! procesador, cómo y qué queda sin mitigar está en `mitigaciones`.

use core::sync::atomic::{AtomicBool, Ordering};

use super::fpu;
use super::mitigaciones::{self, plan};
use super::percpu;
use super::registros::{self, cpuid, cr0, cr4, efer, msr};
use crate::sinc::Una;

/// Todo lo que el núcleo sabe del procesador.
#[derive(Clone, Copy, Debug)]
pub struct Caracteristicas {
    /// "AuthenticAMD", "GenuineIntel"…
    pub fabricante: [u8; 12],
    /// Nombre de marca (CPUID 0x80000002..4), terminado en 0 o lleno.
    pub marca: [u8; 48],
    pub familia: u32,
    pub modelo: u32,
    pub paso: u32,
    pub hoja_maxima: u32,
    pub hoja_extendida_maxima: u32,

    // Requisitos básicos.
    pub apic: bool,
    pub pat: bool,
    pub pge: bool,
    pub fxsr: bool,
    pub syscall: bool,
    pub rdtscp: bool,
    pub rdpid: bool,

    // Memoria y protecciones.
    pub nx: bool,
    pub paginas_1g: bool,
    pub pcid: bool,
    pub invpcid: bool,
    pub smep: bool,
    pub smap: bool,
    pub umip: bool,
    pub fsgsbase: bool,
    pub pku: bool,
    /// Pila sombra de CET (CPUID 7.0 ECX bit 7, CET_SS).
    pub pila_sombra: bool,
    pub bits_fisicos: u8,
    pub bits_virtuales: u8,

    // Estado vectorial.
    pub xsave: bool,
    pub xsaveopt: bool,
    pub xsavec: bool,
    pub xsaves: bool,
    pub avx: bool,
    pub avx2: bool,
    /// Componentes de XCR0 que la CPU admite (CPUID 0xD.0 EDX:EAX).
    pub xcr0_admitido: u64,

    // Interrupciones y tiempo.
    pub x2apic: bool,
    pub tsc_deadline: bool,
    pub arat: bool,
    pub tsc_invariante: bool,

    // Azar.
    pub rdrand: bool,
    pub rdseed: bool,

    // Reposo.
    pub mwait: bool,
    /// MWAIT con enumeración de extensiones (CPUID 5 ECX bit 0).
    pub mwait_extensiones: bool,
    /// MWAIT puede despertar por interrupción con IF = 0 (CPUID 5 ECX bit 1).
    pub mwait_interrupcion_despierta: bool,
    /// Tamaño menor y mayor de la línea vigilada por MONITOR.
    pub mwait_linea_menor: u16,
    pub mwait_linea_mayor: u16,
    /// Subestados de MWAIT por estado C (C0..C7), de CPUID 5 EDX.
    pub mwait_subestados: [u8; 8],
    pub monitorx: bool,

    // Energía y virtualización.
    /// Control colaborativo de rendimiento (CPPC por MSR, 0x80000008 EBX 27).
    pub cppc: bool,
    pub svm: bool,
    pub svm_tablas_anidadas: bool,
    pub svm_asids: u32,

    // Topología AMD.
    pub topoext: bool,
    /// ID del APIC extendido de la CPU que detectó (0x8000001E EAX).
    pub id_apic_extendido: u32,
    pub id_nucleo: u8,
    pub hilos_por_nucleo: u8,
    pub id_nodo: u8,
    pub nodos_por_procesador: u8,
    /// Hilos físicos del paquete (0x80000008 ECX[7:0] + 1).
    pub hilos_del_paquete: u32,
    /// Bits del ID del APIC que numeran hilos dentro del paquete.
    pub bits_id_apic: u8,

    // Mitigaciones.
    pub ibpb: bool,
    pub ibrs: bool,
    pub stibp: bool,
    pub stibp_siempre_activo: bool,
    pub ssbd: bool,
    pub ssbd_virtual: bool,
    pub psfd: bool,
    /// SSBD por LS_CFG de AMD (familias 15h, 16h y 17h sin SMT): el bit del
    /// MSR, o 0 si no aplica.
    pub ssbd_ls_cfg: u64,
    pub lfence_serializa: bool,
    pub verw_limpia: bool,
    pub tsa_sq_no: bool,
    pub tsa_l1_no: bool,
    /// IBRS automático de AMD (EFER.AIBRSE).
    pub ibrs_automatico: bool,
    /// Inmune a la confusión de tipo de salto (Retbleed), por CPUID o por ser Zen 3.
    pub btc_no: bool,
    pub srso_no: bool,
    pub ssb_no: bool,
    /// IBPB vacía también el predictor de retornos.
    pub ibpb_retornos: bool,
    /// IA32_ARCH_CAPABILITIES (Intel), o 0 si no existe.
    pub capacidades_arch: u64,
    /// VERW limpia los búferes internos (Intel, MD_CLEAR).
    pub md_clear: bool,
    /// Existe IA32_MCU_OPT_CTRL (CPUID 7 EDX bit 9).
    pub mcu_opt_ctrl: bool,
    /// SPEC_CTRL.BHI_DIS_S (CPUID 7.2 EDX bit 4).
    pub bhi_ctrl: bool,
    /// Memoria transaccional (RTM) visible al arrancar.
    pub rtm: bool,

    // Lo que se lee para saber qué hay, aunque el núcleo no lo encienda.
    /// Corre bajo un hipervisor (CPUID 1 ECX bit 31).
    pub hipervisor: bool,
    /// Procesador con núcleos de más de un tipo (CPUID 7 EDX bit 15).
    pub hibrido: bool,
    pub la57: bool,
    pub lam: bool,
    pub lass: bool,
    pub interrupciones_usuario: bool,
    pub sgx: bool,
    /// Carga diferida de componentes de XSAVE (IA32_XFD).
    pub xfd: bool,
    /// Machine check local a un hilo (Intel LMCE) y demás capacidades viven en
    /// IA32_MCG_CAP; aquí solo si la CPU tiene machine check.
    pub mce: bool,
    pub mca: bool,
    /// Sensor de temperatura por núcleo y por paquete (CPUID 6 EAX bits 0 y 6).
    pub sensor_nucleo: bool,
    pub sensor_paquete: bool,
    /// Revisión del microcódigo de la CPU de arranque.
    pub microcodigo: u32,
}

impl Caracteristicas {
    /// Nombre de marca como texto.
    pub fn nombre_marca(&self) -> &str {
        let largo = self.marca.iter().position(|&b| b == 0).unwrap_or(self.marca.len());
        core::str::from_utf8(&self.marca[..largo]).unwrap_or("?").trim()
    }

    /// Fabricante como texto.
    pub fn nombre_fabricante(&self) -> &str {
        core::str::from_utf8(&self.fabricante).unwrap_or("?")
    }

    pub fn es_amd(&self) -> bool {
        &self.fabricante == b"AuthenticAMD"
    }

    pub fn es_intel(&self) -> bool {
        &self.fabricante == b"GenuineIntel"
    }

    /// Hygon Dhyana: familia 18h, el diseño de Zen 1 con otro nombre.
    pub fn es_hygon(&self) -> bool {
        &self.fabricante == b"HygonGenuine"
    }

    /// AMD y quien sigue su arquitectura.
    pub fn sigue_a_amd(&self) -> bool {
        self.es_amd() || self.es_hygon()
    }

    /// Zhaoxin y VIA/Centaur.
    pub fn es_zhaoxin(&self) -> bool {
        &self.fabricante == b"  Shanghai  " || &self.fabricante == b"CentaurHauls"
    }

    /// Hay IA32_SPEC_CTRL.
    pub fn tiene_spec_ctrl(&self) -> bool {
        self.ibrs || self.stibp || self.ssbd
    }

    /// Hay IA32_TSC_AUX (escribirlo sin él da #GP).
    pub fn tiene_tsc_aux(&self) -> bool {
        self.rdtscp || self.rdpid
    }
}

static CARACTERISTICAS: Una<Caracteristicas> = Una::new();

/// SMAP activo: las entradas en ensamblador hacen `clac` y las copias de
/// usuario `stac`/`clac` solo si vale `true` (sin SMAP esas instrucciones dan #UD).
pub(super) static SMAP_ACTIVO: AtomicBool = AtomicBool::new(false);
/// Limpiar búferes con `verw` antes de volver a usuario (TSA, MDS, TAA, RFDS…).
pub(super) static LIMPIAR_CON_VERW: AtomicBool = AtomicBool::new(false);
/// Operando de `verw`: un selector de datos válido (el de datos del núcleo).
pub(super) static SELECTOR_VERW: u16 = super::gdt::SELECTOR_DATOS_NUCLEO;

/// Las características detectadas. Que no se hayan detectado aún es un error
/// del orden de arranque.
pub fn caracteristicas() -> &'static Caracteristicas {
    CARACTERISTICAS.obtener()
}

/// Las características, si ya se detectaron.
pub fn intentar_caracteristicas() -> Option<&'static Caracteristicas> {
    CARACTERISTICAS.intentar_obtener()
}

pub fn tiene_rdrand() -> bool {
    intentar_caracteristicas().is_some_and(|c| c.rdrand)
}

pub fn tiene_rdseed() -> bool {
    intentar_caracteristicas().is_some_and(|c| c.rdseed)
}

pub fn tsc_invariante() -> bool {
    intentar_caracteristicas().is_some_and(|c| c.tsc_invariante)
}

fn bit(valor: u32, n: u32) -> bool {
    valor & (1 << n) != 0
}

/// Lee CPUID y guarda las características. Solo la primera llamada tiene
/// efecto; devuelve las características guardadas.
pub fn detectar() -> &'static Caracteristicas {
    CARACTERISTICAS.obtener_o_iniciar(leer_cpuid)
}

/// Hilos por núcleo según la topología de Intel: hoja 0x1F o 0xB (nivel de
/// hilos), o las hojas 1 y 4 en los anteriores.
fn hilos_por_nucleo_intel(hoja_maxima: u32) -> u8 {
    for hoja in [0x1F, 0xB] {
        if hoja_maxima >= hoja {
            let r = cpuid(hoja, 0);
            if r.ebx & 0xFFFF != 0 && (r.ecx >> 8) & 0xFF == 1 {
                return (r.ebx & 0xFF).max(1) as u8;
            }
        }
    }
    let h1 = cpuid(1, 0);
    if !bit(h1.edx, 28) || hoja_maxima < 4 {
        // Sin la hoja 4 (NetBurst) cada paquete es un núcleo.
        return if bit(h1.edx, 28) { ((h1.ebx >> 16) & 0xFF).max(1) as u8 } else { 1 };
    }
    let logicos = (h1.ebx >> 16) & 0xFF;
    let nucleos = (cpuid(4, 0).eax >> 26) + 1;
    (logicos / nucleos).clamp(1, 255) as u8
}

fn leer_cpuid() -> Caracteristicas {
    let h0 = cpuid(0, 0);
    let hoja_maxima = h0.eax;
    let mut fabricante = [0u8; 12];
    fabricante[0..4].copy_from_slice(&h0.ebx.to_le_bytes());
    fabricante[4..8].copy_from_slice(&h0.edx.to_le_bytes());
    fabricante[8..12].copy_from_slice(&h0.ecx.to_le_bytes());

    let h1 = cpuid(1, 0);
    let familia_base = (h1.eax >> 8) & 0xF;
    let familia = if familia_base == 0xF { familia_base + ((h1.eax >> 20) & 0xFF) } else { familia_base };
    let modelo_base = (h1.eax >> 4) & 0xF;
    let modelo = if familia_base == 0xF || familia_base == 0x6 {
        modelo_base | (((h1.eax >> 16) & 0xF) << 4)
    } else {
        modelo_base
    };
    let paso = h1.eax & 0xF;

    let h5 = if hoja_maxima >= 5 { cpuid(5, 0) } else { Default::default() };
    let h6 = if hoja_maxima >= 6 { cpuid(6, 0) } else { Default::default() };
    let h7 = if hoja_maxima >= 7 { cpuid(7, 0) } else { Default::default() };
    let hd0 = if hoja_maxima >= 0xD { cpuid(0xD, 0) } else { Default::default() };
    let hd1 = if hoja_maxima >= 0xD { cpuid(0xD, 1) } else { Default::default() };

    let h72 = if hoja_maxima >= 7 && h7.eax >= 2 { cpuid(7, 2) } else { Default::default() };
    let h71 = if hoja_maxima >= 7 && h7.eax >= 1 { cpuid(7, 1) } else { Default::default() };
    let es_intel = &fabricante == b"GenuineIntel";
    let es_amd = &fabricante == b"AuthenticAMD";
    // IBRS e IBPB comparten un bit en la numeración de Intel.
    let ibrs_intel = bit(h7.edx, 26);
    // SPEC_CTRL y los demás existen porque CPUID anuncia el MSR.
    let capacidades_arch = if bit(h7.edx, 29) { registros::leer_msr(msr::ARCH_CAPABILITIES) } else { 0 };

    let he = cpuid(0x8000_0000, 0);
    let hoja_extendida_maxima = if he.eax >= 0x8000_0000 { he.eax } else { 0 };
    let extendida = |hoja: u32| if hoja_extendida_maxima >= hoja { cpuid(hoja, 0) } else { Default::default() };
    let he1 = extendida(0x8000_0001);
    let he7 = extendida(0x8000_0007);
    let he8 = extendida(0x8000_0008);
    let hea = extendida(0x8000_000A);
    let he1e = extendida(0x8000_001E);
    let he21 = extendida(0x8000_0021);

    let mut marca = [0u8; 48];
    if hoja_extendida_maxima >= 0x8000_0004 {
        for (i, hoja) in (0x8000_0002u32..=0x8000_0004).enumerate() {
            let r = cpuid(hoja, 0);
            let base = i * 16;
            marca[base..base + 4].copy_from_slice(&r.eax.to_le_bytes());
            marca[base + 4..base + 8].copy_from_slice(&r.ebx.to_le_bytes());
            marca[base + 8..base + 12].copy_from_slice(&r.ecx.to_le_bytes());
            marca[base + 12..base + 16].copy_from_slice(&r.edx.to_le_bytes());
        }
    }

    let mut mwait_subestados = [0u8; 8];
    for (c, subestados) in mwait_subestados.iter_mut().enumerate() {
        *subestados = ((h5.edx >> (c * 4)) & 0xF) as u8;
    }

    let topoext = bit(he1.ecx, 22);

    let hilos_por_nucleo = if topoext {
        ((he1e.ebx >> 8) & 0xFF) as u8 + 1
    } else if es_amd {
        1
    } else {
        hilos_por_nucleo_intel(hoja_maxima)
    };

    let mut c = Caracteristicas {
        fabricante,
        marca,
        familia,
        modelo,
        paso,
        hoja_maxima,
        hoja_extendida_maxima,

        apic: bit(h1.edx, 9),
        pat: bit(h1.edx, 16),
        pge: bit(h1.edx, 13),
        fxsr: bit(h1.edx, 24),
        syscall: bit(he1.edx, 11),
        rdtscp: bit(he1.edx, 27),
        rdpid: bit(h7.ecx, 22),

        nx: bit(he1.edx, 20),
        paginas_1g: bit(he1.edx, 26),
        pcid: bit(h1.ecx, 17),
        invpcid: bit(h7.ebx, 10),
        smep: bit(h7.ebx, 7),
        smap: bit(h7.ebx, 20),
        umip: bit(h7.ecx, 2),
        fsgsbase: bit(h7.ebx, 0),
        pku: bit(h7.ecx, 3),
        pila_sombra: bit(h7.ecx, 7),
        bits_fisicos: if he8.eax != 0 { (he8.eax & 0xFF) as u8 } else { 36 },
        bits_virtuales: if he8.eax != 0 { ((he8.eax >> 8) & 0xFF) as u8 } else { 48 },

        xsave: bit(h1.ecx, 26),
        xsaveopt: bit(hd1.eax, 0),
        xsavec: bit(hd1.eax, 1),
        xsaves: bit(hd1.eax, 3),
        avx: bit(h1.ecx, 28),
        avx2: bit(h7.ebx, 5),
        xcr0_admitido: (u64::from(hd0.edx) << 32) | u64::from(hd0.eax),

        x2apic: bit(h1.ecx, 21),
        tsc_deadline: bit(h1.ecx, 24),
        arat: bit(h6.eax, 2),
        tsc_invariante: bit(he7.edx, 8),

        rdrand: bit(h1.ecx, 30),
        rdseed: bit(h7.ebx, 18),

        mwait: bit(h1.ecx, 3),
        mwait_extensiones: bit(h5.ecx, 0),
        mwait_interrupcion_despierta: bit(h5.ecx, 1),
        mwait_linea_menor: (h5.eax & 0xFFFF) as u16,
        mwait_linea_mayor: (h5.ebx & 0xFFFF) as u16,
        mwait_subestados,
        monitorx: bit(he1.ecx, 29),

        cppc: bit(he8.ebx, 27),
        svm: bit(he1.ecx, 2),
        svm_tablas_anidadas: bit(hea.edx, 0),
        svm_asids: hea.ebx,

        topoext,
        id_apic_extendido: he1e.eax,
        id_nucleo: (he1e.ebx & 0xFF) as u8,
        hilos_por_nucleo,
        id_nodo: (he1e.ecx & 0xFF) as u8,
        nodos_por_procesador: if topoext { ((he1e.ecx >> 8) & 0x7) as u8 + 1 } else { 1 },
        hilos_del_paquete: (he8.ecx & 0xFF) + 1,
        bits_id_apic: ((he8.ecx >> 12) & 0xF) as u8,

        ibpb: bit(he8.ebx, 12) || ibrs_intel,
        ibrs: bit(he8.ebx, 14) || ibrs_intel,
        stibp: bit(he8.ebx, 15) || bit(h7.edx, 27),
        stibp_siempre_activo: bit(he8.ebx, 17),
        ssbd: bit(he8.ebx, 24) || bit(h7.edx, 31),
        ssbd_virtual: bit(he8.ebx, 25),
        psfd: bit(he8.ebx, 28),
        ssbd_ls_cfg: 0,
        lfence_serializa: bit(he21.eax, 2),
        verw_limpia: bit(he21.eax, 5),
        tsa_sq_no: bit(he21.ecx, 1),
        tsa_l1_no: bit(he21.ecx, 2),
        ibrs_automatico: bit(he21.eax, 8),
        // Zen 3 es anterior al bit y no está afectado.
        btc_no: bit(he8.ebx, 29) || (es_amd && familia == 0x19),
        srso_no: bit(he21.eax, 29),
        ssb_no: bit(he8.ebx, 26),
        ibpb_retornos: bit(he8.ebx, 30),
        capacidades_arch,
        md_clear: bit(h7.edx, 10),
        mcu_opt_ctrl: bit(h7.edx, 9),
        bhi_ctrl: bit(h72.edx, 4),
        rtm: bit(h7.ebx, 11),

        hipervisor: bit(h1.ecx, 31),
        hibrido: es_intel && bit(h7.edx, 15),
        la57: bit(h7.ecx, 16),
        lam: bit(h71.eax, 26),
        lass: bit(h71.eax, 6),
        interrupciones_usuario: bit(h7.edx, 5),
        sgx: bit(h7.ebx, 2),
        xfd: bit(hd1.eax, 4),
        mce: bit(h1.edx, 7),
        mca: bit(h1.edx, 14),
        sensor_nucleo: es_intel && bit(h6.eax, 0),
        sensor_paquete: es_intel && bit(h6.eax, 6),
        microcodigo: super::microcodigo::revision_actual(),
    };
    super::erratas::corregir(&mut c);
    c
}

/// ID del APIC local de la CPU que ejecuta, leído de CPUID (antes de iniciar
/// el APIC): el de 32 bits si hay x2APIC, si no el de 8 bits.
pub fn id_apic_por_cpuid() -> u32 {
    let c = caracteristicas();
    if c.x2apic && c.hoja_maxima >= 0xB {
        cpuid(0xB, 0).edx
    } else if c.topoext {
        cpuid(0x8000_001E, 0).eax
    } else if c.es_intel() && c.hoja_maxima >= 0xB && cpuid(0xB, 0).ebx & 0xFFFF != 0 {
        cpuid(0xB, 0).edx
    } else {
        cpuid(1, 0).ebx >> 24
    }
}

/// Lo que le falta a la CPU para correr el núcleo, por nombre.
pub fn requisitos_faltantes() -> impl Iterator<Item = &'static str> {
    let c = caracteristicas();
    [
        ("APIC local", c.apic),
        ("PAT", c.pat),
        ("páginas globales (PGE)", c.pge),
        ("FXSAVE/FXRSTOR", c.fxsr),
        ("SYSCALL/SYSRET", c.syscall),
        ("NX", c.nx),
    ]
    .into_iter()
    .filter(|(_, esta)| !esta)
    .map(|(nombre, _)| nombre)
}

/// Deja esta CPU con la configuración común: CR0, CR4, EFER, PAT, XCR0 y
/// mitigaciones. La llama cada CPU al arrancar (y al despertar de S3).
///
/// # Seguridad
/// Debe llamarse con interrupciones apagadas, con `detectar()` ya hecho, con
/// la GDT, el GS y la IDT propios ya cargados, y antes de usar estado
/// vectorial o tocar memoria de usuario.
pub unsafe fn activar_en_esta_cpu() {
    let c = caracteristicas();

    // CR0: WP (el núcleo respeta páginas de solo lectura), FPU nativa (NE, MP)
    // sin emulación ni conmutación perezosa (EM y TS en 0), sin chequeo de
    // alineación en usuario (AM).
    let valor_cr0 = (registros::leer_cr0() | cr0::WP | cr0::NE | cr0::MP) & !(cr0::EM | cr0::TS | cr0::AM);
    // SEGURIDAD: se conservan PE y PG; los demás bits son los de una FPU nativa.
    unsafe { registros::escribir_cr0(valor_cr0) };

    // EFER: SYSCALL, NX y el IBRS automático de AMD si se eligió.
    let mut valor_efer = registros::leer_msr(msr::EFER) | efer::SCE | efer::NXE;
    if plan().ibrs_automatico {
        valor_efer |= efer::AIBRSE;
    }
    // SEGURIDAD: SCE y NXE existen (requisitos comprobados) y AIBRSE solo se
    // elige si CPUID lo anuncia; LME/LMA se conservan.
    unsafe { registros::escribir_msr(msr::EFER, valor_efer) };

    // PAT igual que la del cargador en todas las CPU.
    // SEGURIDAD: es el valor que el cargador programó y del que dependen los
    // índices de caché de todas las tablas de páginas.
    unsafe { registros::escribir_msr(msr::PAT, comun::arranque::pat::VALOR_MSR) };

    // CR4.
    // Con las tablas separadas (Meltdown) no hay páginas globales: el núcleo
    // no puede quedar en la TLB mientras corre un programa.
    let mut valor_cr4 = registros::leer_cr4() | cr4::OSFXSR | cr4::OSXMMEXCPT;
    if plan().aislar {
        valor_cr4 &= !cr4::PGE;
    } else {
        valor_cr4 |= cr4::PGE;
    }
    if c.xsave {
        valor_cr4 |= cr4::OSXSAVE;
    }
    if c.fsgsbase {
        valor_cr4 |= cr4::FSGSBASE;
    }
    if c.smep {
        valor_cr4 |= cr4::SMEP;
    }
    if c.smap {
        valor_cr4 |= cr4::SMAP;
    }
    if c.umip {
        valor_cr4 |= cr4::UMIP;
    }
    if c.pku {
        valor_cr4 |= cr4::PKE;
    }
    // CET solo habilita las instrucciones y los MSR de la pila sombra: nada
    // la enciende hasta que S_CET o U_CET lo digan (`cpu::pila_sombra`).
    // Exige CR0.WP, que ya se puso arriba.
    if super::pila_sombra::alguna_elegida() {
        valor_cr4 |= cr4::CET;
    }
    // SEGURIDAD: cada bit se pone solo si CPUID anuncia la característica
    // (CET solo si se eligió la pila sombra, que exige CET_SS en CPUID).
    unsafe { registros::escribir_cr4(valor_cr4) };

    if c.pcid && registros::leer_cr4() & cr4::PCIDE == 0 {
        // PCIDE exige CR3[11:0] = 0: se limpian los bits PWT/PCD de la raíz
        // (la raíz de las tablas siempre usa caché normal).
        let raiz = registros::leer_cr3() & !0xFFF;
        // SEGURIDAD: misma tabla de páginas, solo sin bits de caché en CR3.
        unsafe { registros::escribir_cr3(raiz) };
        // SEGURIDAD: CPUID anuncia PCID y CR3[11:0] es 0.
        unsafe { registros::escribir_cr4(registros::leer_cr4() | cr4::PCIDE) };
    }

    // XCR0 y estado vectorial inicial.
    // SEGURIDAD: OSXSAVE ya está activo si hay XSAVE; ningún hilo tiene estado
    // vectorial vivo en esta CPU todavía.
    unsafe { fpu::activar_en_esta_cpu() };

    // LFENCE serializante en AMD (familias 10h en adelante salvo la 11h).
    if c.sigue_a_amd() && !c.lfence_serializa && c.familia >= 0x10 && c.familia != 0x11 {
        let de_cfg = registros::leer_msr(msr::DE_CFG);
        if de_cfg & (1 << 1) == 0 {
            // SEGURIDAD: el bit 1 de DE_CFG existe en esas familias y solo hace
            // que LFENCE espere a las instrucciones anteriores.
            unsafe { registros::escribir_msr(msr::DE_CFG, de_cfg | (1 << 1)) };
        }
    }

    super::erratas::aplicar_en_esta_cpu();
    mitigaciones::aplicar_en_esta_cpu();

    // Base de SPEC_CTRL de esta CPU. Con IBRS por entradas, dentro del núcleo
    // vale la base más IBRS, y la entrada y la salida lo cambian.
    let base = plan().spec_ctrl;
    if c.tiene_spec_ctrl() {
        // SEGURIDAD: SPEC_CTRL existe si CPUID anuncia alguno de sus bits, y
        // solo se ponen bits anunciados.
        unsafe { registros::escribir_msr(msr::SPEC_CTRL, base | plan().ibrs_del_nucleo()) };
    }
    percpu::actual().spec_ctrl.store(base, Ordering::Relaxed);

    SMAP_ACTIVO.store(c.smap, Ordering::Relaxed);
    LIMPIAR_CON_VERW.store(plan().verw, Ordering::Relaxed);
}

/// Barrera de predicción indirecta (IBPB): lo aprendido por el predictor de
/// saltos indirectos antes de este punto no influye después. `tareas` la
/// llama al cambiar de espacio de direcciones. Sin IBPB no hace nada.
#[inline]
pub fn barrera_prediccion() {
    let plan = plan();
    if plan.ibpb {
        // SEGURIDAD: PRED_CMD existe si CPUID anuncia IBPB; escribir el bit 0
        // solo vacía el predictor.
        unsafe { registros::escribir_msr(msr::PRED_CMD, 1) };
    }
    if plan.rellenar_retornos {
        mitigaciones::rellenar_retornos();
    }
}

/// Indica si la CPU puede activar SSBD por hilo.
pub fn ssbd_disponible() -> bool {
    let c = caracteristicas();
    c.ssbd || c.ssbd_ls_cfg != 0
}

/// Activa o desactiva SSBD (Speculative Store Bypass Disable) en esta CPU.
/// `tareas` lo llama al cambiar a un hilo que lo pidió (o que no). Devuelve
/// `Err` si la CPU no lo admite. Escribe el MSR solo si el valor cambia.
pub fn fijar_ssbd(activo: bool) -> Result<(), comun::llamadas::Error> {
    const SSBD: u64 = 1 << 2;
    let c = caracteristicas();
    if !ssbd_disponible() {
        return Err(comun::llamadas::Error::NoSoportado);
    }
    registros::sin_interrupciones(|| {
        let datos = percpu::actual();
        let actual = datos.spec_ctrl.load(Ordering::Relaxed);
        let nuevo = if activo { actual | SSBD } else { actual & !SSBD };
        if nuevo == actual {
            return;
        }
        if c.ssbd {
            // SEGURIDAD: SSBD está anunciado; el resto del valor es el que ya
            // tenía esta CPU.
            unsafe { registros::escribir_msr(msr::SPEC_CTRL, nuevo | plan().ibrs_del_nucleo()) };
        } else {
            let ls_cfg = registros::leer_msr(msr::LS_CFG);
            let valor = if activo { ls_cfg | c.ssbd_ls_cfg } else { ls_cfg & !c.ssbd_ls_cfg };
            // SEGURIDAD: LS_CFG existe en las familias 15h a 17h y solo cambia
            // el bit que AMD documenta para apagar el salto de escrituras.
            unsafe { registros::escribir_msr(msr::LS_CFG, valor) };
        }
        datos.spec_ctrl.store(nuevo, Ordering::Relaxed);
    });
    Ok(())
}

/// Indica si SMAP está activo (las copias de usuario abren su ventana).
pub fn smap_activo() -> bool {
    SMAP_ACTIVO.load(Ordering::Relaxed)
}

/// Indica si las entradas limpian búferes con `verw` al volver a usuario.
pub fn limpia_con_verw() -> bool {
    LIMPIAR_CON_VERW.load(Ordering::Relaxed)
}
