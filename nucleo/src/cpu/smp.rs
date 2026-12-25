//! Arranque de las demás CPU (I-008, sección 10).
//!
//! Para cada CPU habilitada de la MADT que no sea la de arranque, de a una:
//! reserva su `DatosCpu`, sus pilas IST y su pila de arranque, arma su GDT y
//! TSS, la publica en `percpu::TODAS`, instala el trampolín con sus datos y
//! envía INIT, espera 10 ms, SIPI, espera 200 µs, SIPI. Después espera hasta
//! 1 s a que la CPU se marque en línea y la atiende hasta que mide el desfase
//! de su TSC. Si no llega a estar en línea, se registra hasta qué
//! etapa del trampolín llegó, se le envía otra INIT (queda esperando una SIPI
//! y no puede despertar más tarde sobre los datos de otra CPU) y se sigue con
//! la siguiente. La memoria de una CPU que no arrancó no se libera: su
//! `DatosCpu` ya fue publicado y la CPU pudo haberlo tocado.
//!
//! Cada CPU secundaria, en `arranque_secundaria`: carga su CR3 final, GDT,
//! TSS, GS, IDT, CR0/CR4/EFER/PAT/XCR0 y mitigaciones iguales a la de
//! arranque, SYSCALL, su APIC local, se marca en línea y llama a
//! `crate::entrada_secundaria(indice)`.

use core::alloc::Layout;
use core::arch::global_asm;
use core::fmt;
use core::sync::atomic::Ordering;

use super::apic;
use super::percpu::{self, CANTIDAD_IST, DatosCpu, MAX_CPUS};
use super::registros;
use super::trampolin;
use comun::llamadas::Error;

pub use super::trampolin::{instalar_trampolin, pagina_trampolin};

/// Páginas de la pila con que arranca cada CPU secundaria (32 KiB).
pub const PAGINAS_PILA_ARRANQUE: usize = 8;
/// Páginas de cada pila IST (16 KiB).
pub const PAGINAS_IST: usize = 4;

const ESPERA_INIT_NS: u64 = 10_000_000;
const ESPERA_SIPI_NS: u64 = 200_000;
const LIMITE_ARRANQUE_NS: u64 = 1_000_000_000;

/// Resultado del arranque de las CPU secundarias.
#[derive(Clone, Copy, Debug, Default)]
pub struct ResumenSmp {
    /// CPU en línea en total, incluida la de arranque.
    pub en_linea: usize,
    /// CPU habilitadas en la MADT que no arrancaron.
    pub fallidas: usize,
    /// CPU no habilitadas (solo "en línea posible") o fuera de `MAX_CPUS`.
    pub omitidas: usize,
}

/// Por qué no arrancó una CPU.
#[derive(Clone, Copy, Debug)]
enum MotivoFallo {
    /// No hubo memoria para sus datos o sus pilas.
    Memoria(Error),
    /// El trampolín no se pudo instalar.
    Trampolin(Error),
    /// Pasó el tiempo límite; la CPU llegó hasta esta etapa del trampolín.
    SinRespuesta(u32),
}

impl fmt::Display for MotivoFallo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MotivoFallo::Memoria(e) => write!(f, "sin memoria para sus datos o pilas ({:?})", e),
            MotivoFallo::Trampolin(e) => write!(f, "no se pudo instalar el trampolín ({:?})", e),
            MotivoFallo::SinRespuesta(etapa) => write!(
                f,
                "no respondió en {} ms; {}",
                LIMITE_ARRANQUE_NS / 1_000_000,
                trampolin::nombre_etapa(*etapa)
            ),
        }
    }
}

unsafe extern "C" {
    /// Entrada de 64 bits de las CPU secundarias (ver el contrato del trampolín).
    safe static nuvarok_cpu_secundaria_64: u8;
}

global_asm!(
    r#"
    .pushsection .text.nuvarok_smp, "ax"
    .balign 16
    .globl nuvarok_cpu_secundaria_64
nuvarok_cpu_secundaria_64:
    movq %rsi, %cr3
    xorl %ebp, %ebp
    andq $-16, %rsp
    call {arranque}
    ud2
    .popsection
    "#,
    arranque = sym arranque_secundaria,
    options(att_syntax)
);

/// Arranca todas las CPU secundarias de la MADT. Se llama en la CPU de
/// arranque, con `iniciar_bsp` y el reloj ya listos, y con el montón y la zona
/// del núcleo funcionando. `trampolin_fisica` es `InfoArranque.trampolin_fisica`.
pub fn arrancar_secundarias(trampolin_fisica: u64) -> Result<ResumenSmp, Error> {
    trampolin::preparar(trampolin_fisica)?;
    let propia = apic::id_local();
    let cr3 = registros::leer_cr3() & !0xFFF;
    let mut resumen = ResumenSmp::default();

    for cpu in crate::acpi::madt::cpus() {
        // Hay firmware que lista la misma CPU dos veces (entradas de APIC y de
        // x2APIC): un INIT a una que ya corre la mataría.
        if cpu.apic_id == propia || percpu::todas().any(|d| d.id_apic() == cpu.apic_id) {
            continue;
        }
        // 0xFF en una entrada de 8 bits y 0xFFFF_FFFF son «ninguna» o «todas».
        if cpu.apic_id == 0xFF && !apic::es_x2apic() || cpu.apic_id == u32::MAX {
            resumen.omitidas += 1;
            continue;
        }
        if cpu.apic_id > 0xFF && !apic::es_x2apic() {
            crate::aviso!("smp: el APIC {} no se alcanza sin x2APIC; no se arranca", cpu.apic_id);
            resumen.omitidas += 1;
            continue;
        }
        if !cpu.habilitada {
            if cpu.en_linea_posible {
                crate::info!("smp: CPU con APIC {} solo «en línea posible»; no se arranca", cpu.apic_id);
            }
            resumen.omitidas += 1;
            continue;
        }
        let indice = percpu::cantidad();
        if indice >= MAX_CPUS {
            crate::aviso!("smp: CPU con APIC {} fuera del máximo de {} CPU; no se arranca", cpu.apic_id, MAX_CPUS);
            resumen.omitidas += 1;
            continue;
        }
        let inicio = registros::leer_tsc();
        match arrancar_una(cpu.apic_id, indice, cr3, trampolin_fisica) {
            Ok(()) => {
                let microsegundos = ciclos_a_ns(registros::leer_tsc().wrapping_sub(inicio)) / 1000;
                crate::info!(
                    "smp: CPU {} (APIC {}, UID {}) en línea en {} µs",
                    indice,
                    cpu.apic_id,
                    cpu.uid,
                    microsegundos
                );
            }
            Err(motivo) => {
                resumen.fallidas += 1;
                crate::error!("smp: la CPU con APIC {} (UID {}) no arrancó: {}", cpu.apic_id, cpu.uid, motivo);
            }
        }
    }
    crate::reloj::declarar_tsc();
    resumen.en_linea = percpu::cantidad();
    crate::info!(
        "smp: {} CPU en línea, {} no arrancaron, {} omitidas",
        resumen.en_linea,
        resumen.fallidas,
        resumen.omitidas
    );
    Ok(resumen)
}

/// Un `DatosCpu` en cero del montón, que nunca se libera.
fn reservar_datos_cpu() -> Result<&'static DatosCpu, Error> {
    let disposicion = Layout::new::<DatosCpu>();
    // SEGURIDAD: `DatosCpu` tiene tamaño distinto de cero.
    let puntero = unsafe { alloc::alloc::alloc_zeroed(disposicion) }.cast::<DatosCpu>();
    if puntero.is_null() {
        return Err(Error::SinMemoria);
    }
    // SEGURIDAD: memoria en cero con la disposición de `DatosCpu`, que acepta
    // todo en ceros (solo atómicos y bytes); nunca se libera, así que la
    // referencia vale para siempre.
    Ok(unsafe { &*puntero })
}

/// Tope de una pila nueva de la zona del núcleo (con guarda), que vive para
/// siempre: es de una CPU, y las CPU no se apagan.
fn pila_permanente(paginas: usize) -> Result<u64, Error> {
    let pila = crate::memoria::zona_nucleo::reservar_pila(paginas)?;
    let tope = pila.tope().0;
    core::mem::forget(pila);
    Ok(tope)
}

fn arrancar_una(apic_id: u32, indice: usize, cr3: u64, trampolin_fisica: u64) -> Result<(), MotivoFallo> {
    let datos = reservar_datos_cpu().map_err(MotivoFallo::Memoria)?;
    let mut topes = [0u64; CANTIDAD_IST];
    for tope in topes.iter_mut() {
        *tope = pila_permanente(PAGINAS_IST).map_err(MotivoFallo::Memoria)?;
    }
    let pila = pila_permanente(PAGINAS_PILA_ARRANQUE).map_err(MotivoFallo::Memoria)?;

    // SEGURIDAD: `datos` es nuevo y ninguna CPU cargó sus tablas.
    unsafe { percpu::preparar(datos, indice, apic_id, topes) };
    percpu::publicar(datos);

    let entrada = (&raw const nuvarok_cpu_secundaria_64) as u64;
    if let Err(e) = instalar_trampolin(entrada, cr3, pila, core::ptr::from_ref(datos) as u64) {
        percpu::retirar(indice);
        return Err(MotivoFallo::Trampolin(e));
    }

    let medidas = crate::reloj::cpus_medidas();
    let pagina_vector = (trampolin_fisica >> 12) as u8;
    apic::enviar_init(apic_id);
    crate::reloj::esperar_ns(ESPERA_INIT_NS);
    apic::enviar_sipi(apic_id, pagina_vector);
    crate::reloj::esperar_ns(ESPERA_SIPI_NS);
    apic::enviar_sipi(apic_id, pagina_vector);

    let limite = ns_a_ciclos(LIMITE_ARRANQUE_NS);
    let inicio = registros::leer_tsc();
    while !datos.en_linea() {
        if registros::leer_tsc().wrapping_sub(inicio) > limite {
            let etapa = trampolin::etapa();
            apic::enviar_init(apic_id);
            percpu::retirar(indice);
            return Err(MotivoFallo::SinRespuesta(etapa));
        }
        registros::pausa();
    }
    percpu::sumar_en_linea(datos);

    // Lo primero que hace la CPU nueva es medir el desfase de su TSC contra el
    // de esta, y se rinde si en 50 ms nadie la atiende. Arrancar cada CPU tarda
    // más de 10 ms: se la atiende ya, no después de arrancar las demás.
    let inicio = registros::leer_tsc();
    while crate::reloj::cpus_medidas() == medidas {
        if registros::leer_tsc().wrapping_sub(inicio) > limite {
            crate::aviso!("smp: la CPU {} no terminó de medir su TSC en {} ms", indice, LIMITE_ARRANQUE_NS / 1_000_000);
            break;
        }
        if !crate::reloj::atender_sincronizacion_tsc() {
            registros::pausa();
        }
    }
    Ok(())
}

fn frecuencia_tsc() -> u64 {
    match crate::reloj::frecuencia_tsc() {
        0 => 3_000_000_000,
        f => f,
    }
}

fn ns_a_ciclos(ns: u64) -> u64 {
    (u128::from(ns) * u128::from(frecuencia_tsc()) / 1_000_000_000) as u64
}

fn ciclos_a_ns(ciclos: u64) -> u64 {
    (u128::from(ciclos) * 1_000_000_000 / u128::from(frecuencia_tsc())) as u64
}

/// Primera función de Rust de una CPU secundaria (desde el trampolín, con la
/// CR3 final ya cargada y la pila de arranque).
extern "C" fn arranque_secundaria(datos: *const DatosCpu) -> ! {
    // SEGURIDAD: el trampolín pasa el `DatosCpu` que preparó y publicó la CPU
    // de arranque para esta CPU; nunca se libera.
    let datos: &'static DatosCpu = unsafe { &*datos };
    // SEGURIDAD: interrupciones apagadas (el trampolín hizo `cli`), `datos`
    // propio de esta CPU y preparado, y nada usó todavía GS ni la IDT.
    if let Err(e) = unsafe { super::reanudar_esta_cpu(datos) } {
        crate::error!("smp: la CPU {} no pudo iniciar su APIC local: {:?}", datos.indice(), e);
        super::ipi::detener_esta_cpu();
    }
    datos.en_linea.store(true, Ordering::Release);
    crate::entrada_secundaria(datos.indice())
}
