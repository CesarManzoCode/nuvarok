//! Pruebas de las protecciones que pide `SeguridadProbar` (para la sección de
//! seguridad de `inicio`, en la máquina real).
//!
//! Las que no rompen nada se pueden pedir siempre con el recurso de
//! seguridad. Las dos que detienen el núcleo a propósito (canario roto y
//! dirección de retorno pisada) exigen además la opción de arranque
//! `probar_fallo=canario` o `probar_fallo=pila_sombra`: sin ella devuelven
//! `SinDerechos`, así nadie apaga la máquina de César por accidente.

use core::arch::asm;
use core::hint::black_box;

use comun::llamadas::{Error, evento_seguridad};

use crate::cpu::pila_sombra;

/// Qué fallo a propósito permite la opción de arranque `probar_fallo`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FalloPermitido {
    Canario,
    PilaSombra,
}

pub fn fallo_permitido() -> Option<FalloPermitido> {
    match crate::opciones::opcion("probar_fallo") {
        Some("canario") => Some(FalloPermitido::Canario),
        Some("pila_sombra") => Some(FalloPermitido::PilaSombra),
        _ => None,
    }
}

/// `prueba_seguridad::CANARIO`: llama a una función con un arreglo en la pila
/// (el protector la instrumenta) y cuenta cuántas palabras de su marco valen
/// el canario. `NoSoportado` si el núcleo se compiló sin protector.
pub fn canario() -> Result<u64, Error> {
    if !super::canario::protector_compilado() {
        return Err(Error::NoSoportado);
    }
    let cuantas = contar_canario_en_marco(black_box(super::canario::valor()));
    Ok(cuantas as u64)
}

#[inline(never)]
fn contar_canario_en_marco(canario: u64) -> usize {
    let mut arreglo = [0u8; 64];
    black_box(&mut arreglo);
    let rsp: u64;
    let rbp: u64;
    // SEGURIDAD: solo leen registros.
    unsafe {
        asm!("mov {}, rsp", out(reg) rsp, options(nomem, nostack, preserves_flags));
        asm!("mov {}, rbp", out(reg) rbp, options(nomem, nostack, preserves_flags));
    }
    let mut cuantas = 0;
    let mut x = rsp;
    // El marco de esta función: de rsp a rbp (punteros de marco forzados).
    while x < rbp && rbp - rsp <= 4096 {
        // SEGURIDAD: palabras del marco propio, mapeadas y alineadas.
        if unsafe { core::ptr::read_volatile(x as *const u64) } == canario {
            cuantas += 1;
        }
        x += 8;
    }
    black_box(&arreglo);
    cuantas
}

/// `prueba_seguridad::CANARIO_PILAS`: comprueba todos los canarios al pie.
pub fn canario_pilas() -> u64 {
    super::canario::comprobar_todas() as u64
}

/// `prueba_seguridad::PILA_SOMBRA_NUCLEO`: lee la pila sombra en una función
/// y comprueba que arriba esté su propia dirección de retorno. Devuelve el
/// puntero de la pila sombra.
pub fn pila_sombra_nucleo() -> Result<u64, Error> {
    if !pila_sombra::encendida_aqui() {
        return Err(Error::NoSoportado);
    }
    let (ssp, arriba, retorno) = leer_pila_sombra_propia();
    if ssp == 0 || arriba != retorno {
        crate::error!(
            "seguridad: la pila sombra del núcleo no tiene la dirección de retorno esperada (ssp {:#x}, arriba {:#x}, retorno {:#x})",
            ssp,
            arriba,
            retorno
        );
        return Err(Error::EstadoIncorrecto);
    }
    Ok(ssp)
}

#[inline(never)]
fn leer_pila_sombra_propia() -> (u64, u64, u64) {
    let ssp = pila_sombra::leer_ssp();
    let retorno: u64;
    // SEGURIDAD: con punteros de marco forzados, `[rbp + 8]` es la dirección
    // de retorno de esta función.
    unsafe { asm!("mov {}, [rbp + 8]", out(reg) retorno, options(nostack, readonly, preserves_flags)) };
    let mut bytes = [0u8; 8];
    let arriba = if ssp != 0 && crate::fallos::leer_memoria_nucleo(ssp, &mut bytes) == 8 {
        u64::from_le_bytes(bytes)
    } else {
        0
    };
    (ssp, arriba, black_box(retorno))
}

/// `prueba_seguridad::EVENTO`: registra un evento de prueba.
pub fn evento(argumento: u64) -> u64 {
    super::registrar_violacion(evento_seguridad::PRUEBA, argumento, 0, 0)
}

/// `prueba_seguridad::FALLO_CANARIO`: rompe el canario de un marco.
pub fn fallo_canario() -> Result<u64, Error> {
    if fallo_permitido() != Some(FalloPermitido::Canario) || !super::canario::protector_compilado() {
        return Err(Error::SinDerechos);
    }
    crate::aviso!("seguridad: prueba pedida: se rompe a propósito el canario de un marco del núcleo");
    pisar_canario(black_box(96));
    // No debería llegar: el protector tenía que detener el núcleo.
    crate::error!("seguridad: el canario se pisó y el protector de pila no lo detectó");
    Err(Error::EstadoIncorrecto)
}

#[inline(never)]
fn pisar_canario(largo: usize) {
    let mut arreglo = [0u8; 32];
    let p = arreglo.as_mut_ptr();
    for i in 0..largo {
        // SEGURIDAD: no lo es, a propósito: escribe más allá del arreglo para
        // pisar el canario del marco (prueba pedida con `probar_fallo=canario`).
        // El protector lo detecta antes de volver.
        unsafe { core::ptr::write_volatile(p.add(i), 0x41) };
    }
    black_box(&arreglo);
}

/// `prueba_seguridad::FALLO_PILA_SOMBRA`: pisa la dirección de retorno de un
/// marco; la pila sombra del núcleo tiene que detenerlo con #CP.
pub fn fallo_pila_sombra() -> Result<u64, Error> {
    if fallo_permitido() != Some(FalloPermitido::PilaSombra) {
        return Err(Error::SinDerechos);
    }
    if !pila_sombra::encendida_aqui() {
        return Err(Error::NoSoportado);
    }
    crate::aviso!("seguridad: prueba pedida: se pisa a propósito una dirección de retorno del núcleo");
    pisar_retorno(black_box(destino_pisado as *const () as u64));
    crate::error!("seguridad: la dirección de retorno pisada no llegó a usarse");
    Err(Error::EstadoIncorrecto)
}

#[inline(never)]
fn pisar_retorno(destino: u64) {
    // SEGURIDAD: no lo es, a propósito: cambia la dirección de retorno de
    // esta función en la pila de datos (prueba pedida con
    // `probar_fallo=pila_sombra`). Con la pila sombra encendida el `ret` da
    // #CP; sin ella saltaría a `destino_pisado`, que lo dice y se detiene.
    unsafe { asm!("mov [rbp + 8], {}", in(reg) destino, options(nostack, preserves_flags)) };
}

/// Adonde salta un retorno pisado si la pila sombra no lo detiene.
extern "C" fn destino_pisado() -> ! {
    panic!("seguridad: un retorno pisado del núcleo se ejecutó: la pila sombra no lo detuvo");
}
