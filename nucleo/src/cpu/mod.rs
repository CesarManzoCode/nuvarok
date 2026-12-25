//! El procesador: registros, características, datos por CPU, GDT/TSS, IDT y
//! entradas, `syscall`, cambio de contexto, estado vectorial, APIC local,
//! IPI, copias de usuario y arranque de las demás CPU.
//!
//! # Orden de arranque en la CPU de arranque
//!
//! 1. `iniciar_bsp_temprano()`, lo primero del núcleo (antes de la memoria):
//!    detecta CPUID, comprueba requisitos, prepara el `DatosCpu` estático con
//!    pilas IST estáticas, carga GDT, segmentos, TSS, GS_BASE y TSC_AUX, arma
//!    y carga la IDT, activa CR0/CR4/EFER/PAT/XCR0 y mitigaciones, y programa
//!    SYSCALL. Las interrupciones quedan apagadas.
//! 2. `iniciar_bsp()`, con la memoria (montón y zona del núcleo) y ACPI ya
//!    iniciados: enmascara el PIC, inicia el APIC local y cambia las pilas IST
//!    estáticas por pilas con página de guarda.
//! 3. (`reloj` calibra el TSC y el temporizador del APIC.)
//! 4. `smp::arrancar_secundarias(info.trampolin_fisica)`.
//!
//! Cada CPU secundaria repite lo mismo en `reanudar_esta_cpu`, que también
//! sirve para volver de S3.

pub mod apic;
pub mod caracteristicas;
pub mod contexto;
pub mod entradas;
pub mod entradas_blindadas;
pub mod erratas;
pub mod fpu;
pub mod gdt;
pub mod identidad;
pub mod idt;
pub mod ioapic;
pub mod ipi;
pub mod llamada_sistema;
pub mod microcodigo;
pub mod mitigaciones;
pub mod msr;
pub mod percpu;
pub mod pila_sombra;
pub mod registros;
pub mod smp;
pub mod trampolin;
pub mod usuario;

use core::cell::UnsafeCell;
use core::sync::atomic::Ordering;

use comun::llamadas::Error;

pub use caracteristicas::{barrera_prediccion, caracteristicas};
pub use entradas::MarcoInterrupcion;
pub use llamada_sistema::entrar_usuario;
pub use percpu::{DatosCpu, LineaPropia, MAX_CPUS, MascaraCpus, PorCpu};

/// Interrupciones: el marco y el registro de manejadores, con los nombres del
/// contrato de la declaración `nucleo`.
pub mod interrupciones {
    pub use super::entradas::{
        BANDERAS_USUARIO, MarcoInterrupcion, VECTOR_LLAMADA_SISTEMA, banderas_seguras, es_canonica,
    };
    pub use super::idt::{
        ManejadorInterrupcion, VECTOR_APARATOS_FIN, VECTOR_APARATOS_INICIO, VECTOR_ERROR_APIC, VECTOR_ERRORES_MCA, VECTOR_ERRORES_PCIE, VECTOR_ESPURIO,
        VECTOR_LLAMADA_REMOTA, VECTOR_PARADA, VECTOR_REPROGRAMAR, VECTOR_REVISAR, VECTOR_TEMPORIZADOR, VECTOR_TLB,
        interrupciones_atendidas, liberar_vector, quitar, registrar, reservar_vector,
    };
}

/// Tamaño de cada pila IST estática de la CPU de arranque.
const TAMANO_PILA_IST_ESTATICA: usize = 16 * 1024;

/// Pila IST estática (solo CPU de arranque, hasta `iniciar_bsp`).
#[repr(C, align(16))]
struct PilaEstatica(UnsafeCell<[u8; TAMANO_PILA_IST_ESTATICA]>);

// SEGURIDAD: cada pila la usa solo el procesador como pila IST de la CPU de
// arranque; el código de Rust nunca lee ni escribe su contenido.
unsafe impl Sync for PilaEstatica {}

impl PilaEstatica {
    const NUEVA: PilaEstatica = PilaEstatica(UnsafeCell::new([0; TAMANO_PILA_IST_ESTATICA]));

    fn tope(&self) -> u64 {
        self.0.get() as u64 + TAMANO_PILA_IST_ESTATICA as u64
    }
}

static PILAS_IST_ARRANQUE: [PilaEstatica; percpu::CANTIDAD_IST] = [const { PilaEstatica::NUEVA }; percpu::CANTIDAD_IST];

/// Primera iniciación del procesador en la CPU de arranque, antes de la
/// memoria. Ver el orden en la documentación del módulo. Devuelve
/// `Error::NoSoportado` si a la CPU le falta algo indispensable (queda
/// registrado qué).
pub fn iniciar_bsp_temprano() -> Result<(), Error> {
    registros::deshabilitar_interrupciones();
    let c = caracteristicas::detectar();
    let mut faltan = false;
    for falta in caracteristicas::requisitos_faltantes() {
        crate::error!("cpu: la CPU no tiene {}, indispensable para el núcleo", falta);
        faltan = true;
    }
    if faltan {
        return Err(Error::NoSoportado);
    }

    // Qué ataques afectan a este procesador y qué entradas hacen falta.
    mitigaciones::decidir();
    // Qué partes de la pila sombra se usan: antes de `activar_en_esta_cpu`
    // (CR4.CET) y de reservar cualquier pila del núcleo.
    pila_sombra::decidir();

    let topes = core::array::from_fn(|i| PILAS_IST_ARRANQUE[i].tope());
    // SEGURIDAD: primera y única preparación del `DatosCpu` de arranque, con
    // interrupciones apagadas y sin tablas cargadas todavía.
    let datos = unsafe { percpu::preparar_arranque(caracteristicas::id_apic_por_cpuid(), topes) };
    // SEGURIDAD: interrupciones apagadas; `datos` preparado y propio; la IDT
    // se construye una sola vez, aquí, antes de cargarla en cualquier CPU, y
    // se carga después de GS y TSC_AUX (las entradas paranoicas los usan).
    unsafe {
        percpu::cargar_en_esta_cpu(datos);
        idt::construir();
        idt::cargar();
        caracteristicas::activar_en_esta_cpu();
        llamada_sistema::activar_en_esta_cpu();
    }
    identidad::anotar_esta_cpu();

    crate::info!(
        "cpu: {} ({}), familia {:#x} modelo {:#x} paso {}",
        c.nombre_marca(),
        c.nombre_fabricante(),
        c.familia,
        c.modelo,
        c.paso
    );
    crate::info!(
        "cpu: x2APIC {}, PCID {}, INVPCID {}, SMEP {}, SMAP {}, UMIP {}, FSGSBASE {}, PKU {}, XSAVEOPT {}, AVX2 {}, TSC invariante {}",
        c.x2apic,
        c.pcid,
        c.invpcid,
        c.smep,
        c.smap,
        c.umip,
        c.fsgsbase,
        c.pku,
        c.xsaveopt,
        c.avx2,
        c.tsc_invariante
    );
    identidad::informar();
    mitigaciones::informar();
    Ok(())
}

/// Segunda iniciación en la CPU de arranque, con la memoria y ACPI listos:
/// PIC enmascarado, APIC local, y pilas IST con página de guarda en lugar de
/// las estáticas. Las interrupciones siguen apagadas.
pub fn iniciar_bsp() -> Result<(), Error> {
    apic::enmascarar_pic();
    apic::iniciar_local()?;
    let datos = percpu::actual();
    for n in 1..=percpu::CANTIDAD_IST {
        let pila = crate::memoria::zona_nucleo::reservar_pila(smp::PAGINAS_IST)?;
        let tope = pila.tope().0;
        // La pila es de la CPU para siempre.
        core::mem::forget(pila);
        registros::sin_interrupciones(|| {
            // SEGURIDAD: es la CPU dueña, con interrupciones apagadas, y no
            // está dentro de ningún manejador que use esas pilas (corre
            // código normal).
            unsafe { datos.tablas.fijar_ist(n, tope) };
        });
        datos.pilas_ist[n - 1].store(tope, Ordering::Relaxed);
    }
    // Pilas sombra de las IST (vienen con sus pilas): tabla ISST y su MSR.
    let topes: [u64; percpu::CANTIDAD_IST] = core::array::from_fn(|i| datos.pila_ist(i));
    pila_sombra::preparar_isst(datos, &topes, smp::PAGINAS_IST);
    // SEGURIDAD: interrupciones apagadas en la CPU dueña de `datos`, con la
    // tabla recién llenada; CR4.CET está puesto si hay pila sombra.
    registros::sin_interrupciones(|| unsafe { pila_sombra::activar_en_esta_cpu(datos) });
    crate::info!(
        "cpu: APIC local {} en modo {}; pilas IST con guarda",
        apic::id_local(),
        if apic::es_x2apic() { "x2APIC" } else { "xAPIC" }
    );
    Ok(())
}

/// Deja una CPU con su estado completo a partir de su `DatosCpu`: GDT, TSS,
/// GS, IDT, CR0/CR4/EFER/PAT/XCR0, mitigaciones, SYSCALL y APIC local. La usan
/// las CPU secundarias al arrancar y cualquier CPU al volver de S3.
///
/// # Seguridad
/// Interrupciones apagadas; `datos` preparado y propio de esta CPU; nada usó
/// GS ni la IDT antes en esta CPU desde que se encendió o despertó.
pub unsafe fn reanudar_esta_cpu(datos: &'static DatosCpu) -> Result<(), Error> {
    // SEGURIDAD: lo exige esta función; el orden es el de `iniciar_bsp_temprano`.
    unsafe {
        percpu::cargar_en_esta_cpu(datos);
        idt::cargar();
        microcodigo::aplicar_en_esta_cpu();
        caracteristicas::activar_en_esta_cpu();
        llamada_sistema::activar_en_esta_cpu();
        pila_sombra::activar_en_esta_cpu(datos);
    }
    identidad::anotar_esta_cpu();
    apic::iniciar_local()
}
