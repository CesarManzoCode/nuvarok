//! Detección y habilitación de SVM en cada CPU, estado por CPU (área de
//! guardado del anfitrión, VMCB del anfitrión, numeración de ASID) y el mapa
//! de puertos común a todos los invitados.

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use comun::llamadas::Error;

use super::svm::{self, cpuid_svm};
use crate::cpu::registros::{self, cpuid, efer, msr};
use crate::cpu::{MAX_CPUS, PorCpu, percpu};
use crate::memoria::fisica::{self, Zona};
use crate::memoria::{DirFisica, PAGINA_USIZE, fisica_a_virtual};
use crate::sinc::Una;

/// Lo que ofrece SVM en esta máquina.
#[derive(Clone, Copy, Debug)]
pub struct Soporte {
    /// Revisión de SVM (CPUID Fn8000_000A EAX).
    pub revision: u32,
    /// Cantidad de ASID (los válidos son 1..asids).
    pub asids: u32,
    pub vaciado_por_asid: bool,
    pub decodificacion_asistida: bool,
    pub limpieza_vmcb: bool,
    pub spec_ctrl_virtual: bool,
    pub avic: bool,
    pub vgif: bool,
    pub filtro_pausa: bool,
    pub nmi_virtual: bool,
    /// Hay IA32_SPEC_CTRL (IBRS, STIBP o SSBD anunciados).
    pub spec_ctrl: bool,
    /// Bits de SPEC_CTRL que el procesador admite.
    pub bits_spec_ctrl: u64,
}

/// Motivo por el que no hay virtualización.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Falta {
    /// CPUID no anuncia SVM.
    SinSvm,
    /// El firmware apagó SVM (VM_CR.SVMDIS) y no se puede encender desde aquí.
    ApagadoPorFirmware { bloqueado: bool },
    /// Falta una característica que el núcleo exige (tablas anidadas o NRIP).
    SinCaracteristica(&'static str),
    /// Una CPU no pudo habilitar SVM.
    FalloEnCpu(usize),
}

static SOPORTE: Una<Result<Soporte, Falta>> = Una::new();
/// SVM está habilitado en todas las CPU que arrancaron.
static HABILITADA: AtomicBool = AtomicBool::new(false);
/// Mapa de puertos común: 12 KiB en uno (todo puerto sale del invitado).
static MAPA_PUERTOS: Una<DirFisica> = Una::new();
/// Orden del bloque del mapa de puertos (16 KiB, se usan 12).
const ORDEN_MAPA_PUERTOS: u32 = 2;

/// Estado de SVM de una CPU. Solo lo toca su propia CPU con interrupciones
/// apagadas (salvo la lectura de `activa`).
struct CpuSvm {
    activa: AtomicBool,
    area_anfitrion: AtomicU64,
    vmcb_anfitrion: AtomicU64,
    siguiente_asid: AtomicU32,
    generacion_asid: AtomicU64,
    /// La generación de ASID cambió y el TLB de la CPU todavía no se vació
    /// entero con un VMRUN que entró.
    vaciado_pendiente: AtomicBool,
    /// Identificador de la última máquina que corrió en esta CPU (para IBPB).
    ultima_maquina: AtomicU64,
}

impl CpuSvm {
    const VACIA: CpuSvm = CpuSvm {
        activa: AtomicBool::new(false),
        area_anfitrion: AtomicU64::new(0),
        vmcb_anfitrion: AtomicU64::new(0),
        siguiente_asid: AtomicU32::new(1),
        generacion_asid: AtomicU64::new(1),
        vaciado_pendiente: AtomicBool::new(true),
        ultima_maquina: AtomicU64::new(0),
    };
}

static CPUS: PorCpu<CpuSvm> = PorCpu([const { CpuSvm::VACIA }; MAX_CPUS]);

fn bit(valor: u32, mascara: u32) -> bool {
    valor & mascara != 0
}

fn detectar() -> Result<Soporte, Falta> {
    let c = crate::cpu::caracteristicas();
    if !c.svm || c.hoja_extendida_maxima < 0x8000_000A || !bit(cpuid(0x8000_0001, 0).ecx, svm::CPUID_SVM) {
        return Err(Falta::SinSvm);
    }
    let hoja = cpuid(0x8000_000A, 0);
    let vm_cr = registros::leer_msr(svm::MSR_VM_CR);
    if vm_cr & svm::VM_CR_SVMDIS != 0 {
        return Err(Falta::ApagadoPorFirmware { bloqueado: vm_cr & svm::VM_CR_LOCK != 0 || !bit(hoja.edx, cpuid_svm::SVML) });
    }
    if !bit(hoja.edx, cpuid_svm::NP) {
        return Err(Falta::SinCaracteristica("tablas de páginas anidadas (NPT)"));
    }
    if !bit(hoja.edx, cpuid_svm::NRIPS) {
        return Err(Falta::SinCaracteristica("guardado de NRIP"));
    }
    if hoja.ebx < 2 {
        return Err(Falta::SinCaracteristica("ASID"));
    }
    let spec_ctrl = c.ibrs || c.stibp || c.ssbd;
    let mut bits_spec_ctrl = 0;
    if c.ibrs {
        bits_spec_ctrl |= 1 << 0;
    }
    if c.stibp {
        bits_spec_ctrl |= 1 << 1;
    }
    if c.ssbd {
        bits_spec_ctrl |= 1 << 2;
    }
    if c.psfd {
        bits_spec_ctrl |= 1 << 7;
    }
    Ok(Soporte {
        revision: hoja.eax & 0xFF,
        asids: hoja.ebx,
        vaciado_por_asid: bit(hoja.edx, cpuid_svm::FLUSH_BY_ASID),
        decodificacion_asistida: bit(hoja.edx, cpuid_svm::DECODE_ASSISTS),
        limpieza_vmcb: bit(hoja.edx, cpuid_svm::VMCB_CLEAN),
        spec_ctrl_virtual: bit(hoja.edx, cpuid_svm::V_SPEC_CTRL),
        avic: bit(hoja.edx, cpuid_svm::AVIC),
        vgif: bit(hoja.edx, cpuid_svm::VGIF),
        filtro_pausa: bit(hoja.edx, cpuid_svm::PAUSE_FILTER),
        nmi_virtual: bit(hoja.edx, cpuid_svm::VNMI),
        spec_ctrl,
        bits_spec_ctrl,
    })
}

fn describir(falta: Falta) {
    match falta {
        Falta::SinSvm => crate::info!("virtualizacion: el procesador no tiene SVM (AMD-V); las llamadas de máquinas virtuales devuelven NoSoportado"),
        Falta::ApagadoPorFirmware { bloqueado: true } => crate::aviso!(
            "virtualizacion: el firmware apagó SVM (VM_CR.SVMDIS) y lo bloqueó; se enciende en la configuración del firmware (SVM Mode). Las llamadas de máquinas virtuales devuelven NoSoportado"
        ),
        Falta::ApagadoPorFirmware { bloqueado: false } => crate::aviso!(
            "virtualizacion: el firmware apagó SVM (VM_CR.SVMDIS) con una llave de desbloqueo; el núcleo no la usa. Las llamadas de máquinas virtuales devuelven NoSoportado"
        ),
        Falta::SinCaracteristica(que) => crate::aviso!(
            "virtualizacion: SVM existe pero falta {}, que el núcleo exige; las llamadas de máquinas virtuales devuelven NoSoportado",
            que
        ),
        Falta::FalloEnCpu(cpu) => crate::error!(
            "virtualizacion: la CPU {} no pudo habilitar SVM; las llamadas de máquinas virtuales devuelven NoSoportado",
            cpu
        ),
    }
}

/// Reserva una página en cero para uso propio de SVM.
fn pagina_cero() -> Result<DirFisica, Error> {
    fisica::reservar_pagina_cero()
}

fn preparar_mapa_puertos() -> Result<DirFisica, Error> {
    if let Some(&dir) = MAPA_PUERTOS.intentar_obtener() {
        return Ok(dir);
    }
    let dir = fisica::reservar(ORDEN_MAPA_PUERTOS, Zona::Normal)?;
    // SEGURIDAD: bloque recién reservado de 2^ORDEN páginas, RAM del mapa directo.
    unsafe { core::ptr::write_bytes(fisica_a_virtual(dir), 0xFF, PAGINA_USIZE << ORDEN_MAPA_PUERTOS) };
    if let Err(sobrante) = MAPA_PUERTOS.iniciar(dir) {
        fisica::liberar(sobrante, ORDEN_MAPA_PUERTOS);
    }
    Ok(*MAPA_PUERTOS.obtener())
}

/// Habilita SVM en la CPU que ejecuta. Se llama en cada CPU después de `cpu`
/// y `memoria` (y otra vez al volver de una suspensión: reusa sus páginas).
/// Si no hay SVM, o el firmware lo apagó, lo deja escrito en el registro y
/// las llamadas de virtualización devuelven `NoSoportado`.
pub fn iniciar_cpu() {
    let cpu = percpu::indice();
    let soporte = SOPORTE.obtener_o_iniciar(|| {
        let resultado = detectar();
        match resultado {
            Ok(s) => crate::info!(
                "virtualizacion: SVM rev. {}, {} ASID, vaciado por ASID {}, decodificación asistida {}, limpieza de VMCB {} (no se usa), SPEC_CTRL {} (virtual {}), filtro de PAUSE {}, AVIC {} (no se usa), vGIF {}, NMI virtual {}",
                s.revision,
                s.asids,
                si_no(s.vaciado_por_asid),
                si_no(s.decodificacion_asistida),
                si_no(s.limpieza_vmcb),
                si_no(s.spec_ctrl),
                si_no(s.spec_ctrl_virtual),
                si_no(s.filtro_pausa),
                si_no(s.avic),
                si_no(s.vgif),
                si_no(s.nmi_virtual)
            ),
            Err(falta) => describir(falta),
        }
        if resultado.is_ok() {
            HABILITADA.store(true, Ordering::Release);
        }
        resultado
    });
    if soporte.is_err() {
        return;
    }
    if let Err(error) = habilitar_en_esta_cpu(cpu) {
        crate::error!("virtualizacion: CPU {}: no se pudo habilitar SVM: {}", cpu, error.nombre());
        HABILITADA.store(false, Ordering::Release);
        describir(Falta::FalloEnCpu(cpu));
    }
}

fn si_no(valor: bool) -> &'static str {
    if valor { "sí" } else { "no" }
}

fn habilitar_en_esta_cpu(cpu: usize) -> Result<(), Error> {
    // Cada CPU comprueba su propio VM_CR: el firmware pudo apagar SVM en una sola.
    if registros::leer_msr(svm::MSR_VM_CR) & svm::VM_CR_SVMDIS != 0 {
        return Err(Error::NoSoportado);
    }
    preparar_mapa_puertos()?;
    let datos = &CPUS.0[cpu];
    let mut area = datos.area_anfitrion.load(Ordering::Relaxed);
    if area == 0 {
        area = pagina_cero()?.0;
        datos.area_anfitrion.store(area, Ordering::Relaxed);
    }
    if datos.vmcb_anfitrion.load(Ordering::Relaxed) == 0 {
        datos.vmcb_anfitrion.store(pagina_cero()?.0, Ordering::Relaxed);
    }
    registros::sin_interrupciones(|| {
        let efer_actual = registros::leer_msr(msr::EFER);
        // SEGURIDAD: VM_CR.SVMDIS está apagado (comprobado), así que SVME se
        // puede escribir; activarlo solo habilita las instrucciones de SVM.
        unsafe { registros::escribir_msr(msr::EFER, efer_actual | efer::SVME) };
        // SEGURIDAD: página propia de 4 KiB alineada, RAM bajo el máximo físico.
        unsafe { registros::escribir_msr(svm::MSR_VM_HSAVE_PA, area) };
    });
    // Al arrancar (o al volver de una suspensión) el TLB puede tener entradas
    // con ASID de antes: generación nueva y vaciado completo en la primera entrada.
    datos.generacion_asid.fetch_add(1, Ordering::Relaxed);
    datos.siguiente_asid.store(1, Ordering::Relaxed);
    datos.vaciado_pendiente.store(true, Ordering::Relaxed);
    datos.activa.store(true, Ordering::Release);
    Ok(())
}

/// Lo que ofrece SVM, o `NoSoportado` si no se puede usar.
pub fn soporte() -> Result<&'static Soporte, Error> {
    match SOPORTE.intentar_obtener() {
        Some(Ok(s)) if HABILITADA.load(Ordering::Acquire) => Ok(s),
        _ => Err(Error::NoSoportado),
    }
}

/// Indica si la virtualización está disponible.
pub fn disponible() -> bool {
    soporte().is_ok()
}

/// Dirección física del mapa de puertos común.
pub fn mapa_puertos() -> DirFisica {
    *MAPA_PUERTOS.obtener()
}

/// Páginas por CPU que usa la entrada al invitado.
pub struct PaginasCpu {
    pub vmcb_anfitrion: DirFisica,
}

/// Páginas de la CPU `cpu`, o `NoSoportado` si SVM no está activo en ella.
pub fn paginas_cpu(cpu: usize) -> Result<PaginasCpu, Error> {
    let datos = CPUS.0.get(cpu).ok_or(Error::Interno)?;
    if !datos.activa.load(Ordering::Acquire) {
        return Err(Error::NoSoportado);
    }
    Ok(PaginasCpu { vmcb_anfitrion: DirFisica(datos.vmcb_anfitrion.load(Ordering::Relaxed)) })
}

/// ASID asignado a un procesador virtual en una CPU.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Asid {
    /// Índice de la CPU + 1 (0 = ninguno).
    pub cpu: u32,
    pub generacion: u64,
    pub asid: u32,
}

/// Devuelve un ASID válido en la CPU `cpu` para quien tenía `previo`, y si
/// hay que vaciar todo el TLB de la CPU antes de usarlo. Uno nuevo se entrega
/// si `previo` es de otra CPU, de otra generación o si `nuevo` lo pide. Al
/// agotarse la numeración empieza una generación nueva; ningún ASID se
/// repite dentro de una generación, y hasta que un VMRUN entra con el TLB
/// vaciado entero (`vaciado_hecho`) todos piden vaciarlo. Con interrupciones
/// apagadas, en la CPU `cpu`.
pub fn asid_para(cpu: usize, previo: Asid, nuevo: bool, asids: u32) -> (Asid, bool) {
    let datos = &CPUS.0[cpu];
    let mut generacion = datos.generacion_asid.load(Ordering::Relaxed);
    let cpu_mas_uno = cpu as u32 + 1;
    if nuevo || previo.cpu != cpu_mas_uno || previo.generacion != generacion || previo.asid == 0 {
        let mut siguiente = datos.siguiente_asid.load(Ordering::Relaxed);
        if siguiente >= asids {
            generacion += 1;
            datos.generacion_asid.store(generacion, Ordering::Relaxed);
            datos.vaciado_pendiente.store(true, Ordering::Relaxed);
            siguiente = 1;
        }
        datos.siguiente_asid.store(siguiente + 1, Ordering::Relaxed);
        let asid = Asid { cpu: cpu_mas_uno, generacion, asid: siguiente };
        return (asid, datos.vaciado_pendiente.load(Ordering::Relaxed));
    }
    (previo, datos.vaciado_pendiente.load(Ordering::Relaxed))
}

/// Un VMRUN entró en la CPU `cpu` con TLB_CONTROL de vaciado completo.
pub fn vaciado_hecho(cpu: usize) {
    CPUS.0[cpu].vaciado_pendiente.store(false, Ordering::Relaxed);
}

/// Anota que `maquina` corre en la CPU `cpu`. Devuelve `true` si antes corrió
/// otra (hay que aplicar la barrera de predicción entre invitados).
pub fn cambiar_maquina(cpu: usize, maquina: u64) -> bool {
    let anterior = CPUS.0[cpu].ultima_maquina.swap(maquina, Ordering::Relaxed);
    anterior != 0 && anterior != maquina
}
