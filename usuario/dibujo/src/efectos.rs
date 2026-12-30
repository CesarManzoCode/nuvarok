//! Lo que da el aspecto: degradados, sombra suave, desenfoque en caja repetida
//! e imágenes con opacidad y esquinas redondas. Todo trabaja por renglones.

use alloc::vec::Vec;

use crate::degradados::Tinta;
use crate::entero::potencia;
use crate::{Lienzo, Rect, cobertura, mezclar};

/// Hacia dónde cambia un degradado.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sentido {
    Vertical,
    Horizontal,
    /// De la esquina de arriba a la izquierda a la opuesta.
    Diagonal,
}

/// El color a `t` (0 a 256) del camino de `de` a `a`, canal por canal.
pub fn color_entre(de: u32, a: u32, t: u32) -> u32 {
    let t = t.min(256);
    let mut c = 0;
    for s in [0, 8, 16, 24] {
        c |= (((de >> s & 0xff) * (256 - t) + (a >> s & 0xff) * t) >> 8) << s;
    }
    c
}

/// Matriz de tramado: sin ella un degradado oscuro se ve a franjas.
const TRAMADO: [[u32; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];

/// Posición (0 a 65536) de `(x, y)` dentro de `r` según el sentido.
fn avance(r: &Rect, sentido: Sentido, x: i32, y: i32) -> u32 {
    let (n, largo) = match sentido {
        Sentido::Vertical => (y - r.y, r.alto - 1),
        Sentido::Horizontal => (x - r.x, r.ancho - 1),
        Sentido::Diagonal => (x - r.x + y - r.y, r.ancho + r.alto - 2),
    };
    ((i64::from(n) << 16) / i64::from(largo.max(1))).clamp(0, 65536) as u32
}

fn tramado(de: u32, a: u32, t: u32, x: i32, y: i32) -> u32 {
    let umbral = TRAMADO[(y & 3) as usize][(x & 3) as usize] * 16;
    let mut c = 0;
    for s in [0, 8, 16, 24] {
        let v = ((u64::from(de >> s & 0xff) * u64::from(65536 - t) + u64::from(a >> s & 0xff) * u64::from(t)) >> 8) as u32;
        c |= ((v + umbral) >> 8).min(255) << s;
    }
    c
}

/// Píxeles de otra imagen, para copiarlos sobre un lienzo.
#[derive(Clone, Copy)]
pub struct Imagen<'a> {
    pixeles: &'a [u32],
    pub ancho: i32,
    pub alto: i32,
    paso: usize,
}

impl<'a> Imagen<'a> {
    /// `None` si `pixeles` no alcanza.
    pub fn nueva(pixeles: &'a [u32], ancho: u32, alto: u32, paso: usize) -> Option<Imagen<'a>> {
        let necesita = match alto as usize {
            0 => 0,
            n => paso.checked_mul(n - 1)?.checked_add(ancho as usize)?,
        };
        if ancho as usize > paso || pixeles.len() < necesita {
            return None;
        }
        Some(Imagen { pixeles, ancho: i32::try_from(ancho).ok()?, alto: i32::try_from(alto).ok()?, paso })
    }

    pub fn renglon(&self, y: i32) -> &'a [u32] {
        let i = y as usize * self.paso;
        &self.pixeles[i..i + self.ancho as usize]
    }
}

impl Lienzo<'_> {
    pub fn degradado(&mut self, r: Rect, de: u32, a: u32, sentido: Sentido) {
        let dentro = r.cruzar(&self.recorte());
        let opaco = de >> 24 == 255 && a >> 24 == 255;
        for y in dentro.y..dentro.abajo() {
            let Some((x0, p)) = self.renglon(y, dentro.x, dentro.ancho) else { continue };
            for (i, p) in p.iter_mut().enumerate() {
                let x = x0 + i as i32;
                let c = tramado(de, a, avance(&r, sentido, x, y), x, y);
                *p = if opaco { c } else { mezclar(*p, c, 255) };
            }
        }
    }

    /// El borde de un rectángulo de esquinas redondas, de `grueso` hacia
    /// adentro, con un degradado en diagonal de `de` a `a`.
    pub fn marco_degradado(&mut self, r: Rect, radio: i32, grueso: i32, de: u32, a: u32) {
        if grueso <= 0 {
            return;
        }
        let dentro = r.encoger(grueso);
        let radio_dentro = (radio - grueso).max(0);
        let esquina = radio.max(grueso);
        let visto = r.cruzar(&self.recorte());
        for y in visto.y..visto.abajo() {
            // En el medio solo hay borde a los lados, y entre las esquinas de
            // un renglón que no es el del borde, tampoco.
            let medio = y >= r.y + esquina && y < r.abajo() - esquina;
            let entre_bordes = !dentro.vacio() && y >= dentro.y && y < dentro.abajo() && 2 * esquina < r.ancho;
            let tramos = if medio {
                [(r.x, grueso.min(r.ancho)), (r.derecha() - grueso, grueso.min(r.ancho))]
            } else if entre_bordes {
                [(r.x, esquina), (r.derecha() - esquina, esquina)]
            } else {
                [(r.x, r.ancho), (0, 0)]
            };
            for (x, ancho) in tramos {
                if ancho <= 0 {
                    continue;
                }
                let Some((x0, p)) = self.renglon(y, x, ancho) else { continue };
                for (i, p) in p.iter_mut().enumerate() {
                    let x = x0 + i as i32;
                    let fuera = cobertura(&r, radio, x, y);
                    let hueco = if dentro.vacio() { 0 } else { cobertura(&dentro, radio_dentro, x, y) };
                    let c = fuera.saturating_sub(hueco);
                    if c != 0 {
                        *p = mezclar(*p, color_entre(de, a, avance(&r, Sentido::Diagonal, x, y) >> 8), c);
                    }
                }
            }
        }
    }

    /// Copia `imagen` con su esquina en `(x, y)`, con su alfa por `opacidad`.
    pub fn imagen(&mut self, x: i32, y: i32, imagen: &Imagen<'_>, opacidad: u32) {
        self.imagen_redonda(x, y, 0, imagen, opacidad);
    }

    /// Como `imagen`, recortada a un rectángulo de esquinas redondas.
    pub fn imagen_redonda(&mut self, x: i32, y: i32, radio: i32, imagen: &Imagen<'_>, opacidad: u32) {
        let r = Rect::nuevo(x, y, imagen.ancho, imagen.alto);
        let dentro = r.cruzar(&self.recorte());
        let opacidad = opacidad.min(255);
        for fila in dentro.y..dentro.abajo() {
            let en_esquina = radio > 0 && (fila < r.y + radio || fila >= r.abajo() - radio);
            let Some((x0, p)) = self.renglon(fila, dentro.x, dentro.ancho) else { continue };
            let origen = &imagen.renglon(fila - y)[(x0 - x) as usize..][..p.len()];
            if en_esquina {
                for (i, (p, o)) in p.iter_mut().zip(origen).enumerate() {
                    let c = cobertura(&r, radio, x0 + i as i32, fila) * opacidad / 255;
                    *p = mezclar(*p, *o, c);
                }
            } else {
                for (p, o) in p.iter_mut().zip(origen) {
                    *p = mezclar(*p, *o, opacidad);
                }
            }
        }
    }
}

/// Raíz cuadrada entera.
fn raiz(n: u32) -> u32 {
    n.isqrt()
}

/// La sombra suave de un rectángulo de esquinas redondas, calculada una vez
/// para un radio y un tamaño.
#[derive(Clone, Debug, Default)]
pub struct Sombra {
    radio: i32,
    pub tamano: i32,
    lado: usize,
    /// Alfa según cuánto se mete `(dx, dy)` en la zona de las esquinas.
    tabla: Vec<u8>,
}

impl Sombra {
    pub fn nueva(radio: i32, tamano: i32, alfa: u8) -> Sombra {
        let (radio, tamano) = (radio.clamp(0, 256), tamano.clamp(0, 128));
        let lado = (radio + tamano + 2) as usize;
        let mut tabla = Vec::with_capacity(lado * lado);
        for dy in 0..lado as u32 {
            for dx in 0..lado as u32 {
                // En dieciseisavos de píxel.
                let d = raiz((dx * dx + dy * dy) * 256) as i32 - radio * 16;
                let largo = tamano * 16 + 16;
                let resto = (largo - d.max(0)).clamp(0, largo) as u32;
                tabla.push((u32::from(alfa) * resto / largo as u32 * resto / largo as u32) as u8);
            }
        }
        Sombra { radio, tamano, lado, tabla }
    }

    /// Con otra caída: `exponente` en centésimas (200 es la de `nueva`), o el
    /// mismo alfa hasta el final si es `nitida`.
    pub fn con_caida(radio: i32, tamano: i32, alfa: u8, exponente: u32, nitida: bool) -> Sombra {
        if exponente == 200 && !nitida {
            return Sombra::nueva(radio, tamano, alfa);
        }
        let mut s = Sombra::nueva(radio, tamano, 0);
        let largo = s.tamano * 16 + 16;
        for (i, v) in s.tabla.iter_mut().enumerate() {
            let (dx, dy) = ((i % s.lado) as u32, (i / s.lado) as u32);
            let d = raiz((dx * dx + dy * dy) * 256) as i32 - s.radio * 16;
            let resto = (largo - d.max(0)).clamp(0, largo);
            let parte = if nitida {
                // Un píxel de borde suave.
                (resto.min(32) as u32) * 2048
            } else {
                potencia(((resto as u32) << 16) / largo as u32, exponente.clamp(10, 1000)).min(65536)
            };
            *v = ((u32::from(alfa) * parte) >> 16) as u8;
        }
        s
    }

    /// La sombra de `s` alrededor de `r`, que no se toca salvo en sus esquinas,
    /// con cualquier tinta y con su alfa por `parte` (0 a 255).
    pub fn pintar(&self, l: &mut Lienzo<'_>, r: Rect, s: Rect, tinta: &Tinta<'_>, parte: u32) {
        if s.vacio() || self.tamano == 0 || parte == 0 {
            return;
        }
        let visto = s.encoger(-self.tamano - 1).cruzar(&l.recorte());
        let radio = self.radio.min(r.ancho / 2).min(r.alto / 2).max(0);
        for y in visto.y..visto.abajo() {
            let dy = self.entra(y, s.y, s.alto);
            let (tapa_x, tapa_fin) = if y < r.y || y >= r.abajo() {
                (visto.derecha(), visto.derecha())
            } else if y >= r.y + radio && y < r.abajo() - radio {
                (r.x, r.derecha())
            } else {
                (r.x + radio, r.derecha() - radio)
            };
            for (desde, hasta) in [(visto.x, tapa_x.min(visto.derecha())), (tapa_fin.max(visto.x), visto.derecha())] {
                if hasta <= desde {
                    continue;
                }
                let Some((x0, p)) = l.renglon(y, desde, hasta - desde) else { continue };
                let largo = p.len() as i32;
                let curva = self.radio.min(s.ancho / 2);
                let a = (s.x + curva - x0).clamp(0, largo);
                let b = (s.derecha() - curva - x0).clamp(a, largo);
                for i in (0..a).chain(b..largo) {
                    let v = self.alfa(self.entra(x0 + i, s.x, s.ancho), dy) * parte / 255;
                    if v != 0 {
                        tinta.tramo(&mut p[i as usize..=i as usize], x0 + i, y, v);
                    }
                }
                tinta.tramo(&mut p[a as usize..b as usize], x0 + a, y, self.alfa(0, dy) * parte / 255);
            }
        }
    }

    fn alfa(&self, dx: i32, dy: i32) -> u32 {
        let (dx, dy) = (dx as usize, dy as usize);
        if dx >= self.lado || dy >= self.lado { 0 } else { u32::from(self.tabla[dy * self.lado + dx]) }
    }

    /// Cuánto se mete `v` en las esquinas del tramo que empieza en `inicio`.
    fn entra(&self, v: i32, inicio: i32, largo: i32) -> i32 {
        let radio = self.radio.min(largo / 2);
        if v < inicio + radio {
            inicio + radio - v
        } else if v >= inicio + largo - radio {
            v - (inicio + largo - radio - 1)
        } else {
            0
        }
    }

    /// Lo que la sombra de `r`, caída `caida` píxeles, ocupa como mucho.
    pub fn alcance(&self, r: Rect, caida: i32) -> Rect {
        Rect::nuevo(r.x, r.y + caida, r.ancho, r.alto).encoger(-self.tamano - 1).unir(&r)
    }

    /// Oscurece alrededor de `r` (dentro de él no, salvo en sus esquinas).
    pub fn dibujar(&self, l: &mut Lienzo<'_>, r: Rect, caida: i32) {
        if r.vacio() || self.tamano == 0 {
            return;
        }
        let s = Rect::nuevo(r.x, r.y + caida, r.ancho, r.alto);
        let visto = s.encoger(-self.tamano - 1).cruzar(&l.recorte());
        let radio = self.radio.min(r.ancho / 2).min(r.alto / 2);
        for y in visto.y..visto.abajo() {
            let dy = self.entra(y, s.y, s.alto);
            // El tramo que tapa la ventana en este renglón.
            let (tapa_x, tapa_fin) = if y < r.y || y >= r.abajo() {
                (visto.derecha(), visto.derecha())
            } else if y >= r.y + radio && y < r.abajo() - radio {
                (r.x, r.derecha())
            } else {
                (r.x + radio, r.derecha() - radio)
            };
            for (desde, hasta) in [(visto.x, tapa_x.min(visto.derecha())), (tapa_fin.max(visto.x), visto.derecha())] {
                if hasta <= desde {
                    continue;
                }
                let Some((x0, p)) = l.renglon(y, desde, hasta - desde) else { continue };
                // La parte recta del renglón tiene un solo alfa.
                let recto = (s.x + self.radio.min(s.ancho / 2), s.derecha() - self.radio.min(s.ancho / 2));
                let constante = self.alfa(0, dy);
                let largo = p.len() as i32;
                let desde_recto = (recto.0 - x0).clamp(0, largo) as usize;
                let hasta_recto = (recto.1 - x0).clamp(desde_recto as i32, largo) as usize;
                let (antes, resto) = p.split_at_mut(desde_recto);
                let (en_recto, despues) = resto.split_at_mut(hasta_recto - desde_recto);
                crate::tenir_renglon(en_recto, 0xff00_0000, constante);
                for (tramo, inicio) in [(antes, x0), (despues, x0 + hasta_recto as i32)] {
                    for (i, p) in tramo.iter_mut().enumerate() {
                        let a = self.alfa(self.entra(inicio + i as i32, s.x, s.ancho), dy);
                        if a != 0 {
                            *p = crate::mezclar_opaco(*p, 0xff00_0000, a);
                        }
                    }
                }
            }
        }
    }
}

/// Desenfoque en caja, `veces` seguidas, sobre una imagen de `ancho`×`alto` sin
/// espacio entre renglones. El resultado es opaco.
pub fn caja(pixeles: &mut [u32], ancho: usize, alto: usize, radio: usize, veces: u32, aux: &mut Vec<u32>) {
    if ancho == 0 || alto == 0 || radio == 0 || pixeles.len() < ancho * alto {
        return;
    }
    aux.clear();
    aux.resize(ancho * alto, 0);
    for _ in 0..veces {
        // Cada pasada escribe traspuesto: la segunda recorre las columnas como
        // renglones y deja la imagen como estaba.
        pasada(pixeles, aux, ancho, alto, radio);
        pasada(aux, pixeles, alto, ancho, radio);
    }
}

fn pasada(de: &[u32], a: &mut [u32], ancho: usize, alto: usize, radio: usize) {
    let radio = radio.min(127);
    let n = 2 * radio as u32 + 1;
    let inverso = (1u64 << 32) / u64::from(n) + 1;
    let dividir = |v: u32| ((u64::from(v) * inverso) >> 32) as u32;
    for y in 0..alto {
        let fila = &de[y * ancho..(y + 1) * ancho];
        let en = |x: isize| fila[x.clamp(0, ancho as isize - 1) as usize];
        // Rojo y azul juntos en carriles de 16 bits (255 × 255 cabe).
        let (mut rb, mut g) = (0u32, 0u32);
        for k in -(radio as isize)..=radio as isize {
            let p = en(k);
            rb += p & 0x00ff_00ff;
            g += p >> 8 & 0xff;
        }
        for x in 0..ancho {
            a[x * alto + y] = 0xff00_0000 | dividir(rb >> 16) << 16 | dividir(g) << 8 | dividir(rb & 0xffff);
            let (entra, sale) = (en(x as isize + radio as isize + 1), en(x as isize - radio as isize));
            rb = rb + (entra & 0x00ff_00ff) - (sale & 0x00ff_00ff);
            g = g + (entra >> 8 & 0xff) - (sale >> 8 & 0xff);
        }
    }
}

/// Desenfoque amplio y barato de una zona: se reduce a la cuarta parte, se
/// desenfoca en caja tres veces y se amplía suavizado. Reusa sus búferes.
#[derive(Default)]
pub struct Desenfoque {
    chico: Vec<u32>,
    aux: Vec<u32>,
    renglon: Vec<u32>,
}

/// Cuánto se reduce cada lado.
const REDUCCION: usize = 4;

impl Desenfoque {
    /// Deja en `destino` (de `zona.ancho`×`zona.alto`) la zona desenfocada de
    /// una imagen de `paso` píxeles por renglón; `zona` tiene que caber en ella.
    pub fn aplicar(&mut self, origen: &[u32], paso: usize, zona: Rect, destino: &mut Vec<u32>) {
        destino.clear();
        if self.reducir(origen, paso, zona) {
            self.ampliar(zona.ancho as usize, zona.alto as usize, destino);
        }
    }

    /// Como `aplicar`, para un `destino` que ya tiene el resultado anterior de
    /// una zona igual: si la imagen reducida sale como la de `antes`, se deja.
    /// Quien llama vacía `antes` cuando la zona cambia de medidas o de sitio.
    pub fn rehacer(&mut self, origen: &[u32], paso: usize, zona: Rect, antes: &mut Vec<u32>, destino: &mut Vec<u32>) {
        if !self.reducir(origen, paso, zona) {
            antes.clear();
            destino.clear();
            return;
        }
        let (ancho, alto) = (zona.ancho as usize, zona.alto as usize);
        if destino.len() == ancho * alto && *antes == self.chico {
            return;
        }
        antes.clone_from(&self.chico);
        self.ampliar(ancho, alto, destino);
    }

    /// Deja en `chico` la zona a la cuarta parte; `false` si no cabe en `origen`.
    fn reducir(&mut self, origen: &[u32], paso: usize, zona: Rect) -> bool {
        if zona.vacio() || zona.x < 0 || zona.y < 0 || zona.derecha() as usize > paso {
            return false;
        }
        let (ancho, alto) = (zona.ancho as usize, zona.alto as usize);
        let (x0, y0) = (zona.x as usize, zona.y as usize);
        if origen.len() < (y0 + alto - 1) * paso + x0 + ancho {
            return false;
        }
        let (cw, ch) = (ancho.div_ceil(REDUCCION), alto.div_ceil(REDUCCION));
        self.chico.clear();
        self.chico.resize(cw * ch, 0);
        for cy in 0..ch {
            let filas = (cy * REDUCCION..alto.min((cy + 1) * REDUCCION)).map(|y| (y0 + y) * paso + x0);
            for cx in 0..cw {
                let columnas = cx * REDUCCION..ancho.min((cx + 1) * REDUCCION);
                let (mut rb, mut g, mut n) = (0u32, 0u32, 0u32);
                for fila in filas.clone() {
                    for p in &origen[fila + columnas.start..fila + columnas.end] {
                        rb += p & 0x00ff_00ff;
                        g += p >> 8 & 0xff;
                        n += 1;
                    }
                }
                self.chico[cy * cw + cx] = 0xff00_0000 | ((rb >> 16) / n) << 16 | (g / n) << 8 | ((rb & 0xffff) / n);
            }
        }
        true
    }

    /// Desenfoca `chico` y lo amplía suavizado a `ancho`×`alto`.
    fn ampliar(&mut self, ancho: usize, alto: usize, destino: &mut Vec<u32>) {
        let (cw, ch) = (ancho.div_ceil(REDUCCION), alto.div_ceil(REDUCCION));
        caja(&mut self.chico, cw, ch, 3, 3, &mut self.aux);

        destino.resize(ancho * alto, 0);
        self.renglon.clear();
        self.renglon.resize(cw, 0);
        // Posición en octavos de píxel chico del centro de cada píxel grande.
        let situar = |v: usize, n: usize| {
            let p = (2 * v as isize - 3).clamp(0, (n as isize - 1) * 8) as usize;
            (p / 8, (p / 8 + 1).min(n - 1), (p % 8) as u32)
        };
        let entre = |a: u32, b: u32, t: u32| {
            let rb = ((a & 0x00ff_00ff) * (8 - t) + (b & 0x00ff_00ff) * t) >> 3 & 0x00ff_00ff;
            let g = ((a & 0x0000_ff00) * (8 - t) + (b & 0x0000_ff00) * t) >> 3 & 0x0000_ff00;
            0xff00_0000 | rb | g
        };
        for y in 0..alto {
            let (a, b, t) = situar(y, ch);
            for (x, r) in self.renglon.iter_mut().enumerate() {
                *r = entre(self.chico[a * cw + x], self.chico[b * cw + x], t);
            }
            for (x, d) in destino[y * ancho..(y + 1) * ancho].iter_mut().enumerate() {
                let (a, b, t) = situar(x, cw);
                *d = entre(self.renglon[a], self.renglon[b], t);
            }
        }
    }
}
