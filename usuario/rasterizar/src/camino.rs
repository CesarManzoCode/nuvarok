//! Transformaciones, caminos y su paso a polígonos: las curvas de Bézier se parten
//! hasta que no se distinguen de la recta, y un trazo (con su grosor, extremos,
//! uniones y guiones) se vuelve el contorno que se rellena.

use alloc::vec::Vec;
use core::f64::consts::PI;

use crate::numeros::{absoluto, arcotangente2, coseno, raiz, seno, techo};

/// `[a b c d e f]` como en PDF y PostScript: `x' = a·x + c·y + e`,
/// `y' = b·x + d·y + f`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Matriz {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub e: f64,
    pub f: f64,
}

impl Matriz {
    pub const IDENTIDAD: Matriz = Matriz { a: 1.0, b: 0.0, c: 0.0, d: 1.0, e: 0.0, f: 0.0 };

    pub fn nueva(a: f64, b: f64, c: f64, d: f64, e: f64, f: f64) -> Matriz {
        Matriz { a, b, c, d, e, f }
    }

    pub fn traslacion(x: f64, y: f64) -> Matriz {
        Matriz::nueva(1.0, 0.0, 0.0, 1.0, x, y)
    }

    pub fn escala(x: f64, y: f64) -> Matriz {
        Matriz::nueva(x, 0.0, 0.0, y, 0.0, 0.0)
    }

    /// Primero `self` y después `m`.
    pub fn luego(&self, m: &Matriz) -> Matriz {
        Matriz {
            a: self.a * m.a + self.b * m.c,
            b: self.a * m.b + self.b * m.d,
            c: self.c * m.a + self.d * m.c,
            d: self.c * m.b + self.d * m.d,
            e: self.e * m.a + self.f * m.c + m.e,
            f: self.e * m.b + self.f * m.d + m.f,
        }
    }

    pub fn aplicar(&self, x: f64, y: f64) -> (f64, f64) {
        (self.a * x + self.c * y + self.e, self.b * x + self.d * y + self.f)
    }

    /// Sin la traslación.
    pub fn aplicar_vector(&self, x: f64, y: f64) -> (f64, f64) {
        (self.a * x + self.c * y, self.b * x + self.d * y)
    }

    pub fn determinante(&self) -> f64 {
        self.a * self.d - self.b * self.c
    }

    pub fn inversa(&self) -> Option<Matriz> {
        let det = self.determinante();
        if !(absoluto(det) > 1e-12) || !det.is_finite() {
            return None;
        }
        let (a, b, c, d) = (self.d / det, -self.b / det, -self.c / det, self.a / det);
        Some(Matriz { a, b, c, d, e: -(self.e * a + self.f * c), f: -(self.e * b + self.f * d) })
    }

    /// Cuánto agranda como mucho (una cota de la mayor dilatación).
    pub fn dilatacion(&self) -> f64 {
        raiz(self.a * self.a + self.b * self.b + self.c * self.c + self.d * self.d)
    }
}

/// Un tramo de un camino, en las coordenadas en que se construye.
#[derive(Clone, Copy, Debug)]
pub enum Tramo {
    Mover(f64, f64),
    Linea(f64, f64),
    Curva(f64, f64, f64, f64, f64, f64),
    Cerrar,
}

/// Lo más que mide un camino.
pub const MAX_TRAMOS: usize = 1 << 20;

#[derive(Clone, Debug, Default)]
pub struct Camino {
    tramos: Vec<Tramo>,
    /// El punto actual y el inicio del subcamino.
    pub actual: Option<(f64, f64)>,
    inicio: (f64, f64),
}

impl Camino {
    pub fn tramos(&self) -> &[Tramo] {
        &self.tramos
    }

    pub fn vacio(&self) -> bool {
        self.tramos.is_empty()
    }

    pub fn limpiar(&mut self) {
        self.tramos.clear();
        self.actual = None;
    }

    fn agregar(&mut self, t: Tramo) {
        if self.tramos.len() < MAX_TRAMOS {
            self.tramos.push(t);
        }
    }

    pub fn mover(&mut self, x: f64, y: f64) {
        if matches!(self.tramos.last(), Some(Tramo::Mover(..))) {
            self.tramos.pop();
        }
        self.agregar(Tramo::Mover(x, y));
        self.actual = Some((x, y));
        self.inicio = (x, y);
    }

    pub fn linea(&mut self, x: f64, y: f64) {
        if self.actual.is_none() {
            self.mover(x, y);
            return;
        }
        self.agregar(Tramo::Linea(x, y));
        self.actual = Some((x, y));
    }

    #[allow(clippy::too_many_arguments)]
    pub fn curva(&mut self, x1: f64, y1: f64, x2: f64, y2: f64, x3: f64, y3: f64) {
        if self.actual.is_none() {
            self.mover(x1, y1);
        }
        self.agregar(Tramo::Curva(x1, y1, x2, y2, x3, y3));
        self.actual = Some((x3, y3));
    }

    pub fn cerrar(&mut self) {
        if self.actual.is_some() {
            self.agregar(Tramo::Cerrar);
            self.actual = Some(self.inicio);
        }
    }

    pub fn rectangulo(&mut self, x: f64, y: f64, w: f64, h: f64) {
        self.mover(x, y);
        self.linea(x + w, y);
        self.linea(x + w, y + h);
        self.linea(x, y + h);
        self.cerrar();
    }

    /// Un arco de centro (cx, cy) y radio r, de `desde` a `hasta` radianes (en
    /// sentido creciente si `hasta` > `desde`), unido al punto actual.
    pub fn arco(&mut self, cx: f64, cy: f64, r: f64, desde: f64, hasta: f64) {
        let total = (hasta - desde).clamp(-64.0 * PI, 64.0 * PI);
        let n = (techo(absoluto(total) / (PI / 2.0)) as usize).clamp(1, 256);
        let paso = total / n as f64;
        // Largo de las tangentes de la curva que sigue a un arco de `paso`.
        let k = 4.0 / 3.0 * seno(paso / 4.0) / coseno(paso / 4.0);
        let mut a = desde;
        let punto = |a: f64| (cx + r * coseno(a), cy + r * seno(a));
        let (x0, y0) = punto(a);
        if self.actual.is_some() {
            self.linea(x0, y0);
        } else {
            self.mover(x0, y0);
        }
        for _ in 0..n {
            let b = a + paso;
            let (xa, ya) = punto(a);
            let (xb, yb) = punto(b);
            self.curva(
                xa - k * r * seno(a),
                ya + k * r * coseno(a),
                xb + k * r * seno(b),
                yb - k * r * coseno(b),
                xb,
                yb,
            );
            a = b;
        }
    }

    /// El mismo camino transformado.
    pub fn transformado(&self, m: &Matriz) -> Camino {
        let t = |x, y| m.aplicar(x, y);
        let tramos = self
            .tramos
            .iter()
            .map(|&tramo| match tramo {
                Tramo::Mover(x, y) => {
                    let (x, y) = t(x, y);
                    Tramo::Mover(x, y)
                }
                Tramo::Linea(x, y) => {
                    let (x, y) = t(x, y);
                    Tramo::Linea(x, y)
                }
                Tramo::Curva(a, b, c, d, e, f) => {
                    let ((a, b), (c, d), (e, f)) = (t(a, b), t(c, d), t(e, f));
                    Tramo::Curva(a, b, c, d, e, f)
                }
                Tramo::Cerrar => Tramo::Cerrar,
            })
            .collect();
        Camino { tramos, actual: self.actual.map(|(x, y)| t(x, y)), inicio: t(self.inicio.0, self.inicio.1) }
    }

    /// Las líneas quebradas de cada subcamino (con si está cerrado), ya en la hoja:
    /// `m` lleva del camino a píxeles.
    pub fn quebradas(&self, m: &Matriz) -> Vec<(Vec<(f64, f64)>, bool)> {
        let mut todas = Vec::new();
        let mut actual: Vec<(f64, f64)> = Vec::new();
        let mut puntos = 0usize;
        for &tramo in &self.tramos {
            match tramo {
                Tramo::Mover(x, y) => {
                    if actual.len() > 1 {
                        todas.push((core::mem::take(&mut actual), false));
                    }
                    actual.clear();
                    actual.push(m.aplicar(x, y));
                }
                Tramo::Linea(x, y) => actual.push(m.aplicar(x, y)),
                Tramo::Curva(x1, y1, x2, y2, x3, y3) => {
                    if let Some(&p0) = actual.last() {
                        let p = [p0, m.aplicar(x1, y1), m.aplicar(x2, y2), m.aplicar(x3, y3)];
                        partir(&p, &mut actual);
                    }
                }
                Tramo::Cerrar => {
                    if let Some(&primero) = actual.first() {
                        todas.push((core::mem::take(&mut actual), true));
                        // Lo que siga sale del inicio del subcamino.
                        actual.push(primero);
                    }
                }
            }
            puntos = puntos.saturating_add(1);
            if puntos > MAX_TRAMOS {
                break;
            }
        }
        if actual.len() > 1 {
            todas.push((actual, false));
        }
        todas
    }

    /// Los polígonos para rellenar.
    pub fn poligonos(&self, m: &Matriz) -> Poligonos {
        let mut p = Poligonos::default();
        for (q, _) in self.quebradas(m) {
            p.agregar(&q);
        }
        p
    }
}

/// Parte una curva en rectas que se alejan de ella menos de 0,1 px.
fn partir(p: &[(f64, f64); 4], salida: &mut Vec<(f64, f64)>) {
    let d = |i: usize| {
        let x = p[i - 1].0 - 2.0 * p[i].0 + p[i + 1].0;
        let y = p[i - 1].1 - 2.0 * p[i].1 + p[i + 1].1;
        absoluto(x).max(absoluto(y))
    };
    let desvio = d(1).max(d(2));
    let n = (techo(raiz(desvio * 7.5)) as usize).clamp(1, 512);
    for k in 1..=n {
        let t = k as f64 / n as f64;
        let u = 1.0 - t;
        let (a, b, c, e) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
        salida.push((
            a * p[0].0 + b * p[1].0 + c * p[2].0 + e * p[3].0,
            a * p[0].1 + b * p[1].1 + c * p[2].1 + e * p[3].1,
        ));
    }
}

/// Polígonos en 1/256 de píxel.
#[derive(Default, Clone)]
pub struct Poligonos {
    lista: Vec<Vec<(i32, i32)>>,
}

fn fijo(v: f64) -> i32 {
    // Lo que cae muy fuera de cualquier hoja se acota.
    (v.clamp(-1_000_000.0, 1_000_000.0) * 256.0) as i32
}

impl Poligonos {
    pub fn lista(&self) -> &[Vec<(i32, i32)>] {
        &self.lista
    }

    pub fn vacio(&self) -> bool {
        self.lista.is_empty()
    }

    pub fn agregar(&mut self, puntos: &[(f64, f64)]) {
        if puntos.len() >= 2 {
            self.lista.push(puntos.iter().map(|&(x, y)| (fijo(x), fijo(y))).collect());
        }
    }

    /// Si son un solo rectángulo de lados rectos: `(x0, y0, x1, y1)` en píxeles.
    pub fn rectangulo(&self) -> Option<(f64, f64, f64, f64)> {
        let [p] = self.lista.as_slice() else { return None };
        let p = match p.as_slice() {
            [a, b, c, d] => [*a, *b, *c, *d],
            [a, b, c, d, e] if a == e => [*a, *b, *c, *d],
            _ => return None,
        };
        let recto = (0..4).all(|k| {
            let (a, b) = (p[k], p[(k + 1) % 4]);
            a.0 == b.0 || a.1 == b.1
        });
        if !recto {
            return None;
        }
        let xs = p.map(|q| q.0);
        let ys = p.map(|q| q.1);
        let de = |v: i32| f64::from(v) / 256.0;
        Some((
            de(xs.into_iter().min()?),
            de(ys.into_iter().min()?),
            de(xs.into_iter().max()?),
            de(ys.into_iter().max()?),
        ))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Extremo {
    Romo,
    Redondo,
    Cuadrado,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Union {
    Inglete,
    Redonda,
    Bisel,
}

/// Cómo se traza.
#[derive(Clone, Debug)]
pub struct Pluma {
    /// En las coordenadas del usuario; 0 es la línea más fina (un píxel).
    pub grosor: f64,
    pub extremo: Extremo,
    pub union: Union,
    pub limite_inglete: f64,
    pub guiones: Vec<f64>,
    pub fase: f64,
}

impl Default for Pluma {
    fn default() -> Pluma {
        Pluma {
            grosor: 1.0,
            extremo: Extremo::Romo,
            union: Union::Inglete,
            limite_inglete: 10.0,
            guiones: Vec::new(),
            fase: 0.0,
        }
    }
}

/// Parte una quebrada según los guiones (todo en unidades de `q`).
fn guionear(q: &[(f64, f64)], cerrada: bool, guiones: &[f64], fase: f64) -> Vec<Vec<(f64, f64)>> {
    let total: f64 = guiones.iter().sum();
    if !(total > 0.01) || guiones.iter().any(|&g| g < 0.0) {
        return Vec::new();
    }
    let mut puntos = q.to_vec();
    if cerrada && let Some(&p) = q.first() {
        puntos.push(p);
    }
    let n = guiones.len();
    // Con un número impar de guiones, la alternancia se repite dos veces.
    let mut k = 0usize;
    let mut pintando = true;
    let periodo = if n % 2 == 1 { total * 2.0 } else { total };
    let mut falta = fase - periodo * crate::numeros::piso(fase / periodo);
    while falta >= guiones[k % n] && k < 2 * n {
        falta -= guiones[k % n];
        k += 1;
        pintando = !pintando;
    }
    let mut resto = guiones[k % n] - falta;
    let mut salida = Vec::new();
    let mut actual: Vec<(f64, f64)> = Vec::new();
    if pintando && let Some(&p) = puntos.first() {
        actual.push(p);
    }
    let mut pasos = 0usize;
    for par in puntos.windows(2) {
        let (mut a, b) = (par[0], par[1]);
        loop {
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let largo = raiz(dx * dx + dy * dy);
            if largo <= resto {
                resto -= largo;
                if pintando {
                    actual.push(b);
                }
                break;
            }
            let t = resto / largo;
            a = (a.0 + dx * t, a.1 + dy * t);
            if pintando {
                actual.push(a);
                salida.push(core::mem::take(&mut actual));
            }
            k += 1;
            pintando = !pintando;
            resto = guiones[k % n];
            if pintando {
                actual.push(a);
            }
            pasos += 1;
            if pasos > 100_000 {
                return salida;
            }
        }
    }
    if actual.len() > 1 {
        salida.push(actual);
    }
    salida
}

/// El contorno de un trazo del camino: `ctm` lleva del usuario a la hoja. Todo se
/// orienta igual, así los trozos que se pisan se suman al rellenar por enrollado.
pub fn trazar(camino: &Camino, ctm: &Matriz, pluma: &Pluma) -> Poligonos {
    let mut salida = Poligonos::default();
    let Some(inversa) = ctm.inversa() else { return salida };
    // Se traza en coordenadas del usuario (así el grosor se deforma como debe) y
    // cada punto se lleva a la hoja.
    let escala = ctm.dilatacion() / core::f64::consts::SQRT_2;
    let fino = if escala > 0.0 { 0.9 / escala } else { 1.0 };
    let medio = (if pluma.grosor * escala < 0.9 { fino } else { pluma.grosor }) / 2.0;
    // Las curvas se parten en la hoja y se devuelven al usuario.
    for (q, cerrada) in camino.quebradas(ctm) {
        let q: Vec<(f64, f64)> = q.iter().map(|&(x, y)| inversa.aplicar(x, y)).collect();
        if pluma.guiones.is_empty() {
            trazar_quebrada(&q, cerrada, medio, pluma, escala, ctm, &mut salida);
        } else {
            for parte in guionear(&q, cerrada, &pluma.guiones, pluma.fase) {
                trazar_quebrada(&parte, false, medio, pluma, escala, ctm, &mut salida);
            }
        }
    }
    salida
}

/// Agrega un polígono con la orientación positiva en la hoja.
fn agregar_orientado(salida: &mut Poligonos, puntos: &[(f64, f64)], ctm: &Matriz) {
    let mut v: Vec<(f64, f64)> = puntos.iter().map(|&(x, y)| ctm.aplicar(x, y)).collect();
    let mut area = 0.0;
    for k in 0..v.len() {
        let (a, b) = (v[k], v[(k + 1) % v.len()]);
        area += a.0 * b.1 - b.0 * a.1;
    }
    if area < 0.0 {
        v.reverse();
    }
    salida.agregar(&v);
}

fn circulo(centro: (f64, f64), radio: f64, escala: f64, ctm: &Matriz, salida: &mut Poligonos) {
    let n = (techo(raiz(radio * escala) * 4.0) as usize).clamp(8, 128);
    let v: Vec<(f64, f64)> = (0..n)
        .map(|k| {
            let a = 2.0 * PI * k as f64 / n as f64;
            (centro.0 + radio * coseno(a), centro.1 + radio * seno(a))
        })
        .collect();
    agregar_orientado(salida, &v, ctm);
}

fn trazar_quebrada(q: &[(f64, f64)], cerrada: bool, medio: f64, pluma: &Pluma, escala: f64, ctm: &Matriz, salida: &mut Poligonos) {
    let mut v: Vec<(f64, f64)> = Vec::with_capacity(q.len() + 1);
    for &p in q {
        if v.last().is_none_or(|&u: &(f64, f64)| absoluto(u.0 - p.0) + absoluto(u.1 - p.1) > 1e-9) {
            v.push(p);
        }
    }
    if cerrada && v.len() > 2 && v.first() == v.last() {
        v.pop();
    }
    if v.len() < 2 {
        // Un punto solo se ve si los extremos sobresalen.
        if let Some(&p) = v.first() {
            match pluma.extremo {
                Extremo::Redondo => circulo(p, medio, escala, ctm, salida),
                Extremo::Cuadrado => agregar_orientado(
                    salida,
                    &[(p.0 - medio, p.1 - medio), (p.0 + medio, p.1 - medio), (p.0 + medio, p.1 + medio), (p.0 - medio, p.1 + medio)],
                    ctm,
                ),
                Extremo::Romo => {}
            }
        }
        return;
    }
    let n = v.len();
    let segmentos = if cerrada { n } else { n - 1 };
    let direccion = |i: usize| {
        let (a, b) = (v[i % n], v[(i + 1) % n]);
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let l = raiz(dx * dx + dy * dy).max(1e-12);
        (dx / l, dy / l)
    };
    for i in 0..segmentos {
        let (mut a, mut b) = (v[i % n], v[(i + 1) % n]);
        let (ux, uy) = direccion(i);
        if !cerrada && pluma.extremo == Extremo::Cuadrado {
            if i == 0 {
                a = (a.0 - ux * medio, a.1 - uy * medio);
            }
            if i == segmentos - 1 {
                b = (b.0 + ux * medio, b.1 + uy * medio);
            }
        }
        let (px, py) = (-uy * medio, ux * medio);
        agregar_orientado(salida, &[(a.0 + px, a.1 + py), (b.0 + px, b.1 + py), (b.0 - px, b.1 - py), (a.0 - px, a.1 - py)], ctm);
    }
    // Las uniones.
    let primera = usize::from(!cerrada);
    let ultima = if cerrada { n } else { n - 1 };
    for i in primera..ultima {
        let p = v[i];
        let (ax, ay) = direccion(i + n - 1);
        let (bx, by) = direccion(i);
        let giro = ax * by - ay * bx;
        if absoluto(giro) < 1e-9 && ax * bx + ay * by > 0.0 {
            continue;
        }
        if pluma.union == Union::Redonda {
            circulo(p, medio, escala, ctm, salida);
            continue;
        }
        // Del lado de fuera del giro.
        let s = if giro > 0.0 { -1.0 } else { 1.0 };
        let a = (p.0 - s * ay * medio, p.1 + s * ax * medio);
        let b = (p.0 - s * by * medio, p.1 + s * bx * medio);
        let angulo = arcotangente2(giro, ax * bx + ay * by);
        // El largo del inglete entre el grosor: 1 / sen(ángulo interior / 2).
        let mitad = coseno(angulo / 2.0);
        if pluma.union == Union::Inglete && mitad > 1e-6 && 1.0 / mitad <= pluma.limite_inglete && absoluto(giro) > 1e-9 {
            let t = ((b.0 - a.0) * by - (b.1 - a.1) * bx) / giro;
            let punta = (a.0 + ax * t, a.1 + ay * t);
            agregar_orientado(salida, &[p, a, punta, b], ctm);
        } else {
            agregar_orientado(salida, &[p, a, b], ctm);
        }
    }
    if !cerrada && pluma.extremo == Extremo::Redondo {
        circulo(v[0], medio, escala, ctm, salida);
        circulo(v[n - 1], medio, escala, ctm, salida);
    }
}
