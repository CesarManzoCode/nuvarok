//! Transiciones entre cajas, fotogramas y el animador que lleva las que están
//! vivas. En cada cuadro no se reserva nada: las cajas comparten lo pesado.

use alloc::vec::Vec;

use dibujo::Rect;
use dibujo::efectos::color_entre;
use dibujo::filtros;

use crate::{Caja, Capa, Fuente, Pintura, Recursos, Sombras};

fn lerp(a: i32, b: i32, t: i32) -> i32 {
    a.saturating_add(((i64::from(b) - i64::from(a)) * i64::from(t) >> 16).clamp(-1 << 24, 1 << 24) as i32)
}

fn lados(a: [i32; 4], b: [i32; 4], t: i32) -> [i32; 4] {
    core::array::from_fn(|i| lerp(a[i], b[i], t).max(0))
}

fn medida(a: Option<i32>, b: Option<i32>, t: i32) -> Option<i32> {
    match (a, b) {
        (Some(a), Some(b)) => Some(lerp(a, b, t).max(0)),
        _ if t >= 32768 => b,
        _ => a,
    }
}

fn pintura(a: &Pintura, b: &Pintura, t: i32) -> Pintura {
    let (x, y) = (a.dominante(), b.dominante());
    let parte = (t >> 8).clamp(0, 256) as u32;
    let solo = |f: Fuente| Pintura { de: f, hacia: None };
    match (x, y) {
        (Fuente::Nada, Fuente::Nada) => solo(Fuente::Nada),
        (Fuente::Color(c), Fuente::Color(d)) => solo(Fuente::Color(color_entre(*c, *d, parte))),
        // Aparecer y desaparecer es cambiar el alfa del mismo color.
        (Fuente::Nada, Fuente::Color(d)) => solo(Fuente::Color(color_entre(*d & 0x00ff_ffff, *d, parte))),
        (Fuente::Color(c), Fuente::Nada) => solo(Fuente::Color(color_entre(*c, *c & 0x00ff_ffff, parte))),
        _ if x.igual(y) => solo(x.clone()),
        _ => Pintura { de: x.clone(), hacia: Some((y.clone(), parte)) },
    }
}

fn sombras(a: &Sombras, b: &Sombras, t: i32) -> Sombras {
    let t = t.clamp(0, 65536) as u32;
    let mismas = a.lista().len() == b.lista().len()
        && a.lista().iter().zip(b.lista()).all(|(x, y)| x.geometria == y.geometria);
    let mut s = Sombras::default();
    if mismas {
        for (x, y) in a.lista().iter().zip(b.lista()) {
            s.agregar(Capa {
                geometria: x.geometria,
                color: color_entre(x.color, y.color, t >> 8),
                peso: (x.peso * ((65536 - t) >> 8) + y.peso * (t >> 8)) >> 8,
            });
        }
    } else {
        // Se funde una en otra: así no hay que preparar sombras nuevas.
        for (lista, parte) in [(a, (65536 - t) >> 8), (b, t >> 8)] {
            for c in lista.lista() {
                let peso = (c.peso * parte) >> 8;
                if peso != 0 {
                    s.agregar(Capa { peso, ..*c });
                }
            }
        }
    }
    s
}

/// La caja a `t` (65536 = 1; puede pasarse) del camino de `a` a `b`. Lo que no
/// tiene puntos medios cambia a la mitad.
pub fn entre(a: &Caja, b: &Caja, t: i32) -> Caja {
    let mut c = if t >= 32768 { b.clone() } else { a.clone() };
    c.fondo = pintura(&a.fondo, &b.fondo, t);
    c.color = pintura(&a.color, &b.color, t);
    c.borde_color = pintura(&a.borde_color, &b.borde_color, t);
    c.opacidad = lerp(a.opacidad as i32, b.opacidad as i32, t).clamp(0, 100) as u32;
    c.borde = lados(a.borde, b.borde, t);
    c.radio = lados(a.radio, b.radio, t);
    c.margen = lados(a.margen, b.margen, t);
    c.relleno = lados(a.relleno, b.relleno, t);
    c.sombra = sombras(&a.sombra, &b.sombra, t);
    c.sombra_interior = sombras(&a.sombra_interior, &b.sombra_interior, t);
    c.texto_sombra = sombras(&a.texto_sombra, &b.texto_sombra, t);
    c.ancho = medida(a.ancho, b.ancho, t);
    c.alto = medida(a.alto, b.alto, t);
    c.desplazar = (lerp(a.desplazar.0, b.desplazar.0, t), lerp(a.desplazar.1, b.desplazar.1, t));
    c.tamano_visto = lerp(a.tamano_visto, b.tamano_visto, t).clamp(0, 1000);
    c.giro = lerp(a.giro, b.giro, t);
    if a.filtro != b.filtro {
        let (x, y) = (a.filtro.unwrap_or_default(), b.filtro.unwrap_or_default());
        c.filtro = Some(filtros::entre(x, y, t >> 4));
    }
    c
}

fn rect_entre(a: Rect, b: Rect, t: i32) -> Rect {
    Rect::nuevo(
        lerp(a.x, b.x, t),
        lerp(a.y, b.y, t),
        lerp(a.ancho, b.ancho, t).max(0),
        lerp(a.alto, b.alto, t).max(0),
    )
}

/// Los fotogramas de una caja ya resueltos: (porcentaje, caja).
struct Marcha {
    inicio: u64,
    cuadros: Vec<(u32, Caja)>,
}

/// Una de las cajas de la misma: la normal, con el puntero encima o apretando.
/// Los fotogramas de la normal solo se guardan si hay otra a la que ir.
struct Cara {
    caja: Caja,
    cuadros: Option<Vec<(u32, Caja)>>,
}

/// En lugar de un instante: el del próximo `avanzar`.
const AL_AVANZAR: u64 = u64::MAX;

struct Viva {
    id: u64,
    /// Lo que se dijo con `poner`; `hacia` es otra si se muestra una cara.
    normal: Cara,
    caras: [Option<Cara>; 2],
    /// Cuál se muestra: 0, la normal.
    cara: usize,
    desde: Caja,
    hacia: Caja,
    actual: Caja,
    rect_desde: Rect,
    rect_hacia: Rect,
    rect: Rect,
    /// Cuándo empezó la transición en curso.
    transicion: Option<u64>,
    marcha: Option<Marcha>,
    /// Desde cuándo corre su imagen animada y en qué cuadro va.
    pelicula: u64,
    cuadro: usize,
    /// Lo que ocupó la última vez.
    dibujado: Rect,
    cambio: bool,
    fuera: bool,
}

/// Las cajas vivas, por identificador.
#[derive(Default)]
pub struct Animador {
    vivas: Vec<Viva>,
    sucios: Vec<Rect>,
    en_marcha: bool,
}

fn marcha(caja: &Caja, ahora: u64, recursos: &mut Recursos) -> Option<Marcha> {
    let animacion = caja.animacion.as_ref()?;
    let cuadros = recursos.cuadros(&animacion.nombre, caja);
    (!cuadros.is_empty()).then_some(Marcha { inicio: ahora, cuadros })
}

/// La caja con lo que duran los cuadros de su fondo, si es una imagen animada.
fn con_pelicula(c: &Caja, recursos: &mut Recursos) -> Caja {
    let mut c = c.clone();
    if c.pelicula.is_none() {
        c.pelicula = recursos.pelicula_de(&c);
    }
    c
}

impl Animador {
    /// Lo que la caja `id` debe ser y dónde. Si algo cambió respecto de lo
    /// último que se dijo, empieza la transición desde lo que se ve.
    pub fn poner(&mut self, id: u64, rect: Rect, caja: &Caja, ahora: u64, recursos: &mut Recursos) {
        let Some(v) = self.vivas.iter_mut().find(|v| v.id == id) else {
            let caja = &con_pelicula(caja, recursos);
            self.en_marcha |= caja.pelicula.is_some();
            let marcha = marcha(caja, ahora, recursos);
            self.en_marcha |= marcha.is_some();
            self.vivas.push(Viva {
                id,
                normal: Cara { caja: caja.clone(), cuadros: None },
                caras: [None, None],
                cara: 0,
                desde: caja.clone(),
                hacia: caja.clone(),
                actual: caja.clone(),
                rect_desde: rect,
                rect_hacia: rect,
                rect,
                transicion: None,
                marcha,
                pelicula: ahora,
                cuadro: 0,
                dibujado: Rect::default(),
                cambio: true,
                fuera: false,
            });
            return;
        };
        v.fuera = false;
        if v.normal.caja.firma == caja.firma && v.rect_hacia == rect {
            return;
        }
        let normal = con_pelicula(caja, recursos);
        // Con otra cara puesta, lo nuevo es solo el lugar.
        let suya = v.hacia.firma == v.normal.caja.firma;
        v.normal = Cara { caja: normal.clone(), cuadros: None };
        let caja = &if suya { normal } else { v.hacia.clone() };
        if v.hacia.firma != caja.firma {
            let sigue = v.hacia.animacion == caja.animacion && v.marcha.is_some();
            let inicio = v.marcha.as_ref().filter(|_| sigue).map_or(ahora, |m| m.inicio);
            v.marcha = marcha(caja, inicio, recursos);
        }
        v.desde = v.actual.clone();
        v.rect_desde = v.rect;
        v.hacia = caja.clone();
        v.rect_hacia = rect;
        v.transicion = (caja.transicion > 0).then_some(ahora);
        if v.transicion.is_none() {
            (v.actual, v.rect) = (caja.clone(), rect);
        }
        v.cambio = true;
        self.en_marcha |= v.transicion.is_some() || v.marcha.is_some() || caja.pelicula.is_some();
    }

    /// Las cajas que `id` muestra con el puntero encima y apretando; van después
    /// de `poner`. Sin ninguna no se guarda nada.
    pub fn caras(&mut self, id: u64, caras: [Option<&Caja>; 2], recursos: &mut Recursos) {
        let Some(v) = self.vivas.iter_mut().find(|v| v.id == id) else { return };
        for (vieja, nueva) in v.caras.iter_mut().zip(caras) {
            if vieja.as_ref().map(|c| c.caja.firma) == nueva.map(|c| c.firma) {
                continue;
            }
            *vieja = nueva.map(|c| {
                let caja = con_pelicula(c, recursos);
                let cuadros = marcha(&caja, 0, recursos).map(|m| m.cuadros);
                Cara { caja, cuadros }
            });
        }
        if v.normal.cuadros.is_none() && v.caras.iter().any(Option::is_some) {
            v.normal.cuadros = marcha(&v.normal.caja, 0, recursos).map(|m| m.cuadros);
        }
        self.mostrar_de_nuevo(id);
    }

    /// Muestra una cara de `id` (1 encima, 2 apretando) o la normal (0). `true`
    /// si algo se ve distinto. Sin caja para apretar vale la de encima.
    pub fn mostrar(&mut self, id: u64, cara: usize) -> bool {
        let Some(v) = self.vivas.iter_mut().find(|v| v.id == id) else { return false };
        v.cara = cara.min(2);
        self.mostrar_de_nuevo(id)
    }

    fn mostrar_de_nuevo(&mut self, id: u64) -> bool {
        let Some(v) = self.vivas.iter_mut().find(|v| v.id == id) else { return false };
        let [encima, apretado] = &v.caras;
        let cara = match v.cara {
            0 => None,
            1 => encima.as_ref(),
            _ => apretado.as_ref().or(encima.as_ref()),
        }
        .unwrap_or(&v.normal);
        if cara.caja.firma == v.hacia.firma {
            return false;
        }
        let hacia = cara.caja.clone();
        // La misma animación sigue por donde iba, o terminada si ya terminó.
        let inicio = if hacia.animacion == v.hacia.animacion { v.marcha.as_ref().map(|m| m.inicio) } else { Some(AL_AVANZAR) };
        v.marcha = inicio.and_then(|inicio| Some(Marcha { inicio, cuadros: cara.cuadros.clone()? }));
        v.desde = v.actual.clone();
        v.rect_desde = v.rect;
        v.transicion = (hacia.transicion > 0).then_some(AL_AVANZAR);
        if v.transicion.is_none() {
            (v.actual, v.rect) = (hacia.clone(), v.rect_hacia);
        }
        v.hacia = hacia;
        v.cambio = true;
        self.en_marcha |= v.transicion.is_some() || v.marcha.is_some() || v.hacia.pelicula.is_some();
        true
    }

    /// La caja `id` se va: su sitio sale entre lo que cambia.
    pub fn quitar(&mut self, id: u64) {
        if let Some(v) = self.vivas.iter_mut().find(|v| v.id == id) {
            v.fuera = true;
        }
    }

    /// Lleva todo al instante `ahora` (ms) y da los rectángulos que cambiaron.
    pub fn avanzar(&mut self, ahora: u64) -> &[Rect] {
        self.sucios.clear();
        self.en_marcha = false;
        for v in &mut self.vivas {
            if v.fuera {
                if !v.dibujado.vacio() {
                    self.sucios.push(v.dibujado);
                }
                continue;
            }
            let mut cambia = v.cambio;
            // Lo que empezó sin saber la hora empieza ahora.
            if v.transicion == Some(AL_AVANZAR) {
                v.transicion = Some(ahora);
            }
            if let Some(m) = &mut v.marcha
                && m.inicio == AL_AVANZAR
            {
                m.inicio = ahora;
            }
            let antes = (v.transicion.is_some() || v.marcha.is_some()).then(|| (v.rect, v.actual.clone()));
            if let Some(inicio) = v.transicion {
                let dura = u64::from(v.hacia.transicion.max(1));
                let van = ahora.saturating_sub(inicio);
                if van >= dura {
                    v.transicion = None;
                    v.actual = v.hacia.clone();
                    v.rect = v.rect_hacia;
                } else {
                    let t = v.hacia.transicion_curva.valor((van * 65536 / dura) as u32);
                    v.actual = entre(&v.desde, &v.hacia, t);
                    v.rect = rect_entre(v.rect_desde, v.rect_hacia, t);
                    self.en_marcha = true;
                }
            }
            if let (Some(m), Some(a)) = (&v.marcha, &v.hacia.animacion) {
                let dura = u64::from(a.ms.max(1));
                let van = ahora.saturating_sub(m.inicio);
                if a.repeticiones != 0 && van / dura >= u64::from(a.repeticiones) {
                    v.marcha = None;
                    if v.transicion.is_none() {
                        v.actual = v.hacia.clone();
                    }
                } else {
                    // El punto de la vuelta en centésimas de tanto por ciento.
                    let punto = (van % dura * 10_000 / dura) as u32;
                    let k = m.cuadros.iter().rposition(|c| c.0 * 100 <= punto).unwrap_or(0);
                    let (p0, c0) = &m.cuadros[k];
                    let (p1, c1) = m.cuadros.get(k + 1).unwrap_or(&m.cuadros[k]);
                    let largo = (p1.saturating_sub(*p0) * 100).max(1);
                    let t = a.curva.valor((punto.saturating_sub(p0 * 100).min(largo) * 65536 / largo).min(65536));
                    v.actual = entre(c0, c1, t);
                    self.en_marcha = true;
                }
            }
            // La cola de una curva o un tramo quieto dan cuadros iguales: no se repintan.
            cambia |= antes.is_some_and(|(rect, caja)| rect != v.rect || !caja.se_ve_como(&v.actual));
            if let Some(fines) = &v.hacia.pelicula {
                let entera = u64::from(fines.last().copied().unwrap_or(1).max(1));
                let van = (ahora.saturating_sub(v.pelicula) % entera) as u32;
                let cuadro = fines.iter().position(|f| van < *f).unwrap_or(0);
                cambia |= cuadro != v.cuadro;
                v.cuadro = cuadro;
                v.actual.momento = van;
                self.en_marcha = true;
            }
            if cambia {
                let nuevo = v.actual.alcance_con_texto(v.rect);
                if !v.dibujado.vacio() && !v.dibujado.cruzar(&nuevo).vacio() {
                    self.sucios.push(v.dibujado.unir(&nuevo));
                } else {
                    self.sucios.extend([v.dibujado, nuevo].into_iter().filter(|r| !r.vacio()));
                }
                v.dibujado = nuevo;
                v.cambio = false;
            }
        }
        self.vivas.retain(|v| !v.fuera);
        &self.sucios
    }

    /// Si queda alguna transición o animación: hace falta otro cuadro.
    pub fn en_marcha(&self) -> bool {
        self.en_marcha
    }

    /// Lo que hay que pintar ahora de la caja `id`.
    pub fn caja(&self, id: u64) -> Option<(Rect, &Caja)> {
        self.vivas.iter().find(|v| v.id == id && !v.fuera).map(|v| (v.rect, &v.actual))
    }
}
