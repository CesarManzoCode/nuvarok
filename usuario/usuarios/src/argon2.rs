//! Argon2id (RFC 9106, versión 0x13): la derivación de claves lenta y que
//! gasta memoria con que se guardan las contraseñas (I-037).
//!
//! Escrito en el proyecto, sin bibliotecas de fuera (D-011), a partir de la
//! especificación. Hace los carriles uno después de otro (un solo hilo): el
//! resultado es el mismo que con carriles en paralelo, porque en cada porción
//! los carriles no dependen entre sí. Se comprueba con el vector de prueba de
//! RFC 9106 (sección 5.3) en `inicio`.
//!
//! Argon2id usa direccionamiento que no depende de los datos en las dos
//! primeras porciones de la primera pasada (resiste a quien mide los accesos a
//! memoria) y direccionamiento que depende de los datos en el resto (resiste
//! a quien compra memoria y procesadores baratos para probar claves).

use alloc::vec::Vec;

use crate::blake2b::{self, Blake2b};

/// Versión del algoritmo que se implementa (0x13 = 19).
pub const VERSION: u32 = 0x13;
/// Tipo Argon2id.
const TIPO_ARGON2ID: u32 = 2;
/// Palabras de 64 bits de un bloque (1024 bytes).
const PALABRAS: usize = 128;
/// Puntos de sincronía: porciones por pasada.
const PORCIONES: usize = 4;

type Bloque = [u64; PALABRAS];

/// Los tres números que fijan cuánto cuesta una derivación.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Parametros {
    /// Memoria en KiB (bloques de 1 KiB).
    pub memoria_kib: u32,
    /// Pasadas sobre la memoria.
    pub pasadas: u32,
    /// Carriles (grado de paralelismo).
    pub carriles: u32,
}

/// Por qué no se pudo derivar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorArgon2 {
    /// Menos de una pasada o de un carril, o más de 2^24 carriles.
    ParametrosInvalidos,
    /// Menos de 8 KiB por carril.
    MemoriaChica,
    /// La sal es de menos de 8 bytes.
    SalCorta,
    /// La etiqueta pedida es de menos de 4 bytes.
    EtiquetaCorta,
    /// No hay memoria para los bloques.
    SinMemoria,
}

impl core::fmt::Display for ErrorArgon2 {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            ErrorArgon2::ParametrosInvalidos => "Argon2: parámetros inválidos (pasadas y carriles de 1 en adelante)",
            ErrorArgon2::MemoriaChica => "Argon2: la memoria debe ser de al menos 8 KiB por carril",
            ErrorArgon2::SalCorta => "Argon2: la sal debe ser de al menos 8 bytes",
            ErrorArgon2::EtiquetaCorta => "Argon2: la etiqueta debe ser de al menos 4 bytes",
            ErrorArgon2::SinMemoria => "Argon2: no hay memoria para los bloques",
        })
    }
}

// ---------------------------------------------------------------------------
// H' : resumen de largo variable
// ---------------------------------------------------------------------------

/// `H'` de RFC 9106 (3.3): un resumen de `salida` bytes de la unión de las
/// `partes`, construido con BLAKE2b (que da 64 como mucho).
fn h_prima(salida: usize, partes: &[&[u8]]) -> Vec<u8> {
    let largo = (salida as u32).to_le_bytes();
    if salida <= 64 {
        let mut b = Blake2b::nuevo(salida);
        b.agregar(&largo);
        for p in partes {
            b.agregar(p);
        }
        return b.terminar();
    }
    let mut resultado = Vec::with_capacity(salida);
    let mut b = Blake2b::nuevo(64);
    b.agregar(&largo);
    for p in partes {
        b.agregar(p);
    }
    let mut v = b.terminar();
    resultado.extend_from_slice(&v[..32]);
    let r = salida.div_ceil(32) - 2;
    for _ in 2..=r {
        v = blake2b::resumen(64, &[&v]);
        resultado.extend_from_slice(&v[..32]);
    }
    let ultimo = blake2b::resumen(salida - 32 * r, &[&v]);
    resultado.extend_from_slice(&ultimo);
    resultado
}

// ---------------------------------------------------------------------------
// Función de compresión G
// ---------------------------------------------------------------------------

/// `a + b + 2·(a mod 2^32)·(b mod 2^32)`: la mezcla de BLAKE2b con
/// multiplicación que hace costosa la derivación en circuitos baratos.
#[inline(always)]
fn mezcla(a: u64, b: u64) -> u64 {
    let producto = (a & 0xffff_ffff).wrapping_mul(b & 0xffff_ffff);
    a.wrapping_add(b).wrapping_add(producto.wrapping_mul(2))
}

#[inline(always)]
fn cuarto(v: &mut [u64; 16], a: usize, b: usize, c: usize, d: usize) {
    v[a] = mezcla(v[a], v[b]);
    v[d] = (v[d] ^ v[a]).rotate_right(32);
    v[c] = mezcla(v[c], v[d]);
    v[b] = (v[b] ^ v[c]).rotate_right(24);
    v[a] = mezcla(v[a], v[b]);
    v[d] = (v[d] ^ v[a]).rotate_right(16);
    v[c] = mezcla(v[c], v[d]);
    v[b] = (v[b] ^ v[c]).rotate_right(63);
}

/// La permutación `P` (una ronda de BLAKE2b sin mensaje) sobre 16 palabras.
fn permutar(v: &mut [u64; 16]) {
    cuarto(v, 0, 4, 8, 12);
    cuarto(v, 1, 5, 9, 13);
    cuarto(v, 2, 6, 10, 14);
    cuarto(v, 3, 7, 11, 15);
    cuarto(v, 0, 5, 10, 15);
    cuarto(v, 1, 6, 11, 12);
    cuarto(v, 2, 7, 8, 13);
    cuarto(v, 3, 4, 9, 14);
}

/// `G(x, y)`: escribe en `destino` el resultado (con `acumular`, además se le
/// suma por XOR lo que `destino` tenía: así se rellenan las pasadas después de
/// la primera).
fn comprimir(x: &Bloque, y: &Bloque, destino: &mut Bloque, acumular: bool) {
    let mut r = [0u64; PALABRAS];
    for i in 0..PALABRAS {
        r[i] = x[i] ^ y[i];
    }
    let mut copia = r;
    if acumular {
        for i in 0..PALABRAS {
            copia[i] ^= destino[i];
        }
    }
    // Filas: ocho registros de 16 palabras.
    for fila in 0..8 {
        let mut v = [0u64; 16];
        v.copy_from_slice(&r[16 * fila..16 * fila + 16]);
        permutar(&mut v);
        r[16 * fila..16 * fila + 16].copy_from_slice(&v);
    }
    // Columnas: de cada fila, el par de palabras `2·c` y `2·c + 1`.
    for c in 0..8 {
        let mut v = [0u64; 16];
        for k in 0..8 {
            v[2 * k] = r[16 * k + 2 * c];
            v[2 * k + 1] = r[16 * k + 2 * c + 1];
        }
        permutar(&mut v);
        for k in 0..8 {
            r[16 * k + 2 * c] = v[2 * k];
            r[16 * k + 2 * c + 1] = v[2 * k + 1];
        }
    }
    for i in 0..PALABRAS {
        destino[i] = copia[i] ^ r[i];
    }
}

fn bloque_desde_bytes(bytes: &[u8]) -> Bloque {
    let mut b = [0u64; PALABRAS];
    for (i, palabra) in b.iter_mut().enumerate() {
        let mut p = [0u8; 8];
        p.copy_from_slice(&bytes[i * 8..i * 8 + 8]);
        *palabra = u64::from_le_bytes(p);
    }
    b
}

fn bloque_a_bytes(b: &Bloque) -> Vec<u8> {
    let mut v = Vec::with_capacity(PALABRAS * 8);
    for palabra in b.iter() {
        v.extend_from_slice(&palabra.to_le_bytes());
    }
    v
}

// ---------------------------------------------------------------------------
// Argon2id
// ---------------------------------------------------------------------------

/// Lo que fija la forma de la memoria durante una derivación.
struct Forma {
    carriles: usize,
    /// Bloques por carril.
    columnas: usize,
    /// Bloques por porción de un carril.
    porcion: usize,
    pasadas: u32,
    /// Bloques de toda la memoria (múltiplo de `4 · carriles`).
    total: u32,
}

/// Siguiente bloque de direcciones de la primera pasada (RFC 9106, 3.4.1.2):
/// `G(0, G(0, entrada))` con el contador de la entrada ya sumado.
fn siguientes_direcciones(entrada: &mut Bloque, direcciones: &mut Bloque) {
    entrada[6] += 1;
    let cero = [0u64; PALABRAS];
    comprimir(&cero, entrada, direcciones, false);
    let intermedio = *direcciones;
    comprimir(&cero, &intermedio, direcciones, false);
}

/// Llena una porción de un carril.
fn llenar_porcion(memoria: &mut [Bloque], f: &Forma, pasada: u32, porcion: usize, carril: usize) {
    let independiente = pasada == 0 && porcion < 2;
    let mut entrada = [0u64; PALABRAS];
    let mut direcciones = [0u64; PALABRAS];
    if independiente {
        entrada[0] = u64::from(pasada);
        entrada[1] = carril as u64;
        entrada[2] = porcion as u64;
        entrada[3] = u64::from(f.total);
        entrada[4] = u64::from(f.pasadas);
        entrada[5] = u64::from(TIPO_ARGON2ID);
    }
    let mut desde = 0;
    if pasada == 0 && porcion == 0 {
        desde = 2;
        if independiente {
            siguientes_direcciones(&mut entrada, &mut direcciones);
        }
    }
    for i in desde..f.porcion {
        let columna = porcion * f.porcion + i;
        let actual = carril * f.columnas + columna;
        let previa = if columna == 0 { carril * f.columnas + f.columnas - 1 } else { actual - 1 };
        let pseudo = if independiente {
            if i % PALABRAS == 0 {
                siguientes_direcciones(&mut entrada, &mut direcciones);
            }
            direcciones[i % PALABRAS]
        } else {
            memoria[previa][0]
        };
        let mut carril_ref = ((pseudo >> 32) % f.carriles as u64) as usize;
        if pasada == 0 && porcion == 0 {
            carril_ref = carril;
        }
        let mismo = carril_ref == carril;
        // Cuántos bloques puede elegir como referencia (RFC 9106, 3.4.1.3).
        let area: i64 = if pasada == 0 {
            if porcion == 0 {
                i as i64 - 1
            } else if mismo {
                (porcion * f.porcion + i) as i64 - 1
            } else {
                (porcion * f.porcion) as i64 - i64::from(i == 0)
            }
        } else if mismo {
            (f.columnas - f.porcion + i) as i64 - 1
        } else {
            (f.columnas - f.porcion) as i64 - i64::from(i == 0)
        };
        let j1 = pseudo & 0xffff_ffff;
        let relativa = (j1 * j1) >> 32;
        let area = area as u64;
        let relativa = area - 1 - ((area * relativa) >> 32);
        let inicio: u64 = if pasada == 0 || porcion == PORCIONES - 1 { 0 } else { ((porcion + 1) * f.porcion) as u64 };
        let columna_ref = ((inicio + relativa) % f.columnas as u64) as usize;
        let referencia = carril_ref * f.columnas + columna_ref;
        let x = memoria[previa];
        let y = memoria[referencia];
        comprimir(&x, &y, &mut memoria[actual], pasada != 0);
    }
}

/// Argon2id con los parámetros dados. `secreto` y `datos_asociados` son los
/// campos opcionales de la especificación (la llave y los datos asociados).
/// Devuelve `largo_etiqueta` bytes.
pub fn argon2id(
    contrasena: &[u8],
    sal: &[u8],
    secreto: &[u8],
    datos_asociados: &[u8],
    p: &Parametros,
    largo_etiqueta: usize,
) -> Result<Vec<u8>, ErrorArgon2> {
    if p.pasadas < 1 || p.carriles < 1 || p.carriles > (1 << 24) {
        return Err(ErrorArgon2::ParametrosInvalidos);
    }
    if p.memoria_kib < 8 * p.carriles {
        return Err(ErrorArgon2::MemoriaChica);
    }
    if sal.len() < 8 {
        return Err(ErrorArgon2::SalCorta);
    }
    if largo_etiqueta < 4 {
        return Err(ErrorArgon2::EtiquetaCorta);
    }
    let carriles = p.carriles as usize;
    // La memoria se redondea hacia abajo a un múltiplo de 4 · carriles.
    let total = (p.memoria_kib / (PORCIONES as u32 * p.carriles)) * (PORCIONES as u32 * p.carriles);
    let columnas = total as usize / carriles;
    let forma = Forma { carriles, columnas, porcion: columnas / PORCIONES, pasadas: p.pasadas, total };

    // H0: el resumen de todos los datos de entrada y los parámetros.
    let le = |n: u32| n.to_le_bytes();
    let h0 = blake2b::resumen(
        64,
        &[
            &le(p.carriles),
            &le(largo_etiqueta as u32),
            &le(p.memoria_kib),
            &le(p.pasadas),
            &le(VERSION),
            &le(TIPO_ARGON2ID),
            &le(contrasena.len() as u32),
            contrasena,
            &le(sal.len() as u32),
            sal,
            &le(secreto.len() as u32),
            secreto,
            &le(datos_asociados.len() as u32),
            datos_asociados,
        ],
    );

    let mut memoria: Vec<Bloque> = Vec::new();
    memoria.try_reserve_exact(total as usize).map_err(|_| ErrorArgon2::SinMemoria)?;
    memoria.resize(total as usize, [0u64; PALABRAS]);

    // Los dos primeros bloques de cada carril salen de H0.
    for carril in 0..carriles {
        for columna in 0..2u32 {
            let bytes = h_prima(1024, &[&h0, &le(columna), &le(carril as u32)]);
            memoria[carril * columnas + columna as usize] = bloque_desde_bytes(&bytes);
        }
    }

    for pasada in 0..p.pasadas {
        for porcion in 0..PORCIONES {
            for carril in 0..carriles {
                llenar_porcion(&mut memoria, &forma, pasada, porcion, carril);
            }
        }
    }

    // La etiqueta: H' de la suma por XOR del último bloque de cada carril.
    let mut final_ = memoria[columnas - 1];
    for carril in 1..carriles {
        let ultimo = &memoria[carril * columnas + columnas - 1];
        for i in 0..PALABRAS {
            final_[i] ^= ultimo[i];
        }
    }
    let etiqueta = h_prima(largo_etiqueta, &[&bloque_a_bytes(&final_)]);
    // La memoria no se deja con restos de la derivación.
    for b in memoria.iter_mut() {
        *b = [0u64; PALABRAS];
    }
    core::hint::black_box(&memoria);
    Ok(etiqueta)
}
