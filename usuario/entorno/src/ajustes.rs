//! La copia local de lo que rige, para leer muchas claves sin preguntar cada
//! una, con la búsqueda de las de un objeto.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::configuracion::{Configuracion, color};
use crate::llamar::R;

#[derive(Clone, Debug, Default)]
pub struct Ajustes {
    pares: BTreeMap<String, String>,
    sello: u64,
}

fn sello_nuevo() -> u64 {
    static VAN: AtomicU64 = AtomicU64::new(1);
    VAN.fetch_add(1, Ordering::Relaxed)
}

fn si(v: Option<&str>, fabrica: bool) -> bool {
    match v {
        Some("si") => true,
        Some("no") => false,
        _ => fabrica,
    }
}

fn entero(v: Option<&str>, fabrica: i64) -> i64 {
    v.and_then(|v| v.parse().ok()).unwrap_or(fabrica)
}

fn tinte(v: Option<&str>, fabrica: u32) -> u32 {
    v.and_then(color).unwrap_or(fabrica)
}

/// Un número con decimales, en milésimas (`1.5` = 1500).
fn milesimas(v: Option<&str>, fabrica: i64) -> i64 {
    let leido = v.and_then(|v| {
        let (signo, v) = v.strip_prefix('-').map_or((1, v), |r| (-1, r));
        let (entera, parte) = v.split_once('.').unwrap_or((v, ""));
        if parte.len() > 3 || !parte.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let parte: i64 = format!("{:0<3}", parte).parse().ok()?;
        Some(signo * entera.parse::<i64>().ok()?.checked_mul(1000)?.checked_add(parte)?)
    });
    leido.unwrap_or(fabrica)
}

impl Ajustes {
    /// Con la orden `TODO`.
    pub fn leer(c: &Configuracion) -> R<Ajustes> {
        Ok(Ajustes::de(c.todo()?))
    }

    pub fn de(pares: Vec<(String, String)>) -> Ajustes {
        Ajustes { pares: pares.into_iter().collect(), sello: sello_nuevo() }
    }

    /// Dos copias con el mismo sello dicen lo mismo: lo que se saque de ellas vale
    /// mientras no cambie.
    pub fn sello(&self) -> u64 {
        self.sello
    }

    /// Todas, con su valor.
    pub fn todas(&self) -> impl Iterator<Item = (&str, &str)> {
        self.pares.iter().map(|p| (p.0.as_str(), p.1.as_str()))
    }

    /// Por la clave completa.
    pub fn texto(&self, clave: &str) -> Option<&str> {
        self.pares.get(clave).map(String::as_str)
    }

    pub fn si(&self, clave: &str, fabrica: bool) -> bool {
        si(self.texto(clave), fabrica)
    }

    pub fn entero(&self, clave: &str, fabrica: i64) -> i64 {
        entero(self.texto(clave), fabrica)
    }

    /// ARGB.
    pub fn color(&self, clave: &str, fabrica: u32) -> u32 {
        tinte(self.texto(clave), fabrica)
    }

    pub fn milesimas(&self, clave: &str, fabrica: i64) -> i64 {
        milesimas(self.texto(clave), fabrica)
    }

    /// Pone lo que no esté: para quien trae sus propios valores de fábrica.
    pub fn completar(&mut self, clave: String, valor: String) {
        if let alloc::collections::btree_map::Entry::Vacant(v) = self.pares.entry(clave) {
            v.insert(valor);
            self.sello = sello_nuevo();
        }
    }

    /// Pone ese valor, esté o no.
    pub fn sustituir(&mut self, clave: &str, valor: &str) {
        self.pares.insert(String::from(clave), String::from(valor));
        self.sello = sello_nuevo();
    }

    /// Los de ese tipo, en el orden en que están escritos.
    pub fn objetos(&self, tipo: &str) -> Vec<&str> {
        self.texto(&format!("objetos.{}", tipo)).map_or_else(Vec::new, |v| v.split(',').filter(|o| !o.is_empty()).collect())
    }

    /// Un objeto en un estado; `""` = sin estado (o sin objeto).
    pub fn objeto<'a>(&'a self, tipo: &'a str, objeto: &'a str, estado: &'a str) -> Objeto<'a> {
        Objeto { ajustes: self, tipo, objeto, estado }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Objeto<'a> {
    ajustes: &'a Ajustes,
    tipo: &'a str,
    objeto: &'a str,
    estado: &'a str,
}

impl<'a> Objeto<'a> {
    /// La primera que esté: `tipo.objeto:estado`, `tipo:estado`, `tipo.objeto`,
    /// `tipo`.
    pub fn texto(&self, clave: &str) -> Option<&'a str> {
        let Objeto { ajustes, tipo, objeto, estado } = *self;
        let de_estado = (!estado.is_empty())
            .then(|| {
                let suya = (!objeto.is_empty()).then(|| ajustes.texto(&format!("{}.{}:{}.{}", tipo, objeto, estado, clave))).flatten();
                suya.or_else(|| ajustes.texto(&format!("{}:{}.{}", tipo, estado, clave)))
            })
            .flatten();
        de_estado
            .or_else(|| (!objeto.is_empty()).then(|| ajustes.texto(&format!("{}.{}.{}", tipo, objeto, clave))).flatten())
            .or_else(|| ajustes.texto(&format!("{}.{}", tipo, clave)))
    }

    pub fn si(&self, clave: &str, fabrica: bool) -> bool {
        si(self.texto(clave), fabrica)
    }

    pub fn entero(&self, clave: &str, fabrica: i64) -> i64 {
        entero(self.texto(clave), fabrica)
    }

    pub fn color(&self, clave: &str, fabrica: u32) -> u32 {
        tinte(self.texto(clave), fabrica)
    }

    pub fn milesimas(&self, clave: &str, fabrica: i64) -> i64 {
        milesimas(self.texto(clave), fabrica)
    }
}
