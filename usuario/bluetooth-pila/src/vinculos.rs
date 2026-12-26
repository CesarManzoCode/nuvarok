//! Los vínculos: las claves que quedan de cada emparejamiento, con su formato
//! para guardarlas.

use alloc::string::String;
use alloc::vec::Vec;

use crate::datos::{Direccion, Lector, TipoDireccion};

/// Una clave de LE para cifrar el enlace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ltk {
    pub clave: [u8; 16],
    /// Con qué la pide el periférico; ceros en Secure Connections.
    pub ediv: u16,
    pub rand: u64,
    pub tamano: u8,
}

/// La clave de enlace de BR/EDR y su clase (volumen 4, parte E, 7.7.24).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClaveEnlace {
    pub clave: [u8; 16],
    pub tipo: u8,
}

impl ClaveEnlace {
    /// Protegida contra un intermediario.
    pub fn autenticada(&self) -> bool {
        matches!(self.tipo, 0x05 | 0x08)
    }

    /// De Secure Connections (P-256).
    pub fn segura(&self) -> bool {
        matches!(self.tipo, 0x07 | 0x08)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Vinculo {
    /// La dirección de identidad.
    pub direccion: Direccion,
    pub nombre: String,
    pub clase: u32,
    pub apariencia: u16,
    /// El usuario deja que se conecte solo y sin preguntar.
    pub confiado: bool,
    pub enlace: Option<ClaveEnlace>,
    /// La LTK para cifrar cuando este equipo es el central.
    pub ltk: Option<Ltk>,
    /// La que se le dio al otro, para cuando este equipo es el periférico.
    pub ltk_propia: Option<Ltk>,
    /// La clave con que el otro arma sus direcciones privadas.
    pub irk: Option<[u8; 16]>,
    /// Para comprobar sus escrituras firmadas, y el contador ya visto.
    pub csrk_remota: Option<([u8; 16], u32)>,
    pub autenticado: bool,
    pub seguro: bool,
}

impl Vinculo {
    pub fn nuevo(direccion: Direccion) -> Vinculo {
        Vinculo {
            direccion,
            nombre: String::new(),
            clase: 0,
            apariencia: 0,
            confiado: false,
            enlace: None,
            ltk: None,
            ltk_propia: None,
            irk: None,
            csrk_remota: None,
            autenticado: false,
            seguro: false,
        }
    }

    /// Si quedó alguna clave: sin ella no hay emparejamiento.
    pub fn emparejado(&self) -> bool {
        self.enlace.is_some() || self.ltk.is_some() || self.ltk_propia.is_some()
    }
}

/// Si son el mismo aparato: un aparato de modo doble usa su dirección pública
/// en BR/EDR y en LE.
pub fn mismo(a: Direccion, b: Direccion) -> bool {
    a == b || (a.bytes == b.bytes && a.tipo != TipoDireccion::Aleatoria && b.tipo != TipoDireccion::Aleatoria)
}

const VERSION: u8 = 1;
const MAX_VINCULOS: usize = 256;
const MAX_NOMBRE: usize = 248;

/// Todos los vínculos guardados.
#[derive(Clone, Default, Debug)]
pub struct Vinculos(pub Vec<Vinculo>);

impl Vinculos {
    /// El de una dirección; las privadas resolubles se reconocen por su IRK.
    pub fn buscar(&self, d: Direccion) -> Option<&Vinculo> {
        let id = self.identidad(d);
        self.0.iter().find(|v| mismo(v.direccion, id))
    }

    pub fn buscar_mut(&mut self, d: Direccion) -> Option<&mut Vinculo> {
        let id = self.identidad(d);
        self.0.iter_mut().find(|v| mismo(v.direccion, id))
    }

    /// El de `d`, creándolo si no está.
    pub fn tomar(&mut self, d: Direccion) -> Option<&mut Vinculo> {
        let id = self.identidad(d);
        let lugar = match self.0.iter().position(|v| mismo(v.direccion, id)) {
            Some(i) => i,
            None => {
                if self.0.len() >= MAX_VINCULOS {
                    return None;
                }
                self.0.push(Vinculo::nuevo(id));
                self.0.len() - 1
            }
        };
        self.0.get_mut(lugar)
    }

    pub fn quitar(&mut self, d: Direccion) {
        let id = self.identidad(d);
        self.0.retain(|v| !mismo(v.direccion, id));
    }

    /// La dirección de identidad de quien usa `d`.
    pub fn identidad(&self, d: Direccion) -> Direccion {
        if !d.resoluble() {
            return d;
        }
        self.0
            .iter()
            .find(|v| v.irk.is_some_and(|irk| cripto::bluetooth::resuelve(&irk, &d.bytes)))
            .map_or(d, |v| v.direccion)
    }

    /// Los bytes para guardarlos. Llevan claves: el archivo es secreto.
    pub fn a_bytes(&self) -> Vec<u8> {
        let mut s = alloc::vec![VERSION];
        for v in &self.0 {
            let mut r = Vec::new();
            r.extend_from_slice(&v.direccion.bytes);
            r.push(match v.direccion.tipo {
                TipoDireccion::Bredr => 0,
                TipoDireccion::Publica => 1,
                TipoDireccion::Aleatoria => 2,
            });
            let nombre = v.nombre.as_bytes();
            let n = nombre.len().min(MAX_NOMBRE);
            r.push(n as u8);
            r.extend_from_slice(&nombre[..n]);
            r.extend_from_slice(&v.clase.to_le_bytes());
            r.extend_from_slice(&v.apariencia.to_le_bytes());
            let marcas = u16::from(v.confiado)
                | u16::from(v.autenticado) << 1
                | u16::from(v.seguro) << 2
                | u16::from(v.enlace.is_some()) << 3
                | u16::from(v.ltk.is_some()) << 4
                | u16::from(v.ltk_propia.is_some()) << 5
                | u16::from(v.irk.is_some()) << 6
                | u16::from(v.csrk_remota.is_some()) << 7;
            r.extend_from_slice(&marcas.to_le_bytes());
            if let Some(c) = &v.enlace {
                r.extend_from_slice(&c.clave);
                r.push(c.tipo);
            }
            for l in [&v.ltk, &v.ltk_propia].into_iter().flatten() {
                r.extend_from_slice(&l.clave);
                r.extend_from_slice(&l.ediv.to_le_bytes());
                r.extend_from_slice(&l.rand.to_le_bytes());
                r.push(l.tamano);
            }
            if let Some(irk) = &v.irk {
                r.extend_from_slice(irk);
            }
            if let Some((csrk, contador)) = &v.csrk_remota {
                r.extend_from_slice(csrk);
                r.extend_from_slice(&contador.to_le_bytes());
            }
            s.extend_from_slice(&(r.len() as u16).to_le_bytes());
            s.extend_from_slice(&r);
        }
        s
    }

    /// `None` si el formato no es el que se entiende o está cortado.
    pub fn de_bytes(datos: &[u8]) -> Option<Vinculos> {
        let mut l = Lector::nuevo(datos);
        if l.u8()? != VERSION {
            return None;
        }
        let mut todos = Vec::new();
        while !l.vacio() && todos.len() < MAX_VINCULOS {
            let largo = usize::from(l.u16()?);
            todos.push(uno(Lector::nuevo(l.bytes(largo)?))?);
        }
        Some(Vinculos(todos))
    }
}

fn uno(mut l: Lector) -> Option<Vinculo> {
    let bytes = l.arreglo()?;
    let tipo = match l.u8()? {
        0 => TipoDireccion::Bredr,
        1 => TipoDireccion::Publica,
        _ => TipoDireccion::Aleatoria,
    };
    let mut v = Vinculo::nuevo(Direccion::nueva(bytes, tipo));
    let n = usize::from(l.u8()?);
    v.nombre = String::from_utf8_lossy(l.bytes(n)?).into_owned();
    v.clase = l.u32()?;
    v.apariencia = l.u16()?;
    let marcas = l.u16()?;
    let hay = |bit: u16| marcas & (1 << bit) != 0;
    (v.confiado, v.autenticado, v.seguro) = (hay(0), hay(1), hay(2));
    if hay(3) {
        v.enlace = Some(ClaveEnlace { clave: l.arreglo()?, tipo: l.u8()? });
    }
    let leer_ltk = |l: &mut Lector| -> Option<Ltk> {
        Some(Ltk { clave: l.arreglo()?, ediv: l.u16()?, rand: l.u64()?, tamano: l.u8()? })
    };
    if hay(4) {
        v.ltk = Some(leer_ltk(&mut l)?);
    }
    if hay(5) {
        v.ltk_propia = Some(leer_ltk(&mut l)?);
    }
    if hay(6) {
        v.irk = Some(l.arreglo()?);
    }
    if hay(7) {
        v.csrk_remota = Some((l.arreglo()?, l.u32()?));
    }
    Some(v)
}
