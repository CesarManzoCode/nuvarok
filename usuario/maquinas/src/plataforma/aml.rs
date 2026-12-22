//! Lo justo de AML (ACPI, capítulo 20) para escribir la DSDT: nombres,
//! enteros, paquetes, búferes, ámbitos, aparatos y descriptores de recursos.

use alloc::vec::Vec;

fn con_largo(mut antes: Vec<u8>, cuerpo: &[u8]) -> Vec<u8> {
    // PkgLength incluye sus propios bytes.
    let n = cuerpo.len();
    if n + 1 < 0x40 {
        antes.push((n + 1) as u8);
    } else {
        let extra = if n + 2 < 0x1000 { 1 } else if n + 3 < 0x10_0000 { 2 } else { 3 };
        let total = n + 1 + extra;
        antes.push(((extra as u8) << 6) | (total & 0x0F) as u8);
        for i in 0..extra {
            antes.push((total >> (4 + 8 * i)) as u8);
        }
    }
    antes.extend_from_slice(cuerpo);
    antes
}

/// Un nombre de hasta cuatro letras, con `\` opcional delante.
fn cadena_de_nombre(nombre: &str) -> Vec<u8> {
    let mut v = Vec::new();
    let resto = match nombre.strip_prefix('\\') {
        Some(r) => {
            v.push(b'\\');
            r
        }
        None => nombre,
    };
    let mut seg = [b'_'; 4];
    for (d, o) in seg.iter_mut().zip(resto.bytes()) {
        *d = o;
    }
    v.extend_from_slice(&seg);
    v
}

pub fn entero(v: u64) -> Vec<u8> {
    let (prefijo, n) = match v {
        0 => return alloc::vec![0x00],
        1 => return alloc::vec![0x01],
        2..=0xFF => (0x0A, 1),
        0x100..=0xFFFF => (0x0B, 2),
        0x1_0000..=0xFFFF_FFFF => (0x0C, 4),
        _ => (0x0E, 8),
    };
    let mut r = alloc::vec![prefijo];
    r.extend_from_slice(&v.to_le_bytes()[..n]);
    r
}

pub fn texto(t: &str) -> Vec<u8> {
    let mut r = alloc::vec![0x0D];
    r.extend_from_slice(t.as_bytes());
    r.push(0);
    r
}

/// Identificador EISA (`PNP0A03`) comprimido en un entero de 32 bits.
pub fn eisa(id: &[u8; 7]) -> Vec<u8> {
    let letra = |c: u8| c - b'@';
    let cifra = |c: u8| if c.is_ascii_digit() { c - b'0' } else { c - b'A' + 10 };
    let b = [
        (letra(id[0]) << 2) | (letra(id[1]) >> 3),
        (letra(id[1]) << 5) | letra(id[2]),
        (cifra(id[3]) << 4) | cifra(id[4]),
        (cifra(id[5]) << 4) | cifra(id[6]),
    ];
    entero(u64::from(u32::from_le_bytes(b)))
}

pub fn nombre(n: &str, valor: Vec<u8>) -> Vec<u8> {
    let mut r = alloc::vec![0x08];
    r.extend_from_slice(&cadena_de_nombre(n));
    r.extend_from_slice(&valor);
    r
}

pub fn paquete(elementos: &[Vec<u8>]) -> Vec<u8> {
    let mut cuerpo = alloc::vec![elementos.len() as u8];
    for e in elementos {
        cuerpo.extend_from_slice(e);
    }
    con_largo(alloc::vec![0x12], &cuerpo)
}

fn con_nombre(operacion: &[u8], n: &str, elementos: &[Vec<u8>]) -> Vec<u8> {
    let mut cuerpo = cadena_de_nombre(n);
    for e in elementos {
        cuerpo.extend_from_slice(e);
    }
    con_largo(operacion.to_vec(), &cuerpo)
}

pub fn ambito(n: &str, elementos: &[Vec<u8>]) -> Vec<u8> {
    con_nombre(&[0x10], n, elementos)
}

pub fn aparato(n: &str, elementos: &[Vec<u8>]) -> Vec<u8> {
    con_nombre(&[0x5B, 0x82], n, elementos)
}

/// Plantilla de recursos: un búfer con los descriptores y su marca de fin.
pub fn recursos(descriptores: &[Vec<u8>]) -> Vec<u8> {
    let mut datos = Vec::new();
    for d in descriptores {
        datos.extend_from_slice(d);
    }
    datos.extend_from_slice(&[0x79, 0x00]);
    let mut cuerpo = entero(datos.len() as u64);
    cuerpo.extend_from_slice(&datos);
    con_largo(alloc::vec![0x11], &cuerpo)
}

/// Puertos fijos.
pub fn puertos(base: u16, largo: u8) -> Vec<u8> {
    let [a, b] = base.to_le_bytes();
    alloc::vec![0x47, 0x01, a, b, a, b, 0x01, largo]
}

/// Interrupción heredada por flanco.
pub fn irq(n: u8) -> Vec<u8> {
    let [a, b] = (1u16 << n).to_le_bytes();
    alloc::vec![0x22, a, b]
}

/// Memoria fija de 32 bits.
pub fn memoria_fija(base: u32, largo: u32) -> Vec<u8> {
    let mut r = alloc::vec![0x86, 0x09, 0x00, 0x01];
    r.extend_from_slice(&base.to_le_bytes());
    r.extend_from_slice(&largo.to_le_bytes());
    r
}

/// Ventana de palabra (tipo 1 puertos, 2 números de bus) que decodifica un
/// puente.
pub fn ventana_palabra(tipo: u8, propias: u8, minimo: u16, largo: u16) -> Vec<u8> {
    // Mínimo y máximo fijos.
    let mut r = alloc::vec![0x88, 0x0D, 0x00, tipo, 0x0C, propias];
    for v in [0, minimo, minimo.wrapping_add(largo.wrapping_sub(1)), 0, largo] {
        r.extend_from_slice(&v.to_le_bytes());
    }
    r
}

/// Ventana de memoria de 32 bits de un puente (lectura y escritura).
pub fn ventana_memoria(minimo: u32, largo: u32) -> Vec<u8> {
    let mut r = alloc::vec![0x87, 0x17, 0x00, 0x00, 0x0C, 0x01];
    for v in [0, minimo, minimo + (largo - 1), 0, largo] {
        r.extend_from_slice(&v.to_le_bytes());
    }
    r
}
