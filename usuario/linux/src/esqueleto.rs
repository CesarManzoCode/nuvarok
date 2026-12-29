//! Los archivos iniciales de la persona: lo que la distribución guarda en
//! `/etc/skel` para cada usuario que crea (E-446). Se copia a su carpeta una sola
//! vez por distribución y sin pisar nada; lo que ella borre después no vuelve.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use archivos::Cliente;
use archivos::protocolo::EntradaDir;
use comun::archivos::{Cambios, ErrorArchivos, TipoNodo};

use crate::contexto::contexto;
use crate::mundo::{Mundo, Turnos};

/// Dentro de la carpeta personal: un archivo vacío por distribución ya copiada.
const MARCAS: [&str; 4] = [".local", ".local/state", ".local/state/nuvarok", ".local/state/nuvarok/esqueleto"];
/// Carpetas dentro de carpetas, como mucho.
const HONDO: usize = 32;

/// Uno a la vez: el segundo espera a que la carpeta esté completa.
static COPIANDO: Turnos = Turnos::nuevos();

/// Copia lo que falte, con la conexión de la persona. Devuelve los fallos, uno
/// por renglón; con alguno se vuelve a intentar la vez siguiente.
pub fn copiar(mundo: &Mundo) -> Vec<String> {
    let persona = &contexto().persona;
    let archivos = &*contexto().archivos;
    if persona.inicio.is_empty() || persona.inicio == "/" {
        return Vec::new();
    }
    let marca = format!("{}/{}/{}", persona.inicio, MARCAS[MARCAS.len() - 1], mundo.nombre);
    if archivos.atributos_sin_seguir(&marca).is_ok() {
        return Vec::new();
    }
    let _turno = COPIANDO.tomar();
    if archivos.atributos_sin_seguir(&marca).is_ok() {
        return Vec::new();
    }
    let mut fallos = Vec::new();
    if let Some((fin, _)) = crate::aplicaciones::resolver(&mundo.raiz, "/etc/skel") {
        carpeta(archivos, &format!("{}{}", mundo.raiz, fin), &persona.inicio, HONDO, &mut fallos);
    }
    if fallos.is_empty()
        && let Err(t) = marcar(archivos, &persona.inicio, &marca)
    {
        fallos.push(t);
    }
    fallos
}

fn marcar(archivos: &Cliente, inicio: &str, marca: &str) -> Result<(), String> {
    for c in MARCAS {
        let ruta = format!("{}/{}", inicio, c);
        match archivos.crear_directorio(&ruta, 0o700) {
            Err(e) if !e.es(ErrorArchivos::YaExiste) => return Err(format!("no se pudo crear {}: {}", ruta, e)),
            _ => {}
        }
    }
    archivos.crear(marca, 0o600).map(drop).map_err(|e| format!("no se pudo crear {}: {}", marca, e))
}

fn carpeta(archivos: &Cliente, de: &str, a: &str, hondo: usize, fallos: &mut Vec<String>) {
    let entradas = match archivos.directorio(de) {
        Ok(l) => l,
        Err(e) => return fallos.push(format!("no se pudo leer {}: {}", de, e)),
    };
    for e in &entradas {
        // Un nombre que no es texto no se puede pedir por esta vía.
        let Ok(nombre) = core::str::from_utf8(&e.nombre) else {
            fallos.push(format!("no se copió {}/{}: su nombre no es UTF-8", de, e.nombre_texto()));
            continue;
        };
        let (de, a) = (format!("{}/{}", de, nombre), format!("{}/{}", a, nombre));
        if let Err(t) = una(archivos, e, &de, &a, hondo, fallos) {
            fallos.push(format!("no se pudo copiar {} a {}: {}", de, a, t));
        }
    }
}

fn una(archivos: &Cliente, e: &EntradaDir, de: &str, a: &str, hondo: usize, fallos: &mut Vec<String>) -> Result<(), String> {
    let texto = |e: archivos::protocolo::ErrorServicio| format!("{}", e);
    match e.tipo {
        TipoNodo::Directorio => {
            if hondo == 0 {
                return Err(format!("hay más de {} carpetas una dentro de otra", HONDO));
            }
            let atributos = archivos.atributos(de).map_err(texto)?;
            let nueva = match archivos.crear_directorio(a, 0o700) {
                Ok(()) => true,
                Err(e) if e.es(ErrorArchivos::YaExiste) => false,
                Err(e) => return Err(texto(e)),
            };
            // Lo que la persona tenga con ese nombre, si no es carpeta, se queda.
            if !nueva && !archivos.atributos(a).is_ok_and(|x| x.tipo == TipoNodo::Directorio) {
                return Ok(());
            }
            carpeta(archivos, de, a, hondo - 1, fallos);
            if nueva {
                // Al final: con los permisos del original quizá no se podría escribir dentro.
                let cambios = Cambios { permisos: Some(atributos.permisos), ..Cambios::NINGUNO };
                archivos.cambiar(a, &cambios, false).map_err(texto)?;
            }
            Ok(())
        }
        TipoNodo::EnlaceSimbolico => {
            let destino = archivos.leer_enlace(de).map_err(texto)?;
            let destino = core::str::from_utf8(&destino).map_err(|_| String::from("su destino no es UTF-8"))?;
            match archivos.crear_simbolico(a, destino) {
                Err(e) if !e.es(ErrorArchivos::YaExiste) => Err(texto(e)),
                _ => Ok(()),
            }
        }
        TipoNodo::Archivo => {
            // Antes de crear nada: uno que no se puede leer no deja otro vacío.
            let atributos = archivos.atributos(de).map_err(texto)?;
            let datos = archivos.leer_todo(de).map_err(texto)?;
            let nuevo = match archivos.crear_nuevo(a, 0o600) {
                Ok(n) => n,
                Err(e) if e.es(ErrorArchivos::YaExiste) => return Ok(()),
                Err(e) => return Err(texto(e)),
            };
            let hecho = nuevo.escribir(&datos).map_err(texto).and_then(|n| {
                if n != datos.len() {
                    return Err(format!("solo se escribieron {} de {} bytes", n, datos.len()));
                }
                let cambios =
                    Cambios { permisos: Some(atributos.permisos), modificacion: Some(atributos.modificacion), ..Cambios::NINGUNO };
                archivos.cambiar(a, &cambios, false).map(drop).map_err(texto)
            });
            drop(nuevo);
            if hecho.is_err() {
                // A medias no sirve, y se tomaría por uno de la persona.
                let _ = archivos.borrar(a);
            }
            hecho
        }
        _ => Err(String::from("no es un archivo, una carpeta ni un enlace")),
    }
}
