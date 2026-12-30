//! Un cuadro compuesto con la gráfica: los mismos pasos que con el procesador, en el
//! mismo orden y solo donde hay daño, hechos rectángulos. El lienzo se queda en su
//! memoria; el fondo de pantalla y las máscaras las calcula el procesador una vez.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use biblioteca::medir::parte;
use dibujo::borroso::Cristal;
use dibujo::degradados::{Tinta, Tipo};
use dibujo::entero::{coseno, seno};
use dibujo::filtros::Filtro;
use dibujo::formas::{Forma, Trazo};
use dibujo::imagenes;
use dibujo::vidrios::{Toque, Variante};
use dibujo::Rect;
use video::cliente::Superficie as Memoria;
use video::dibujo::Mezcla;
use video::interfaz::Superficie;

use super::taller::{BLANCO, Clave, Cual, Lamina, Lee, Lote, Mascara, Res, Taller};
use super::{Cara, Compositor, Escena, Paso, Poner, Tras, Vestida, alrededor, caja_de_sombra, escalado, lleno_de, tinta_de};
use crate::animaciones::entre_rects;
use crate::cursor::LADO;
use crate::gestor::Contenido;
use crate::tono::{self, Tono};

/// Lo que se le hace a lo compuesto al llevarlo a la pantalla.
#[derive(Clone, Copy)]
pub struct Final {
    pub factor: i32,
    pub esquina: (i64, i64),
    pub filtro: Option<Filtro>,
    pub suave: bool,
}

/// Lo difuminado bajo algo: en qué momento va su variante y, si no sale del fondo de
/// pantalla, su imagen.
struct Fondillo {
    id: u64,
    zona: Rect,
    ms: u64,
    toques: Vec<Toque>,
    imagen: Option<Lamina>,
    auxiliar: Option<Lamina>,
    nitida: Option<Lamina>,
}

pub struct Grafica {
    taller: Rc<RefCell<Taller>>,
    lienzo: Lamina,
    fondo: Lamina,
    borroso: Option<Lamina>,
    /// Falta subir el fondo de pantalla.
    pub fondo_viejo: bool,
    detras: Vec<Fondillo>,
    /// Donde se pintan las ventanas que luego se copian giradas o deformadas.
    hojas: Vec<Option<Lamina>>,
    /// Los pesos del desenfoque y para cuál son.
    pesos: (Option<Cristal>, Vec<u32>),
    /// La tabla de colores de la pantalla y la huella de lo que lleva.
    tabla: Option<(u64, Lamina)>,
    /// Ya se empezó el cuadro que falta entregar.
    empezado: bool,
}

/// Una máscara puesta en su caja.
#[derive(Clone, Copy)]
struct Cubre {
    m: Mascara,
    caja: Rect,
}

impl Cubre {
    /// Lo de `r` donde la máscara cuenta y lo que cubre por entero, para las que
    /// solo recortan esquinas.
    fn partir(cubre: Option<Cubre>, r: Rect) -> ([Rect; 2], Rect) {
        let Some(c) = cubre else { return ([Rect::default(); 2], r) };
        let r = r.cruzar(&c.caja);
        let (y0, y1) = (c.caja.y + c.m.borde, c.caja.abajo() - c.m.borde);
        if y1 <= y0 {
            return ([r, Rect::default()], Rect::default());
        }
        let banda = |a: i32, b: i32| Rect::nuevo(c.caja.x, a, c.caja.ancho, b - a).cruzar(&r);
        ([banda(c.caja.y, y0), banda(y1, c.caja.abajo())], banda(y0, y1))
    }
}

fn f(v: f32) -> u32 {
    v.to_bits()
}

fn i(v: i32) -> u32 {
    v as u32
}

/// `Comun` de los sombreadores.
fn comun(cubre: Option<Cubre>, alfa: u32) -> Vec<u32> {
    let mut k = Vec::with_capacity(56);
    match cubre {
        Some(c) => k.extend_from_slice(&[c.caja.x, c.caja.y, c.caja.ancho, c.caja.alto, c.m.ancho, c.m.alto, c.m.borde].map(i)),
        None => k.extend_from_slice(&[0; 7]),
    }
    k.push(f(alfa.min(255) as f32 / 255.0));
    k
}

/// `Tinta` de los sombreadores; su tabla va a `datos`.
fn tinta(t: &Tinta<'_>, datos: &mut Vec<u32>) -> [u32; 8] {
    let (d, caja, giro) = match *t {
        Tinta::Color(c) => return [0, 0, 0, 0, 0, c, 0, 0],
        Tinta::Degradado { degradado, caja, giro } => (degradado, caja, giro),
        _ => return [0; 8],
    };
    let tabla = i((datos.len() * 4) as i32);
    datos.extend(d.tabla().iter().flat_map(|v| [*v as u32, (*v >> 32) as u32]));
    let (x, y, w, h) = (caja.x as f32, caja.y as f32, caja.ancho.max(1) as f32, caja.alto.max(1) as f32);
    let centro = |cx: i32, cy: i32| (w * cx as f32 / 1000.0, h * cy as f32 / 1000.0);
    let (tipo, a, b, c) = match d.tipo {
        Tipo::Lineal { angulo } => {
            let v = angulo.wrapping_add(giro);
            let (s, c) = (seno(v) as f32 / 65536.0, coseno(v) as f32 / 65536.0);
            let largo = (w * s.abs() + h * c.abs()).max(1.0);
            let (a, b) = (s / largo, -c / largo);
            (1, a, b, 0.5 - (x + w / 2.0) * a - (y + h / 2.0) * b)
        }
        Tipo::Radial { x: cx, y: cy } => {
            let (cx, cy) = centro(cx, cy);
            let (mx, my) = (cx.abs().max((w - cx).abs()), cy.abs().max((h - cy).abs()));
            // En dieciseisavos, para la raíz entera.
            let radio = (((mx * mx + my * my) * 256.0) as u64).isqrt().max(1) as f32 / 16.0;
            (2, x + cx, y + cy, 1.0 / radio)
        }
        Tipo::Conico { angulo, x: cx, y: cy } => {
            let (cx, cy) = centro(cx, cy);
            (3, x + cx, y + cy, (angulo.wrapping_add(giro) & 0xffff) as f32 / 65536.0)
        }
    };
    [tipo, tabla, f(a), f(b), f(c), 0, 0, 0]
}

/// La variante como la entiende su programa: cuál, sus números, sus dos colores y los
/// aros de los toques.
fn variante(v: &Variante, ms: u64, toques: &[Toque]) -> (i32, [f32; 5], [u32; 2], Vec<u32>) {
    // En vueltas; se repite cada dos.
    let fase = |velocidad: u32, entre: u64| {
        let v = ms % 1_000_000 * u64::from(velocidad) * 65536 / 100_000 / entre;
        (v % (2 << 16)) as f32 / 65536.0
    };
    let parte = |v: u32| v.min(100) as f32 / 100.0;
    let aros = |aro: &dyn Fn(u32) -> (i32, i32, i32)| {
        let mut sale = Vec::new();
        for t in toques {
            let (frente, ancho, fuerza) = aro(t.hace);
            if fuerza != 0 {
                sale.extend_from_slice(&[t.x, t.y, frente, ancho, fuerza].map(|v| f(v as f32)));
            }
        }
        sale
    };
    let nada = Vec::new();
    match *v {
        Variante::Ninguna => (0, [0.0; 5], [0; 2], nada),
        Variante::Acrilico { refraccion, borde, claridad, aberracion, tinte } => {
            (1, [refraccion as f32, borde.max(1) as f32, parte(claridad), aberracion as f32 / 100.0, 0.0], [tinte, 0], nada)
        }
        Variante::Aurora { color_1, color_2, intensidad, velocidad } => {
            (2, [parte(intensidad), fase(velocidad, 8), 0.0, 0.0, 0.0], [color_1, color_2], nada)
        }
        Variante::Gotas { velocidad } => {
            (3, [(ms % 10_000_000 * u64::from(velocidad) / 10_000) as f32, 0.0, 0.0, 0.0, 0.0], [0; 2], nada)
        }
        Variante::Frasco { color, distorsion, lleno, turbulencia, velocidad } => {
            let turbulencia = turbulencia.min(500) as f32 / 100.0;
            (4, [distorsion as f32, parte(lleno), turbulencia, fase(velocidad, 4), 0.0], [color, 0], nada)
        }
        Variante::Vidrio { refraccion, relieve, tamano } => {
            let fuerza = refraccion as f32 * relieve.min(1000) as f32 / 100.0;
            (5, [fuerza, 1.0 / tamano.max(2) as f32, 0.0, 0.0, 0.0], [0; 2], nada)
        }
        Variante::Bruma { intensidad, irisado } => (6, [parte(intensidad), parte(irisado), 0.0, 0.0, 0.0], [0; 2], nada),
        Variante::Calor { velocidad } => {
            let t = fase(velocidad, 1);
            (7, [t, t / 2.0, 0.0, 0.0, 0.0], [0; 2], nada)
        }
        Variante::Onda { ms: dura, radio, fuerza, ancho } => {
            let aro = |hace: u32| {
                let van = (i64::from(hace) * 256 / i64::from(dura.max(1))) as i32;
                (radio * van / 256, ancho.max(1), fuerza * (256 - van).max(0) / 256)
            };
            (8, [0.0; 5], [0; 2], aros(&aro))
        }
        Variante::Agua { ms: dura, radio, fuerza, velocidad, amortiguacion } => {
            let aro = |hace: u32| {
                let van = (i64::from(hace) * 256 / i64::from(dura.max(1))) as i32;
                let queda = (256 - van).max(0) * (256 - van * amortiguacion.min(100) as i32 / 100).max(0) / 256;
                ((i64::from(hace) * i64::from(velocidad) / 1000) as i32, radio.max(1), fuerza * queda / 256)
            };
            (8, [0.0; 5], [0; 2], aros(&aro))
        }
    }
}

/// Los pesos de las cajas de `caja` juntas en una sola pasada: pares de cuán lejos se
/// lee y cuánto pesa, de a dos puntos por lectura.
fn pesos_de(c: &Cristal) -> Vec<u32> {
    let tamano = c.tamano.clamp(0, 256) as usize;
    if tamano == 0 {
        return alloc::vec![f(0.0), f(1.0)];
    }
    let radio = (tamano / c.reduccion()).clamp(1, 127);
    let caja = 1.0 / (2 * radio + 1) as f32;
    let mut pesos = alloc::vec![1.0f32];
    for _ in 0..c.pasadas.clamp(1, 8) {
        let mut otra = alloc::vec![0.0f32; pesos.len() + 2 * radio];
        for (k, p) in pesos.iter().enumerate() {
            otra[k..=k + 2 * radio].iter_mut().for_each(|o| *o += p * caja);
        }
        pesos = otra;
    }
    let medio = pesos.len() / 2;
    // La cola que no llega a medio nivel de color no se lee.
    let mut fin = medio;
    let mut cola = 0.0;
    while fin > 1 && cola + pesos[medio + fin] < 0.001 {
        cola += pesos[medio + fin];
        fin -= 1;
    }
    let total: f32 = pesos[medio - fin..=medio + fin].iter().sum();
    let mut sale = alloc::vec![f(0.0), f(pesos[medio] / total)];
    for k in (1..=fin).step_by(2) {
        let (uno, dos) = (pesos[medio + k], if k < fin { pesos[medio + k + 1] } else { 0.0 });
        let lejos = k as f32 + dos / (uno + dos);
        for signo in [1.0, -1.0] {
            sale.extend_from_slice(&[f(lejos * signo), f((uno + dos) / total)]);
        }
    }
    sale
}

/// De dónde sale lo difuminado que se va a pintar.
struct Difuso {
    textura: Superficie,
    /// La esquina de la imagen reducida, en puntos de la pantalla.
    x: i32,
    y: i32,
    reduccion: usize,
    ruido: u32,
    zona: Rect,
    variante: (i32, [f32; 5], [u32; 2], Vec<u32>),
    /// Lo mismo sin difuminar y la esquina de esa imagen.
    nitida: Option<(Superficie, i32, i32)>,
}

/// Una capa que decide dónde se ve lo difuminado detrás de ella.
struct Tapado {
    textura: Superficie,
    rect: Rect,
    minimo: u32,
    maximo: u32,
}

impl Difuso {
    /// Sus constantes. `encima`: la segunda textura, dónde va y dos números suyos.
    fn constantes(&self, cubre: Option<Cubre>, alfa: u32, corrido: (i32, i32), encima: Option<(Superficie, Rect, u32, u32)>) -> Vec<u32> {
        let (cual, mut p, colores, toques) = (self.variante.0, self.variante.1, self.variante.2, &self.variante.3);
        let mut k = comun(cubre, alfa);
        k.extend_from_slice(&[i(corrido.0), i(corrido.1), i(self.x), i(self.y)]);
        k.extend_from_slice(&[1.0 / self.reduccion as f32, 1.0 / self.textura.ancho as f32, 1.0 / self.textura.alto as f32].map(f));
        k.push(self.ruido);
        k.extend_from_slice(&[self.zona.x, self.zona.y, self.zona.ancho.max(1), self.zona.alto.max(1), cual].map(i));
        if cual == 1 && self.nitida.is_none() {
            p[2] = 0.0;
        }
        k.extend_from_slice(&p.map(f));
        k.extend_from_slice(&colores);
        k.extend_from_slice(&[0, (toques.len() / 5) as u32]);
        match encima {
            Some((s, r, a, b)) => {
                k.extend_from_slice(&[1, i(r.x), i(r.y)]);
                k.push(f(s.ancho as f32 / r.ancho.max(1) as f32));
                k.push(f(s.alto as f32 / r.alto.max(1) as f32));
                k.extend_from_slice(&[s.ancho, s.alto, a, b]);
            }
            None => k.extend_from_slice(&[0; 9]),
        }
        match &self.nitida {
            Some((s, x, y)) => k.extend_from_slice(&[i(*x), i(*y), s.ancho, s.alto]),
            None => k.extend_from_slice(&[0; 4]),
        }
        k
    }

    fn lee(&self, cubre: Option<Cubre>, encima: Option<Superficie>) -> Lee {
        Lee {
            texturas: [Some(self.textura), encima, self.nitida.as_ref().map(|n| n.0)],
            mascara: cubre.map(|c| c.m.zona),
            datos: self.variante.3.clone(),
            tabla: None,
        }
    }
}

/// Lo difuminado y el contenido de una ventana donde los dos llegan enteros: van en una
/// sola pasada, que escribe el destino una vez.
#[derive(Clone, Copy)]
struct Junto<'d> {
    en: Rect,
    d: &'d Difuso,
    corrido: (i32, i32),
    alfa: u32,
    /// En el destino no hay nada que conservar.
    limpio: bool,
}

/// Una hoja en su lugar.
#[derive(Clone, Copy)]
struct Puesta<'m> {
    en: Rect,
    giro: i32,
    malla: Option<(&'m [(i32, i32)], usize)>,
    alfa: u32,
}

impl Puesta<'_> {
    fn alcance(&self) -> Rect {
        let holgura = self.malla.map_or(0, |(m, _)| m.iter().fold(0, |a, m| a.max(m.0.abs()).max(m.1.abs())) / 16 + 1);
        imagenes::alcance(self.en, self.giro).encoger(-holgura)
    }

    /// `Aparte` de los sombreadores; su malla va detrás de lo que haya en `datos`.
    fn constantes(&self, datos: &mut Vec<u32>) -> Vec<u32> {
        let en = (datos.len() * 4) as u32;
        if let Some((m, _)) = self.malla {
            datos.extend(m.iter().flat_map(|m| [m.0, m.1].map(|v| f(v as f32 / 16.0))));
        }
        let mut k = comun(None, self.alfa);
        k.extend_from_slice(&[self.en.x, self.en.y, self.en.ancho, self.en.alto].map(|v| f(v as f32)));
        k.extend_from_slice(&[f(seno(self.giro) as f32 / 65536.0), f(coseno(self.giro) as f32 / 65536.0)]);
        let libre = self.giro & 0xffff != 0 || self.malla.is_some();
        k.extend_from_slice(&[self.malla.map_or(0, |m| m.1 as u32), en, u32::from(libre)]);
        k
    }
}

/// Con lo que se pinta en un destino: solo en `zonas`, que no se pisan.
struct Pincel<'t> {
    t: &'t mut Taller,
    lote: &'t mut Lote,
    zonas: Vec<Rect>,
}

impl Pincel<'_> {
    fn en(&self, r: Rect) -> Vec<Rect> {
        self.zonas.iter().map(|z| z.cruzar(&r)).filter(|z| !z.vacio()).collect()
    }

    /// Corre `f` sin pintar en `hueco`.
    fn sin<R>(&mut self, hueco: Rect, f: impl FnOnce(&mut Self) -> R) -> R {
        if hueco.vacio() {
            return f(self);
        }
        let partes = self.zonas.iter().flat_map(|z| alrededor(*z, hueco.cruzar(z))).filter(|z| !z.vacio()).collect();
        let antes = core::mem::replace(&mut self.zonas, partes);
        let r = f(self);
        self.zonas = antes;
        r
    }

    fn en_varias(&self, partes: &[Rect]) -> Vec<Rect> {
        partes.iter().filter(|p| !p.vacio()).flat_map(|p| self.en(*p)).collect()
    }

    /// Dos tintas y cuánto va de una a otra (65536 = solo la segunda), en `partes`.
    #[allow(clippy::too_many_arguments)]
    fn tintas(&mut self, partes: &[Rect], cubre: Option<Cubre>, de: &Tinta<'_>, a: &Tinta<'_>, cambio: i32, alfa: u32) -> Res<()> {
        let donde = self.en_varias(partes);
        if donde.is_empty() || alfa == 0 {
            return Ok(());
        }
        let cambio = cambio.clamp(0, 65536) >> 8;
        let mut datos = Vec::new();
        let mut k = comun(cubre, alfa);
        k.extend_from_slice(&tinta(if cambio == 256 { a } else { de }, &mut datos));
        if cambio == 0 || cambio == 256 {
            k.extend_from_slice(&[0; 8]);
            k.push(f(0.0));
        } else {
            k.extend_from_slice(&tinta(a, &mut datos));
            k.push(f(cambio as f32 / 256.0));
        }
        let lee = Lee { mascara: cubre.map(|c| c.m.zona), datos, ..Lee::default() };
        self.t.agregar(self.lote, Cual::Pintar, &donde, lee, k, Mezcla::Premultiplicada)
    }

    /// Un color en `r`, con las esquinas que recorte `cubre`.
    fn color(&mut self, r: Rect, cubre: Option<Cubre>, c: u32, alfa: u32) -> Res<()> {
        if alfa == 0 || c >> 24 == 0 {
            return Ok(());
        }
        let (orillas, medio) = Cubre::partir(cubre, r);
        self.tintas(&orillas, cubre, &Tinta::Color(c), &Tinta::Color(c), 0, alfa)?;
        self.tintas(&[medio], None, &Tinta::Color(c), &Tinta::Color(c), 0, alfa)
    }

    /// La parte `r` de una imagen cuyo primer punto cae en `en` y que mide ahí lo que
    /// `en`.
    #[allow(clippy::too_many_arguments)]
    fn imagen(&mut self, r: Rect, cubre: Option<Cubre>, s: Superficie, en: Rect, sin_alfa: bool, opaca: bool, alfa: u32) -> Res<()> {
        if alfa == 0 || en.vacio() {
            return Ok(());
        }
        let (orillas, medio) = Cubre::partir(cubre, r);
        for (partes, cubre) in [(&orillas[..], cubre), (&[medio][..], None)] {
            let donde = self.en_varias(partes);
            let mut k = comun(cubre, alfa);
            k.extend_from_slice(&[i(en.x), i(en.y), f(s.ancho as f32 / en.ancho as f32), f(s.alto as f32 / en.alto as f32)]);
            k.extend_from_slice(&[s.ancho, s.alto, u32::from(sin_alfa)]);
            let lee = Lee { texturas: [Some(s), None, None], mascara: cubre.map(|c| c.m.zona), ..Lee::default() };
            let llena = cubre.is_none() && alfa >= 255 && (opaca || sin_alfa);
            let mezcla = if llena { Mezcla::Ninguna } else { Mezcla::Premultiplicada };
            self.t.agregar(self.lote, Cual::Imagen, &donde, lee, k, mezcla)?;
        }
        Ok(())
    }

    /// Lo difuminado en `r`. `corrido`: lo que se suma a un punto para tenerlo en la
    /// pantalla.
    fn difuso(&mut self, r: Rect, cubre: Option<Cubre>, d: &Difuso, corrido: (i32, i32), capa: Option<&Tapado>, alfa: u32) -> Res<()> {
        if alfa == 0 {
            return Ok(());
        }
        let (orillas, medio) = Cubre::partir(cubre, r);
        for (partes, cubre) in [(&orillas[..], cubre), (&[medio][..], None)] {
            let donde = self.en_varias(partes);
            let k = d.constantes(cubre, alfa, corrido, capa.map(|c| (c.textura, c.rect, c.minimo, c.maximo)));
            let lee = d.lee(cubre, capa.map(|c| c.textura));
            let llena = cubre.is_none() && capa.is_none() && alfa >= 255;
            let mezcla = if llena { Mezcla::Ninguna } else { Mezcla::Premultiplicada };
            self.t.agregar(self.lote, Cual::Difuso, &donde, lee, k, mezcla)?;
        }
        Ok(())
    }

    /// Lo que junta `j`: la imagen que mide y va donde `en`, sobre lo difuminado.
    fn puesta(&mut self, j: &Junto<'_>, s: Superficie, en: Rect, sin_alfa: bool, alfa: u32) -> Res<()> {
        let donde = self.en(j.en);
        let mut k = j.d.constantes(None, j.alfa, j.corrido, Some((s, en, u32::from(sin_alfa), 0)));
        k.push(f(alfa.min(255) as f32 / 255.0));
        let mezcla = if j.limpio || j.alfa >= 255 { Mezcla::Ninguna } else { Mezcla::Premultiplicada };
        self.t.agregar(self.lote, Cual::Puesta, &donde, j.d.lee(None, Some(s)), k, mezcla)
    }

    /// Deja transparente lo que va a llevar algo encima.
    fn borrar(&mut self) -> Res<()> {
        let mut k = comun(None, 0);
        k.extend_from_slice(&[0; 17]);
        let zonas = self.zonas.clone();
        self.t.agregar(self.lote, Cual::Pintar, &zonas, Lee::default(), k, Mezcla::Ninguna)
    }

    // --- Máscaras --------------------------------------------------------------------------

    fn mascara(&mut self, clave: &[i32], caja: Rect, borde: i32, pinta: impl FnOnce(&mut dibujo::Lienzo<'_>, Rect)) -> Res<Option<Cubre>> {
        if caja.vacio() {
            return Ok(None);
        }
        let mut suya: Clave = [0; 14];
        suya[..clave.len()].copy_from_slice(clave);
        let m = self.t.mascara(suya, caja.ancho, caja.alto, borde, pinta)?;
        Ok(Some(Cubre { m, caja }))
    }

    /// Las esquinas de `r`; `None` si son rectas.
    fn esquinas(&mut self, r: Rect, radio: i32, potencia: u32) -> Res<Option<Cubre>> {
        if radio <= 0 {
            return Ok(None);
        }
        self.mascara(&[1, radio, potencia as i32], r, radio, |l, r| Forma::nueva(r, [radio; 4], potencia).llenar(l, &BLANCO, 255))
    }

    /// Las del hueco que deja en esa forma un borde de ese grosor.
    fn interior(&mut self, r: Rect, radio: i32, potencia: u32, borde: i32) -> Res<Option<Cubre>> {
        if radio <= borde {
            return Ok(None);
        }
        if borde <= 0 {
            return self.esquinas(r, radio, potencia);
        }
        self.mascara(&[2, radio, potencia as i32, borde], r.encoger(borde), radio - borde, |l, r| {
            Forma::nueva(r.encoger(-borde), [radio; 4], potencia).interior([borde; 4]).llenar(l, &BLANCO, 255);
        })
    }

    // --- Lo de las ventanas ----------------------------------------------------------------

    /// Lo que `pintar_contenido`: la imagen en `area`, dentro de `dentro`.
    fn contenido(&mut self, p: Poner<'_>, area: Rect, dentro: Rect, cubre: Option<Cubre>, alfa: u32) -> Res<()> {
        let c = p.c;
        let imagen = self.t.imagen(c)?;
        let (mut ancho, mut alto) = (0, 0);
        if let Some(s) = imagen {
            if p.estirar && (c.ancho, c.alto) != (area.ancho, area.alto) {
                return self.imagen(area.cruzar(&dentro), cubre, s, area, p.sin_alfa, !c.translucido, alfa);
            }
            (ancho, alto) = (c.ancho.min(area.ancho), c.alto.min(area.alto));
            let en = Rect::nuevo(area.x, area.y, c.ancho, c.alto);
            let r = Rect::nuevo(area.x, area.y, ancho, alto).cruzar(&dentro);
            self.imagen(r, cubre, s, en, p.sin_alfa, !c.translucido, alfa)?;
        }
        // Lo que el programa todavía no dibujó a este tamaño.
        let derecha = Rect::nuevo(area.x + ancho, area.y, area.ancho - ancho, alto);
        let abajo = Rect::nuevo(area.x, area.y + alto, area.ancho, area.alto - alto);
        for r in [derecha, abajo] {
            self.color(r.cruzar(&dentro), cubre, p.relleno, alfa)?;
        }
        Ok(())
    }

    /// Lo que `pintar_cuerpo`: la ventana en `r`, sin su sombra ni lo de detrás.
    /// `junto`: dónde su contenido se pinta con lo difuminado de detrás.
    fn cuerpo(&mut self, escena: &Escena<'_>, v: &Vestida<'_>, r: Rect, junto: Option<Junto<'_>>) -> Res<()> {
        let (c, item) = (&v.c, &v.item);
        let (estilo, ef, ventana) = (escena.estilo, &escena.estilo.efectos, c.v);
        let dentro = r.encoger(c.borde);
        let cubre = self.interior(r, c.radio, c.potencia, c.borde)?;
        if c.titulo > 0 {
            let barra = Rect::nuevo(dentro.x, dentro.y, dentro.ancho, c.titulo.min(dentro.alto));
            let alfa = if ventana.aspecto.opaca == Some(true) { c.alfa } else { c.opacidad };
            let puesto = Poner { c: &ventana.adorno, sin_alfa: false, estirar: item.estirar, relleno: escena.color_del_titulo(item) };
            self.contenido(puesto, barra, dentro, cubre, alfa)?;
        }
        let sin_alfa = ventana.aspecto.transparencia == Some(false);
        let puesto = Poner { c: &ventana.contenido, sin_alfa, estirar: item.estirar, relleno: estilo.fondo() };
        let area = escena.gestor.cliente(ventana, r);
        self.sin(junto.map_or(Rect::default(), |j| j.en), |p| p.contenido(puesto, area, dentro, cubre, c.opacidad))?;
        if let Some(j) = junto
            && let Some(s) = self.t.imagen(&ventana.contenido)?
        {
            let en = lugar_de(&puesto, area).0;
            self.puesta(&j, s, en, sin_alfa || !ventana.contenido.translucido, c.opacidad)?;
        }
        self.color(dentro, cubre, ef.oscurecer_color | 0xff00_0000, c.oscuro)?;
        if let (Some(luz), Some(como)) = (&v.luz, &ef.resplandor) {
            let radio = (c.radio - c.borde).clamp(0, 256);
            let borde = como.alcance.clamp(0, 128) + radio + 2;
            let clave = [3, radio, c.potencia as i32, como.alcance, como.potencia as i32];
            let cubre = self.mascara(&clave, dentro, borde, |l, r| luz.pintar_con(l, r, &BLANCO, 255))?;
            let giro = c.cambio.giros[2];
            let (inactiva, activa) = (como.pintas.inactiva.tinta(dentro, giro), como.pintas.activa.tinta(dentro, giro));
            let partes = alrededor(dentro, hueco(dentro, borde));
            self.tintas(&partes, cubre, &inactiva, &activa, c.cambio.resplandor, c.alfa)?;
        }
        self.borde(escena, c, r)
    }

    fn borde(&mut self, escena: &Escena<'_>, c: &Cara<'_>, r: Rect) -> Res<()> {
        let (ef, a) = (&escena.estilo.efectos, &c.v.aspecto);
        if c.borde <= 0 || c.alfa == 0 {
            return Ok(());
        }
        let general = ef.borde_sin_grupo.as_ref().filter(|_| a.grupo_prohibido == Some(true)).unwrap_or(&ef.borde);
        let (trazo, grosor, radio) = (ef.trazo, c.borde, c.radio);
        let orilla = radio.max(grosor) + 1;
        // Las rayas y los puntos recorren todo el contorno: no se repite nada.
        let entera = matches!(trazo, Trazo::Rayas | Trazo::Puntos);
        let clave = [4, radio, c.potencia as i32, grosor, trazo as i32];
        let guardado = if entera { r.ancho.max(r.alto) } else { orilla };
        let cubre = self.mascara(&clave, r, guardado, |l, r| {
            Forma::nueva(r, [radio; 4], c.potencia).marco(l, [grosor; 4], trazo, &BLANCO, 255);
        })?;
        let inactiva = tinta_de(a.borde_inactivo.as_ref(), &general.inactiva, r, c.cambio.giros[0]);
        let activa = tinta_de(a.borde_activo.as_ref(), &general.activa, r, c.cambio.giros[0]);
        self.tintas(&alrededor(r, hueco(r, orilla)), cubre, &inactiva, &activa, c.cambio.borde, c.alfa)
    }

    fn sombra(&mut self, escena: &Escena<'_>, v: &Vestida<'_>) -> Res<()> {
        let Some(sombra) = &v.sombra else { return Ok(()) };
        let (s, r) = (&escena.estilo.efectos.sombra, v.r);
        let caja = caja_de_sombra(s, r);
        let todo = r.unir(&caja.encoger(-sombra.tamano - 1));
        let lejos = |q: Rect| [q.x - todo.x, q.y - todo.y, todo.derecha() - q.derecha(), todo.abajo() - q.abajo()];
        let (de_r, de_caja) = (lejos(r), lejos(caja));
        let borde = de_r.into_iter().chain(de_caja).fold(0, i32::max) + v.radio + 2;
        let [a, b, c, d] = de_r;
        let [e, g, h, j] = de_caja;
        let clave = [5, v.radio, s.alcance, s.potencia as i32, i32::from(s.nitida) | a << 1, b, c, d, e, g, h, j];
        let cubre = self.mascara(&clave, todo, borde, |l, t| {
            let quitar = |q: [i32; 4]| Rect::nuevo(t.x + q[0], t.y + q[1], t.ancho - q[0] - q[2], t.alto - q[1] - q[3]);
            sombra.pintar(l, quitar(de_r), quitar(de_caja), &BLANCO, 255);
        })?;
        let giro = v.c.cambio.giros[1];
        let (inactiva, activa) = (s.pintas.inactiva.tinta(caja, giro), s.pintas.activa.tinta(caja, giro));
        self.tintas(&alrededor(todo, hueco(r, v.radio)), cubre, &inactiva, &activa, v.c.cambio.sombra, v.c.alfa)
    }

    /// Lo que `pintar_capa`.
    fn capa(&mut self, c: &Contenido, r: Rect, alfa: u32, d: Option<&Difuso>, minimo: u32) -> Res<()> {
        if r.vacio() || alfa == 0 {
            return Ok(());
        }
        let Some(s) = self.t.imagen(c)? else { return Ok(()) };
        if let Some(d) = d {
            let tapado = Tapado { textura: s, rect: r, minimo: minimo.max(1), maximo: if alfa < 255 { 255 } else { 254 } };
            self.difuso(r, None, d, (0, 0), Some(&tapado), alfa)?;
        }
        self.imagen(r, None, s, r, false, !c.translucido, alfa)
    }

    /// Una hoja ya pintada, girada o deformada. `opaca`: en `partes` nada se ve a través.
    fn hoja(&mut self, s: Superficie, partes: &[Rect], h: &Puesta<'_>, opaca: bool) -> Res<()> {
        self.con_estela(s, partes, h, &[], opaca)
    }

    /// Una hoja sobre su estela, todo en un solo dibujo: `copias` son la caja y el alfa de
    /// cada una, de la de más abajo a la de más arriba.
    fn con_estela(&mut self, s: Superficie, partes: &[Rect], h: &Puesta<'_>, copias: &[(Rect, u32)], opaca: bool) -> Res<()> {
        let vistas = || copias.iter().filter(|(en, alfa)| !en.vacio() && *alfa != 0);
        let suya = (!h.en.vacio() && h.alfa != 0).then(|| h.alcance());
        let todas = vistas().map(|(en, _)| imagenes::alcance(*en, h.giro)).chain(suya);
        let Some(alcance) = todas.reduce(|a, b| a.unir(&b)) else { return Ok(()) };
        let donde: Vec<Rect> = self.en_varias(partes).iter().map(|p| p.cruzar(&alcance)).filter(|p| !p.vacio()).collect();
        let mut datos = Vec::with_capacity(copias.len() * 5);
        for (en, alfa) in vistas().rev() {
            datos.extend([en.x, en.y, en.ancho, en.alto].map(|v| f(v as f32)));
            datos.push(f((*alfa).min(255) as f32 / 255.0));
        }
        let cuantas = (datos.len() / 5) as u32;
        let mut k = h.constantes(&mut datos);
        if cuantas != 0 {
            k.extend_from_slice(&[cuantas, 0, u32::from(h.giro & 0xffff != 0)]);
        }
        let cual = if cuantas == 0 { Cual::Aparte } else { Cual::Estela };
        let lee = Lee { texturas: [Some(s), None, None], datos, ..Lee::default() };
        let mezcla = if opaca { Mezcla::Ninguna } else { Mezcla::Premultiplicada };
        self.t.agregar(self.lote, cual, &donde, lee, k, mezcla)
    }
}

/// Dónde cae el primer punto de la imagen de `p` y lo que mide ahí, y la parte de `area`
/// que llena.
fn lugar_de(p: &Poner<'_>, area: Rect) -> (Rect, Rect) {
    let c = p.c;
    if p.estirar && (c.ancho, c.alto) != (area.ancho, area.alto) {
        return (area, area);
    }
    (Rect::nuevo(area.x, area.y, c.ancho, c.alto), Rect::nuevo(area.x, area.y, c.ancho.min(area.ancho), c.alto.min(area.alto)))
}

/// Dónde se pueden pintar juntos lo difuminado y el contenido de una ventana puesta en `r`:
/// entre sus esquinas, donde ninguna máscara recorta.
fn junta(escena: &Escena<'_>, v: &Vestida<'_>, r: Rect) -> Rect {
    let (c, ventana) = (&v.c, v.c.v);
    let imagen = &ventana.contenido;
    if imagen.ancho <= 0 || imagen.alto <= 0 || imagen.pixeles.len() < imagen.ancho as usize * imagen.alto as usize {
        return Rect::default();
    }
    let puesto = Poner { c: imagen, sin_alfa: false, estirar: v.item.estirar, relleno: 0 };
    let llena = lugar_de(&puesto, escena.gestor.cliente(ventana, r)).1;
    let entre_esquinas = Rect::nuevo(r.x, r.y + c.radio, r.ancho, r.alto - 2 * c.radio);
    let en = llena.cruzar(&r.encoger(c.borde)).cruzar(&entre_esquinas);
    if en.vacio() { Rect::default() } else { en }
}

/// `r` sin su orilla de `n` puntos, o nada si no queda.
fn hueco(r: Rect, n: i32) -> Rect {
    let h = r.encoger(n);
    if h.vacio() { Rect::default() } else { h }
}

impl Fondillo {
    fn soltar(self, t: &mut Taller) {
        for l in [self.imagen, self.auxiliar, self.nitida].into_iter().flatten() {
            t.soltar(l);
        }
    }
}

impl Grafica {
    pub fn nueva(taller: &Rc<RefCell<Taller>>, ancho: i32, alto: i32) -> Res<Grafica> {
        let (lienzo, fondo) = {
            let mut t = taller.borrow_mut();
            t.empezar()?;
            let lienzo = t.lamina(ancho, alto, false)?;
            match t.lamina(ancho, alto, false) {
                Ok(fondo) => (lienzo, fondo),
                Err(e) => {
                    t.soltar(lienzo);
                    return Err(e);
                }
            }
        };
        Ok(Grafica {
            taller: taller.clone(),
            lienzo,
            fondo,
            borroso: None,
            fondo_viejo: true,
            detras: Vec::new(),
            hojas: Vec::new(),
            pesos: (None, Vec::new()),
            tabla: None,
            empezado: false,
        })
    }

    pub fn taller(&self) -> &Rc<RefCell<Taller>> {
        &self.taller
    }

    /// Compone `zonas` de la escena en su lienzo.
    pub(super) fn pintar(&mut self, c: &mut Compositor, escena: &Escena<'_>, zonas: &[Rect]) -> Res<()> {
        let taller = self.taller.clone();
        let t = &mut *taller.borrow_mut();
        t.empezar()?;
        self.empezado = true;
        self.subir_fondo(c, t)?;
        self.vestir_vivos(c, t, escena, zonas);
        let toca = |r: Rect| zonas.iter().any(|z| !z.cruzar(&r).vacio());
        let pasos = c.pasos(escena, &toca, true);
        c.reloj.parte(parte::PREPARAR);
        // Donde se rehace un desenfoque se pinta también lo tapado: lee lo de sus vecinos.
        let pendientes: Vec<Rect> = c.traseros.iter().filter(|t| !t.vale).map(|t| t.zona).collect();
        let todas: Vec<(Rect, bool)> =
            zonas.iter().map(|z| (*z, !pendientes.iter().any(|r| !r.cruzar(z).vacio()))).collect();
        let mut lote = Lote::nuevo(self.lienzo.superficie, false);
        let mut hojas = 0;
        for p in &pasos {
            if let Some(k) = c.por_hacer(p) {
                c.reloj.parte(parte::PINTAR);
                t.enviar(&mut lote)?;
                self.rehacer(k, c, t, escena)?;
                c.reloj.parte(parte::DESENFOCAR);
            }
            match p {
                Paso::Ventana(v) if v.c.aparte => {
                    let hoja = self.pintar_hoja(hojas, c, t, escena, v)?;
                    hojas += 1;
                    self.paso(c, t, &mut lote, escena, &todas, p, Some(hoja))?;
                }
                _ => self.paso(c, t, &mut lote, escena, &todas, p, None)?,
            }
        }
        t.enviar(&mut lote)?;
        for l in self.hojas.drain(hojas..).flatten() {
            t.soltar(l);
        }
        c.reloj.parte(parte::PINTAR);
        Ok(())
    }

    fn subir_fondo(&mut self, c: &Compositor, t: &mut Taller) -> Res<()> {
        if !core::mem::take(&mut self.fondo_viejo) {
            return Ok(());
        }
        t.volcar(&self.fondo, &c.fondo, c.pantalla());
        if c.borroso.vacia() {
            if let Some(l) = self.borroso.take() {
                t.soltar(l);
            }
            return Ok(());
        }
        let (ancho, alto) = (c.borroso.ancho as i32, c.borroso.alto as i32);
        let l = t.a_medida(&mut self.borroso, ancho, alto, false)?;
        t.volcar(&l, &c.borroso.pixeles, Rect::nuevo(0, 0, ancho, alto));
        Ok(())
    }

    /// Lo que se mueve en lo difuminado avanza solo cuando se repinta entero: a medias se
    /// vería partido.
    fn vestir_vivos(&mut self, c: &mut Compositor, t: &mut Taller, escena: &Escena<'_>, zonas: &[Rect]) {
        for viejo in self.detras.extract_if(.., |d| !c.traseros.iter().any(|t| t.id == d.id)) {
            viejo.soltar(t);
        }
        let v = escena.estilo.efectos.desenfoque.variante;
        let vivos = v.viva() || v.dura() != 0;
        for tr in &mut c.traseros {
            if !self.detras.iter().any(|d| d.id == tr.id) {
                self.detras.push(Fondillo {
                    id: tr.id,
                    zona: tr.zona,
                    ms: escena.ms,
                    toques: Vec::new(),
                    imagen: None,
                    auxiliar: None,
                    nitida: None,
                });
                tr.por_vestir = true;
            }
            if tr.del_fondo && !tr.vale {
                (tr.vale, tr.por_vestir) = (true, true);
            }
            let entero = !tr.visto.vacio() && zonas.iter().any(|z| z.cruzar(&tr.visto) == tr.visto);
            if tr.vale && (core::mem::take(&mut tr.por_vestir) || (vivos && entero)) {
                self.avanzar(tr.id, tr.zona, escena);
            }
        }
    }

    fn avanzar(&mut self, id: u64, zona: Rect, escena: &Escena<'_>) {
        let Some(d) = self.detras.iter_mut().find(|d| d.id == id) else { return };
        let (x, y) = (escena.esquina.0 + zona.x, escena.esquina.1 + zona.y);
        (d.zona, d.ms) = (zona, escena.ms);
        d.toques.clear();
        d.toques.extend(escena.toques.iter().map(|t| Toque { x: t.x - x, y: t.y - y, hace: t.hace }));
    }

    /// Desenfoca lo que ya se dibujó bajo ese.
    fn rehacer(&mut self, k: usize, c: &mut Compositor, t: &mut Taller, escena: &Escena<'_>) -> Res<()> {
        let (id, zona) = (c.traseros[k].id, c.traseros[k].zona);
        c.traseros[k].vale = true;
        c.desenfoques += 1;
        self.avanzar(id, zona, escena);
        let cristal = c.cristal;
        if self.pesos.0 != Some(cristal) {
            self.pesos = (Some(cristal), pesos_de(&cristal));
        }
        let lienzo = self.lienzo.superficie;
        let Some(d) = self.detras.iter_mut().find(|d| d.id == id) else { return Ok(()) };
        let r = cristal.reduccion() as i32;
        let (ancho, alto) = ((zona.ancho + r - 1) / r, (zona.alto + r - 1) / r);
        let a = t.a_medida(&mut d.imagen, ancho, alto, false)?;
        let b = t.a_medida(&mut d.auxiliar, ancho, alto, false)?;
        let todo = [Rect::nuevo(0, 0, ancho, alto)];
        let (iw, ih) = (1.0 / ancho.max(1) as f32, 1.0 / alto.max(1) as f32);
        let uno = |s: Superficie| Lee { texturas: [Some(s), None, None], ..Lee::default() };

        let mut k = comun(None, 255);
        k.extend_from_slice(&[zona.x, zona.y, r, zona.derecha(), zona.abajo()].map(i));
        k.extend_from_slice(&[f(1.0 / lienzo.ancho as f32), f(1.0 / lienzo.alto as f32)]);
        let mut lote = Lote::nuevo(a.superficie, false);
        t.agregar(&mut lote, Cual::Reducir, &todo, uno(lienzo), k, Mezcla::Ninguna)?;
        t.enviar(&mut lote)?;

        let parte = |v: u32, tope: u32| f(v.min(tope) as f32 / 100.0);
        for (de, en, paso, ajusta) in [(a, b, (iw, 0.0), 0), (b, a, (0.0, ih), 1)] {
            let mut k = comun(None, 255);
            k.extend_from_slice(&[paso.0, paso.1, iw, ih].map(f));
            k.extend_from_slice(&[0, (self.pesos.1.len() / 2) as u32, ajusta]);
            k.extend_from_slice(&[
                parte(cristal.contraste, 1000),
                parte(cristal.brillo, 1000),
                parte(cristal.viveza, 1000),
                parte(cristal.oscurecer, 100),
            ]);
            let mut lote = Lote::nuevo(en.superficie, false);
            let lee = Lee { datos: self.pesos.1.clone(), ..uno(de.superficie) };
            t.agregar(&mut lote, Cual::Pasada, &todo, lee, k, Mezcla::Ninguna)?;
            t.enviar(&mut lote)?;
        }

        // Lo que deja ver sin difuminar se guarda antes de que algo lo tape.
        if matches!(escena.estilo.efectos.desenfoque.variante, Variante::Acrilico { claridad, .. } if claridad != 0) {
            let n = t.a_medida(&mut d.nitida, zona.ancho, zona.alto, false)?;
            let mut lote = Lote::nuevo(n.superficie, false);
            let todo = Rect::nuevo(0, 0, n.ancho, n.alto);
            let en = Rect::nuevo(-zona.x, -zona.y, lienzo.ancho as i32, lienzo.alto as i32);
            Pincel { t: &mut *t, lote: &mut lote, zonas: alloc::vec![todo] }.imagen(todo, None, lienzo, en, true, true, 255)?;
            t.enviar(&mut lote)?;
        }
        Ok(())
    }

    /// Lo difuminado que va detrás de algo, con su variante.
    fn difuso(&self, c: &Compositor, escena: &Escena<'_>, de: Tras) -> Option<Difuso> {
        let del_fondo = |l: &Lamina| Difuso {
            textura: l.superficie,
            x: c.borroso.x,
            y: c.borroso.y,
            reduccion: c.borroso.reduccion.max(1),
            ruido: c.cristal.ruido.min(100),
            zona: c.pantalla(),
            variante: variante(&Variante::Ninguna, 0, &[]),
            nitida: None,
        };
        let k = match de {
            Tras::Nada => return None,
            Tras::Fondo => return self.borroso.as_ref().map(del_fondo),
            Tras::Propio(k) => k,
        };
        let tr = &c.traseros[k];
        let d = self.detras.iter().find(|d| d.id == tr.id)?;
        let v = variante(&escena.estilo.efectos.desenfoque.variante, d.ms, &d.toques);
        if tr.del_fondo {
            let base = del_fondo(self.borroso.as_ref()?);
            return Some(Difuso { zona: tr.zona, variante: v, nitida: Some((self.fondo.superficie, 0, 0)), ..base });
        }
        Some(Difuso {
            textura: d.imagen?.superficie,
            x: tr.zona.x,
            y: tr.zona.y,
            reduccion: c.cristal.reduccion(),
            ruido: c.cristal.ruido.min(100),
            zona: tr.zona,
            variante: v,
            nitida: d.nitida.map(|n| (n.superficie, tr.zona.x, tr.zona.y)),
        })
    }

    /// Pinta en su hoja una ventana que luego se copia girada, deformada o con estela.
    fn pintar_hoja(&mut self, n: usize, c: &Compositor, t: &mut Taller, escena: &Escena<'_>, v: &Vestida<'_>) -> Res<Superficie> {
        let (ancho, alto) = v.medida();
        if n == self.hojas.len() {
            self.hojas.push(None);
        }
        let hoja = t.a_medida(&mut self.hojas[n], ancho, alto, true)?.superficie;
        let mut lote = Lote::nuevo(hoja, false);
        let r = Rect::nuevo(0, 0, ancho, alto);
        if !r.vacio() {
            let mut p = Pincel { t: &mut *t, lote: &mut lote, zonas: alloc::vec![r] };
            let d = if v.c.en_hoja { self.difuso(c, escena, v.detras) } else { None };
            let corrido = (v.item.rect.x, v.item.rect.y);
            let junto = d.as_ref().map(|d| Junto { en: junta(escena, v, r), d, corrido, alfa: v.c.alfa_difuso, limpio: true });
            let junto = junto.filter(|j| !j.en.vacio());
            p.sin(junto.map_or(Rect::default(), |j| j.en), |p| {
                p.borrar()?;
                let Some(d) = &d else { return Ok(()) };
                let cubre = p.esquinas(r, v.c.radio, v.c.potencia)?;
                p.difuso(r, cubre, d, corrido, None, v.c.alfa_difuso)
            })?;
            p.cuerpo(escena, v, r, junto)?;
        }
        t.enviar(&mut lote)?;
        Ok(hoja)
    }

    /// Un paso, en las zonas donde se ve. Con cada zona, si ahí se ahorra lo tapado.
    #[allow(clippy::too_many_arguments)]
    fn paso(
        &self,
        c: &Compositor,
        t: &mut Taller,
        lote: &mut Lote,
        escena: &Escena<'_>,
        zonas: &[(Rect, bool)],
        paso: &Paso<'_>,
        hoja: Option<Superficie>,
    ) -> Res<()> {
        let borroso = !c.borroso.vacia();
        let todo = c.pantalla();
        let mut p = Pincel { t, lote, zonas: zonas.iter().map(|z| z.0).collect() };
        match paso {
            Paso::Negro => p.color(todo, None, 0xff00_0000, 255),
            Paso::Fondo => {
                let mut visto = Vec::new();
                for (z, ahorrar) in zonas {
                    fondo_visto(escena, *z, if *ahorrar { 0 } else { escena.items.len() }, borroso, &mut visto);
                }
                p.zonas = visto;
                p.imagen(todo, None, self.fondo.superficie, todo, true, true, 255)
            }
            Paso::Oscuro(donde, color, alfa) => p.color(*donde, None, *color | 0xff00_0000, *alfa),
            Paso::Capa(capa, detras) => {
                let d = self.difuso(c, escena, *detras);
                p.capa(&capa.capa.contenido, escena.aqui(capa.visto), capa.alfa, d.as_ref(), capa.regla.minimo)
            }
            Paso::Hija(r, contenido, detras) => {
                let d = self.difuso(c, escena, *detras);
                p.capa(contenido, *r, 255, d.as_ref(), escena.estilo.efectos.desenfoque.hijas_minimo)
            }
            Paso::Ventana(v) => {
                p.zonas = zonas
                    .iter()
                    .map(|(z, ahorrar)| (v.alcance.cruzar(z), *ahorrar))
                    .filter(|(z, ahorrar)| {
                        let tapada = |s| escena.tapa(s, borroso).cruzar(z) == *z;
                        !z.vacio() && !(*ahorrar && escena.items[v.n + 1..].iter().any(tapada))
                    })
                    .map(|z| z.0)
                    .collect();
                if p.zonas.is_empty() {
                    return Ok(());
                }
                p.sombra(escena, v)?;
                let d = self.difuso(c, escena, v.detras);
                let suyo = d.as_ref().filter(|_| !v.c.en_hoja);
                let junto = suyo
                    .filter(|_| hoja.is_none())
                    .map(|d| Junto { en: junta(escena, v, v.item.rect), d, corrido: (0, 0), alfa: v.c.alfa_difuso, limpio: false })
                    .filter(|j| !j.en.vacio());
                if let Some(d) = suyo {
                    let cubre = p.esquinas(v.r, v.radio, v.c.potencia)?;
                    p.sin(junto.map_or(Rect::default(), |j| j.en), |p| p.difuso(v.r, cubre, d, (0, 0), None, v.c.alfa_difuso))?;
                }
                match hoja {
                    Some(s) => copiar_hoja(&mut p, escena, v, s, d.is_some(), todo),
                    None => p.cuerpo(escena, v, v.item.rect, junto),
                }
            }
            Paso::Puntero(x, y, imagen) => {
                let r = Rect::nuevo(*x, *y, LADO as i32, LADO as i32);
                if p.en(r).is_empty() {
                    return Ok(());
                }
                let s = p.t.suelta(imagen, LADO, LADO)?;
                p.imagen(r, None, s, r, false, false, 255)
            }
        }
    }

    // --- A la pantalla ---------------------------------------------------------------------

    /// Lleva `zonas` de lo compuesto a la superficie de una pantalla y espera a que
    /// esté: lo que falle se sabe antes de mostrarla.
    pub(super) fn entregar(&mut self, s: &Memoria, paso: Option<&tono::Paso>, r: &Final, zonas: &[Rect]) -> Res<()> {
        let taller = self.taller.clone();
        let t = &mut *taller.borrow_mut();
        if !core::mem::take(&mut self.empezado) {
            t.empezar()?;
        }
        let destino = t.destino(s)?;
        let zonas: Vec<Rect> = match paso {
            Some(p) => zonas.iter().map(|z| p.zona(*z)).collect(),
            None => zonas.to_vec(),
        };
        let mut lote = Lote::nuevo(destino, false);
        self.rematar(t, &mut lote, paso, r, &zonas)?;
        t.enviar(&mut lote)?;
        t.terminar()
    }

    fn rematar(&mut self, t: &mut Taller, lote: &mut Lote, paso: Option<&tono::Paso>, r: &Final, zonas: &[Rect]) -> Res<()> {
        let (ancho, alto) = (self.lienzo.ancho, self.lienzo.alto);
        let (giro, modo, derecha) = paso.map_or((0, (ancho, alto), (ancho, alto)), |p| (p.giro(), p.modo(), p.derecha()));
        let mut k = comun(None, 255);
        k.extend_from_slice(&[giro as i32, modo.0, modo.1, derecha.0, derecha.1, ancho, alto].map(i));
        let factor = r.factor.max(65536);
        k.extend_from_slice(&[u32::from(factor != 65536), u32::from(r.suave)]);
        k.extend_from_slice(&[65536.0 / factor as f32, r.esquina.0 as f32 / 65536.0, r.esquina.1 as f32 / 65536.0].map(f));
        k.push(u32::from(r.filtro.is_some()));
        for fila in r.filtro.unwrap_or_default().0 {
            k.extend(fila[..3].iter().map(|v| f(*v as f32 / 4096.0)));
            k.push(f(fila[3] as f32 / (4096.0 * 255.0)));
        }
        let mut tabla = None;
        let cual = match paso.map(|p| &p.tono) {
            Some(Tono::Curva(_)) => 1,
            Some(Tono::Hdr(_)) => 2,
            _ => 0,
        };
        if cual != 0
            && let Some(p) = paso
        {
            let huella = p.tono.huella();
            if self.tabla.as_ref().is_none_or(|v| v.0 != huella) {
                if let Some((_, l)) = self.tabla.take() {
                    t.soltar(l);
                }
                let datos = p.tono.tablas();
                let l = t.lamina(datos.len() as i32, 1, true)?;
                self.tabla = Some((huella, l));
                t.volcar(&l, &datos, Rect::nuevo(0, 0, l.ancho, 1));
            }
            tabla = self.tabla.as_ref().map(|v| v.1.zona());
        }
        k.push(cual);
        k.extend_from_slice(&paso.map_or([1.0; 3], |p| p.tono.canales()).map(f));
        let lee = Lee { texturas: [Some(self.lienzo.superficie), None, None], tabla, ..Lee::default() };
        t.agregar(lote, Cual::Rematar, zonas, lee, k, Mezcla::Ninguna)
    }
}

impl Drop for Grafica {
    fn drop(&mut self) {
        let Ok(mut t) = self.taller.try_borrow_mut() else { return };
        self.detras.drain(..).for_each(|d| d.soltar(&mut t));
        let tabla = self.tabla.take().map(|v| v.1);
        for l in self.hojas.drain(..).flatten().chain(self.borroso.take()).chain(tabla).chain([self.lienzo, self.fondo]) {
            t.soltar(l);
        }
    }
}

/// El fondo de `zona`, menos lo que los elementos desde `desde` van a tapar.
fn fondo_visto(escena: &Escena<'_>, zona: Rect, desde: usize, borroso: bool, sale: &mut Vec<Rect>) {
    if zona.vacio() {
        return;
    }
    for (n, item) in escena.items.iter().enumerate().skip(desde) {
        let t = escena.tapa(item, borroso).cruzar(&zona);
        if !t.vacio() {
            for parte in alrededor(zona, t) {
                fondo_visto(escena, parte, n + 1, borroso, sale);
            }
            return;
        }
    }
    sale.push(zona);
}

/// Copia en su lugar la ventana que se pintó en una hoja, con su estela.
fn copiar_hoja(p: &mut Pincel<'_>, escena: &Escena<'_>, v: &Vestida<'_>, s: Superficie, con_detras: bool, todo: Rect) -> Res<()> {
    let (c, item) = (&v.c, &v.item);
    let ef = &escena.estilo.efectos;
    let fila = |lados: usize| (lados + 1) * (lados + 1);
    let malla = c.estado.filter(|e| !e.malla.is_empty()).zip(ef.elastico).filter(|(e, como)| e.malla.len() >= fila(como.malla));
    let h = Puesta { en: v.r, giro: if malla.is_some() { 0 } else { item.giro }, malla: malla.map(|(e, como)| (&e.malla[..], como.malla)), alfa: 255 };
    // Donde la ventana tapa por completo no hace falta leer lo de debajo ni su estela.
    let lleno = lleno_de(escena, v, con_detras).cruzar(&todo);
    let lleno = if lleno.vacio() { Rect::default() } else { lleno };
    p.hoja(s, &[lleno], &h, true)?;
    let copias: Vec<(Rect, u32)> = match c.estado.and_then(|e| e.estela) {
        Some(antes) => (0..ef.estela)
            .map(|k| {
                let t = (65536 * k / ef.estela) as i32;
                (escalado(entre_rects(antes, item.rect, t), item.escala), 255 * (k + 1) / (ef.estela + 1))
            })
            .collect(),
        None => Vec::new(),
    };
    p.con_estela(s, &alrededor(todo, lleno), &h, &copias, false)
}

// --- Comprobación --------------------------------------------------------------------------

/// Lado de lo que se dibuja para comprobar.
const PRUEBA: i32 = 64;
/// Niveles de diferencia que da el redondeo de la gráfica.
const IGUAL: u32 = 3;

/// Pasa por todos los programas y lee lo que dejaron: una gráfica que dice haber
/// dibujado y no lo hizo no compone el escritorio (E-272).
pub fn comprobar(t: &mut Taller) -> Res<()> {
    let n = PRUEBA as usize;
    let todo = Rect::nuevo(0, 0, PRUEBA, PRUEBA);
    let patron: Vec<u32> = (0..n * n).map(|k| 0xff00_0000 | ((k % n) * 4) as u32 | (((k / n) * 4) as u32) << 8 | 0x0060_0000).collect();
    let liso = 0xff40_80c0u32;
    t.empezar()?;
    let mut hechas = Vec::new();
    for _ in 0..4 {
        hechas.push(t.lamina(PRUEBA, PRUEBA, false)?);
    }
    let [origen, uno, dos, tres] = [hechas[0], hechas[1], hechas[2], hechas[3]];
    t.volcar(&origen, &patron, todo);

    // La imagen, y encima un color a medias por una máscara que cubre el centro.
    let mut lote = Lote::nuevo(uno.superficie, false);
    let mut p = Pincel { t: &mut *t, lote: &mut lote, zonas: alloc::vec![todo] };
    p.imagen(todo, None, origen.superficie, todo, true, true, 255)?;
    let cubre = p.mascara(&[-1], todo, PRUEBA, |l, _| l.poner(Rect::nuevo(16, 16, 32, 32), 0xffff_ffff))?;
    p.tintas(&[todo], cubre, &Tinta::Color(0xffff_0000), &Tinta::Color(0), 0, 128)?;
    t.enviar(&mut lote)?;

    // Un color liso que se reduce, se desenfoca y se amplía sigue siendo el mismo.
    let mut lote = Lote::nuevo(dos.superficie, false);
    let mut p = Pincel { t: &mut *t, lote: &mut lote, zonas: alloc::vec![todo] };
    p.color(todo, None, liso, 255)?;
    t.enviar(&mut lote)?;
    let mut chica = [None, None];
    let a = t.a_medida(&mut chica[0], PRUEBA / 2, PRUEBA / 2, false)?;
    let b = t.a_medida(&mut chica[1], PRUEBA / 2, PRUEBA / 2, false)?;
    let mitad = [Rect::nuevo(0, 0, PRUEBA / 2, PRUEBA / 2)];
    let lee = |s: Superficie, datos: Vec<u32>| Lee { texturas: [Some(s), None, None], datos, ..Lee::default() };
    let mut k = comun(None, 255);
    k.extend_from_slice(&[0, 0, 2, PRUEBA, PRUEBA].map(i));
    k.extend_from_slice(&[f(1.0 / n as f32); 2]);
    let mut lote = Lote::nuevo(a.superficie, false);
    t.agregar(&mut lote, Cual::Reducir, &mitad, lee(dos.superficie, Vec::new()), k, Mezcla::Ninguna)?;
    t.enviar(&mut lote)?;
    let pesos = pesos_de(&Cristal::default());
    let medio = 2.0 / n as f32;
    let mut k = comun(None, 255);
    k.extend_from_slice(&[medio, 0.0, medio, medio].map(f));
    k.extend_from_slice(&[0, (pesos.len() / 2) as u32, 0]);
    k.extend_from_slice(&[1.0, 1.0, 0.0, 0.0].map(f));
    let mut lote = Lote::nuevo(b.superficie, false);
    t.agregar(&mut lote, Cual::Pasada, &mitad, lee(a.superficie, pesos), k, Mezcla::Ninguna)?;
    t.enviar(&mut lote)?;

    // Lo primero como lo entrega el remate, y debajo la mitad de lo difuminado y una hoja.
    let mut g = Lote::nuevo(tres.superficie, false);
    let mut k = comun(None, 255);
    k.extend_from_slice(&[0, PRUEBA, PRUEBA, PRUEBA, PRUEBA, PRUEBA, PRUEBA].map(i));
    k.extend_from_slice(&[0, 0, f(1.0), 0, 0, 0]);
    k.extend_from_slice(&[0; 12]);
    k.extend_from_slice(&[0, f(1.0), f(1.0), f(1.0)]);
    t.agregar(&mut g, Cual::Rematar, &[todo], lee(uno.superficie, Vec::new()), k, Mezcla::Ninguna)?;
    let mut p = Pincel { t: &mut *t, lote: &mut g, zonas: alloc::vec![todo] };
    let d = Difuso {
        textura: b.superficie,
        x: 0,
        y: 0,
        reduccion: 2,
        ruido: 0,
        zona: todo,
        variante: variante(&Variante::Ninguna, 0, &[]),
        nitida: None,
    };
    p.difuso(Rect::nuevo(0, 48, PRUEBA, 8), None, &d, (0, 0), None, 255)?;
    let entera = |alfa: u32| Puesta { en: todo, giro: 0, malla: None, alfa };
    p.hoja(origen.superficie, &[Rect::nuevo(0, 56, PRUEBA, 8)], &entera(255), true)?;
    // La estela, sobre otro color para que se note si no pinta.
    let franja = Rect::nuevo(0, 8, PRUEBA, 8);
    p.color(franja, None, liso, 255)?;
    p.con_estela(origen.superficie, &[franja], &entera(128), &[(todo, 128), (todo, 255)], false)?;
    // La imagen sobre lo difuminado: opaca se ve ella y, transparente, lo de detrás.
    for (y, alfa) in [(0, 255), (4, 0)] {
        let j = Junto { en: Rect::nuevo(0, y, PRUEBA, 4), d: &d, corrido: (0, 0), alfa: 255, limpio: false };
        p.puesta(&j, origen.superficie, todo, true, alfa)?;
    }
    t.enviar(&mut g)?;
    t.terminar()?;

    let mut malos = 0;
    let mut primero = None;
    for y in 0..n {
        for x in 0..n {
            let suyo = patron[y * n + x];
            let va = match y {
                48..56 | 4..8 => liso,
                16..48 if (16..48).contains(&x) => dibujo::mezclar(suyo, 0xffff_0000, 128),
                _ => suyo,
            };
            let hay = t.punto(&tres, x, y);
            if [0, 8, 16].iter().any(|s| (hay >> s & 0xff).abs_diff(va >> s & 0xff) > IGUAL) {
                malos += 1;
                primero.get_or_insert((x, y, hay & 0xff_ffff, va & 0xff_ffff));
            }
        }
    }
    for l in hechas.into_iter().chain(chica.into_iter().flatten()) {
        t.soltar(l);
    }
    match primero {
        None => Ok(()),
        Some((x, y, hay, va)) => Err(format!(
            "la gráfica no dibuja bien: {} de {} puntos; el primero, ({}, {}): {:#08x} en vez de {:#08x}",
            malos,
            n * n,
            x,
            y,
            hay,
            va
        )),
    }
}

/// Lo que se cuenta cuando deja de componer con ella.
pub fn aviso(causa: &str) -> String {
    format!("{}; el escritorio se dibuja con el procesador", causa)
}
