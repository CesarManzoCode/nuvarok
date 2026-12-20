//! Puntos de parada del núcleo: de software (`int3` escrito en el código) y
//! de hardware (DR0..DR3 con DR7), y la escritura de memoria del núcleo.
//!
//! La tabla se cambia solo dentro de una parada (las demás CPU en pausa) y se
//! lee desde las excepciones de cualquier CPU: por eso son atómicos y no hay
//! candados. El código del núcleo es de solo lectura (W^X): el `int3` se
//! escribe por el alias del mapa directo de la misma página física, que es
//! escribible y no ejecutable.

use core::arch::asm;
use core::fmt::{self, Write};
use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};

use comun::arranque::disposicion::MITAD_ALTA;
use comun::llamadas::Cache;

use crate::cpu::entradas::es_canonica;
use crate::cpu::registros;
use crate::memoria::paginas::{Permisos, raiz_nucleo, traducir_en};
use crate::memoria::{self, DirVirtual, PAGINA};

/// Puntos de software que caben en la tabla.
pub const MAX_SOFTWARE: usize = 32;
/// Ranuras de hardware (DR0..DR3).
pub const MAX_HARDWARE: usize = 4;
/// Instrucción `int3`.
pub const INT3: u8 = 0xCC;

/// DR7 sin ningún punto: solo el bit 10, reservado, en 1.
pub const DR7_LIMPIO: u64 = 1 << 10;
/// DR6 sin ningún evento.
pub const DR6_LIMPIO: u64 = 0xFFFF_0FF0;
/// DR6: el evento fue un paso (TF).
pub const DR6_PASO: u64 = 1 << 14;

struct PuntoSoftware {
    /// Dirección del `int3`; 0 = ranura libre.
    direccion: AtomicU64,
    /// Byte que había antes del `int3`.
    original: AtomicU8,
    /// El `int3` está escrito en memoria ahora.
    armado: AtomicBool,
}

impl PuntoSoftware {
    const LIBRE: PuntoSoftware =
        PuntoSoftware { direccion: AtomicU64::new(0), original: AtomicU8::new(0), armado: AtomicBool::new(false) };
}

static SOFTWARE: [PuntoSoftware; MAX_SOFTWARE] = [PuntoSoftware::LIBRE; MAX_SOFTWARE];

/// Qué dispara un punto de hardware (campo R/W de DR7).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TipoHardware {
    /// Ejecutar la instrucción en la dirección (antes de ejecutarla).
    Ejecucion = 0b00,
    /// Escribir el dato (después de escribirlo).
    Escritura = 0b01,
    /// Leer o escribir el dato (después del acceso).
    Acceso = 0b11,
}

impl TipoHardware {
    fn desde(valor: u8) -> TipoHardware {
        match valor {
            0b01 => TipoHardware::Escritura,
            0b11 => TipoHardware::Acceso,
            _ => TipoHardware::Ejecucion,
        }
    }

    pub fn nombre(self) -> &'static str {
        match self {
            TipoHardware::Ejecucion => "ejecución",
            TipoHardware::Escritura => "escritura",
            TipoHardware::Acceso => "lectura o escritura",
        }
    }
}

struct PuntoHardware {
    direccion: AtomicU64,
    tipo: AtomicU8,
    largo: AtomicU8,
    activo: AtomicBool,
}

impl PuntoHardware {
    const LIBRE: PuntoHardware = PuntoHardware {
        direccion: AtomicU64::new(0),
        tipo: AtomicU8::new(0),
        largo: AtomicU8::new(1),
        activo: AtomicBool::new(false),
    };
}

static HARDWARE: [PuntoHardware; MAX_HARDWARE] = [PuntoHardware::LIBRE; MAX_HARDWARE];

// --- Registros de depuración ---------------------------------------------------------------

/// Lee DR6.
pub fn leer_dr6() -> u64 {
    let valor: u64;
    // SEGURIDAD: leer DR6 en anillo 0 no tiene efectos.
    unsafe { asm!("mov {}, dr6", out(reg) valor, options(nomem, nostack, preserves_flags)) };
    valor
}

/// Deja DR6 sin eventos (sus bits se acumulan si no se limpian).
pub fn limpiar_dr6() {
    // SEGURIDAD: escribir DR6 en anillo 0 solo cambia el registro de estado
    // de depuración; no toca memoria.
    unsafe { asm!("mov dr6, {}", in(reg) DR6_LIMPIO, options(nomem, nostack, preserves_flags)) };
}

/// Lee DR7.
pub fn leer_dr7() -> u64 {
    let valor: u64;
    // SEGURIDAD: leer DR7 en anillo 0 no tiene efectos.
    unsafe { asm!("mov {}, dr7", out(reg) valor, options(nomem, nostack, preserves_flags)) };
    valor
}

/// Escribe DR7.
pub fn escribir_dr7(valor: u64) {
    // SEGURIDAD: DR7 solo arma o desarma puntos de depuración de esta CPU; los
    // valores que llegan aquí salen de `dr7_de` o son copias leídas de DR7.
    unsafe { asm!("mov dr7, {}", in(reg) valor, options(nomem, nostack, preserves_flags)) };
}

/// Lee DR0..DR3.
pub fn leer_direcciones() -> [u64; 4] {
    let (a, b, c, d): (u64, u64, u64, u64);
    // SEGURIDAD: leer DR0..DR3 en anillo 0 no tiene efectos.
    unsafe {
        asm!("mov {}, dr0", out(reg) a, options(nomem, nostack, preserves_flags));
        asm!("mov {}, dr1", out(reg) b, options(nomem, nostack, preserves_flags));
        asm!("mov {}, dr2", out(reg) c, options(nomem, nostack, preserves_flags));
        asm!("mov {}, dr3", out(reg) d, options(nomem, nostack, preserves_flags));
    }
    [a, b, c, d]
}

/// Escribe DR0..DR3. Quien llama apaga DR7 antes para no armar un punto a medias.
pub fn escribir_direcciones(direcciones: &[u64; 4]) {
    // SEGURIDAD: DR0..DR3 son direcciones que solo se comparan; con DR7
    // apagado no arman nada. No toca memoria.
    unsafe {
        asm!("mov dr0, {}", in(reg) direcciones[0], options(nomem, nostack, preserves_flags));
        asm!("mov dr1, {}", in(reg) direcciones[1], options(nomem, nostack, preserves_flags));
        asm!("mov dr2, {}", in(reg) direcciones[2], options(nomem, nostack, preserves_flags));
        asm!("mov dr3, {}", in(reg) direcciones[3], options(nomem, nostack, preserves_flags));
    }
}

/// Codificación del largo en DR7.
fn codigo_largo(largo: u8) -> u64 {
    match largo {
        2 => 0b01,
        8 => 0b10,
        4 => 0b11,
        _ => 0b00,
    }
}

/// Bits de DR7 de la ranura `ranura` con habilitación global.
pub fn dr7_de(ranura: usize, tipo: TipoHardware, largo: u8) -> u64 {
    (1 << (2 * ranura + 1)) | ((tipo as u64) << (16 + 4 * ranura)) | (codigo_largo(largo) << (18 + 4 * ranura))
}

/// Direcciones y DR7 de los puntos de hardware del núcleo.
pub fn registros_hardware() -> ([u64; 4], u64) {
    let mut direcciones = [0u64; 4];
    let mut dr7 = DR7_LIMPIO;
    for (ranura, punto) in HARDWARE.iter().enumerate() {
        if punto.activo.load(Ordering::Acquire) {
            direcciones[ranura] = punto.direccion.load(Ordering::Relaxed);
            dr7 |= dr7_de(
                ranura,
                TipoHardware::desde(punto.tipo.load(Ordering::Relaxed)),
                punto.largo.load(Ordering::Relaxed),
            );
        }
    }
    (direcciones, dr7)
}

/// Máscara (bits 0..=3) de las ranuras de hardware en uso por el depurador.
pub fn hardware_activos() -> u64 {
    HARDWARE
        .iter()
        .enumerate()
        .filter(|(_, p)| p.activo.load(Ordering::Acquire))
        .fold(0, |mascara, (ranura, _)| mascara | (1 << ranura))
}

/// Tipo y dirección del punto de hardware de una ranura activa.
pub fn hardware(ranura: usize) -> Option<(TipoHardware, u64, u8)> {
    let punto = HARDWARE.get(ranura)?;
    punto.activo.load(Ordering::Acquire).then(|| {
        (
            TipoHardware::desde(punto.tipo.load(Ordering::Relaxed)),
            punto.direccion.load(Ordering::Relaxed),
            punto.largo.load(Ordering::Relaxed),
        )
    })
}

/// Pone un punto de hardware. Solo direcciones de la mitad alta: uno en
/// memoria de usuario dispararía en un programa, que no lo pidió.
pub fn poner_hardware(direccion: u64, tipo: TipoHardware, largo: u8) -> Result<usize, &'static str> {
    if !matches!(largo, 1 | 2 | 4 | 8) {
        return Err("el largo debe ser 1, 2, 4 u 8");
    }
    if tipo == TipoHardware::Ejecucion && largo != 1 {
        return Err("un punto de ejecución tiene largo 1");
    }
    if !es_canonica(direccion) || direccion < MITAD_ALTA {
        return Err("solo direcciones del núcleo (mitad alta)");
    }
    if direccion % u64::from(largo) != 0 {
        return Err("la dirección debe estar alineada a su largo");
    }
    if let Some(ranura) = HARDWARE.iter().position(|p| {
        p.activo.load(Ordering::Acquire)
            && p.direccion.load(Ordering::Relaxed) == direccion
            && p.tipo.load(Ordering::Relaxed) == tipo as u8
            && p.largo.load(Ordering::Relaxed) == largo
    }) {
        return Ok(ranura);
    }
    let ranura = HARDWARE.iter().position(|p| !p.activo.load(Ordering::Acquire)).ok_or("no quedan ranuras (DR0..DR3)")?;
    let punto = &HARDWARE[ranura];
    punto.direccion.store(direccion, Ordering::Relaxed);
    punto.tipo.store(tipo as u8, Ordering::Relaxed);
    punto.largo.store(largo, Ordering::Relaxed);
    punto.activo.store(true, Ordering::Release);
    Ok(ranura)
}

/// Quita el punto de hardware de una ranura.
pub fn quitar_hardware(ranura: usize) -> bool {
    HARDWARE.get(ranura).is_some_and(|p| p.activo.swap(false, Ordering::AcqRel))
}

/// Quita el punto de hardware con esa dirección y tipo.
pub fn quitar_hardware_en(direccion: u64, tipo: TipoHardware) -> bool {
    match HARDWARE.iter().position(|p| {
        p.activo.load(Ordering::Acquire)
            && p.direccion.load(Ordering::Relaxed) == direccion
            && p.tipo.load(Ordering::Relaxed) == tipo as u8
    }) {
        Some(ranura) => quitar_hardware(ranura),
        None => false,
    }
}

// --- Memoria del núcleo -----------------------------------------------------------------------

/// Dirección escribible (alias en el mapa directo) del byte del núcleo en
/// `direccion`, si es memoria normal y su alias es escribible.
fn alias_escribible(direccion: u64) -> Option<*mut u8> {
    if direccion < MITAD_ALTA {
        return None;
    }
    let (fisica, _, cache) = traducir_en(raiz_nucleo(), DirVirtual(direccion))?;
    if cache != Cache::Normal || !memoria::esta_en_mapa_directo(fisica, 1) {
        return None;
    }
    let alias = memoria::fisica_a_virtual(fisica);
    let (_, permisos, _) = traducir_en(raiz_nucleo(), DirVirtual(alias as u64))?;
    permisos.contiene(Permisos::ESCRIBIR).then_some(alias)
}

/// Escribe bytes en memoria del núcleo, también en su código, por el alias
/// del mapa directo. Para en la primera página que no se pueda escribir.
/// Devuelve cuántos bytes escribió. Después de escribir serializa esta CPU
/// (las demás están en pausa y su `iretq` de salida también serializa).
fn escribir_crudo(direccion: u64, bytes: &[u8]) -> usize {
    let mut hecho = 0usize;
    while hecho < bytes.len() {
        let Some(actual) = direccion.checked_add(hecho as u64) else {
            break;
        };
        let Some(alias) = alias_escribible(actual) else {
            break;
        };
        let hasta_fin_de_pagina = (PAGINA - (actual & (PAGINA - 1))) as usize;
        let cuantos = hasta_fin_de_pagina.min(bytes.len() - hecho);
        for i in 0..cuantos {
            // SEGURIDAD: `alias` es la dirección en el mapa directo de la página
            // física de `actual`, comprobada como memoria normal y escribible;
            // `i` no pasa del fin de esa página. Escribir el código del núcleo
            // es lo que se pidió (punto de parada o escritura del depurador).
            unsafe { core::ptr::write_volatile(alias.add(i), bytes[hecho + i]) };
        }
        hecho += cuantos;
    }
    // `cpuid` serializa: la CPU no ejecuta bytes viejos que ya había leído.
    let _ = registros::cpuid(0, 0);
    hecho
}

/// Lee memoria del núcleo sin riesgo de fallo y muestra los bytes originales
/// donde hay un `int3` del depurador. Devuelve cuántos bytes leyó.
pub fn leer_memoria(direccion: u64, destino: &mut [u8]) -> usize {
    let leidos = crate::fallos::leer_memoria_nucleo(direccion, destino);
    for punto in SOFTWARE.iter() {
        let en = punto.direccion.load(Ordering::Acquire);
        if en == 0 || !punto.armado.load(Ordering::Acquire) {
            continue;
        }
        if let Some(desplazamiento) = en.checked_sub(direccion)
            && (desplazamiento as usize) < leidos
        {
            destino[desplazamiento as usize] = punto.original.load(Ordering::Relaxed);
        }
    }
    leidos
}

/// Escribe memoria del núcleo. Si cae sobre un `int3` del depurador, el byte
/// nuevo pasa a ser el original de ese punto y el `int3` se queda.
pub fn escribir_memoria(direccion: u64, bytes: &[u8]) -> usize {
    let hecho = escribir_crudo(direccion, bytes);
    for punto in SOFTWARE.iter() {
        let en = punto.direccion.load(Ordering::Acquire);
        if en == 0 || !punto.armado.load(Ordering::Acquire) {
            continue;
        }
        if let Some(desplazamiento) = en.checked_sub(direccion)
            && (desplazamiento as usize) < hecho
        {
            punto.original.store(bytes[desplazamiento as usize], Ordering::Relaxed);
            escribir_crudo(en, &[INT3]);
        }
    }
    hecho
}

/// Escribe un byte del código y devuelve el que había, o `None` si no se pudo.
pub fn cambiar_byte(direccion: u64, nuevo: u8) -> Option<u8> {
    let mut viejo = [0u8; 1];
    if crate::fallos::leer_memoria_nucleo(direccion, &mut viejo) != 1 {
        return None;
    }
    (escribir_crudo(direccion, &[nuevo]) == 1).then_some(viejo[0])
}

// --- Puntos de software -----------------------------------------------------------------------

/// Pone un `int3` en `direccion`. Solo en el código del núcleo y, si hay
/// símbolos, dentro de una función con símbolo: el ensamblador de entradas
/// no tiene símbolo con tamaño y un `int3` allí (con la pila o el GS del
/// usuario) sería un fallo.
pub fn poner_software(direccion: u64) -> Result<usize, &'static str> {
    if !crate::fallos::es_texto_nucleo(direccion) {
        return Err("la dirección no está en el código del núcleo");
    }
    if crate::fallos::simbolos::disponible() && crate::fallos::simbolos::nombre_de(direccion).is_none() {
        return Err("la dirección no cae dentro de una función con símbolo");
    }
    if let Some(i) = software_en(direccion) {
        return Ok(i);
    }
    let i = SOFTWARE
        .iter()
        .position(|p| p.direccion.load(Ordering::Acquire) == 0)
        .ok_or("no quedan puntos de software libres")?;
    let original = cambiar_byte(direccion, INT3).ok_or("no se pudo escribir en esa página del código")?;
    let punto = &SOFTWARE[i];
    punto.original.store(original, Ordering::Relaxed);
    punto.armado.store(true, Ordering::Relaxed);
    punto.direccion.store(direccion, Ordering::Release);
    Ok(i)
}

/// Quita el punto de software `i` y deja el byte original.
pub fn quitar_software(i: usize) -> bool {
    let Some(punto) = SOFTWARE.get(i) else {
        return false;
    };
    let direccion = punto.direccion.load(Ordering::Acquire);
    if direccion == 0 {
        return false;
    }
    if punto.armado.swap(false, Ordering::AcqRel) {
        let _ = cambiar_byte(direccion, punto.original.load(Ordering::Relaxed));
    }
    punto.direccion.store(0, Ordering::Release);
    true
}

/// Índice del punto de software armado en `direccion`.
pub fn software_en(direccion: u64) -> Option<usize> {
    if direccion == 0 {
        return None;
    }
    SOFTWARE.iter().position(|p| p.direccion.load(Ordering::Acquire) == direccion && p.armado.load(Ordering::Acquire))
}

/// Dirección del punto de software `i`, si está puesto.
pub fn direccion_software(i: usize) -> Option<u64> {
    SOFTWARE.get(i).map(|p| p.direccion.load(Ordering::Acquire)).filter(|&d| d != 0)
}

/// Quita el `int3` del punto `i` sin borrarlo de la tabla (para pasar por
/// encima de él con un paso); `rearmar_en` lo vuelve a escribir.
pub fn desarmar(i: usize) {
    let Some(punto) = SOFTWARE.get(i) else {
        return;
    };
    let direccion = punto.direccion.load(Ordering::Acquire);
    if direccion != 0 && punto.armado.swap(false, Ordering::AcqRel) {
        let _ = cambiar_byte(direccion, punto.original.load(Ordering::Relaxed));
    }
}

/// Vuelve a escribir el `int3` del punto puesto en `direccion` y desarmado.
pub fn rearmar_en(direccion: u64) {
    for punto in SOFTWARE.iter() {
        if punto.direccion.load(Ordering::Acquire) == direccion && !punto.armado.load(Ordering::Acquire) {
            if cambiar_byte(direccion, INT3).is_some() {
                punto.armado.store(true, Ordering::Release);
            }
            return;
        }
    }
}

/// Quita todos los puntos, de software y de hardware.
pub fn quitar_todos() {
    for i in 0..MAX_SOFTWARE {
        quitar_software(i);
    }
    for ranura in 0..MAX_HARDWARE {
        quitar_hardware(ranura);
    }
}

/// Lista los puntos puestos.
pub fn listar(w: &mut dyn Write) -> fmt::Result {
    let mut alguno = false;
    for (i, punto) in SOFTWARE.iter().enumerate() {
        let direccion = punto.direccion.load(Ordering::Acquire);
        if direccion == 0 {
            continue;
        }
        alguno = true;
        write!(w, "  software {i:>2}: {direccion:#018x}  ")?;
        crate::fallos::simbolos::escribir_simbolo(w, direccion)?;
        writeln!(w, "{}", if punto.armado.load(Ordering::Relaxed) { "" } else { "  (desarmado)" })?;
    }
    for ranura in 0..MAX_HARDWARE {
        if let Some((tipo, direccion, largo)) = hardware(ranura) {
            alguno = true;
            write!(w, "  hardware DR{ranura}: {direccion:#018x}  {} de {largo} byte(s)  ", tipo.nombre())?;
            crate::fallos::simbolos::escribir_simbolo(w, direccion)?;
            writeln!(w)?;
        }
    }
    if !alguno {
        writeln!(w, "  ningún punto de parada puesto")?;
    }
    Ok(())
}
