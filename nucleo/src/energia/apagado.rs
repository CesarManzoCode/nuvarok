//! Apagado (S5) y reinicio.
//!
//! [I-013](../../../docs/investigacion/externa/I-013.md), sección 5.
//!
//! Los dos detienen primero las demás CPU (`cpu::ipi::parar_las_demas`).
//! Desde ahí ya no se escribe en el registro: su candado pudo quedar tomado
//! por una CPU detenida. Lo que falle después se muestra con la pantalla de
//! fallo (D-035), que no depende de candados. Después se apagan las unidades
//! de la IOMMU Intel, para que el firmware no las encuentre traduciendo.
//!
//! # Apagado
//! `_PTS(5)`; con las interrupciones apagadas, todos los GPE deshabilitados y
//! los estados limpios (solo el botón de encendido queda habilitado); caché
//! vaciada; y el `SLP_TYP` de `\_S5` escrito en PM1a/PM1b con SLP_EN. Si a
//! los 3 s la máquina sigue encendida, se intenta `ResetSystem` de UEFI
//! (`efi::apagar`); si también vuelve, es un fallo.
//!
//! # Reinicio
//! En orden, cada forma con 500 ms para surtir efecto: el registro de
//! reinicio de la FADT (si la FADT lo anuncia), el puerto 0xCF9 (reinicio
//! completo), el controlador de teclado 8042 (0xFE al puerto 0x64),
//! `ResetSystem` de UEFI en caliente (si el cargador dejó los servicios de
//! ejecución; va después del hardware porque depende del código del firmware)
//! y, si nada funcionó, una triple falta (IDT vacía y una excepción).

use core::arch::asm;
use core::convert::Infallible;

use comun::llamadas::Error;

use super::{eventos, registros_acpi};
use crate::acpi::aml;
use crate::acpi::fadt::{self, ESPACIO_MEMORIA};
use crate::cpu::registros;

const ESPERA_APAGADO_NS: u64 = 3_000_000_000;
const ESPERA_REINICIO_NS: u64 = 500_000_000;
const PUERTO_REINICIO_PCI: u16 = 0xCF9;
const CF9_REINICIO_DURO: u8 = 0x02;
const CF9_REINICIAR: u8 = 0x04;
const PUERTO_ESTADO_8042: u16 = 0x64;
const ESTADO_8042_ENTRADA_LLENA: u8 = 1 << 1;
const ORDEN_8042_REINICIO: u8 = 0xFE;
/// Cuánto se espera a que el 8042 acepte una orden.
const ESPERA_8042_NS: u64 = 10_000_000;

/// Deja lista la memoria de los registros que se usan con las demás CPU
/// detenidas (el de reinicio, si es de memoria, se mapea aquí).
pub fn iniciar() {
    if let Some(f) = fadt::fadt()
        && f.reset_soportado()
        && let Some(reinicio) = f.reset_reg.as_ref()
        && reinicio.espacio == ESPACIO_MEMORIA
        && let Err(e) = reinicio.leer()
    {
        crate::aviso!("energía: el registro de reinicio de la FADT no se pudo mapear ({:?})", e);
    }
}

/// Apaga la máquina (S5). Solo vuelve si no se pudo empezar; desde que se
/// detienen las demás CPU, un fallo se muestra con la pantalla de fallo.
pub fn apagar() -> Result<Infallible, Error> {
    let (tipo_a, tipo_b) = aml::estado_reposo(5).ok_or(Error::NoSoportado)?;
    if !registros_acpi::listos() {
        return Err(Error::EstadoIncorrecto);
    }
    eventos::armar_despertadores(5, false);
    if let Err(e) = aml::preparar_reposo(5) {
        crate::error!("energía: _PTS(5) falló ({}); se apaga igual", e);
    }
    crate::medicion::traza::cerrar_caja();
    crate::info!("energía: apagando (S5, SLP_TYP {}/{})", tipo_a, tipo_b);

    let quedan = crate::cpu::ipi::parar_las_demas();
    registros::deshabilitar_interrupciones();
    let gpe_apagados = registros_acpi::gpe_fijar_todas(|_| false);
    let gpe_limpios = registros_acpi::gpe_limpiar_todas();
    let pm1_habilitado = registros_acpi::pm1_fijar_habilitacion(registros_acpi::pm1::BOTON_ENCENDIDO);
    let pm1_limpio = registros_acpi::pm1_limpiar(registros_acpi::pm1::ESTADOS);
    crate::aparatos::iommu::apagar_para_salir();
    registros::wbinvd();
    let escrito = registros_acpi::escribir_reposo(tipo_a, tipo_b);
    if escrito.is_ok() {
        crate::reloj::esperar_ns(ESPERA_APAGADO_NS);
    }
    // S5 no apagó: respaldo de UEFI. Solo vuelve si no lo hay o si falló.
    let uefi = match crate::efi::apagar() {
        Ok(nunca) => match nunca {},
        Err(e) => e,
    };
    panic!(
        "energía: la máquina no se apagó (S5, SLP_TYP {}/{}): escritura {:?}; GPE apagados {:?}, limpios {:?}; PM1 habilitado {:?}, limpio {:?}; CPU que no se detuvieron: {}; ResetSystem de UEFI: {:?}",
        tipo_a, tipo_b, escrito, gpe_apagados, gpe_limpios, pm1_habilitado, pm1_limpio, quedan, uefi
    );
}

/// Espera a que el 8042 pueda recibir una orden. `false` si no hay 8042 o no responde.
fn esperar_8042() -> bool {
    let inicio = registros::leer_tsc();
    let limite = crate::reloj::ns_a_tsc(ESPERA_8042_NS);
    loop {
        // SEGURIDAD: leer el estado del 8042 no tiene efectos.
        let estado = unsafe { registros::entrada_puerto_8(PUERTO_ESTADO_8042) };
        if estado == 0xFF {
            return false;
        }
        if estado & ESTADO_8042_ENTRADA_LLENA == 0 {
            return true;
        }
        if registros::leer_tsc().wrapping_sub(inicio) > limite {
            return false;
        }
        registros::pausa();
    }
}

/// Reinicia la máquina.
pub fn reiniciar() -> ! {
    let fadt = fadt::fadt();
    let registro_fadt = fadt.filter(|f| f.reset_soportado()).and_then(|f| f.reset_reg.as_ref().map(|r| (r, f.reset_valor)));
    let uefi = crate::efi::disponible();
    crate::info!(
        "energía: reiniciando ({}0xCF9, 8042{})",
        if registro_fadt.is_some() { "registro de la FADT, " } else { "" },
        if uefi { ", UEFI" } else { "" }
    );
    crate::medicion::traza::cerrar_caja();
    crate::cpu::ipi::parar_las_demas();
    registros::deshabilitar_interrupciones();
    crate::aparatos::iommu::apagar_para_salir();
    // El registro del núcleo vive en memoria que sobrevive al reinicio en caliente.
    registros::wbinvd();

    if let Some((registro, valor)) = registro_fadt {
        // Si la escritura falla no hay a quién decirlo (el registro puede
        // estar tomado por una CPU detenida): se sigue con la forma siguiente.
        if registro.escribir(u64::from(valor)).is_ok() {
            crate::reloj::esperar_ns(ESPERA_REINICIO_NS);
        }
    }

    // SEGURIDAD: 0xCF9 es el registro de reinicio de la plataforma (en AMD y
    // en Intel); primero se elige el reinicio completo y después se dispara.
    unsafe {
        registros::salida_puerto_8(PUERTO_REINICIO_PCI, CF9_REINICIO_DURO);
        registros::salida_puerto_8(PUERTO_REINICIO_PCI, CF9_REINICIO_DURO | CF9_REINICIAR);
    }
    crate::reloj::esperar_ns(ESPERA_REINICIO_NS);

    if esperar_8042() {
        // SEGURIDAD: 0xFE al puerto de órdenes del 8042 pulsa la línea de
        // reinicio del procesador; el 8042 aceptaba órdenes.
        unsafe { registros::salida_puerto_8(PUERTO_ESTADO_8042, ORDEN_8042_REINICIO) };
        crate::reloj::esperar_ns(ESPERA_REINICIO_NS);
    }

    // `ResetSystem` en caliente, después de las formas del hardware: depende
    // del código del firmware, que puede fallar; si vuelve, queda la triple falta.
    if uefi && crate::efi::reiniciar(false).is_err() {
        crate::reloj::esperar_ns(ESPERA_REINICIO_NS);
    }

    let idt_vacia = [0u8; 10];
    // SEGURIDAD: es el final a propósito: con una IDT de límite 0, la
    // excepción de `int3` no tiene manejador, la doble falta tampoco y el
    // procesador se reinicia (triple falta). Las demás CPU están detenidas.
    unsafe {
        asm!("lidt [{0}]", "int3", in(reg) idt_vacia.as_ptr(), options(noreturn));
    }
}
