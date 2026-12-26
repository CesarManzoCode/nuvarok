//! Los monitores para quien los configura: `pantalla.monitores` (cómo quiere la
//! persona cada uno) y lo que `sistema` cuenta de los que hay
//! (`sistema::orden::PANTALLAS`).
//!
//! `pantalla.monitores` es una lista separada por comas. Cada elemento es el nombre
//! del monitor (`HDMI-1`, o `aparato/HDMI-1` si dos gráficas tienen uno igual) y sus
//! opciones, separadas por espacios:
//!
//! `HDMI-1 lugar=izquierda escala=150, DP-2 giro=90 modo=2560x1440@144`

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use biblioteca::Error;

use crate::codec::{Escritor, Lector};

/// Clave con la lista.
pub const CLAVE_MONITORES: &str = "pantalla.monitores";
/// Clave con el monitor principal: `automatico` o su nombre, como en la lista.
pub const CLAVE_PRINCIPAL: &str = "pantalla.principal";
/// Clave con la gráfica principal: `automatica` o el nombre de su aparato.
pub const CLAVE_GRAFICA: &str = "pantalla.grafica";
/// Clave de las gráficas que no son la principal: `encendida` o `apagada`.
pub const CLAVE_DEDICADA: &str = "pantalla.dedicada";

/// Dónde va un monitor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Lugar {
    /// A la derecha del último.
    #[default]
    Automatico,
    /// Pegado al monitor principal o a los que ya estén de ese lado.
    Izquierda,
    Derecha,
    Arriba,
    Abajo,
    /// Su esquina, en puntos desde la del monitor principal.
    En(i32, i32),
}

const LADOS: [(&str, Lugar); 5] = [
    ("automatico", Lugar::Automatico),
    ("izquierda", Lugar::Izquierda),
    ("derecha", Lugar::Derecha),
    ("arriba", Lugar::Arriba),
    ("abajo", Lugar::Abajo),
];

/// Lo más lejos que puede quedar una esquina.
const LEJOS: i32 = 65_536;

/// Un modo pedido: ancho, alto y cuadros por segundo.
pub type ModoPedido = (u32, u32, u32);

/// Cómo quiere la persona un monitor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preferencia {
    pub nombre: String,
    pub apagado: bool,
    /// `None`: el que prefiera el monitor.
    pub modo: Option<ModoPedido>,
    pub lugar: Lugar,
    /// Porcentaje: con 200 todo mide el doble.
    pub escala: u32,
    /// Grados hacia la derecha: 0, 90, 180 o 270.
    pub giro: u32,
    /// Bits por color; 0, los que convenga.
    pub bits: u32,
    pub hdr: bool,
    /// Frecuencia variable.
    pub variable: bool,
}

impl Preferencia {
    pub fn nueva(nombre: &str) -> Preferencia {
        Preferencia {
            nombre: String::from(nombre),
            apagado: false,
            modo: None,
            lugar: Lugar::Automatico,
            escala: 100,
            giro: 0,
            bits: 0,
            hdr: false,
            variable: false,
        }
    }

    /// Si habla de ese monitor.
    pub fn es_de(&self, aparato: &str, monitor: &str) -> bool {
        nombra(&self.nombre, aparato, monitor)
    }
}

/// Si `nombre` (`HDMI-1` o `aparato/HDMI-1`) es el de ese monitor.
pub fn nombra(nombre: &str, aparato: &str, monitor: &str) -> bool {
    match nombre.rsplit_once('/') {
        Some((a, m)) => a == aparato && m == monitor,
        None => nombre == monitor,
    }
}

/// `1920x1080@60`, con el `@60` opcional.
pub fn modo(texto: &str) -> Option<ModoPedido> {
    let (medida, ritmo) = texto.split_once('@').unwrap_or((texto, "60"));
    let (ancho, alto) = medida.split_once('x')?;
    let (ancho, alto, ritmo): ModoPedido = (ancho.parse().ok()?, alto.parse().ok()?, ritmo.parse().ok()?);
    ((320..=16384).contains(&ancho) && (200..=16384).contains(&alto) && (1..=1000).contains(&ritmo)).then_some((ancho, alto, ritmo))
}

fn lugar(texto: &str) -> Option<Lugar> {
    if let Some(l) = LADOS.iter().find(|l| l.0 == texto) {
        return Some(l.1);
    }
    let (x, y) = texto.split_once(':')?;
    let punto = |t: &str| t.parse::<i32>().ok().filter(|v| (-LEJOS..=LEJOS).contains(v));
    Some(Lugar::En(punto(x)?, punto(y)?))
}

fn si_o_no(texto: &str) -> Option<bool> {
    match texto {
        "si" | "sí" => Some(true),
        "no" => Some(false),
        _ => None,
    }
}

fn una(texto: &str) -> Result<Preferencia, String> {
    let mut partes = texto.split_whitespace();
    let nombre = partes.next().unwrap_or("");
    let bueno = nombre.len() <= 64 && nombre.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.:/".contains(&b));
    if nombre.is_empty() || !bueno {
        return Err(format!("«{}» no es el nombre de un monitor", texto.trim()));
    }
    let mut p = Preferencia::nueva(nombre);
    for parte in partes {
        let mala = || format!("«{}» no se entiende en «{}»", parte, nombre);
        let (opcion, valor) = parte.split_once('=').ok_or_else(mala)?;
        let numero = |validos: &[u32]| valor.parse::<u32>().ok().filter(|n| validos.contains(n)).ok_or_else(mala);
        match opcion {
            "apagado" => p.apagado = si_o_no(valor).ok_or_else(mala)?,
            "modo" => p.modo = if valor == "automatico" { None } else { Some(modo(valor).ok_or_else(mala)?) },
            "lugar" => p.lugar = lugar(valor).ok_or_else(mala)?,
            "escala" => p.escala = valor.parse::<u32>().ok().filter(|n| (50..=400).contains(n)).ok_or_else(mala)?,
            "giro" => p.giro = numero(&[0, 90, 180, 270])?,
            "bits" => p.bits = numero(&[0, 6, 8, 10, 12, 16])?,
            "hdr" => p.hdr = si_o_no(valor).ok_or_else(mala)?,
            "variable" => p.variable = si_o_no(valor).ok_or_else(mala)?,
            _ => return Err(mala()),
        }
    }
    Ok(p)
}

/// Lo que dice `pantalla.monitores`; `Err` dice qué no se entendió.
pub fn leer(texto: &str) -> Result<Vec<Preferencia>, String> {
    let mut lista: Vec<Preferencia> = Vec::new();
    for t in texto.split(',').filter(|t| !t.trim().is_empty()) {
        let p = una(t)?;
        if lista.iter().any(|x| x.nombre == p.nombre) {
            return Err(format!("«{}» está dos veces", p.nombre));
        }
        lista.push(p);
    }
    Ok(lista)
}

/// En su forma canónica: solo lo que no es de fábrica.
pub fn escribir(lista: &[Preferencia]) -> String {
    let todos: Vec<String> = lista
        .iter()
        .map(|p| {
            let mut s = p.nombre.clone();
            let mut poner = |que: &str, valor: String| {
                s.push(' ');
                s.push_str(que);
                s.push('=');
                s.push_str(&valor);
            };
            if p.apagado {
                poner("apagado", String::from("si"));
            }
            if let Some((ancho, alto, ritmo)) = p.modo {
                poner("modo", format!("{}x{}@{}", ancho, alto, ritmo));
            }
            match p.lugar {
                Lugar::Automatico => {}
                Lugar::En(x, y) => poner("lugar", format!("{}:{}", x, y)),
                lado => poner("lugar", String::from(nombre_de_lado(lado))),
            }
            for (que, valor, fabrica) in [("escala", p.escala, 100), ("giro", p.giro, 0), ("bits", p.bits, 0)] {
                if valor != fabrica {
                    poner(que, valor.to_string());
                }
            }
            for (que, si) in [("hdr", p.hdr), ("variable", p.variable)] {
                if si {
                    poner(que, String::from("si"));
                }
            }
            s
        })
        .collect();
    todos.join(", ")
}

/// Cómo se llama un lugar; de uno exacto, `exacto`.
pub fn nombre_de_lado(l: Lugar) -> &'static str {
    LADOS.iter().find(|x| x.1 == l).map_or("exacto", |x| x.0)
}

// --- Lo que hay ---------------------------------------------------------------------------

/// Bits de `Grafica::es`.
pub mod grafica {
    pub const PRINCIPAL: u32 = 1 << 0;
    pub const EN_MARCHA: u32 = 1 << 1;
    pub const APAGADA: u32 = 1 << 2;
}

/// Bits de `Monitor::es`.
pub mod monitor {
    pub const CONECTADO: u32 = 1 << 0;
    pub const ENCENDIDO: u32 = 1 << 1;
    /// El panel de la máquina.
    pub const INTERNO: u32 = 1 << 2;
    /// Tiene luz propia que se gradúa.
    pub const CON_BRILLO: u32 = 1 << 3;
    /// El principal: ahí van la barra y la consola.
    pub const PRINCIPAL: u32 = 1 << 4;
}

#[derive(Clone, Debug, Default)]
pub struct Grafica {
    /// Su nombre en el administrador de aparatos.
    pub aparato: String,
    pub nombre: String,
    /// `grafica::*`.
    pub es: u32,
    /// Milésimas de grado.
    pub temperatura: Option<i32>,
    pub potencia_mw: Option<i32>,
    /// Normas de video que lee y que escribe.
    pub codecs: (u32, u32),
}

/// Ancho, alto y cuadros por segundo en milésimas.
pub type ModoVisto = (u32, u32, u32);

#[derive(Clone, Debug, Default)]
pub struct Monitor {
    pub nombre: String,
    /// El aparato de su gráfica.
    pub aparato: String,
    /// `monitor::*`.
    pub es: u32,
    /// El que muestra ahora; en ceros si está apagado.
    pub modo: ModoVisto,
    /// Los que admite, el preferido primero; vacía si no hay monitor o no se
    /// pudieron leer.
    pub modos: Vec<ModoVisto>,
}

#[derive(Clone, Debug, Default)]
pub struct Equipo {
    pub graficas: Vec<Grafica>,
    pub monitores: Vec<Monitor>,
}

/// Marca de «no se sabe» en una medida.
const SIN_MEDIDA: i32 = i32::MIN;

impl Equipo {
    pub fn escribir(&self, e: &mut Escritor) {
        e.u32(self.graficas.len() as u32);
        for g in &self.graficas {
            e.texto(&g.aparato).texto(&g.nombre).u32(g.es);
            e.i32(g.temperatura.unwrap_or(SIN_MEDIDA)).i32(g.potencia_mw.unwrap_or(SIN_MEDIDA));
            e.u32(g.codecs.0).u32(g.codecs.1);
        }
        let modo = |e: &mut Escritor, m: &ModoVisto| {
            e.u32(m.0).u32(m.1).u32(m.2);
        };
        e.u32(self.monitores.len() as u32);
        for m in &self.monitores {
            e.texto(&m.nombre).texto(&m.aparato).u32(m.es);
            modo(e, &m.modo);
            e.u32(m.modos.len() as u32);
            m.modos.iter().for_each(|x| modo(e, x));
        }
    }

    pub fn leer(l: &mut Lector<'_>) -> Result<Equipo, Error> {
        let medida = |v: i32| (v != SIN_MEDIDA).then_some(v);
        let mut equipo = Equipo::default();
        for _ in 0..l.u32()? {
            equipo.graficas.push(Grafica {
                aparato: l.texto()?,
                nombre: l.texto()?,
                es: l.u32()?,
                temperatura: medida(l.i32()?),
                potencia_mw: medida(l.i32()?),
                codecs: (l.u32()?, l.u32()?),
            });
        }
        for _ in 0..l.u32()? {
            let mut m = Monitor { nombre: l.texto()?, aparato: l.texto()?, es: l.u32()?, ..Monitor::default() };
            m.modo = (l.u32()?, l.u32()?, l.u32()?);
            for _ in 0..l.u32()? {
                m.modos.push((l.u32()?, l.u32()?, l.u32()?));
            }
            equipo.monitores.push(m);
        }
        Ok(equipo)
    }

    /// El nombre con que se escribe un monitor en la configuración: con su
    /// aparato si hay otro que se llama igual.
    pub fn nombre_para_configurar(&self, m: &Monitor) -> String {
        if self.monitores.iter().filter(|x| x.nombre == m.nombre).count() > 1 {
            format!("{}/{}", m.aparato, m.nombre)
        } else {
            m.nombre.clone()
        }
    }
}
