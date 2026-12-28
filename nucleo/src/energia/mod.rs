//! Energía: reposo de las CPU (estados C), frecuencia (CPPC o estados P),
//! apagado, reinicio, suspensión a RAM (S3), reposo activo (S0 de baja
//! energía), eventos de ACPI y temperatura.
//!
//! La declaración de la pieza es `docs/declaraciones/energia.md`; los datos
//! de la máquina de referencia y los principios, [I-013](../../../docs/investigacion/externa/I-013.md).
//!
//! # Orden de arranque
//! `iniciar` va en la CPU de arranque, con un hilo de contexto normal (no en
//! una interrupción), después de: `acpi::iniciar` y el intérprete AML,
//! la memoria, `reloj::iniciar`, `cpu::ioapic::iniciar`, el arranque de las
//! CPU secundarias (`cpu::smp`) y `tareas::iniciar` (crea el hilo «energia»).
//! Ella misma corre `iniciar_cpu` en todas las CPU en línea. Antes de
//! `iniciar`, `reposo` funciona igual (C1 por HLT).

mod apagado;
mod eventos;
mod frecuencia;
mod generador;
mod hfi;
pub mod hibernacion;
mod plataforma;
mod rapl;
mod registros_acpi;
mod reposo;
pub mod reposo_activo;
mod reposo_intel;
mod suspension;
mod temperatura;
mod termico;

use comun::llamadas::{Error, InfoEnergia, MedicionEnergia};

pub use apagado::{apagar, reiniciar};
pub use eventos::{
    anfitrion_pide,
    EVENTO_SUSPENDIENDO, PAQUETE_NOTIFICACION_ACPI, PLAZO_CONFORMIDAD_NS, alcance_despertador, armar_despertador,
    desarmar_despertador,
    leer_eventos, paquete_de_notificacion, rearmar_gpe, reclamar_gpe,
    registrar_puerto_notificaciones, revisar_notificaciones, soltar_gpe, suscribir,
};
pub use frecuencia::{
    CONTROL_CPPC, CONTROL_ESTADOS_P, CONTROL_NINGUNO, MODO_AHORRO, MODO_EQUILIBRADO, MODO_FIJA, MODO_RENDIMIENTO,
    al_empezar_trabajo, fijar_politica, pedido as rendimiento_pedido, politica, resumen as resumen_frecuencia,
};
pub use generador::es_generador_de_eventos;
pub use plataforma::{Participante, registrar_participante};
pub use reposo::{EstadisticaEstadoC, MAX_ESTADOS_C, estadisticas as estadisticas_reposo, reposo, residencias};
pub use suspension::suspender;
pub use rapl::limitar as limitar_potencia;
pub use termico::frenadas;
pub use temperatura::{leer_smn, temperatura_mc, ultima_lectura_mc};

/// Estadísticas de energía de una CPU.
#[derive(Clone, Copy, Debug)]
pub struct EstadisticasCpu {
    /// Estados C, del más somero al más hondo (`cantidad_estados` válidos).
    pub estados: [EstadisticaEstadoC; MAX_ESTADOS_C],
    pub cantidad_estados: usize,
    /// Tipo del estado C en que está ahora (0 = trabajando).
    pub estado_actual: u8,
    /// Último pedido del gobernador: rendimiento CPPC o índice de estado P.
    pub rendimiento_pedido: u32,
    /// Tctl del procesador en milésimas de °C (es del paquete, igual en todas).
    pub temperatura_mc: Option<i32>,
}

/// Estadísticas de la CPU `cpu`, o `None` si no existe o `iniciar` no corrió.
pub fn estadisticas(cpu: usize) -> Option<EstadisticasCpu> {
    let (estados, cantidad_estados, estado_actual) = reposo::estadisticas(cpu)?;
    Some(EstadisticasCpu {
        estados,
        cantidad_estados,
        estado_actual,
        rendimiento_pedido: frecuencia::pedido(cpu),
        temperatura_mc: temperatura::temperatura_mc().ok(),
    })
}

/// Lo que `EnergiaInfo` entrega. `estados_reposo` tiene solo los estados que
/// el núcleo sabe hacer en esta máquina: S0 siempre, S3 y S5 si el firmware
/// los declara.
pub fn info() -> InfoEnergia {
    let mut estados_reposo = 1u32;
    if suspension::disponible() {
        estados_reposo |= 1 << 3;
    }
    if hibernacion::disponible() && crate::acpi::aml::estado_reposo(4).is_some() {
        estados_reposo |= 1 << 4;
    }
    if crate::acpi::aml::estado_reposo(5).is_some() && registros_acpi::listos() {
        estados_reposo |= 1 << 5;
    }
    let (control_frecuencia, minima, nominal, maxima) = frecuencia::resumen();
    InfoEnergia {
        estados_reposo,
        control_frecuencia,
        frecuencia_minima_mhz: minima,
        frecuencia_nominal_mhz: nominal,
        frecuencia_maxima_mhz: maxima,
        estados_c: reposo::cantidad_estados(0) as u32,
        politica: frecuencia::politica(),
    }
}

/// Lo que gasta el paquete de la CPU `cpu`, su temperatura y sus frenadas. Lo
/// que este procesador no sabe medir queda en 0 (`dominios` lo dice). Desde un hilo.
pub fn medir(cpu: usize) -> Result<MedicionEnergia, Error> {
    let mut m = MedicionEnergia {
        temperatura_mc: i32::MIN,
        nucleo_mc: temperatura::del_nucleo_mc(cpu).unwrap_or(i32::MIN),
        frenadas: termico::frenadas(cpu),
        ..Default::default()
    };
    if let Ok(mc) = temperatura::temperatura_mc() {
        m.temperatura_mc = mc;
    }
    match rapl::medir(cpu, &mut m) {
        Ok(()) | Err(Error::NoSoportado) => Ok(m),
        Err(e) => Err(e),
    }
}

/// Interrupciones SCI atendidas desde el arranque.
pub fn sci_atendidas() -> u64 {
    eventos::sci_atendidas()
}

fn iniciar_cpu_remota(_dato: usize) {
    reposo::preparar_esta_cpu();
    frecuencia::iniciar_en_esta_cpu();
    termico::iniciar_en_esta_cpu();
}

/// Inicia la parte de energía de esta CPU (frecuencia). `iniciar` la corre
/// en todas; repetirla no hace nada.
pub fn iniciar_cpu() {
    crate::cpu::registros::sin_interrupciones(frecuencia::iniciar_en_esta_cpu);
}

/// Inicia energía (ver el orden en la documentación del módulo). Hace todo
/// lo que puede: si una parte falla, la registra, sigue con las demás y
/// devuelve el primer error.
pub fn iniciar() -> Result<(), Error> {
    let mut primero: Option<Error> = None;
    let mut anotar = |parte: &str, resultado: Result<(), Error>| {
        if let Err(e) = resultado {
            crate::error!("energía: {} no se pudo iniciar: {:?}", parte, e);
            primero.get_or_insert(e);
        }
    };

    anotar("registros de ACPI", registros_acpi::iniciar());
    apagado::iniciar();
    reposo::iniciar();
    frecuencia::iniciar();
    temperatura::iniciar();
    anotar("estado de la plataforma", plataforma::iniciar());
    anotar("suspensión", suspension::iniciar());
    if registros_acpi::listos() {
        anotar("eventos de ACPI", eventos::iniciar());
    }
    // Todo esto espera a los GPE y al hilo de eventos.
    crate::acpi::espacios::iniciar();
    crate::acpi::embebido::iniciar();
    generador::iniciar();
    reposo_activo::iniciar();
    anotar("avisos de calor", termico::iniciar());
    crate::cpu::ipi::llamar_en_todas(iniciar_cpu_remota, 0, true);
    frecuencia::publicar_capacidades();

    match primero {
        Some(e) => Err(e),
        None => Ok(()),
    }
}
