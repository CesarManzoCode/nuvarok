//! El árbol del mosaico: cada división parte en dos el lugar que le toca, por
//! el lado más largo (como dwindle de Hyprland).

use alloc::boxed::Box;
use alloc::vec::Vec;

use dibujo::Rect;

/// La razón de una división, en milésimas, entre estos límites.
const RAZON_MENOR: i32 = 100;
const RAZON_MAYOR: i32 = 900;

#[derive(Clone, Debug)]
pub enum Nodo {
    Hoja(u32),
    Division {
        /// Milésimas del lugar que van a `a`.
        razon: i32,
        /// El lugar que repartió la última vez.
        lugar: Rect,
        a: Box<Nodo>,
        b: Box<Nodo>,
    },
}

#[derive(Clone, Debug, Default)]
pub struct Arbol(pub Option<Nodo>);

impl Nodo {
    fn contiene(&self, id: u32) -> bool {
        match self {
            Nodo::Hoja(h) => *h == id,
            Nodo::Division { a, b, .. } => a.contiene(id) || b.contiene(id),
        }
    }

    fn ids(&self, en: &mut Vec<u32>) {
        match self {
            Nodo::Hoja(h) => en.push(*h),
            Nodo::Division { a, b, .. } => {
                a.ids(en);
                b.ids(en);
            }
        }
    }

    fn partir(&mut self, junto: u32, nuevo: u32) -> bool {
        match self {
            Nodo::Hoja(h) if *h == junto => {
                *self = Nodo::Division {
                    razon: 500,
                    lugar: Rect::default(),
                    a: Box::new(Nodo::Hoja(junto)),
                    b: Box::new(Nodo::Hoja(nuevo)),
                };
                true
            }
            Nodo::Hoja(_) => false,
            Nodo::Division { a, b, .. } => a.partir(junto, nuevo) || b.partir(junto, nuevo),
        }
    }

    fn sin(self, id: u32) -> Option<Nodo> {
        match self {
            Nodo::Hoja(h) => (h != id).then_some(Nodo::Hoja(h)),
            Nodo::Division { razon, lugar, a, b } => match (a.sin(id), b.sin(id)) {
                (Some(a), Some(b)) => Some(Nodo::Division { razon, lugar, a: Box::new(a), b: Box::new(b) }),
                (a, b) => a.or(b),
            },
        }
    }

    fn cambiar(&mut self, uno: u32, otro: u32) {
        match self {
            Nodo::Hoja(h) if *h == uno => *h = otro,
            Nodo::Hoja(h) if *h == otro => *h = uno,
            Nodo::Hoja(_) => {}
            Nodo::Division { a, b, .. } => {
                a.cambiar(uno, otro);
                b.cambiar(uno, otro);
            }
        }
    }

    fn repartir(&mut self, r: Rect, separacion: i32, en: &mut Vec<(u32, Rect)>) {
        match self {
            Nodo::Hoja(h) => en.push((*h, r)),
            Nodo::Division { razon, lugar, a, b } => {
                *lugar = r;
                let (ra, rb) = if r.ancho >= r.alto {
                    let w = (r.ancho - separacion).max(0);
                    let wa = w * *razon / 1000;
                    (Rect::nuevo(r.x, r.y, wa, r.alto), Rect::nuevo(r.x + wa + separacion, r.y, w - wa, r.alto))
                } else {
                    let h = (r.alto - separacion).max(0);
                    let ha = h * *razon / 1000;
                    (Rect::nuevo(r.x, r.y, r.ancho, ha), Rect::nuevo(r.x, r.y + ha + separacion, r.ancho, h - ha))
                };
                a.repartir(ra, separacion, en);
                b.repartir(rb, separacion, en);
            }
        }
    }

    /// Mueve la división más honda que tenga a `id` del lado pedido y parta por
    /// ese eje. `en_a`: `None` si da igual de qué lado.
    fn empujar(&mut self, id: u32, horizontal: bool, en_a: Option<bool>, pixeles: i32) -> bool {
        let Nodo::Division { razon, lugar, a, b } = self else { return false };
        let es_a = a.contiene(id);
        if !es_a && !b.contiene(id) {
            return false;
        }
        let hijo = if es_a { a } else { b };
        if hijo.empujar(id, horizontal, en_a, pixeles) {
            return true;
        }
        let parte_horizontal = lugar.ancho >= lugar.alto;
        let largo = if horizontal { lugar.ancho } else { lugar.alto };
        if parte_horizontal != horizontal || en_a.is_some_and(|q| q != es_a) || largo <= 0 {
            return false;
        }
        // Redondeado hacia fuera: un tirón corto también mueve.
        let cambio = (pixeles * 1000 + pixeles.signum() * (largo - 1)) / largo;
        *razon = (*razon + cambio).clamp(RAZON_MENOR, RAZON_MAYOR);
        true
    }
}

impl Arbol {
    pub fn ids(&self) -> Vec<u32> {
        let mut v = Vec::new();
        if let Some(n) = &self.0 {
            n.ids(&mut v);
        }
        v
    }

    /// Pone `nuevo` partiendo el lugar de `junto` (o el del último).
    pub fn insertar(&mut self, nuevo: u32, junto: Option<u32>) {
        let ultimo = self.ids().last().copied();
        let Some(raiz) = &mut self.0 else {
            self.0 = Some(Nodo::Hoja(nuevo));
            return;
        };
        let junto = junto.filter(|j| raiz.contiene(*j)).or(ultimo);
        if let Some(j) = junto {
            raiz.partir(j, nuevo);
        }
    }

    pub fn quitar(&mut self, id: u32) {
        self.0 = self.0.take().and_then(|n| n.sin(id));
    }

    pub fn intercambiar(&mut self, uno: u32, otro: u32) {
        if let Some(n) = &mut self.0 {
            n.cambiar(uno, otro);
        }
    }

    /// El lugar de cada ventana dentro de `area`.
    pub fn repartir(&mut self, area: Rect, separacion: i32) -> Vec<(u32, Rect)> {
        let mut v = Vec::new();
        if let Some(n) = &mut self.0 {
            n.repartir(area, separacion, &mut v);
        }
        v
    }

    /// Mueve `pixeles` una división vertical (`horizontal`: reparte a lo ancho)
    /// u horizontal de las que encierran a `id`.
    pub fn empujar(&mut self, id: u32, horizontal: bool, en_a: Option<bool>, pixeles: i32) -> bool {
        pixeles != 0 && self.0.as_mut().is_some_and(|n| n.empujar(id, horizontal, en_a, pixeles))
    }
}
