//! Entrega de las excepciones de los programas.
//!
//! Orden (I-011, sección 5; contrato de `nucleo`):
//! 1. Si el hilo está en modo huésped, la excepción sale al anfitrión
//!    (`huesped::salir_por_excepcion`) y nunca va a un canal.
//! 2. El manejador de avisos del propio hilo, si lo tiene (sin mirar la
//!    máscara: una excepción no se puede postergar).
//! 3. El canal de depurador del proceso (primera oportunidad).
//! 4. El canal de excepciones del hilo, el del proceso y los de sus grupos de
//!    adentro hacia afuera.
//! 5. El canal de depurador otra vez (segunda oportunidad).
//! 6. Nadie la resolvió: `fallos::fallo_de_programa` la muestra completa y el
//!    proceso termina con el código `CODIGO_EXCEPCION - vector`.
//!
//! En cada canal se envía un `MensajeExcepcion` con dos manijas (el hilo y la
//! excepción) y el hilo queda detenido (`EN_EXCEPCION`) hasta que se cierra
//! la manija de la excepción; mientras tanto un depurador puede leer y
//! cambiar sus registros. Si el manejador marcó la excepción como resuelta,
//! el hilo sigue con esos registros; si no, pasa al siguiente.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::mem::size_of;

use comun::llamadas::{Error, MensajeExcepcion, PLAZO_INFINITO, senales};

use super::marco::{self, Entrega};
use super::{Excepcion, bases_actuales, huesped};
use crate::cpu::MarcoInterrupcion;
use crate::cpu::registros;
use crate::objetos::{self, Canal, Objeto};
use crate::tareas::espera::Interrumpible;
use crate::tareas::{self, Hilo};

/// Base del código de salida de un proceso terminado por una excepción sin
/// resolver: el código es `CODIGO_EXCEPCION - vector`.
pub const CODIGO_EXCEPCION: i64 = -0x1_0000;

/// Oportunidades del canal de depurador (`PROPIEDAD_EXCEPCION_OPORTUNIDAD`).
const PRIMERA_OPORTUNIDAD: u32 = 1;
const SEGUNDA_OPORTUNIDAD: u32 = 2;

const _: () = assert!(size_of::<MensajeExcepcion>() == 200);

/// Excepción del procesador en modo usuario que el núcleo no resolvió solo
/// (la llaman `fallos::excepcion` y `memoria::fallo`). Vuelve con el marco
/// listo: el del manejador, el del hilo con registros corregidos, el del
/// anfitrión si estaba en modo huésped, o con el proceso terminado.
pub fn excepcion_de_usuario(marco: &mut MarcoInterrupcion, excepcion: Excepcion) {
    let habilitadas = registros::interrupciones_habilitadas();
    // SEGURIDAD: la excepción vino de modo usuario, así que el núcleo no tenía
    // candados tomados; se puede atender con interrupciones habilitadas
    // (enviar el mensaje y esperar al manejador lo necesitan). Al final se
    // deja el estado con que se llamó.
    unsafe { registros::habilitar_interrupciones() };
    let Some(hilo) = tareas::hilo_actual_opcional() else {
        crate::fallos::fallo_nucleo(marco, "avisos: excepción de modo usuario sin hilo actual");
    };
    if hilo.huesped().en_huesped() {
        huesped::salir_por_excepcion(marco, &excepcion);
    } else {
        entregar(&hilo, marco, excepcion, true);
    }
    if !habilitadas {
        registros::deshabilitar_interrupciones();
    }
}

/// Resultado de ofrecer la excepción a un canal.
enum Paso {
    Resuelta,
    /// El hilo o el proceso están terminando: no se sigue.
    Terminando,
    Siguiente,
}

/// Entrega una excepción de un hilo que no está en modo huésped. Con
/// `manejador_propio == false` no se ofrece al manejador de avisos del hilo
/// (cuando falló armar su marco).
pub(super) fn entregar(hilo: &Arc<Hilo>, marco: &mut MarcoInterrupcion, excepcion: Excepcion, manejador_propio: bool) {
    let avisos = hilo.avisos();
    if manejador_propio && let Some(manejador) = avisos.manejador() {
        let entrega = Entrega {
            motivo: marco::motivo_de(&excepcion),
            numero: u32::from(excepcion.vector),
            dato: excepcion.codigo,
            direccion: excepcion.direccion,
            remitente: 0,
            mascara_nueva: avisos.mascara(),
        };
        if marco::armar(hilo, marco, manejador, entrega).is_ok() {
            return;
        }
    }

    let proceso = hilo.proceso().clone();
    let ofrecer = |canal: Option<Arc<Canal>>, oportunidad: u32, marco: &mut MarcoInterrupcion| match canal {
        Some(canal) => ofrecer_a(hilo, marco, &excepcion, &canal, oportunidad),
        None => Paso::Siguiente,
    };

    match ofrecer(proceso.canales_excepcion().obtener(true), PRIMERA_OPORTUNIDAD, marco) {
        Paso::Siguiente => {}
        Paso::Resuelta | Paso::Terminando => return,
    }
    match ofrecer(hilo.canales_excepcion().obtener(false), PRIMERA_OPORTUNIDAD, marco) {
        Paso::Siguiente => {}
        Paso::Resuelta | Paso::Terminando => return,
    }
    match ofrecer(proceso.canales_excepcion().obtener(false), PRIMERA_OPORTUNIDAD, marco) {
        Paso::Siguiente => {}
        Paso::Resuelta | Paso::Terminando => return,
    }
    let mut grupo = Some(proceso.grupo().clone());
    while let Some(actual) = grupo {
        match ofrecer(actual.canales_excepcion().obtener(false), PRIMERA_OPORTUNIDAD, marco) {
            Paso::Siguiente => {}
            Paso::Resuelta | Paso::Terminando => return,
        }
        grupo = actual.padre().cloned();
    }
    match ofrecer(proceso.canales_excepcion().obtener(true), SEGUNDA_OPORTUNIDAD, marco) {
        Paso::Siguiente => {}
        Paso::Resuelta | Paso::Terminando => return,
    }

    crate::fallos::fallo_de_programa(hilo, marco, &excepcion);
    proceso.terminar(CODIGO_EXCEPCION - i64::from(excepcion.vector));
}

/// Bytes de un `MensajeExcepcion`.
fn bytes_de(mensaje: &MensajeExcepcion) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(size_of::<MensajeExcepcion>()).map_err(|_| Error::SinMemoria)?;
    // SEGURIDAD: `MensajeExcepcion` es `repr(C)`, solo de enteros y sin
    // relleno implícito (8+8+4+4+8+8+160 = 200 bytes, comprobado arriba), así
    // que sus 200 bytes están todos iniciados.
    let crudos = unsafe {
        core::slice::from_raw_parts(core::ptr::from_ref(mensaje).cast::<u8>(), size_of::<MensajeExcepcion>())
    };
    bytes.extend_from_slice(crudos);
    Ok(bytes)
}

/// Ofrece la excepción a un canal y espera a que el manejador cierre la
/// manija de la excepción.
fn ofrecer_a(
    hilo: &Arc<Hilo>,
    marco: &mut MarcoInterrupcion,
    excepcion: &Excepcion,
    canal: &Arc<Canal>,
    oportunidad: u32,
) -> Paso {
    let proceso = hilo.proceso();
    let (fs_base, gs_base) = bases_actuales();
    let registros_hilo = marco.a_registros(fs_base, gs_base);
    let mensaje = MensajeExcepcion {
        id_proceso: Objeto::id(&**proceso),
        id_hilo: Objeto::id(&**hilo),
        vector: u32::from(excepcion.vector),
        _relleno: 0,
        codigo_error: excepcion.codigo,
        direccion: excepcion.direccion,
        registros: registros_hilo,
    };
    let Ok(bytes) = bytes_de(&mensaje) else {
        return Paso::Siguiente;
    };
    let objeto = objetos::Excepcion::nueva(hilo.clone(), *excepcion, oportunidad);
    let mut manijas: Vec<(Arc<dyn Objeto>, u32)> = Vec::new();
    if manijas.try_reserve_exact(2).is_err() {
        return Paso::Siguiente;
    }
    let como_hilo: Arc<dyn Objeto> = hilo.clone();
    let derechos_hilo = como_hilo.derechos_por_defecto();
    manijas.push((como_hilo, derechos_hilo));
    let como_excepcion: Arc<dyn Objeto> = objeto.clone();
    let derechos_excepcion = como_excepcion.derechos_por_defecto();
    manijas.push((como_excepcion, derechos_excepcion));

    if canal.escribir_nucleo(bytes, manijas).is_err() {
        return Paso::Siguiente;
    }
    // Mientras espera, el marco queda publicado (`EN_EXCEPCION`): un
    // depurador lo lee y lo cambia con `HiloLeerEstado`/`HiloEscribirEstado`,
    // y `tareas` vuelve a cargar lo que cambió al retirarlo.
    let espera = hilo.detenido_en_excepcion(marco, || {
        objeto.senales().esperar_modo(senales::SENALADO, PLAZO_INFINITO, Interrumpible::SoloTerminar)
    });
    if espera.is_err() || proceso.esta_terminado() || hilo.terminacion_pedida() {
        return Paso::Terminando;
    }
    if objeto.resuelta() { Paso::Resuelta } else { Paso::Siguiente }
}
