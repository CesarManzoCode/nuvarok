//! Las teclas que no escriben (multimedia, brillo, avión, calculadora…) y las
//! acciones que se les pueden dar.

use alloc::string::String;
use alloc::vec::Vec;

use usb::pagina;

/// Lo que hace una tecla especial. Las de la máquina las cumple `sistema`; las
/// de abrir cosas, el escritorio.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Accion {
    Nada,
    /// Puntos de volumen que sube o baja.
    Volumen(i32),
    Silencio,
    Microfono,
    Brillo(i32),
    /// Sube o baja un nivel; con 0, apaga o enciende.
    LuzTeclado(i32),
    Avion,
    /// Cambia qué monitores muestran.
    Pantalla,
    /// Para el programa que reproduce: `multimedia::*`.
    Multimedia(u16),
    Bloquear,
    /// Apaga la luz de la pantalla hasta la siguiente tecla.
    ApagarPantalla,
    PanelTactil,
    Camara,
    Perfil,
    Suspender,
    Apagar,
    Lanzador,
    /// Un programa del sistema.
    Abrir(String),
}

/// Códigos de `Tecla` con los que las teclas de reproducción llegan a las
/// ventanas: usos que la página de teclado deja sin asignar.
pub mod multimedia {
    pub const REPRODUCIR: u16 = 0xe8;
    pub const DETENER: u16 = 0xe9;
    pub const ANTERIOR: u16 = 0xea;
    pub const SIGUIENTE: u16 = 0xeb;
}

/// Página propia, fuera de las de HID, para las teclas de la máquina que no
/// tienen uso en ellas: las da `plataforma`.
pub const PLACA: u16 = 0xfffe;

pub mod placa {
    pub const APAGAR_PANTALLA: u16 = 1;
    pub const PANEL_TACTIL: u16 = 2;
    pub const CAMARA: u16 = 3;
    pub const PERFIL: u16 = 4;
}

impl Accion {
    /// Sostenida se repite.
    pub fn repetible(&self) -> bool {
        matches!(self, Accion::Volumen(_) | Accion::Brillo(_) | Accion::LuzTeclado(1 | -1))
    }

    /// La cumple el escritorio; las demás, `sistema`.
    pub fn del_escritorio(&self) -> bool {
        matches!(self, Accion::Lanzador | Accion::Abrir(_) | Accion::Multimedia(_))
    }

    pub fn leer(texto: &str) -> Option<Accion> {
        let texto = texto.trim();
        if let Some(p) = texto.strip_prefix("abrir ") {
            return Some(Accion::Abrir(String::from(p.trim())));
        }
        Some(match texto {
            "nada" => Accion::Nada,
            "volumen_mas" => Accion::Volumen(5),
            "volumen_menos" => Accion::Volumen(-5),
            "silencio" => Accion::Silencio,
            "microfono" => Accion::Microfono,
            "brillo_mas" => Accion::Brillo(10),
            "brillo_menos" => Accion::Brillo(-10),
            "luz_teclado_mas" => Accion::LuzTeclado(1),
            "luz_teclado_menos" => Accion::LuzTeclado(-1),
            "avion" => Accion::Avion,
            "luz_teclado" => Accion::LuzTeclado(0),
            "pantalla" => Accion::Pantalla,
            "reproducir" => Accion::Multimedia(multimedia::REPRODUCIR),
            "siguiente" => Accion::Multimedia(multimedia::SIGUIENTE),
            "anterior" => Accion::Multimedia(multimedia::ANTERIOR),
            "detener" => Accion::Multimedia(multimedia::DETENER),
            "bloquear" => Accion::Bloquear,
            "apagar_pantalla" => Accion::ApagarPantalla,
            "panel_tactil" => Accion::PanelTactil,
            "camara" => Accion::Camara,
            "perfil" => Accion::Perfil,
            "suspender" => Accion::Suspender,
            "apagar" => Accion::Apagar,
            "lanzador" => Accion::Lanzador,
            _ => return None,
        })
    }
}

/// (nombre de la tecla, acción de fábrica).
pub const TECLAS: &[(&str, &str)] = &[
    ("volumen_mas", "volumen_mas"),
    ("volumen_menos", "volumen_menos"),
    ("silencio", "silencio"),
    ("microfono", "microfono"),
    ("reproducir", "reproducir"),
    ("siguiente", "siguiente"),
    ("anterior", "anterior"),
    ("detener", "detener"),
    ("brillo_mas", "brillo_mas"),
    ("brillo_menos", "brillo_menos"),
    ("luz_teclado_mas", "luz_teclado_mas"),
    ("luz_teclado_menos", "luz_teclado_menos"),
    ("luz_teclado", "luz_teclado"),
    ("avion", "avion"),
    ("pantalla", "pantalla"),
    ("calculadora", "nada"),
    ("correo", "nada"),
    ("navegador", "nada"),
    ("archivos", "abrir archivos"),
    ("buscar", "lanzador"),
    ("suspender", "suspender"),
    ("bloquear", "bloquear"),
    ("apagar_pantalla", "apagar_pantalla"),
    ("panel_tactil", "panel_tactil"),
    ("camara", "camara"),
    ("perfil", "perfil"),
    ("copilot", "nada"),
];

/// El nombre de la tecla de un uso HID (HUT 1.5: escritorio genérico §4,
/// teclado §10, consumidor §15).
pub fn nombre(pagina: u16, uso: u16) -> Option<&'static str> {
    Some(match (pagina, uso) {
        (pagina::CONSUMIDOR, 0xe9) | (pagina::TECLADO, 0x80) => "volumen_mas",
        (pagina::CONSUMIDOR, 0xea) | (pagina::TECLADO, 0x81) => "volumen_menos",
        (pagina::CONSUMIDOR, 0xe2) | (pagina::TECLADO, 0x7f) => "silencio",
        (pagina::ESCRITORIO, 0xa9) => "microfono",
        (pagina::CONSUMIDOR, 0xb0 | 0xb1 | 0xcd) => "reproducir",
        (pagina::CONSUMIDOR, 0xb5) => "siguiente",
        (pagina::CONSUMIDOR, 0xb6) => "anterior",
        (pagina::CONSUMIDOR, 0xb7) => "detener",
        (pagina::CONSUMIDOR, 0x6f) => "brillo_mas",
        (pagina::CONSUMIDOR, 0x70) => "brillo_menos",
        (pagina::CONSUMIDOR, 0x79) => "luz_teclado_mas",
        (pagina::CONSUMIDOR, 0x7a) => "luz_teclado_menos",
        (pagina::CONSUMIDOR, 0x7c) => "luz_teclado",
        (pagina::ESCRITORIO, 0xc6) => "avion",
        (pagina::ESCRITORIO, 0xb5) => "pantalla",
        (pagina::CONSUMIDOR, 0x192) => "calculadora",
        (pagina::CONSUMIDOR, 0x18a) => "correo",
        (pagina::CONSUMIDOR, 0x196 | 0x223) => "navegador",
        (pagina::CONSUMIDOR, 0x194) => "archivos",
        (pagina::CONSUMIDOR, 0x221) => "buscar",
        (pagina::ESCRITORIO, 0x82) | (pagina::CONSUMIDOR, 0x32) => "suspender",
        (pagina::CONSUMIDOR, 0x19e) => "bloquear",
        (PLACA, placa::APAGAR_PANTALLA) => "apagar_pantalla",
        (PLACA, placa::PANEL_TACTIL) => "panel_tactil",
        (PLACA, placa::CAMARA) => "camara",
        (PLACA, placa::PERFIL) => "perfil",
        _ => return None,
    })
}

/// `calculadora=abrir monitor, correo=nada`: lo que cambia respecto a fábrica.
/// Devuelve también lo que no se entendió.
pub fn cambios(texto: &str) -> (Vec<(&'static str, Accion)>, Vec<String>) {
    let (mut bien, mut mal) = (Vec::new(), Vec::new());
    for parte in texto.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let leida = parte.split_once('=').and_then(|(t, a)| {
            let t = TECLAS.iter().find(|x| x.0 == t.trim())?.0;
            Some((t, Accion::leer(a)?))
        });
        match leida {
            Some(c) => bien.push(c),
            None => mal.push(String::from(parte)),
        }
    }
    (bien, mal)
}
