//! VMX en bruto: números de MSR, codificación de los campos del VMCS, bits de
//! los controles, instrucciones y la entrada y salida del invitado en
//! ensamblador.
//!
//! Todo sale del Intel SDM, volumen 3 (I-060): campos en el apéndice B, MSR
//! de capacidades en el A, controles en 27.6 a 27.8, instrucciones en 33.

use core::arch::{asm, global_asm};
use core::mem::offset_of;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::cpu::gdt::SELECTOR_DATOS_NUCLEO;
use crate::cpu::registros;
use crate::memoria::DirFisica;

/// CPUID.1:ECX: VMX.
pub const CPUID_VMX: u32 = 1 << 5;

/// MSR de VMX y de las mitigaciones que usa la entrada.
pub mod msr_vmx {
    pub const FEATURE_CONTROL: u32 = 0x3A;
    pub const ARCH_CAPABILITIES: u32 = 0x10A;
    pub const FLUSH_CMD: u32 = 0x10B;
    pub const BASIC: u32 = 0x480;
    pub const MISC: u32 = 0x485;
    pub const CR0_FIXED0: u32 = 0x486;
    pub const CR0_FIXED1: u32 = 0x487;
    pub const CR4_FIXED0: u32 = 0x488;
    pub const CR4_FIXED1: u32 = 0x489;
    pub const SECUNDARIOS: u32 = 0x48B;
    pub const EPT_VPID: u32 = 0x48C;
    pub const PINES: u32 = 0x48D;
    pub const PRIMARIOS: u32 = 0x48E;
    pub const SALIDA: u32 = 0x48F;
    pub const ENTRADA: u32 = 0x490;
}

/// Bits de IA32_FEATURE_CONTROL.
pub mod feature_control {
    pub const TRABA: u64 = 1 << 0;
    pub const VMX_FUERA_DE_SMX: u64 = 1 << 2;
}

/// Bits de IA32_VMX_BASIC.
pub mod basic {
    pub const REVISION: u64 = 0x7FFF_FFFF;
    /// Las direcciones de las regiones se limitan a 32 bits.
    pub const DIRECCIONES_32: u64 = 1 << 48;
    pub const DESPLAZAMIENTO_TIPO_MEMORIA: u32 = 50;
    /// La salida de INS y OUTS da el tamaño de dirección y el segmento.
    pub const DETALLE_CADENAS: u64 = 1 << 54;
    /// Hay MSR de controles «true».
    pub const CONTROLES_TRUE: u64 = 1 << 55;
    /// Una excepción se inyecta con o sin código de error, sin mirar el vector.
    pub const CODIGO_LIBRE: u64 = 1 << 56;
}

/// Bits de IA32_VMX_MISC.
pub mod misc {
    pub const ACTIVIDAD_HLT: u64 = 1 << 6;
    /// Se puede inyectar un evento por software con largo 0.
    pub const LARGO_CERO: u64 = 1 << 30;
}

/// Bits de IA32_VMX_EPT_VPID_CAP.
pub mod ept_vpid {
    pub const NIVELES_4: u64 = 1 << 6;
    pub const NIVELES_5: u64 = 1 << 7;
    pub const TIPO_WB: u64 = 1 << 14;
    pub const HOJA_2M: u64 = 1 << 16;
    pub const HOJA_1G: u64 = 1 << 17;
    pub const INVEPT: u64 = 1 << 20;
    pub const ACCEDIDA_SUCIA: u64 = 1 << 21;
    pub const INVEPT_UNO: u64 = 1 << 25;
    pub const INVEPT_TODOS: u64 = 1 << 26;
    pub const INVVPID: u64 = 1 << 32;
    pub const INVVPID_UNO: u64 = 1 << 41;
    pub const INVVPID_TODOS: u64 = 1 << 42;
}

/// Bits de IA32_ARCH_CAPABILITIES.
pub mod arch_cap {
    pub const RDCL_NO: u64 = 1 << 0;
    pub const SIN_VACIAR_L1D: u64 = 1 << 3;
    pub const MDS_NO: u64 = 1 << 5;
    pub const TAA_NO: u64 = 1 << 8;
    pub const SBDR_SSDP_NO: u64 = 1 << 13;
    pub const FBSDP_NO: u64 = 1 << 14;
    pub const PSDP_NO: u64 = 1 << 15;
    /// VERW limpia los búferes de llenado.
    pub const FB_CLEAR: u64 = 1 << 17;
    pub const RFDS_NO: u64 = 1 << 27;
    /// VERW limpia los archivos de registros.
    pub const RFDS_CLEAR: u64 = 1 << 28;
    /// Cambiar el tamaño de una página de código no produce #MC.
    pub const CAMBIO_TAMANO_NO: u64 = 1 << 6;
}

/// Controles de ejecución por pin.
pub mod pines {
    pub const INTERRUPCION_EXTERNA: u32 = 1 << 0;
    pub const NMI: u32 = 1 << 3;
    pub const NMI_VIRTUALES: u32 = 1 << 5;
    pub const TEMPORIZADOR: u32 = 1 << 6;
    pub const INTERRUPCIONES_ENTREGADAS: u32 = 1 << 7;
}

/// Controles primarios de ejecución.
pub mod primarios {
    pub const VENTANA_INTERRUPCION: u32 = 1 << 2;
    pub const DESPLAZAMIENTO_TSC: u32 = 1 << 3;
    pub const HLT: u32 = 1 << 7;
    pub const INVLPG: u32 = 1 << 9;
    pub const MWAIT: u32 = 1 << 10;
    pub const RDPMC: u32 = 1 << 11;
    pub const RDTSC: u32 = 1 << 12;
    pub const CARGA_CR3: u32 = 1 << 15;
    pub const LECTURA_CR3: u32 = 1 << 16;
    pub const CARGA_CR8: u32 = 1 << 19;
    pub const LECTURA_CR8: u32 = 1 << 20;
    pub const TPR: u32 = 1 << 21;
    pub const VENTANA_NMI: u32 = 1 << 22;
    pub const MOV_DR: u32 = 1 << 23;
    pub const ES_INCONDICIONAL: u32 = 1 << 24;
    pub const MAPA_MSR: u32 = 1 << 28;
    pub const MONITOR: u32 = 1 << 29;
    pub const PAUSE: u32 = 1 << 30;
    pub const SECUNDARIOS: u32 = 1 << 31;
}

/// Controles secundarios de ejecución.
pub mod secundarios {
    pub const EPT: u32 = 1 << 1;
    pub const TABLAS: u32 = 1 << 2;
    pub const RDTSCP: u32 = 1 << 3;
    pub const VPID: u32 = 1 << 5;
    pub const WBINVD: u32 = 1 << 6;
    pub const SIN_RESTRICCIONES: u32 = 1 << 7;
    pub const REGISTROS_APIC: u32 = 1 << 8;
    pub const ENTREGA_VIRTUAL: u32 = 1 << 9;
    pub const INVPCID: u32 = 1 << 12;
    pub const ENCLS: u32 = 1 << 15;
}

/// Controles de salida.
pub mod salida_vmx {
    pub const GUARDAR_DEPURACION: u32 = 1 << 2;
    pub const ANFITRION_64: u32 = 1 << 9;
    pub const GUARDAR_PAT: u32 = 1 << 18;
    pub const CARGAR_PAT: u32 = 1 << 19;
    pub const GUARDAR_EFER: u32 = 1 << 20;
    pub const CARGAR_EFER: u32 = 1 << 21;
}

/// Controles de entrada.
pub mod entrada {
    pub const CARGAR_DEPURACION: u32 = 1 << 2;
    pub const INVITADO_IA32E: u32 = 1 << 9;
    pub const CARGAR_PAT: u32 = 1 << 14;
    pub const CARGAR_EFER: u32 = 1 << 15;
}

/// Bits del estado de interruptibilidad del invitado.
pub mod interruptibilidad {
    pub const STI: u32 = 1 << 0;
    pub const MOV_SS: u32 = 1 << 1;
    pub const NMI: u32 = 1 << 3;
    pub const SOMBRA: u32 = STI | MOV_SS;
}

/// Estado de actividad del invitado que no está detenido (1 = HLT).
pub mod actividad {
    pub const ACTIVO: u32 = 0;
}

/// Información de eventos (inyección, salida y vectorización).
pub mod info_evento {
    pub const VECTOR: u32 = 0xFF;
    pub const TIPO: u32 = 7 << 8;
    pub const TIPO_NMI: u32 = 2 << 8;
    pub const TIPO_EXCEPCION: u32 = 3 << 8;
    pub const TIPO_INTERRUPCION_SOFTWARE: u32 = 4 << 8;
    /// Excepción por software privilegiada (INT1).
    pub const TIPO_INT1: u32 = 5 << 8;
    /// Excepción por software (INT3, INTO).
    pub const TIPO_EXCEPCION_SOFTWARE: u32 = 6 << 8;
    pub const CON_CODIGO: u32 = 1 << 11;
    /// La salida ocurrió después de que IRET terminó el bloqueo de NMI.
    pub const NMI_DESBLOQUEADA: u32 = 1 << 12;
    pub const VALIDO: u32 = 1 << 31;
}

/// Bit del segmento inutilizable en los derechos de acceso.
pub const SEGMENTO_INUTILIZABLE: u32 = 1 << 16;
/// Bit BS de las excepciones de depuración pendientes.
pub const PENDIENTE_BS: u64 = 1 << 14;
/// El motivo de salida es un fallo de la entrada.
pub const FALLO_DE_ENTRADA: u32 = 1 << 31;

/// Codificación de los campos del VMCS (apéndice B).
pub mod campo {
    // 16 bits.
    pub const VPID: u32 = 0x0000;
    /// Selector de ES del invitado; siguen CS, SS, DS, FS, GS, LDTR y TR de dos en dos.
    pub const SELECTOR_ES: u32 = 0x0800;
    pub const ANFITRION_SELECTOR_ES: u32 = 0x0C00;
    pub const ANFITRION_SELECTOR_CS: u32 = 0x0C02;
    pub const ANFITRION_SELECTOR_SS: u32 = 0x0C04;
    pub const ANFITRION_SELECTOR_DS: u32 = 0x0C06;
    pub const ANFITRION_SELECTOR_FS: u32 = 0x0C08;
    pub const ANFITRION_SELECTOR_GS: u32 = 0x0C0A;
    pub const ANFITRION_SELECTOR_TR: u32 = 0x0C0C;
    // 64 bits.
    pub const MAPA_MSR: u32 = 0x2004;
    pub const SALIDA_GUARDAR_MSR: u32 = 0x2006;
    pub const SALIDA_CARGAR_MSR: u32 = 0x2008;
    pub const ENTRADA_CARGAR_MSR: u32 = 0x200A;
    pub const DESPLAZAMIENTO_TSC: u32 = 0x2010;
    pub const APIC_VIRTUAL: u32 = 0x2012;
    pub const EPTP: u32 = 0x201A;
    pub const MAPA_ENCLS: u32 = 0x202E;
    pub const DIRECCION_FISICA: u32 = 0x2400;
    pub const ENLACE: u32 = 0x2800;
    pub const DEBUGCTL: u32 = 0x2802;
    pub const PAT: u32 = 0x2804;
    pub const EFER: u32 = 0x2806;
    /// Siguen PDPTE1, PDPTE2 y PDPTE3 de dos en dos.
    pub const PDPTE0: u32 = 0x280A;
    pub const ANFITRION_PAT: u32 = 0x2C00;
    pub const ANFITRION_EFER: u32 = 0x2C02;
    // 32 bits.
    pub const PINES: u32 = 0x4000;
    pub const PRIMARIOS: u32 = 0x4002;
    pub const EXCEPCIONES: u32 = 0x4004;
    pub const PF_MASCARA: u32 = 0x4006;
    pub const PF_VALOR: u32 = 0x4008;
    pub const CANTIDAD_CR3: u32 = 0x400A;
    pub const CONTROLES_SALIDA: u32 = 0x400C;
    pub const SALIDA_CANTIDAD_GUARDAR: u32 = 0x400E;
    pub const SALIDA_CANTIDAD_CARGAR: u32 = 0x4010;
    pub const CONTROLES_ENTRADA: u32 = 0x4012;
    pub const ENTRADA_CANTIDAD_CARGAR: u32 = 0x4014;
    pub const EVENTO_INYECTADO: u32 = 0x4016;
    pub const CODIGO_INYECTADO: u32 = 0x4018;
    pub const LARGO_INYECTADO: u32 = 0x401A;
    pub const UMBRAL_TPR: u32 = 0x401C;
    pub const SECUNDARIOS: u32 = 0x401E;
    pub const ERROR_INSTRUCCION: u32 = 0x4400;
    pub const MOTIVO: u32 = 0x4402;
    pub const EVENTO_SALIDA: u32 = 0x4404;
    pub const CODIGO_SALIDA: u32 = 0x4406;
    pub const EVENTO_ORIGINAL: u32 = 0x4408;
    pub const CODIGO_ORIGINAL: u32 = 0x440A;
    pub const LARGO_INSTRUCCION: u32 = 0x440C;
    pub const DETALLE_INSTRUCCION: u32 = 0x440E;
    /// Siguen los demás segmentos como en los selectores.
    pub const LIMITE_ES: u32 = 0x4800;
    pub const LIMITE_GDTR: u32 = 0x4810;
    pub const LIMITE_IDTR: u32 = 0x4812;
    /// Siguen los demás segmentos como en los selectores.
    pub const DERECHOS_ES: u32 = 0x4814;
    pub const INTERRUPTIBILIDAD: u32 = 0x4824;
    pub const ACTIVIDAD: u32 = 0x4826;
    pub const SYSENTER_CS: u32 = 0x482A;
    pub const ANFITRION_SYSENTER_CS: u32 = 0x4C00;
    // Ancho natural.
    pub const MASCARA_CR0: u32 = 0x6000;
    pub const MASCARA_CR4: u32 = 0x6002;
    pub const SOMBRA_CR0: u32 = 0x6004;
    pub const SOMBRA_CR4: u32 = 0x6006;
    pub const CALIFICACION: u32 = 0x6400;
    pub const DIRECCION_LINEAL: u32 = 0x640A;
    pub const CR0: u32 = 0x6800;
    pub const CR3: u32 = 0x6802;
    pub const CR4: u32 = 0x6804;
    /// Siguen los demás segmentos como en los selectores.
    pub const BASE_ES: u32 = 0x6806;
    pub const BASE_GDTR: u32 = 0x6816;
    pub const BASE_IDTR: u32 = 0x6818;
    pub const DR7: u32 = 0x681A;
    pub const RSP: u32 = 0x681C;
    pub const RIP: u32 = 0x681E;
    pub const RFLAGS: u32 = 0x6820;
    pub const DEPURACION_PENDIENTE: u32 = 0x6822;
    pub const SYSENTER_ESP: u32 = 0x6824;
    pub const SYSENTER_EIP: u32 = 0x6826;
    pub const ANFITRION_CR0: u32 = 0x6C00;
    pub const ANFITRION_CR3: u32 = 0x6C02;
    pub const ANFITRION_CR4: u32 = 0x6C04;
    pub const ANFITRION_BASE_FS: u32 = 0x6C06;
    pub const ANFITRION_BASE_GS: u32 = 0x6C08;
    pub const ANFITRION_BASE_TR: u32 = 0x6C0A;
    pub const ANFITRION_BASE_GDTR: u32 = 0x6C0C;
    pub const ANFITRION_BASE_IDTR: u32 = 0x6C0E;
    pub const ANFITRION_SYSENTER_ESP: u32 = 0x6C10;
    pub const ANFITRION_SYSENTER_EIP: u32 = 0x6C12;
    pub const ANFITRION_RSP: u32 = 0x6C14;
    pub const ANFITRION_RIP: u32 = 0x6C16;
}

// --- Instrucciones ----------------------------------------------------------------

/// Cómo falló una instrucción de VMX.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FalloVmx {
    /// VMfailInvalid: sin VMCS actual, o puntero o revisión inválidos.
    Invalido,
    /// VMfailValid: el número de error está en el VMCS (`campo::ERROR_INSTRUCCION`).
    Valido,
}

fn resultado(cf: u8, zf: u8) -> Result<(), FalloVmx> {
    if cf != 0 {
        Err(FalloVmx::Invalido)
    } else if zf != 0 {
        Err(FalloVmx::Valido)
    } else {
        Ok(())
    }
}

/// Entra en operación VMX con la región de `region`.
///
/// # Seguridad
/// CR4.VMXE puesto, CR0 y CR4 con los bits fijos de VMX, FEATURE_CONTROL
/// trabado con VMX permitido, fuera de operación VMX e IF = 0; `region` es
/// una página propia con la revisión escrita que nadie más toca.
pub unsafe fn vmxon(region: DirFisica) -> Result<(), FalloVmx> {
    let (cf, zf): (u8, u8);
    // SEGURIDAD: por contrato de la función.
    unsafe {
        asm!("vmxon [{p}]", "setc {cf}", "setz {zf}", p = in(reg) &raw const region.0, cf = out(reg_byte) cf, zf = out(reg_byte) zf, options(nostack));
    }
    resultado(cf, zf)
}

/// Sale de operación VMX.
///
/// # Seguridad
/// En operación VMX; ningún VMCS queda activo que se vaya a usar sin VMPTRLD.
pub unsafe fn vmxoff() -> Result<(), FalloVmx> {
    let (cf, zf): (u8, u8);
    // SEGURIDAD: por contrato de la función.
    unsafe {
        asm!("vmxoff", "setc {cf}", "setz {zf}", cf = out(reg_byte) cf, zf = out(reg_byte) zf, options(nostack));
    }
    resultado(cf, zf)
}

/// Escribe en memoria el VMCS de `region` y lo deja sin lanzar.
///
/// # Seguridad
/// En operación VMX; `region` es una página de VMCS que no está activa en otra CPU.
pub unsafe fn vmclear(region: DirFisica) -> Result<(), FalloVmx> {
    let (cf, zf): (u8, u8);
    // SEGURIDAD: por contrato de la función.
    unsafe {
        asm!("vmclear [{p}]", "setc {cf}", "setz {zf}", p = in(reg) &raw const region.0, cf = out(reg_byte) cf, zf = out(reg_byte) zf, options(nostack));
    }
    resultado(cf, zf)
}

/// Hace actual el VMCS de `region`.
///
/// # Seguridad
/// Como `vmclear`, con la revisión escrita en la página.
pub unsafe fn vmptrld(region: DirFisica) -> Result<(), FalloVmx> {
    let (cf, zf): (u8, u8);
    // SEGURIDAD: por contrato de la función.
    unsafe {
        asm!("vmptrld [{p}]", "setc {cf}", "setz {zf}", p = in(reg) &raw const region.0, cf = out(reg_byte) cf, zf = out(reg_byte) zf, options(nostack));
    }
    resultado(cf, zf)
}

/// Lee un campo del VMCS actual (`None` si el procesador no lo tiene).
///
/// # Seguridad
/// En operación VMX, con IF = 0.
#[inline]
pub unsafe fn intentar_leer(campo: u32) -> Option<u64> {
    let valor: u64;
    let (cf, zf): (u8, u8);
    // SEGURIDAD: VMREAD solo lee el VMCS actual.
    unsafe {
        asm!(
            "vmread {valor}, {campo}", "setc {cf}", "setz {zf}",
            valor = out(reg) valor, campo = in(reg) u64::from(campo),
            cf = out(reg_byte) cf, zf = out(reg_byte) zf, options(nostack)
        );
    }
    resultado(cf, zf).ok().map(|()| valor)
}

/// Fallos de VMREAD y VMWRITE ya mostrados (se muestran los primeros).
static FALLOS_MOSTRADOS: AtomicU32 = AtomicU32::new(0);
const MAX_FALLOS_MOSTRADOS: u32 = 32;

#[cold]
fn mostrar_fallo(que: &str, campo: u32, valor: u64) {
    if FALLOS_MOSTRADOS.fetch_add(1, Ordering::Relaxed) >= MAX_FALLOS_MOSTRADOS {
        return;
    }
    // SEGURIDAD: quien llama está en operación VMX.
    let error = unsafe { intentar_leer(self::campo::ERROR_INSTRUCCION) };
    crate::error!(
        "virtualizacion: {} del campo {:#06x} del VMCS falló (valor {:#x}): {}",
        que,
        campo,
        valor,
        error.map_or("no hay VMCS actual", |e| texto_error(e as u32))
    );
}

/// Lee un campo del VMCS actual; si falla lo muestra y da 0.
///
/// # Seguridad
/// Como `intentar_leer`.
#[inline]
pub unsafe fn leer(campo: u32) -> u64 {
    // SEGURIDAD: por contrato de la función.
    match unsafe { intentar_leer(campo) } {
        Some(valor) => valor,
        None => {
            mostrar_fallo("VMREAD", campo, 0);
            0
        }
    }
}

/// Escribe un campo del VMCS actual; si falla lo muestra.
///
/// # Seguridad
/// En operación VMX, con IF = 0; un campo del anfitrión lleva el valor de esta CPU.
#[inline]
pub unsafe fn escribir(campo: u32, valor: u64) {
    let (cf, zf): (u8, u8);
    // SEGURIDAD: VMWRITE solo cambia el VMCS actual.
    unsafe {
        asm!(
            "vmwrite {campo}, {valor}", "setc {cf}", "setz {zf}",
            valor = in(reg) valor, campo = in(reg) u64::from(campo),
            cf = out(reg_byte) cf, zf = out(reg_byte) zf, options(nostack)
        );
    }
    if cf | zf != 0 {
        mostrar_fallo("VMWRITE", campo, valor);
    }
}

/// Descriptor de INVEPT e INVVPID (128 bits).
#[repr(C, align(16))]
struct DescriptorInvalidar([u64; 2]);

/// Qué invalida INVEPT.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Invept {
    /// Lo derivado de una tabla (su EPTP).
    Uno(u64),
    Todos,
}

/// Qué invalida INVVPID.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Invvpid {
    Uno(u16),
    /// Todo VPID distinto de 0.
    Todos,
}

/// Invalida traducciones derivadas de EPT en esta CPU.
///
/// # Seguridad
/// En operación VMX; el tipo está anunciado en EPT_VPID_CAP.
pub unsafe fn invept(que: Invept) -> Result<(), FalloVmx> {
    let (tipo, descriptor) = match que {
        Invept::Uno(eptp) => (1u64, DescriptorInvalidar([eptp, 0])),
        Invept::Todos => (2, DescriptorInvalidar([0, 0])),
    };
    let (cf, zf): (u8, u8);
    // SEGURIDAD: solo vacía traducciones; el descriptor vive durante la instrucción.
    unsafe {
        asm!(
            "invept {tipo}, [{d}]", "setc {cf}", "setz {zf}",
            tipo = in(reg) tipo, d = in(reg) &raw const descriptor,
            cf = out(reg_byte) cf, zf = out(reg_byte) zf, options(nostack)
        );
    }
    resultado(cf, zf)
}

/// Invalida traducciones etiquetadas con VPID en esta CPU.
///
/// # Seguridad
/// En operación VMX; el tipo está anunciado en EPT_VPID_CAP.
pub unsafe fn invvpid(que: Invvpid) -> Result<(), FalloVmx> {
    let (tipo, descriptor) = match que {
        Invvpid::Uno(vpid) => (1u64, DescriptorInvalidar([u64::from(vpid), 0])),
        Invvpid::Todos => (2, DescriptorInvalidar([0, 0])),
    };
    let (cf, zf): (u8, u8);
    // SEGURIDAD: solo vacía traducciones; el descriptor vive durante la instrucción.
    unsafe {
        asm!(
            "invvpid {tipo}, [{d}]", "setc {cf}", "setz {zf}",
            tipo = in(reg) tipo, d = in(reg) &raw const descriptor,
            cf = out(reg_byte) cf, zf = out(reg_byte) zf, options(nostack)
        );
    }
    resultado(cf, zf)
}

/// Texto de un error de instrucción de VMX (tabla 33-1).
pub fn texto_error(numero: u32) -> &'static str {
    match numero {
        1 => "VMCALL en operación raíz",
        2 => "VMCLEAR con dirección inválida",
        3 => "VMCLEAR con el puntero de VMXON",
        4 => "VMLAUNCH con un VMCS que no está limpio",
        5 => "VMRESUME con un VMCS que no se lanzó",
        6 => "VMRESUME después de VMXOFF",
        7 => "entrada con controles inválidos",
        8 => "entrada con estado del anfitrión inválido",
        9 => "VMPTRLD con dirección inválida",
        10 => "VMPTRLD con el puntero de VMXON",
        11 => "VMPTRLD con una revisión de VMCS incorrecta",
        12 => "campo del VMCS que el procesador no tiene",
        13 => "VMWRITE a un campo de solo lectura",
        15 => "VMXON en operación raíz",
        26 => "entrada con eventos bloqueados por MOV SS",
        28 => "operando inválido de INVEPT o INVVPID",
        _ => "error que el núcleo no conoce",
    }
}

/// Vacía la caché L1 de datos.
///
/// # Seguridad
/// CPUID.7:EDX[28] anuncia IA32_FLUSH_CMD.
#[inline]
pub unsafe fn vaciar_l1d() {
    // SEGURIDAD: el bit 0 de FLUSH_CMD solo escribe e invalida la L1 de datos.
    unsafe { registros::escribir_msr(msr_vmx::FLUSH_CMD, 1) };
}

// --- Entrada y salida del invitado (zona protegida) -------------------------------

/// Registros del invitado que el VMCS no tiene. El ensamblador usa estos
/// desplazamientos.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct RegistrosAsm {
    pub rax: u64,
    pub rbx: u64,
    pub rcx: u64,
    pub rdx: u64,
    pub rsi: u64,
    pub rdi: u64,
    pub rbp: u64,
    pub r8: u64,
    pub r9: u64,
    pub r10: u64,
    pub r11: u64,
    pub r12: u64,
    pub r13: u64,
    pub r14: u64,
    pub r15: u64,
    pub cr2: u64,
}

/// Cómo terminó `correr`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Corrida {
    /// Hubo salida (o fallo de entrada con motivo en el VMCS).
    Salio,
    /// VMLAUNCH o VMRESUME falló y no se entró.
    NoEntro(FalloVmx),
    /// No se pudo escribir en el VMCS a dónde volver; no se intentó entrar.
    SinRetorno,
}

unsafe extern "C" {
    /// Corre el invitado del VMCS actual hasta la próxima salida.
    ///
    /// Con IF = 0. Escribe RSP y RIP del anfitrión en el VMCS, carga CR2 y
    /// los registros de `registros`, limpia los búferes con VERW si `verw`
    /// no es 0 y ejecuta VMRESUME (`lanzada` distinto de 0) o VMLAUNCH. Al
    /// salir guarda los registros y CR2 del invitado, los borra de la CPU y
    /// llena el RSB. Devuelve 0 (salida), 1 (VMfailInvalid), 2 (VMfailValid)
    /// o 3 (no se pudo escribir RSP o RIP del anfitrión).
    fn nuvarok_vmx_correr(registros: *mut RegistrosAsm, lanzada: u64, verw: u64) -> u64;
}

/// Corre el invitado del VMCS actual hasta la próxima salida.
///
/// # Seguridad
/// En operación VMX e IF = 0; el VMCS actual lo armó el núcleo, con todo el
/// estado del anfitrión de esta CPU salvo RSP y RIP; `lanzada` dice si ya
/// se lanzó desde el último VMCLEAR.
#[inline]
pub unsafe fn correr(registros: &mut RegistrosAsm, lanzada: bool, verw: bool) -> Corrida {
    // Con la pila sombra apagada: el llenado del RSB deja llamadas sin
    // retorno, y S_CET en 0 sirve igual al invitado y a la salida, que no
    // cambian CET (los controles «load CET state» no se usan).
    // SEGURIDAD: condiciones garantizadas por quien llama.
    let r = crate::cpu::pila_sombra::sin_pila_sombra(|| unsafe {
        nuvarok_vmx_correr(registros, u64::from(lanzada), u64::from(verw))
    });
    match r {
        0 => Corrida::Salio,
        1 => Corrida::NoEntro(FalloVmx::Invalido),
        2 => Corrida::NoEntro(FalloVmx::Valido),
        _ => Corrida::SinRetorno,
    }
}

// Zona protegida «entrada-salida-invitado» (declaración `virtualizacion`).
// Marco de la pila: [0] registros, [8] lanzada, [16] verw, [24] resultado
// (byte 24 = CF, byte 25 = ZF), [32] selector para VERW, [40] rdi del invitado.
global_asm!(
    r#"
    .pushsection .text.nuvarok_vmx, "ax"
    .balign 16
    .globl nuvarok_vmx_correr
    .type nuvarok_vmx_correr, @function
nuvarok_vmx_correr:
    pushq %rbp
    pushq %rbx
    pushq %r12
    pushq %r13
    pushq %r14
    pushq %r15
    subq $48, %rsp
    movq %rdi, (%rsp)
    movq %rsi, 8(%rsp)
    movq %rdx, 16(%rsp)
    movq $0, 24(%rsp)
    movq ${selector}, 32(%rsp)
    movq $0, 40(%rsp)

    /* A dónde vuelve la salida. Si no se puede escribir, no se entra. */
    movl ${campo_rsp}, %ecx
    movq %rsp, %rax
    vmwrite %rax, %rcx
    jbe .Lnuvarok_vmx_sin_retorno
    movl ${campo_rip}, %ecx
    leaq .Lnuvarok_vmx_salida(%rip), %rax
    vmwrite %rax, %rcx
    jbe .Lnuvarok_vmx_sin_retorno

    movq {cr2}(%rdi), %rax
    movq %cr2, %rcx
    cmpq %rax, %rcx
    je .Lnuvarok_vmx_cr2_igual
    movq %rax, %cr2
.Lnuvarok_vmx_cr2_igual:

    movq {rax}(%rdi), %rax
    movq {rbx}(%rdi), %rbx
    movq {rcx}(%rdi), %rcx
    movq {rdx}(%rdi), %rdx
    movq {rsi}(%rdi), %rsi
    movq {rbp}(%rdi), %rbp
    movq {r8}(%rdi), %r8
    movq {r9}(%rdi), %r9
    movq {r10}(%rdi), %r10
    movq {r11}(%rdi), %r11
    movq {r12}(%rdi), %r12
    movq {r13}(%rdi), %r13
    movq {r14}(%rdi), %r14
    movq {r15}(%rdi), %r15
    movq {rdi}(%rdi), %rdi

    /* Desde aquí solo la pila: los registros ya son del invitado. */
    cmpq $0, 16(%rsp)
    je .Lnuvarok_vmx_sin_verw
    verw 32(%rsp)
.Lnuvarok_vmx_sin_verw:
    cmpq $0, 8(%rsp)
    jne .Lnuvarok_vmx_reanudar
    vmlaunch
    jmp .Lnuvarok_vmx_no_entro
.Lnuvarok_vmx_reanudar:
    vmresume
.Lnuvarok_vmx_no_entro:
    setc 24(%rsp)
    setz 25(%rsp)

    /* La salida llega aquí con RSP del anfitrión y RFLAGS = 2. */
.Lnuvarok_vmx_salida:
    movq %rdi, 40(%rsp)
    movq (%rsp), %rdi
    movq %rax, {rax}(%rdi)
    movq %rbx, {rbx}(%rdi)
    movq %rcx, {rcx}(%rdi)
    movq %rdx, {rdx}(%rdi)
    movq %rsi, {rsi}(%rdi)
    movq %rbp, {rbp}(%rdi)
    movq %r8, {r8}(%rdi)
    movq %r9, {r9}(%rdi)
    movq %r10, {r10}(%rdi)
    movq %r11, {r11}(%rdi)
    movq %r12, {r12}(%rdi)
    movq %r13, {r13}(%rdi)
    movq %r14, {r14}(%rdi)
    movq %r15, {r15}(%rdi)
    movq 40(%rsp), %rax
    movq %rax, {rdi}(%rdi)
    movq %cr2, %rax
    movq %rax, {cr2}(%rdi)

    /* Ningún valor del invitado queda en un registro ni en la pila. */
    xorl %eax, %eax
    movq %rax, 40(%rsp)
    xorl %ebx, %ebx
    xorl %ecx, %ecx
    xorl %edx, %edx
    xorl %esi, %esi
    xorl %edi, %edi
    xorl %ebp, %ebp
    xorl %r8d, %r8d
    xorl %r9d, %r9d
    xorl %r10d, %r10d
    xorl %r11d, %r11d
    xorl %r12d, %r12d
    xorl %r13d, %r13d
    xorl %r14d, %r14d
    xorl %r15d, %r15d

    /* Llena el RSB con 32 retornos que caen en trampas de especulación,
       antes de cualquier `ret`; el LFENCE cierra también PBRSB. */
    movl $16, %ecx
.Lnuvarok_vmx_rsb_par:
    call .Lnuvarok_vmx_rsb_primero
.Lnuvarok_vmx_rsb_trampa1:
    pause
    lfence
    jmp .Lnuvarok_vmx_rsb_trampa1
.Lnuvarok_vmx_rsb_primero:
    call .Lnuvarok_vmx_rsb_segundo
.Lnuvarok_vmx_rsb_trampa2:
    pause
    lfence
    jmp .Lnuvarok_vmx_rsb_trampa2
.Lnuvarok_vmx_rsb_segundo:
    decl %ecx
    jnz .Lnuvarok_vmx_rsb_par
    addq $256, %rsp
    lfence

    /* 0 = salió, 1 = CF (sin VMCS válido), 2 = ZF (con número de error). */
    movzbl 24(%rsp), %eax
    movzbl 25(%rsp), %ecx
    leal (%rax,%rcx,2), %eax
.Lnuvarok_vmx_fin:
    addq $48, %rsp
    popq %r15
    popq %r14
    popq %r13
    popq %r12
    popq %rbx
    popq %rbp
    ret
.Lnuvarok_vmx_sin_retorno:
    movl $3, %eax
    jmp .Lnuvarok_vmx_fin
    .size nuvarok_vmx_correr, . - nuvarok_vmx_correr
    .popsection
    "#,
    selector = const SELECTOR_DATOS_NUCLEO,
    campo_rsp = const campo::ANFITRION_RSP,
    campo_rip = const campo::ANFITRION_RIP,
    rax = const offset_of!(RegistrosAsm, rax),
    rbx = const offset_of!(RegistrosAsm, rbx),
    rcx = const offset_of!(RegistrosAsm, rcx),
    rdx = const offset_of!(RegistrosAsm, rdx),
    rsi = const offset_of!(RegistrosAsm, rsi),
    rdi = const offset_of!(RegistrosAsm, rdi),
    rbp = const offset_of!(RegistrosAsm, rbp),
    r8 = const offset_of!(RegistrosAsm, r8),
    r9 = const offset_of!(RegistrosAsm, r9),
    r10 = const offset_of!(RegistrosAsm, r10),
    r11 = const offset_of!(RegistrosAsm, r11),
    r12 = const offset_of!(RegistrosAsm, r12),
    r13 = const offset_of!(RegistrosAsm, r13),
    r14 = const offset_of!(RegistrosAsm, r14),
    r15 = const offset_of!(RegistrosAsm, r15),
    cr2 = const offset_of!(RegistrosAsm, cr2),
    options(att_syntax)
);
