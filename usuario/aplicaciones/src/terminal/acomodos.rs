//! Cómo se reparten las divisiones de una pestaña. Geometría sola: entra el
//! área y sale un rectángulo por división (vacío = no se ve).

use alloc::boxed::Box;
use alloc::vec::Vec;

use dibujo::Rect;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direccion {
    Izquierda,
    Derecha,
    Arriba,
    Abajo,
}

impl Direccion {
    pub fn de(t: &str) -> Option<Direccion> {
        match t {
            "izquierda" => Some(Direccion::Izquierda),
            "derecha" => Some(Direccion::Derecha),
            "arriba" => Some(Direccion::Arriba),
            "abajo" => Some(Direccion::Abajo),
            _ => None,
        }
    }

    fn en_ancho(self) -> bool {
        matches!(self, Direccion::Izquierda | Direccion::Derecha)
    }
}

/// El árbol de `divisiones`.
#[derive(Debug)]
pub enum Nodo {
    Hoja(u32),
    /// `lado`: uno al lado del otro. `parte`: la del primero, en milésimas.
    Corte { lado: bool, parte: i32, a: Box<Nodo>, b: Box<Nodo> },
}

impl Nodo {
    fn tiene(&self, id: u32) -> bool {
        match self {
            Nodo::Hoja(x) => *x == id,
            Nodo::Corte { a, b, .. } => a.tiene(id) || b.tiene(id),
        }
    }

    fn hojas(&self) -> i32 {
        match self {
            Nodo::Hoja(_) => 1,
            Nodo::Corte { a, b, .. } => a.hojas() + b.hojas(),
        }
    }

    /// Parte la hoja de `junto` y pone `nueva` detrás.
    pub fn partir(&mut self, junto: u32, nueva: u32, lado: bool, parte: i32) -> bool {
        match self {
            Nodo::Hoja(x) if *x == junto => {
                *self = Nodo::Corte { lado, parte, a: Box::new(Nodo::Hoja(junto)), b: Box::new(Nodo::Hoja(nueva)) };
                true
            }
            Nodo::Hoja(_) => false,
            Nodo::Corte { a, b, .. } => a.partir(junto, nueva, lado, parte) || b.partir(junto, nueva, lado, parte),
        }
    }

    /// El árbol sin esa hoja; `None` si no queda nada.
    pub fn sin(self, id: u32) -> Option<Nodo> {
        match self {
            Nodo::Hoja(x) => (x != id).then_some(Nodo::Hoja(x)),
            Nodo::Corte { lado, parte, a, b } => match (a.sin(id), b.sin(id)) {
                (Some(a), Some(b)) => Some(Nodo::Corte { lado, parte, a: Box::new(a), b: Box::new(b) }),
                (a, b) => a.or(b),
            },
        }
    }

    pub fn cambiar(&mut self, x: u32, y: u32) {
        match self {
            Nodo::Hoja(h) if *h == x => *h = y,
            Nodo::Hoja(h) if *h == y => *h = x,
            Nodo::Hoja(_) => {}
            Nodo::Corte { a, b, .. } => {
                a.cambiar(x, y);
                b.cambiar(x, y);
            }
        }
    }

    pub fn igualar(&mut self) {
        if let Nodo::Corte { parte, a, b, .. } = self {
            let (n, m) = (a.hojas(), b.hojas());
            *parte = n * 1000 / (n + m);
            a.igualar();
            b.igualar();
        }
    }

    /// El corte más cercano a la hoja `id`, con esa orientación.
    fn corte_de(&mut self, id: u32, lado: bool) -> Option<(&mut i32, bool)> {
        let Nodo::Corte { lado: suyo, parte, a, b } = self else { return None };
        let en_a = a.tiene(id);
        if !en_a && !b.tiene(id) {
            return None;
        }
        let hondo = if en_a { a.corte_de(id, lado) } else { b.corte_de(id, lado) };
        hondo.or_else(|| (*suyo == lado).then_some((parte, en_a)))
    }

    /// Agranda (`milesimas` positivas) la división a lo ancho o a lo alto.
    pub fn estirar(&mut self, id: u32, lado: bool, milesimas: i32) {
        if let Some((parte, en_a)) = self.corte_de(id, lado) {
            *parte = (*parte + if en_a { milesimas } else { -milesimas }).clamp(50, 950);
        }
    }

    /// Cambia la orientación del corte que contiene a `id`; con `invertir`,
    /// además sus dos partes de sitio.
    pub fn girar(&mut self, id: u32, girar: bool, invertir: bool) -> bool {
        let Nodo::Corte { lado, parte, a, b } = self else { return false };
        if a.girar(id, girar, invertir) || b.girar(id, girar, invertir) {
            return true;
        }
        if !a.tiene(id) && !b.tiene(id) {
            return false;
        }
        *lado ^= girar;
        if invertir {
            core::mem::swap(a, b);
            *parte = 1000 - *parte;
        }
        true
    }

    fn repartir(&self, r: Rect, salida: &mut Vec<(u32, Rect)>) {
        match self {
            Nodo::Hoja(id) => salida.push((*id, r)),
            Nodo::Corte { lado, parte, a, b } => {
                let (uno, otro) = cortar(r, *lado, *parte);
                a.repartir(uno, salida);
                b.repartir(otro, salida);
            }
        }
    }
}

fn cortar(r: Rect, lado: bool, parte: i32) -> (Rect, Rect) {
    if lado {
        let n = (i64::from(r.ancho) * i64::from(parte) / 1000) as i32;
        (Rect::nuevo(r.x, r.y, n, r.alto), Rect::nuevo(r.x + n, r.y, r.ancho - n, r.alto))
    } else {
        let n = (i64::from(r.alto) * i64::from(parte) / 1000) as i32;
        (Rect::nuevo(r.x, r.y, r.ancho, n), Rect::nuevo(r.x, r.y + n, r.ancho, r.alto - n))
    }
}

/// Parte `r` según los pesos, a lo ancho o a lo alto.
fn en_fila(r: Rect, lado: bool, ids: &[u32], peso: &dyn Fn(u32) -> i32, salida: &mut Vec<(u32, Rect)>) {
    let total: i64 = ids.iter().map(|&i| i64::from(peso(i))).sum::<i64>().max(1);
    let largo = i64::from(if lado { r.ancho } else { r.alto });
    let mut antes = 0;
    for &id in ids {
        let desde = (largo * antes / total) as i32;
        antes += i64::from(peso(id));
        let n = (largo * antes / total) as i32 - desde;
        let suyo = if lado { Rect::nuevo(r.x + desde, r.y, n, r.alto) } else { Rect::nuevo(r.x, r.y + desde, r.ancho, n) };
        salida.push((id, suyo));
    }
}

pub struct Reparto<'a> {
    pub acomodo: &'a str,
    pub ids: &'a [u32],
    pub activo: u32,
    pub arbol: Option<&'a Nodo>,
    /// La parte de las grandes, en por ciento.
    pub sesgo: i32,
    pub completas: usize,
    pub espejo: bool,
    pub peso: &'a dyn Fn(u32) -> i32,
}

impl Reparto<'_> {
    pub fn de(&self, r: Rect) -> Vec<(u32, Rect)> {
        let mut salida = Vec::with_capacity(self.ids.len());
        let n = self.ids.len();
        match self.acomodo {
            "apilado" => {
                salida.extend(self.ids.iter().map(|&i| (i, if i == self.activo { r } else { Rect::default() })));
            }
            "horizontal" => en_fila(r, true, self.ids, self.peso, &mut salida),
            "vertical" => en_fila(r, false, self.ids, self.peso, &mut salida),
            "rejilla" => {
                let columnas = (1..=n).find(|c| c * c >= n).unwrap_or(1);
                // Las columnas de la izquierda llevan una fila menos si no salen parejas.
                let (base, sobran) = (n / columnas, n % columnas);
                let mut desde = 0;
                for c in 0..columnas {
                    let filas = base + usize::from(c >= columnas - sobran);
                    let x = (i64::from(r.ancho) * c as i64 / columnas as i64) as i32;
                    let fin = (i64::from(r.ancho) * (c as i64 + 1) / columnas as i64) as i32;
                    let columna = Rect::nuevo(r.x + x, r.y, fin - x, r.alto);
                    en_fila(columna, false, &self.ids[desde..desde + filas], self.peso, &mut salida);
                    desde += filas;
                }
            }
            "alto" | "ancho" => {
                let lado = self.acomodo == "alto";
                let k = self.completas.clamp(1, n.max(1));
                let (grandes, chicas) = self.ids.split_at(k.min(n));
                if chicas.is_empty() {
                    en_fila(r, !lado, grandes, self.peso, &mut salida);
                } else {
                    let parte = if self.espejo { 1000 - self.sesgo * 10 } else { self.sesgo * 10 };
                    let (mut a, mut b) = cortar(r, lado, parte);
                    if self.espejo {
                        core::mem::swap(&mut a, &mut b);
                    }
                    en_fila(a, !lado, grandes, self.peso, &mut salida);
                    en_fila(b, !lado, chicas, self.peso, &mut salida);
                }
            }
            _ => match self.arbol {
                Some(a) => a.repartir(r, &mut salida),
                None => en_fila(r, true, self.ids, self.peso, &mut salida),
            },
        }
        salida
    }
}

/// La división vecina de `de` hacia `hacia` entre las que se ven.
pub fn vecina(rects: &[(u32, Rect)], de: u32, hacia: Direccion) -> Option<u32> {
    let r = rects.iter().find(|x| x.0 == de)?.1;
    let distancia = |o: &Rect| match hacia {
        Direccion::Izquierda => r.x - o.derecha(),
        Direccion::Derecha => o.x - r.derecha(),
        Direccion::Arriba => r.y - o.abajo(),
        Direccion::Abajo => o.y - r.abajo(),
    };
    let comun = |o: &Rect| {
        if hacia.en_ancho() { r.abajo().min(o.abajo()) - r.y.max(o.y) } else { r.derecha().min(o.derecha()) - r.x.max(o.x) }
    };
    rects
        .iter()
        .filter(|(i, o)| *i != de && !o.vacio() && distancia(o) >= 0 && comun(o) > 0)
        .min_by_key(|(_, o)| (distancia(o), -comun(o)))
        .map(|x| x.0)
}
