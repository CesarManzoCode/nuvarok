//! Fedora: la imagen base de contenedor (OCI dentro de un `tar.xz`), con la
//! suma que firma la clave de cada versión.

use alloc::boxed::Box;
use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use cripto::{Resumen, sha256::Sha256};

use super::{Obra, abrir_tar, desempaquetar};
use crate::arbol::{Arbol, DeArchivo};
use crate::catalogo::Contenedor;
use crate::fuentes::{Archivador, Compresion, Flujo, R, descomprimir, tar, verificar_en_claro, llenar};
use crate::json::{self, Valor};
use crate::web::{Falta, ahora, hexa};

const MAX_IMAGEN: u64 = 2 * 1024 * 1024 * 1024;
const MAX_JSON: usize = 1024 * 1024;

/// La versión publicada más nueva de la que se tiene clave: nombre de la
/// imagen, su SHA-256 y su tamaño (0 si no se dice), y la carpeta.
fn elegir(r: &Contenedor, obra: &mut Obra<'_>) -> R<(String, String, u64, String)> {
    for (version, clave) in r.versiones {
        let carpeta = format!("{}/Container/x86_64/images/", version);
        let lista = match obra.web.traer(r.espejos, &carpeta, 1024 * 1024) {
            Ok(l) => l,
            // Todavía no ha salido.
            Err(Falta::NoEsta) => continue,
            Err(f) => return Err(f.texto("la lista de imágenes de Fedora")),
        };
        let lista = String::from_utf8_lossy(&lista);
        let comienzo = format!("Fedora-Container-{}-", version);
        let sumas = lista
            .match_indices(&comienzo)
            .filter_map(|(k, _)| lista[k..].split(['"', '<']).next())
            .find(|n| n.ends_with("-x86_64-CHECKSUM") && !n.contains('/'))
            .ok_or_else(|| format!("la carpeta de Fedora {} no trae su lista de sumas", version))?;
        let firmado = obra
            .web
            .traer(r.espejos, &format!("{}{}", carpeta, sumas), 256 * 1024)
            .map_err(|f| f.texto("la lista firmada de Fedora"))?;
        let texto = verificar_en_claro(core::slice::from_ref(clave), &firmado, ahora())
            .map_err(|t| format!("la firma de Fedora {} no vale: {}", version, t))?;
        let texto = String::from_utf8_lossy(&texto);
        let imagen = format!("Fedora-Container-Base-Generic-{}-", version);
        let (nombre, suma) = texto
            .lines()
            .filter_map(|l| l.strip_prefix("SHA256 (")?.split_once(") = "))
            .find(|(n, _)| {
                n.starts_with(&imagen)
                    && n.ends_with(".x86_64.oci.tar.xz")
                    && n.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b))
            })
            .ok_or_else(|| format!("la lista de Fedora {} no trae la imagen base", version))?;
        let marca = format!("# {}: ", nombre);
        let tamano = texto
            .lines()
            .find_map(|l| l.strip_prefix(marca.as_str())?.split(' ').next()?.parse().ok())
            .unwrap_or(0);
        return Ok((String::from(nombre), String::from(suma.trim()), tamano, carpeta));
    }
    Err(String::from("no se encontró ninguna versión de Fedora publicada"))
}

/// El SHA-256 de `sha256:…`, si es uno.
fn suma_de(digest: &str) -> Option<&str> {
    digest.strip_prefix("sha256:").filter(|s| es_suma(s))
}

fn es_suma(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Saca los blobs a la carpeta de descargas (cada uno tiene que sumar lo que
/// dice su nombre) y devuelve `index.json`.
fn abrir_imagen(obra: &mut Obra<'_>, imagen: &str) -> R<Vec<u8>> {
    let mut oci = abrir_tar(obra.archivos, imagen, Compresion::Xz)?;
    let mut indice = None;
    let mut trozo = vec![0u8; 128 * 1024];
    while let Some(e) = oci.siguiente()? {
        let ruta = e.ruta.strip_prefix("./").unwrap_or(&e.ruta);
        if ruta == "index.json" {
            let mut todo = Vec::new();
            loop {
                let n = oci.leer(&mut trozo)?;
                if n == 0 {
                    break;
                }
                if todo.len() + n > MAX_JSON {
                    return Err(String::from("index.json es demasiado grande"));
                }
                todo.extend_from_slice(&trozo[..n]);
            }
            indice = Some(todo);
        } else if let Some(nombre) = ruta.strip_prefix("blobs/sha256/").filter(|n| es_suma(n)) {
            let destino = format!("{}/{}", obra.descargas, nombre);
            let fallo = |x: archivos::ErrorServicio| format!("{}: {}", destino, x);
            let a = obra.archivos.crear(&destino, 0o600).map_err(fallo)?;
            let mut s = Sha256::nuevo();
            loop {
                obra.progreso.seguir()?;
                let n = llenar(&mut *oci, &mut trozo)?;
                if n == 0 {
                    break;
                }
                s.agregar(&trozo[..n]);
                if a.escribir(&trozo[..n]).map_err(fallo)? != n {
                    return Err(format!("{}: no cupo, ¿queda espacio?", destino));
                }
                obra.progreso.sumar(n as u64)?;
            }
            let mut r = [0u8; 32];
            s.terminar_en(&mut r);
            if hexa(&r) != nombre {
                return Err(format!("la imagen trae mal su parte {}", nombre));
            }
        }
    }
    indice.ok_or_else(|| String::from("la imagen de Fedora no trae index.json"))
}

fn leer_json(obra: &Obra<'_>, digest: &str) -> R<Valor> {
    let suma = suma_de(digest).ok_or_else(|| format!("la imagen nombra «{}», que no es un SHA-256", digest))?;
    let datos = obra
        .archivos
        .leer_todo(&format!("{}/{}", obra.descargas, suma))
        .map_err(|e| format!("la imagen no trae la parte {}: {}", suma, e))?;
    json::leer(&datos).ok_or_else(|| format!("la parte {} no es JSON", suma))
}

/// Las capas de la imagen para amd64, en orden: resumen y compresión.
fn capas(obra: &Obra<'_>, indice: &[u8]) -> R<Vec<(String, Option<Compresion>)>> {
    let mala = || String::from("la imagen de Fedora no tiene la forma de una imagen OCI");
    let indice = json::leer(indice).ok_or_else(mala)?;
    let manifiestos = indice.lista("manifests");
    let elegido = manifiestos
        .iter()
        .find(|m| m.campo("platform").and_then(|p| p.texto("architecture")) == Some("amd64"))
        .or_else(|| manifiestos.first())
        .ok_or_else(mala)?;
    let manifiesto = leer_json(obra, elegido.texto("digest").ok_or_else(mala)?)?;
    let mut lista = Vec::new();
    for c in manifiesto.lista("layers") {
        let tipo = c.texto("mediaType").ok_or_else(mala)?;
        let como = match tipo {
            t if t.ends_with("+gzip") || t.ends_with(".gzip") => Some(Compresion::Gzip),
            t if t.ends_with("+zstd") => Some(Compresion::Zstd),
            t if t.ends_with(".tar") => None,
            t => return Err(format!("la imagen trae una capa de un tipo desconocido: {}", t)),
        };
        let suma = c.texto("digest").and_then(suma_de).ok_or_else(mala)?;
        lista.push((String::from(suma), como));
    }
    if lista.is_empty() {
        return Err(mala());
    }
    Ok(lista)
}

/// Una capa sobre lo anterior, con sus borrados: `.wh.nombre` quita ese nombre
/// y `.wh..wh..opq` todo lo que las capas de abajo pusieron en la carpeta.
fn poner_capa(de: &mut (dyn Archivador + '_), arbol: &mut Arbol<'_>, obra: &mut Obra<'_>) -> R<()> {
    let mut propias: BTreeSet<String> = BTreeSet::new();
    desempaquetar(de, arbol, &mut obra.progreso, &mut |e, arbol| {
        let ruta = e.ruta.trim_start_matches("./").trim_end_matches('/');
        let (carpeta, nombre) = ruta.rsplit_once('/').unwrap_or(("", ruta));
        let en = |n: &str| if carpeta.is_empty() { String::from(n) } else { format!("{}/{}", carpeta, n) };
        if nombre == ".wh..wh..opq" {
            for hijo in arbol.hijos(carpeta) {
                let h = en(&hijo);
                let debajo = format!("{}/", h);
                if !propias.iter().any(|p| *p == h || p.starts_with(&debajo)) {
                    arbol.quitar(&h)?;
                }
            }
            return Ok(false);
        }
        if let Some(borrado) = nombre.strip_prefix(".wh.") {
            if !borrado.is_empty() && borrado != "." && borrado != ".." {
                arbol.quitar(&en(borrado))?;
            }
            return Ok(false);
        }
        propias.insert(String::from(ruta));
        Ok(true)
    })
}

pub fn traer(r: &Contenedor, obra: &mut Obra<'_>, arbol: &mut Arbol<'_>) -> R<Vec<String>> {
    obra.progreso.paso("Buscando la imagen de Fedora", 0)?;
    let (nombre, suma, tamano, carpeta) = elegir(r, obra)?;
    let destino = format!("{}/{}", obra.descargas, nombre);
    obra.progreso.paso(format!("Descargando {}", nombre), tamano)?;
    let ruta = format!("{}{}", carpeta, nombre);
    obra.web.bajar(obra.archivos, r.espejos, &ruta, &destino, MAX_IMAGEN, Some(&suma), &mut obra.progreso)?;

    obra.progreso.paso("Abriendo la imagen (bytes)", 0)?;
    let indice = abrir_imagen(obra, &destino)?;
    obra.progreso.paso("Desempaquetando Fedora (bytes)", 0)?;
    for (suma, como) in capas(obra, &indice)? {
        let blob = format!("{}/{}", obra.descargas, suma);
        let flujo: Box<dyn Flujo + '_> = Box::new(DeArchivo::abrir(obra.archivos, &blob)?);
        let flujo = match como {
            Some(c) => descomprimir(c, flujo)?,
            None => flujo,
        };
        let mut capa = tar(flujo)?;
        poner_capa(&mut *capa, arbol, obra)?;
    }
    // La imagen ya trae su base de paquetes; solo le falta el sudo.
    Ok(Vec::from([String::from("test -x /usr/bin/sudo || /usr/bin/dnf -y install sudo")]))
}
