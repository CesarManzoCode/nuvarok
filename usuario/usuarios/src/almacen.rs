//! Dónde y cómo se guarda la base: tres archivos de texto (`usuarios`,
//! `grupos` y `politica`, formato en `formato.rs`) dentro de un directorio del servicio
//! `archivos`, que es del propio servicio de usuarios (número 1, permisos
//! `0o700`): nadie más lee ahí las contraseñas derivadas.
//!
//! El servicio **no toca ningún disco directo**: todo pasa por su conexión con
//! `archivos`. Si el directorio está en lo temporal de `archivos` (la raíz en
//! memoria), la base se pierde al apagar la máquina; cuando se monte allí un
//! volumen de verdad, queda en él sin cambiar nada de esta pieza.
//!
//! Se guarda **entera** cada vez que algo cambia: se escriben los tres archivos
//! con nombre provisional (`.nuevo`), se llevan al medio (`vaciar`) y se
//! renombran sobre los de verdad (primero `politica`, luego `grupos` y al
//! final `usuarios`), de modo que un corte de energía deja la base vieja o la
//! nueva, nunca un archivo a medias. Si el corte cae entre los renombres queda
//! lo nuevo de unos archivos con lo viejo de otros; la política no depende de
//! los otros dos y `grupos` solo agrega o cambia lo que `usuarios` ya conoce
//! por número, así que la base sigue siendo válida (y si no lo fuera, el
//! servicio lo dice completo al arrancar y no la pisa).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use archivos::Cliente;
use comun::archivos::{Cambios, ErrorArchivos, Permisos};

use crate::formato;
use crate::modelo::{Base, GID_SERVICIO, UID_SERVICIO};

/// Nombre del archivo de usuarios y del de grupos dentro del directorio.
pub const ARCHIVO_USUARIOS: &str = "usuarios";
pub const ARCHIVO_GRUPOS: &str = "grupos";
pub const ARCHIVO_POLITICA: &str = "politica";

/// La base guardada en un directorio de `archivos`.
pub struct Almacen {
    /// Conexión con la credencial del servicio (número 1).
    cliente: Cliente,
    /// Directorio de la base.
    ruta: String,
}

fn unir(dir: &str, nombre: &str) -> String {
    if dir.ends_with('/') { format!("{}{}", dir, nombre) } else { format!("{}/{}", dir, nombre) }
}

/// Crea `ruta` y los directorios que le falten (con `permisos`), con la
/// conexión que se da; los que ya existen se dejan como están. Devuelve el
/// último componente si lo creó.
pub fn crear_directorios(c: &Cliente, ruta: &str, permisos: u32) -> Result<bool, String> {
    let mut actual = String::new();
    let mut creado = false;
    for parte in ruta.split('/').filter(|p| !p.is_empty()) {
        actual.push('/');
        actual.push_str(parte);
        match c.crear_directorio(&actual, permisos) {
            Ok(()) => creado = true,
            Err(e) if e.es(ErrorArchivos::YaExiste) => creado = false,
            Err(e) => return Err(format!("crear el directorio «{}»: {}", actual, e)),
        }
    }
    Ok(creado)
}

impl Almacen {
    pub fn nuevo(cliente: Cliente, ruta: &str) -> Almacen {
        Almacen { cliente, ruta: String::from(ruta) }
    }

    pub fn ruta(&self) -> &str {
        &self.ruta
    }

    /// La conexión del servicio con `archivos` (la delegada, con la
    /// credencial del propio servicio).
    pub fn cliente(&self) -> &Cliente {
        &self.cliente
    }

    /// Prepara el directorio de la base con la conexión del dueño de la
    /// máquina: lo crea (con los que falten) y lo deja del servicio, `0o700`.
    /// Con lo que ya había no hace nada.
    pub fn preparar_directorio(dueno: &Cliente, ruta: &str) -> Result<(), String> {
        if crear_directorios(dueno, ruta, 0o755)? {
            let cambios = Cambios {
                permisos: Some(Permisos(0o700)),
                dueno: Some(UID_SERVICIO),
                grupo: Some(GID_SERVICIO),
                ..Cambios::NINGUNO
            };
            dueno.cambiar(ruta, &cambios, false).map_err(|e| format!("dejar «{}» del servicio de usuarios: {}", ruta, e))?;
        }
        Ok(())
    }

    /// El formato del volumen donde está la base (por ejemplo `memoria`).
    pub fn formato_del_volumen(&self) -> Option<String> {
        self.cliente.info_volumen(&self.ruta).ok().map(|i| i.formato)
    }

    fn leer(&self, nombre: &str) -> Result<Option<String>, String> {
        let ruta = unir(&self.ruta, nombre);
        match self.cliente.leer_todo(&ruta) {
            Ok(bytes) => String::from_utf8(bytes).map(Some).map_err(|_| format!("«{}» no es texto UTF-8", ruta)),
            Err(e) if e.es(ErrorArchivos::NoExiste) => Ok(None),
            Err(e) => Err(format!("leer «{}»: {}", ruta, e)),
        }
    }

    /// Lee la base. `Ok(None)` si no hay ninguna (ninguno de los dos
    /// archivos); si falta uno solo, o no se entiende, es un error con todo lo
    /// que se sabe: el servicio no arranca ni pisa lo que no entiende.
    pub fn cargar(&self) -> Result<Option<Base>, String> {
        let usuarios = self.leer(ARCHIVO_USUARIOS)?;
        let grupos = self.leer(ARCHIVO_GRUPOS)?;
        let politica = self.leer(ARCHIVO_POLITICA)?;
        match (usuarios, grupos) {
            (None, None) if politica.is_none() => Ok(None),
            (None, None) => Err(format!("en «{}» está «{}» pero faltan «{}» y «{}»", self.ruta, ARCHIVO_POLITICA, ARCHIVO_USUARIOS, ARCHIVO_GRUPOS)),
            (Some(u), Some(g)) => formato::base_desde_texto(&u, &g, politica.as_deref())
                .map(Some)
                .map_err(|e| format!("la base de usuarios en «{}» no es válida: {}", self.ruta, e)),
            (Some(_), None) => Err(format!("en «{}» está «{}» pero falta «{}»", self.ruta, ARCHIVO_USUARIOS, ARCHIVO_GRUPOS)),
            (None, Some(_)) => Err(format!("en «{}» está «{}» pero falta «{}»", self.ruta, ARCHIVO_GRUPOS, ARCHIVO_USUARIOS)),
        }
    }

    fn escribir_provisional(&self, nombre: &str, texto: &str) -> Result<(), String> {
        let ruta = unir(&self.ruta, &format!("{}.nuevo", nombre));
        let a = self.cliente.crear(&ruta, 0o600).map_err(|e| format!("crear «{}»: {}", ruta, e))?;
        let n = a.escribir(texto.as_bytes()).map_err(|e| format!("escribir «{}»: {}", ruta, e))?;
        if n != texto.len() {
            return Err(format!("escribir «{}»: se escribieron {} de {} bytes", ruta, n, texto.len()));
        }
        a.vaciar().map_err(|e| format!("llevar «{}» al medio: {}", ruta, e))?;
        Ok(())
    }

    /// Guarda la base entera.
    pub fn guardar(&self, base: &Base) -> Result<(), String> {
        let usuarios = formato::usuarios_a_texto(base);
        let grupos = formato::grupos_a_texto(base);
        let politica = formato::politica_a_texto(&base.politica);
        self.escribir_provisional(ARCHIVO_USUARIOS, &usuarios)?;
        self.escribir_provisional(ARCHIVO_GRUPOS, &grupos)?;
        self.escribir_provisional(ARCHIVO_POLITICA, &politica)?;
        for nombre in [ARCHIVO_POLITICA, ARCHIVO_GRUPOS, ARCHIVO_USUARIOS] {
            let (de, a) = (unir(&self.ruta, &format!("{}.nuevo", nombre)), unir(&self.ruta, nombre));
            self.cliente.renombrar(&de, &a).map_err(|e| format!("renombrar «{}» como «{}»: {}", de, a, e))?;
        }
        self.cliente.vaciar_todo().map_err(|e| format!("llevar la base al medio: {}", e))?;
        Ok(())
    }

    /// Los nombres de los archivos que hay en el directorio de la base.
    pub fn archivos(&self) -> Result<Vec<String>, String> {
        let entradas = self.cliente.directorio(&self.ruta).map_err(|e| format!("listar «{}»: {}", self.ruta, e))?;
        Ok(entradas.iter().map(|e| e.nombre_texto()).collect())
    }
}
