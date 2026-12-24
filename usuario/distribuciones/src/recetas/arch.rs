//! Arch Linux: la imagen de arranque firmada por quien hace las imágenes.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::{Obra, abrir_tar, desempaquetar};
use crate::arbol::{Arbol, DeArchivo};
use crate::catalogo::Arranque;
use crate::fuentes::{Compresion, R, verificar_firma};
use crate::web::{Falta, ahora};

const MAX_IMAGEN: u64 = 2 * 1024 * 1024 * 1024;
/// Todo lo de la imagen cuelga de aquí.
const DENTRO: &str = "root.x86_64/";
const LISTA_DE_ESPEJOS: &str = "etc/pacman.d/mirrorlist";

pub fn traer(r: &Arranque, obra: &mut Obra<'_>, arbol: &mut Arbol<'_>) -> R<Vec<String>> {
    obra.progreso.paso("Buscando la imagen de Arch Linux", 0)?;
    let sumas = obra.web.traer(r.espejos, "sha256sums.txt", 64 * 1024).map_err(|f| f.texto("la lista de imágenes"))?;
    let sumas = String::from_utf8_lossy(&sumas);
    // La que lleva fecha, para que la imagen y su firma sean de la misma.
    let (suma, nombre) = sumas
        .lines()
        .filter_map(|l| l.split_once("  "))
        .find(|(_, n)| {
            n.starts_with("archlinux-bootstrap-2")
                && n.ends_with("-x86_64.tar.zst")
                && n.bytes().all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b))
        })
        .ok_or_else(|| String::from("la lista de imágenes de Arch no trae la de arranque"))?;

    let firma = obra.web.traer(r.espejos, &format!("{}.sig", nombre), 64 * 1024).map_err(|f| f.texto("la firma de la imagen"))?;
    let destino = format!("{}/{}", obra.descargas, nombre);
    obra.progreso.paso(format!("Descargando {}", nombre), 0)?;
    obra.web.bajar(obra.archivos, r.espejos, nombre, &destino, MAX_IMAGEN, Some(suma), &mut obra.progreso)?;

    obra.progreso.paso("Comprobando la firma de Arch Linux", 0)?;
    if let Err(t) = verificar_firma(r.claves, &mut DeArchivo::abrir(obra.archivos, &destino)?, &firma, ahora()) {
        return Err(Falta::Fallo(t).texto("una imagen con firma válida"));
    }

    obra.progreso.paso("Desempaquetando Arch Linux (bytes)", 0)?;
    let mut tar = abrir_tar(obra.archivos, &destino, Compresion::Zstd)?;
    desempaquetar(&mut *tar, arbol, &mut obra.progreso, &mut |e, _| {
        // Fuera de la raíz solo van la lista de paquetes y la versión.
        let Some(ruta) = e.ruta.strip_prefix(DENTRO) else { return Ok(false) };
        e.ruta = String::from(ruta);
        if let Some(d) = e.enlace.strip_prefix(DENTRO) {
            e.enlace = String::from(d);
        }
        Ok(true)
    })?;

    let mut espejos = String::from("# Puestos por Nuvarok al instalar.\n");
    for s in r.repositorios {
        espejos.push_str(&format!("Server = {}\n", s));
    }
    espejos.push('\n');
    let mut datos = espejos.into_bytes();
    if arbol.existe(LISTA_DE_ESPEJOS) {
        datos.extend(arbol.leer(LISTA_DE_ESPEJOS)?);
    }
    arbol.escribir(LISTA_DE_ESPEJOS, &datos, 0o644)?;

    Ok(Vec::from([
        String::from("/usr/bin/pacman-key --init"),
        String::from("/usr/bin/pacman-key --populate archlinux"),
        // La imagen no lo trae, y la terminal de la persona lo necesita.
        String::from("/usr/bin/pacman -Syu --noconfirm --needed sudo"),
    ]))
}
