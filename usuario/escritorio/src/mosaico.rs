//! El árbol del mosaico por mitades: cada división parte en dos el lugar que le
//! toca, por el lado más largo o por el que se haya fijado.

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
        /// Si reparte a lo ancho siempre (`true`) o a lo alto; `None`, según mida.
        eje: Option<bool>,
        /// Cómo repartió la última vez.
        a_lo_ancho: bool,
        a: Box<Nodo>,
        b: Box<Nodo>,
    },
}

#[derive(Clone, Debug, Default)]
pub struct Arbol(pub Option<Nodo>);

/// Cómo se reparte el árbol.
#[derive(Clone, Copy, Debug)]
pub struct Reparto {
    /// Entre las que van lado a lado y entre las que van una sobre otra.
    pub separacion: (i32, i32),
    /// Se parte a lo ancho si el ancho es al menos el alto por esto (milésimas).
    pub relacion: i32,
    /// Las divisiones no cambian de sentido aunque cambie su lugar.
    pub conservar: bool,
}

/// Dónde cae una ventana nueva respecto de la que se parte.
#[derive(Clone, Copy, Debug)]
pub struct Entrada {
    pub eje: Option<bool>,
    /// La nueva va a la izquierda o arriba.
    pub primera: bool,
    /// Milésimas de la de la izquierda o arriba.
    pub razon: i32,
}

impl Entrada {
    pub const FABRICA: Entrada = Entrada { eje: None, primera: false, razon: 500 };
}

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

    fn unir(uno: Nodo, otro: Nodo, e: Entrada) -> Nodo {
        Nodo::Division {
            razon: e.razon.clamp(RAZON_MENOR, RAZON_MAYOR),
            lugar: Rect::default(),
            eje: e.eje,
            a_lo_ancho: e.eje.unwrap_or(true),
            a: Box::new(uno),
            b: Box::new(otro),
        }
    }

    fn partir(&mut self, junto: u32, nuevo: u32, e: Entrada) -> bool {
        match self {
            Nodo::Hoja(h) if *h == junto => {
                let (uno, otro) = if e.primera { (nuevo, junto) } else { (junto, nuevo) };
                *self = Nodo::unir(Nodo::Hoja(uno), Nodo::Hoja(otro), e);
                true
            }
            Nodo::Hoja(_) => false,
            Nodo::Division { a, b, .. } => a.partir(junto, nuevo, e) || b.partir(junto, nuevo, e),
        }
    }

    fn sin(self, id: u32) -> Option<Nodo> {
        match self {
            Nodo::Hoja(h) => (h != id).then_some(Nodo::Hoja(h)),
            Nodo::Division { razon, lugar, eje, a_lo_ancho, a, b } => match (a.sin(id), b.sin(id)) {
                (Some(a), Some(b)) => Some(Nodo::Division { razon, lugar, eje, a_lo_ancho, a: Box::new(a), b: Box::new(b) }),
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

    fn repartir(&mut self, r: Rect, con: &Reparto, en: &mut Vec<(u32, Rect)>) {
        match self {
            Nodo::Hoja(h) => en.push((*h, r)),
            Nodo::Division { razon, lugar, eje, a_lo_ancho, a, b } => {
                *lugar = r;
                *a_lo_ancho = eje.unwrap_or(i64::from(r.ancho) * 1000 >= i64::from(r.alto) * i64::from(con.relacion));
                if con.conservar {
                    *eje = Some(*a_lo_ancho);
                }
                let (ra, rb) = if *a_lo_ancho {
                    let s = con.separacion.0;
                    let w = (r.ancho - s).max(0);
                    let wa = w * *razon / 1000;
                    (Rect::nuevo(r.x, r.y, wa, r.alto), Rect::nuevo(r.x + wa + s, r.y, w - wa, r.alto))
                } else {
                    let s = con.separacion.1;
                    let h = (r.alto - s).max(0);
                    let ha = h * *razon / 1000;
                    (Rect::nuevo(r.x, r.y, r.ancho, ha), Rect::nuevo(r.x, r.y + ha + s, r.ancho, h - ha))
                };
                a.repartir(ra, con, en);
                b.repartir(rb, con, en);
            }
        }
    }

    /// Mueve la división más honda que tenga a `id` del lado pedido y parta por
    /// ese eje. `en_a`: `None` si da igual de qué lado.
    fn empujar(&mut self, id: u32, horizontal: bool, en_a: Option<bool>, pixeles: i32) -> bool {
        let Nodo::Division { razon, lugar, a_lo_ancho, a, b, .. } = self else { return false };
        let es_a = a.contiene(id);
        if !es_a && !b.contiene(id) {
            return false;
        }
        let hijo = if es_a { a } else { b };
        if hijo.empujar(id, horizontal, en_a, pixeles) {
            return true;
        }
        let largo = if horizontal { lugar.ancho } else { lugar.alto };
        if *a_lo_ancho != horizontal || en_a.is_some_and(|q| q != es_a) || largo <= 0 {
            return false;
        }
        // Redondeado hacia fuera: un tirón corto también mueve.
        let cambio = (pixeles * 1000 + pixeles.signum() * (largo - 1)) / largo;
        *razon = (*razon + cambio).clamp(RAZON_MENOR, RAZON_MAYOR);
        true
    }

    /// La división que tiene a `id` como hoja directa.
    fn madre(&mut self, id: u32) -> Option<&mut Nodo> {
        let directa = match self {
            Nodo::Hoja(_) => return None,
            Nodo::Division { a, b, .. } => {
                matches!(**a, Nodo::Hoja(h) if h == id) || matches!(**b, Nodo::Hoja(h) if h == id)
            }
        };
        if directa {
            return Some(self);
        }
        let Nodo::Division { a, b, .. } = self else { return None };
        if a.contiene(id) { a.madre(id) } else { b.madre(id) }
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

    pub fn contiene(&self, id: u32) -> bool {
        self.0.as_ref().is_some_and(|n| n.contiene(id))
    }

    /// Pone `nuevo` partiendo el lugar de `junto` (o el del último).
    pub fn insertar(&mut self, nuevo: u32, junto: Option<u32>) {
        self.insertar_con(nuevo, junto, Entrada::FABRICA);
    }

    pub fn insertar_con(&mut self, nuevo: u32, junto: Option<u32>, e: Entrada) {
        let ultimo = self.ids().last().copied();
        let Some(raiz) = &mut self.0 else {
            self.0 = Some(Nodo::Hoja(nuevo));
            return;
        };
        let junto = junto.filter(|j| raiz.contiene(*j)).or(ultimo);
        if let Some(j) = junto {
            raiz.partir(j, nuevo, e);
        }
    }

    pub fn quitar(&mut self, id: u32) {
        self.0 = self.0.take().and_then(|n| n.sin(id));
    }

    /// Cada una pasa al lugar de la otra. Si una no está, la otra toma su número.
    pub fn intercambiar(&mut self, uno: u32, otro: u32) {
        if let Some(n) = &mut self.0 {
            n.cambiar(uno, otro);
        }
    }

    /// El lugar de cada ventana dentro de `area`.
    pub fn repartir(&mut self, area: Rect, separacion: i32) -> Vec<(u32, Rect)> {
        let mut v = Vec::new();
        self.repartir_con(area, &Reparto { separacion: (separacion, separacion), relacion: 1000, conservar: false }, &mut v);
        v
    }

    pub fn repartir_con(&mut self, area: Rect, con: &Reparto, en: &mut Vec<(u32, Rect)>) {
        if let Some(n) = &mut self.0 {
            n.repartir(area, con, en);
        }
    }

    /// Mueve `pixeles` una división vertical (`horizontal`: reparte a lo ancho)
    /// u horizontal de las que encierran a `id`.
    pub fn empujar(&mut self, id: u32, horizontal: bool, en_a: Option<bool>, pixeles: i32) -> bool {
        pixeles != 0 && self.0.as_mut().is_some_and(|n| n.empujar(id, horizontal, en_a, pixeles))
    }

    fn madre(&mut self, id: u32) -> Option<&mut Nodo> {
        self.0.as_mut()?.madre(id)
    }

    /// La división de `id` cambia de sentido.
    pub fn girar(&mut self, id: u32) -> bool {
        let Some(Nodo::Division { eje, a_lo_ancho, .. }) = self.madre(id) else { return false };
        *a_lo_ancho = !*a_lo_ancho;
        *eje = Some(*a_lo_ancho);
        true
    }

    /// Sus dos mitades cambian de lugar.
    pub fn voltear(&mut self, id: u32) -> bool {
        let Some(Nodo::Division { a, b, .. }) = self.madre(id) else { return false };
        core::mem::swap(a, b);
        true
    }

    /// Gira la división cuartos de vuelta hacia la derecha.
    pub fn rotar(&mut self, id: u32, cuartos: i32) -> bool {
        for _ in 0..cuartos.rem_euclid(4) {
            let Some(Nodo::Division { eje, a_lo_ancho, a, b, .. }) = self.madre(id) else { return false };
            // De arriba abajo pasa a derecha e izquierda: las mitades se voltean.
            if !*a_lo_ancho {
                core::mem::swap(a, b);
            }
            *a_lo_ancho = !*a_lo_ancho;
            *eje = Some(*a_lo_ancho);
        }
        true
    }

    /// Fija la razón de su división, o le suma, en milésimas.
    pub fn proporcion(&mut self, id: u32, valor: i32, exacta: bool) -> bool {
        let Some(Nodo::Division { razon, .. }) = self.madre(id) else { return false };
        *razon = if exacta { valor } else { razon.saturating_add(valor) }.clamp(RAZON_MENOR, RAZON_MAYOR);
        true
    }

    /// La ventana pasa a ser una mitad de todo. `estable`: en el lado donde está.
    pub fn a_la_raiz(&mut self, id: u32, estable: bool) -> bool {
        let Some(Nodo::Division { a, razon, eje, .. }) = &self.0 else { return false };
        let primera = a.contiene(id) == estable;
        let e = Entrada { eje: *eje, primera, razon: *razon };
        if !self.contiene(id) {
            return false;
        }
        self.quitar(id);
        let Some(resto) = self.0.take() else {
            self.0 = Some(Nodo::Hoja(id));
            return true;
        };
        self.0 = Some(if primera { Nodo::unir(Nodo::Hoja(id), resto, e) } else { Nodo::unir(resto, Nodo::Hoja(id), e) });
        true
    }
}
