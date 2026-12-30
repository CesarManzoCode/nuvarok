//! Lo que se cuenta del escritorio a quien pregunta desde fuera: cómo se escribe una
//! respuesta (texto o JSON) y qué sucesos salen de comparar cómo estaba con cómo está.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use entorno::ventanas::{SucesoDelEscritorio, json};

/// Una respuesta, sin forma todavía.
#[derive(Clone, Debug, PartialEq)]
pub enum Dato {
    Nada,
    Si(bool),
    Numero(i64),
    Texto(String),
    Lista(Vec<Dato>),
    Objeto(Vec<(&'static str, Dato)>),
}

impl From<bool> for Dato {
    fn from(v: bool) -> Dato {
        Dato::Si(v)
    }
}

impl From<i32> for Dato {
    fn from(v: i32) -> Dato {
        Dato::Numero(i64::from(v))
    }
}

impl From<u32> for Dato {
    fn from(v: u32) -> Dato {
        Dato::Numero(i64::from(v))
    }
}

impl From<usize> for Dato {
    fn from(v: usize) -> Dato {
        Dato::Numero(v as i64)
    }
}

impl From<&str> for Dato {
    fn from(v: &str) -> Dato {
        Dato::Texto(String::from(v))
    }
}

impl From<String> for Dato {
    fn from(v: String) -> Dato {
        Dato::Texto(v)
    }
}

impl<T: Into<Dato>> From<Option<T>> for Dato {
    fn from(v: Option<T>) -> Dato {
        v.map_or(Dato::Nada, Into::into)
    }
}

impl<T: Into<Dato>> From<Vec<T>> for Dato {
    fn from(v: Vec<T>) -> Dato {
        Dato::Lista(v.into_iter().map(Into::into).collect())
    }
}

impl Dato {
    pub fn json(&self, en: &mut String) {
        match self {
            Dato::Nada => en.push_str("null"),
            Dato::Si(v) => en.push_str(if *v { "true" } else { "false" }),
            Dato::Numero(n) => en.push_str(&n.to_string()),
            Dato::Texto(t) => json(t, en),
            Dato::Lista(l) => {
                en.push('[');
                for (i, d) in l.iter().enumerate() {
                    if i > 0 {
                        en.push(',');
                    }
                    d.json(en);
                }
                en.push(']');
            }
            Dato::Objeto(l) => {
                en.push('{');
                for (i, (k, d)) in l.iter().enumerate() {
                    if i > 0 {
                        en.push(',');
                    }
                    json(k, en);
                    en.push(':');
                    d.json(en);
                }
                en.push('}');
            }
        }
    }

    /// Lo que cabe en un renglón; `None` si lleva algo dentro.
    fn corto(&self) -> Option<String> {
        Some(match self {
            Dato::Nada => String::from("-"),
            Dato::Si(v) => String::from(if *v { "si" } else { "no" }),
            Dato::Numero(n) => n.to_string(),
            // Un título con saltos no puede fingir otros renglones.
            Dato::Texto(t) => t.chars().map(|c| if c.is_control() { ' ' } else { c }).collect(),
            Dato::Lista(l) => {
                let partes: Option<Vec<String>> = l.iter().map(|d| if matches!(d, Dato::Objeto(_)) { None } else { d.corto() }).collect();
                partes?.join(" ")
            }
            Dato::Objeto(_) => return None,
        })
    }

    /// Para leerlo una persona: un renglón por dato y una línea en blanco entre los
    /// de una lista.
    pub fn texto(&self, hondo: usize, en: &mut String) {
        let sangria = |en: &mut String| (0..hondo).for_each(|_| en.push_str("  "));
        match self {
            Dato::Objeto(l) => {
                for (k, d) in l {
                    sangria(en);
                    en.push_str(k);
                    match d.corto() {
                        Some(t) => {
                            en.push_str(": ");
                            en.push_str(&t);
                            en.push('\n');
                        }
                        None => {
                            en.push_str(":\n");
                            d.texto(hondo + 1, en);
                        }
                    }
                }
            }
            Dato::Lista(l) => {
                for (i, d) in l.iter().enumerate() {
                    if i > 0 && matches!(d, Dato::Objeto(_)) {
                        en.push('\n');
                    }
                    d.texto(hondo, en);
                }
            }
            _ => {
                sangria(en);
                en.push_str(&self.corto().unwrap_or_default());
                en.push('\n');
            }
        }
    }
}

/// Los nombres de los sucesos, para decir cuál no existe.
pub const SUCESOS: [&str; 35] = [
    "espacio",
    "pantalla_activa",
    "ventana_activa",
    "completa",
    "maximizada",
    "pantalla_nueva",
    "pantalla_se_fue",
    "espacio_nuevo",
    "espacio_se_fue",
    "espacio_a_pantalla",
    "espacio_nombrado",
    "especial",
    "teclado",
    "ventana_abierta",
    "ventana_cerrada",
    "ventana_matada",
    "ventana_movida",
    "programa",
    "capa_abierta",
    "capa_cerrada",
    "modo",
    "flotante",
    "urgente",
    "titulo",
    "grupo",
    "grupo_deshecho",
    "grupo_entra",
    "grupo_sale",
    "grupos_ignorar_bloqueo",
    "grupos_bloqueados",
    "configuracion",
    "fijada",
    "minimizada",
    "bloqueo",
    "propio",
];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeVentana {
    pub id: u32,
    pub programa: String,
    pub titulo: String,
    pub espacio: String,
    /// Completa, maximizada, flotante, fijada, minimizada y urgente.
    pub estados: [bool; 6],
    pub grupo: Option<u32>,
}

/// Cómo está el escritorio, de lo que da sucesos.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Foto {
    pub ventanas: Vec<DeVentana>,
    /// Nombre, rótulo y pantalla.
    pub espacios: Vec<(String, String, String)>,
    /// Nombre, espacio que muestra y el especial que tiene encima.
    pub pantallas: Vec<(String, String, String)>,
    pub activa: usize,
    pub foco: Option<u32>,
    pub modo: String,
    pub teclado: String,
    pub capas: Vec<String>,
    pub grupos_bloqueados: bool,
    pub grupos_ignorar: bool,
    pub bloqueada: bool,
    /// Cuántas veces se ha aplicado la configuración.
    pub configuracion: u64,
}

pub fn suceso(nombre: &str, datos: &[(&str, &str)]) -> SucesoDelEscritorio {
    SucesoDelEscritorio { nombre: String::from(nombre), datos: datos.iter().map(|(k, v)| (String::from(*k), String::from(*v))).collect() }
}

fn si(v: bool) -> &'static str {
    if v { "si" } else { "no" }
}

/// Lo que pasó entre una foto y la otra.
pub fn diferencias(antes: &Foto, ahora: &Foto) -> Vec<SucesoDelEscritorio> {
    let mut l = Vec::new();
    let mut dar = |nombre: &str, datos: &[(&str, &str)]| l.push(suceso(nombre, datos));
    if antes.configuracion != ahora.configuracion {
        dar("configuracion", &[]);
    }
    for p in antes.pantallas.iter().filter(|p| !ahora.pantallas.iter().any(|q| q.0 == p.0)) {
        dar("pantalla_se_fue", &[("pantalla", &p.0)]);
    }
    for p in ahora.pantallas.iter().filter(|p| !antes.pantallas.iter().any(|q| q.0 == p.0)) {
        dar("pantalla_nueva", &[("pantalla", &p.0)]);
    }
    for e in ahora.espacios.iter() {
        match antes.espacios.iter().find(|x| x.0 == e.0) {
            None => dar("espacio_nuevo", &[("espacio", &e.0), ("nombre", &e.1)]),
            Some(x) => {
                if x.1 != e.1 {
                    dar("espacio_nombrado", &[("espacio", &e.0), ("nombre", &e.1)]);
                }
                if x.2 != e.2 {
                    dar("espacio_a_pantalla", &[("espacio", &e.0), ("nombre", &e.1), ("pantalla", &e.2)]);
                }
            }
        }
    }
    for v in &ahora.ventanas {
        let id = v.id.to_string();
        let Some(a) = antes.ventanas.iter().find(|a| a.id == v.id) else {
            dar("ventana_abierta", &[("ventana", &id), ("espacio", &v.espacio), ("programa", &v.programa), ("titulo", &v.titulo)]);
            continue;
        };
        if a.espacio != v.espacio {
            dar("ventana_movida", &[("ventana", &id), ("espacio", &v.espacio)]);
        }
        if a.programa != v.programa {
            dar("programa", &[("ventana", &id), ("programa", &v.programa)]);
        }
        if a.titulo != v.titulo {
            dar("titulo", &[("ventana", &id), ("titulo", &v.titulo)]);
        }
        for (i, nombre) in ["completa", "maximizada", "flotante", "fijada", "minimizada", "urgente"].iter().enumerate() {
            if a.estados[i] != v.estados[i] {
                dar(nombre, &[("ventana", &id), ("si", si(v.estados[i]))]);
            }
        }
        if a.grupo != v.grupo {
            if let Some(g) = a.grupo {
                dar("grupo_sale", &[("ventana", &id), ("grupo", &g.to_string())]);
            }
            if let Some(g) = v.grupo {
                dar("grupo_entra", &[("ventana", &id), ("grupo", &g.to_string())]);
            }
        }
    }
    for v in antes.ventanas.iter().filter(|v| !ahora.ventanas.iter().any(|a| a.id == v.id)) {
        dar("ventana_cerrada", &[("ventana", &v.id.to_string())]);
    }
    let grupos = |f: &Foto| {
        let mut g: Vec<u32> = f.ventanas.iter().filter_map(|v| v.grupo).collect();
        g.sort_unstable();
        g.dedup();
        g
    };
    let (viejos, nuevos) = (grupos(antes), grupos(ahora));
    for (nombre, estos, otros, foto) in [("grupo", &nuevos, &viejos, ahora), ("grupo_deshecho", &viejos, &nuevos, antes)] {
        for g in estos.iter().filter(|g| !otros.contains(g)) {
            let suyas: Vec<String> = foto.ventanas.iter().filter(|v| v.grupo == Some(*g)).map(|v| v.id.to_string()).collect();
            dar(nombre, &[("grupo", &g.to_string()), ("ventanas", &suyas.join(","))]);
        }
    }
    for e in antes.espacios.iter().filter(|e| !ahora.espacios.iter().any(|x| x.0 == e.0)) {
        dar("espacio_se_fue", &[("espacio", &e.0), ("nombre", &e.1)]);
    }
    for p in &ahora.pantallas {
        let Some(a) = antes.pantallas.iter().find(|a| a.0 == p.0) else { continue };
        if a.1 != p.1 {
            dar("espacio", &[("espacio", &p.1), ("pantalla", &p.0)]);
        }
        if a.2 != p.2 {
            dar("especial", &[("espacio", &p.2), ("pantalla", &p.0)]);
        }
    }
    let activa = |f: &Foto| f.pantallas.get(f.activa).cloned().unwrap_or_default();
    let (de, a) = (activa(antes), activa(ahora));
    if de.0 != a.0 {
        dar("pantalla_activa", &[("pantalla", &a.0), ("espacio", &a.1)]);
    }
    if antes.foco != ahora.foco {
        let v = ahora.foco.and_then(|f| ahora.ventanas.iter().find(|v| v.id == f)).cloned().unwrap_or_default();
        let id = if v.id == 0 { String::new() } else { v.id.to_string() };
        dar("ventana_activa", &[("ventana", &id), ("programa", &v.programa), ("titulo", &v.titulo)]);
    }
    for c in antes.capas.iter().filter(|c| !ahora.capas.contains(c)) {
        dar("capa_cerrada", &[("capa", c)]);
    }
    for c in ahora.capas.iter().filter(|c| !antes.capas.contains(c)) {
        dar("capa_abierta", &[("capa", c)]);
    }
    if antes.modo != ahora.modo {
        dar("modo", &[("modo", &ahora.modo)]);
    }
    if antes.teclado != ahora.teclado {
        dar("teclado", &[("distribucion", &ahora.teclado)]);
    }
    for (nombre, a, b) in [
        ("grupos_bloqueados", antes.grupos_bloqueados, ahora.grupos_bloqueados),
        ("grupos_ignorar_bloqueo", antes.grupos_ignorar, ahora.grupos_ignorar),
        ("bloqueo", antes.bloqueada, ahora.bloqueada),
    ] {
        if a != b {
            dar(nombre, &[("si", si(b))]);
        }
    }
    l
}
