//! Los atajos de `[terminal_atajos]`, con modos y varias teclas seguidas, y los
//! botones de `[terminal_raton]`.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use entorno::ajustes::Ajustes;
use entorno::terminal::{Tecla, tecla};

const DE_FABRICA: [(&str, &str); 4] = [
    ("ctrl+mayus+c", "copiar"),
    ("ctrl+mayus+v", "pegar"),
    ("mayus+repag", "pagina_arriba"),
    ("mayus+avpag", "pagina_abajo"),
];

const MODIFICADORES: [&str; 4] = ["super", "ctrl", "alt", "mayus"];

pub fn nombre(t: &Tecla) -> Option<String> {
    let fijo = match t.codigo {
        _ if t.es_entrar() => "enter",
        tecla::TABULADOR => "tab",
        0x2c => "espacio",
        tecla::ESCAPE => "escape",
        tecla::RETROCESO => "retroceso",
        tecla::SUPRIMIR => "suprimir",
        tecla::INSERTAR => "insertar",
        tecla::INICIO => "inicio",
        tecla::FIN => "fin",
        tecla::RE_PAG => "repag",
        tecla::AV_PAG => "avpag",
        tecla::IZQUIERDA => "izquierda",
        tecla::DERECHA => "derecha",
        tecla::ARRIBA => "arriba",
        tecla::ABAJO => "abajo",
        0x46 => "imprimir",
        c @ 0x3a..=0x45 => return Some(format!("f{}", c - 0x39)),
        c @ 0x1e..=0x27 => return Some(format!("{}", (c - 0x1d) % 10)),
        _ => "",
    };
    if !fijo.is_empty() {
        return Some(String::from(fijo));
    }
    let nombre = match t.caracter? {
        '+' => "mas",
        '-' | '_' => "menos",
        '=' => "igual",
        ',' | '<' => "coma",
        '.' | '>' => "punto",
        '/' | '?' => "barra",
        '\\' | '|' => "contrabarra",
        '[' | '{' => "corchete_abre",
        ']' | '}' => "corchete_cierra",
        '`' | '~' => "acento_grave",
        ';' | ':' => "punto_y_coma",
        '\'' | '"' => "comilla",
        c if c.is_alphanumeric() => return Some(c.to_lowercase().collect()),
        _ => return None,
    };
    Some(String::from(nombre))
}

fn combinacion(t: &Tecla) -> Option<String> {
    let mut s = String::new();
    for (si, m) in [t.superior, t.ctrl, t.alt, t.mayus].into_iter().zip(MODIFICADORES) {
        if si {
            s.push_str(m);
            s.push('+');
        }
    }
    s.push_str(&nombre(t)?);
    Some(s)
}

/// Deja una combinación escrita como la arma `combinacion`, con `mod` puesto.
fn ordenar(c: &str, el_mod: &str) -> String {
    let partes: Vec<&str> = c.split('+').collect();
    let Some((tecla, antes)) = partes.split_last() else { return String::new() };
    let mut hay = [false; 4];
    for m in antes.iter().flat_map(|m| if *m == "mod" { el_mod.split('+').collect() } else { alloc::vec![*m] }) {
        if let Some(i) = MODIFICADORES.iter().position(|x| *x == m) {
            hay[i] = true;
        }
    }
    let mut s = String::new();
    for (si, m) in hay.into_iter().zip(MODIFICADORES) {
        if si {
            s.push_str(m);
            s.push('+');
        }
    }
    s.push_str(tecla);
    s
}

/// Qué pasó con una tecla.
pub enum Atajo {
    /// No es de nadie: va al programa.
    Nada,
    /// Falta el resto de la combinación, o el modo se la queda.
    Espera,
    Accion(String),
}

#[derive(Default)]
pub struct Atajos {
    /// Por modo (`""` = el normal): secuencia → acción.
    modos: BTreeMap<String, BTreeMap<String, String>>,
    botones: BTreeMap<String, String>,
    alias: BTreeMap<String, String>,
    raton_de_fabrica: bool,
    el_mod: String,
    plazo_ms: u64,
    pub modo: String,
    /// Lo tecleado de una secuencia y cuándo vence.
    pendiente: (String, u64),
}

impl Atajos {
    /// `pares` son todos los de la configuración.
    pub fn leer(a: &Ajustes, pares: &[(String, String)]) -> Atajos {
        let mut s = Atajos {
            raton_de_fabrica: a.si("terminal.raton_de_fabrica", true),
            el_mod: String::from(a.texto("terminal.mod").unwrap_or("ctrl+mayus")),
            plazo_ms: a.entero("terminal.atajos_plazo", 2000).clamp(100, 60_000) as u64,
            ..Atajos::default()
        };
        let normal = s.modos.entry(String::new()).or_default();
        if a.si("terminal.atajos_de_fabrica", true) {
            normal.extend(DE_FABRICA.iter().map(|(k, v)| (String::from(*k), String::from(*v))));
        }
        for (clave, valor) in pares {
            let Some((cabecera, corto)) = clave.rsplit_once('.') else { continue };
            let (tipo, objeto) = cabecera.split_once('.').unwrap_or((cabecera, ""));
            match tipo {
                "terminal_atajos" => {
                    let teclas: Vec<String> = corto.split("__").map(|c| ordenar(c, &s.el_mod)).collect();
                    let modo = s.modos.entry(String::from(objeto)).or_default();
                    if valor == "nada" {
                        modo.remove(&teclas.join("__"));
                    } else {
                        modo.insert(teclas.join("__"), valor.clone());
                    }
                }
                "terminal_raton" => drop(s.botones.insert(ordenar(corto, &s.el_mod), valor.clone())),
                "terminal_alias" => drop(s.alias.insert(String::from(corto), valor.clone())),
                _ => {}
            }
        }
        s
    }

    /// La acción con los alias deshechos.
    pub fn desplegar<'a>(&'a self, accion: &'a str) -> &'a str {
        self.alias.get(accion).map_or(accion, String::as_str)
    }

    /// `ahora` en milisegundos.
    pub fn tecla(&mut self, t: &Tecla, ahora: u64) -> Atajo {
        let Some(c) = combinacion(t) else { return Atajo::Nada };
        if ahora > self.pendiente.1 {
            self.pendiente.0.clear();
        }
        let junto = if self.pendiente.0.is_empty() { c.clone() } else { format!("{}__{}", self.pendiente.0, c) };
        let Some(modo) = self.modos.get(&self.modo) else {
            self.modo.clear();
            return Atajo::Nada;
        };
        let era_secuencia = !self.pendiente.0.is_empty();
        self.pendiente.0.clear();
        if let Some(a) = modo.get(&junto) {
            return Atajo::Accion(a.clone());
        }
        let prefijo = format!("{}__", junto);
        if modo.range(prefijo.clone()..).next().is_some_and(|x| x.0.starts_with(&prefijo)) {
            self.pendiente = (junto, ahora + self.plazo_ms);
            return Atajo::Espera;
        }
        if !self.modo.is_empty() {
            if t.codigo == tecla::ESCAPE {
                self.modo.clear();
            }
            return Atajo::Espera;
        }
        // Una secuencia que no llegó a nada se traga su última tecla.
        if era_secuencia { Atajo::Espera } else { Atajo::Nada }
    }

    /// Lo que hace un botón: `boton` es `izquierdo`, `medio` o `derecho`;
    /// `que`, `""`, `_doble`, `_triple` o `_soltar`.
    pub fn boton(&self, mods: [bool; 3], boton: &str, que: &str, capturado: bool) -> Option<&str> {
        let [ctrl, alt, mayus] = mods;
        let mut s = String::new();
        for (si, m) in [(ctrl, "ctrl+"), (alt, "alt+"), (mayus, "mayus+")] {
            if si {
                s.push_str(m);
            }
        }
        s.push_str(boton);
        s.push_str(que);
        if capturado {
            s.push_str("_capturado");
        }
        if let Some(a) = self.botones.get(&s) {
            return (a != "nada").then_some(a.as_str());
        }
        // Lo de siempre: el izquierdo elige, también con mayús aunque el
        // programa pida el ratón.
        (self.raton_de_fabrica && boton == "izquierdo" && que.is_empty() && (!capturado || mayus)).then_some("elegir normal")
    }
}
