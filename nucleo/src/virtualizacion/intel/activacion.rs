//! Detección de VT-x y operación VMX en cada CPU: encendido, suspensión,
//! apagado, VMCS actual y qué limpia cada CPU antes de entrar a un invitado.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use comun::llamadas::Error;

use super::super::numeracion;
use super::super::respaldo::Capacidades;
use super::vmx::{
    self, FalloVmx, Invept, Invvpid, arch_cap, basic, ept_vpid, feature_control, misc, msr_vmx, pines, primarios,
    salida_vmx, secundarios,
};
use crate::cpu::registros::{self, cpuid, cr0, cr4};
use crate::cpu::{MAX_CPUS, PorCpu, caracteristicas, percpu};
use crate::memoria::fisica;
use crate::memoria::{DirFisica, fisica_a_virtual};
use crate::sinc::Una;

/// Lo que ofrece VT-x en esta máquina y los controles con que se usa.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Soporte {
    /// Revisión del VMCS, para sus páginas.
    pub revision: u32,
    /// Controles fijos: lo que el núcleo exige, lo opcional que hay y lo que
    /// el procesador obliga.
    pub pines: u32,
    pub primarios: u32,
    pub secundarios: u32,
    pub salida: u32,
    pub entrada: u32,
    /// Controles primarios y secundarios que pueden valer 1.
    pub primarios_posibles: u32,
    pub secundarios_posibles: u32,
    /// Niveles de EPT: 4 o 5.
    pub niveles_ept: u32,
    pub bits_fisicos: u32,
    pub hojas_2m: bool,
    pub hojas_1g: bool,
    /// EPT marca páginas accedidas y sucias.
    pub accedida_sucia: bool,
    pub invept_uno: bool,
    pub invept_todos: bool,
    /// Hay VPID, con INVVPID de un contexto o de todos.
    pub vpid: bool,
    pub invvpid_uno: bool,
    /// El invitado puede quedar detenido en HLT dentro de VMX.
    pub actividad_hlt: bool,
    /// Un evento por software se puede inyectar con largo 0.
    pub largo_cero: bool,
    /// Una excepción se inyecta con o sin código, sin mirar el vector.
    pub codigo_libre: bool,
    /// Bits de CR0 y CR4 obligados a 1 en operación VMX.
    pub cr0_fijos: u64,
    pub cr4_fijos: u64,
    /// Bits de CR4 que pueden valer 1 en operación VMX.
    pub cr4_posibles: u64,
    /// APICv (registros del APIC y entrega virtual de interrupciones).
    pub apicv: bool,
    pub temporizador: bool,
    pub spec_ctrl: bool,
    pub bits_spec_ctrl: u64,
}

/// Motivo por el que no hay virtualización.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Falta {
    /// FEATURE_CONTROL está trabado sin permitir VMX.
    ApagadoPorFirmware,
    /// Falta algo que el núcleo exige.
    SinCaracteristica(&'static str),
    /// Faltan controles que el núcleo exige: cuáles MSR y bits.
    SinControles { grupo: &'static str, bits: u32 },
}

static SOPORTE: Una<Result<Soporte, Falta>> = Una::new();
/// VMX funciona en todas las CPU que arrancaron.
static HABILITADA: AtomicBool = AtomicBool::new(false);
/// Alguna CPU puede dar #MC al cambiar el tamaño de una página de código.
static CODIGO_GRANDE_PELIGROSO: AtomicBool = AtomicBool::new(false);

/// Estado de VMX de una CPU. Lo escribe solo su propia CPU con interrupciones apagadas.
struct CpuVmx {
    /// En operación VMX.
    activa: AtomicBool,
    /// Página de VMXON (0 = sin reservar).
    region: AtomicU64,
    /// VMCS actual (0 = ninguno).
    vmcs: AtomicU64,
    /// Sube cada vez que la CPU vuelve a operación VMX: lo lanzado antes ya no lo está.
    epoca: AtomicU64,
    vaciar_l1d: AtomicBool,
    limpiar_con_verw: AtomicBool,
}

impl CpuVmx {
    const VACIA: CpuVmx = CpuVmx {
        activa: AtomicBool::new(false),
        region: AtomicU64::new(0),
        vmcs: AtomicU64::new(0),
        epoca: AtomicU64::new(0),
        vaciar_l1d: AtomicBool::new(false),
        limpiar_con_verw: AtomicBool::new(false),
    };
}

static CPUS: PorCpu<CpuVmx> = PorCpu([const { CpuVmx::VACIA }; MAX_CPUS]);

/// CPUID anuncia VMX.
pub fn anunciada() -> bool {
    cpuid(1, 0).ecx & vmx::CPUID_VMX != 0
}

/// Ajusta un grupo de controles a su MSR «true»: 31:0 son los obligados a 1
/// y 63:32 los que pueden valer 1.
fn ajustar(grupo: &'static str, msr: u32, exigidos: u32, opcionales: u32) -> Result<u32, Falta> {
    let valor = registros::leer_msr(msr);
    let obligados = valor as u32;
    let permitidos = (valor >> 32) as u32;
    if exigidos & !permitidos != 0 {
        return Err(Falta::SinControles { grupo, bits: exigidos & !permitidos });
    }
    Ok(exigidos | (opcionales & permitidos) | obligados)
}

fn detectar() -> Result<Soporte, Falta> {
    let c = caracteristicas();
    let control = registros::leer_msr(msr_vmx::FEATURE_CONTROL);
    if control & feature_control::TRABA != 0 && control & feature_control::VMX_FUERA_DE_SMX == 0 {
        return Err(Falta::ApagadoPorFirmware);
    }
    let basico = registros::leer_msr(msr_vmx::BASIC);
    if basico & basic::CONTROLES_TRUE == 0 {
        return Err(Falta::SinCaracteristica("los MSR de controles «true» (VMX_BASIC bit 55)"));
    }
    if basico & basic::DETALLE_CADENAS == 0 {
        return Err(Falta::SinCaracteristica("el detalle de INS y OUTS en la salida (VMX_BASIC bit 54)"));
    }
    if basico & basic::DIRECCIONES_32 != 0 {
        return Err(Falta::SinCaracteristica("regiones de VMX en cualquier dirección (VMX_BASIC bit 48)"));
    }
    if (basico >> basic::DESPLAZAMIENTO_TIPO_MEMORIA) & 0xF != 6 {
        return Err(Falta::SinCaracteristica("VMCS en memoria con caché normal (VMX_BASIC bits 53:50)"));
    }
    let pines = ajustar(
        "por pin",
        msr_vmx::PINES,
        pines::INTERRUPCION_EXTERNA | pines::NMI | pines::NMI_VIRTUALES,
        0,
    )?;
    // CR3 y CR8 salen solo si se piden; tienen que poder valer 0.
    let primarios = ajustar(
        "primarios",
        msr_vmx::PRIMARIOS,
        primarios::DESPLAZAMIENTO_TSC
            | primarios::MWAIT
            | primarios::RDPMC
            | primarios::TPR
            | primarios::MOV_DR
            | primarios::ES_INCONDICIONAL
            | primarios::MAPA_MSR
            | primarios::MONITOR
            | primarios::SECUNDARIOS,
        0,
    )?;
    if primarios & (primarios::CARGA_CR3 | primarios::LECTURA_CR3) != 0 {
        return Err(Falta::SinCaracteristica("dejar CR3 al invitado sin salir"));
    }
    let mut opcionales = secundarios::ENCLS;
    if c.rdtscp || c.rdpid {
        opcionales |= secundarios::RDTSCP;
    }
    if c.invpcid {
        opcionales |= secundarios::INVPCID;
    }
    let mut secundarios = ajustar(
        "secundarios",
        msr_vmx::SECUNDARIOS,
        secundarios::EPT | secundarios::SIN_RESTRICCIONES | secundarios::WBINVD,
        opcionales | secundarios::VPID,
    )?;
    let salida = ajustar(
        "de salida",
        msr_vmx::SALIDA,
        salida_vmx::GUARDAR_DEPURACION
            | salida_vmx::ANFITRION_64
            | salida_vmx::GUARDAR_PAT
            | salida_vmx::CARGAR_PAT
            | salida_vmx::GUARDAR_EFER
            | salida_vmx::CARGAR_EFER,
        0,
    )?;
    let entrada = ajustar(
        "de entrada",
        msr_vmx::ENTRADA,
        vmx::entrada::CARGAR_DEPURACION | vmx::entrada::CARGAR_PAT | vmx::entrada::CARGAR_EFER,
        0,
    )?;

    let ept = registros::leer_msr(msr_vmx::EPT_VPID);
    if ept & ept_vpid::NIVELES_4 == 0 || ept & ept_vpid::TIPO_WB == 0 {
        return Err(Falta::SinCaracteristica("EPT de 4 niveles con caché normal"));
    }
    if ept & ept_vpid::INVEPT == 0 || ept & (ept_vpid::INVEPT_UNO | ept_vpid::INVEPT_TODOS) == 0 {
        return Err(Falta::SinCaracteristica("INVEPT"));
    }
    let vpid = secundarios & secundarios::VPID != 0
        && ept & ept_vpid::INVVPID != 0
        && ept & ept_vpid::INVVPID_TODOS != 0;
    if !vpid {
        secundarios &= !secundarios::VPID;
    }
    let datos = registros::leer_msr(msr_vmx::MISC);
    let secundarios_posibles = (registros::leer_msr(msr_vmx::SECUNDARIOS) >> 32) as u32;
    let permitidos_pines = (registros::leer_msr(msr_vmx::PINES) >> 32) as u32;
    let apicv = secundarios::REGISTROS_APIC | secundarios::ENTREGA_VIRTUAL;
    let hoja7 = if c.hoja_maxima >= 7 { cpuid(7, 0).edx } else { 0 };
    let mut bits_spec_ctrl = 0;
    if hoja7 & EDX7_IBRS_IBPB != 0 {
        bits_spec_ctrl |= 1 << 0;
    }
    if hoja7 & EDX7_STIBP != 0 {
        bits_spec_ctrl |= 1 << 1;
    }
    if hoja7 & EDX7_SSBD != 0 {
        bits_spec_ctrl |= 1 << 2;
    }
    let bits_fisicos = u32::from(c.bits_fisicos).min(52);
    Ok(Soporte {
        revision: (basico & basic::REVISION) as u32,
        pines,
        primarios,
        secundarios,
        salida,
        entrada,
        primarios_posibles: (registros::leer_msr(msr_vmx::PRIMARIOS) >> 32) as u32,
        secundarios_posibles,
        niveles_ept: if ept & ept_vpid::NIVELES_5 != 0 && bits_fisicos > 48 { 5 } else { 4 },
        bits_fisicos,
        hojas_2m: ept & ept_vpid::HOJA_2M != 0,
        hojas_1g: ept & ept_vpid::HOJA_1G != 0,
        accedida_sucia: ept & ept_vpid::ACCEDIDA_SUCIA != 0,
        invept_uno: ept & ept_vpid::INVEPT_UNO != 0,
        invept_todos: ept & ept_vpid::INVEPT_TODOS != 0,
        vpid,
        invvpid_uno: ept & ept_vpid::INVVPID_UNO != 0,
        actividad_hlt: datos & misc::ACTIVIDAD_HLT != 0,
        largo_cero: datos & misc::LARGO_CERO != 0,
        codigo_libre: basico & basic::CODIGO_LIBRE != 0,
        cr0_fijos: registros::leer_msr(msr_vmx::CR0_FIXED0),
        cr4_fijos: registros::leer_msr(msr_vmx::CR4_FIXED0),
        cr4_posibles: registros::leer_msr(msr_vmx::CR4_FIXED1),
        apicv: secundarios_posibles & apicv == apicv && permitidos_pines & pines::INTERRUPCIONES_ENTREGADAS != 0,
        temporizador: permitidos_pines & pines::TEMPORIZADOR != 0,
        spec_ctrl: bits_spec_ctrl != 0,
        bits_spec_ctrl,
    })
}

/// CPUID.7.0:EDX.
const EDX7_MD_CLEAR: u32 = 1 << 10;
const EDX7_IBRS_IBPB: u32 = 1 << 26;
const EDX7_STIBP: u32 = 1 << 27;
const EDX7_L1D_FLUSH: u32 = 1 << 28;
const EDX7_ARCH_CAPABILITIES: u32 = 1 << 29;
const EDX7_SSBD: u32 = 1 << 31;
/// CPUID.7.0:EBX: RTM.
const EBX7_RTM: u32 = 1 << 11;

/// Decide qué limpia esta CPU antes de cada entrada (L1TF, MDS, TAA, MMIO y RFDS).
fn decidir_mitigaciones(datos: &CpuVmx, cpu: usize) {
    let hoja7 = if caracteristicas().hoja_maxima >= 7 { cpuid(7, 0) } else { Default::default() };
    let (ebx, edx) = (hoja7.ebx, hoja7.edx);
    let cap = if edx & EDX7_ARCH_CAPABILITIES != 0 { registros::leer_msr(msr_vmx::ARCH_CAPABILITIES) } else { 0 };

    let con_l1tf = cap & (arch_cap::RDCL_NO | arch_cap::SIN_VACIAR_L1D) == 0;
    let puede = edx & EDX7_L1D_FLUSH != 0;
    if con_l1tf && !puede {
        crate::aviso!(
            "virtualizacion: CPU {}: el procesador no declara estar a salvo de L1TF ni tiene la orden de vaciar la L1 de datos: \
             un invitado podría leer datos del anfitrión que queden en ella (lo arregla un microcódigo nuevo)",
            cpu
        );
    }
    datos.vaciar_l1d.store(con_l1tf && puede, Ordering::Relaxed);

    let sin_mmio = arch_cap::SBDR_SSDP_NO | arch_cap::FBSDP_NO | arch_cap::PSDP_NO;
    let md_clear = edx & EDX7_MD_CLEAR != 0;
    let verw = (md_clear && cap & arch_cap::MDS_NO == 0)
        || (md_clear && ebx & EBX7_RTM != 0 && cap & arch_cap::TAA_NO == 0)
        || (cap & arch_cap::FB_CLEAR != 0 && cap & sin_mmio != sin_mmio)
        || (cap & arch_cap::RFDS_CLEAR != 0 && cap & arch_cap::RFDS_NO == 0);
    datos.limpiar_con_verw.store(verw, Ordering::Relaxed);

    if cap & arch_cap::CAMBIO_TAMANO_NO == 0 {
        CODIGO_GRANDE_PELIGROSO.store(true, Ordering::Relaxed);
    }
}

fn describir(falta: Falta) {
    match falta {
        Falta::ApagadoPorFirmware => crate::aviso!(
            "virtualizacion: el firmware apagó VT-x (IA32_FEATURE_CONTROL trabado sin permitir VMX); se enciende en la configuración del \
             firmware (Intel Virtualization Technology). Las llamadas de máquinas virtuales devuelven NoSoportado"
        ),
        Falta::SinCaracteristica(que) => crate::aviso!(
            "virtualizacion: hay VT-x pero falta {}, que el núcleo exige; las llamadas de máquinas virtuales devuelven NoSoportado",
            que
        ),
        Falta::SinControles { grupo, bits } => crate::aviso!(
            "virtualizacion: hay VT-x pero a los controles {} les faltan los bits {:#010x}, que el núcleo exige{}; las llamadas de máquinas \
             virtuales devuelven NoSoportado",
            grupo,
            bits,
            if grupo == "secundarios" && bits & secundarios::SIN_RESTRICCIONES != 0 {
                " (falta el huésped sin restricciones: no se puede correr el modo real)"
            } else {
                ""
            }
        ),
    }
}

/// Enciende VMX en la CPU que ejecuta. Se llama en cada CPU después de `cpu`
/// y `memoria`; si ya está encendido no hace nada.
pub fn iniciar_cpu() {
    let cpu = percpu::indice();
    let datos = &CPUS.0[cpu];
    if datos.activa.load(Ordering::Acquire) {
        return;
    }
    let soporte = SOPORTE.obtener_o_iniciar(|| {
        let resultado = detectar();
        match resultado {
            Ok(s) => {
                crate::info!(
                    "virtualizacion: VT-x rev. {:#x}, EPT de {} niveles (2 MiB {}, 1 GiB {}, A/D {}), VPID {}, huésped sin restricciones sí",
                    s.revision,
                    s.niveles_ept,
                    si_no(s.hojas_2m),
                    si_no(s.hojas_1g),
                    si_no(s.accedida_sucia),
                    si_no(s.vpid)
                );
                crate::info!(
                    "virtualizacion: SPEC_CTRL {} (bits {:#x}), APICv {} (no se usa: el controlador de interrupciones lo lleva el programa), \
                     temporizador de expropiación {} (no se usa)",
                    si_no(s.spec_ctrl),
                    s.bits_spec_ctrl,
                    si_no(s.apicv),
                    si_no(s.temporizador)
                );
                HABILITADA.store(true, Ordering::Release);
            }
            Err(falta) => describir(falta),
        }
        resultado
    });
    let Ok(soporte) = soporte else {
        return;
    };
    // Cada CPU comprueba lo suyo: en un procesador híbrido, o con un
    // firmware que las prepara distinto, no tienen por qué ser iguales.
    match detectar() {
        Ok(propio) if propio == *soporte => {}
        Ok(propio) => {
            crate::error!("virtualizacion: CPU {}: VT-x distinto del de la primera CPU: {:?} frente a {:?}", cpu, propio, soporte);
            HABILITADA.store(false, Ordering::Release);
            return;
        }
        Err(falta) => {
            crate::error!("virtualizacion: CPU {}: no tiene el VT-x de la primera CPU", cpu);
            describir(falta);
            HABILITADA.store(false, Ordering::Release);
            return;
        }
    }
    decidir_mitigaciones(datos, cpu);
    if datos.region.load(Ordering::Relaxed) == 0 {
        match fisica::reservar_pagina_cero() {
            Ok(dir) => datos.region.store(dir.0, Ordering::Relaxed),
            Err(error) => {
                crate::error!("virtualizacion: CPU {}: sin página para VMXON: {}", cpu, error.nombre());
                HABILITADA.store(false, Ordering::Release);
                return;
            }
        }
    }
    if !registros::sin_interrupciones(|| encender(datos, soporte, cpu)) {
        HABILITADA.store(false, Ordering::Release);
    }
}

fn si_no(valor: bool) -> &'static str {
    if valor { "sí" } else { "no" }
}

/// Escribe la revisión en la primera palabra de una página de VMXON o de VMCS.
pub fn escribir_revision(pagina: DirFisica, revision: u32) {
    // SEGURIDAD: página propia de quien llama (RAM del mapa directo, alineada
    // a 4 KiB) que ninguna CPU tiene activa.
    unsafe { fisica_a_virtual(pagina).cast::<u32>().write_volatile(revision) };
}

/// Entra en operación VMX en esta CPU con el TLB de los invitados vacío.
/// Con interrupciones apagadas. Si no puede, lo muestra y da `false`.
fn encender(datos: &CpuVmx, soporte: &Soporte, cpu: usize) -> bool {
    let region = DirFisica(datos.region.load(Ordering::Relaxed));
    let control = registros::leer_msr(msr_vmx::FEATURE_CONTROL);
    if control & feature_control::TRABA == 0 {
        // SEGURIDAD: sin la traba el MSR se puede escribir; se permite VMX
        // fuera de SMX y se traba, que es lo que exige VMXON.
        unsafe {
            registros::escribir_msr(
                msr_vmx::FEATURE_CONTROL,
                control | feature_control::VMX_FUERA_DE_SMX | feature_control::TRABA,
            );
        }
    } else if control & feature_control::VMX_FUERA_DE_SMX == 0 {
        describir(Falta::ApagadoPorFirmware);
        return false;
    }
    let cr0_actual = registros::leer_cr0();
    let cr4_nuevo = registros::leer_cr4() | cr4::VMXE;
    let cr0_posibles = registros::leer_msr(msr_vmx::CR0_FIXED1);
    if cr0_actual & soporte.cr0_fijos != soporte.cr0_fijos
        || cr0_actual & !cr0_posibles != 0
        || cr4_nuevo & soporte.cr4_fijos != soporte.cr4_fijos
        || cr4_nuevo & !soporte.cr4_posibles != 0
    {
        crate::error!(
            "virtualizacion: CPU {}: CR0 {:#x} o CR4 {:#x} no sirven en operación VMX (CR0 fijos {:#x} posibles {:#x}, CR4 fijos {:#x} posibles {:#x})",
            cpu,
            cr0_actual,
            cr4_nuevo,
            soporte.cr0_fijos,
            cr0_posibles,
            soporte.cr4_fijos,
            soporte.cr4_posibles
        );
        return false;
    }
    escribir_revision(region, soporte.revision);
    // SEGURIDAD: el procesador anuncia VMX; VMXE solo habilita sus instrucciones.
    unsafe { registros::escribir_cr4(cr4_nuevo) };
    // SEGURIDAD: VMXE puesto, bits fijos y FEATURE_CONTROL comprobados, región
    // propia con su revisión, IF = 0 y la CPU fuera de operación VMX.
    if let Err(fallo) = unsafe { vmx::vmxon(region) } {
        crate::error!("virtualizacion: CPU {}: VMXON falló ({:?}) con la región {:#x}", cpu, fallo, region.0);
        // SEGURIDAD: fuera de operación VMX, VMXE se puede quitar.
        unsafe { registros::escribir_cr4(cr4_nuevo & !cr4::VMXE) };
        return false;
    }
    // Sin INVEPT de todos, cada procesador virtual vacía lo de su tabla en su
    // primera entrada después de esto (`epoca`).
    // SEGURIDAD: en operación VMX; tipos anunciados.
    let vaciado = unsafe {
        let ept = if soporte.invept_todos { vmx::invept(Invept::Todos) } else { Ok(()) };
        let vpid = if soporte.vpid { vmx::invvpid(Invvpid::Todos) } else { Ok(()) };
        ept.and(vpid)
    };
    if let Err(fallo) = vaciado {
        crate::error!("virtualizacion: CPU {}: no se pudo vaciar el TLB de los invitados ({:?})", cpu, fallo);
    }
    numeracion::renovar(cpu);
    datos.vmcs.store(0, Ordering::Relaxed);
    datos.epoca.fetch_add(1, Ordering::Relaxed);
    datos.activa.store(true, Ordering::Release);
    true
}

/// Saca a esta CPU de operación VMX. Devuelve el VMCS que era actual, ya
/// escrito en memoria (0 = ninguno). Con interrupciones apagadas.
fn apagar(datos: &CpuVmx) -> u64 {
    // Primero se marca: nadie debe volver a usar VMX aunque esto se interrumpa.
    if !datos.activa.swap(false, Ordering::AcqRel) {
        return 0;
    }
    let actual = datos.vmcs.swap(0, Ordering::Relaxed);
    // SEGURIDAD: la CPU estaba en operación VMX con ese VMCS activo solo en
    // ella; fuera de VMX, VMXE se puede quitar.
    unsafe {
        if actual != 0 {
            let _ = vmx::vmclear(DirFisica(actual));
        }
        let _ = vmx::vmxoff();
        registros::escribir_cr4(registros::leer_cr4() & !cr4::VMXE);
    }
    actual
}

/// VMCS que hay que volver a cargar en cada CPU al reanudar.
static POR_REANUDAR: PorCpu<AtomicU64> = PorCpu([const { AtomicU64::new(0) }; MAX_CPUS]);
/// CPU que estaban en operación VMX al suspender.
static SUSPENDIDA: PorCpu<AtomicBool> = PorCpu([const { AtomicBool::new(false) }; MAX_CPUS]);

/// Sale de VMX antes de que la CPU pierda su estado. Interrupciones apagadas.
pub fn suspender_cpu() {
    let cpu = percpu::indice();
    let datos = &CPUS.0[cpu];
    if datos.activa.load(Ordering::Acquire) {
        POR_REANUDAR.0[cpu].store(apagar(datos), Ordering::Relaxed);
        SUSPENDIDA.0[cpu].store(true, Ordering::Relaxed);
    }
}

/// Vuelve a VMX al despertar, con el VMCS que estaba. Interrupciones apagadas.
pub fn reanudar_cpu() {
    let cpu = percpu::indice();
    if !SUSPENDIDA.0[cpu].swap(false, Ordering::Relaxed) {
        return;
    }
    let Some(Ok(soporte)) = SOPORTE.intentar_obtener() else {
        return;
    };
    let datos = &CPUS.0[cpu];
    let vmcs = POR_REANUDAR.0[cpu].swap(0, Ordering::Relaxed);
    if !encender(datos, soporte, cpu) {
        crate::error!("virtualizacion: CPU {}: VMX no volvió después de la suspensión; sus máquinas virtuales no siguen", cpu);
        HABILITADA.store(false, Ordering::Release);
        return;
    }
    if vmcs != 0 && tomar(cpu, DirFisica(vmcs)).is_err() {
        apagar(datos);
        HABILITADA.store(false, Ordering::Release);
    }
}

/// Saca a esta CPU de VMX para siempre: en operación VMX no atiende INIT. Sin
/// candados; sirve en un fallo del núcleo y desde una NMI.
pub fn apagar_cpu() {
    if percpu::gs_listo() {
        registros::sin_interrupciones(|| {
            apagar(&CPUS.0[percpu::indice()]);
        });
    }
}

/// Lo que ofrece VT-x, o `NoSoportado` si no se puede usar.
pub fn soporte() -> Result<&'static Soporte, Error> {
    match SOPORTE.intentar_obtener() {
        Some(Ok(s)) if HABILITADA.load(Ordering::Acquire) => Ok(s),
        _ => Err(Error::NoSoportado),
    }
}

impl Soporte {
    pub fn capacidades(&self) -> Capacidades {
        // PRED_CMD (IBPB) lo anuncia el mismo bit que IBRS.
        Capacidades {
            spec_ctrl: self.spec_ctrl,
            bits_spec_ctrl: self.bits_spec_ctrl,
            ibpb: self.bits_spec_ctrl & 1 != 0,
        }
    }

    /// CR0 real de un invitado que ve `visto`: con los bits que VMX obliga
    /// (salvo PE y PG, que el huésped sin restricciones libera) y con la
    /// caché siempre encendida.
    pub fn cr0_real(&self, visto: u64) -> u64 {
        (visto & !(CR0_CD | CR0_NW)) | (self.cr0_fijos & !(cr0::PE | cr0::PG))
    }
}

/// Bits de CR0 que gobiernan la caché.
pub const CR0_NW: u64 = 1 << 29;
pub const CR0_CD: u64 = 1 << 30;

/// Se pueden usar hojas grandes con permiso de ejecución.
pub fn codigo_grande() -> bool {
    !CODIGO_GRANDE_PELIGROSO.load(Ordering::Relaxed)
}

/// La CPU `cpu` está en operación VMX.
pub fn activa(cpu: usize) -> bool {
    CPUS.0.get(cpu).is_some_and(|d| d.activa.load(Ordering::Acquire))
}

/// Época de operación VMX de `cpu`: si cambia, el VMCS actual ya no está lanzado.
pub fn epoca(cpu: usize) -> u64 {
    CPUS.0[cpu].epoca.load(Ordering::Relaxed)
}

/// Qué limpia `cpu` antes de entrar: (L1 de datos, búferes con VERW).
pub fn limpiezas(cpu: usize) -> (bool, bool) {
    let datos = &CPUS.0[cpu];
    (datos.vaciar_l1d.load(Ordering::Relaxed), datos.limpiar_con_verw.load(Ordering::Relaxed))
}

fn mostrar(que: &str, cpu: usize, vmcs: DirFisica, fallo: FalloVmx) {
    let detalle = match fallo {
        FalloVmx::Invalido => "sin VMCS actual que diga por qué",
        // SEGURIDAD: quien llama está en operación VMX en esta CPU.
        FalloVmx::Valido => unsafe { vmx::intentar_leer(vmx::campo::ERROR_INSTRUCCION) }
            .map_or("sin número de error", |e| vmx::texto_error(e as u32)),
    };
    crate::error!("virtualizacion: CPU {}: {} del VMCS {:#x} falló: {}", cpu, que, vmcs.0, detalle);
}

/// Hace actual `vmcs` en esta CPU. Con interrupciones apagadas; `NoSoportado`
/// si la CPU no está en operación VMX.
pub fn tomar(cpu: usize, vmcs: DirFisica) -> Result<(), Error> {
    if !activa(cpu) {
        return Err(Error::NoSoportado);
    }
    // SEGURIDAD: en operación VMX; la página tiene su revisión y no está
    // activa en otra CPU: `soltar` la escribe en memoria al terminar cada tanda.
    if let Err(fallo) = unsafe { vmx::vmptrld(vmcs) } {
        mostrar("VMPTRLD", cpu, vmcs, fallo);
        return Err(Error::Interno);
    }
    CPUS.0[cpu].vmcs.store(vmcs.0, Ordering::Relaxed);
    Ok(())
}

/// Escribe `vmcs` en memoria y deja a esta CPU sin él, para que cualquier
/// otra pueda tomarlo. Con interrupciones apagadas y en operación VMX.
pub fn soltar(cpu: usize, vmcs: DirFisica) {
    CPUS.0[cpu].vmcs.store(0, Ordering::Relaxed);
    // SEGURIDAD: en operación VMX, con el VMCS activo solo en esta CPU.
    if let Err(fallo) = unsafe { vmx::vmclear(vmcs) } {
        mostrar("VMCLEAR", cpu, vmcs, fallo);
    }
}
