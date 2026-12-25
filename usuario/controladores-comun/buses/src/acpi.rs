//! Lo que casi todo controlador descrito por el ACPI hace con su aparato.

use alloc::format;
use alloc::vec::Vec;

use biblioteca::manija::Interrupcion;
use controlador::buses::acpi::{AparatoAcpi, PuertosEs, Recurso, Valor};
use controlador::pci::Registros;
use controlador::{Causa, Fallo};

/// Posiciones en `_CRS` de los recursos que cumplen `que`.
fn posiciones(aparato: &dyn AparatoAcpi, que: fn(&Recurso) -> bool) -> Result<Vec<(usize, Recurso)>, Fallo> {
    Ok(aparato.recursos()?.into_iter().enumerate().filter(|(_, r)| que(r)).collect())
}

/// Los registros del rango de memoria número `n` (desde 0), de al menos `minimo` bytes.
pub fn registros(aparato: &dyn AparatoAcpi, n: usize, minimo: usize) -> Result<Registros, Fallo> {
    let rangos = posiciones(aparato, |r| matches!(r, Recurso::Memoria { .. }))?;
    let Some((posicion, Recurso::Memoria { largo, .. })) = rangos.get(n) else {
        return Err(Fallo::protocolo(format!("{}: su _CRS no tiene el rango de memoria {}", aparato.ruta(), n)));
    };
    let largo = usize::try_from(*largo).map_err(|_| Fallo::protocolo("un rango de memoria imposible en _CRS"))?;
    if largo < minimo {
        return Err(Fallo::protocolo(format!("el rango de memoria {} mide {:#x} y hacen falta {:#x}", n, largo, minimo)));
    }
    Registros::de(aparato.memoria(*posicion)?, largo)
}

/// El largo del rango de memoria número `n`, si está.
pub fn largo_memoria(aparato: &dyn AparatoAcpi, n: usize) -> Option<usize> {
    let rangos = posiciones(aparato, |r| matches!(r, Recurso::Memoria { .. })).ok()?;
    match rangos.get(n) {
        Some((_, Recurso::Memoria { largo, .. })) => usize::try_from(*largo).ok(),
        _ => None,
    }
}

/// Los puertos del rango de E/S número `n`.
pub fn puertos(aparato: &dyn AparatoAcpi, n: usize) -> Result<alloc::boxed::Box<dyn PuertosEs>, Fallo> {
    let rangos = posiciones(aparato, |r| matches!(r, Recurso::Puertos { .. }))?;
    let Some((posicion, _)) = rangos.get(n) else {
        return Err(Fallo::protocolo(format!("{}: su _CRS no tiene el rango de puertos {}", aparato.ruta(), n)));
    };
    aparato.puertos(*posicion)
}

/// Su primera interrupción; `None` si `_CRS` no declara ninguna.
pub fn interrupcion(aparato: &dyn AparatoAcpi) -> Result<Option<Interrupcion>, Fallo> {
    let lineas = posiciones(aparato, |r| matches!(r, Recurso::Interrupcion { .. }))?;
    match lineas.first() {
        Some((posicion, _)) => Ok(Some(aparato.interrupcion(*posicion)?)),
        None => Ok(None),
    }
}

/// Un objeto entero; `None` si no está o no es un número.
pub fn entero(aparato: &dyn AparatoAcpi, nombre: &str) -> Option<u64> {
    if !aparato.tiene(nombre) {
        return None;
    }
    match aparato.evaluar(nombre, &[]) {
        Ok(Valor::Entero(v)) => Some(v),
        _ => None,
    }
}

/// `Package { a, b, c }` de enteros (`SSCN`, `FMCN`…).
pub fn tripleta(aparato: &dyn AparatoAcpi, nombre: &str) -> Option<[u32; 3]> {
    if !aparato.tiene(nombre) {
        return None;
    }
    let Ok(Valor::Paquete(p)) = aparato.evaluar(nombre, &[]) else { return None };
    let mut salida = [0u32; 3];
    for (destino, valor) in salida.iter_mut().zip(p.iter()) {
        let Valor::Entero(v) = valor else { return None };
        *destino = u32::try_from(*v).ok()?;
    }
    (p.len() >= 3).then_some(salida)
}

/// El `_HID` y los `_CID` que aparezcan en `tabla`, con su dato.
pub fn buscar_hid<T: Copy>(aparato: &dyn AparatoAcpi, tabla: &[(&str, T)]) -> Result<(alloc::string::String, T), Fallo> {
    let mut nombres = alloc::vec![aparato.hid()];
    nombres.extend(aparato.cid());
    for nombre in &nombres {
        if let Some((_, dato)) = tabla.iter().find(|(h, _)| *h == nombre.as_str()) {
            return Ok((nombre.clone(), *dato));
        }
    }
    Err(Fallo::nuevo(Causa::NoSoportado, format!("{}: ningún identificador de {:?} es de este módulo", aparato.ruta(), nombres)))
}
