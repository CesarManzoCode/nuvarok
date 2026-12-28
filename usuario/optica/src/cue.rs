//! Planos de disco en texto (`.cue`): qué archivos lleva cada pista, dónde
//! empieza y cómo se llama.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use controlador::familias::almacenamiento::FalloOrden;

use crate::grabar::{TipoPista, argumento};
use crate::sesion::{PistaEntera, SesionEntera};
use crate::texto::{Textos, TextosDisco};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormatoCue {
    /// Tal cual va al disco.
    Crudo,
    /// Las muestras con los bytes al revés (MOTOROLA).
    CrudoAlReves,
    Wav,
}

#[derive(Clone, Debug)]
pub struct ArchivoCue {
    pub nombre: String,
    pub formato: FormatoCue,
}

/// Donde empieza un índice dentro de un archivo.
#[derive(Clone, Copy, Debug)]
struct Marca {
    indice: u8,
    archivo: usize,
    sector: u32,
}

#[derive(Clone, Debug, Default)]
struct PistaCue {
    marcas: Vec<Marca>,
    /// Silencio que no está en el archivo, antes y después.
    antes: u32,
    despues: u32,
    subcanal: u8,
    isrc: Option<[u8; 12]>,
}

#[derive(Clone, Debug)]
pub struct Cue {
    pub archivos: Vec<ArchivoCue>,
    pub tipo: TipoPista,
    pub textos: TextosDisco,
    primera: u8,
    catalogo: Option<[u8; 13]>,
    pistas: Vec<PistaCue>,
}

/// Un trozo de lo que se graba: de un archivo, o silencio.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TramoCue {
    pub archivo: Option<usize>,
    pub desde: u32,
    pub sectores: u32,
}

/// Las palabras de un renglón; entre comillas va una sola.
fn palabras(renglon: &str) -> Vec<String> {
    let mut v = Vec::new();
    let mut resto = renglon.trim();
    while !resto.is_empty() {
        let (palabra, sigue) = match resto.strip_prefix('"') {
            Some(r) => r.split_once('"').unwrap_or((r, "")),
            None => resto.split_once(char::is_whitespace).unwrap_or((resto, "")),
        };
        v.push(palabra.to_string());
        resto = sigue.trim_start();
    }
    v
}

/// `mm:ss:cc` en sectores.
fn hora(t: &str) -> Option<u32> {
    let mut p = t.split(':').map(|x| x.parse::<u32>().ok());
    let (m, s, c) = (p.next()??, p.next()??, p.next()??);
    (p.next().is_none() && m < 100 && s < 60 && c < 75).then(|| (m * 60 + s) * 75 + c)
}

fn codigo<const N: usize>(t: &str, vale: fn(&u8) -> bool) -> Option<[u8; N]> {
    let limpio: Vec<u8> = t.bytes().filter(|b| *b != b'-').map(|b| b.to_ascii_uppercase()).collect();
    <[u8; N]>::try_from(limpio).ok().filter(|c| c.iter().all(vale))
}

impl Cue {
    pub fn leer(texto: &str) -> Result<Cue, FalloOrden> {
        let mut c = Cue { archivos: Vec::new(), tipo: TipoPista::Audio, textos: TextosDisco::default(), primera: 1, catalogo: None, pistas: Vec::new() };
        for (n, renglon) in texto.trim_start_matches('\u{feff}').lines().enumerate() {
            let p = palabras(renglon);
            if let Some(orden) = p.first() {
                c.renglon(&orden.to_ascii_uppercase(), &p[1..]).map_err(|e| argumento(&format!("renglón {} («{}»): {}", n + 1, renglon.trim(), e)))?;
            }
        }
        if c.pistas.is_empty() {
            return Err(argumento("el plano no tiene pistas"));
        }
        Ok(c)
    }

    fn renglon(&mut self, orden: &str, args: &[String]) -> Result<(), &'static str> {
        const CORTO: &str = "le falta un dato";
        let dato = args.first().map(String::as_str);
        let clase = ["TITLE", "PERFORMER", "SONGWRITER", "COMPOSER", "ARRANGER", "MESSAGE"].iter().position(|x| *x == orden);
        if let Some(i) = clase {
            let donde = self.textos.pistas.last_mut().unwrap_or(&mut self.textos.disco);
            donde[i] = dato.ok_or(CORTO)?.to_string();
            return Ok(());
        }
        match orden {
            "REM" => {}
            "FILE" => {
                let formato = match args.get(1).map(|f| f.to_ascii_uppercase()).as_deref() {
                    Some("BINARY") => FormatoCue::Crudo,
                    Some("MOTOROLA") => FormatoCue::CrudoAlReves,
                    Some("WAVE") => FormatoCue::Wav,
                    _ => return Err("el archivo tiene que ser BINARY, MOTOROLA o WAVE"),
                };
                self.archivos.push(ArchivoCue { nombre: dato.ok_or(CORTO)?.to_string(), formato });
            }
            "TRACK" => {
                let numero: u8 = dato.and_then(|d| d.parse().ok()).filter(|n| (1..=99).contains(n)).ok_or("el número de pista va de 1 a 99")?;
                let tipo = match args.get(1).map(|t| t.to_ascii_uppercase()).as_deref() {
                    Some("AUDIO") => TipoPista::Audio,
                    Some("MODE1/2048") => TipoPista::Datos,
                    _ => return Err("solo se graban pistas AUDIO y MODE1/2048"),
                };
                if self.pistas.is_empty() {
                    (self.primera, self.tipo) = (numero, tipo);
                } else if tipo != self.tipo {
                    return Err("una sesión con datos y audio mezclados no se graba de una vez");
                } else if usize::from(numero) != usize::from(self.primera) + self.pistas.len() {
                    return Err("las pistas no van seguidas");
                }
                self.pistas.push(PistaCue::default());
                self.textos.pistas.push(Textos::default());
                self.textos.isrc.push(String::new());
            }
            "CATALOG" => {
                let c = dato.and_then(|d| codigo(d, u8::is_ascii_digit)).ok_or("el catálogo lleva 13 cifras")?;
                self.textos.catalogo = c.iter().map(|b| char::from(*b)).collect();
                self.catalogo = Some(c);
            }
            "INDEX" | "PREGAP" | "POSTGAP" | "ISRC" | "FLAGS" => return self.de_pista(orden, args),
            _ => return Err("no se conoce esa orden"),
        }
        Ok(())
    }

    fn de_pista(&mut self, orden: &str, args: &[String]) -> Result<(), &'static str> {
        const HORA: &str = "la hora va como mm:ss:cc";
        let dato = args.first().map(String::as_str);
        let archivos = self.archivos.len();
        let p = self.pistas.last_mut().ok_or("va después de un TRACK")?;
        match orden {
            "INDEX" => {
                let indice: u8 = dato.and_then(|d| d.parse().ok()).ok_or("le falta el número")?;
                let sector = args.get(1).and_then(|t| hora(t)).ok_or(HORA)?;
                let sigue = match p.marcas.last() {
                    None => indice <= 1,
                    Some(m) => indice <= 99 && indice == m.indice + 1,
                };
                if !sigue {
                    return Err("los índices empiezan en 0 o 1 y van seguidos");
                }
                p.marcas.push(Marca { indice, archivo: archivos.checked_sub(1).ok_or("va después de un FILE")?, sector });
            }
            "PREGAP" => p.antes = dato.and_then(hora).ok_or(HORA)?,
            "POSTGAP" => p.despues = dato.and_then(hora).ok_or(HORA)?,
            "ISRC" => {
                let c = dato.and_then(|d| codigo(d, u8::is_ascii_alphanumeric)).ok_or("el ISRC lleva 12 letras o cifras")?;
                if let Some(t) = self.textos.isrc.last_mut() {
                    *t = c.iter().map(|b| char::from(*b)).collect();
                }
                p.isrc = Some(c);
            }
            _ => {
                for f in args {
                    p.subcanal |= match f.to_ascii_uppercase().as_str() {
                        "DCP" => 0x20,
                        "PRE" => 0x10,
                        "4CH" => 0x80,
                        // La protección la decide quien graba, no el plano.
                        "SCMS" => 0,
                        _ => return Err("no se conoce esa marca"),
                    };
                }
            }
        }
        Ok(())
    }

    /// La sesión y de dónde sale cada trozo. `miden`: los sectores de cada uno de
    /// `archivos`.
    pub fn armar(&self, miden: &[u32]) -> Result<(SesionEntera, Vec<TramoCue>), FalloOrden> {
        let marcas: Vec<Marca> = self.pistas.iter().flat_map(|p| p.marcas.iter().copied()).collect();
        let mut tramos = Vec::new();
        let mut pistas = Vec::new();
        let mut n = 0usize;
        for (i, p) in self.pistas.iter().enumerate() {
            let numero = usize::from(self.primera) + i;
            if !p.marcas.iter().any(|m| m.indice == 1) {
                return Err(argumento(&format!("a la pista {} le falta su INDEX 01", numero)));
            }
            let mut e = PistaEntera { pausa: p.antes, marcas: p.subcanal, isrc: p.isrc, ..PistaEntera::default() };
            let silencio = |sectores: u32| TramoCue { archivo: None, desde: 0, sectores };
            tramos.push(silencio(p.antes));
            // Lo sonado desde el índice 1.
            let mut desde_uno = 0u32;
            for m in &p.marcas {
                let otro = |x: Option<&Marca>| x.is_none_or(|x| x.archivo != m.archivo);
                let antes = n.checked_sub(1).and_then(|k| marcas.get(k));
                if otro(antes) && m.sector != 0 {
                    let texto = format!("en «{}» hay {} sectores antes de la pista {} que el plano no dice de quién son", self.archivos[m.archivo].nombre, m.sector, numero);
                    return Err(argumento(&texto));
                }
                let siguiente = marcas.get(n + 1);
                let fin = if otro(siguiente) { miden.get(m.archivo).copied().unwrap_or(0) } else { siguiente.map_or(0, |x| x.sector) };
                let mide = fin.checked_sub(m.sector).filter(|x| *x != 0 || !otro(siguiente)).ok_or_else(|| {
                    argumento(&format!("la pista {}, índice {}, empieza donde «{}» ya terminó", numero, m.indice, self.archivos[m.archivo].nombre))
                })?;
                match m.indice {
                    0 => e.pausa = e.pausa.saturating_add(mide),
                    k => {
                        if k > 1 {
                            e.indices.push(desde_uno);
                        }
                        desde_uno = desde_uno.saturating_add(mide);
                    }
                }
                tramos.push(TramoCue { archivo: Some(m.archivo), desde: m.sector, sectores: mide });
                n += 1;
            }
            e.sectores = e.pausa.saturating_add(desde_uno).saturating_add(p.despues);
            tramos.push(silencio(p.despues));
            pistas.push(e);
        }
        tramos.retain(|t| t.sectores != 0);
        let textos = if self.tipo == TipoPista::Audio { self.textos.codificar(self.primera)? } else { Vec::new() };
        Ok((SesionEntera { tipo: self.tipo, primera: self.primera, pistas, catalogo: self.catalogo, textos }, tramos))
    }
}
