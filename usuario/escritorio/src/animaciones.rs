//! El árbol de las animaciones: cada rama toma de la de arriba lo que no dice.
//! Se leen una vez de `[animaciones]` y `[animacion.RAMA]` y quien anima pide
//! la suya con `para`.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use aspecto::{Curva, Recursos};
use dibujo::Rect;
use entorno::ajustes::Ajustes;

use crate::atajos::Direccion;

/// Rama, de cuál cuelga y si de fábrica se mueve.
const RAMAS: [(&str, &str, bool); 39] = [
    ("todas", "", true),
    ("ventanas", "todas", true),
    ("ventana_abrir", "ventanas", true),
    ("ventana_cerrar", "ventanas", true),
    ("ventana_mover", "ventanas", true),
    ("capas", "todas", false),
    ("capa_abrir", "capas", false),
    ("capa_cerrar", "capas", false),
    ("fundidos", "todas", true),
    ("fundido_abrir", "fundidos", true),
    ("fundido_cerrar", "fundidos", true),
    ("fundido_foco", "fundidos", false),
    ("fundido_sombra", "fundidos", false),
    ("fundido_resplandor", "fundidos", false),
    ("fundido_oscurecer", "fundidos", false),
    ("fundido_apagar", "fundidos", false),
    ("fundido_capas", "fundidos", false),
    ("fundido_capa_abrir", "fundido_capas", false),
    ("fundido_capa_cerrar", "fundido_capas", false),
    ("fundido_hijas", "fundidos", false),
    ("fundido_hija_abrir", "fundido_hijas", false),
    ("fundido_hija_cerrar", "fundido_hijas", false),
    ("borde", "todas", false),
    ("borde_giro", "todas", false),
    ("sombra_giro", "todas", false),
    ("resplandor_giro", "todas", false),
    ("espacios", "todas", true),
    ("espacio_entrar", "espacios", true),
    ("espacio_salir", "espacios", true),
    ("especial", "espacios", true),
    ("especial_entrar", "especial", true),
    ("especial_salir", "especial", true),
    ("acercamiento", "todas", true),
    ("pantalla_nueva", "todas", false),
    ("fondo", "todas", true),
    ("pestanas", "todas", false),
    ("titulo", "todas", false),
    ("cursor", "todas", false),
    ("filtro", "todas", false),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Estilo {
    /// Desde su tamaño encogido a esas milésimas; `None`, un doceavo por lado.
    Crecer(Option<i32>),
    /// Desde la orilla de ese lado; `None`, la más cercana (o de lado, en los espacios).
    Deslizar(Option<Direccion>),
    /// De arriba abajo (los espacios).
    DeslizarVertical,
    /// Se abre desde el renglón de en medio.
    Persiana,
    /// Solo aparece.
    Fundir,
    /// Se corre esas milésimas de la pantalla mientras aparece.
    DeslizarYFundir { parte: i32, vertical: bool },
    /// Los giros: una vuelta en cada cambio, o sin parar.
    UnaVez,
    SinFin,
}

impl Estilo {
    pub fn de(texto: &str) -> Option<Estilo> {
        let mut p = texto.split_whitespace();
        let (nombre, dato) = (p.next()?, p.next());
        if p.next().is_some() {
            return None;
        }
        let parte = |fabrica: i32| match dato {
            None => Some(fabrica),
            Some(t) => t.trim_end_matches('%').parse::<i32>().ok().filter(|n| (0..=100).contains(n)).map(|n| n * 10),
        };
        Some(match nombre {
            "crecer" => Estilo::Crecer(if dato.is_none() { None } else { Some(parte(0)?) }),
            "deslizar" => Estilo::Deslizar(match dato {
                None => None,
                Some(d) => Some(Direccion::de(d)?),
            }),
            "deslizar_vertical" if dato.is_none() => Estilo::DeslizarVertical,
            "persiana" if dato.is_none() => Estilo::Persiana,
            "fundir" if dato.is_none() => Estilo::Fundir,
            "deslizar_y_fundir" => Estilo::DeslizarYFundir { parte: parte(200)?, vertical: false },
            "deslizar_y_fundir_vertical" => Estilo::DeslizarYFundir { parte: parte(200)?, vertical: true },
            "una_vez" if dato.is_none() => Estilo::UnaVez,
            "sin_fin" if dato.is_none() => Estilo::SinFin,
            _ => return None,
        })
    }

    /// De dónde sale (o adónde va) una ventana que se abre o se cierra en `r`.
    pub fn orilla(self, r: Rect, pantalla: Rect) -> Rect {
        let corrido = |dx: i32, dy: i32| Rect::nuevo(r.x + dx, r.y + dy, r.ancho, r.alto);
        match self {
            Estilo::Crecer(None) => encogida(r),
            Estilo::Crecer(Some(m)) => {
                let (w, h) = ((i64::from(r.ancho) * i64::from(m) / 1000) as i32, (i64::from(r.alto) * i64::from(m) / 1000) as i32);
                Rect::nuevo(r.x + (r.ancho - w) / 2, r.y + (r.alto - h) / 2, w, h)
            }
            Estilo::Persiana => Rect::nuevo(r.x, r.y + r.alto / 2, r.ancho, 0),
            Estilo::Deslizar(d) => {
                let (a, b) = (r.x + r.ancho / 2 - pantalla.x, r.y + r.alto / 2 - pantalla.y);
                let d = d.unwrap_or_else(|| {
                    let lados = [
                        (a, Direccion::Izquierda),
                        (pantalla.ancho - a, Direccion::Derecha),
                        (b, Direccion::Arriba),
                        (pantalla.alto - b, Direccion::Abajo),
                    ];
                    lados.into_iter().min_by_key(|l| l.0).map_or(Direccion::Abajo, |l| l.1)
                });
                match d {
                    Direccion::Izquierda => corrido(pantalla.x - r.derecha(), 0),
                    Direccion::Derecha => corrido(pantalla.derecha() - r.x, 0),
                    Direccion::Arriba => corrido(0, pantalla.y - r.abajo()),
                    Direccion::Abajo => corrido(0, pantalla.abajo() - r.y),
                }
            }
            Estilo::DeslizarVertical => corrido(0, pantalla.abajo() - r.y),
            Estilo::DeslizarYFundir { parte, vertical } => {
                let lado = if vertical { pantalla.alto } else { pantalla.ancho };
                let d = (i64::from(lado) * i64::from(parte) / 1000) as i32;
                if vertical { corrido(0, d) } else { corrido(d, 0) }
            }
            Estilo::Fundir | Estilo::UnaVez | Estilo::SinFin => r,
        }
    }

    /// El contenido se estira mientras cambia de tamaño.
    pub fn estira(self) -> bool {
        matches!(self, Estilo::Crecer(_) | Estilo::Persiana)
    }
}

pub fn encogida(r: Rect) -> Rect {
    let (dx, dy) = (r.ancho / 12, r.alto / 12);
    Rect::nuevo(r.x + dx, r.y + dy, r.ancho - 2 * dx, r.alto - 2 * dy)
}

#[derive(Clone, Debug)]
pub struct Animacion {
    pub ns: u64,
    pub curva: Rc<Curva>,
    /// `None`: lo de siempre de quien anima.
    pub estilo: Option<Estilo>,
}

impl Animacion {
    /// Cuánto lleva (65536 = llegó; la curva puede pasarse) y si terminó.
    pub fn progreso(&self, inicio: u64, ahora: u64) -> (i32, bool) {
        let van = ahora.saturating_sub(inicio);
        if van >= self.ns {
            return (65536, true);
        }
        (self.curva.valor((u128::from(van) * 65536 / u128::from(self.ns.max(1))) as u32), false)
    }
}

/// Entre `a` y `b`; `p` de 65536.
pub fn entre(a: i32, b: i32, p: i32) -> i32 {
    a + ((i64::from(b - a) * i64::from(p)) >> 16) as i32
}

pub fn entre_rects(a: Rect, b: Rect, p: i32) -> Rect {
    let ancho = entre(a.ancho, b.ancho, p).max(0);
    let alto = entre(a.alto, b.alto, p).max(0);
    Rect::nuevo(entre(a.x, b.x, p), entre(a.y, b.y, p), ancho, alto)
}

#[derive(Clone, Debug, Default)]
pub struct Animaciones {
    hojas: Vec<(&'static str, Rc<Animacion>)>,
    /// El primer espacio y el último son vecinos.
    pub dan_la_vuelta: bool,
    /// Se anima también lo que se estira a mano, y lo que se arrastra.
    pub al_estirar: bool,
    pub al_arrastrar: bool,
}

/// Rápida al principio: `1 - (1 - t)³`.
fn de_siempre() -> Curva {
    Curva::bezier([21845, 65536, 43691, 65536])
}

impl Animaciones {
    /// Las de fábrica, con esa duración (0: ninguna).
    pub fn fabrica(ns: u64) -> Animaciones {
        let mut a = Animaciones::default();
        if ns != 0 {
            let una = Rc::new(Animacion { ns, curva: Rc::new(de_siempre()), estilo: None });
            a.hojas = RAMAS.iter().filter(|r| r.2).map(|r| (r.0, una.clone())).collect();
        }
        a
    }

    pub fn de(a: &Ajustes, recursos: &mut Recursos) -> Animaciones {
        Animaciones::leer(a, recursos).0
    }

    /// Como `de`, y además lo que no se entendió.
    pub fn leer(a: &Ajustes, recursos: &mut Recursos) -> (Animaciones, Vec<String>) {
        let mut problemas = Vec::new();
        let mut yo = Animaciones {
            hojas: Vec::new(),
            dan_la_vuelta: a.si("animaciones.espacios_dan_la_vuelta", false),
            al_estirar: a.si("animaciones.al_estirar", false),
            al_arrastrar: a.si("animaciones.al_arrastrar", false),
        };
        for n in a.objetos("animacion").into_iter().filter(|n| !RAMAS.iter().any(|r| r.0 == *n)) {
            let hay: Vec<&str> = RAMAS.iter().map(|r| r.0).collect();
            problemas.push(format!("animaciones: «{}» no es una animación; las que hay: {}", n, hay.join(", ")));
        }
        if !a.si("animaciones.activas", true) {
            return (yo, problemas);
        }
        let siempre = Rc::new(de_siempre());
        for (nombre, _, de_fabrica) in RAMAS {
            let busca = |clave: &str| {
                let mut rama = nombre;
                loop {
                    if let Some(v) = a.texto(&format!("animacion.{}.{}", rama, clave)).filter(|v| !v.is_empty()) {
                        return Some(v);
                    }
                    rama = RAMAS.iter().find(|r| r.0 == rama).map_or("", |r| r.1);
                    if rama.is_empty() {
                        return a.texto(&format!("animacion.{}", clave)).filter(|v| !v.is_empty());
                    }
                }
            };
            if !busca("activa").map_or(de_fabrica, |v| v == "si") {
                continue;
            }
            let ms = busca("ms").and_then(|v| v.parse::<u64>().ok()).unwrap_or_else(|| a.entero("animaciones.ms", 180).max(0) as u64);
            if ms == 0 {
                continue;
            }
            let curva = busca("curva").or_else(|| a.texto("animaciones.curva").filter(|v| !v.is_empty()));
            let curva = match curva.map(|c| recursos.curva(c)) {
                None => siempre.clone(),
                Some(Ok(c)) => c,
                Some(Err(e)) => {
                    problemas.push(format!("animación «{}»: {}", nombre, e));
                    siempre.clone()
                }
            };
            let estilo = busca("estilo").and_then(|t| {
                let e = Estilo::de(t);
                if e.is_none() {
                    problemas.push(format!("animación «{}»: «{}» no es un estilo", nombre, t));
                }
                e
            });
            yo.hojas.push((nombre, Rc::new(Animacion { ns: ms.min(60_000) * 1_000_000, curva, estilo })));
        }
        (yo, problemas)
    }

    /// La de esa rama; `None` si no se mueve.
    pub fn para(&self, nombre: &str) -> Option<Rc<Animacion>> {
        self.hojas.iter().find(|h| h.0 == nombre).map(|h| h.1.clone())
    }

    /// Las ramas que se mueven, para mostrarlas.
    pub fn todas(&self) -> impl Iterator<Item = (&'static str, &Animacion)> {
        self.hojas.iter().map(|h| (h.0, &*h.1))
    }

    pub fn nombres() -> impl Iterator<Item = (&'static str, &'static str)> {
        RAMAS.iter().map(|r| (r.0, r.1))
    }
}
