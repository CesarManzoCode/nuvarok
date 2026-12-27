//! El archivo de NVRAM de una placa, pasado a la forma que lee el firmware:
//! entradas `clave=valor` separadas por NUL, rellenas a 4 bytes y cerradas con
//! una palabra que dice su largo y su complemento.

use alloc::vec::Vec;

/// Tope de la NVRAM que se carga en el chip.
const MAXIMO: usize = 64000;

fn es_de_clave(c: u8) -> bool {
    (0x20..0x7F).contains(&c) && c != b'#'
}

/// Las entradas de un texto de NVRAM, sin comentarios ni líneas `RAW1`.
fn entradas(texto: &[u8]) -> Vec<&[u8]> {
    let mut salida = Vec::new();
    for linea in texto.split(|&c| c == b'\n' || c == 0) {
        let Some(inicio) = linea.iter().position(|&c| !matches!(c, b' ' | b'\t' | b'\r')) else { continue };
        let linea = linea.get(inicio..).unwrap_or(&[]);
        let fin = linea.iter().position(|&c| !es_de_clave(c)).unwrap_or(linea.len());
        let entrada = linea.get(..fin).unwrap_or(&[]);
        if linea.first() == Some(&b'#') || entrada.starts_with(b"RAW1") {
            continue;
        }
        let Some(igual) = entrada.iter().position(|&c| c == b'=') else { continue };
        if igual == 0 || entrada.get(..igual).is_some_and(|k| k.contains(&b' ')) {
            continue;
        }
        salida.push(entrada);
    }
    salida
}

/// Los archivos que describen varias tarjetas a la vez marcan cada entrada con
/// la suya: `pcie/<dominio>/<bus>/clave` o `<n>:clave` con `devpath<n>`. Se
/// quedan las de la tarjeta en `lugar`; sin él, las de la primera.
fn de_esta_tarjeta<'a>(todas: Vec<&'a [u8]>, lugar: Option<(u16, u8)>) -> Vec<&'a [u8]> {
    if todas.iter().any(|e| e.starts_with(b"pcie/")) {
        let prefijo: Option<Vec<u8>> = match lugar {
            Some((dominio, bus)) => Some(alloc::format!("pcie/{dominio}/{bus}/").into_bytes()),
            None => todas.iter().find_map(|e| {
                let barras: Vec<usize> =
                    e.iter().enumerate().filter(|(_, c)| **c == b'/').map(|(i, _)| i).take(3).collect();
                barras.get(2).and_then(|&i| e.get(..i + 1)).map(<[u8]>::to_vec)
            }),
        };
        let Some(prefijo) = prefijo else { return Vec::new() };
        return todas.into_iter().filter_map(|e| e.strip_prefix(prefijo.as_slice())).collect();
    }
    if todas.iter().any(|e| e.starts_with(b"devpath")) {
        let numero = todas.iter().find_map(|e| {
            let resto = e.strip_prefix(b"devpath")?;
            let (&n, resto) = resto.split_first()?;
            let ruta = resto.strip_prefix(b"=")?;
            let aqui = lugar.is_none_or(|(dominio, bus)| {
                let corta = alloc::format!("pci/{dominio}/{bus}").into_bytes();
                let larga = alloc::format!("pcie/{dominio}/{bus}").into_bytes();
                ruta.starts_with(&corta) || ruta.starts_with(&larga)
            });
            aqui.then_some(n)
        });
        let Some(numero) = numero else { return Vec::new() };
        return todas.into_iter().filter_map(|e| e.strip_prefix(&[numero, b':'])).collect();
    }
    todas
}

/// El bloque que se deja al final de la memoria del chip. `None` si el texto no
/// tiene ninguna entrada que valga para esta tarjeta.
pub fn preparar(texto: &[u8], lugar: Option<(u16, u8)>) -> Option<Vec<u8>> {
    let propias = de_esta_tarjeta(entradas(texto), lugar);
    if propias.is_empty() {
        return None;
    }
    let mut salida = Vec::new();
    let mut revision_de_placa = false;
    for entrada in propias {
        if salida.len().saturating_add(entrada.len()).saturating_add(32) >= MAXIMO {
            return None;
        }
        revision_de_placa |= entrada.starts_with(b"boardrev");
        salida.extend_from_slice(entrada);
        salida.push(0);
    }
    if !revision_de_placa {
        salida.extend_from_slice(b"boardrev=0xff\0");
    }
    let largo = (salida.len().saturating_add(1).saturating_add(3)) & !3;
    salida.resize(largo, 0);
    let palabras = (largo / 4) as u32;
    let cierre = (!palabras << 16) | (palabras & 0xFFFF);
    salida.extend_from_slice(&cierre.to_le_bytes());
    Some(salida)
}
