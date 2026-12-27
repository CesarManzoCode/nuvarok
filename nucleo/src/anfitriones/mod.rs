//! Lo que solo existe dentro de una máquina virtual y solo puede hacer el
//! núcleo: saber qué anfitrión hay, su página de hiperllamadas, sus MSR, sus
//! sucesos y sus relojes. Lo demás (buses, discos, redes del anfitrión) son
//! módulos de usuario, que llegan aquí por las llamadas `Anfitrion*`.
//!
//! En una máquina real no hace nada: todo se mira primero con `tipo()`, que da
//! `Ninguno` sin el bit «hay hipervisor» de CPUID.
//!
//! La declaración es `docs/declaraciones/anfitriones.md`; las fuentes,
//! [I-084](../../../docs/investigacion/externa/I-084.md).

pub mod hyperv;
pub mod kvm;
pub mod reloj;
pub mod vmware;
pub mod xen;

use crate::cpu::{caracteristicas, registros};
use crate::memoria::{self, DirFisica, DirVirtual, paginas::TablaPaginas};
use crate::sinc::Una;

/// El anfitrión que dirige las hiperllamadas y el reloj.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tipo {
    Ninguno,
    Kvm,
    HyperV,
    Xen,
    Vmware,
    VirtualBox,
    /// Hay hipervisor, pero no se reconoce: se trata como hardware corriente.
    Otro,
}

#[derive(Clone, Copy)]
struct Deteccion {
    tipo: Tipo,
    /// Primera hoja CPUID de su firma.
    base: u32,
    /// Hoja mayor que anuncia en esa base.
    maxima: u32,
}

static DETECCION: Una<Deteccion> = Una::new();

fn detectar() -> Deteccion {
    let nada = Deteccion { tipo: Tipo::Ninguno, base: 0, maxima: 0 };
    if !caracteristicas().hipervisor {
        return nada;
    }
    let mut hallado = Deteccion { tipo: Tipo::Otro, base: 0, maxima: 0 };
    // Un anfitrión puede presentar a la vez las hojas de Hyper-V (en la base
    // 0x40000000) y las suyas propias más arriba: ganan las suyas.
    for base in (0x4000_0000u32..0x4001_0000).step_by(0x100) {
        let h = registros::cpuid(base, 0);
        let mut firma = [0u8; 12];
        for (trozo, v) in firma.chunks_exact_mut(4).zip([h.ebx, h.ecx, h.edx]) {
            trozo.copy_from_slice(&v.to_le_bytes());
        }
        let tipo = match &firma {
            b"KVMKVMKVM\0\0\0" => Tipo::Kvm,
            b"XenVMMXenVMM" => Tipo::Xen,
            b"Microsoft Hv" => Tipo::HyperV,
            b"VMwareVMware" => Tipo::Vmware,
            b"VBoxVBoxVBox" => Tipo::VirtualBox,
            _ => continue,
        };
        // KVM antiguo anuncia 0 como hoja mayor y quiere decir base + 1.
        let maxima = if h.eax < base { base + 1 } else { h.eax };
        if tipo == Tipo::HyperV {
            hallado = Deteccion { tipo, base, maxima };
            continue;
        }
        return Deteccion { tipo, base, maxima };
    }
    hallado
}

fn deteccion() -> &'static Deteccion {
    DETECCION.obtener_o_iniciar(detectar)
}

pub fn tipo() -> Tipo {
    deteccion().tipo
}

/// La hoja `base + n` del anfitrión, si la anuncia.
fn hoja(n: u32) -> Option<registros::Cpuid> {
    let d = deteccion();
    let hoja = d.base.checked_add(n)?;
    (d.base != 0 && hoja <= d.maxima).then(|| registros::cpuid(hoja, 0))
}

/// La frecuencia del TSC que anuncia el anfitrión, en Hz.
pub fn frecuencia_tsc() -> Option<u64> {
    match tipo() {
        // Hoja de frecuencias: EAX, el TSC en kHz.
        Tipo::Kvm | Tipo::Vmware => hoja(0x10).map(|h| u64::from(h.eax) * 1000).filter(|&hz| hz != 0),
        Tipo::HyperV => hyperv::frecuencia_tsc(),
        _ => None,
    }
}

/// En cada CPU, al arrancar y al volver de S3: lo que el anfitrión lleva por
/// CPU.
pub fn iniciar_cpu() {
    match tipo() {
        Tipo::Kvm => kvm::iniciar_cpu(),
        // Una vez, en la CPU de arranque: antes de enumerar el PCI y de nuevo
        // al volver de S3, cuando los aparatos emulados reaparecen.
        Tipo::Xen if crate::cpu::percpu::indice() == 0 => xen::desenchufar_emulados(),
        _ => {}
    }
}

// La página que el anfitrión llena con sus instrucciones de hiperllamada. Va
// dentro del código del núcleo para que se pueda ejecutar; el anfitrión la
// escribe por su dirección física. Hasta entonces todo en ella es `int3`.
core::arch::global_asm!(
    ".pushsection .text.nuvarok_anfitrion, \"ax\", @progbits",
    ".balign 4096",
    ".global nuvarok_anfitrion_pagina",
    "nuvarok_anfitrion_pagina:",
    ".fill 4096, 1, 0xcc",
    ".popsection",
);

unsafe extern "C" {
    /// Solo se le toma la dirección y se salta dentro con `asm!`.
    fn nuvarok_anfitrion_pagina();
}

/// Dirección física de la página de hiperllamadas.
fn pagina_hiperllamadas() -> Option<DirFisica> {
    let virt = DirVirtual(nuvarok_anfitrion_pagina as *const () as u64);
    TablaPaginas::nucleo(|t| t.traducir(virt)).map(|(fisica, _, _)| fisica)
}

/// Una página nueva a cero para entregarle al anfitrión: su dirección física y
/// la del mapa directo. No se libera nunca: el anfitrión puede escribirla en
/// cualquier momento.
fn pagina_para_anfitrion() -> Result<(DirFisica, *mut u8), comun::llamadas::Error> {
    let fisica = memoria::fisica::reservar_pagina_cero()?;
    Ok((fisica, memoria::fisica_a_virtual(fisica)))
}

/// Si el fallo de página de usuario en curso es de una página que el anfitrión
/// está trayendo (`async-pf` de KVM), la espera y devuelve `true`. Con las
/// interrupciones apagadas.
pub fn esperar_pagina(cr2: u64) -> bool {
    tipo() == Tipo::Kvm && kvm::esperar_pagina(cr2)
}
