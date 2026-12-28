//! Los atajos de `[atajos]`: la combinación es la clave y la acción el valor.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use entorno::terminal::Tecla;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direccion {
    Izquierda,
    Derecha,
    Arriba,
    Abajo,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Accion {
    /// `terminal`, `archivos`, `editor`, `monitor` o un programa del sistema.
    Abrir(String),
    /// Una aplicación de Linux (`entorno::linux::Aplicacion`).
    Linux { nombre: String, distribucion: String, argumentos: Vec<String>, en_terminal: bool },
    Lanzador,
    Cerrar,
    PantallaCompleta,
    Flotante,
    Minimizar,
    /// Vuelve a la vista una minimizada.
    Restaurar(u32),
    Foco(Direccion),
    Mover(Direccion),
    /// Desde 0.
    Espacio(usize),
    Llevar(usize),
    Siguiente,
    /// El foco pasa a la pantalla que sigue.
    OtraPantalla,
    /// Y la ventana con él.
    LlevarAOtraPantalla,
    /// El menú de salir.
    Menu,
    SalirDelEscritorio,
    Apagar,
    Reiniciar,
    Bloquear,
    Suspender,
    /// Cerrar el menú sin hacer nada.
    Nada,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Combinacion {
    pub superior: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub mayus: bool,
    /// Código HID de la tecla.
    pub codigo: u16,
}

const DIRECCIONES: [(&str, Direccion); 4] = [
    ("izquierda", Direccion::Izquierda),
    ("derecha", Direccion::Derecha),
    ("arriba", Direccion::Arriba),
    ("abajo", Direccion::Abajo),
];

// Signos con el código que tienen en la distribución inglesa; `buscar` lleva
// a él la tecla que los escribe en las demás.
const MENOS: u16 = 0x2d;
const MAS: u16 = 0x2e;

/// El código HID de una tecla por su nombre (en minúsculas).
fn codigo(nombre: &str) -> Option<u16> {
    let fijo = match nombre {
        "enter" | "entrar" | "intro" => 0x28,
        "escape" | "esc" => 0x29,
        "retroceso" | "borrar" => 0x2a,
        "tab" | "tabulador" => 0x2b,
        "espacio" => 0x2c,
        "menos" => MENOS,
        "mas" => MAS,
        "coma" => 0x36,
        "punto" => 0x37,
        "imprimir" => 0x46,
        "insertar" => 0x49,
        "inicio" => 0x4a,
        "repag" => 0x4b,
        "suprimir" | "supr" => 0x4c,
        "fin" => 0x4d,
        "avpag" => 0x4e,
        "derecha" => 0x4f,
        "izquierda" => 0x50,
        "abajo" => 0x51,
        "arriba" => 0x52,
        "0" => 0x27,
        _ => 0,
    };
    if fijo != 0 {
        return Some(fijo);
    }
    let mut letras = nombre.chars();
    match (letras.next()?, letras.as_str()) {
        (c @ 'a'..='z', "") => Some(4 + c as u16 - 'a' as u16),
        (c @ '1'..='9', "") => Some(0x1e + c as u16 - '1' as u16),
        ('f', n) => n.parse::<u16>().ok().filter(|n| (1..=12).contains(n)).map(|n| 0x39 + n),
        _ => None,
    }
}

/// `super+mayus+q`.
pub fn combinacion(texto: &str) -> Option<Combinacion> {
    let mut c = Combinacion { superior: false, ctrl: false, alt: false, mayus: false, codigo: 0 };
    for parte in texto.split('+').map(str::trim) {
        match parte.to_lowercase().as_str() {
            "super" | "meta" => c.superior = true,
            "ctrl" | "control" => c.ctrl = true,
            "alt" => c.alt = true,
            "mayus" | "shift" => c.mayus = true,
            otra if c.codigo == 0 => c.codigo = codigo(otra)?,
            _ => return None,
        }
    }
    (c.codigo != 0).then_some(c)
}

pub fn accion(texto: &str) -> Option<Accion> {
    // El nombre de un programa se respeta tal como está escrito.
    let (verbo, resto) = texto.trim().split_once(' ').map_or((texto.trim(), ""), |(v, r)| (v, r.trim()));
    let direccion = || DIRECCIONES.iter().find(|d| d.0 == resto).map(|d| d.1);
    let numero = || resto.parse::<usize>().ok().filter(|n| *n >= 1).map(|n| n - 1);
    Some(match verbo {
        "abrir" if !resto.is_empty() => Accion::Abrir(String::from(resto)),
        "lanzador" => Accion::Lanzador,
        "bloquear" => Accion::Bloquear,
        "cerrar" => Accion::Cerrar,
        "pantalla_completa" => Accion::PantallaCompleta,
        "flotante" => Accion::Flotante,
        "minimizar" => Accion::Minimizar,
        "foco" => Accion::Foco(direccion()?),
        "mover" => Accion::Mover(direccion()?),
        "espacio" => Accion::Espacio(numero()?),
        "llevar" => Accion::Llevar(numero()?),
        "siguiente" => Accion::Siguiente,
        "otra_pantalla" => Accion::OtraPantalla,
        "llevar_a_otra_pantalla" => Accion::LlevarAOtraPantalla,
        "salir" => Accion::SalirDelEscritorio,
        _ => return None,
    })
}

/// Los de fábrica (los de `configuracion`); `flechas` y `1..9` valen por las
/// cuatro y las nueve teclas.
const FABRICA: [(&str, &str); 15] = [
    ("super+enter", "abrir terminal"),
    ("super+e", "abrir archivos"),
    ("super+d", "lanzador"),
    ("super+q", "cerrar"),
    ("super+f", "pantalla_completa"),
    ("super+v", "flotante"),
    ("super+h", "minimizar"),
    ("super+flechas", "foco"),
    ("super+mayus+flechas", "mover"),
    ("super+1..9", "espacio"),
    ("super+mayus+1..9", "llevar"),
    ("super+tab", "siguiente"),
    ("super+o", "otra_pantalla"),
    ("super+mayus+o", "llevar_a_otra_pantalla"),
    ("super+mayus+e", "salir"),
];

/// La lista y si la distribución es la inglesa (dónde caen `menos` y `mas`).
#[derive(Clone, Debug, Default)]
pub struct Atajos(pub Vec<(Combinacion, Accion)>, pub bool);

impl Atajos {
    pub fn fabrica() -> Atajos {
        Atajos::de(FABRICA.iter().copied()).0
    }

    /// De pares (combinación, acción); devuelve además lo que no se entendió.
    pub fn de<'a>(pares: impl Iterator<Item = (&'a str, &'a str)>) -> (Atajos, Vec<String>) {
        let mut atajos = Atajos::default();
        let mut problemas = Vec::new();
        for (clave, valor) in pares {
            if valor.trim().is_empty() || valor.trim() == "nada" {
                continue;
            }
            let grupo: Vec<(String, String)> = if let Some(antes) = clave.strip_suffix("flechas") {
                let verbo = valor.split_whitespace().next().unwrap_or("");
                DIRECCIONES.iter().map(|d| (format!("{}{}", antes, d.0), format!("{} {}", verbo, d.0))).collect()
            } else if let Some(antes) = clave.strip_suffix("1..9") {
                let verbo = valor.split_whitespace().next().unwrap_or("");
                (1..=9).map(|n| (format!("{}{}", antes, n), format!("{} {}", verbo, n))).collect()
            } else {
                alloc::vec![(String::from(clave), String::from(valor))]
            };
            for (c, a) in grupo {
                match (combinacion(&c), accion(&a)) {
                    (Some(c), Some(a)) => {
                        atajos.0.retain(|x| x.0 != c);
                        atajos.0.push((c, a));
                    }
                    (None, _) => problemas.push(format!("atajos: «{}» no es una combinación", c)),
                    (_, None) => problemas.push(format!("atajos: «{}» no es una acción", a)),
                }
            }
        }
        (atajos, problemas)
    }

    pub fn buscar(&self, t: &Tecla) -> Option<&Accion> {
        let codigo = match t.codigo {
            _ if t.es_entrar() => 0x28,
            0x56 => MENOS,
            0x57 => MAS,
            0x38 if !self.1 => MENOS,
            0x30 if !self.1 => MAS,
            MENOS | MAS if !self.1 => 0,
            otro => otro,
        };
        let buscada =
            Combinacion { superior: t.superior, ctrl: t.ctrl, alt: t.alt, mayus: t.mayus, codigo };
        self.0.iter().find(|a| a.0 == buscada).map(|a| &a.1)
    }
}
