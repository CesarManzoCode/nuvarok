//! LZNT1, el formato de los archivos comprimidos de NTFS (atributo con la
//! bandera de compresión). Se descomprime para leer; se comprime solo para
//! crear un archivo comprimido entero de una vez (`Volumen::crear_comprimido`).
//! Escribir en un archivo comprimido ya hecho no está soportado.
//!
//! El flujo es una serie de trozos de hasta 4096 bytes descomprimidos. Cada
//! trozo empieza con un encabezado de 16 bits (largo de los datos menos uno en
//! los 12 bits bajos, bit 15 = trozo comprimido; un encabezado en cero termina
//! el flujo). Un trozo comprimido es una serie de grupos: un byte de banderas y
//! ocho elementos, cada uno un byte literal (bit 0) o una referencia de 16 bits
//! (bit 1) a lo ya escrito en el mismo trozo, cuyos bits se reparten entre
//! desplazamiento y largo según cuánto lleva escrito el trozo.

use alloc::vec;
use alloc::vec::Vec;

use crate::bytes::l16;

/// Descomprime `origen` en `salida` y devuelve cuántos bytes produjo. Lo que no
/// se produce de `salida` queda como estaba (el que llama lo pone en ceros).
pub fn descomprimir(origen: &[u8], salida: &mut [u8]) -> Result<usize, &'static str> {
    let mut i = 0usize;
    let mut o = 0usize;
    while i + 2 <= origen.len() {
        let cab = l16(origen, i) as usize;
        if cab == 0 {
            break;
        }
        i += 2;
        let largo = (cab & 0x0FFF) + 1;
        if i + largo > origen.len() {
            return Err("LZNT1: un trozo se sale de los datos comprimidos");
        }
        let datos = &origen[i..i + largo];
        i += largo;
        let inicio_trozo = o;
        if cab & 0x8000 == 0 {
            if o + datos.len() > salida.len() {
                return Err("LZNT1: la salida es más chica que los datos");
            }
            salida[o..o + datos.len()].copy_from_slice(datos);
            o += datos.len();
            continue;
        }
        let mut p = 0usize;
        while p < datos.len() {
            let banderas = datos[p];
            p += 1;
            for bit in 0..8 {
                if p >= datos.len() {
                    break;
                }
                if banderas >> bit & 1 == 0 {
                    if o >= salida.len() {
                        return Err("LZNT1: la salida es más chica que los datos");
                    }
                    salida[o] = datos[p];
                    o += 1;
                    p += 1;
                } else {
                    if p + 2 > datos.len() {
                        return Err("LZNT1: una referencia se sale del trozo");
                    }
                    let t = l16(datos, p) as usize;
                    p += 2;
                    let pos = o - inicio_trozo;
                    if pos == 0 {
                        return Err("LZNT1: referencia al principio del trozo");
                    }
                    let mut lg = 0usize;
                    let mut v = pos - 1;
                    while v >= 0x10 {
                        v >>= 1;
                        lg += 1;
                    }
                    let desplazamiento = (t >> (12 - lg)) + 1;
                    let largo_ref = (t & (0x0FFF >> lg)) + 3;
                    if desplazamiento > pos {
                        return Err("LZNT1: referencia antes del principio del trozo");
                    }
                    if o + largo_ref > salida.len() {
                        return Err("LZNT1: la salida es más chica que los datos");
                    }
                    for k in 0..largo_ref {
                        salida[o + k] = salida[o + k - desplazamiento];
                    }
                    o += largo_ref;
                }
            }
        }
    }
    Ok(o)
}

/// Tamaño de un trozo descomprimido.
pub const TAM_TROZO: usize = 4096;

/// Comprime `origen` (se completa con ceros hasta un múltiplo de 4096) y deja
/// al final el encabezado en cero que termina el flujo.
pub fn comprimir(origen: &[u8]) -> Vec<u8> {
    let mut salida = Vec::new();
    let mut desde = 0usize;
    while desde < origen.len() {
        let hasta = (desde + TAM_TROZO).min(origen.len());
        let mut trozo = vec![0u8; TAM_TROZO];
        trozo[..hasta - desde].copy_from_slice(&origen[desde..hasta]);
        match comprimir_trozo(&trozo) {
            Some(c) => {
                salida.extend_from_slice(&(0xB000u16 | (c.len() as u16 - 1)).to_le_bytes());
                salida.extend_from_slice(&c);
            }
            None => {
                salida.extend_from_slice(&0x3FFFu16.to_le_bytes());
                salida.extend_from_slice(&trozo);
            }
        }
        desde = hasta;
    }
    salida.extend_from_slice(&[0, 0]);
    salida
}

fn bits_de(v: usize) -> usize {
    (usize::BITS - v.leading_zeros()) as usize
}

/// Comprime un trozo de 4096 bytes; `None` si no queda más chico que el original.
fn comprimir_trozo(t: &[u8]) -> Option<Vec<u8>> {
    const HASH: usize = 4096;
    let mut cabeza = vec![usize::MAX; HASH];
    let mut previo = vec![usize::MAX; t.len()];
    let clave = |i: usize| ((t[i] as usize) << 4 ^ (t[i + 1] as usize) << 2 ^ t[i + 2] as usize) & (HASH - 1);
    let mut salida: Vec<u8> = Vec::new();
    let mut desp_banderas = 0usize;
    let mut cuenta = 8usize;
    let mut pos = 0usize;
    while pos < t.len() {
        if cuenta == 8 {
            desp_banderas = salida.len();
            salida.push(0);
            cuenta = 0;
        }
        let mut mejor = (0usize, 0usize);
        if pos + 3 <= t.len() && pos > 0 {
            let bits_desp = bits_de(pos - 1).max(4);
            let max_largo = (1usize << (16 - bits_desp)) + 2;
            let mut cand = cabeza[clave(pos)];
            let mut intentos = 0;
            while cand != usize::MAX && intentos < 32 {
                let desp = pos - cand;
                if desp > (1usize << bits_desp) {
                    break;
                }
                let mut l = 0;
                while pos + l < t.len() && l < max_largo && t[cand + l] == t[pos + l] {
                    l += 1;
                }
                if l >= 3 && l > mejor.1 {
                    mejor = (desp, l);
                }
                cand = previo[cand];
                intentos += 1;
            }
        }
        let avanza;
        if mejor.1 >= 3 {
            let bits_desp = bits_de(pos - 1).max(4);
            let token = (((mejor.0 - 1) << (16 - bits_desp)) | (mejor.1 - 3)) as u16;
            salida[desp_banderas] |= 1 << cuenta;
            salida.extend_from_slice(&token.to_le_bytes());
            avanza = mejor.1;
        } else {
            salida.push(t[pos]);
            avanza = 1;
        }
        for k in pos..pos + avanza {
            if k + 3 <= t.len() {
                let h = clave(k);
                previo[k] = cabeza[h];
                cabeza[h] = k;
            }
        }
        pos += avanza;
        cuenta += 1;
        if salida.len() >= t.len() {
            return None;
        }
    }
    Some(salida)
}
