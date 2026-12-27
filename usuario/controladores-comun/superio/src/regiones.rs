//! Las regiones de puertos que el firmware declara en su AML
//! (`OperationRegion … SystemIO`, ACPI 6.5, 20.2.5.2): son de sus métodos.
//!
//! No se interpreta el AML: se busca el operador y se leen la base y el largo
//! cuando son constantes o el nombre de un `Name` constante. Una región cuya
//! base se calcula al ejecutar no se ve.

use alloc::string::String;
use alloc::vec::Vec;

/// Una región declarada.
#[derive(Clone, Debug)]
pub struct Region {
    pub nombre: String,
    pub base: u64,
    pub largo: u64,
}

const EXTENDIDO: u8 = 0x5b;
const REGION: u8 = 0x80;
const PUERTOS: u8 = 0x01;
const NOMBRE: u8 = 0x08;

fn es_letra(c: u8) -> bool {
    c == b'_' || c.is_ascii_uppercase() || c.is_ascii_digit()
}

/// El NameString en `b[i..]`: su último segmento y cuánto ocupa.
fn nombre(b: &[u8], i: usize) -> Option<([u8; 4], usize)> {
    let mut j = i;
    while matches!(b.get(j)?, b'\\' | b'^') {
        j += 1;
    }
    let cuantos = match *b.get(j)? {
        0x2e => {
            j += 1;
            2
        }
        0x2f => {
            j += 2;
            usize::from(*b.get(j - 1)?)
        }
        _ => 1,
    };
    if cuantos == 0 {
        return None;
    }
    let mut ultimo = [0u8; 4];
    for _ in 0..cuantos {
        ultimo = <[u8; 4]>::try_from(b.get(j..j + 4)?).ok()?;
        if !ultimo.iter().all(|c| es_letra(*c)) || ultimo[0].is_ascii_digit() {
            return None;
        }
        j += 4;
    }
    Some((ultimo, j - i))
}

/// Una constante entera en `b[i..]` y cuánto ocupa.
fn constante(b: &[u8], i: usize) -> Option<(u64, usize)> {
    let n = match *b.get(i)? {
        0x00 => return Some((0, 1)),
        0x01 => return Some((1, 1)),
        0x0a => 1,
        0x0b => 2,
        0x0c => 4,
        0x0e => 8,
        _ => return None,
    };
    let v = b.get(i + 1..i + 1 + n)?.iter().rev().fold(0u64, |a, &x| (a << 8) | u64::from(x));
    Some((v, 1 + n))
}

/// El valor de un TermArg: constante, o el de los `Name` con ese nombre (todos,
/// que puede haber varios ámbitos).
fn valores(b: &[u8], i: usize) -> Option<(Vec<u64>, usize)> {
    if let Some((v, n)) = constante(b, i) {
        return Some((alloc::vec![v], n));
    }
    let (buscado, ocupa) = nombre(b, i)?;
    let mut v = Vec::new();
    for j in 0..b.len() {
        if b[j] == NOMBRE
            && let Some((este, n)) = nombre(b, j + 1)
            && este == buscado
            && let Some((c, _)) = constante(b, j + 1 + n)
        {
            v.push(c);
        }
    }
    Some((v, ocupa))
}

/// Las regiones de puertos de un bloque de AML.
pub fn de_puertos(aml: &[u8]) -> Vec<Region> {
    let mut salida = Vec::new();
    for i in 0..aml.len() {
        if aml[i] != EXTENDIDO || aml.get(i + 1) != Some(&REGION) {
            continue;
        }
        let Some((este, n)) = nombre(aml, i + 2) else { continue };
        let j = i + 2 + n;
        if aml.get(j) != Some(&PUERTOS) {
            continue;
        }
        let Some((bases, ocupa)) = valores(aml, j + 1) else { continue };
        let Some((largos, _)) = valores(aml, j + 1 + ocupa) else { continue };
        let largo = largos.iter().copied().max().unwrap_or(1);
        for base in bases {
            salida.push(Region { nombre: String::from_utf8_lossy(&este).into_owned(), base, largo });
        }
    }
    salida
}

/// `Err` con la región que toca `base..base + largo`, si alguna de las tablas
/// (con su encabezado de 36 bytes) declara una.
pub fn libre(tablas: &[(String, Vec<u8>)], base: u16, largo: u16) -> Result<(), Region> {
    let (desde, hasta) = (u64::from(base), u64::from(base) + u64::from(largo));
    for (_, t) in tablas.iter().filter(|(f, _)| f == "DSDT" || f == "SSDT") {
        for r in de_puertos(t.get(36..).unwrap_or(&[])) {
            // La base 0 es un marcador que se cambia al ejecutar.
            if r.base != 0 && r.base < hasta && desde < r.base.saturating_add(r.largo) {
                return Err(r);
            }
        }
    }
    Ok(())
}
