//! Que nada de lo que dice un archivo salga de la raíz donde se desempaqueta.

use alloc::vec::Vec;

use crate::Error;

const RUTA_MAXIMA: usize = 4095;
const NOMBRE_MAXIMO: usize = 255;
/// Enlaces que se siguen antes de dar la ruta por un bucle.
const SALTOS_MAXIMOS: u32 = 40;

/// La ruta relativa a la raíz que nombra `ruta`: se quitan las `/` sobrantes y
/// los `.`; un `..` o un byte cero la hacen inválida. Vacía es la raíz.
pub fn sanear(ruta: &[u8]) -> Result<Vec<u8>, Error> {
    let mut r = Vec::new();
    for parte in ruta.split(|&c| c == b'/') {
        match parte {
            b"" | b"." => continue,
            b".." => return Err(Error::Datos("ruta que se sale de la raíz")),
            _ if parte.contains(&0) => return Err(Error::Datos("ruta con un byte cero")),
            _ if parte.len() > NOMBRE_MAXIMO => return Err(Error::Datos("nombre demasiado largo")),
            _ => {}
        }
        if !r.is_empty() {
            r.push(b'/');
        }
        r.extend_from_slice(parte);
        if r.len() > RUTA_MAXIMA {
            return Err(Error::Datos("ruta demasiado larga"));
        }
    }
    Ok(r)
}

/// Dónde cae de verdad una ruta saneada en un árbol que ya tiene enlaces
/// simbólicos: sigue los de sus directorios (no el del último componente) como
/// si la raíz del árbol fuera `/`. `enlace` devuelve el destino de una ruta
/// relativa a la raíz si es un enlace simbólico. Lo que se crea desempaquetando
/// se crea en el resultado: así un enlace hacia `/etc` no toca el de afuera.
pub fn resolver(ruta: &[u8], mut enlace: impl FnMut(&[u8]) -> Option<Vec<u8>>) -> Result<Vec<u8>, Error> {
    let ruta = sanear(ruta)?;
    let mut partes: Vec<&[u8]> = ruta.split(|&c| c == b'/').filter(|p| !p.is_empty()).collect();
    let ultimo = partes.pop();
    // Lo que falta por recorrer, lo próximo al final.
    let mut faltan: Vec<Vec<u8>> = partes.iter().rev().map(|p| p.to_vec()).collect();
    let mut hecho: Vec<u8> = Vec::new();
    let mut saltos = 0;
    let subir = |hecho: &mut Vec<u8>| {
        let n = hecho.iter().rposition(|&c| c == b'/').unwrap_or(0);
        hecho.truncate(n);
    };
    while let Some(parte) = faltan.pop() {
        match parte.as_slice() {
            b"" | b"." => continue,
            // Arriba de la raíz está la raíz.
            b".." => {
                subir(&mut hecho);
                continue;
            }
            _ => {}
        }
        if !hecho.is_empty() {
            hecho.push(b'/');
        }
        hecho.extend_from_slice(&parte);
        if hecho.len() > RUTA_MAXIMA {
            return Err(Error::Datos("ruta demasiado larga"));
        }
        if let Some(destino) = enlace(&hecho) {
            saltos += 1;
            if saltos > SALTOS_MAXIMOS || destino.len() > RUTA_MAXIMA || destino.contains(&0) {
                return Err(Error::Datos("enlaces simbólicos en bucle o inválidos"));
            }
            if destino.first() == Some(&b'/') {
                hecho.clear();
            } else {
                subir(&mut hecho);
            }
            faltan.extend(destino.split(|&c| c == b'/').rev().map(|p| p.to_vec()));
            if faltan.len() > RUTA_MAXIMA {
                return Err(Error::Datos("ruta demasiado larga"));
            }
        }
    }
    if let Some(u) = ultimo {
        if !hecho.is_empty() {
            hecho.push(b'/');
        }
        hecho.extend_from_slice(u);
    }
    if hecho.len() > RUTA_MAXIMA {
        return Err(Error::Datos("ruta demasiado larga"));
    }
    Ok(hecho)
}
