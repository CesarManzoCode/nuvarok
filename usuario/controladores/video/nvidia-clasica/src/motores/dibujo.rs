//! De un cuadro a lanzamientos de cómputo. El procesador lee los vértices, los
//! pasa por la matriz, recorta y calcula las aristas y los planos de cada
//! triángulo; el motor rellena sus píxeles con los sombreadores de `sombreador`.
//!
//! La cobertura es exacta: las posiciones se redondean a una fracción de píxel y
//! las aristas se prueban en enteros, así que dos triángulos que comparten una
//! arista no pisan ni dejan ningún píxel. Por eso solo se espera entre dos
//! triángulos cuando de verdad se montan.

use alloc::format;
use alloc::vec::Vec;

use controlador::familias::video::cuadro::{Borde, Comparacion, Cuadro, Descarte, Filtro, LARGO_VERTICE, Llamada, Mezcla, Sombreado, Textura, Zona};
use controlador::familias::video::{Formato, Superficie};
use controlador::{Causa, Fallo};

use crate::motores::computo::Constantes;
use crate::motores::sombreador::{Constante as K, Cual};

/// Lado máximo de un destino o una textura.
pub const LADO_MAXIMO: u32 = 16384;
/// Índices de un dibujo, como mucho.
const INDICES_MAXIMOS: u32 = 3 << 20;
/// Vértices entre el índice menor y el mayor de un dibujo, como mucho.
const VERTICES_MAXIMOS: usize = 4 << 20;
/// Fracción de píxel en que se comparan las huellas.
const FINO: u32 = 8;
/// Tope de lo que suma una arista dentro de una baldosa: cabe con su término
/// fijo en 32 bits con signo.
const TOPE_ARISTA: i64 = (1 << 30) - 1;

/// Lo que pinta un lanzamiento, para saber si se monta con otro.
#[derive(Clone, Copy)]
pub struct Huella {
    /// x0, y0, x1, y1 en píxeles, sin incluir los finales.
    caja: [i64; 4],
    /// Las esquinas en 1/256 de píxel, en el sentido del reloj; sin ellas, la
    /// caja entera.
    puntas: Option<[(i64, i64); 3]>,
}

impl Huella {
    pub fn se_monta(&self, otra: &Huella) -> bool {
        let (a, b) = (&self.caja, &otra.caja);
        if a[0] >= b[2] || b[0] >= a[2] || a[1] >= b[3] || b[1] >= a[3] {
            return false;
        }
        match (&self.puntas, &otra.puntas) {
            (Some(p), Some(q)) => !separa(p, q) && !separa(q, p),
            _ => true,
        }
    }
}

/// Si alguna arista de `p` deja a `q` entero del otro lado.
fn separa(p: &[(i64, i64); 3], q: &[(i64, i64); 3]) -> bool {
    [(p[0], p[1]), (p[1], p[2]), (p[2], p[0])].iter().any(|&(d, h)| q.iter().all(|&v| lado(d, h, v) <= 0))
}

/// Positivo si `v` queda dentro de la arista de `d` a `h`.
fn lado(d: (i64, i64), h: (i64, i64), v: (i64, i64)) -> i64 {
    (h.0 - d.0) * (v.1 - d.1) - (h.1 - d.1) * (v.0 - d.0)
}

/// Un lanzamiento listo.
pub struct Lanzamiento {
    pub cual: Cual,
    pub constantes: Constantes,
    pub huella: Huella,
}

/// Quién los recibe, en orden.
pub type Recibir<'a> = dyn FnMut(Lanzamiento) -> Result<(), Fallo> + 'a;

/// Dónde está cada color en los 32 bits de un píxel.
#[derive(Clone, Copy)]
struct Colores {
    /// Corrimiento de rojo, verde, azul y alfa.
    corrido: [u32; 4],
    /// Valor máximo de cada uno; alfa 0 si no tiene.
    maximo: [u32; 4],
}

impl Colores {
    fn de(f: Formato) -> Result<Colores, Fallo> {
        let (corrido, m, alfa) = match f {
            Formato::Xrgb8888 => ([16, 8, 0, 24], 255, 0),
            Formato::Argb8888 => ([16, 8, 0, 24], 255, 255),
            Formato::Xbgr8888 => ([0, 8, 16, 24], 255, 0),
            Formato::Abgr8888 => ([0, 8, 16, 24], 255, 255),
            Formato::Xrgb2101010 => ([20, 10, 0, 30], 1023, 0),
            Formato::Argb2101010 => ([20, 10, 0, 30], 1023, 3),
            Formato::Xbgr2101010 => ([0, 10, 20, 30], 1023, 0),
            Formato::Abgr2101010 => ([0, 10, 20, 30], 1023, 3),
            _ => return Err(Fallo::no_soportado(&format!("dibujar con el formato {f:?}"))),
        };
        Ok(Colores { corrido, maximo: [m, m, m, alfa] })
    }
}

/// Una imagen lineal en el espacio del canal.
#[derive(Clone, Copy, Debug)]
pub struct Imagen {
    pub direccion: u64,
    pub ancho: u32,
    pub alto: u32,
    pub paso: u32,
    pub formato: Formato,
}

impl From<&Superficie> for Imagen {
    fn from(s: &Superficie) -> Imagen {
        Imagen { direccion: s.direccion, ancho: s.ancho, alto: s.alto, paso: s.paso, formato: s.formato.into() }
    }
}

impl Imagen {
    /// La memoria que ocupa, comprobada.
    pub fn zona(&self) -> Result<Zona, Fallo> {
        let bien = (1..=LADO_MAXIMO).contains(&self.ancho)
            && (1..=LADO_MAXIMO).contains(&self.alto)
            && self.paso % 256 == 0
            && u64::from(self.paso) >= u64::from(self.ancho) * u64::from(self.formato.bytes())
            && self.paso <= 1 << 16
            && self.direccion % 4 == 0;
        let zona = Zona::nueva(self.direccion, u64::from(self.paso) * u64::from(self.alto));
        if !bien || zona.fin().is_none() {
            return Err(argumento(format!("superficie que el motor no puede usar: {self:?}")));
        }
        Ok(zona)
    }
}

fn argumento(t: impl Into<alloc::string::String>) -> Fallo {
    Fallo::nuevo(Causa::Argumento, t)
}

/// Bytes de la profundidad de una superficie: `f32` por píxel, línea tras línea.
pub fn largo_profundidad(ancho: u32, alto: u32) -> u64 {
    u64::from(ancho) * u64::from(alto) * 4
}

/// Memoria que usa un cuadro, comprobada: qué zona, si la escribe y qué es.
pub fn usos(c: &Cuadro) -> Result<Vec<(Zona, bool, &'static str)>, Fallo> {
    let destino = Imagen::from(&c.destino).zona()?;
    let mut v = alloc::vec![(destino, true, "el destino")];
    if let Some(p) = &c.profundidad {
        let z = Zona::nueva(p.direccion, largo_profundidad(c.destino.ancho, c.destino.alto));
        if p.direccion % 0x1_0000 != 0 || z.fin().is_none() || z.cruza(&destino) {
            return Err(argumento(format!("la profundidad en {:#x} no es múltiplo de 64 KiB o se cruza con el destino", p.direccion)));
        }
        v.push((z, true, "la profundidad"));
    }
    if c.profundidad.is_none() && c.limpiar_z.is_some() {
        return Err(argumento("se pide limpiar la profundidad y el cuadro no la tiene"));
    }
    if c.limpiar_z.is_some_and(|z| !(0.0..=1.0).contains(&z)) {
        return Err(argumento("la profundidad con que se limpia va de 0 a 1"));
    }
    let escritas = v.len();
    for (n, d) in c.dibujos.iter().enumerate() {
        let falla = |t: &str| Err(argumento(format!("dibujo {n} del cuadro: {t}")));
        if d.cuenta == 0 || d.cuenta % 3 != 0 || d.cuenta > INDICES_MAXIMOS {
            return falla(&format!("{} índices: van de 3 en 3, hasta {INDICES_MAXIMOS}", d.cuenta));
        }
        let largo = u64::from(d.cuenta) * d.ancho_indice.bytes();
        if d.indices.direccion % d.ancho_indice.bytes() != 0 || largo > d.indices.largo {
            return falla(&format!("{} índices no caben alineados en {:x?}", d.cuenta, d.indices));
        }
        if (d.prueba.is_some() || d.escribir_z) && c.profundidad.is_none() {
            return falla("usa profundidad y el cuadro no la tiene");
        }
        if let Some(w) = &d.ventana {
            let cerca = |x: f32| (-16384.0..=16384.0).contains(&x);
            let bien = cerca(w.x)
                && cerca(w.y)
                && (0.0..=16384.0).contains(&w.ancho)
                && (0.0..=16384.0).contains(&w.alto)
                && (0.0..=1.0).contains(&w.z_cerca)
                && (0.0..=1.0).contains(&w.z_lejos);
            if !bien {
                return falla(&format!("la ventana {w:?} se sale de lo que se puede"));
            }
        }
        v.push((d.vertices, false, "los vértices"));
        v.push((d.indices, false, "los índices"));
        match &d.sombreado {
            Sombreado::Color => {}
            Sombreado::Textura(t) | Sombreado::TexturaAlfa(t) => {
                let z = Imagen::from(&t.superficie).zona()?;
                if v[..escritas].iter().any(|(e, _, _)| e.cruza(&z)) {
                    return falla("la textura se cruza con lo que el cuadro escribe");
                }
                v.push((z, false, "una textura"));
            }
            Sombreado::Propios(_) => {
                return Err(Fallo::no_soportado(
                    "los sombreadores propios: el contrato de `Programa` es el de GCN, y aquí solo dibujan los del módulo",
                ));
            }
        }
    }
    Ok(v)
}

/// Lo que comparten los lanzamientos de un dibujo.
struct Pincel {
    base: Constantes,
    cual: Cual,
    destino: Imagen,
    /// Dirección de la profundidad.
    z: Option<u64>,
    ventana: [f64; 6],
    /// x0, y0, x1, y1 donde se puede pintar.
    recorte: [i64; 4],
    /// Bits de la fracción de píxel.
    fraccion: u32,
}

/// Cómo se junta lo que sale con lo que había.
fn mezclar(k: &mut Constantes, m: Mezcla) {
    let (k0, k1, k2, k3) = match m {
        Mezcla::Ninguna => (1.0, 0.0, 0.0, 0.0),
        Mezcla::Premultiplicada => (1.0, 0.0, 1.0, -1.0),
        Mezcla::Recta => (0.0, 1.0, 1.0, -1.0),
        Mezcla::Suma => (1.0, 0.0, 1.0, 0.0),
    };
    for (c, v) in [(K::K0, k0), (K::K1, k1), (K::K2, k2), (K::K3, k3)] {
        k.f(c, v);
    }
    k.n(K::Dleer, u32::from(m != Mezcla::Ninguna));
}

impl Pincel {
    fn nuevo(destino: Imagen, z: Option<u64>) -> Result<Pincel, Fallo> {
        let mut k = Constantes::vacias();
        let c = Colores::de(destino.formato)?;
        for (i, (s, m, e, p)) in [
            (K::Dsr, K::Dmr, K::Der, K::Per),
            (K::Dsg, K::Dmg, K::Deg, K::Peg),
            (K::Dsb, K::Dmb, K::Deb, K::Peb),
            (K::Dsa, K::Dma, K::Dea, K::Pea),
        ]
        .into_iter()
        .enumerate()
        {
            let maximo = c.maximo[i];
            k.n(s, c.corrido[i]);
            k.n(m, maximo);
            k.f(e, if maximo == 0 { 0.0 } else { 1.0 / maximo as f32 });
            k.f(p, maximo as f32);
        }
        if c.maximo[3] == 0 {
            // Lo que no se usa queda en unos, como opaco.
            k.n(K::Dfijo, u32::MAX << c.corrido[3]);
        }
        k.n(K::Dpaso, destino.paso);
        k.n(K::Zpaso, destino.ancho * 4);
        k.n(K::Cescribir, 1);
        k.n(K::Znada, 1);
        k.n(K::Zmenor, 1);
        k.n(K::Zigual, 1);
        k.n(K::Zmayor, 1);
        mezclar(&mut k, Mezcla::Ninguna);
        let (w, h) = (f64::from(destino.ancho), f64::from(destino.alto));
        Ok(Pincel {
            base: k,
            cual: Cual::Color,
            destino,
            z,
            ventana: [0.0, 0.0, w, h, 0.0, 1.0],
            recorte: [0, 0, i64::from(destino.ancho), i64::from(destino.alto)],
            fraccion: FINO,
        })
    }

    fn textura(&mut self, i: &Imagen, filtro: Filtro, borde: Borde, con_alfa: bool) -> Result<(), Fallo> {
        let c = Colores::de(i.formato)?;
        let k = &mut self.base;
        for (n, (s, m, e)) in
            [(K::Tsr, K::Tmr, K::Ter), (K::Tsg, K::Tmg, K::Teg), (K::Tsb, K::Tmb, K::Teb), (K::Tsa, K::Tma, K::Tea)].into_iter().enumerate()
        {
            k.n(s, c.corrido[n]);
            k.n(m, c.maximo[n]);
            k.f(e, if c.maximo[n] == 0 { 0.0 } else { 1.0 / c.maximo[n] as f32 });
        }
        if !con_alfa || c.maximo[3] == 0 {
            k.f(K::Tea, 0.0);
            k.f(K::Tsesgo, 1.0);
        }
        let (por, per, max) = match borde {
            Borde::Repetir => (1.0, 1.0, f32::INFINITY),
            Borde::Espejo => (0.5, 2.0, 1.0),
            Borde::Estirar => (0.0, 0.0, f32::INFINITY),
        };
        for (a, b, c) in [(K::Upor, K::Uper, K::Umax), (K::Vpor, K::Vper, K::Vmax)] {
            k.f(a, por);
            k.f(b, per);
            k.f(c, max);
        }
        let repite = borde == Borde::Repetir;
        let lados = [(K::Tancho, K::Tanchob, K::Tanchom, i.ancho), (K::Talto, K::Taltob, K::Taltom, i.alto)];
        for (tamano, tope, ultimo, v) in lados {
            k.n(tamano, v);
            k.i(tope, if repite { v as i32 } else { i32::MAX });
            k.n(ultimo, v - 1);
        }
        k.i(K::Tmin, if repite { 0 } else { i32::MIN });
        let bilineal = filtro == Filtro::Bilineal;
        k.f(K::Tmedio, if bilineal { 0.5 } else { 0.0 });
        k.f(K::Tlineal, 1.0);
        k.n(K::TdirLo, i.direccion as u32);
        k.n(K::TdirHi, (i.direccion >> 32) as u32);
        k.n(K::Tpaso, i.paso);
        self.cual = if bilineal { Cual::Bilineal } else { Cual::Vecino };
        Ok(())
    }

    /// Un lanzamiento para la baldosa (x, y, ancho, alto) del destino.
    fn baldosa(&self, x: i64, y: i64, ancho: i64, alto: i64) -> Constantes {
        let mut k = self.base.clone();
        let direccion = |base: u64, paso: u32| base + y as u64 * u64::from(paso) + x as u64 * 4;
        k.n(K::Ancho, ancho as u32);
        k.n(K::Alto, alto as u32);
        let d = direccion(self.destino.direccion, self.destino.paso);
        k.n(K::DdirLo, d as u32);
        k.n(K::DdirHi, (d >> 32) as u32);
        if let Some(z) = self.z {
            let d = direccion(z, self.destino.ancho * 4);
            k.n(K::ZdirLo, d as u32);
            k.n(K::ZdirHi, (d >> 32) as u32);
        }
        k
    }

    /// Un rectángulo del mismo color y la misma profundidad.
    fn rectangulo(&self, caja: [i64; 4], color: [f32; 4], z: f32, uv: Option<[f32; 4]>, dar: &mut Recibir<'_>) -> Result<(), Fallo> {
        let (w, h) = (caja[2] - caja[0], caja[3] - caja[1]);
        if w <= 0 || h <= 0 {
            return Ok(());
        }
        let mut k = self.baldosa(caja[0], caja[1], w, h);
        k.f(K::Wc, 1.0);
        k.f(K::Zc, z);
        for (c, v) in [K::Rc, K::Gc, K::Bc, K::Ac].into_iter().zip(color) {
            k.f(c, v);
        }
        if let Some([du, u, dv, v]) = uv {
            k.f(K::Ua, du);
            k.f(K::Uc, u);
            k.f(K::Vb, dv);
            k.f(K::Vc, v);
        }
        dar(Lanzamiento { cual: self.cual, constantes: k, huella: Huella { caja, puntas: None } })
    }

    fn triangulo(&self, v: [&Punto; 3], descarte: Descarte, dar: &mut Recibir<'_>) -> Result<(), Fallo> {
        let s = self.fraccion;
        let escala = f64::from(1u32 << s);
        let pantalla = |p: &Punto| -> (i64, i64, f64, f64) {
            let w = f64::from(p.pos[3]);
            let x = self.ventana[0] + (f64::from(p.pos[0]) / w + 1.0) * 0.5 * self.ventana[2];
            let y = self.ventana[1] + (f64::from(p.pos[1]) / w + 1.0) * 0.5 * self.ventana[3];
            let z = self.ventana[4] + f64::from(p.pos[2]) / w * (self.ventana[5] - self.ventana[4]);
            // Redondeo al más cercano; sumar la base evita los negativos.
            const BASE: f64 = 65536.0;
            let fijo = |c: f64| ((c + BASE) * escala + 0.5) as i64 - ((BASE * escala) as i64);
            (fijo(x), fijo(y), z, 1.0 / w)
        };
        let mut p = v.map(pantalla);
        let mut v = v;
        let mut area = lado((p[0].0, p[0].1), (p[1].0, p[1].1), (p[2].0, p[2].1));
        // Con y hacia abajo, área positiva es girar como el reloj: de frente.
        let sobra = match descarte {
            Descarte::Ninguno => false,
            Descarte::Frontales => area > 0,
            Descarte::Traseras => area < 0,
        };
        if area == 0 || sobra {
            return Ok(());
        }
        if area < 0 {
            p.swap(1, 2);
            v.swap(1, 2);
            area = -area;
        }
        let q = p.map(|p| (p.0, p.1));
        let uno = 1i64 << s;
        let medio = uno / 2;
        let extremo = |f: fn(i64, i64) -> i64, c: fn(&(i64, i64)) -> i64| f(f(c(&q[0]), c(&q[1])), c(&q[2]));
        // Los píxeles cuyo centro cae entre los extremos.
        let caja = [
            ((extremo(i64::min, |p| p.0) - medio + uno - 1) >> s).max(self.recorte[0]),
            ((extremo(i64::min, |p| p.1) - medio + uno - 1) >> s).max(self.recorte[1]),
            (((extremo(i64::max, |p| p.0) - medio) >> s) + 1).min(self.recorte[2]),
            (((extremo(i64::max, |p| p.1) - medio) >> s) + 1).min(self.recorte[3]),
        ];
        if caja[0] >= caja[2] || caja[1] >= caja[3] {
            return Ok(());
        }
        // Aristas: a·x + b·y + c con c todavía en fracciones.
        let mut aristas = [(0i64, 0i64, 0i64); 3];
        let mut mayor = 1;
        for (i, e) in aristas.iter_mut().enumerate() {
            let (d, h) = (q[i], q[(i + 1) % 3]);
            let (dx, dy) = (h.0 - d.0, h.1 - d.1);
            // El píxel que cae justo en la arista es de la de arriba o la de la
            // izquierda.
            let suya = dy < 0 || (dy == 0 && dx > 0);
            *e = (-dy, dx, dx * (medio - d.1) - dy * (medio - d.0) - i64::from(!suya));
            mayor = mayor.max(dx.abs() + dy.abs());
        }
        // El lado de baldosa más grande con el que la suma cabe.
        let mut lado_baldosa = i64::from(LADO_MAXIMO);
        while lado_baldosa > 8 && mayor.saturating_mul(lado_baldosa) > TOPE_ARISTA {
            lado_baldosa /= 2;
        }
        // Planos de lo que se interpola.
        let real = |f: i64| f as f64 / escala;
        let (x0, y0) = (real(q[0].0), real(q[0].1));
        let (x1, y1, x2, y2) = (real(q[1].0) - x0, real(q[1].1) - y0, real(q[2].0) - x0, real(q[2].1) - y0);
        let area = area as f64 / (escala * escala);
        let plano = |f: [f64; 3]| -> (f64, f64, f64) {
            let (d1, d2) = (f[1] - f[0], f[2] - f[0]);
            let (gx, gy) = ((d1 * y2 - d2 * y1) / area, (d2 * x1 - d1 * x2) / area);
            (gx, gy, f[0] + gx * (0.5 - x0) + gy * (0.5 - y0))
        };
        let con_w = |c: fn(&Punto, usize) -> f32, n: usize| plano([0, 1, 2].map(|i| f64::from(c(v[i], n)) * p[i].3));
        let color = |p: &Punto, n: usize| p.color[n];
        let uv = |p: &Punto, n: usize| p.uv[n];
        let planos = [
            ([K::Wa, K::Wb, K::Wc], plano([p[0].3, p[1].3, p[2].3])),
            ([K::Za, K::Zb, K::Zc], plano([p[0].2, p[1].2, p[2].2])),
            ([K::Ra, K::Rb, K::Rc], con_w(color, 0)),
            ([K::Ga, K::Gb, K::Gc], con_w(color, 1)),
            ([K::Ba, K::Bb, K::Bc], con_w(color, 2)),
            ([K::Aa, K::Ab, K::Ac], con_w(color, 3)),
            ([K::Ua, K::Ub, K::Uc], con_w(uv, 0)),
            ([K::Va, K::Vb, K::Vc], con_w(uv, 1)),
        ];
        let a_fino = |p: (i64, i64)| (p.0 << (FINO - s), p.1 << (FINO - s));
        let puntas = Some(q.map(a_fino));
        let mut y = caja[1];
        while y < caja[3] {
            let alto = lado_baldosa.min(caja[3] - y);
            let mut x = caja[0];
            while x < caja[2] {
                let ancho = lado_baldosa.min(caja[2] - x);
                let (ox, oy) = (x, y);
                x += ancho;
                let fijos = aristas.map(|(a, b, c)| (a, b, (c >> s) + a * ox + b * oy));
                // Baldosas que alguna arista deja fuera entera.
                if fijos.iter().any(|&(a, b, c)| c + a.max(0) * (ancho - 1) + b.max(0) * (alto - 1) < 0) {
                    continue;
                }
                let mut k = self.baldosa(ox, oy, ancho, alto);
                for ((a, b, c), donde) in fijos.into_iter().zip([[K::A0, K::B0, K::C0], [K::A1, K::B1, K::C1], [K::A2, K::B2, K::C2]]) {
                    k.i(donde[0], a as i32);
                    k.i(donde[1], b as i32);
                    // Más allá del tope el signo ya no cambia.
                    k.i(donde[2], c.clamp(-TOPE_ARISTA - 1, TOPE_ARISTA) as i32);
                }
                for ([a, b, c], (gx, gy, g)) in &planos {
                    k.f(*a, *gx as f32);
                    k.f(*b, *gy as f32);
                    k.f(*c, (g + gx * ox as f64 + gy * oy as f64) as f32);
                }
                let caja = [ox, oy, ox + ancho, oy + alto];
                dar(Lanzamiento { cual: self.cual, constantes: k, huella: Huella { caja, puntas } })?;
            }
            y += alto;
        }
        Ok(())
    }
}

/// Un vértice ya pasado por la matriz.
#[derive(Clone, Copy, Default)]
struct Punto {
    pos: [f32; 4],
    color: [f32; 4],
    uv: [f32; 2],
}

impl Punto {
    fn hacia(&self, otro: &Punto, t: f32) -> Punto {
        let entre = |a: f32, b: f32| a + (b - a) * t;
        Punto {
            pos: [0, 1, 2, 3].map(|i| entre(self.pos[i], otro.pos[i])),
            color: [0, 1, 2, 3].map(|i| entre(self.color[i], otro.color[i])),
            uv: [0, 1].map(|i| entre(self.uv[i], otro.uv[i])),
        }
    }

    /// Distancia a cada plano del volumen visible; negativa, fuera.
    fn a_plano(&self, n: usize) -> f32 {
        let [x, y, z, w] = self.pos;
        match n {
            0 => w - 1e-6,
            1 => w + x,
            2 => w - x,
            3 => w + y,
            4 => w - y,
            5 => z,
            _ => w - z,
        }
    }
}

/// Recorta el triángulo contra el volumen visible.
fn recortar(t: [Punto; 3], salida: &mut Vec<Punto>, otra: &mut Vec<Punto>) {
    salida.clear();
    salida.extend(t);
    for n in 0..7 {
        if salida.iter().all(|p| p.a_plano(n) >= 0.0) {
            continue;
        }
        otra.clear();
        for i in 0..salida.len() {
            let (a, b) = (salida[i], salida[(i + 1) % salida.len()]);
            let (da, db) = (a.a_plano(n), b.a_plano(n));
            if da >= 0.0 {
                otra.push(a);
            }
            // Siempre desde el de dentro: la arista compartida da el mismo punto.
            if da >= 0.0 && db < 0.0 {
                otra.push(a.hacia(&b, da / (da - db)));
            } else if da < 0.0 && db >= 0.0 {
                otra.push(b.hacia(&a, db / (db - da)));
            }
        }
        core::mem::swap(salida, otra);
        if salida.len() < 3 {
            salida.clear();
            return;
        }
    }
}

/// Cómo se leen los vértices y los índices del espacio de quien dibuja.
pub type Leer<'a> = dyn FnMut(u64, &mut [u8]) -> Result<(), Fallo> + 'a;

/// Traduce el cuadro. `usos` ya lo comprobó.
pub fn cuadro(c: &Cuadro, leer: &mut Leer<'_>, dar: &mut Recibir<'_>) -> Result<(), Fallo> {
    let destino = Imagen::from(&c.destino);
    let z = c.profundidad.as_ref().map(|p| p.direccion);
    if c.limpiar.is_some() || c.limpiar_z.is_some() {
        let mut p = Pincel::nuevo(destino, z)?;
        p.base.n(K::Cescribir, u32::from(c.limpiar.is_some()));
        p.base.n(K::Zescribir, u32::from(c.limpiar_z.is_some()));
        p.rectangulo(p.recorte, c.limpiar.unwrap_or_default(), c.limpiar_z.unwrap_or(0.0), None, dar)?;
    }
    for (n, d) in c.dibujos.iter().enumerate() {
        llamada(destino, z, d, leer, dar).map_err(|f| f.en(&format!("dibujo {n} del cuadro")))?;
    }
    Ok(())
}

fn llamada(destino: Imagen, z: Option<u64>, d: &Llamada, leer: &mut Leer<'_>, dar: &mut Recibir<'_>) -> Result<(), Fallo> {
    let mut p = Pincel::nuevo(destino, z)?;
    match &d.sombreado {
        Sombreado::Color | Sombreado::Propios(_) => {}
        Sombreado::Textura(Textura { superficie, filtro, borde }) => p.textura(&superficie.into(), *filtro, *borde, false)?,
        Sombreado::TexturaAlfa(Textura { superficie, filtro, borde }) => p.textura(&superficie.into(), *filtro, *borde, true)?,
    }
    mezclar(&mut p.base, d.mezcla);
    p.base.n(K::Cescribir, u32::from(d.escribir_color));
    p.base.n(K::Zescribir, u32::from(d.escribir_z));
    if let Some(prueba) = d.prueba {
        let (menor, igual, mayor) = match prueba {
            Comparacion::Nunca => return Ok(()),
            Comparacion::Menor => (1, 0, 0),
            Comparacion::Igual => (0, 1, 0),
            Comparacion::MenorIgual => (1, 1, 0),
            Comparacion::Mayor => (0, 0, 1),
            Comparacion::Distinto => (1, 0, 1),
            Comparacion::MayorIgual => (0, 1, 1),
            Comparacion::Siempre => (1, 1, 1),
        };
        p.base.n(K::Zleer, 1);
        p.base.n(K::Znada, 0);
        p.base.n(K::Zmenor, menor);
        p.base.n(K::Zigual, igual);
        p.base.n(K::Zmayor, mayor);
    }
    if let Some(v) = &d.ventana {
        p.ventana = [v.x, v.y, v.ancho, v.alto, v.z_cerca, v.z_lejos].map(f64::from);
    }
    if let Some(r) = &d.recorte {
        let (x, y) = (i64::from(r.x), i64::from(r.y));
        p.recorte = [
            x.max(p.recorte[0]),
            y.max(p.recorte[1]),
            (x + i64::from(r.ancho)).min(p.recorte[2]),
            (y + i64::from(r.alto)).min(p.recorte[3]),
        ];
    }
    // Cuanto más grande la ventana, menos fracción: que las baldosas no salgan
    // diminutas.
    let mayor = p.ventana[2].max(p.ventana[3]);
    p.fraccion = match mayor {
        m if m <= 2048.0 => 8,
        m if m <= 4096.0 => 7,
        m if m <= 8192.0 => 6,
        _ => 5,
    };

    let bytes = d.ancho_indice.bytes() as usize;
    let mut crudos = alloc::vec![0u8; d.cuenta as usize * bytes];
    leer(d.indices.direccion, &mut crudos)?;
    let indices: Vec<u32> = crudos
        .chunks_exact(bytes)
        .map(|b| match b {
            [a, b] => u32::from(u16::from_le_bytes([*a, *b])),
            [a, b, c, d] => u32::from_le_bytes([*a, *b, *c, *d]),
            _ => 0,
        })
        .collect();
    let (menor, mayor) = indices.iter().fold((u32::MAX, 0), |(a, b), &i| (a.min(i), b.max(i)));
    let paso = u64::from(LARGO_VERTICE);
    if (u64::from(mayor) + 1) * paso > d.vertices.largo {
        return Err(argumento(format!("el índice {mayor} se sale de los vértices ({} bytes)", d.vertices.largo)));
    }
    let cuantos = (mayor - menor) as usize + 1;
    if cuantos > VERTICES_MAXIMOS {
        return Err(argumento(format!("sus índices abarcan {cuantos} vértices: caben {VERTICES_MAXIMOS}")));
    }
    let mut crudos = alloc::vec![0u8; cuantos * paso as usize];
    leer(d.vertices.direccion + u64::from(menor) * paso, &mut crudos)?;
    let puntos: Vec<Punto> = crudos
        .chunks_exact(paso as usize)
        .map(|v| {
            let f = |n: usize| {
                let b = v.get(n * 4..n * 4 + 4).and_then(|b| b.try_into().ok()).unwrap_or([0; 4]);
                f32::from_le_bytes(b)
            };
            let m = &d.matriz;
            Punto {
                pos: [0, 1, 2, 3].map(|i| m[i] * f(0) + m[4 + i] * f(1) + m[8 + i] * f(2) + m[12 + i] * f(3)),
                color: [0, 1, 2, 3].map(|i| f(4 + i) * d.color[i]),
                uv: [f(8), f(9)],
            }
        })
        .collect();
    let (mut poligono, mut otro) = (Vec::with_capacity(10), Vec::with_capacity(10));
    for t in indices.chunks_exact(3) {
        let toma = |i: u32| puntos.get((i - menor) as usize).copied().unwrap_or_default();
        let t = [toma(t[0]), toma(t[1]), toma(t[2])];
        if t.iter().any(|p| p.pos.iter().any(|c| !c.is_finite())) {
            continue;
        }
        recortar(t, &mut poligono, &mut otro);
        for i in 1..poligono.len().saturating_sub(1) {
            p.triangulo([&poligono[0], &poligono[i], &poligono[i + 1]], d.descarte, dar)?;
        }
    }
    Ok(())
}

/// Pone `origen` encima de lo que haya en el destino, con una opacidad de 0 a
/// 255, sin escalar: `zona` es la esquina de cada uno y el tamaño.
pub fn mezcla(origen: &Imagen, desde: (u32, u32), destino: &Imagen, hasta: (u32, u32), tamano: (u32, u32), alfa: u8, dar: &mut Recibir<'_>) -> Result<(), Fallo> {
    origen.zona()?;
    destino.zona()?;
    let mut p = Pincel::nuevo(*destino, None)?;
    p.textura(origen, Filtro::Vecino, Borde::Estirar, true)?;
    mezclar(&mut p.base, Mezcla::Premultiplicada);
    let a = f32::from(alfa) / 255.0;
    let (du, dv) = (1.0 / origen.ancho as f32, 1.0 / origen.alto as f32);
    let uv = [du, (desde.0 as f32 + 0.5) * du, dv, (desde.1 as f32 + 0.5) * dv];
    let (x, y) = (i64::from(hasta.0), i64::from(hasta.1));
    p.rectangulo([x, y, x + i64::from(tamano.0), y + i64::from(tamano.1)], [a; 4], 0.0, Some(uv), dar)
}
