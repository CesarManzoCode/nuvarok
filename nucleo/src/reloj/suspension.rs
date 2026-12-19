//! El reloj ante la suspensión a RAM (S3).
//!
//! En S3 el TSC de todas las CPU, el HPET y el APIC local vuelven a su estado
//! de encendido. El monotónico no cuenta el tiempo dormido: al despertar sigue
//! desde lo anotado al dormir, y el TSC que ve el núcleo también, para que
//! ningún plazo medido con él (la vigilancia de los candados, las esperas)
//! vea un salto hacia atrás. La hora de pared se vuelve a tomar del RTC.
//!
//! Orden (lo sigue `energia::suspension`):
//! 1. `suspender()` en la CPU de arranque, con las interrupciones apagadas y
//!    las demás CPU estacionadas: solo anota el TSC y el monotónico.
//! 2. Al despertar, `reanudar()` en la CPU de arranque, con las
//!    interrupciones apagadas, después de `cpu::reanudar_esta_cpu` (APIC
//!    local ya iniciado) y antes de despertar a las demás.
//! 3. `reanudar_cpu()` en cada secundaria al volver, con las interrupciones
//!    apagadas, mientras la de arranque llama en bucle a
//!    `atender_sincronizacion_tsc`.
//!
//! Ninguna hace llamadas remotas ni duerme.

use core::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};

use comun::llamadas::{Error, Instante};

use super::{
    CPUS_VERIFICADAS, Escala, LISTO, NS_POR_SEGUNDO, PARED, ULTIMO_CPU, ULTIMO_GLOBAL, USAR_TSC, convertir,
    escala_actual, guardar_escala, hpet, monotonico, recalcular_confianza, republicar, rtc, temporizadores, tsc,
};
use crate::cpu::percpu::indice;

/// TSC de la CPU de arranque anotado al dormir.
static TSC_ANOTADO: AtomicU64 = AtomicU64::new(0);
/// Mayor monotónico que pudo haber visto cualquier CPU antes de dormir.
static MONOTONICO_ANOTADO: AtomicI64 = AtomicI64::new(0);
/// `true` desde `suspender` hasta que `reanudar` termina.
static ANOTADO: AtomicBool = AtomicBool::new(false);

/// Anota el TSC de esta CPU y el último tiempo monotónico, justo antes de
/// dormir. No cambia nada más: si al final no se duerme, el reloj sigue igual.
///
/// Se llama en la CPU de arranque con las interrupciones apagadas y las demás
/// CPU estacionadas. Antes de `iniciar` no hay nada que anotar.
pub fn suspender() {
    if !LISTO.load(Ordering::Acquire) {
        return;
    }
    let tsc_ahora = tsc::leer_corregido();
    // El valor que daría el monotónico ahora, calculado sin tocar los últimos
    // devueltos, y el mayor que ya devolvió en cualquier CPU: al despertar
    // ninguna lo verá retroceder.
    let ahora: Instante = if USAR_TSC.load(Ordering::Relaxed) {
        convertir(&escala_actual(), tsc_ahora)
    } else {
        i64::try_from(hpet::nanosegundos()).unwrap_or(i64::MAX)
    };
    let ultimo = ULTIMO_CPU
        .0
        .iter()
        .map(|valor| valor.load(Ordering::Relaxed))
        .fold(ahora.max(ULTIMO_GLOBAL.load(Ordering::Acquire)), Ord::max);
    TSC_ANOTADO.store(tsc_ahora, Ordering::Relaxed);
    MONOTONICO_ANOTADO.store(ultimo, Ordering::Relaxed);
    ANOTADO.store(true, Ordering::Release);
}

/// Repone el reloj en la CPU de arranque al despertar de S3, con las
/// interrupciones apagadas, el APIC local ya iniciado y las demás CPU todavía
/// dormidas:
///
/// 1. El HPET, si estaba en uso, vuelve con su configuración y el contador
///    cargado con el monotónico anotado. Si no vuelve, se deja de usar y el
///    monotónico pasa a salir del TSC.
/// 2. El TSC sigue desde lo anotado (`tsc::continuar_desde`) y la escala se
///    ancla en ese punto: el monotónico sigue desde lo anotado y el tiempo
///    dormido no cuenta. Si la CPU no deja escribir el TSC, la escala se
///    ancla en su valor actual: el monotónico sigue igual, pero lo que el
///    núcleo mida con el TSC crudo a través de la suspensión no vale (queda
///    registrado).
/// 3. Hasta que cada secundaria vuelva a alinear su TSC, los programas no lo
///    leen directo.
/// 4. La hora de pared se vuelve a leer del RTC; nunca queda antes de la que
///    había al dormir (el tiempo dormido no puede ser negativo). Si el RTC no
///    se puede leer, sigue desde la de antes de dormir.
/// 5. Se vuelve a publicar la página de tiempo y se rearma el temporizador del
///    APIC de esta CPU para sus temporizadores pendientes, cuyos plazos siguen
///    valiendo porque el monotónico no saltó.
///
/// Falla con `EstadoIncorrecto` si no hubo `suspender` o no es la CPU de
/// arranque, y con el error del temporizador del APIC si no se pudo rearmar.
pub fn reanudar() -> Result<(), Error> {
    if !LISTO.load(Ordering::Acquire) || !ANOTADO.load(Ordering::Acquire) || indice() != 0 {
        return Err(Error::EstadoIncorrecto);
    }
    let tsc_anotado = TSC_ANOTADO.load(Ordering::Relaxed);
    let monotonico_anotado = MONOTONICO_ANOTADO.load(Ordering::Relaxed);

    // 1. HPET.
    if hpet::disponible()
        && let Err(e) = hpet::reanudar(u64::try_from(monotonico_anotado).unwrap_or(0))
    {
        crate::error!("reloj: el HPET no volvió de S3 ({:?}); se deja de usar", e);
    }

    // 2. TSC y escala.
    let ancla = match tsc::continuar_desde(tsc_anotado) {
        Ok(()) => tsc_anotado,
        Err(e) => {
            let actual = tsc::leer_corregido();
            crate::error!(
                "reloj: el TSC de la CPU de arranque no se pudo hacer seguir desde {} al volver de S3 ({:?}; vale {}); \
                 el monotónico sigue desde lo anotado, pero las medidas del TSC que cruzan la suspensión no valen",
                tsc_anotado,
                e,
                actual
            );
            actual
        }
    };
    guardar_escala(Escala {
        tsc_base: ancla,
        ns_base: monotonico_anotado,
        ..escala_actual()
    });
    // La misma regla que en `iniciar`: el TSC, salvo que no sea invariante y
    // haya un HPET de 64 bits en el que confiar.
    let usar_tsc = tsc::invariante() || !(hpet::disponible() && hpet::contador_64());
    if usar_tsc && !USAR_TSC.load(Ordering::Relaxed) {
        crate::aviso!("reloj: sin HPET al volver de S3, el monotónico sale del TSC, que no es invariante");
    }
    USAR_TSC.store(usar_tsc, Ordering::Relaxed);

    // 3. Confianza: cada secundaria vuelve a contar en `reanudar_cpu`.
    CPUS_VERIFICADAS.store(0, Ordering::Relaxed);
    recalcular_confianza();

    // 4. Hora de pared.
    match rtc::segundos_desde_1970() {
        Ok(segundos) => {
            let mono = monotonico();
            let mut pared = PARED.lock();
            let al_dormir = pared.en(monotonico_anotado);
            let ns = segundos.saturating_mul(NS_POR_SEGUNDO).max(al_dormir);
            pared.desplazamiento_ns = ns.saturating_sub(mono);
            pared.referencia_ns = mono;
        }
        Err(e) => crate::aviso!(
            "reloj: no se pudo leer el RTC al volver de S3 ({:?}); la hora de pared sigue desde la de antes de dormir, sin contar lo dormido",
            e
        ),
    }

    // 5. Página de tiempo y temporizadores de esta CPU.
    republicar();
    temporizadores::iniciar_cpu()?;
    ANOTADO.store(false, Ordering::Release);

    let ahora = rtc::desde_segundos(super::pared().div_euclid(NS_POR_SEGUNDO));
    crate::info!(
        "reloj: de vuelta de S3: monotónico desde {} ns, TSC desde {}; hora UTC {:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        monotonico_anotado,
        ancla,
        ahora.anio,
        ahora.mes,
        ahora.dia,
        ahora.hora,
        ahora.minuto,
        ahora.segundo
    );
    Ok(())
}

/// Repone el reloj en una CPU secundaria al volver de S3, con las
/// interrupciones apagadas, el APIC local ya iniciado y la de arranque
/// llamando en bucle a `atender_sincronizacion_tsc`: alinea su TSC con el de
/// la de arranque (`tsc::sincronizar_al_reanudar`) y rearma su temporizador
/// del APIC para sus temporizadores pendientes.
///
/// Falla con `EstadoIncorrecto` en la CPU de arranque o antes de `iniciar`, y
/// con el error de la medición si nadie atendió la sincronización: sin ella el
/// TSC de esta CPU quedaría horas atrás de lo que el núcleo ya vio.
pub fn reanudar_cpu() -> Result<(), Error> {
    if !LISTO.load(Ordering::Acquire) || indice() == 0 {
        return Err(Error::EstadoIncorrecto);
    }
    if let Err(e) = tsc::sincronizar_al_reanudar() {
        crate::error!(
            "reloj: no se pudo alinear el TSC de la CPU {} con el de la de arranque al volver de S3 ({:?})",
            indice(),
            e
        );
        return Err(e);
    }
    CPUS_VERIFICADAS.fetch_add(1, Ordering::Relaxed);
    let resultado = temporizadores::iniciar_cpu();
    recalcular_confianza();
    republicar();
    resultado
}
