//! Regiones del espacio virtual del núcleo y lectura segura de su memoria.
//!
//! Dentro de un fallo no se puede confiar en ningún puntero: un `rbp` dañado
//! puede apuntar a memoria sin mapear y provocar otro fallo. Por eso toda
//! lectura pasa por `leer_nucleo`, que traduce cada página con las tablas de la
//! mitad alta (siempre presentes y sin candados) antes de tocarla.

use core::fmt::{self, Write};
use core::sync::atomic::{AtomicU64, Ordering};

use comun::arranque::disposicion::{
    MITAD_ALTA, PANTALLA_TEMPRANA, USUARIO_FIN, USUARIO_INICIO, ZONA_EFI_FIN, ZONA_EFI_INICIO, ZONA_NUCLEO_FIN,
    ZONA_NUCLEO_INICIO,
};
use comun::llamadas::Cache;

use crate::cpu::entradas::es_canonica;
use crate::memoria::paginas::{raiz_nucleo, traducir_en};
use crate::memoria::zona_nucleo::{ZONA_PILAS_FIN, ZONA_PILAS_INICIO, es_guarda_de_pila};
use crate::memoria::{self, DirFisica, DirVirtual, PAGINA};

unsafe extern "C" {
    static __imagen_inicio: u8;
    static __imagen_fin: u8;
    static __texto_inicio: u8;
    static __texto_fin: u8;
    static __solo_lectura_inicio: u8;
    static __solo_lectura_fin: u8;
    static __datos_inicio: u8;
    static __datos_fin: u8;
}

/// Pila de arranque de la CPU de arranque: inicio y largo (0 mientras no se fije).
static PILA_ARRANQUE_INICIO: AtomicU64 = AtomicU64::new(0);
static PILA_ARRANQUE_LARGO: AtomicU64 = AtomicU64::new(0);

/// Guarda el rango de la pila inicial (`InfoArranque.pila_inicial`).
pub fn fijar_pila_arranque(inicio: u64, largo: u64) {
    PILA_ARRANQUE_LARGO.store(largo, Ordering::Relaxed);
    PILA_ARRANQUE_INICIO.store(inicio, Ordering::Release);
}

/// Rango de la pila de arranque de la CPU de arranque, si se conoce.
pub fn pila_arranque() -> Option<(u64, u64)> {
    let inicio = PILA_ARRANQUE_INICIO.load(Ordering::Acquire);
    let largo = PILA_ARRANQUE_LARGO.load(Ordering::Relaxed);
    (inicio != 0 && largo != 0).then(|| (inicio, inicio.saturating_add(largo)))
}

/// Direcciones de un par de símbolos del enlazador.
fn par(inicio: *const u8, fin: *const u8) -> (u64, u64) {
    (inicio as u64, fin as u64)
}

/// Límites de la imagen del núcleo en ejecución.
pub fn imagen() -> (u64, u64) {
    // Solo se toman direcciones de símbolos del guion de enlace; nunca se lee
    // el byte al que apuntan.
    par(&raw const __imagen_inicio, &raw const __imagen_fin)
}

/// Límites del texto (código) del núcleo en ejecución.
pub fn texto() -> (u64, u64) {
    // Como en `imagen`.
    par(&raw const __texto_inicio, &raw const __texto_fin)
}

fn solo_lectura() -> (u64, u64) {
    // Como en `imagen`.
    par(&raw const __solo_lectura_inicio, &raw const __solo_lectura_fin)
}

fn datos() -> (u64, u64) {
    // Como en `imagen`.
    par(&raw const __datos_inicio, &raw const __datos_fin)
}

/// Límites de los datos y el BSS del núcleo (para el volcado).
pub fn datos_nucleo() -> (u64, u64) {
    datos()
}

/// `true` si `direccion` cae en el código del núcleo.
pub fn es_texto(direccion: u64) -> bool {
    let (inicio, fin) = texto();
    direccion >= inicio && direccion < fin
}

/// `true` si la página de `direccion` está mapeada en la mitad alta como
/// memoria normal (no de aparatos), es decir, se puede leer sin riesgo.
pub fn pagina_legible(direccion: u64) -> bool {
    if direccion < MITAD_ALTA {
        return false;
    }
    matches!(traducir_en(raiz_nucleo(), DirVirtual(direccion)), Some((_, _, Cache::Normal)))
}

/// Copia a `destino` los bytes de la mitad alta que empiezan en `direccion`,
/// parando en la primera página no mapeada o que no sea memoria normal.
/// Devuelve cuántos bytes se copiaron.
pub fn leer_nucleo(direccion: u64, destino: &mut [u8]) -> usize {
    let mut hecho = 0usize;
    while hecho < destino.len() {
        let Some(actual) = direccion.checked_add(hecho as u64) else {
            break;
        };
        if !pagina_legible(actual) {
            break;
        }
        let hasta_fin_de_pagina = (PAGINA - (actual & (PAGINA - 1))) as usize;
        let cuantos = hasta_fin_de_pagina.min(destino.len() - hecho);
        // SEGURIDAD: la página de `actual` está presente en las tablas de la
        // mitad alta, que nunca se liberan, con caché normal (memoria, no
        // aparatos); `cuantos` no pasa del fin de esa página ni del destino.
        unsafe {
            core::ptr::copy_nonoverlapping(actual as *const u8, destino[hecho..].as_mut_ptr(), cuantos);
        }
        hecho += cuantos;
    }
    hecho
}

/// Lee una palabra de 64 bits de la mitad alta.
pub fn leer_u64(direccion: u64) -> Option<u64> {
    let mut bytes = [0u8; 8];
    (leer_nucleo(direccion, &mut bytes) == 8).then(|| u64::from_le_bytes(bytes))
}

/// Extensión de memoria mapeada contigua que contiene `direccion`, hasta 256
/// páginas hacia cada lado. Una pila del núcleo está rodeada de páginas de
/// guarda sin mapear, así que la extensión es exactamente la pila.
pub fn extension_mapeada(direccion: u64) -> Option<(u64, u64)> {
    const MAXIMO: u64 = 256;
    if !pagina_legible(direccion) {
        return None;
    }
    let pagina = direccion & !(PAGINA - 1);
    let mut inicio = pagina;
    for _ in 0..MAXIMO {
        match inicio.checked_sub(PAGINA) {
            Some(anterior) if pagina_legible(anterior) => inicio = anterior,
            _ => break,
        }
    }
    let mut fin = pagina + PAGINA;
    for _ in 0..MAXIMO {
        match fin.checked_add(PAGINA) {
            Some(_) if pagina_legible(fin) => fin += PAGINA,
            _ => break,
        }
    }
    Some((inicio, fin))
}

/// Escribe qué región del espacio virtual es `direccion`.
pub fn describir(w: &mut dyn Write, direccion: u64) -> fmt::Result {
    if direccion < PAGINA {
        return write!(w, "puntero nulo + {direccion:#x} (un campo o índice a {direccion} bytes de un puntero nulo)");
    }
    if direccion < USUARIO_INICIO {
        return w.write_str("zona baja nunca mapeada (bajo 64 KiB)");
    }
    if direccion < USUARIO_FIN {
        return w.write_str("espacio de usuario");
    }
    if !es_canonica(direccion) {
        return w.write_str("dirección no canónica (el procesador la rechaza con #GP)");
    }
    if es_guarda_de_pila(DirVirtual(direccion)) {
        return w.write_str("página de guarda de una pila del núcleo: DESBORDE DE PILA");
    }
    let (imagen_inicio, imagen_fin) = imagen();
    if direccion >= imagen_inicio && direccion < imagen_fin {
        let seccion = {
            let (a, b) = texto();
            let (c, d) = solo_lectura();
            let (e, f) = datos();
            if direccion >= a && direccion < b {
                "texto"
            } else if direccion >= c && direccion < d {
                "solo lectura"
            } else if direccion >= e && direccion < f {
                "datos"
            } else {
                "reubicaciones"
            }
        };
        write!(w, "imagen del núcleo ({seccion}), +{:#x}", direccion - imagen_inicio)?;
        if super::simbolos::disponible() {
            w.write_str(" en ")?;
            super::simbolos::escribir_simbolo(w, direccion)?;
        }
        return Ok(());
    }
    if memoria::es_del_mapa_directo(DirVirtual(direccion)) {
        let fisica = direccion - memoria::base_mapa_directo();
        write!(w, "mapa directo de memoria física (física {fisica:#x}")?;
        if let Some(tipo) = memoria::mapa().and_then(|mapa| mapa.tipo_de(DirFisica(fisica))) {
            write!(w, ", {tipo:?}")?;
        } else {
            w.write_str(", fuera del mapa físico")?;
        }
        return w.write_str(")");
    }
    if (ZONA_PILAS_INICIO..ZONA_PILAS_FIN).contains(&direccion) {
        return write!(w, "zona de pilas del núcleo, {}", if pagina_legible(direccion) { "mapeada" } else { "sin mapear" });
    }
    if (ZONA_NUCLEO_INICIO..ZONA_NUCLEO_FIN).contains(&direccion) {
        return write!(
            w,
            "zona general del núcleo (aparatos y mapeos temporales), {}",
            if pagina_legible(direccion) { "mapeada" } else { "sin mapear" }
        );
    }
    if direccion >= PANTALLA_TEMPRANA && direccion < ZONA_EFI_INICIO {
        return w.write_str("memoria de la pantalla (framebuffer)");
    }
    if direccion >= ZONA_EFI_INICIO && direccion < ZONA_EFI_FIN {
        return w.write_str("ventana de los servicios de ejecución UEFI");
    }
    w.write_str("mitad alta sin región asignada")
}
