//! Relevo del temporizador del APIC para los procesadores donde se detiene en
//! C3 (los que no anuncian ARAT, CPUID 6 EAX bit 2): mientras una CPU duerme
//! hondo, su próximo plazo lo cuida un comparador del HPET, que despierta a la
//! CPU de arranque; esta le manda a la dormida su vector de temporizador.
//!
//! [I-062](../../../docs/investigacion/externa/I-062.md), sección 1.
//!
//! Se usa el comparador 0 con el reemplazo heredado del HPET: su interrupción
//! llega por la línea de la IRQ 0 (que el PIT deja de usar), sin quitarle una
//! entrada del IOAPIC a ningún aparato. Un HPET que no tenga ese modo no sirve
//! de relevo, y entonces quien pregunta (`disponible`) no debe pasar de C1.
//!
//! Orden de candados: `PLAZOS` es una hoja; nunca con la cola de temporizadores.

use core::sync::atomic::{AtomicBool, Ordering};

use comun::llamadas::{Error, Instante, PLAZO_INFINITO};

use super::hpet;
use crate::cpu::percpu::{self, MAX_CPUS};
use crate::cpu::{MarcoInterrupcion, apic, idt, ioapic};
use crate::sinc::Candado;

struct Plazos {
    /// Plazo de cada CPU dormida; `PLAZO_INFINITO` si no duerme o no espera nada.
    de_cpu: [Instante; MAX_CPUS],
    /// Para cuándo está puesto el comparador.
    programado: Instante,
}

static PLAZOS: Candado<Plazos> =
    Candado::new(Plazos { de_cpu: [PLAZO_INFINITO; MAX_CPUS], programado: PLAZO_INFINITO });
static LISTO: AtomicBool = AtomicBool::new(false);

/// Hay relevo: las CPU pueden dormir en estados que detienen su APIC.
#[inline]
pub fn disponible() -> bool {
    LISTO.load(Ordering::Relaxed)
}

/// Prepara el relevo. Una vez, en la CPU de arranque, con el IOAPIC listo.
/// Falla con `NoSoportado` si no hay HPET que sirva.
pub fn iniciar() -> Result<(), Error> {
    if disponible() {
        return Ok(());
    }
    if !hpet::admite_reemplazo() {
        return Err(Error::NoSoportado);
    }
    let vector = idt::reservar_vector()?;
    idt::registrar(vector, al_vencer, 0)?;
    let (gsi, disparo, polaridad) = ioapic::gsi_de_irq_isa(0);
    let destino = percpu::de(0).ok_or(Error::EstadoIncorrecto)?.id_apic();
    ioapic::enrutar(gsi, vector, destino, disparo, polaridad)?;
    hpet::encender_reemplazo();
    ioapic::desenmascarar(gsi)?;
    LISTO.store(true, Ordering::Release);
    crate::info!("reloj: el HPET releva al temporizador del APIC en reposo hondo (GSI {gsi}, vector {vector:#x})");
    Ok(())
}

/// El HPET volvió de S3 con el reemplazo apagado: se enciende de nuevo. En la
/// CPU de arranque, con las demás detenidas.
pub(super) fn reanudar() {
    if !disponible() {
        return;
    }
    if !hpet::admite_reemplazo() {
        // Sin él, `disponible` falso deja a las CPU en C1.
        LISTO.store(false, Ordering::Release);
        crate::error!("reloj: el HPET ya no puede relevar al temporizador del APIC; el reposo queda en C1");
        return;
    }
    hpet::encender_reemplazo();
    let mut p = PLAZOS.lock();
    p.programado = PLAZO_INFINITO;
    programar(&mut p);
}

/// Pone el comparador para el plazo más cercano. Un plazo que ya pasó se pone
/// igual: la interrupción sale enseguida.
fn programar(p: &mut Plazos) {
    let proximo = p.de_cpu[..percpu::cantidad()].iter().copied().min().unwrap_or(PLAZO_INFINITO);
    if proximo == p.programado {
        return;
    }
    p.programado = proximo;
    if proximo == PLAZO_INFINITO {
        hpet::detener_comparador();
    } else {
        let falta = proximo.saturating_sub(super::monotonico());
        hpet::programar_comparador(u64::try_from(falta).unwrap_or(0));
    }
}

/// Esta CPU va a detener su APIC: el HPET cuida su próximo plazo. Con las
/// interrupciones apagadas; al volver se llama a `salir`.
pub fn entrar() {
    let Some(limite) = super::temporizadores::proximo_limite() else { return };
    let mut p = PLAZOS.lock();
    p.de_cpu[percpu::indice()] = limite;
    if limite < p.programado {
        programar(&mut p);
    }
}

/// Esta CPU volvió: su APIC se programa otra vez. Con las interrupciones apagadas.
pub fn salir() {
    // El comparador no se atrasa: un disparo de más solo reprograma.
    PLAZOS.lock().de_cpu[percpu::indice()] = PLAZO_INFINITO;
    super::temporizadores::reprogramar_tras_detenerse();
}

/// Venció el comparador (en la CPU de arranque).
fn al_vencer(_: &mut MarcoInterrupcion, _: usize) {
    let ahora = super::monotonico();
    let mut p = PLAZOS.lock();
    for cpu in 0..percpu::cantidad() {
        if p.de_cpu[cpu] > ahora {
            continue;
        }
        p.de_cpu[cpu] = PLAZO_INFINITO;
        if let Some(datos) = percpu::de(cpu) {
            // También a sí misma: su APIC pudo quedar detenido.
            apic::enviar_ipi(datos.id_apic(), idt::VECTOR_TEMPORIZADOR);
        }
    }
    p.programado = PLAZO_INFINITO;
    programar(&mut p);
}
