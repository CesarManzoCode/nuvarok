//! Las distribuciones (xkeyboard-config y CLDR) y las secuencias de componer.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::process::Command;

use crate::{R, corta, leer, u16_, u32_, xml};

const MUERTA: u32 = 0x20_0000;
const FUNCION: u32 = 0x40_0000;
const CADENA: u32 = 0x80_0000;
const NIVEL3: u32 = FUNCION | 0x100;
const NIVEL5: u32 = FUNCION | 0x101;
const COMPONER: u32 = FUNCION | 0x102;
const CAPS_12: u8 = 1;
const CAPS_34: u8 = 2;
const CON_ALTGR: u8 = 1;
const COMA_DECIMAL: u8 = 2;

/// Nombre de tecla de xkb -> uso HID de la página de teclado (HUT 1.5, cap. 10).
fn hid(tecla: &str) -> Option<u8> {
    const SUELTAS: &[(&str, u8)] = &[
        ("TLDE", 0x35), ("SPCE", 0x2c), ("BKSL", 0x31), ("LSGT", 0x64), ("AB11", 0x87), ("AE13", 0x89), ("KPPT", 0x85),
        ("HKTG", 0x88), ("HENK", 0x8a), ("MUHE", 0x8b), ("HNGL", 0x90), ("HJCV", 0x91), ("AC12", 0x31), ("CAPS", 0x39),
        ("MENU", 0x65), ("COMP", 0x65), ("LCTL", 0xe0), ("LFSH", 0xe1), ("LALT", 0xe2), ("LWIN", 0xe3), ("RCTL", 0xe4),
        ("RTSH", 0xe5), ("RALT", 0xe6), ("RWIN", 0xe7),
    ];
    const FILAS: [(&str, &[u8]); 4] = [
        ("AE", &[0x1e, 0x1f, 0x20, 0x21, 0x22, 0x23, 0x24, 0x25, 0x26, 0x27, 0x2d, 0x2e]),
        ("AD", &[0x14, 0x1a, 0x08, 0x15, 0x17, 0x1c, 0x18, 0x0c, 0x12, 0x13, 0x2f, 0x30]),
        ("AC", &[0x04, 0x16, 0x07, 0x09, 0x0a, 0x0b, 0x0d, 0x0e, 0x0f, 0x33, 0x34]),
        ("AB", &[0x1d, 0x1b, 0x06, 0x19, 0x05, 0x11, 0x10, 0x36, 0x37, 0x38]),
    ];
    if let Some(s) = SUELTAS.iter().find(|s| s.0 == tecla) {
        return Some(s.1);
    }
    FILAS.iter().find_map(|(fila, usos)| {
        let n = tecla.strip_prefix(fila).filter(|n| n.len() == 2)?.parse::<usize>().ok()?;
        usos.get(n.checked_sub(1)?).copied()
    })
}

/// La posición ISO/IEC 9995 con que CLDR nombra las teclas.
fn hid_iso(iso: &str) -> Option<u8> {
    match iso {
        "E00" => return Some(0x35),
        "A03" => return Some(0x2c),
        "B00" => return Some(0x64),
        "C12" | "D13" => return Some(0x31),
        "B11" => return Some(0x87),
        "E13" => return Some(0x89),
        _ => {}
    }
    let mut letras = iso.chars();
    let fila = match letras.next()? {
        'E' => "AE",
        'D' => "AD",
        'C' => "AC",
        'B' => "AB",
        _ => return None,
    };
    let columna = letras.as_str();
    let n: u8 = columna.parse().ok()?;
    if columna.len() != 2 || !(1..=12).contains(&n) {
        return None;
    }
    hid(&format!("{fila}{columna}"))
}

/// Teclas muertas de X11 -> el signo que escriben solas (identifica a la muerta).
fn muerta(nombre: &str) -> Option<char> {
    Some(match nombre {
        "grave" => '`', "acute" => '´', "circumflex" => '^', "tilde" => '~', "perispomeni" => '\u{342}',
        "macron" => '¯', "breve" => '˘', "abovedot" => '˙', "diaeresis" => '¨', "abovering" => '˚',
        "doubleacute" => '˝', "caron" => 'ˇ', "cedilla" => '¸', "ogonek" => '˛', "iota" => 'ͺ',
        "voiced_sound" => '゛', "semivoiced_sound" => '゜', "belowdot" => '\u{323}', "hook" => '\u{309}',
        "horn" => '\u{31b}', "stroke" => '\u{338}', "abovecomma" | "psili" => '\u{313}',
        "abovereversedcomma" | "dasia" => '\u{314}', "doublegrave" => '\u{30f}', "belowring" => '\u{325}',
        "belowmacron" => '\u{331}', "belowcircumflex" => '\u{32d}', "belowtilde" => '\u{330}',
        "belowbreve" => '\u{32e}', "belowdiaeresis" => '\u{324}', "invertedbreve" => '\u{311}',
        "belowcomma" => '\u{326}', "currency" => '¤', "a" => '\u{363}', "A" => '\u{1dd3}', "e" => '\u{364}',
        "E" => '\u{1dd4}', "i" => '\u{365}', "I" => '\u{1dd5}', "o" => '\u{366}', "O" => '\u{1dd6}',
        "u" => '\u{367}', "U" => '\u{1dd7}', "small_schwa" => '\u{1dea}', "capital_schwa" => '\u{1deb}',
        "greek" => 'µ', "lowline" => '\u{332}', "aboveverticalline" => '\u{30d}',
        "belowverticalline" => '\u{329}', "longsolidusoverlay" => '\u{337}',
        _ => return None,
    })
}

/// Keysyms que hacen de otra tecla (uso HID).
fn tecla_funcion(nombre: &str) -> Option<u32> {
    Some(match nombre {
        "Escape" => 0x29, "BackSpace" => 0x2a, "Tab" | "ISO_Left_Tab" => 0x2b, "Return" => 0x28, "Delete" => 0x4c,
        "Insert" => 0x49, "Home" => 0x4a, "Prior" => 0x4b, "End" => 0x4d, "Next" => 0x4e, "Right" => 0x4f,
        "Left" => 0x50, "Down" => 0x51, "Up" => 0x52, "Caps_Lock" => 0x39, "Control_L" => 0xe0, "Shift_L" => 0xe1,
        "Alt_L" | "Meta_L" => 0xe2, "Super_L" => 0xe3, "Control_R" => 0xe4, "Shift_R" => 0xe5, "Alt_R" => 0xe6,
        "Super_R" => 0xe7, "Menu" => 0x65,
        _ => return None,
    })
}

fn es_palabra(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Los dígitos de base 16 del principio de `t`.
fn hexas(t: &str) -> &str {
    &t[..t.find(|c: char| !c.is_ascii_hexdigit()).unwrap_or(t.len())]
}

pub struct Keysyms(HashMap<String, u32>);

impl Keysyms {
    pub fn del_anfitrion() -> R<Keysyms> {
        let mut t = HashMap::new();
        for linea in leer("/usr/include/X11/keysymdef.h")?.lines() {
            let Some(l) = linea.strip_prefix("#define XK_") else { continue };
            let fin = l.find(|c| !es_palabra(c)).unwrap_or(l.len());
            let (nombre, resto) = l.split_at(fin);
            let sin = resto.trim_start();
            let Some(v) = sin.strip_prefix("0x") else { continue };
            let digitos = hexas(v);
            if nombre.is_empty() || sin.len() == resto.len() || digitos.is_empty() {
                continue;
            }
            let unicode = v[digitos.len()..].match_indices("U+").find_map(|(i, _)| {
                let h = hexas(&v[digitos.len() + i + 2..]);
                (h.len() >= 4).then(|| u32::from_str_radix(&h[..h.len().min(6)], 16).ok()).flatten()
            });
            match (unicode, u32::from_str_radix(digitos, 16)) {
                (Some(u), _) => drop(t.insert(nombre.to_string(), u)),
                (None, Ok(n)) if (0x20..=0xff).contains(&n) => drop(t.insert(nombre.to_string(), n)),
                _ => {}
            }
        }
        Ok(Keysyms(t))
    }

    /// El valor u24 de un keysym; 0 si no escribe ni hace nada que se conozca.
    fn valor(&self, s: &str) -> u32 {
        if matches!(s, "NoSymbol" | "VoidSymbol") {
            return 0;
        }
        if let Some(m) = s.strip_prefix("dead_") {
            return muerta(m).map_or(0, |c| MUERTA | u32::from(c));
        }
        if matches!(s, "ISO_Level3_Shift" | "ISO_Level3_Latch" | "ISO_Level3_Lock" | "Mode_switch") {
            return NIVEL3;
        }
        if s.starts_with("ISO_Level5_") {
            return NIVEL5;
        }
        if s == "Multi_key" {
            return COMPONER;
        }
        if let Some(f) = tecla_funcion(s) {
            return FUNCION | f;
        }
        if let Some(v) = self.0.get(s) {
            return *v;
        }
        let numero = |p: &str, menor: usize, mayor: usize| {
            s.strip_prefix(p)
                .filter(|h| (menor..=mayor).contains(&h.len()) && hexas(h).len() == h.len())
                .and_then(|h| u32::from_str_radix(h, 16).ok())
        };
        numero("U", 4, 6).or_else(|| numero("0x100", 4, 5)).unwrap_or(0)
    }
}

fn es_par_de_caja(a: u32, b: u32) -> bool {
    if a == 0 || b == 0 || a == b {
        return false;
    }
    let (Some(a), Some(b)) = (char::from_u32(a), char::from_u32(b)) else { return false };
    a.to_uppercase().eq([b]) || b.to_lowercase().eq([a])
}

struct Distribucion {
    nombre: String,
    xkb: String,
    descripcion: String,
    /// Uso HID -> (banderas, niveles).
    teclas: BTreeMap<u8, (u8, Vec<u32>)>,
    banderas: u8,
    componer: Vec<[u32; 3]>,
}

impl Distribucion {
    fn nueva(nombre: String, xkb: String, descripcion: String) -> Distribucion {
        Distribucion { nombre, xkb, descripcion, teclas: BTreeMap::new(), banderas: 0, componer: Vec::new() }
    }

    fn poner(&mut self, hid: u8, banderas: u8, mut niveles: Vec<u32>) {
        while niveles.last() == Some(&0) {
            niveles.pop();
        }
        if !niveles.is_empty() {
            niveles.truncate(8);
            self.teclas.insert(hid, (banderas, niveles));
        }
    }
}

/// (disposición, variante) de todo lo que trae xkeyboard-config, en orden.
fn nombres_xkb() -> R<BTreeSet<(String, String)>> {
    let mut seccion = String::new();
    let mut nombres = BTreeSet::new();
    for linea in leer("/usr/share/X11/xkb/rules/evdev.lst")?.lines() {
        if linea.starts_with('!') {
            seccion = linea.split_whitespace().nth(1).unwrap_or("").to_string();
            continue;
        }
        let mut p = linea.split_whitespace();
        let (Some(a), Some(b)) = (p.next(), p.next()) else { continue };
        if seccion == "layout" && a != "custom" {
            nombres.insert((a.to_string(), String::new()));
        } else if seccion == "variant" {
            nombres.insert((b.trim_end_matches(':').to_string(), a.to_string()));
        }
    }
    Ok(nombres)
}

/// Lo que va tras `=` y el carácter `abre` en la primera `clave` (con o sin
/// `[Group1]`) que lo tenga.
fn asignado<'a>(texto: &'a str, clave: &str, indice: bool, abre: char) -> Option<&'a str> {
    texto.match_indices(clave).find_map(|(i, _)| {
        let mut t = &texto[i + clave.len()..];
        let con = t.strip_prefix("[Group1]").or_else(|| t.strip_prefix("[1]"));
        match con {
            Some(r) => t = r,
            None if indice => return None,
            None => {}
        }
        t.trim_start().strip_prefix('=')?.trim_start().strip_prefix(abre)
    })
}

/// Los `key <NOMBRE> { … };` de un mapa: nombre y contenido.
fn teclas_del_mapa(mut t: &str) -> Vec<(&str, &str)> {
    let mut a = Vec::new();
    while let Some(i) = t.find("key") {
        t = &t[i + 3..];
        let r = t.trim_start();
        if r.len() == t.len() {
            continue;
        }
        let Some(r) = r.strip_prefix('<') else { continue };
        let Some((nombre, r)) = r.split_once('>') else { continue };
        if nombre.is_empty() || !nombre.chars().all(es_palabra) {
            continue;
        }
        let Some(r) = r.trim_start().strip_prefix('{') else { continue };
        let Some((dentro, sigue)) = r.split_once("};") else { continue };
        a.push((nombre, dentro));
        t = sigue;
    }
    a
}

fn de_xkb(k: &Keysyms, disposicion: &str, variante: &str) -> R<Option<Distribucion>> {
    let mut orden = Command::new("xkbcli");
    orden.args(["compile-keymap", "--rules", "evdev", "--model", "pc105", "--layout", disposicion]);
    if !variante.is_empty() {
        orden.args(["--variant", variante]);
    }
    let r = orden.output().map_err(|e| format!("xkbcli: {e}"))?;
    if !r.status.success() {
        eprintln!("xkbcli falla en {disposicion}({variante})");
        return Ok(None);
    }
    let salida = String::from_utf8(r.stdout)?;
    let cuerpo = &salida[salida.find("xkb_symbols").ok_or("xkbcli no dio xkb_symbols")?..];
    let nombre = match variante {
        "" => disposicion.to_string(),
        v => format!("{disposicion}({v})"),
    };
    let descripcion = ["name[Group1]", "name[1]"]
        .iter()
        .find_map(|c| asignado(cuerpo, c, false, '"'))
        .and_then(|t| t.split_once('"'))
        .map_or_else(|| nombre.clone(), |x| x.0.to_string());
    let mut d = Distribucion::nueva(nombre.clone(), nombre, descripcion);
    for (tecla, dentro) in teclas_del_mapa(cuerpo) {
        let lista = asignado(dentro, "symbols", true, '[').or_else(|| dentro.trim_start().strip_prefix('['));
        let Some((lista, _)) = lista.and_then(|t| t.split_once(']')) else { continue };
        let simbolos: Vec<&str> = lista.split(',').map(str::trim).collect();
        if tecla == "KPDL" && simbolos.iter().any(|s| matches!(*s, "KP_Separator" | "comma")) {
            d.banderas |= COMA_DECIMAL;
        }
        let Some(hid) = hid(tecla) else { continue };
        let mut niveles: Vec<u32> = simbolos.iter().map(|s| k.valor(s.trim_matches(['{', '}', ' ']))).collect();
        if tecla == "RALT" && niveles.first() == Some(&NIVEL3) {
            d.banderas |= CON_ALTGR;
        }
        // Lo que la tecla ya hace por sí misma no se anota.
        let propio = FUNCION | u32::from(if matches!(tecla, "MENU" | "COMP") { 0x65 } else { hid });
        if hid >= 0x39 && !matches!(hid, 0x64 | 0x85 | 0x87 | 0x88 | 0x89 | 0x8a | 0x8b | 0x90 | 0x91) {
            if niveles.first().is_none_or(|n| *n == propio || *n == 0) {
                continue;
            }
            niveles.truncate(1);
        }
        let tipo = asignado(dentro, "type", false, '"').and_then(|t| t.split_once('"')).map_or("", |x| x.0);
        let a = |i: usize| niveles.get(i).copied().unwrap_or(0);
        let mut banderas = 0;
        if tipo.contains("ALPHABETIC") && !tipo.contains("SEMIALPHABETIC") {
            banderas = CAPS_12 | if es_par_de_caja(a(2), a(3)) { CAPS_34 } else { 0 };
        } else if es_par_de_caja(a(0), a(1)) {
            banderas = CAPS_12 | if !tipo.contains("SEMI") && es_par_de_caja(a(2), a(3)) { CAPS_34 } else { 0 };
        }
        d.poner(hid, banderas, niveles);
    }
    Ok(Some(d))
}

/// `\u{XXXX}` de CLDR.
fn texto_cldr(t: &str) -> String {
    let mut a = String::new();
    let mut resto = t;
    while let Some(i) = resto.find("\\u{") {
        a.push_str(&resto[..i]);
        let h = hexas(&resto[i + 3..]);
        let c = u32::from_str_radix(h, 16).ok().and_then(char::from_u32);
        match c {
            Some(c) if resto[i + 3 + h.len()..].starts_with('}') => {
                a.push(c);
                resto = &resto[i + 4 + h.len()..];
            }
            _ => {
                a.push('\\');
                resto = &resto[i + 1..];
            }
        }
    }
    a.push_str(resto);
    a
}

/// Las cadenas de más de un carácter, numeradas en el orden en que aparecen.
#[derive(Default)]
struct Cadenas {
    lista: Vec<String>,
    numeros: HashMap<String, u32>,
}

impl Cadenas {
    fn numero(&mut self, t: &str) -> u32 {
        if let Some(n) = self.numeros.get(t) {
            return *n;
        }
        let n = self.lista.len() as u32;
        self.lista.push(t.to_string());
        self.numeros.insert(t.to_string(), n);
        n
    }
}

/// base, mayus, altgr, altgr_mayus y caps.
type Capas = [BTreeMap<u8, String>; 5];

fn de_cldr(ruta: &Path, cadenas: &mut Cadenas) -> R<Distribucion> {
    let raiz = xml::raiz(&leer(ruta)?).map_err(|e| format!("{}: {e}", ruta.display()))?;
    let base = ruta.file_stem().and_then(|n| n.to_str()).ok_or("nombre de archivo de CLDR")?;
    let nombres = raiz.de("names").flat_map(|n| n.de("name")).next();
    let mut d = Distribucion::nueva(
        format!("win:{}", base.replace("-t-k0-windows", "")),
        String::new(),
        nombres.and_then(|n| n.atributo("value")).unwrap_or(base).to_string(),
    );
    let mut capas: Capas = Default::default();
    let mut sin_muerta = HashSet::new();
    for mapa in raiz.de("keyMap") {
        let alternativas: Vec<&str> = mapa.atributo("modifiers").unwrap_or("").split_whitespace().collect();
        let capa = if alternativas.is_empty() {
            0
        } else if alternativas.contains(&"shift") {
            1
        } else if alternativas.contains(&"caps") {
            4
        } else if alternativas.iter().any(|x| x.starts_with("altR+shift")) {
            3
        } else if alternativas.iter().any(|x| matches!(*x, "altR+caps?" | "altR")) {
            2
        } else {
            continue;
        };
        for m in mapa.de("map") {
            let Some(hid) = m.atributo("iso").and_then(hid_iso) else { continue };
            let a = m.atributo("to").ok_or_else(|| format!("{}: <map> sin «to»", ruta.display()))?;
            capas[capa].insert(hid, texto_cldr(a));
            if m.atributo("transform") == Some("no") {
                sin_muerta.insert((capa, hid));
            }
        }
    }
    let mut reglas = Vec::new();
    for t in raiz.de("transforms").flat_map(|t| t.de("transform")) {
        let (Some(de), Some(a)) = (t.atributo("from"), t.atributo("to")) else {
            return Err(format!("{}: <transform> sin «from» o «to»", ruta.display()).into());
        };
        let (de, a): (Vec<char>, Vec<char>) = (texto_cldr(de).chars().collect(), texto_cldr(a).chars().collect());
        // Todas las de esta fuente son una muerta, una tecla y un carácter; si
        // aparece otra cosa, el formato tiene que crecer antes de convertirla.
        let (&[muerta, tecla], &[hecho]) = (de.as_slice(), a.as_slice()) else {
            return Err(format!("{}: transformación de {} a {} caracteres", ruta.display(), de.len(), a.len()).into());
        };
        reglas.push((muerta, tecla, hecho));
    }
    let muertas: HashSet<char> = reglas.iter().map(|r| r.0).collect();
    let usos: BTreeSet<u8> = capas.iter().flat_map(|c| c.keys().copied()).collect();
    for hid in usos {
        let mut valor = |capa: usize| {
            let Some(t) = capas[capa].get(&hid).filter(|t| !t.is_empty()) else { return 0 };
            let mut letras = t.chars();
            match (letras.next(), letras.next()) {
                (Some(c), None) if muertas.contains(&c) && !sin_muerta.contains(&(capa, hid)) => MUERTA | u32::from(c),
                (Some(c), None) => u32::from(c),
                _ => CADENA | cadenas.numero(t),
            }
        };
        let niveles = vec![valor(0), valor(1), valor(2), valor(3)];
        let (base, mayus, caps) = (capas[0].get(&hid), capas[1].get(&hid), capas[4].get(&hid));
        let fijas = caps.is_some_and(|c| !c.is_empty()) && caps == mayus && mayus != base;
        if niveles[2] != 0 || niveles[3] != 0 {
            d.banderas |= CON_ALTGR;
        }
        d.poner(hid, if fijas { CAPS_12 } else { 0 }, niveles);
    }
    d.componer = reglas.iter().map(|&(m, t, a)| [MUERTA | u32::from(m), u32::from(t), u32::from(a)]).collect();
    Ok(d)
}

fn u24(a: &mut Vec<u8>, v: u32) {
    a.extend_from_slice(&v.to_le_bytes()[..3]);
}

/// `distribuciones.nvt`.
pub fn distribuciones(k: &Keysyms, fuentes: &Path) -> R<Vec<u8>> {
    let mut cadenas = Cadenas::default();
    let mut todas = Vec::new();
    for (a, b) in nombres_xkb()? {
        todas.extend(de_xkb(k, &a, &b)?.filter(|d| !d.teclas.is_empty()));
    }
    let carpeta = fuentes.join("cldr/keyboards/windows");
    let mut archivos = Vec::new();
    for f in std::fs::read_dir(&carpeta).map_err(|e| format!("{}: {e}", carpeta.display()))? {
        archivos.push(f?.file_name().into_string().map_err(|n| format!("nombre ilegible: {n:?}"))?);
    }
    archivos.sort();
    for f in archivos.iter().filter(|f| f.ends_with(".xml") && *f != "_platform.xml") {
        let d = de_cldr(&carpeta.join(f), &mut cadenas)?;
        if !d.teclas.is_empty() {
            todas.push(d);
        }
    }
    let mut registros: Vec<Vec<u8>> = Vec::new();
    let mut indices: HashMap<Vec<u8>, usize> = HashMap::new();
    let mut cuerpo = Vec::new();
    for d in &todas {
        let mut suyas = Vec::new();
        for (hid, (banderas, niveles)) in &d.teclas {
            let mut r = vec![*hid, *banderas, niveles.len() as u8];
            niveles.iter().for_each(|v| u24(&mut r, *v));
            let n = *indices.entry(r.clone()).or_insert_with(|| {
                registros.push(r);
                registros.len() - 1
            });
            suyas.push(n);
        }
        let mut e = Vec::new();
        corta(&mut e, &d.nombre);
        corta(&mut e, &d.xkb);
        corta(&mut e, &d.descripcion);
        e.push(d.banderas);
        e.push(u8::try_from(suyas.len())?);
        for i in suyas {
            e.extend_from_slice(&u16_(i)?);
        }
        e.extend_from_slice(&u16_(d.componer.len())?);
        d.componer.iter().flatten().for_each(|v| u24(&mut e, *v));
        cuerpo.extend_from_slice(&u16_(e.len())?);
        cuerpo.extend_from_slice(&e);
    }
    let mut datos = b"NVT1".to_vec();
    datos.extend_from_slice(&u16_(registros.len())?);
    registros.iter().for_each(|r| datos.extend_from_slice(r));
    datos.extend_from_slice(&u16_(cadenas.lista.len())?);
    cadenas.lista.iter().for_each(|t| corta(&mut datos, t));
    datos.extend_from_slice(&u16_(todas.len())?);
    datos.extend_from_slice(&cuerpo);
    println!("distribuciones: {}, teclas distintas: {}", todas.len(), registros.len());
    Ok(datos)
}

/// Una línea del archivo Compose: sus teclas y lo que escriben.
fn regla(linea: &str) -> Option<(Vec<&str>, String)> {
    let mut t = linea.trim_start();
    let mut teclas = Vec::new();
    while let Some(r) = t.strip_prefix('<') {
        let (nombre, sigue) = r.split_once('>')?;
        if nombre.is_empty() || !nombre.chars().all(es_palabra) {
            return None;
        }
        teclas.push(nombre);
        t = sigue.trim_start();
    }
    let mut letras = t.strip_prefix(':')?.trim_start().strip_prefix('"')?.chars();
    let mut texto = String::new();
    loop {
        match letras.next()? {
            '"' => break,
            '\\' => texto.push(letras.next()?),
            c => texto.push(c),
        }
    }
    (!teclas.is_empty()).then_some((teclas, texto))
}

/// `componer.nvc`.
pub fn componer(k: &Keysyms) -> R<Vec<u8>> {
    let mut reglas = BTreeMap::new();
    for linea in leer("/usr/share/X11/locale/en_US.UTF-8/Compose")?.lines() {
        let Some((teclas, texto)) = regla(linea) else { continue };
        let mut letras = texto.chars();
        let (Some(c), None) = (letras.next(), letras.next()) else { continue };
        if !teclas.first().is_some_and(|t| t.starts_with("dead_") || *t == "Multi_key") {
            continue;
        }
        let valores: Vec<u32> = teclas.iter().map(|t| k.valor(t)).collect();
        if !valores.contains(&0) && valores.len() <= 7 {
            reglas.insert(valores, u32::from(c));
        }
    }
    let (mut cuerpo, mut desplazamientos) = (Vec::new(), Vec::new());
    for (teclas, hecho) in &reglas {
        desplazamientos.push(cuerpo.len());
        cuerpo.push(teclas.len() as u8);
        teclas.iter().for_each(|v| u24(&mut cuerpo, *v));
        u24(&mut cuerpo, *hecho);
    }
    let mut datos = b"NVC1".to_vec();
    datos.extend_from_slice(&u32_(desplazamientos.len())?);
    for d in desplazamientos {
        datos.extend_from_slice(&u32_(d)?);
    }
    datos.extend_from_slice(&cuerpo);
    Ok(datos)
}
