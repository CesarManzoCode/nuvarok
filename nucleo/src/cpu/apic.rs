//! APIC local: x2APIC por MSR si la CPU lo tiene, si no xAPIC por MMIO (los
//! Intel siguen en el modo en que los dejó el firmware; ver `conviene_xapic`).
//!
//! Datos de I-008, sección 8. El modo se decide una vez en la CPU de arranque
//! y las demás lo copian. En x2APIC el registro del desplazamiento `d` es el
//! MSR `0x800 + (d >> 4)`; el ICR es uno solo de 64 bits y su escritura no está
//! ordenada con las escrituras anteriores a memoria, así que va precedida de
//! `mfence`. En xAPIC la página se mapea sin caché y el ICR se escribe en dos
//! partes (alta y baja), esperando el bit de estado de entrega.
//!
//! El temporizador se ofrece en bruto (cuenta, divisor, una vez): la
//! calibración y la cola de vencimientos son de `reloj`.

use core::ptr;
use core::sync::atomic::{AtomicU8, AtomicU64, Ordering};

use super::caracteristicas::caracteristicas;
use super::idt::{VECTOR_ERROR_APIC, VECTOR_ESPURIO, VECTOR_TEMPORIZADOR};
use super::percpu;
use super::registros::{self, msr};
use crate::sinc::Vigilancia;
use comun::llamadas::{Cache, Error};

const DESPL_ID: u32 = 0x020;
const DESPL_VERSION: u32 = 0x030;
const DESPL_TPR: u32 = 0x080;
const DESPL_EOI: u32 = 0x0B0;
const DESPL_SVR: u32 = 0x0F0;
const DESPL_ISR: u32 = 0x100;
const DESPL_ESR: u32 = 0x280;
/// Errores corregidos (CMCI), solo en los Intel con 7 entradas o más.
const DESPL_LVT_CMCI: u32 = 0x2F0;
const DESPL_ICR_BAJO: u32 = 0x300;
const DESPL_ICR_ALTO: u32 = 0x310;
const DESPL_LVT_TEMPORIZADOR: u32 = 0x320;
const DESPL_LVT_TERMICO: u32 = 0x330;
const DESPL_LVT_RENDIMIENTO: u32 = 0x340;
const DESPL_LVT_LINT0: u32 = 0x350;
const DESPL_LVT_LINT1: u32 = 0x360;
const DESPL_LVT_ERROR: u32 = 0x370;
const DESPL_CUENTA_INICIAL: u32 = 0x380;
const DESPL_CUENTA_ACTUAL: u32 = 0x390;
const DESPL_DIVISOR: u32 = 0x3E0;
/// Auto-IPI, solo en x2APIC (MSR 0x83F).
const DESPL_AUTO_IPI: u32 = 0x3F0;

const BASE_BSP: u64 = 1 << 8;
const BASE_EXTD: u64 = 1 << 10;
const BASE_EN: u64 = 1 << 11;
const BASE_DIRECCION: u64 = 0x000F_FFFF_FFFF_F000;

const SVR_ACTIVO: u32 = 1 << 8;
const LVT_MASCARA: u32 = 1 << 16;
const LVT_POLARIDAD_BAJA: u32 = 1 << 13;

const ICR_FIJA: u32 = 0b000 << 8;
const ICR_ENTREGA: u32 = 0b111 << 8;
const ICR_SMI: u32 = 0b010 << 8;
const ICR_NMI: u32 = 0b100 << 8;
const ICR_INIT: u32 = 0b101 << 8;
const ICR_INICIO: u32 = 0b110 << 8;
const ICR_PENDIENTE: u32 = 1 << 12;
const ICR_NIVEL_ACTIVO: u32 = 1 << 14;
const ICR_A_MI: u32 = 0b01 << 18;
const ICR_TODAS_EXCEPTO_YO: u32 = 0b11 << 18;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum Modo {
    SinIniciar = 0,
    X2apic = 1,
    Xapic = 2,
}

static MODO: AtomicU8 = AtomicU8::new(Modo::SinIniciar as u8);
/// Dirección virtual de la página del xAPIC (solo en modo xAPIC).
static BASE_MMIO: AtomicU64 = AtomicU64::new(0);

#[inline]
fn modo() -> Modo {
    match MODO.load(Ordering::Relaxed) {
        1 => Modo::X2apic,
        2 => Modo::Xapic,
        _ => Modo::SinIniciar,
    }
}

/// El APIC local ya está iniciado (en la CPU de arranque).
pub fn esta_listo() -> bool {
    modo() != Modo::SinIniciar
}

/// Indica si se usa x2APIC.
pub fn es_x2apic() -> bool {
    modo() == Modo::X2apic
}

#[inline]
fn leer(desplazamiento: u32) -> u32 {
    match modo() {
        Modo::X2apic => registros::leer_msr(msr::X2APIC_BASE + (desplazamiento >> 4)) as u32,
        Modo::Xapic => {
            let direccion = BASE_MMIO.load(Ordering::Relaxed) + u64::from(desplazamiento);
            // SEGURIDAD: la página del xAPIC está mapeada sin caché en
            // `BASE_MMIO` y el desplazamiento es un registro de 32 bits alineado.
            unsafe { ptr::read_volatile(direccion as *const u32) }
        }
        Modo::SinIniciar => panic!("apic: se leyó un registro antes de iniciar el APIC local"),
    }
}

#[inline]
fn escribir(desplazamiento: u32, valor: u32) {
    match modo() {
        // SEGURIDAD: los registros del x2APIC son MSR propios de esta CPU; los
        // valores los arma este módulo según la tabla de I-008.
        Modo::X2apic => unsafe {
            registros::escribir_msr(msr::X2APIC_BASE + (desplazamiento >> 4), u64::from(valor))
        },
        Modo::Xapic => {
            let direccion = BASE_MMIO.load(Ordering::Relaxed) + u64::from(desplazamiento);
            // SEGURIDAD: como en `leer`.
            unsafe { ptr::write_volatile(direccion as *mut u32, valor) };
        }
        Modo::SinIniciar => panic!("apic: se escribió un registro antes de iniciar el APIC local"),
    }
}

// --- Avisos del propio procesador -------------------------------------------------------

/// Pone la entrada `desplazamiento`, que existe si la última LVT es al menos
/// `ultima`, a entregar en `vector`.
fn programar_lvt(desplazamiento: u32, ultima: u32, vector: u8) -> bool {
    if (leer(DESPL_VERSION) >> 16) & 0xFF < ultima {
        return false;
    }
    escribir(desplazamiento, u32::from(vector));
    true
}

/// Entrega en `vector` los avisos térmicos de esta CPU. `false` si este APIC
/// no tiene esa entrada.
pub fn programar_lvt_termico(vector: u8) -> bool {
    programar_lvt(DESPL_LVT_TERMICO, 5, vector)
}

// --- Espacio extendido del APIC (AMD) -------------------------------------------------

/// Registro de características extendidas (offset 0x400): bits 23:16 dicen
/// cuántas LVT extendidas hay.
const DESPL_CARACTERISTICAS_EXTENDIDAS: u32 = 0x400;
/// Primera LVT extendida (EILVT); cada una ocupa 0x10.
const DESPL_LVT_EXTENDIDA: u32 = 0x500;
/// LVT extendidas que define la arquitectura como mucho.
const MAX_LVT_EXTENDIDAS: u32 = 4;

/// Cantidad de LVT extendidas del APIC de esta CPU (0 si la CPU no anuncia
/// el espacio extendido del APIC: CPUID 0x80000001 ECX bit 3).
pub fn lvt_extendidas() -> u32 {
    let maximo = registros::cpuid(0x8000_0000, 0).eax;
    if maximo < 0x8000_0001 || registros::cpuid(0x8000_0001, 0).ecx & (1 << 3) == 0 {
        return 0;
    }
    ((leer(DESPL_CARACTERISTICAS_EXTENDIDAS) >> 16) & 0xFF).min(MAX_LVT_EXTENDIDAS)
}

/// Lee la LVT extendida `n` de esta CPU. `None` si no existe.
pub fn leer_lvt_extendida(n: u32) -> Option<u32> {
    (n < lvt_extendidas()).then(|| leer(DESPL_LVT_EXTENDIDA + 0x10 * n))
}

/// Programa la LVT extendida `n` de esta CPU con entrega fija al `vector`
/// (sin máscara). Devuelve `false` si no existe o si ya está en uso con otro
/// vector sin máscara (no se toca: otra fuente la usa).
pub fn programar_lvt_extendida(n: u32, vector: u8) -> bool {
    let Some(actual) = leer_lvt_extendida(n) else {
        return false;
    };
    if actual & LVT_MASCARA == 0 && (actual & 0xFF) as u8 != vector {
        return false;
    }
    // Bits 7:0 vector, 10:8 entrega (000 fija), 16 máscara en 0.
    escribir(DESPL_LVT_EXTENDIDA + 0x10 * n, u32::from(vector));
    true
}

/// Escribe el ICR: `bajo` lleva vector, modo de entrega, nivel y abreviatura.
fn escribir_icr(destino: u32, bajo: u32) {
    match modo() {
        Modo::X2apic => {
            registros::mfence();
            // SEGURIDAD: ICR de x2APIC (MSR 0x830), 64 bits con el destino arriba.
            unsafe {
                registros::escribir_msr(
                    msr::X2APIC_BASE + (DESPL_ICR_BAJO >> 4),
                    (u64::from(destino) << 32) | u64::from(bajo),
                )
            };
        }
        Modo::Xapic => {
            if destino > 0xFF {
                crate::error!("apic: destino {} no cabe en el xAPIC (8 bits); IPI no enviada", destino);
                return;
            }
            // Las dos mitades sin que una interrupción meta otra IPI en medio.
            registros::sin_interrupciones(|| {
                esperar_entrega();
                escribir(DESPL_ICR_ALTO, destino << 24);
                escribir(DESPL_ICR_BAJO, bajo);
                esperar_entrega();
            });
        }
        Modo::SinIniciar => panic!("apic: IPI pedida antes de iniciar el APIC local"),
    }
}

/// Espera a que el xAPIC termine de entregar la IPI anterior.
fn esperar_entrega() {
    let mut vigilancia = Vigilancia::nueva();
    while leer(DESPL_ICR_BAJO) & ICR_PENDIENTE != 0 {
        if vigilancia.vuelta() {
            crate::error!("apic: la entrega de una IPI no terminó en 5 s; se sigue");
            return;
        }
    }
}

/// Inicia el APIC local de esta CPU: modo (x2APIC o xAPIC), SVR con el vector
/// espurio 0xFF, LVT de error 0xFE, temporizador enmascarado con vector 0xE0,
/// LINT0 y LINT1 según las NMI locales de la MADT, prioridad 0.
///
/// La primera llamada (CPU de arranque) decide el modo y, en xAPIC, mapea la
/// página del APIC. Debe llamarse con interrupciones apagadas, con la memoria y
/// ACPI ya iniciadas.
pub fn iniciar_local() -> Result<(), Error> {
    let c = caracteristicas();
    let base = registros::leer_msr(msr::APIC_BASE);

    if modo() == Modo::SinIniciar {
        if c.x2apic && !conviene_xapic(base) {
            MODO.store(Modo::X2apic as u8, Ordering::Relaxed);
        } else {
            let fisica = base & BASE_DIRECCION;
            let virtual_ = crate::memoria::zona_nucleo::mapear_mmio(
                crate::memoria::DirFisica(fisica),
                4096,
                Cache::SinCache,
            )?;
            BASE_MMIO.store(virtual_.0, Ordering::Relaxed);
            MODO.store(Modo::Xapic as u8, Ordering::Relaxed);
        }
    }

    // Activar: desactivado → xAPIC → x2APIC (no se puede saltar el paso).
    if base & BASE_EN == 0 {
        // SEGURIDAD: poner EN en APIC_BASE activa el APIC en modo xAPIC con su
        // base actual.
        unsafe { registros::escribir_msr(msr::APIC_BASE, base | BASE_EN) };
    }
    if modo() == Modo::X2apic && base & BASE_EXTD == 0 {
        // SEGURIDAD: de xAPIC activo a x2APIC es una transición válida; la CPU
        // anuncia x2APIC.
        unsafe { registros::escribir_msr(msr::APIC_BASE, base | BASE_EN | BASE_EXTD) };
    }

    let datos = percpu::actual();
    let id = id_local();
    datos.id_apic.store(id, Ordering::Relaxed);
    if let Some(cpu) = crate::acpi::madt::cpus().find(|cpu| cpu.apic_id == id) {
        datos.uid_acpi.store(cpu.uid, Ordering::Relaxed);
    } else {
        crate::aviso!("apic: la CPU con APIC {} no está en la MADT; sin NMI locales", id);
    }

    escribir(DESPL_TPR, 0);
    escribir(DESPL_LVT_TEMPORIZADOR, LVT_MASCARA | u32::from(VECTOR_TEMPORIZADOR));
    let ultima_lvt = (leer(DESPL_VERSION) >> 16) & 0xFF;
    // Con 5 entradas (última = 4) existe la de rendimiento; con 6, también
    // la térmica. Escribir una que no existe en x2APIC daría #GP.
    if ultima_lvt >= 4 {
        escribir(DESPL_LVT_RENDIMIENTO, LVT_MASCARA);
    }
    // En Intel, si el firmware atiende la térmica por SMI (entrega 010) es él
    // quien protege del calor: no se le quita.
    if ultima_lvt >= 5 && !(c.es_intel() && leer(DESPL_LVT_TERMICO) & ICR_ENTREGA == ICR_SMI) {
        escribir(DESPL_LVT_TERMICO, LVT_MASCARA);
    }
    if ultima_lvt >= 6 && c.es_intel() {
        escribir(DESPL_LVT_CMCI, LVT_MASCARA);
    }
    let (lint0, lint1) = lints_de(datos.uid_acpi());
    escribir(DESPL_LVT_LINT0, lint0);
    escribir(DESPL_LVT_LINT1, lint1);
    escribir(DESPL_LVT_ERROR, u32::from(VECTOR_ERROR_APIC));
    // ESR: escribir antes de leer; en xAPIC dos veces seguidas lo limpia.
    escribir(DESPL_ESR, 0);
    escribir(DESPL_ESR, 0);
    escribir(DESPL_SVR, SVR_ACTIVO | u32::from(VECTOR_ESPURIO));
    // Termina cualquier interrupción que el firmware haya dejado en servicio.
    escribir(DESPL_EOI, 0);
    Ok(())
}

/// En un Intel que el firmware dejó en xAPIC se sigue en xAPIC si alcanza a
/// todas las CPU: Intel pide encender el remapeo de interrupciones junto con
/// x2APIC, y el firmware que lo quiere (o que ya no admite xAPIC) lo deja puesto.
fn conviene_xapic(base: u64) -> bool {
    let c = caracteristicas();
    c.es_intel()
        && !c.hipervisor
        && base & BASE_EXTD == 0
        && !crate::acpi::madt::cpus().any(|cpu| cpu.habilitada && cpu.apic_id >= 0xFF)
}

/// Interrupción de errores corregidos de los Intel (CMCI). `false` si el APIC de
/// esta CPU no tiene esa entrada.
pub fn programar_cmci(vector: u8) -> bool {
    if (leer(DESPL_VERSION) >> 16) & 0xFF < 6 {
        return false;
    }
    escribir(DESPL_LVT_CMCI, u32::from(vector));
    true
}

/// Valores de LVT LINT0 y LINT1 para la CPU con ese UID, según la MADT. Si
/// la MADT no declara ninguna NMI local, LINT1 queda como NMI (lo habitual) y
/// LINT0 enmascarado (el PIC 8259 no se usa). Las NMI se entregan siempre por
/// flanco: el bit de nivel solo vale para entrega fija o ExtINT.
fn lints_de(uid: u32) -> (u32, u32) {
    let mut lints = [LVT_MASCARA, LVT_MASCARA];
    let mut declaradas = false;
    for nmi in crate::acpi::madt::nmis_locales() {
        declaradas = true;
        if nmi.uid_procesador != crate::acpi::madt::TODAS_LAS_CPU && nmi.uid_procesador != uid {
            continue;
        }
        let Some(lint) = lints.get_mut(usize::from(nmi.lint)) else {
            crate::aviso!("apic: la MADT da una NMI en LINT{}, que no existe; se ignora", nmi.lint);
            continue;
        };
        let mut valor = ICR_NMI;
        if nmi.polaridad == crate::acpi::Polaridad::Baja {
            valor |= LVT_POLARIDAD_BAJA;
        }
        *lint = valor;
    }
    if !declaradas {
        lints[1] = ICR_NMI;
    }
    (lints[0], lints[1])
}

/// Remapea el PIC 8259 a 0x20..0x2F y lo enmascara entero. Lo llama la CPU de
/// arranque una vez: así una interrupción espuria del PIC nunca cae en un
/// vector de excepción.
pub fn enmascarar_pic() {
    const PIC1_ORDEN: u16 = 0x20;
    const PIC1_DATOS: u16 = 0x21;
    const PIC2_ORDEN: u16 = 0xA0;
    const PIC2_DATOS: u16 = 0xA1;
    const ESPERA: u16 = 0x80;
    let secuencia: [(u16, u8); 10] = [
        (PIC1_ORDEN, 0x11),
        (PIC2_ORDEN, 0x11),
        (PIC1_DATOS, super::idt::VECTOR_PIC_INICIO),
        (PIC2_DATOS, super::idt::VECTOR_PIC_INICIO + 8),
        (PIC1_DATOS, 0x04),
        (PIC2_DATOS, 0x02),
        (PIC1_DATOS, 0x01),
        (PIC2_DATOS, 0x01),
        (PIC1_DATOS, 0xFF),
        (PIC2_DATOS, 0xFF),
    ];
    registros::sin_interrupciones(|| {
        for (puerto, valor) in secuencia {
            // SEGURIDAD: los puertos 0x20/0x21/0xA0/0xA1 son del PIC 8259, que
            // solo maneja el núcleo; 0x80 es el puerto de diagnóstico POST,
            // escribirlo solo deja pasar el tiempo de una operación de E/S.
            unsafe {
                registros::salida_puerto_8(puerto, valor);
                registros::salida_puerto_8(ESPERA, 0);
            }
        }
    });
}

/// Fin de interrupción.
#[inline]
pub fn eoi() {
    // En KVM el anfitrión puede haberlo dado ya por hecho (`anfitriones::kvm`).
    if !crate::anfitriones::kvm::fin_de_interrupcion_ahorrado() {
        escribir(DESPL_EOI, 0);
    }
}

/// ID del APIC local de esta CPU (32 bits en x2APIC, 8 en xAPIC).
pub fn id_local() -> u32 {
    match modo() {
        Modo::X2apic => leer(DESPL_ID),
        _ => leer(DESPL_ID) >> 24,
    }
}

/// Indica si el vector está en servicio en el APIC de esta CPU (ISR).
pub fn en_servicio(vector: u8) -> bool {
    let registro = DESPL_ISR + 0x10 * (u32::from(vector) / 32);
    leer(registro) & (1 << (vector % 32)) != 0
}

/// Lee el registro de errores del APIC (ESR) y lo deja limpio.
pub fn leer_y_limpiar_error() -> u32 {
    escribir(DESPL_ESR, 0);
    leer(DESPL_ESR)
}

/// Descripción del bit de error más significativo del ESR.
pub fn describir_error(estado: u32) -> &'static str {
    const NOMBRES: [&str; 8] = [
        "suma de envío",
        "suma de recepción",
        "aceptación de envío",
        "aceptación de recepción",
        "IPI redirigible",
        "vector ilegal enviado",
        "vector ilegal recibido",
        "dirección de registro ilegal",
    ];
    match (0..8).rev().find(|&b| estado & (1 << b) != 0) {
        Some(b) => NOMBRES[b],
        None => "sin error",
    }
}

/// IPI de vector fijo a una CPU por su ID de APIC.
pub fn enviar_ipi(apic_destino: u32, vector: u8) {
    escribir_icr(apic_destino, ICR_FIJA | ICR_NIVEL_ACTIVO | u32::from(vector));
}

/// IPI de vector fijo a todas las CPU salvo esta.
pub fn enviar_ipi_todas_excepto_yo(vector: u8) {
    escribir_icr(0, ICR_FIJA | ICR_NIVEL_ACTIVO | ICR_TODAS_EXCEPTO_YO | u32::from(vector));
}

/// IPI de vector fijo a esta misma CPU.
pub fn enviar_auto_ipi(vector: u8) {
    match modo() {
        Modo::X2apic => escribir(DESPL_AUTO_IPI, u32::from(vector)),
        _ => escribir_icr(0, ICR_FIJA | ICR_NIVEL_ACTIVO | ICR_A_MI | u32::from(vector)),
    }
}

/// NMI a una CPU por su ID de APIC.
pub fn enviar_nmi(apic_destino: u32) {
    escribir_icr(apic_destino, ICR_NMI | ICR_NIVEL_ACTIVO);
}

/// NMI a todas las CPU salvo esta.
pub fn enviar_nmi_todas_excepto_yo() {
    escribir_icr(0, ICR_NMI | ICR_NIVEL_ACTIVO | ICR_TODAS_EXCEPTO_YO);
}

/// IPI INIT: deja a la CPU destino esperando una IPI de inicio.
pub fn enviar_init(apic_destino: u32) {
    escribir_icr(apic_destino, ICR_INIT | ICR_NIVEL_ACTIVO);
}

/// IPI de inicio (SIPI): la CPU destino arranca en modo real en
/// `pagina_vector × 4096`.
pub fn enviar_sipi(apic_destino: u32, pagina_vector: u8) {
    escribir_icr(apic_destino, ICR_INICIO | ICR_NIVEL_ACTIVO | u32::from(pagina_vector));
}

/// Arma el temporizador en modo "una vez" con vector 0xE0. `cuenta` = 0 lo
/// detiene.
pub fn temporizador_una_vez(cuenta: u32) {
    escribir(DESPL_LVT_TEMPORIZADOR, u32::from(VECTOR_TEMPORIZADOR));
    escribir(DESPL_CUENTA_INICIAL, cuenta);
}

/// Detiene el temporizador y lo enmascara.
pub fn temporizador_detener() {
    escribir(DESPL_LVT_TEMPORIZADOR, LVT_MASCARA | u32::from(VECTOR_TEMPORIZADOR));
    escribir(DESPL_CUENTA_INICIAL, 0);
}

/// Cuenta que le queda al temporizador.
pub fn temporizador_cuenta_actual() -> u32 {
    leer(DESPL_CUENTA_ACTUAL)
}

/// Fija el divisor del temporizador: 1, 2, 4, 8, 16, 32, 64 o 128. Otro valor
/// es un error del núcleo.
pub fn temporizador_divisor(divisor: u8) {
    let codigo = match divisor {
        1 => 0xB,
        2 => 0x0,
        4 => 0x1,
        8 => 0x2,
        16 => 0x3,
        32 => 0x8,
        64 => 0x9,
        128 => 0xA,
        _ => panic!("apic: divisor del temporizador inválido (debe ser potencia de 2 entre 1 y 128)"),
    };
    escribir(DESPL_DIVISOR, codigo);
}

/// Indica si esta CPU es la de arranque según APIC_BASE.
pub fn es_cpu_de_arranque() -> bool {
    registros::leer_msr(msr::APIC_BASE) & BASE_BSP != 0
}
