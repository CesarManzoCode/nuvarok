//! La forma de los paquetes de controladores.
//!
//! Un paquete son una o más partes (archivos): la primera lleva la cabecera, el
//! índice y después los datos; las demás, si no cabe en un archivo de FAT32,
//! solo su cabecera y datos. Todo es little-endian.
//!
//! ```text
//! | Cabecera (128) | índice | datos … |      primera parte
//! | Cabecera (128) | datos … |               las demás
//! ```
//!
//! El índice dice qué módulos hay, con qué reglas eligen a sus aparatos, qué
//! firmware viene y qué firmware pide algún módulo y no estaba en la máquina
//! que armó el paquete. **El índice es el mismo en los dos paquetes**: el de
//! arranque también conoce los módulos que no trae (`Modulo::lugar` es `None`),
//! así que desde el primer momento se sabe de quién es cada aparato aunque su
//! módulo llegue después.
//!
//! Los desplazamientos se cuentan desde el comienzo del archivo de su parte.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::regla::{Identidad, Regla};
use crate::{Huella, LARGO_FAMILIA, LARGO_NOMBRE, Lector, de_fijo, fijo};

/// Con qué empieza cada parte (el número es la versión de la forma).
pub const FIRMA: [u8; 8] = *b"NVKPAQ01";
/// El paquete con todo.
pub const CONTROLADORES: &str = "CONTROLADORES.PAQ";
/// El paquete con lo que hace falta para llegar al medio de arranque.
pub const ARRANQUE: &str = "ARRANQUE.PAQ";
/// Partes de un paquete como mucho.
pub const MAX_PARTES: u32 = 99;

/// Nombre del archivo de una parte: `CONTROLADORES.PAQ`, `CONTROLADORES.P01`…
pub fn nombre_parte(paquete: &str, parte: u32) -> String {
    if parte == 0 {
        return String::from(paquete);
    }
    format!("{}.P{:02}", paquete.strip_suffix(".PAQ").unwrap_or(paquete), parte)
}

/// Cómo viene guardado un contenido.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Formato {
    Crudo,
    Zstd,
    Xz,
}

impl Formato {
    fn numero(self) -> u32 {
        match self {
            Formato::Crudo => 0,
            Formato::Zstd => 1,
            Formato::Xz => 2,
        }
    }

    fn desde(n: u32) -> Option<Formato> {
        Some(match n {
            0 => Formato::Crudo,
            1 => Formato::Zstd,
            2 => Formato::Xz,
            _ => return None,
        })
    }
}

/// Dónde está un contenido.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lugar {
    pub parte: u32,
    pub formato: Formato,
    pub desplazamiento: u64,
    /// Bytes guardados.
    pub largo: u64,
    /// Bytes del contenido; 0 si no se sabe.
    pub largo_original: u64,
}

const BYTES_LUGAR: usize = 32;

impl Lugar {
    fn escribir(lugar: Option<&Lugar>, b: &mut Vec<u8>) {
        match lugar {
            Some(l) => {
                b.extend_from_slice(&l.parte.to_le_bytes());
                b.extend_from_slice(&l.formato.numero().to_le_bytes());
                b.extend_from_slice(&l.desplazamiento.to_le_bytes());
                b.extend_from_slice(&l.largo.to_le_bytes());
                b.extend_from_slice(&l.largo_original.to_le_bytes());
            }
            None => b.extend_from_slice(&[0xff; BYTES_LUGAR]),
        }
    }

    fn leer(l: &mut Lector<'_>) -> Option<Option<Lugar>> {
        let (parte, formato) = (l.u32()?, l.u32()?);
        let (desplazamiento, largo, largo_original) = (l.u64()?, l.u64()?, l.u64()?);
        if parte == u32::MAX {
            return Some(None);
        }
        if parte > MAX_PARTES {
            return None;
        }
        desplazamiento.checked_add(largo)?;
        Some(Some(Lugar { parte, formato: Formato::desde(formato)?, desplazamiento, largo, largo_original }))
    }
}

/// Un módulo del índice.
#[derive(Clone, Debug)]
pub struct Modulo {
    pub nombre: String,
    pub familia: String,
    pub reglas: Vec<Regla>,
    /// `None`: este paquete lo conoce pero no lo trae.
    pub lugar: Option<Lugar>,
}

/// Un archivo de firmware del índice.
#[derive(Clone, Debug)]
pub struct Firmware {
    /// Su nombre relativo a la carpeta de firmware, sin la extensión con que
    /// venga comprimido.
    pub nombre: String,
    pub lugar: Option<Lugar>,
}

/// Todo lo que dice el índice.
#[derive(Clone, Debug, Default)]
pub struct Indice {
    pub modulos: Vec<Modulo>,
    /// En orden de nombre.
    pub firmware: Vec<Firmware>,
    /// Lo que pide algún módulo y no estaba al armar el paquete.
    pub faltan: Vec<String>,
}

/// Un módulo que sirve para un aparato.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidato {
    pub modulo: String,
    pub familia: String,
    /// `Regla::dato` de la regla que lo eligió.
    pub dato: u64,
    pub puntos: u32,
    pub preferencia: i16,
}

/// La cabecera de una parte.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cabecera {
    pub huella: Huella,
    pub parte: u32,
    pub partes: u32,
    pub largo_indice: u64,
    pub suma_indice: u64,
    /// Bytes de esta parte entera: más corta, la copia quedó a medias.
    pub largo_parte: u64,
}

impl Cabecera {
    pub const BYTES: usize = 128;

    pub fn a_bytes(&self) -> [u8; Cabecera::BYTES] {
        let mut b = [0u8; Cabecera::BYTES];
        b[0..8].copy_from_slice(&FIRMA);
        b[8..24].copy_from_slice(&self.huella);
        b[24..28].copy_from_slice(&self.parte.to_le_bytes());
        b[28..32].copy_from_slice(&self.partes.to_le_bytes());
        b[32..40].copy_from_slice(&self.largo_indice.to_le_bytes());
        b[40..48].copy_from_slice(&self.suma_indice.to_le_bytes());
        b[48..56].copy_from_slice(&self.largo_parte.to_le_bytes());
        b
    }

    pub fn leer(bytes: &[u8]) -> Result<Cabecera, String> {
        let corta = || String::from("es más corto que su cabecera");
        let mut l = Lector::nuevo(bytes.get(..Cabecera::BYTES).ok_or_else(corta)?);
        let firma: [u8; 8] = l.fijo().ok_or_else(corta)?;
        if firma != FIRMA {
            return Err(format!("empieza con {:02x?} y no con {:02x?}: no es un paquete de controladores de esta versión", firma, FIRMA));
        }
        let c = Cabecera {
            huella: l.fijo().ok_or_else(corta)?,
            parte: l.u32().ok_or_else(corta)?,
            partes: l.u32().ok_or_else(corta)?,
            largo_indice: l.u64().ok_or_else(corta)?,
            suma_indice: l.u64().ok_or_else(corta)?,
            largo_parte: l.u64().ok_or_else(corta)?,
        };
        if c.partes == 0 || c.partes > MAX_PARTES || c.parte >= c.partes {
            return Err(format!("dice ser la parte {} de {}", c.parte, c.partes));
        }
        if c.largo_indice > c.largo_parte.saturating_sub(Cabecera::BYTES as u64) {
            return Err(format!("su índice de {} bytes no cabe en los {} de la parte", c.largo_indice, c.largo_parte));
        }
        Ok(c)
    }
}

/// La suma con que se comprueba el índice (FNV-1a de 64 bits).
pub fn suma(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0000_0100_0000_01b3))
}

fn escribir_texto(b: &mut Vec<u8>, texto: &str) {
    b.extend_from_slice(&(texto.len() as u32).to_le_bytes());
    b.extend_from_slice(texto.as_bytes());
}

fn leer_texto(l: &mut Lector<'_>) -> Option<String> {
    let largo = l.u32()? as usize;
    Some(String::from(core::str::from_utf8(l.tomar(largo)?).ok()?))
}

impl Indice {
    pub fn a_bytes(&self) -> Vec<u8> {
        let mut b = Vec::new();
        for n in [self.modulos.len(), self.firmware.len(), self.faltan.len()] {
            b.extend_from_slice(&(n as u32).to_le_bytes());
        }
        for m in &self.modulos {
            b.extend_from_slice(&fijo::<LARGO_NOMBRE>(&m.nombre));
            b.extend_from_slice(&fijo::<LARGO_FAMILIA>(&m.familia));
            Lugar::escribir(m.lugar.as_ref(), &mut b);
            b.extend_from_slice(&(m.reglas.len() as u32).to_le_bytes());
            for r in &m.reglas {
                b.extend_from_slice(&r.a_bytes());
            }
        }
        for f in &self.firmware {
            escribir_texto(&mut b, &f.nombre);
            Lugar::escribir(f.lugar.as_ref(), &mut b);
        }
        for f in &self.faltan {
            escribir_texto(&mut b, f);
        }
        b
    }

    /// Lee el índice (los `largo_indice` bytes que siguen a la cabecera).
    pub fn leer(cabecera: &Cabecera, bytes: &[u8]) -> Result<Indice, String> {
        let bytes = usize::try_from(cabecera.largo_indice)
            .ok()
            .and_then(|n| bytes.get(..n))
            .ok_or_else(|| format!("el índice está cortado: hay {} bytes de {}", bytes.len(), cabecera.largo_indice))?;
        if suma(bytes) != cabecera.suma_indice {
            return Err(String::from("la suma del índice no coincide: el paquete está dañado"));
        }
        Self::partir(bytes).ok_or_else(|| String::from("el índice del paquete está mal formado"))
    }

    fn partir(bytes: &[u8]) -> Option<Indice> {
        let mut l = Lector::nuevo(bytes);
        let (modulos, firmware, faltan) = (l.u32()?, l.u32()?, l.u32()?);
        let mut i = Indice::default();
        for _ in 0..modulos {
            let nombre = l.fijo::<LARGO_NOMBRE>()?;
            let familia = l.fijo::<LARGO_FAMILIA>()?;
            let lugar = Lugar::leer(&mut l)?;
            let cantidad = l.u32()? as usize;
            let mut reglas = Vec::new();
            for b in l.tomar(cantidad.checked_mul(Regla::BYTES)?)?.chunks_exact(Regla::BYTES) {
                reglas.push(Regla::leer(b)?);
            }
            i.modulos.push(Modulo { nombre: String::from(de_fijo(&nombre)), familia: String::from(de_fijo(&familia)), reglas, lugar });
        }
        for _ in 0..firmware {
            let nombre = leer_texto(&mut l)?;
            let lugar = Lugar::leer(&mut l)?;
            i.firmware.push(Firmware { nombre, lugar });
        }
        for _ in 0..faltan {
            i.faltan.push(leer_texto(&mut l)?);
        }
        Some(i)
    }

    pub fn modulo(&self, nombre: &str) -> Option<&Modulo> {
        self.modulos.iter().find(|m| m.nombre == nombre)
    }

    pub fn firmware(&self, nombre: &str) -> Option<&Firmware> {
        self.firmware.binary_search_by(|f| f.nombre.as_str().cmp(nombre)).ok().map(|n| &self.firmware[n])
    }

    /// `true` si un módulo pide ese firmware (tal cual o por un patrón) y no
    /// estaba al armar el paquete.
    pub fn falta(&self, nombre: &str) -> bool {
        self.faltan.iter().any(|f| coincide(f, nombre))
    }

    /// Los módulos que sirven para el aparato, el mejor primero, uno por módulo
    /// con su regla más específica.
    pub fn buscar(&self, id: &Identidad) -> Vec<Candidato> {
        let mut lista: Vec<Candidato> = Vec::new();
        for m in &self.modulos {
            let mejor = m
                .reglas
                .iter()
                .filter_map(|r| r.puntos(id).map(|p| (p, r.valor_preferencia(), r.valor_dato())))
                .max_by_key(|(p, preferencia, _)| (*p, *preferencia));
            if let Some((puntos, preferencia, dato)) = mejor {
                lista.push(Candidato { modulo: m.nombre.clone(), familia: m.familia.clone(), dato, puntos, preferencia });
            }
        }
        lista.sort_by(|a, b| {
            (b.puntos, b.preferencia).cmp(&(a.puntos, a.preferencia)).then_with(|| a.modulo.cmp(&b.modulo))
        });
        lista
    }
}

/// `true` si `nombre` cumple `patron`: `*` vale por cualquier texto sin `/` y
/// `?` por un carácter que no sea `/`.
pub fn coincide(patron: &str, nombre: &str) -> bool {
    let (p, n) = (patron.as_bytes(), nombre.as_bytes());
    let (mut i, mut j) = (0, 0);
    // Dónde seguir si lo que se probó tras el último `*` no sale.
    let mut vuelta: Option<(usize, usize)> = None;
    while j < n.len() {
        match p.get(i) {
            Some(b'*') => {
                vuelta = Some((i + 1, j));
                i += 1;
                continue;
            }
            Some(b'?') if n[j] != b'/' => {
                i += 1;
                j += 1;
                continue;
            }
            Some(c) if *c == n[j] => {
                i += 1;
                j += 1;
                continue;
            }
            _ => {}
        }
        match vuelta {
            Some((desde, comido)) if n[comido] != b'/' => {
                vuelta = Some((desde, comido + 1));
                i = desde;
                j = comido + 1;
            }
            _ => return false,
        }
    }
    p[i..].iter().all(|c| *c == b'*')
}
