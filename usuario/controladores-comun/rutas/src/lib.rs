//! Los nodos de un sistema de archivos que en realidad trabaja con rutas (una
//! carpeta compartida de VirtualBox o de VMware): cada número de nodo es una
//! ruta dentro de la carpeta, y lo conserva aunque se mueva.
//! Declaración: `docs/declaraciones/comun-rutas.md`.

#![no_std]

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use comun::archivos::{ErrorArchivos, Nodo};

pub const RAIZ: Nodo = 1;
/// Lo que mide como mucho una ruta dentro de la carpeta.
pub const MAX_RUTA: usize = 4096;

/// Las rutas van sin `/` al principio ni al final; la raíz es la vacía.
pub struct Rutas {
    rutas: BTreeMap<Nodo, String>,
    nodos: BTreeMap<String, Nodo>,
    siguiente: Nodo,
}

/// La ruta del directorio que contiene a `ruta`.
pub fn padre_de(ruta: &str) -> &str {
    ruta.rsplit_once('/').map_or("", |p| p.0)
}

/// La ruta de `nombre` dentro de `directorio`.
pub fn unir(directorio: &str, nombre: &str) -> String {
    if directorio.is_empty() { String::from(nombre) } else { format!("{}/{}", directorio, nombre) }
}

impl Default for Rutas {
    fn default() -> Rutas {
        Rutas::nuevo()
    }
}

impl Rutas {
    pub fn nuevo() -> Rutas {
        Rutas {
            rutas: BTreeMap::from([(RAIZ, String::new())]),
            nodos: BTreeMap::from([(String::new(), RAIZ)]),
            siguiente: RAIZ + 1,
        }
    }

    pub fn ruta(&self, nodo: Nodo) -> Result<String, ErrorArchivos> {
        self.rutas.get(&nodo).cloned().ok_or(ErrorArchivos::NodoInvalido)
    }

    /// La ruta de `nombre` dentro del nodo `directorio`, comprobada: UTF-8, una
    /// sola componente y ninguno de los caracteres `prohibidos` del anfitrión.
    pub fn hijo(&self, directorio: Nodo, nombre: &[u8], prohibidos: &[char]) -> Result<String, ErrorArchivos> {
        let nombre = core::str::from_utf8(nombre).map_err(|_| ErrorArchivos::NombreInvalido)?;
        if nombre.is_empty()
            || nombre == "."
            || nombre == ".."
            || nombre.contains(['/', '\0'])
            || nombre.contains(prohibidos)
        {
            return Err(ErrorArchivos::NombreInvalido);
        }
        let r = unir(&self.ruta(directorio)?, nombre);
        if r.len() > MAX_RUTA {
            return Err(ErrorArchivos::NombreLargo);
        }
        Ok(r)
    }

    /// El nodo de `ruta`, dándole uno si no lo tenía.
    pub fn anotar(&mut self, ruta: &str) -> Nodo {
        if let Some(&n) = self.nodos.get(ruta) {
            return n;
        }
        let n = self.siguiente;
        self.siguiente += 1;
        self.nodos.insert(String::from(ruta), n);
        self.rutas.insert(n, String::from(ruta));
        n
    }

    /// `ruta` ya no existe; devuelve el nodo que tenía o el que le tocaría.
    pub fn quitar(&mut self, ruta: &str) -> Nodo {
        let n = self.anotar(ruta);
        self.nodos.remove(ruta);
        self.rutas.remove(&n);
        n
    }

    /// Lo que estaba en `de` (y lo que cuelga de ello) está ahora en `a`.
    pub fn mover(&mut self, de: &str, a: &str) {
        let debajo = format!("{}/", de);
        let movidos: Vec<(String, Nodo)> = self
            .nodos
            .iter()
            .filter(|(r, _)| *r == de || r.starts_with(&debajo))
            .map(|(r, &n)| (r.clone(), n))
            .collect();
        for (vieja, n) in movidos {
            let nueva = format!("{}{}", a, vieja.get(de.len()..).unwrap_or_default());
            self.nodos.remove(&vieja);
            self.nodos.insert(nueva.clone(), n);
            self.rutas.insert(n, nueva);
        }
    }

    pub fn olvidar(&mut self, nodo: Nodo) {
        if nodo != RAIZ
            && let Some(r) = self.rutas.remove(&nodo)
        {
            self.nodos.remove(&r);
        }
    }
}
