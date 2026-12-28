//! Los diccionarios de los métodos de entrada: japonés, pinyin y zhuyin.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use crate::{R, corta, leer, u32_};

/// Clave -> texto -> costo.
#[derive(Default)]
struct Entradas(BTreeMap<String, HashMap<String, u64>>);

impl Entradas {
    fn agregar(&mut self, clave: &str, texto: &str, costo: u64) {
        let c = self.0.entry(clave.to_string()).or_default().entry(texto.to_string()).or_insert(costo);
        *c = costo.min(*c);
    }

    /// El formato `NVD1`, con `tope` candidatas por clave como mucho.
    fn armar(&self, tope: usize) -> R<Vec<u8>> {
        let (mut cuerpo, mut desplazamientos) = (Vec::new(), Vec::new());
        for (clave, textos) in &self.0 {
            if clave.is_empty() || clave.len() >= 256 {
                continue;
            }
            let mut cands: Vec<(u64, &str)> = textos.iter().map(|(t, c)| (*c, t.as_str())).collect();
            cands.sort();
            cands.retain(|c| c.1.len() < 256);
            cands.truncate(tope);
            desplazamientos.push(cuerpo.len());
            corta(&mut cuerpo, clave);
            cuerpo.push(cands.len() as u8);
            for (c, t) in cands {
                cuerpo.extend_from_slice(&u16::try_from(c).unwrap_or(u16::MAX).to_le_bytes());
                corta(&mut cuerpo, t);
            }
        }
        let mut datos = b"NVD1".to_vec();
        datos.extend_from_slice(&u32_(desplazamientos.len())?);
        for d in desplazamientos {
            datos.extend_from_slice(&u32_(d)?);
        }
        datos.extend_from_slice(&cuerpo);
        Ok(datos)
    }
}

/// `japones.nvd` y `romaji.tsv`.
pub fn japones(fuentes: &Path) -> R<(Vec<u8>, Vec<u8>)> {
    let mut todas: HashMap<(String, String), u64> = HashMap::new();
    for i in 0..10 {
        for linea in leer(fuentes.join(format!("mozc{i:02}.txt")))?.lines() {
            let p: Vec<&str> = linea.split('\t').collect();
            let (Some(lectura), Some(costo), Some(texto)) = (p.first(), p.get(3), p.get(4)) else { continue };
            let costo: u64 = costo.trim().parse()?;
            let c = todas.entry((lectura.to_string(), texto.to_string())).or_insert(costo);
            *c = costo.min(*c);
        }
    }
    let mut ordenadas: Vec<(u64, &(String, String))> = todas.iter().map(|(k, c)| (*c, k)).collect();
    ordenadas.sort();
    let mut d = Entradas::default();
    for (costo, (lectura, texto)) in ordenadas.into_iter().take(70_000) {
        d.agregar(lectura, texto, costo);
    }
    // Todo kanji suelto, para poder escribir cualquiera por su lectura.
    for ((lectura, texto), costo) in &todas {
        let mut letras = texto.chars();
        if let (Some(c), None) = (letras.next(), letras.next())
            && c >= '\u{3400}'
        {
            d.agregar(lectura, texto, *costo);
        }
    }
    let mut filas = BTreeSet::new();
    for linea in leer(fuentes.join("ime/romaji.tsv"))?.lines() {
        let p: Vec<&str> = linea.split('\t').collect();
        if p.len() >= 2 && !p[0].is_empty() && !p[0].starts_with('#') {
            filas.insert(p[..p.len().min(3)].join("\t"));
        }
    }
    let romaji = filas.into_iter().collect::<Vec<_>>().join("\n") + "\n";
    Ok((d.armar(30)?, romaji.into_bytes()))
}

/// Las letras de un pinyin sin tonos; la `ü` se escribe `v`.
fn sin_tono(s: &str) -> String {
    s.chars()
        .filter_map(|c| match c {
            'a'..='z' => Some(c),
            'ü' | 'ǖ' | 'ǘ' | 'ǚ' | 'ǜ' => Some('v'),
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' | 'ǎ' => Some('a'),
            'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' | 'ế' | 'ề' | 'ể' | 'ễ' | 'ệ' => Some('e'),
            'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ǐ' => Some('i'),
            'ḿ' | 'ṁ' => Some('m'),
            'ñ' | 'ń' | 'ņ' | 'ň' | 'ǹ' => Some('n'),
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ō' | 'ŏ' | 'ő' | 'ǒ' => Some('o'),
            'ù' | 'ú' | 'û' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' | 'ǔ' => Some('u'),
            'ý' | 'ÿ' => Some('y'),
            'ç' => Some('c'),
            _ => None,
        })
        .collect()
}

fn costo(total: u64, veces: f64) -> u64 {
    (500.0 * (total as f64 / veces).ln()) as u64
}

/// `pinyin.nvd`.
pub fn pinyin(fuentes: &Path) -> R<Vec<u8>> {
    let mut lecturas: HashMap<char, Vec<String>> = HashMap::new();
    for linea in leer(fuentes.join("pinyin.txt"))?.lines() {
        let Some((n, resto)) = linea.strip_prefix("U+").and_then(|l| l.split_once(':')) else { continue };
        let resto = resto.split('#').next().unwrap_or("");
        let Some(c) = u32::from_str_radix(n, 16).ok().and_then(char::from_u32) else { continue };
        if !resto.is_empty() {
            lecturas.insert(c, resto.trim().split(',').map(sin_tono).collect());
        }
    }
    let mut frases: HashMap<String, Vec<String>> = HashMap::new();
    for linea in leer(fuentes.join("phrase-pinyin.txt"))?.lines() {
        if let Some((palabra, resto)) = linea.split('#').next().and_then(|l| l.split_once(':')) {
            frases.entry(palabra.trim().to_string()).or_insert_with(|| resto.split_whitespace().map(sin_tono).collect());
        }
    }
    let jieba = leer(fuentes.join("jieba-dict.txt"))?;
    let mut frecuencias: Vec<(&str, u64)> = Vec::new();
    for linea in jieba.lines() {
        let mut p = linea.split_whitespace();
        if let (Some(palabra), Some(n)) = (p.next(), p.next()) {
            frecuencias.push((palabra, n.parse()?));
        }
    }
    let total: u64 = frecuencias.iter().map(|f| f.1).sum();
    let mut de_caracter: HashMap<char, u64> = HashMap::new();
    for (palabra, n) in &frecuencias {
        palabra.chars().for_each(|c| *de_caracter.entry(c).or_default() += n);
    }
    frecuencias.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    let mut d = Entradas::default();
    for &(palabra, n) in frecuencias.iter().take(60_000) {
        if palabra.chars().count() < 2 {
            continue;
        }
        let s = match frases.get(palabra).filter(|f| !f.is_empty()) {
            Some(f) => f.clone(),
            None => palabra
                .chars()
                .map(|c| lecturas.get(&c).and_then(|l| l.first()).cloned().unwrap_or_default())
                .collect(),
        };
        if s.iter().all(|x| !x.is_empty()) {
            d.agregar(&s.concat(), palabra, costo(total, n.max(1) as f64));
        }
    }
    for (c, ls) in &lecturas {
        if !('\u{4e00}'..='\u{9fff}').contains(c) {
            continue;
        }
        let veces = de_caracter.get(c).copied().unwrap_or(0).max(1) as f64;
        for (i, s) in ls.iter().enumerate() {
            if !s.is_empty() {
                d.agregar(s, &c.to_string(), costo(total, veces) + i as u64 * 1500);
            }
        }
    }
    d.armar(80)
}

/// `zhuyin.nvd`.
pub fn zhuyin(fuentes: &Path) -> R<Vec<u8>> {
    let datos = fuentes.join("mcb/Source/Data");
    let mut veces: HashMap<String, u64> = HashMap::new();
    for linea in leer(datos.join("phrase.occ"))?.lines() {
        let p: Vec<&str> = linea.split_whitespace().collect();
        let [palabra, n] = p.as_slice() else { continue };
        let cifras = n.trim_start_matches('-');
        if cifras.is_empty() || !cifras.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        veces.insert(palabra.to_string(), n.parse::<i64>()?.max(0).unsigned_abs());
    }
    let total: u64 = veces.values().sum();
    let de = |palabra: &str| veces.get(palabra).copied().unwrap_or(0);
    let costo = |palabra: &str| costo(total, de(palabra) as f64 + 0.5);

    let mut frases: Vec<(String, String)> = Vec::new();
    for linea in leer(datos.join("BPMFMappings.txt"))?.lines() {
        let mut p = linea.split_whitespace();
        let Some(palabra) = p.next() else { continue };
        let clave: String = p.collect();
        if !clave.is_empty() {
            frases.push((palabra.to_string(), clave));
        }
    }
    frases.sort_by(|a, b| de(&b.0).cmp(&de(&a.0)).then_with(|| a.cmp(b)));
    let mut d = Entradas::default();
    for (palabra, clave) in frases.iter().take(60_000) {
        d.agregar(clave, palabra, costo(palabra));
    }
    let mut orden: HashMap<String, u64> = HashMap::new();
    for linea in leer(datos.join("BPMFBase.txt"))?.lines() {
        let mut p = linea.split_whitespace();
        let (Some(c), Some(clave)) = (p.next(), p.next()) else { continue };
        let n = orden.entry(c.to_string()).or_default();
        *n += 1;
        d.agregar(clave, c, costo(c) + (*n - 1) * 800);
    }
    d.armar(80)
}
