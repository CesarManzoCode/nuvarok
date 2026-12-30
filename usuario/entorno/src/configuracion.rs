//! Contrato del servicio `configuracion` (punto 18, D-033) y su cliente.
//!
//! Todo lo que el usuario decide vive en archivos de texto: los de la máquina en
//! `CARPETA` y los de cada persona en su `CARPETA_PERSONAL` (D-063). El
//! servicio los lee, los comprueba contra su esquema y avisa a quien aplica
//! cada cosa; un cambio hecho con cualquier editor vale en cuanto se guarda.
//!
//! Una clave es `seccion.nombre` (`escritorio.separacion`), y la de un objeto o
//! un estado, `tipo.objeto:estado.nombre`. Los valores viajan siempre como texto
//! en su forma canónica: `si`/`no`, enteros decimales, `#RRGGBB` o `#RRGGBBAA`,
//! una opción, texto sin comillas, y listas separadas por comas. Una conexión
//! identificada recibe lo que rige para su persona. Leer una clave que ningún
//! archivo trae da su valor de fábrica.

use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::Instante;
use biblioteca::{Canal, Error};

use crate::ancla::Ancla;
use crate::codec::{Escritor, Lector};
use crate::llamar::{Conexion, Fallo, R};

pub const NOMBRE_ARCHIVO: &str = "configuracion.elf";
/// La primera conexión, en el mensaje inicial del servicio. Los otros tres
/// canales que recibe se llaman `sesion::ARCHIVOS` (la del dueño de la
/// máquina), `sesion::USUARIOS` (la sesión del dueño) y `sesion::ANCLA`.
pub const NOMBRE_CANAL: &str = "configuracion";
/// La configuración de la máquina: todos sus `.txt`.
pub const CARPETA: &str = "/sistema/configuracion";
/// La guía para la IA, un archivo por tema, que el servicio escribe a partir del
/// esquema.
pub const CARPETA_GUIA: &str = "/sistema/configuracion/guia";
/// La de cada persona, dentro de su directorio.
pub const CARPETA_PERSONAL: &str = ".config/nuvarok";
/// El archivo único de antes, que el servicio reparte en `CARPETA`.
pub const RUTA_VIEJA: &str = "/sistema/configuracion.txt";
/// Como queda el archivo único ya repartido.
pub const RUTA_ANTERIOR: &str = "/sistema/configuracion-anterior.txt";
/// Lo que dice el problema de una clave protegida sin aprobar.
pub const PENDIENTE: &str = "está PENDIENTE";

pub fn carpeta_personal(persona: &str) -> String {
    alloc::format!("/personas/{}/{}", persona, CARPETA_PERSONAL)
}

/// Si la ruta es un archivo de la configuración, de la máquina o de alguien.
pub fn es_de_configuracion(ruta: &str) -> bool {
    ruta.ends_with(".txt")
        && (ruta.starts_with("/sistema/configuracion/")
            || ruta.starts_with("/disco/sistema/configuracion/")
            || ruta.contains("/.config/nuvarok/"))
}

pub mod orden {
    /// Texto clave → texto valor.
    pub const LEER: u32 = 1;
    /// `u32` opcional: desde qué clave. → textos `clave`, `valor`, alternados, y
    /// `u32`: desde dónde seguir (0 = no hay más).
    pub const TODO: u32 = 2;
    /// Textos clave y valor; adjunta opcional: canal de `ancla` de quien lo pide.
    /// Edita el archivo donde está la clave (o el de su tema) conservando
    /// comentarios y orden, y aplica.
    pub const FIJAR: u32 = 3;
    /// Texto clave: la quita de sus archivos (vuelve a lo de la capa de abajo).
    /// Adjunta como `FIJAR`.
    pub const QUITAR: u32 = 4;
    /// Vuelve a leer los archivos ya. Adjunta como `FIJAR`. → textos: los problemas.
    pub const APLICAR: u32 = 5;
    /// → textos: los problemas vigentes, cada uno con su archivo y su línea.
    pub const PROBLEMAS: u32 = 6;
    /// Texto: una clave, una sección, un archivo o nada (todo); `u32` opcional:
    /// desde qué byte. → texto de la guía y `u32`: desde dónde seguir (0 = no hay más).
    pub const GUIA: u32 = 7;
    /// Adjunta un canal: por él llegan mensajes (`textos`: las claves que
    /// cambiaron) por cada cambio; uno grande llega en varios.
    pub const SUSCRIBIR: u32 = 8;
    /// Adjunta un testigo de `usuarios`: desde ahora esta conexión, y las que
    /// salgan de ella, hablan por esa persona. Solo una vez y solo por la
    /// primera conexión o una que salió de ella sin identificarse (que hasta
    /// entonces pueden cambiar todo lo no protegido).
    pub const IDENTIFICAR: u32 = 9;
}

/// Avisos de cambios.
#[derive(Debug)]
pub struct Cambios(pub Canal);

impl Cambios {
    pub fn esperar(&self, plazo: Instante) -> Result<Vec<String>, Error> {
        Lector(&self.0.esperar_mensaje(plazo)?.datos).textos()
    }

    /// Sin esperar: `DebeEsperar` si no hay nada.
    pub fn leer(&self) -> Result<Vec<String>, Error> {
        Lector(&self.0.leer()?.datos).textos()
    }
}

#[derive(Debug)]
pub struct Configuracion(pub Conexion);

impl Configuracion {
    pub fn nueva(canal: Canal) -> Configuracion {
        Configuracion(Conexion::nueva(canal))
    }

    /// `testigo`: el canal de `usuarios::Cliente::testigo`.
    pub fn identificar(&self, testigo: &Canal) -> R<()> {
        self.0.pedir(orden::IDENTIFICAR, &Escritor::default(), &[testigo]).map(drop)
    }

    pub fn leer(&self, clave: &str) -> R<String> {
        let v = self.0.pedir(orden::LEER, Escritor::default().texto(clave), &[])?;
        Ok(v.lector().texto()?)
    }

    pub fn entero(&self, clave: &str) -> R<i64> {
        let v = self.leer(clave)?;
        v.parse().map_err(|_| Fallo::nuevo(Error::FormatoInvalido, alloc::format!("«{}» vale «{}», que no es un entero", clave, v)))
    }

    pub fn si(&self, clave: &str) -> R<bool> {
        Ok(self.leer(clave)? == "si")
    }

    /// ARGB, con el alfa en los bits altos.
    pub fn color(&self, clave: &str) -> R<u32> {
        let v = self.leer(clave)?;
        color(&v).ok_or_else(|| Fallo::nuevo(Error::FormatoInvalido, alloc::format!("«{}» vale «{}», que no es un color", clave, v)))
    }

    pub fn lista(&self, clave: &str) -> R<Vec<String>> {
        Ok(self.leer(clave)?.split(',').map(str::trim).filter(|t| !t.is_empty()).map(String::from).collect())
    }

    pub fn todo(&self) -> R<Vec<(String, String)>> {
        let mut pares = Vec::new();
        let mut desde = 0;
        loop {
            let v = self.0.pedir(orden::TODO, Escritor::default().u32(desde), &[])?;
            let mut l = v.lector();
            let mut t = l.textos()?.into_iter();
            while let (Some(c), Some(v)) = (t.next(), t.next()) {
                pares.push((c, v));
            }
            let sigue = l.u32().unwrap_or(0);
            if sigue <= desde {
                return Ok(pares);
            }
            desde = sigue;
        }
    }

    /// Con `ancla` (y su super sudo levantado) se pueden cambiar también las
    /// claves que el ancla protege.
    pub fn fijar(&self, clave: &str, valor: &str, ancla: Option<&Ancla>) -> R<()> {
        self.con_ancla(orden::FIJAR, Escritor::default().texto(clave).texto(valor), ancla).map(drop)
    }

    pub fn quitar(&self, clave: &str, ancla: Option<&Ancla>) -> R<()> {
        self.con_ancla(orden::QUITAR, Escritor::default().texto(clave), ancla).map(drop)
    }

    pub fn aplicar(&self, ancla: Option<&Ancla>) -> R<Vec<String>> {
        Ok(self.con_ancla(orden::APLICAR, &Escritor::default(), ancla)?.lector().textos()?)
    }

    fn con_ancla(&self, orden: u32, cuerpo: &Escritor, ancla: Option<&Ancla>) -> R<crate::llamar::Vuelta> {
        match ancla {
            Some(a) => {
                let prueba = a.0.conectar_canal()?;
                self.0.pedir(orden, cuerpo, &[&prueba])
            }
            None => self.0.pedir(orden, cuerpo, &[]),
        }
    }

    pub fn problemas(&self) -> R<Vec<String>> {
        Ok(self.0.orden(orden::PROBLEMAS)?.lector().textos()?)
    }

    pub fn guia(&self, tema: &str) -> R<String> {
        let mut guia = String::new();
        let mut desde = 0;
        loop {
            let v = self.0.pedir(orden::GUIA, Escritor::default().texto(tema).u32(desde), &[])?;
            let mut l = v.lector();
            guia.push_str(&l.texto()?);
            let sigue = l.u32().unwrap_or(0);
            if sigue <= desde {
                return Ok(guia);
            }
            desde = sigue;
        }
    }

    pub fn suscribir(&self) -> R<Cambios> {
        let (nuestro, suyo) = Canal::crear()?;
        self.0.pedir(orden::SUSCRIBIR, &Escritor::default(), &[&suyo])?;
        Ok(Cambios(nuestro))
    }

    pub fn conectar(&self) -> R<Configuracion> {
        Ok(Configuracion::nueva(self.0.conectar_canal()?))
    }
}

/// `#RRGGBB` o `#RRGGBBAA` como ARGB.
pub fn color(texto: &str) -> Option<u32> {
    let h = texto.strip_prefix('#')?;
    if !h.is_ascii() {
        return None;
    }
    let v = u32::from_str_radix(h, 16).ok()?;
    match h.len() {
        6 => Some(0xff00_0000 | v),
        8 => Some(v >> 8 | v << 24),
        _ => None,
    }
}
