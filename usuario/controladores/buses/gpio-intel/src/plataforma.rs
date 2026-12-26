//! `INTC105F` (Lunar Lake, Panther Lake y siguientes): el firmware describe su
//! comunidad en `_DSD`. Los desplazamientos de los registros son propiedades del
//! aparato; cada grupo de pads es un nodo de datos hijo, en orden, con su
//! nombre y cuántos tiene.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::acpi::uuid;
use comun_buses::Estado;
use controlador::buses::acpi::{AparatoAcpi, Valor};
use controlador::{Causa, Con, Fallo};

use crate::pch::{Comunidad, Grupo, Pch};

/// Nodos de datos hijos (extensión jerárquica de `_DSD`).
const JERARQUIA: Option<[u8; 16]> = uuid("dbb8e3e6-5886-4ba6-8795-1319f52a966b");
/// Propiedades de un nodo.
const PROPIEDADES: Option<[u8; 16]> = uuid("daffd814-6eba-4d8c-8a91-bc9bbf4aa301");

fn mal(que: &str) -> Fallo {
    Fallo::nuevo(Causa::Protocolo, format!("GPIO INTC105F: {}", que))
}

/// La lista que sigue a `cual` en un paquete con forma de `_DSD`.
fn seccion(dsd: &Valor, cual: Option<[u8; 16]>) -> Option<&[Valor]> {
    let Valor::Paquete(partes) = dsd else { return None };
    partes.chunks_exact(2).find_map(|par| match par {
        [Valor::Bytes(id), Valor::Paquete(lista)] if cual.is_some_and(|c| id[..] == c[..]) => Some(lista.as_slice()),
        _ => None,
    })
}

fn propiedad<'a>(lista: &'a [Valor], nombre: &str) -> Option<&'a Valor> {
    lista.iter().find_map(|v| match v {
        Valor::Paquete(par) => match par.as_slice() {
            [Valor::Texto(clave), valor] if clave == nombre => Some(valor),
            _ => None,
        },
        _ => None,
    })
}

/// Un desplazamiento de registros, propiedad del aparato.
fn desplazamiento(acpi: &dyn AparatoAcpi, nombre: &str) -> Result<u16, Fallo> {
    match acpi.propiedad(nombre).con(nombre)? {
        Some(Valor::Entero(v)) => u16::try_from(v).map_err(|_| mal("un desplazamiento no cabe")),
        _ => Err(mal(&format!("falta la propiedad {}", nombre))),
    }
}

/// Los grupos, en el orden en que los nombra el `_DSD`.
fn grupos(acpi: &dyn AparatoAcpi, estado: &Estado) -> Result<(Vec<Grupo>, u16), Fallo> {
    let dsd = acpi.evaluar("_DSD", &[]).con("_DSD")?;
    let hijos = seccion(&dsd, JERARQUIA).ok_or_else(|| mal("su _DSD no tiene nodos hijos"))?;
    let mut grupos = Vec::new();
    let (mut base, mut propietario) = (0u16, 0u16);
    for hijo in hijos {
        let Valor::Paquete(par) = hijo else { return Err(mal("un hijo del _DSD no es un par")) };
        let Some(destino) = par.get(1) else { return Err(mal("un hijo del _DSD no es un par")) };
        // El nodo viene nombrado (se evalúa) o puesto en el mismo paquete.
        let evaluado;
        let nodo = match destino {
            Valor::Texto(ruta) | Valor::Referencia(ruta) => {
                evaluado = acpi.evaluar(ruta, &[]).con(ruta.as_str())?;
                &evaluado
            }
            otro => otro,
        };
        let lista = seccion(nodo, PROPIEDADES).ok_or_else(|| mal("un nodo hijo sin propiedades"))?;
        let Some(Valor::Entero(pads)) = propiedad(lista, "intc-gpio-pad-count") else {
            return Err(mal("un grupo sin intc-gpio-pad-count"));
        };
        if !(1..=32).contains(pads) {
            return Err(mal(&format!("un grupo dice tener {} pads", pads)));
        }
        let nombre = match propiedad(lista, "intc-gpio-group-name") {
            Some(Valor::Texto(t)) => t.clone(),
            _ => String::from("sin nombre"),
        };
        let pads = *pads as u16;
        let numero = u8::try_from(grupos.len()).map_err(|_| mal("demasiados grupos"))?;
        let primero = i16::try_from(base).map_err(|_| mal("demasiados pads"))?;
        let dueno = u8::try_from(propietario).map_err(|_| mal("demasiados pads"))?;
        estado.anotar(format!("grupo {}: {} pads desde la línea {}", nombre, pads, base));
        grupos.push(Grupo::de(numero, base, pads as u8, primero, dueno));
        base = base.saturating_add(pads);
        propietario = propietario.saturating_add(pads.div_ceil(8));
    }
    if grupos.is_empty() {
        return Err(mal("ningún grupo de pads"));
    }
    Ok((grupos, base))
}

pub fn iniciar(acpi: &dyn AparatoAcpi, estado: &Estado) -> Result<Pch, Fallo> {
    let (grupos, cuantos) = grupos(acpi, estado)?;
    let comunidad = Comunidad {
        barra: 0,
        padown: desplazamiento(acpi, "intc-gpio-pad-ownership-offset")?,
        bloqueo: desplazamiento(acpi, "intc-gpio-pad-configuration-lock-offset")?,
        hostown: desplazamiento(acpi, "intc-gpio-host-software-pad-ownership-offset")?,
        estado: desplazamiento(acpi, "intc-gpio-gpi-interrupt-status-offset")?,
        habilitar: desplazamiento(acpi, "intc-gpio-gpi-interrupt-enable-offset")?,
        primero: 0,
        cuantos,
        // Viven lo que el módulo.
        grupos: Box::leak(grupos.into_boxed_slice()),
    };
    Pch::montar(acpi, estado, "INTC105F", Box::leak(Box::new([comunidad])))
}
