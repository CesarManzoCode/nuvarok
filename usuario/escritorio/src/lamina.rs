//! Lo que comparten los paneles: un árbol de cajas pintado en una capa, dónde
//! se pone en la pantalla y lo que trae de fábrica quien lo arma.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use aspecto::arbol::{Nodo, Vista};
use aspecto::{Caja, Recursos};
use dibujo::{Lienzo, Rect};
use entorno::ajustes::Ajustes;

use crate::capas::{Capa, Capas, Nivel};
use crate::dano::DanosDelPlano;
use crate::gestor::Contenido;

/// El primer id de capa de los paneles.
pub const IDS: u64 = 2 << 32;
/// Lado máximo de la imagen de un panel.
const LADO: i32 = 4096;
const PIXELES: usize = 4096 * 2304;

/// `~/x` es dentro de la carpeta de la persona.
pub fn ruta(r: &str, casa: &str) -> String {
    match r.strip_prefix('~') {
        Some(resto) if resto.is_empty() || resto.starts_with('/') => format!("{casa}{resto}"),
        _ => String::from(r),
    }
}

pub fn color(c: u32) -> String {
    format!("#{:06x}{:02x}", c & 0x00ff_ffff, c >> 24)
}

pub fn con_alfa(c: u32, alfa: u32) -> String {
    color(c & 0x00ff_ffff | (alfa.min(255) << 24))
}

fn encabezado(tipo: &str, objeto: &str, estado: &str) -> String {
    let mut e = String::from(tipo);
    if !objeto.is_empty() {
        e.push('.');
        e.push_str(objeto);
    }
    if !estado.is_empty() {
        e.push(':');
        e.push_str(estado);
    }
    e
}

/// Pone lo de fábrica de una clave, salvo que se haya escrito ahí mismo o para
/// todo el tipo.
pub fn defecto(a: &mut Ajustes, tipo: &str, objeto: &str, estado: &str, clave: &str, valor: &str) {
    // `marcas`, `ajustar` y `renglones` vienen puestas para el tipo: ahí no
    // cuentan como escritas mientras digan lo de fábrica.
    let de_fabrica = |v: &str| v.is_empty() || matches!((clave, v), ("marcas" | "ajustar", "no") | ("renglones", "0"));
    if !objeto.is_empty() && a.texto(&format!("{}.{}", encabezado(tipo, "", estado), clave)).is_some_and(|v| !de_fabrica(v)) {
        return;
    }
    a.completar(format!("{}.{}", encabezado(tipo, objeto, estado), clave), String::from(valor));
}

/// Lo de fábrica que comparten todos los paneles: la letra de puntos clara.
pub fn base(a: &mut Ajustes, tipo: &str, texto: u32) {
    defecto(a, tipo, "", "", "color", &color(texto));
}

/// Un punto de la pantalla donde se ancla algo: 0 principio, 1 centro, 2 final.
/// `v` = 3 es «a un tercio de lo que sobra».
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lugar {
    pub h: u8,
    pub v: u8,
}

pub const LUGARES: &[&str] = &[
    "arriba_izquierda",
    "arriba",
    "arriba_derecha",
    "izquierda",
    "centro",
    "derecha",
    "abajo_izquierda",
    "abajo",
    "abajo_derecha",
    "tercio",
];

pub fn lugar(texto: &str) -> Option<Lugar> {
    if texto == "tercio" {
        return Some(Lugar { h: 1, v: 3 });
    }
    let i = LUGARES.iter().position(|l| *l == texto)? as u8;
    Some(Lugar { h: i % 3, v: i / 3 })
}

/// `24`, `33.333%` o varios sumados (`50% -20`): puntos y partes de `total`.
pub fn medida(texto: &str, total: i32, escala_c: i32) -> i32 {
    let mut suma = 0i64;
    for t in texto.split_whitespace().take(4) {
        let (t, parte) = t.strip_suffix('%').map_or((t, false), |t| (t, true));
        let Ok(centesimas) = aspecto::valores::centesimas(t) else { continue };
        let centesimas = centesimas.clamp(-1_000_000, 1_000_000);
        suma += if parte { centesimas * i64::from(total) / 10_000 } else { centesimas * i64::from(escala_c) / 10_000 };
    }
    suma.clamp(-32_768, 32_767) as i32
}

/// Dónde queda algo de ese tamaño. `x` e `y` separan de la orilla anclada (y,
/// centrado, corren hacia la derecha y hacia abajo). No se sale de la pantalla.
pub fn situar(pantalla: Rect, tam: (i32, i32), l: Lugar, x: i32, y: i32) -> Rect {
    let (w, h) = (tam.0.min(pantalla.ancho), tam.1.min(pantalla.alto));
    let en = |modo: u8, inicio: i32, total: i32, largo: i32, corre: i32| match modo {
        0 => inicio + corre,
        1 => inicio + (total - largo) / 2 + corre,
        2 => inicio + total - largo - corre,
        _ => inicio + (total - largo) / 3 + corre,
    };
    let px = en(l.h, pantalla.x, pantalla.ancho, w, x).clamp(pantalla.x, pantalla.derecha() - w);
    let py = en(l.v, pantalla.y, pantalla.alto, h, y).clamp(pantalla.y, pantalla.abajo() - h);
    Rect::nuevo(px, py, w, h)
}

/// Las pantallas que dice `texto`: `todos`, `principal`, `foco` o un número
/// desde 1.
pub fn pantallas(texto: &str, cuantas: usize, activa: usize) -> Vec<usize> {
    let cuantas = cuantas.max(1);
    match texto {
        "todos" => (0..cuantas).collect(),
        "principal" => alloc::vec![0],
        otro => alloc::vec![otro.parse::<usize>().ok().filter(|n| (1..=cuantas).contains(n)).map_or(activa.min(cuantas - 1), |n| n - 1)],
    }
}

/// Deja en `marco.NOMBRE` el sitio que pide la sombra de la caja
/// `tipo.objeto`, para que quepa en la imagen.
pub fn hacer_sitio(a: &mut Ajustes, nombre: &str, tipo: &str, objeto: &str, r: &mut Recursos, escala_c: i32) {
    let c = Caja::de(&a.objeto(tipo, objeto, ""), escala_c, r);
    let base = Rect::nuevo(0, 0, 200, 200);
    let al = c.alcance(base);
    let pts = |px: i32| (i64::from(px.clamp(0, 512)) * 100 + i64::from(escala_c) - 1) / i64::from(escala_c.max(1));
    let v = format!("{} {} {} {}", pts(-al.y), pts(al.derecha() - 200), pts(al.abajo() - 200), pts(-al.x));
    a.completar(format!("marco.{}.relleno", nombre), v);
}

/// `hijo` con sitio alrededor para su sombra (`hacer_sitio`).
pub fn enmarcar(nombre: &str, hijo: Nodo) -> Nodo {
    let mut n = Nodo::caja("marco", nombre, alloc::vec![hijo]);
    n.vertical = true;
    n
}

/// Una imagen en blanco de ese tamaño; `None` si es demasiado grande.
pub fn lienzo_limpio(w: i32, h: i32) -> Option<Vec<u32>> {
    let n = (w.max(0) as usize).checked_mul(h.max(0) as usize).filter(|n| *n > 0 && *n <= PIXELES)?;
    let mut pixeles = Vec::new();
    pixeles.try_reserve_exact(n).ok()?;
    pixeles.resize(n, 0);
    Some(pixeles)
}

/// La imagen de una vista ya puesta.
pub fn imagen(vista: &mut Vista, r: &mut Recursos, tam: (i32, i32)) -> Option<Contenido> {
    let (w, h) = (tam.0.clamp(1, LADO), tam.1.clamp(1, LADO));
    let mut pixeles = lienzo_limpio(w, h)?;
    let mut l = Lienzo::nuevo(&mut pixeles, w as u32, h as u32, w as usize)?;
    vista.pintar(&mut l, r);
    Some(Contenido { pixeles, ancho: w, alto: h, translucido: true, ..Contenido::default() })
}

/// Una vista y la capa en que se ve.
#[derive(Default)]
pub struct Lamina {
    pub vista: Vista,
    pub id: u64,
    pub tam: (i32, i32),
    /// En el plano.
    pub rect: Rect,
    pub puesta: bool,
}

/// Cómo va la capa de una lámina.
#[derive(Clone, Copy)]
pub struct Puesta<'a> {
    pub nombre: &'a str,
    pub pantalla: usize,
    pub nivel: Nivel,
    pub desenfoque: bool,
    pub entrada: bool,
}

impl Lamina {
    pub fn nueva(id: u64) -> Lamina {
        Lamina { id: IDS + id, ..Lamina::default() }
    }

    /// Mide y coloca el árbol sin mostrarlo; da lo que ocupa.
    pub fn medir(&mut self, raiz: Nodo, hueco: (i32, i32), a: &Ajustes, r: &mut Recursos, escala_c: i32, ahora_ns: u64) -> (i32, i32) {
        self.tam = self.vista.poner(raiz, hueco, a, r, escala_c, ahora_ns / 1_000_000);
        self.tam
    }

    /// La muestra en `rect` (del tamaño que dio `medir`); sin nada que ver, la quita.
    pub fn poner(&mut self, rect: Rect, p: Puesta<'_>, capas: &mut Capas, danos: &mut DanosDelPlano, r: &mut Recursos, ahora_ns: u64) {
        let contenido = if rect.vacio() { None } else { imagen(&mut self.vista, r, (rect.ancho, rect.alto)) };
        let Some(contenido) = contenido else { return self.quitar(capas, danos, ahora_ns) };
        self.rect = Rect::nuevo(rect.x, rect.y, contenido.ancho, contenido.alto);
        let capa = Capa {
            id: self.id,
            nombre: String::from(p.nombre),
            vista: p.pantalla,
            nivel: p.nivel,
            rect: self.rect,
            contenido,
            opacidad: 255,
            desenfoque: p.desenfoque,
            entrada: p.entrada,
        };
        capas.poner(capa, danos, ahora_ns);
        self.puesta = true;
    }

    /// Vuelve a pintar esa zona de la imagen (sin ella, toda).
    pub fn repintar(&mut self, capas: &mut Capas, danos: &mut DanosDelPlano, r: &mut Recursos, zona: Option<Rect>) {
        if !self.puesta {
            return;
        }
        let vista = &mut self.vista;
        capas.repintar(self.id, danos, |c| {
            let todo = Rect::nuevo(0, 0, c.ancho, c.alto);
            let z = zona.map_or(todo, |z| z.cruzar(&todo));
            if let Some(mut l) = Lienzo::nuevo(&mut c.pixeles, c.ancho as u32, c.alto as u32, c.ancho as usize) {
                l.poner(z, 0);
                let antes = l.recortar(z);
                vista.pintar(&mut l, r);
                l.recortar(antes);
            }
            z
        });
    }

    /// Adelanta sus transiciones; `true` si siguen.
    pub fn avanzar(&mut self, capas: &mut Capas, danos: &mut DanosDelPlano, r: &mut Recursos, ahora_ns: u64) -> bool {
        if !self.puesta || !self.vista.en_marcha() {
            return false;
        }
        // La zona ya cuenta las sombras.
        if let Some(zona) = self.vista.avanzar(ahora_ns / 1_000_000) {
            self.repintar(capas, danos, r, Some(zona));
        }
        self.vista.en_marcha()
    }

    /// El puntero, desde la esquina de la capa.
    pub fn puntero(&mut self, en: Option<(i32, i32)>, apretado: bool, capas: &mut Capas, danos: &mut DanosDelPlano, r: &mut Recursos) {
        if self.vista.puntero(en, apretado) {
            // Los estados nuevos se aplican al avanzar.
            if let Some(zona) = self.vista.avanzar(reloj()) {
                self.repintar(capas, danos, r, Some(zona));
            }
        }
    }

    pub fn quitar(&mut self, capas: &mut Capas, danos: &mut DanosDelPlano, ahora_ns: u64) {
        if core::mem::take(&mut self.puesta) {
            capas.quitar(self.id, danos, ahora_ns);
        }
    }
}

/// Los milisegundos de ahora.
pub fn reloj() -> u64 {
    biblioteca::tiempo::Instante::ahora().como_ns().max(0) as u64 / 1_000_000
}
