//! Las claves `teclado.*` de la configuración. Un valor que no vale se queda con
//! el de fábrica: quien lo escribe ya recibió el problema de `configuracion`.

use alloc::string::String;
use alloc::vec::Vec;

use crate::especiales::{self, Accion};

/// Lo que hace una tecla física.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Papel {
    /// Como la tecla de ese uso HID.
    Tecla(u16),
    /// AltGr: el tercer nivel.
    Nivel3,
    Nivel5,
    Componer,
    Nada,
}

/// Con qué se cambia de distribución o de método.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Atajo {
    SuperEspacio,
    CtrlEspacio,
    AltMayus,
    CtrlMayus,
    AltGrMayus,
    BloqMayus,
    Ninguno,
}

pub const ATAJOS: [&str; 7] = ["super+espacio", "ctrl+espacio", "alt+mayus", "ctrl+mayus", "alt_gr+mayus", "bloq_mayus", "ninguno"];
pub const COMPONER: [&str; 6] = ["ninguna", "alt_der", "ctrl_der", "menu", "bloq_mayus", "super_der"];
pub const BLOQ_MAYUS: [&str; 5] = ["bloq_mayus", "control", "escape", "retroceso", "ninguno"];
pub const FISICOS: [&str; 5] = ["automatico", "ansi", "iso", "abnt", "jis"];

/// Las claves de la configuración que cambian cómo se teclea.
pub const CLAVES: [&str; 14] = [
    "teclado.distribucion", "teclado.distribuciones", "teclado.metodo", "teclado.activa", "teclado.cambiar_con",
    "teclado.bloq_mayus", "teclado.componer", "teclado.reasignar", "teclado.especiales", "teclado.repeticion_espera",
    "teclado.repeticion_ritmo", "teclado.pegajosas", "teclado.lentas_ms", "teclado.rebote_ms",
];

/// Las de fábrica: las de los servicios de entrada.
pub const ESPERA_MS: u32 = 500;
pub const RITMO: u32 = 30;

/// Nombres de tecla para reasignar, con su uso HID.
const NOMBRES: &[(&str, u16)] = &[
    ("bloq_mayus", 0x39), ("escape", 0x29), ("retroceso", 0x2a), ("tabulador", 0x2b), ("entrar", 0x28), ("espacio", 0x2c),
    ("suprimir", 0x4c), ("insertar", 0x49), ("inicio", 0x4a), ("fin", 0x4d), ("repag", 0x4b), ("avpag", 0x4e),
    ("derecha", 0x4f), ("izquierda", 0x50), ("abajo", 0x51), ("arriba", 0x52), ("imprimir", 0x46), ("bloq_despl", 0x47),
    ("pausa", 0x48), ("bloq_num", 0x53), ("menu", 0x65), ("ctrl_izq", 0xe0), ("mayus_izq", 0xe1), ("alt_izq", 0xe2),
    ("super_izq", 0xe3), ("ctrl_der", 0xe4), ("mayus_der", 0xe5), ("alt_der", 0xe6), ("super_der", 0xe7),
    ("menor", 0x64), ("barra_invertida", 0x31),
];

/// Una tecla por su nombre, una letra, un dígito, `f1` a `f24` o `0xNN`.
pub fn tecla(nombre: &str) -> Option<u16> {
    let n = nombre.trim();
    if let Some(t) = NOMBRES.iter().find(|x| x.0 == n) {
        return Some(t.1);
    }
    if let Some(h) = n.strip_prefix("0x") {
        return u16::from_str_radix(h, 16).ok().filter(|v| (4..=0xe7).contains(v));
    }
    let mut c = n.chars();
    match (c.next()?, c.as_str()) {
        (c @ 'a'..='z', "") => Some(4 + c as u16 - 'a' as u16),
        (c @ '1'..='9', "") => Some(0x1e + c as u16 - '1' as u16),
        ('0', "") => Some(0x27),
        ('f', r) => match r.parse::<u16>().ok()? {
            k @ 1..=12 => Some(0x39 + k),
            k @ 13..=24 => Some(0x68 + k - 13),
            _ => None,
        },
        _ => None,
    }
}

fn papel(nombre: &str) -> Option<Papel> {
    Some(match nombre.trim() {
        "altgr" => Papel::Nivel3,
        "nivel5" => Papel::Nivel5,
        "componer" => Papel::Componer,
        "nada" => Papel::Nada,
        n => Papel::Tecla(tecla(n)?),
    })
}

/// `bloq_mayus=escape, alt_der=ctrl_der`. Devuelve también lo que no se entendió.
pub fn reasignaciones(texto: &str) -> (Vec<(u16, Papel)>, Vec<String>) {
    let (mut bien, mut mal) = (Vec::new(), Vec::new());
    for parte in texto.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        match parte.split_once('=').and_then(|(a, b)| Some((tecla(a)?, papel(b)?))) {
            Some(r) => bien.push(r),
            None => mal.push(String::from(parte)),
        }
    }
    (bien, mal)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Opciones {
    pub distribucion: String,
    /// Las demás entre las que se cambia.
    pub distribuciones: Vec<String>,
    pub metodos: Vec<String>,
    /// La que está puesta, si se cambió con el atajo.
    pub activa: String,
    pub cambiar_con: Atajo,
    pub reasignar: Vec<(u16, Papel)>,
    pub especiales: Vec<(&'static str, Accion)>,
    pub espera_ms: u32,
    /// Repeticiones por segundo; 0, ninguna.
    pub ritmo: u32,
    pub pegajosas: bool,
    pub lentas_ms: u32,
    pub rebote_ms: u32,
}

impl Default for Opciones {
    fn default() -> Opciones {
        Opciones {
            distribucion: String::from("latinoamericano"),
            distribuciones: Vec::new(),
            metodos: Vec::new(),
            activa: String::new(),
            cambiar_con: Atajo::SuperEspacio,
            reasignar: Vec::new(),
            especiales: Vec::new(),
            espera_ms: ESPERA_MS,
            ritmo: RITMO,
            pegajosas: false,
            lentas_ms: 0,
            rebote_ms: 0,
        }
    }
}

fn lista(v: &str) -> Vec<String> {
    v.split(',').map(str::trim).filter(|t| !t.is_empty()).map(String::from).collect()
}

impl Opciones {
    /// De los pares `clave, valor` de la configuración; las que no son de
    /// `teclado.` no cuentan.
    pub fn de<'a>(pares: impl IntoIterator<Item = (&'a str, &'a str)>) -> Opciones {
        let mut o = Opciones::default();
        let (mut bloq, mut componer) = (None, None);
        for (clave, v) in pares {
            let Some(clave) = clave.strip_prefix("teclado.") else { continue };
            let v = v.trim();
            let numero = |tope: u32, fabrica: u32| v.parse::<u32>().map_or(fabrica, |n| n.min(tope));
            match clave {
                "distribucion" if !v.is_empty() => o.distribucion = String::from(v),
                "distribuciones" => o.distribuciones = lista(v),
                "metodo" => o.metodos = lista(v),
                "activa" => o.activa = String::from(v),
                "cambiar_con" => {
                    let atajos = [Atajo::SuperEspacio, Atajo::CtrlEspacio, Atajo::AltMayus, Atajo::CtrlMayus, Atajo::AltGrMayus, Atajo::BloqMayus, Atajo::Ninguno];
                    if let Some(a) = ATAJOS.iter().position(|a| *a == v).and_then(|i| atajos.get(i)) {
                        o.cambiar_con = *a;
                    }
                }
                "bloq_mayus" => {
                    bloq = match v {
                        "control" => Some(Papel::Tecla(0xe0)),
                        "escape" => Some(Papel::Tecla(0x29)),
                        "retroceso" => Some(Papel::Tecla(0x2a)),
                        "ninguno" => Some(Papel::Nada),
                        _ => None,
                    }
                }
                "componer" => {
                    componer = match v {
                        "alt_der" => Some(0xe6),
                        "ctrl_der" => Some(0xe4),
                        "menu" => Some(0x65),
                        "bloq_mayus" => Some(0x39),
                        "super_der" => Some(0xe7),
                        _ => None,
                    }
                }
                "reasignar" => o.reasignar = reasignaciones(v).0,
                "especiales" => o.especiales = especiales::cambios(v).0,
                "repeticion_espera" => o.espera_ms = numero(3000, ESPERA_MS).max(100),
                "repeticion_ritmo" => o.ritmo = numero(100, RITMO),
                "pegajosas" => o.pegajosas = v == "si",
                "lentas_ms" => o.lentas_ms = numero(5000, 0),
                "rebote_ms" => o.rebote_ms = numero(5000, 0),
                _ => {}
            }
        }
        // Lo escrito en `reasignar` manda sobre las claves sueltas.
        for extra in [bloq.map(|p| (0x39, p)), componer.map(|c| (c, Papel::Componer))].into_iter().flatten() {
            if !o.reasignar.iter().any(|r| r.0 == extra.0) {
                o.reasignar.push(extra);
            }
        }
        o
    }

    /// La acción de la tecla especial de ese nombre.
    pub fn accion(&self, nombre: &str) -> Accion {
        if let Some(c) = self.especiales.iter().rev().find(|e| e.0 == nombre) {
            return c.1.clone();
        }
        especiales::TECLAS.iter().find(|t| t.0 == nombre).and_then(|t| Accion::leer(t.1)).unwrap_or(Accion::Nada)
    }
}
