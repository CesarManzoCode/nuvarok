//! El árbol de una distribución que se arma en una carpeta nueva.
//!
//! Todo lo que hay dentro lo creó este módulo, así que sabe qué es cada
//! nombre: los enlaces se resuelven aquí, dentro de la raíz nueva, y nunca se
//! le da a `archivos` una ruta que pase por uno (un enlace absoluto de la
//! distribución apuntaría a lo de Nuvarok).

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use archivos::Cliente;
use archivos::codec::{Escritor, Lector};
use archivos::protocolo::{Peticion, Respuesta, cambiar, escribir_cambios, operacion};
use biblioteca::interfaz::MAX_BYTES_MENSAJE;
use biblioteca::tiempo::{Duracion, plazo_en};
use comun::archivos::{Cambios, ErrorArchivos, Permisos, Tiempo, TipoNodo};

use crate::fuentes::{Archivador, Entrada, Flujo, Tipo, poner_atributo};

const MAX_ENLACES: u32 = 40;
/// Lo más que se lee de vuelta de un archivo del árbol.
const MAX_LEIDO: u64 = 64 * 1024 * 1024;

pub type R<T> = Result<T, String>;

enum Nodo {
    Directorio,
    Enlace(String),
    Otro,
}

/// Dueño, grupo, permisos y hora de una carpeta, que se ponen al final.
struct Meta {
    uid: u32,
    gid: u32,
    modo: u16,
    modificado: (i64, u32),
}

pub struct Arbol<'a> {
    archivos: &'a Cliente,
    raiz: String,
    nodos: BTreeMap<String, Nodo>,
    carpetas: BTreeMap<String, Meta>,
    /// Aparatos y tuberías no puestos (`/dev` lo pone la personalidad).
    pub especiales: u32,
    /// Atributos extendidos que no se pudieron poner, y por qué el último.
    pub sin_atributo: (u32, String),
}

/// `a/b` a partir de la carpeta `a` (vacía = la raíz).
fn unir(carpeta: &str, nombre: &str) -> String {
    if carpeta.is_empty() { String::from(nombre) } else { format!("{}/{}", carpeta, nombre) }
}

fn padre(ruta: &str) -> (&str, &str) {
    ruta.rsplit_once('/').unwrap_or(("", ruta))
}

impl<'a> Arbol<'a> {
    /// Crea la raíz, que no puede existir.
    pub fn crear(archivos: &'a Cliente, raiz: String) -> R<Arbol<'a>> {
        archivos.crear_directorio(&raiz, 0o755).map_err(|e| format!("crear {}: {}", raiz, e))?;
        // La raíz también se viste al final, como de root y para todos.
        let raiz_meta = Meta { uid: 0, gid: 0, modo: 0o755, modificado: (biblioteca::tiempo::pared() / 1_000_000_000, 0) };
        let carpetas = BTreeMap::from([(String::new(), raiz_meta)]);
        Ok(Arbol { archivos, raiz, nodos: BTreeMap::new(), carpetas, especiales: 0, sin_atributo: (0, String::new()) })
    }

    pub fn raiz(&self) -> &str {
        &self.raiz
    }

    fn absoluta(&self, ruta: &str) -> String {
        if ruta.is_empty() { self.raiz.clone() } else { unir(&self.raiz, ruta) }
    }

    fn fallo(&self, que: &str, ruta: &str, e: impl core::fmt::Display) -> String {
        format!("{} {}: {}", que, self.absoluta(ruta), e)
    }

    /// Las carpetas de `ruta` sin enlaces ni `..` que salga de la raíz. El
    /// último componente se sigue solo con `seguir`; con `crear` se hacen las
    /// carpetas que falten.
    fn resolver(&mut self, ruta: &str, seguir: bool, crear: bool) -> R<String> {
        let mut pendientes: Vec<String> = ruta.split('/').rev().map(String::from).collect();
        let mut hecho = String::new();
        let mut saltos = 0;
        while let Some(parte) = pendientes.pop() {
            match parte.as_str() {
                "" | "." => continue,
                ".." => {
                    let arriba = padre(&hecho).0.len();
                    hecho.truncate(arriba);
                    continue;
                }
                _ => {}
            }
            if parte.contains('\0') {
                return Err(String::from("un nombre lleva un byte nulo"));
            }
            let este = unir(&hecho, &parte);
            let ultimo = pendientes.iter().all(|p| p.is_empty() || p == ".");
            match self.nodos.get(&este) {
                Some(Nodo::Enlace(destino)) if seguir || !ultimo => {
                    saltos += 1;
                    if saltos > MAX_ENLACES {
                        return Err(format!("demasiados enlaces en «{}»", ruta));
                    }
                    if destino.starts_with('/') {
                        hecho.clear();
                    }
                    pendientes.extend(destino.split('/').rev().map(String::from));
                    continue;
                }
                Some(Nodo::Otro) if !ultimo => return Err(format!("«{}» pasa por un archivo", ruta)),
                None if !ultimo => {
                    if !crear {
                        return Err(format!("no existe «{}»", este));
                    }
                    self.archivos.crear_directorio(&self.absoluta(&este), 0o755).map_err(|e| self.fallo("crear", &este, e))?;
                    self.nodos.insert(este.clone(), Nodo::Directorio);
                }
                _ => {}
            }
            hecho = este;
        }
        Ok(hecho)
    }

    /// Si hay algo en `ruta`, siguiendo enlaces.
    pub fn existe(&mut self, ruta: &str) -> bool {
        self.resolver(ruta, true, false).is_ok_and(|r| r.is_empty() || self.nodos.contains_key(&r))
    }

    /// Los nombres que hay dentro de la carpeta `ruta`.
    pub fn hijos(&mut self, ruta: &str) -> Vec<String> {
        let Ok(r) = self.resolver(ruta, true, false) else { return Vec::new() };
        let prefijo = if r.is_empty() { r } else { r + "/" };
        self.nodos
            .range(prefijo.clone()..)
            .take_while(|(k, _)| k.starts_with(&prefijo))
            .filter(|(k, _)| !k[prefijo.len()..].contains('/'))
            .map(|(k, _)| String::from(&k[prefijo.len()..]))
            .collect()
    }

    /// Quita lo que haya en `ruta` (ya resuelta), con todo lo de dentro.
    fn quitar_resuelta(&mut self, ruta: &str) -> R<()> {
        let Some(nodo) = self.nodos.get(ruta) else { return Ok(()) };
        if matches!(nodo, Nodo::Directorio) {
            borrar_todo(self.archivos, &self.absoluta(ruta), &mut || Ok(()))?;
            let dentro = format!("{}/", ruta);
            let claves: Vec<String> =
                self.nodos.range(dentro.clone()..).take_while(|(k, _)| k.starts_with(&dentro)).map(|(k, _)| k.clone()).collect();
            for k in claves {
                self.nodos.remove(&k);
                self.carpetas.remove(&k);
            }
        } else {
            self.archivos.borrar(&self.absoluta(ruta)).map_err(|e| self.fallo("borrar", ruta, e))?;
        }
        self.nodos.remove(ruta);
        self.carpetas.remove(ruta);
        Ok(())
    }

    pub fn quitar(&mut self, ruta: &str) -> R<()> {
        match self.resolver(ruta, false, false) {
            Ok(r) if !r.is_empty() => self.quitar_resuelta(&r),
            _ => Ok(()),
        }
    }

    /// Los cambios sobre el nombre mismo, aunque sea un enlace (la biblioteca
    /// de `archivos` solo cambia siguiéndolo).
    fn cambiar_nombre_mismo(&self, ruta: &str, cambios: &Cambios) -> R<()> {
        let absoluta = self.absoluta(ruta);
        let mut cuerpo = Escritor::nuevo();
        cuerpo.trozo(absoluta.as_bytes());
        escribir_cambios(&mut cuerpo, cambios);
        let mut e = Escritor::nuevo();
        Peticion { operacion: operacion::CAMBIAR_RUTA, opciones: cambiar::NO_SEGUIR, ..Peticion::default() }.escribir(&mut e);
        e.crudo(&cuerpo.en_bytes());
        let fallo = |que: &dyn core::fmt::Debug| format!("cambiar {}: {:?}", absoluta, que);
        let m = self
            .archivos
            .canal()
            .llamar_con_capacidad(&e.en_bytes(), &[], MAX_BYTES_MENSAJE, 4, plazo_en(Duracion::desde_s(30)))
            .map_err(|x| fallo(&x))?;
        let r = Respuesta::leer(&mut Lector::nuevo(&m.datos)).map_err(|x| fallo(&x))?;
        if r.estado != 0 || r.error != 0 {
            return Err(fallo(&(r.estado, r.error)));
        }
        Ok(())
    }

    /// Dueño antes que permisos y atributos: cambiar el dueño quita setuid y
    /// las capacidades.
    fn vestir(&mut self, ruta: &str, e: &Entrada) -> R<()> {
        let cuando = Tiempo::nuevo(e.modificado.0, e.modificado.1.min(999_999_999));
        let enlace = e.tipo == Tipo::Simbolico;
        let dueno = Cambios { dueno: Some(e.uid), grupo: Some(e.gid), ..Cambios::NINGUNO };
        self.cambiar_nombre_mismo(ruta, &dueno)?;
        let resto = Cambios {
            permisos: (!enlace).then_some(Permisos(e.modo & 0o7777)),
            modificacion: Some(cuando),
            ..Cambios::NINGUNO
        };
        self.cambiar_nombre_mismo(ruta, &resto)?;
        for (nombre, valor) in &e.atributos {
            if let Err(t) = poner_atributo(self.archivos, &self.absoluta(ruta), nombre, valor) {
                self.sin_atributo = (self.sin_atributo.0.saturating_add(1), t);
            }
        }
        Ok(())
    }

    /// Pone una entrada de un archivador; sus datos salen de `datos`.
    pub fn poner(&mut self, e: &Entrada, datos: &mut dyn Archivador, avance: &mut dyn FnMut(u64) -> R<()>) -> R<()> {
        let ruta = self.resolver(&e.ruta, false, true)?;
        if ruta.is_empty() {
            return Ok(());
        }
        match e.tipo {
            Tipo::Directorio => {
                if matches!(self.nodos.get(&ruta), Some(Nodo::Enlace(_))) {
                    // `/lib` ya es un enlace a `usr/lib`: la carpeta es esa.
                    let real = self.resolver(&ruta, true, true)?;
                    if matches!(self.nodos.get(&real), Some(Nodo::Directorio)) {
                        return Ok(());
                    }
                }
                if !matches!(self.nodos.get(&ruta), Some(Nodo::Directorio)) {
                    self.quitar_resuelta(&ruta)?;
                    self.archivos.crear_directorio(&self.absoluta(&ruta), 0o755).map_err(|x| self.fallo("crear", &ruta, x))?;
                    self.nodos.insert(ruta.clone(), Nodo::Directorio);
                }
                for (nombre, valor) in &e.atributos {
                    if let Err(t) = poner_atributo(self.archivos, &self.absoluta(&ruta), nombre, valor) {
                        self.sin_atributo = (self.sin_atributo.0.saturating_add(1), t);
                    }
                }
                self.carpetas.insert(ruta, Meta { uid: e.uid, gid: e.gid, modo: e.modo, modificado: e.modificado });
            }
            Tipo::Archivo => {
                self.quitar_resuelta(&ruta)?;
                let absoluta = self.absoluta(&ruta);
                let a = self.archivos.crear_nuevo(&absoluta, 0o600).map_err(|x| self.fallo("crear", &ruta, x))?;
                self.nodos.insert(ruta.clone(), Nodo::Otro);
                let mut trozo = vec![0u8; 256 * 1024];
                let mut escrito = 0u64;
                loop {
                    let n = datos.leer(&mut trozo)?;
                    if n == 0 {
                        break;
                    }
                    let parte = trozo.get(..n).ok_or("el lector dio más de lo pedido")?;
                    if a.escribir(parte).map_err(|x| self.fallo("escribir", &ruta, x))? != n {
                        return Err(self.fallo("escribir", &ruta, "no cupo entero: ¿queda espacio?"));
                    }
                    escrito = escrito.saturating_add(n as u64);
                    avance(n as u64)?;
                }
                drop(a);
                if escrito != e.tamano {
                    return Err(self.fallo("desempaquetar", &ruta, "llegó cortado"));
                }
                self.vestir(&ruta, e)?;
            }
            Tipo::Simbolico => {
                // Sobre una carpeta con cosas no se pone un enlace (como dpkg).
                if matches!(self.nodos.get(&ruta), Some(Nodo::Directorio)) && !self.hijos(&ruta).is_empty() {
                    return Ok(());
                }
                self.quitar_resuelta(&ruta)?;
                self.archivos.crear_simbolico(&self.absoluta(&ruta), &e.enlace).map_err(|x| self.fallo("enlazar", &ruta, x))?;
                self.nodos.insert(ruta.clone(), Nodo::Enlace(e.enlace.clone()));
                self.vestir(&ruta, e)?;
            }
            Tipo::Duro => {
                let destino = self.resolver(&e.enlace, false, false)?;
                if destino == ruta {
                    return Ok(());
                }
                let nodo = match self.nodos.get(&destino) {
                    Some(Nodo::Otro) => Nodo::Otro,
                    Some(Nodo::Enlace(a)) => Nodo::Enlace(a.clone()),
                    _ => return Err(self.fallo("enlazar", &ruta, "el enlace duro no apunta a un archivo anterior")),
                };
                self.quitar_resuelta(&ruta)?;
                self.archivos
                    .enlazar(&self.absoluta(&destino), &self.absoluta(&ruta))
                    .map_err(|x| self.fallo("enlazar", &ruta, x))?;
                self.nodos.insert(ruta, nodo);
            }
            Tipo::Especial => self.especiales = self.especiales.saturating_add(1),
        }
        Ok(())
    }

    /// Un archivo que escribe el propio servicio (reemplaza lo que haya, también
    /// un enlace).
    pub fn escribir(&mut self, ruta: &str, datos: &[u8], modo: u16) -> R<()> {
        let r = self.resolver(ruta, false, true)?;
        self.quitar_resuelta(&r)?;
        let absoluta = self.absoluta(&r);
        self.archivos.escribir_archivo(&absoluta, datos, u32::from(modo)).map_err(|x| self.fallo("escribir", &r, x))?;
        self.nodos.insert(r.clone(), Nodo::Otro);
        let cambios = Cambios { dueno: Some(0), grupo: Some(0), ..Cambios::NINGUNO };
        self.cambiar_nombre_mismo(&r, &cambios)?;
        self.cambiar_nombre_mismo(&r, &Cambios { permisos: Some(Permisos(modo)), ..Cambios::NINGUNO })
    }

    pub fn leer(&mut self, ruta: &str) -> R<Vec<u8>> {
        let r = self.resolver(ruta, true, false)?;
        let absoluta = self.absoluta(&r);
        let a = self.archivos.abrir_lectura(&absoluta).map_err(|x| self.fallo("abrir", &r, x))?;
        if a.atributos.tamano > MAX_LEIDO {
            return Err(self.fallo("leer", &r, "es demasiado grande"));
        }
        a.leer_todo().map_err(|x| self.fallo("leer", &r, x))
    }

    pub fn carpeta(&mut self, ruta: &str) -> R<()> {
        let r = self.resolver(ruta, true, true)?;
        if r.is_empty() || self.nodos.contains_key(&r) {
            return Ok(());
        }
        self.archivos.crear_directorio(&self.absoluta(&r), 0o755).map_err(|x| self.fallo("crear", &r, x))?;
        self.nodos.insert(r, Nodo::Directorio);
        Ok(())
    }

    /// Un enlace propio; lo que ya haya se queda.
    pub fn enlace_si_falta(&mut self, ruta: &str, destino: &str) -> R<()> {
        let r = self.resolver(ruta, false, true)?;
        if self.nodos.contains_key(&r) {
            return Ok(());
        }
        self.archivos.crear_simbolico(&self.absoluta(&r), destino).map_err(|x| self.fallo("enlazar", &r, x))?;
        self.nodos.insert(r, Nodo::Enlace(String::from(destino)));
        Ok(())
    }

    /// Pone dueños, permisos y horas de las carpetas, de dentro hacia fuera.
    pub fn terminar(&mut self) -> R<()> {
        let carpetas = core::mem::take(&mut self.carpetas);
        for (ruta, m) in carpetas.iter().rev() {
            let e = Entrada { tipo: Tipo::Directorio, modo: m.modo, uid: m.uid, gid: m.gid, modificado: m.modificado, ..Entrada::default() };
            self.vestir(ruta, &e)?;
        }
        Ok(())
    }
}

/// Borra `ruta` con todo lo de dentro sin seguir enlaces. No es un error que no
/// exista.
pub fn borrar_todo(archivos: &Cliente, ruta: &str, seguir: &mut dyn FnMut() -> R<()>) -> R<()> {
    let fallo = |que: &str, r: &str, e: &dyn core::fmt::Display| format!("{} {}: {}", que, r, e);
    match archivos.atributos_sin_seguir(ruta) {
        Ok(a) if a.tipo == TipoNodo::Directorio => {}
        Ok(_) => return archivos.borrar(ruta).map_err(|e| fallo("borrar", ruta, &e)),
        Err(e) if e.es(ErrorArchivos::NoExiste) => return Ok(()),
        Err(e) => return Err(fallo("mirar", ruta, &e)),
    }
    // Pila propia: un árbol hondo no puede desbordar la del hilo.
    let mut pila = vec![String::from(ruta)];
    while let Some(carpeta) = pila.last().cloned() {
        seguir()?;
        let mut hay_carpetas = false;
        for e in archivos.directorio(&carpeta).map_err(|e| fallo("listar", &carpeta, &e))? {
            let nombre = core::str::from_utf8(&e.nombre).map_err(|_| fallo("borrar", &carpeta, &"hay un nombre que no es UTF-8"))?;
            let hijo = unir(&carpeta, nombre);
            if e.tipo == TipoNodo::Directorio {
                pila.push(hijo);
                hay_carpetas = true;
            } else {
                archivos.borrar(&hijo).map_err(|e| fallo("borrar", &hijo, &e))?;
            }
        }
        if !hay_carpetas {
            archivos.quitar_directorio(&carpeta).map_err(|e| fallo("quitar", &carpeta, &e))?;
            pila.pop();
        }
    }
    Ok(())
}

/// Un archivo de `archivos` como flujo.
pub struct DeArchivo<'a> {
    archivo: archivos::Archivo<'a>,
}

impl<'a> DeArchivo<'a> {
    pub fn abrir(archivos: &'a Cliente, ruta: &str) -> R<DeArchivo<'a>> {
        let archivo = archivos.abrir_lectura(ruta).map_err(|e| format!("abrir {}: {}", ruta, e))?;
        Ok(DeArchivo { archivo })
    }
}

impl Flujo for DeArchivo<'_> {
    fn leer(&mut self, destino: &mut [u8]) -> R<usize> {
        self.archivo.leer(destino).map_err(|e| format!("leer lo descargado: {}", e))
    }
}
