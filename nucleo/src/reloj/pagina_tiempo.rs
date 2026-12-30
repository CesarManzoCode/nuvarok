//! Página de tiempo compartida con los programas.
//!
//! Es una página física con una `comun::llamadas::PaginaTiempo` que cada
//! proceso mapea de solo lectura, de modo que lee el reloj sin entrar al
//! núcleo. El núcleo la escribe con un contador de secuencia: impar mientras
//! escribe, par cuando los datos son coherentes. La actualiza al calibrar, al
//! cambiar el desplazamiento de la hora de pared y cuando cambia la confianza
//! en el TSC.

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicU64, Ordering, fence};

use comun::llamadas::{Error, PaginaTiempo};

use crate::memoria::fisica::reservar_pagina_cero;
use crate::memoria::{DirFisica, fisica_a_virtual};
use crate::sinc::Candado;

/// Dirección física de la página (0 = todavía no reservada).
static MARCO: AtomicU64 = AtomicU64::new(0);
/// Un solo escritor a la vez.
static ESCRITOR: Candado<()> = Candado::new(());

/// Reserva la página (en ceros) para el reloj. Se llama una vez desde `reloj::iniciar`.
pub fn iniciar() -> Result<(), Error> {
    if MARCO.load(Ordering::Acquire) != 0 {
        return Err(Error::YaExiste);
    }
    let marco = reservar_pagina_cero()?;
    if marco.0 == 0 {
        return Err(Error::Interno);
    }
    MARCO.store(marco.0, Ordering::Release);
    Ok(())
}

/// Marco físico de la página de tiempo, que cada proceso mapea de solo
/// lectura. Es 0 antes de `iniciar`.
pub fn marco_fisico() -> DirFisica {
    DirFisica(MARCO.load(Ordering::Acquire))
}

/// Dice a los programas qué grabación de mediciones hay en curso (0 = ninguna).
pub fn publicar_medicion(sesion: u32) {
    let marco = MARCO.load(Ordering::Acquire);
    if marco == 0 {
        return;
    }
    let pagina = fisica_a_virtual(DirFisica(marco)) as *mut PaginaTiempo;
    // SEGURIDAD: la página es la de `publicar`; este campo es un entero alineado
    // que solo escribe quien cambia la grabación, uno a la vez.
    unsafe { write_volatile(&raw mut (*pagina).medicion, sesion) };
}

/// Escribe en la página la escala del reloj, la frecuencia del TSC, la
/// confianza en él y el desplazamiento de la hora de pared.
///
/// Quien llama pasa el desplazamiento de pared porque lo guarda bajo su propio
/// candado, que siempre se toma antes que el de esta página.
pub(super) fn publicar(desplazamiento_pared_ns: i64) {
    let marco = MARCO.load(Ordering::Acquire);
    if marco == 0 {
        return;
    }
    let escala = super::escala_actual();
    let confiable = u32::from(super::tsc_confiable());
    let frecuencia = super::frecuencia_tsc();
    let pagina = fisica_a_virtual(DirFisica(marco)) as *mut PaginaTiempo;

    let _escritor = ESCRITOR.lock();
    // SEGURIDAD: `pagina` apunta a una página completa del mapa directo,
    // reservada por `iniciar` y nunca liberada, con alineación de página;
    // `PaginaTiempo` es `repr(C)` y cabe en ella. El candado garantiza un solo
    // escritor; los lectores (los programas) solo leen. Los accesos son
    // volátiles y están separados por barreras, que es el protocolo de la
    // secuencia: impar mientras se escribe, par al terminar.
    unsafe {
        let secuencia = read_volatile(&raw const (*pagina).secuencia);
        let impar = secuencia.wrapping_add(1) | 1;
        write_volatile(&raw mut (*pagina).secuencia, impar);
        fence(Ordering::Release);

        write_volatile(&raw mut (*pagina).tsc_confiable, confiable);
        write_volatile(&raw mut (*pagina).tsc_base, escala.tsc_base);
        write_volatile(&raw mut (*pagina).ns_base, escala.ns_base as u64);
        write_volatile(&raw mut (*pagina).multiplicador, escala.multiplicador);
        write_volatile(&raw mut (*pagina).desplazamiento, escala.desplazamiento);
        write_volatile(&raw mut (*pagina).desplazamiento_pared_ns, desplazamiento_pared_ns);
        write_volatile(&raw mut (*pagina).frecuencia_tsc_hz, frecuencia);

        fence(Ordering::Release);
        write_volatile(&raw mut (*pagina).secuencia, impar.wrapping_add(1));
    }
}
