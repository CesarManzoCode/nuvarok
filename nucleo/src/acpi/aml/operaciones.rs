//! Operaciones sobre datos ya resueltos: conversiones implícitas y explícitas
//! (ACPI 6.x, 19.3.5), comparaciones, concatenación y `Match`.

use alloc::vec::Vec;
use core::cmp::Ordering;

use super::objetos::{Dato, prestar};
use super::{ErrorAml, MAX_BUFER};

/// Búfer de `largo` bytes en cero, sin pasar de `MAX_BUFER` y sin abortar si
/// no hay memoria.
pub(super) fn bytes_en_cero(largo: u64) -> Result<Vec<u8>, ErrorAml> {
    let largo = usize::try_from(largo)
        .ok()
        .filter(|&l| l <= MAX_BUFER)
        .ok_or_else(|| fallo!(Limite, "búfer de {} bytes (el máximo es {})", largo, MAX_BUFER))?;
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(largo)
        .map_err(|_| fallo!(SinMemoria, "no hay memoria para un búfer de {} bytes", largo))?;
    bytes.resize(largo, 0);
    Ok(bytes)
}

/// Error si un búfer o una cadena pasa de `MAX_BUFER`.
pub(super) fn comprobar_largo(largo: usize) -> Result<(), ErrorAml> {
    if largo > MAX_BUFER {
        return Err(fallo!(Limite, "objeto de {} bytes (el máximo es {})", largo, MAX_BUFER));
    }
    Ok(())
}

fn ancho_entero(entero_32: bool) -> usize {
    if entero_32 { 4 } else { 8 }
}

fn mascara(entero_32: bool) -> u64 {
    if entero_32 { 0xFFFF_FFFF } else { u64::MAX }
}

/// Entero desde los primeros bytes (little endian) de un búfer.
fn entero_de_bytes(bytes: &[u8], entero_32: bool) -> u64 {
    bytes
        .iter()
        .take(ancho_entero(entero_32))
        .rev()
        .fold(0u64, |acumulado, &b| (acumulado << 8) | u64::from(b))
}

fn valor_hex(c: u8) -> Option<u64> {
    match c {
        b'0'..=b'9' => Some(u64::from(c - b'0')),
        b'a'..=b'f' => Some(u64::from(c - b'a' + 10)),
        b'A'..=b'F' => Some(u64::from(c - b'A' + 10)),
        _ => None,
    }
}

/// Conversión implícita a entero: un búfer da sus primeros bytes; una cadena
/// se lee como hexadecimal hasta el primer carácter que no lo sea o hasta el
/// ancho del entero.
pub(super) fn entero_implicito(dato: &Dato, entero_32: bool) -> Result<u64, ErrorAml> {
    match dato {
        Dato::Entero(v) => Ok(v & mascara(entero_32)),
        Dato::Bufer(b) => Ok(entero_de_bytes(&prestar(b)?, entero_32)),
        Dato::Cadena(c) => {
            let texto = prestar(c)?;
            let digitos = texto.iter().skip_while(|c| c.is_ascii_whitespace());
            let mut valor = 0u64;
            for &c in digitos.take(ancho_entero(entero_32) * 2) {
                match valor_hex(c) {
                    Some(d) => valor = (valor << 4) | d,
                    None => break,
                }
            }
            Ok(valor)
        }
        Dato::Ninguno => Err(fallo!(TipoInvalido, "se usó como entero un objeto sin iniciar")),
        otro => Err(fallo!(TipoInvalido, "no se puede convertir un {} en entero", otro.nombre_tipo())),
    }
}

/// `ToInteger`: una cadena con `0x` se lee en hexadecimal y si no en decimal,
/// hasta el primer carácter que no sirva.
pub(super) fn entero_explicito(dato: &Dato, entero_32: bool) -> Result<u64, ErrorAml> {
    match dato {
        Dato::Cadena(c) => {
            let texto = prestar(c)?;
            let mut resto: &[u8] = &texto;
            while let Some((&primero, siguiente)) = resto.split_first() {
                if !primero.is_ascii_whitespace() {
                    break;
                }
                resto = siguiente;
            }
            let (base, digitos) = match resto {
                [b'0', b'x' | b'X', siguiente @ ..] => (16u64, siguiente),
                _ => (10u64, resto),
            };
            let mut valor = 0u64;
            for &c in digitos {
                let d = match valor_hex(c) {
                    Some(d) if d < base => d,
                    _ => break,
                };
                valor = valor.saturating_mul(base).saturating_add(d);
            }
            Ok(valor & mascara(entero_32))
        }
        otro => entero_implicito(otro, entero_32),
    }
}

/// Conversión implícita a búfer: un entero da sus bytes; una cadena da sus
/// bytes y el cero final.
pub(super) fn bufer_implicito(dato: &Dato, entero_32: bool) -> Result<Vec<u8>, ErrorAml> {
    match dato {
        Dato::Entero(v) => Ok(v.to_le_bytes()[..ancho_entero(entero_32)].to_vec()),
        Dato::Bufer(b) => Ok(prestar(b)?.clone()),
        Dato::Cadena(c) => {
            let texto = prestar(c)?;
            comprobar_largo(texto.len() + 1)?;
            let mut bytes = texto.clone();
            bytes.push(0);
            Ok(bytes)
        }
        Dato::Ninguno => Err(fallo!(TipoInvalido, "se usó como búfer un objeto sin iniciar")),
        otro => Err(fallo!(TipoInvalido, "no se puede convertir un {} en búfer", otro.nombre_tipo())),
    }
}

const DIGITOS_HEX: &[u8; 16] = b"0123456789ABCDEF";

fn hex_byte(salida: &mut Vec<u8>, b: u8) {
    salida.push(DIGITOS_HEX[usize::from(b >> 4)]);
    salida.push(DIGITOS_HEX[usize::from(b & 0xF)]);
}

/// Un entero en hexadecimal con todo su ancho (16 u 8 dígitos).
fn hex_entero(v: u64, entero_32: bool) -> Vec<u8> {
    let mut salida = Vec::with_capacity(16);
    for b in v.to_be_bytes()[8 - ancho_entero(entero_32)..].iter() {
        hex_byte(&mut salida, *b);
    }
    salida
}

fn decimal(v: u64, salida: &mut Vec<u8>) {
    let mut digitos = [0u8; 20];
    let mut n = 0;
    let mut resto = v;
    loop {
        digitos[n] = b'0' + (resto % 10) as u8;
        n += 1;
        resto /= 10;
        if resto == 0 {
            break;
        }
    }
    salida.extend(digitos[..n].iter().rev());
}

fn lista_bytes(bytes: &[u8], prefijo: &[u8], separador: u8, decimal_: bool) -> Result<Vec<u8>, ErrorAml> {
    let mut salida = Vec::new();
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 {
            salida.push(separador);
        }
        salida.extend_from_slice(prefijo);
        if decimal_ {
            decimal(u64::from(b), &mut salida);
        } else {
            hex_byte(&mut salida, b);
        }
        comprobar_largo(salida.len())?;
    }
    Ok(salida)
}

/// Conversión implícita a cadena: un entero en hexadecimal con todo su ancho;
/// un búfer como bytes hexadecimales separados por espacios.
pub(super) fn cadena_implicita(dato: &Dato, entero_32: bool) -> Result<Vec<u8>, ErrorAml> {
    match dato {
        Dato::Entero(v) => Ok(hex_entero(*v, entero_32)),
        Dato::Cadena(c) => Ok(prestar(c)?.clone()),
        Dato::Bufer(b) => lista_bytes(&prestar(b)?, b"", b' ', false),
        Dato::Ninguno => Err(fallo!(TipoInvalido, "se usó como cadena un objeto sin iniciar")),
        otro => Err(fallo!(TipoInvalido, "no se puede convertir un {} en cadena", otro.nombre_tipo())),
    }
}

/// `ToHexString`: un entero con todo su ancho; un búfer como `0xNN` separados por comas.
pub(super) fn cadena_hex(dato: &Dato, entero_32: bool) -> Result<Vec<u8>, ErrorAml> {
    match dato {
        Dato::Bufer(b) => lista_bytes(&prestar(b)?, b"0x", b',', false),
        otro => cadena_implicita(otro, entero_32),
    }
}

/// `ToDecimalString`: un entero en decimal; un búfer como decimales separados por comas.
pub(super) fn cadena_decimal(dato: &Dato) -> Result<Vec<u8>, ErrorAml> {
    match dato {
        Dato::Entero(v) => {
            let mut salida = Vec::new();
            decimal(*v, &mut salida);
            Ok(salida)
        }
        Dato::Bufer(b) => lista_bytes(&prestar(b)?, b"", b',', true),
        Dato::Cadena(c) => Ok(prestar(c)?.clone()),
        otro => Err(fallo!(TipoInvalido, "ToDecimalString no acepta un {}", otro.nombre_tipo())),
    }
}

/// Texto que describe un objeto sin valor de cadena (`Concatenate` de ACPI 6.x
/// con operandos de otros tipos).
pub(super) fn cadena_de_objeto(dato: &Dato, entero_32: bool) -> Result<Vec<u8>, ErrorAml> {
    match dato {
        Dato::Entero(_) | Dato::Cadena(_) | Dato::Bufer(_) => cadena_implicita(dato, entero_32),
        Dato::Paquete(_) => Ok(b"[Package]".to_vec()),
        Dato::Ninguno => Ok(b"[Uninitialized Object]".to_vec()),
        Dato::Referencia(_) | Dato::Nombre { .. } => Ok(b"[Reference Object]".to_vec()),
        Dato::Tabla(_) => Ok(b"[Ddb Handle]".to_vec()),
    }
}

/// `Concatenate`: el tipo del resultado lo da el primer operando.
pub(super) fn concatenar(a: &Dato, b: &Dato, entero_32: bool) -> Result<Dato, ErrorAml> {
    match a {
        Dato::Entero(x) => {
            let y = entero_implicito(b, entero_32)?;
            let ancho = ancho_entero(entero_32);
            let mut bytes = x.to_le_bytes()[..ancho].to_vec();
            bytes.extend_from_slice(&y.to_le_bytes()[..ancho]);
            Ok(Dato::bufer(bytes))
        }
        Dato::Cadena(c) => {
            let mut bytes = prestar(c)?.clone();
            let segundo = match b {
                Dato::Entero(_) | Dato::Cadena(_) | Dato::Bufer(_) => cadena_implicita(b, entero_32)?,
                otro => cadena_de_objeto(otro, entero_32)?,
            };
            comprobar_largo(bytes.len() + segundo.len())?;
            bytes.extend_from_slice(&segundo);
            Ok(Dato::cadena(bytes))
        }
        Dato::Bufer(x) => {
            let mut bytes = prestar(x)?.clone();
            let segundo = bufer_implicito(b, entero_32)?;
            comprobar_largo(bytes.len() + segundo.len())?;
            bytes.extend_from_slice(&segundo);
            Ok(Dato::bufer(bytes))
        }
        otro => {
            let mut bytes = cadena_de_objeto(otro, entero_32)?;
            let segundo = cadena_de_objeto(b, entero_32)?;
            comprobar_largo(bytes.len() + segundo.len())?;
            bytes.extend_from_slice(&segundo);
            Ok(Dato::cadena(bytes))
        }
    }
}

/// `ConcatenateResTemplate`: une dos plantillas de recursos quitando sus
/// etiquetas de fin y poniendo una nueva (con suma 0, que significa "sin suma").
pub(super) fn concatenar_recursos(a: &[u8], b: &[u8]) -> Result<Vec<u8>, ErrorAml> {
    fn sin_fin(plantilla: &[u8]) -> &[u8] {
        match plantilla {
            [resto @ .., 0x79, _] => resto,
            otro => otro,
        }
    }
    let (a, b) = (sin_fin(a), sin_fin(b));
    comprobar_largo(a.len() + b.len() + 2)?;
    let mut salida = Vec::with_capacity(a.len() + b.len() + 2);
    salida.extend_from_slice(a);
    salida.extend_from_slice(b);
    salida.extend_from_slice(&[0x79, 0x00]);
    Ok(salida)
}

/// Compara dos datos con las reglas de `LEqual`, `LGreater` y `LLess`: el
/// segundo se convierte al tipo del primero; cadenas y búferes se comparan
/// byte a byte y, si son iguales hasta donde llega el más corto, gana el más largo.
pub(super) fn comparar(a: &Dato, b: &Dato, entero_32: bool) -> Result<Ordering, ErrorAml> {
    match a {
        Dato::Entero(x) => Ok((x & mascara(entero_32)).cmp(&entero_implicito(b, entero_32)?)),
        Dato::Cadena(c) => {
            let y = cadena_implicita(b, entero_32)?;
            Ok(prestar(c)?.as_slice().cmp(y.as_slice()))
        }
        Dato::Bufer(x) => {
            let y = bufer_implicito(b, entero_32)?;
            Ok(prestar(x)?.as_slice().cmp(y.as_slice()))
        }
        otro => Err(fallo!(TipoInvalido, "no se puede comparar un {}", otro.nombre_tipo())),
    }
}

/// Una condición de `Match` (ACPI 6.x, 19.6.80) entre un elemento y un operando.
pub(super) fn condicion_match(codigo: u8, elemento: &Dato, operando: &Dato, entero_32: bool) -> Result<bool, ErrorAml> {
    if codigo == 0 {
        return Ok(true);
    }
    let orden = comparar(elemento, operando, entero_32)?;
    Ok(match codigo {
        1 => orden == Ordering::Equal,
        2 => orden != Ordering::Greater,
        3 => orden == Ordering::Less,
        4 => orden != Ordering::Less,
        5 => orden == Ordering::Greater,
        _ => return Err(fallo!(Formato, "código de Match no válido ({})", codigo)),
    })
}

/// `FromBCD`.
pub(super) fn desde_bcd(mut v: u64) -> Result<u64, ErrorAml> {
    let mut resultado = 0u64;
    let mut multiplicador = 1u64;
    while v != 0 {
        let digito = v & 0xF;
        if digito > 9 {
            return Err(fallo!(ArgumentoInvalido, "dígito BCD no válido ({:#x})", digito));
        }
        resultado = resultado.wrapping_add(digito.wrapping_mul(multiplicador));
        multiplicador = multiplicador.wrapping_mul(10);
        v >>= 4;
    }
    Ok(resultado)
}

/// `ToBCD`.
pub(super) fn a_bcd(mut v: u64, entero_32: bool) -> Result<u64, ErrorAml> {
    let mut resultado = 0u64;
    let mut desplazamiento = 0u32;
    while v != 0 {
        if desplazamiento >= 64 {
            return Err(fallo!(FueraDeRango, "el valor no cabe en BCD"));
        }
        resultado |= (v % 10) << desplazamiento;
        desplazamiento += 4;
        v /= 10;
    }
    if resultado & !mascara(entero_32) != 0 {
        return Err(fallo!(FueraDeRango, "el valor no cabe en BCD de {} bits", ancho_entero(entero_32) * 8));
    }
    Ok(resultado)
}

/// Bits de un búfer como entero (`cantidad` ≤ 64). Los bits fuera del búfer valen 0.
pub(super) fn extraer_bits(origen: &[u8], inicio: u64, cantidad: u32) -> u64 {
    let mut valor = 0u64;
    for i in 0..u64::from(cantidad.min(64)) {
        let Some(bit) = inicio.checked_add(i) else {
            break;
        };
        let byte = usize::try_from(bit / 8)
            .ok()
            .and_then(|indice| origen.get(indice))
            .copied()
            .unwrap_or(0);
        if (byte >> (bit % 8)) & 1 != 0 {
            valor |= 1 << i;
        }
    }
    valor
}

/// Escribe los `cantidad` bits bajos de `valor` en `destino` desde el bit `inicio`.
pub(super) fn insertar_bits(destino: &mut [u8], inicio: u64, valor: u64, cantidad: u32) {
    for i in 0..u64::from(cantidad.min(64)) {
        let Some(bit) = inicio.checked_add(i) else {
            return;
        };
        let Some(byte) = usize::try_from(bit / 8).ok().and_then(|indice| destino.get_mut(indice)) else {
            return;
        };
        let mascara_bit = 1u8 << (bit % 8);
        if (valor >> i) & 1 != 0 {
            *byte |= mascara_bit;
        } else {
            *byte &= !mascara_bit;
        }
    }
}

/// Máscara de los `bits` bits bajos.
pub(super) fn mascara_bits(bits: u64) -> u64 {
    if bits >= 64 { u64::MAX } else { (1u64 << bits) - 1 }
}
