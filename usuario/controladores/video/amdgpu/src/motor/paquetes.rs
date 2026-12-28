//! Paquetes que cambian en RDNA: las cachés se gobiernan con el campo GCR, y
//! los del SDMA llevan otra forma de copiar y rellenar en RDNA 4. Los que no
//! cambian (esperar, IB, contexto) son los de `gpu::paquetes`.

use super::perfil::Gen;
use crate::gpu::paquetes::{pm4, sdma_valla};
use alloc::vec::Vec;

const SOLTAR_MEMORIA: u32 = 0x49;
const TOMAR_MEMORIA: u32 = 0x58;

// Campo GCR de los paquetes que toman la memoria (PM4 y SDMA).
const GLI_TODO: u32 = 1;
const GLM_ESCRIBIR: u32 = 1 << 4;
const GLM_DESCARTAR: u32 = 1 << 5;
const GLK_DESCARTAR: u32 = 1 << 7;
const GLV_DESCARTAR: u32 = 1 << 8;
const GL1_DESCARTAR: u32 = 1 << 9;
const GL2_DESCARTAR: u32 = 1 << 14;
const GL2_ESCRIBIR: u32 = 1 << 15;
const DE_SOMBREADORES: u32 = GLI_TODO | GLK_DESCARTAR | GLV_DESCARTAR | GL1_DESCARTAR;

/// Descarta todo lo que las cachés del motor gráfico tengan de antes.
pub fn tomar_memoria(v: &mut Vec<u32>) {
    let gcr = DE_SOMBREADORES | GLM_ESCRIBIR | GLM_DESCARTAR | GL2_ESCRIBIR | GL2_DESCARTAR;
    pm4(v, TOMAR_MEMORIA, &[0, u32::MAX, 0xff_ffff, 0, 0, 0xa, gcr]);
}

/// Al terminar todo lo anterior: lleva la L2 a la memoria, escribe `valor` y
/// avisa por interrupción.
pub fn valla(v: &mut Vec<u32>, gen_: Gen, direccion: u64, valor: u64) {
    /// Vaciar e invalidar las cachés, como suceso de fin de tubería.
    const SUCESO: u32 = 0x14 | 5 << 8;
    const L2_A_MEMORIA: u32 = 1 << 21;
    const EN_ORDEN: u32 = 1 << 22;
    /// La caché de metadatos, que RDNA 4 ya no tiene. Descartar exige escribir.
    const METADATOS: u32 = 1 << 12 | 1 << 13;
    /// La valla va directa a la memoria, sin quedarse en la L2.
    const SIN_CACHE: u32 = 3 << 25;
    const DATO_DE_64: u32 = 2 << 29;
    const AVISAR_TRAS_ESCRIBIR: u32 = 2 << 24;
    let metadatos = if gen_ == Gen::G12 { 0 } else { METADATOS };
    pm4(
        v,
        SOLTAR_MEMORIA,
        &[
            SUCESO | EN_ORDEN | L2_A_MEMORIA | metadatos | SIN_CACHE,
            DATO_DE_64 | AVISAR_TRAS_ESCRIBIR,
            direccion as u32,
            (direccion >> 32) as u32,
            valor as u32,
            (valor >> 32) as u32,
            0,
        ],
    );
}

const COPIAR: u32 = 1;
const VALLA: u32 = 5;
const AVISO: u32 = 6;
const RELLENAR: u32 = 11;
const CACHES: u32 = 17;

/// Valla del SDMA. Desde RDNA la escritura va sin caché (tipo de memoria 3).
pub fn valla_copias(v: &mut Vec<u32>, gen_: Gen, direccion: u64, valor: u64) {
    if gen_ == Gen::G9 {
        return sdma_valla(v, direccion, valor);
    }
    // La mitad alta primero: quien lee nunca ve la baja nueva con la alta vieja.
    for (d, x) in [(direccion.wrapping_add(4), (valor >> 32) as u32), (direccion, valor as u32)] {
        v.extend_from_slice(&[VALLA | 3 << 16, d as u32, (d >> 32) as u32, x]);
    }
    v.extend_from_slice(&[AVISO, 0]);
}

/// El SDMA de RDNA lee por la L2 del motor gráfico: antes de un trabajo se
/// escribe lo pendiente y se descarta lo de antes.
pub fn caches_copias(v: &mut Vec<u32>) {
    let gcr = DE_SOMBREADORES | GLM_DESCARTAR | GL2_ESCRIBIR | GL2_DESCARTAR;
    v.extend_from_slice(&[CACHES, 0, gcr << 16, gcr >> 16, 0]);
}

pub fn copiar(v: &mut Vec<u32>, gen_: Gen, origen: u64, destino: u64, largo: u32) {
    /// En RDNA 4 el paquete lleva una palabra más, la de compresión.
    const CON_COMPRESION: u32 = 1 << 19;
    let nueva = gen_ == Gen::G12;
    v.extend_from_slice(&[
        COPIAR | if nueva { CON_COMPRESION } else { 0 },
        largo.wrapping_sub(1),
        0,
        origen as u32,
        (origen >> 32) as u32,
        destino as u32,
        (destino >> 32) as u32,
    ]);
    if nueva {
        v.push(0);
    }
}

/// Rellena `largo` bytes (múltiplo de 4) con la palabra `dato`.
pub fn rellenar(v: &mut Vec<u32>, gen_: Gen, destino: u64, dato: u32, largo: u32) {
    const DE_32_BITS: u32 = 2 << 30;
    /// Solo RDNA 4.
    const COMPRIMIDO: u32 = 1 << 16;
    let forma = DE_32_BITS | if gen_ == Gen::G12 { COMPRIMIDO } else { 0 };
    v.extend_from_slice(&[RELLENAR | forma, destino as u32, (destino >> 32) as u32, dato, largo.wrapping_sub(1)]);
}
