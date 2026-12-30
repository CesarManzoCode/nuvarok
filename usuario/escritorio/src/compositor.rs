//! Compone el cuadro, solo donde hay daño: el fondo y su versión desenfocada se
//! calculan una vez. Con una gráfica que pueda, el resto lo dibuja ella (`grafica`);
//! si no, se recorre por renglones en memoria normal del programa, sin leer nunca la
//! de video.

use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::ops::Range;

use aspecto::Fuente as DePintura;
use biblioteca::medir::{parte, pintado};
use aspecto::Pintura;
use dibujo::borroso::{Cristal, Cristalero, Difusa};
use dibujo::cuadrilla::{Prestado, por_tiras};
use dibujo::degradados::Tinta;
use dibujo::efectos::{Imagen, Sentido, Sombra, color_entre};
use dibujo::filtros::Filtro;
use dibujo::formas::{CIRCULO, Forma, Trazo};
use dibujo::imagenes;
use dibujo::sombras::{Geometria, SombraLista};
use dibujo::vidrios::{Toque, Variante};
use dibujo::{Lienzo, Rect, mezclar, mezclar_opaco, mezclar_renglon, tenir_renglon};

use crate::animaciones::{entre, entre_rects};
use crate::capas::{Capas, Nivel, Puesta};
use crate::cursor::LADO;
use crate::dano::Danos;
use crate::efectos::{self, Cambio, Estado, Estados, Pinta};
use crate::estilo::Estilo;
use crate::gestor::{Contenido, Gestor, Item, Ventana};
use crate::medida::{Cronometro, pintando};
use crate::sombreador::{self, Programa};
use crate::tono;
use grafica::{Final, Grafica};
pub use grafica::{aviso, comprobar};
use taller::Taller;
use video::cliente::Superficie;

mod grafica;
#[rustfmt::skip]
mod programas;
pub mod taller;

/// El alfa desde el que una ventana que aparece lleva su sombra.
const CON_SOMBRA: u32 = 96;
/// Entre los fondos desenfocados: las ventanas llevan su número, las capas el
/// suyo (desde 1 << 32) y las hijas, desde aquí.
const DE_HIJAS: u64 = 9 << 32;
/// Sombras y resplandores distintos que se guardan.
const GUARDADAS: usize = 8;
/// Renglones que un hilo compone de una vez.
const TIRA: usize = 40;
/// Píxeles que se llevan juntos al difuminar.
const TROZO: usize = 256;
/// Con menos píxeles por pintar que estos lo hace un solo hilo.
const POCO: i64 = 64 * 1024;

/// Todo lo que hay que dibujar en un cuadro de una pantalla.
#[derive(Clone, Copy)]
pub struct Escena<'a> {
    pub estilo: &'a Estilo,
    pub gestor: &'a Gestor,
    /// Las ventanas, desde la esquina de esta pantalla.
    pub items: &'a [Item],
    /// Barras, paneles, avisos, widgets y bloqueo.
    pub capas: Option<&'a Capas>,
    /// Qué pantalla es y dónde está su esquina en el plano.
    pub vista: usize,
    pub esquina: (i32, i32),
    /// Ventanas hijas a la vista, de atrás hacia delante, con su lugar.
    pub hijas: &'a [(Rect, &'a Contenido)],
    /// Lo que está cambiando en las ventanas.
    pub estados: Option<&'a Estados>,
    /// Con la sesión bloqueada solo se ve lo de su nivel, sobre negro.
    pub bloqueada: bool,
    /// Puntero dibujado por programa: dónde va su esquina y su imagen.
    pub puntero: Option<(i32, i32, &'a [u32])>,
    /// El tiempo, para lo que se mueve solo.
    pub ms: u64,
    /// Clics y pasos del puntero: dónde, en el plano, y hace cuántos milisegundos.
    pub toques: &'a [Toque],
}

/// Cómo se ve una ventana, con lo general y lo suyo ya resueltos.
struct Cara<'a> {
    v: &'a Ventana,
    /// Del 0 al 255: la de aparecer y desaparecer, y la que además es suya.
    alfa: u32,
    opacidad: u32,
    radio: i32,
    potencia: u32,
    borde: i32,
    titulo: i32,
    sombra: bool,
    difumina: bool,
    /// Lo difuminado se pinta en su hoja, y no debajo.
    en_hoja: bool,
    /// Lo difuminado es solo el fondo de pantalla.
    del_fondo: bool,
    /// Con cuánto alfa se pone lo difuminado.
    alfa_difuso: u32,
    translucida: bool,
    /// Alfa de lo que la oscurece.
    oscuro: u32,
    cambio: Cambio,
    estado: Option<&'a Estado>,
    /// Escalada, girada, deformada o con estela: se pinta aparte y se copia.
    aparte: bool,
}

/// Dónde cae la sombra de `r`, sin contar lo que se difumina.
fn caja_de_sombra(s: &efectos::Sombra, r: Rect) -> Rect {
    let (ancho, alto) = (r.ancho * s.escala / 100, r.alto * s.escala / 100);
    Rect::nuevo(r.x + (r.ancho - ancho) / 2 + s.x, r.y + (r.alto - alto) / 2 + s.y, ancho, alto)
}

/// Lo que una ventana ensucia: su marco y su sombra.
pub fn con_sombra(estilo: &Estilo, r: Rect) -> Rect {
    let s = &estilo.efectos.sombra;
    r.unir(&caja_de_sombra(s, r).encoger(-s.alcance - 1))
}

/// `zona` sin `t`, que está dentro, en cuatro partes; entera si `t` está vacío.
fn alrededor(zona: Rect, t: Rect) -> [Rect; 4] {
    if t.vacio() {
        return [zona, Rect::default(), Rect::default(), Rect::default()];
    }
    [
        Rect::nuevo(zona.x, zona.y, zona.ancho, t.y - zona.y),
        Rect::nuevo(zona.x, t.abajo(), zona.ancho, zona.abajo() - t.abajo()),
        Rect::nuevo(zona.x, t.y, t.x - zona.x, t.alto),
        Rect::nuevo(t.derecha(), t.y, zona.derecha() - t.derecha(), t.alto),
    ]
}

/// Lo que queda de `r` sin `t`, si sigue siendo un rectángulo; si no, `r`.
fn quitar(r: Rect, t: Rect) -> Rect {
    let c = r.cruzar(&t);
    if c.vacio() {
        return r;
    }
    let (a_lo_ancho, a_lo_alto) = (c.x == r.x && c.ancho == r.ancho, c.y == r.y && c.alto == r.alto);
    match (a_lo_ancho, a_lo_alto) {
        (true, true) => Rect::default(),
        (true, _) if c.y == r.y => Rect::nuevo(r.x, c.abajo(), r.ancho, r.abajo() - c.abajo()),
        (true, _) if c.abajo() == r.abajo() => Rect::nuevo(r.x, r.y, r.ancho, c.y - r.y),
        (_, true) if c.x == r.x => Rect::nuevo(c.derecha(), r.y, r.derecha() - c.derecha(), r.alto),
        (_, true) if c.derecha() == r.derecha() => Rect::nuevo(r.x, r.y, c.x - r.x, r.alto),
        _ => r,
    }
}

/// `r` agrandado alrededor de su centro (65536 = igual).
fn escalado(r: Rect, escala: i32) -> Rect {
    if escala == 65536 {
        return r;
    }
    let de = |v: i32| ((i64::from(v) * i64::from(escala.clamp(0, 16 << 16))) >> 16) as i32;
    let (ancho, alto) = (de(r.ancho), de(r.alto));
    Rect::nuevo(r.x + (r.ancho - ancho) / 2, r.y + (r.alto - alto) / 2, ancho, alto)
}

impl<'a> Escena<'a> {
    fn ventana(&self, i: &Item) -> Option<&'a Ventana> {
        if i.fantasma { self.gestor.fantasma(i.id) } else { self.gestor.ventana(i.id) }
    }

    fn cara(&self, i: &Item) -> Option<Cara<'a>> {
        let v = self.ventana(i)?;
        let (estilo, ef, a) = (self.estilo, &self.estilo.efectos, &v.aspecto);
        let estado = self.estados.and_then(|e| e.de(i));
        let cambio = estado.map_or(Cambio::quieto(i.activa), Estado::cambio);
        let alfa = i.alfa.min(255);
        let con_adornos = self.gestor.con_adornos(v);
        let suya = |inactiva: Option<u32>, activa: Option<u32>, (i, a): (u32, u32)| {
            entre(inactiva.unwrap_or(i) as i32, activa.unwrap_or(a) as i32, cambio.opacidad).clamp(0, 255) as u32
        };
        let suya = if v.completa {
            a.opacidad_completa.unwrap_or(ef.opacidad_completa)
        } else if v.sin_marco {
            // La dibuja entera el programa: solo cuenta lo que se dijo de ella.
            suya(a.opacidad_inactiva, a.opacidad_activa, (255, 255))
        } else {
            suya(a.opacidad_inactiva, a.opacidad_activa, (estilo.opacidad_inactiva, estilo.opacidad_activa))
        };
        let suya = suya * a.opacidad.unwrap_or(255) / 255;
        let opacidad = suya * alfa / 255;
        let translucida = v.contenido.translucido && a.transparencia != Some(false);
        let borde = self.gestor.borde_de(v);
        let mut radio = a.radio.unwrap_or(if con_adornos { estilo.radio } else { 0 });
        if v.completa {
            radio = 0;
        } else if !ef.borde_dentro && radio > 0 {
            radio += borde;
        }
        let deformada = estado.is_some_and(|e| !e.malla.is_empty());
        let quieta = i.giro & 0xffff == 0 && !deformada;
        // Deformada, lo difuminado se deforma con ella: sin él parpadearía transparente.
        let en_hoja = i.giro & 0xffff == 0 && deformada;
        // La sombra sigue a un rectángulo derecho.
        let sombra = quieta
            && !v.completa
            && a.sombra.unwrap_or(estilo.sombra && con_adornos)
            && alfa > CON_SOMBRA
            && ef.sombra.alcance > 0;
        let deja_ver = if v.completa { suya < 255 } else { opacidad < 255 || translucida };
        let difumina = (quieta || en_hoja) && estilo.desenfoque && deja_ver && a.desenfoque.unwrap_or(!v.sin_marco);
        let oscuro = match a.oscurecer {
            Some(false) => 0,
            Some(true) if ef.oscurecer_inactivas == 0 => 127,
            _ => ef.oscurecer_inactivas,
        };
        Some(Cara {
            v,
            alfa,
            opacidad,
            radio: radio.max(0),
            potencia: a.radio_potencia.map_or(ef.potencia, |p| p.clamp(100, 1000) as u32),
            borde,
            titulo: self.gestor.titulo_de(v),
            sombra,
            difumina,
            en_hoja,
            del_fondo: a.del_fondo.unwrap_or(ef.desenfoque.del_fondo),
            alfa_difuso: if ef.desenfoque.segun_opacidad { opacidad } else { alfa },
            translucida,
            oscuro: entre(oscuro as i32, 0, cambio.oscuro).clamp(0, 255) as u32 * alfa / 255,
            cambio,
            estado,
            aparte: !quieta || i.escala != 65536 || estado.is_some_and(|e| e.estela.is_some()),
        })
    }

    /// Lo que un elemento ensucia: su marco, su sombra y lo que se salga de él.
    fn alcance(&self, i: &Item, c: &Cara<'_>) -> Rect {
        let mut r = i.rect;
        if c.aparte {
            r = imagenes::alcance(escalado(r, i.escala), i.giro);
            if let Some(e) = c.estado {
                let holgura = e.malla.iter().fold(0, |a, m| a.max(m.0.abs()).max(m.1.abs())) / 16;
                r = r.encoger(-holgura - 1);
                r = e.estela.map_or(r, |antes| r.unir(&antes));
            }
        }
        if c.sombra {
            r = con_sombra(self.estilo, r);
        }
        recortado(r, i)
    }

    /// Lo que ese elemento deja escrito por entero sin depender de lo que
    /// hubiera debajo (vacío si no hay nada así). `borroso`: hay fondo
    /// desenfocado que copiar.
    fn tapa(&self, i: &Item, borroso: bool) -> Rect {
        let Some(c) = self.cara(i) else { return Rect::default() };
        if c.aparte || c.alfa < 255 {
            return Rect::default();
        }
        let r = i.rect;
        let radio = c.radio.min(r.ancho / 2).min(r.alto / 2).max(0);
        // Las filas de las esquinas quedan fuera: ahí se ve lo de detrás.
        let filas = |r: Rect, radio: i32| recortado(Rect::nuevo(r.x, r.y + radio, r.ancho, r.alto - 2 * radio), i);
        if c.difumina {
            // El desenfoque se copia sobre todo el marco antes que lo demás.
            return if borroso && c.alfa_difuso >= 255 { filas(r, radio) } else { Rect::default() };
        }
        // Lo que el programa no dibujó se rellena con el color de fondo.
        let lleno = !c.translucida && self.estilo.fondo() >> 24 == 255 && c.opacidad >= 255;
        let titulo = c.titulo == 0 || (!c.v.adorno.translucido && self.color_del_titulo(i) >> 24 == 255);
        if !lleno || !titulo {
            return Rect::default();
        }
        filas(r.encoger(c.borde), (radio - c.borde).max(0))
    }

    /// Lo que dejan ver de `r` los elementos desde `desde`.
    fn a_la_vista(&self, r: Rect, desde: usize, borroso: bool) -> Rect {
        self.items[desde..].iter().fold(r, |r, i| if r.vacio() { r } else { quitar(r, self.tapa(i, borroso)) })
    }

    /// Lo que se ve en la barra de título donde el adorno no llega.
    fn color_del_titulo(&self, i: &Item) -> u32 {
        if i.activa { self.estilo.realce() } else { self.estilo.fondo() }
    }

    /// Si entre el fondo y `r` hay alguna ventana (de las `n` primeras) o una capa de
    /// las que van debajo.
    fn hay_debajo(&self, n: usize, r: Rect) -> bool {
        // Sin contar sombras: la que caiga detrás se pierde en el desenfoque. Ni las de un
        // espacio que se cruza con el suyo al cambiar: no van a quedar juntas, y desenfocar
        // unas detrás de otras en cada cuadro se lleva el tiempo del cambio.
        let suyo = self.items.get(n).map(|i| i.espacio).filter(|e| !self.gestor.es_especial(*e));
        let cruza = |i: &Item| suyo.is_some_and(|e| e != i.espacio && !self.gestor.es_especial(i.espacio));
        self.items[..n].iter().any(|i| !cruza(i) && !i.rect.cruzar(&r).vacio())
            || self.capas(Nivel::Fondo, Nivel::Abajo).any(|p| !self.aqui(p.visto).cruzar(&r).vacio())
    }

    fn capas(&self, desde: Nivel, hasta: Nivel) -> impl Iterator<Item = &'a Puesta> + use<'a> {
        let vista = self.vista;
        self.capas.into_iter().flat_map(move |c| c.de(vista, desde..=hasta))
    }

    /// Un rectángulo del plano, desde la esquina de esta pantalla.
    fn aqui(&self, r: Rect) -> Rect {
        Rect::nuevo(r.x - self.esquina.0, r.y - self.esquina.1, r.ancho, r.alto)
    }

    fn difumina_capa(&self, p: &Puesta) -> bool {
        let escritura = self.estilo.efectos.desenfoque.escritura && p.capa.nombre == "candidatas";
        let quiere = p.regla.desenfoque.unwrap_or(p.capa.desenfoque || escritura);
        self.estilo.desenfoque && quiere && p.capa.contenido.translucido
    }

    /// Bloqueada, lo de detrás no se ve: solo si se pidió, y nunca antes de que la capa
    /// que lo cubre esté puesta entera y quieta.
    fn escondido(&self) -> bool {
        let todo = self.gestor.pantalla_de(self.vista);
        let cubre = |p: &Puesta| p.quieta() && p.visto.cruzar(&todo) == todo;
        self.bloqueada && !(self.estilo.efectos.bloqueo_deja_ver && self.capas(Nivel::Bloqueo, Nivel::Bloqueo).any(cubre))
    }
}

/// Un `recorte` vacío es no tener.
fn recortado(r: Rect, i: &Item) -> Rect {
    if i.recorte.vacio() { r } else { r.cruzar(&i.recorte) }
}

/// Lo difuminado bajo una ventana, una capa o una hija.
#[derive(Default)]
struct Trasero {
    id: u64,
    rect: Rect,
    /// Lo que las ventanas de encima dejan ver de él: lo demás no hace falta moverlo.
    visto: Rect,
    /// `rect` en la cuadrícula de lo reducido.
    zona: Rect,
    /// Lo de debajo reducido: si no cambia, tampoco lo que sale de ello.
    reducida: Vec<u32>,
    base: Difusa,
    /// `base` con su variante, reducida o, si no es suave, entera.
    vestida: Difusa,
    entera: Vec<u32>,
    /// Sale del fondo de pantalla y no de lo ya compuesto.
    del_fondo: bool,
    vale: bool,
    /// Falta volver a poner la variante.
    por_vestir: bool,
    usado: bool,
}

/// Las sombras y resplandores ya calculados, que cambian con el radio.
#[derive(Default)]
struct Guardado {
    /// Radio, alfa y su sombra.
    sombras: Vec<(i32, u8, Rc<Sombra>)>,
    resplandores: Vec<Rc<SombraLista>>,
}

/// Lo que se le hace a la pantalla entera cuando ya está compuesta.
#[derive(Clone, Copy)]
pub struct Remate<'a> {
    /// Cuánto se acerca (65536 = nada) y la esquina de lo que se ve, en 65536 partes
    /// de punto.
    pub factor: i32,
    pub esquina: (i64, i64),
    pub suave: bool,
    pub filtro: Option<Filtro>,
    pub programa: Option<&'a Programa>,
    pub ms: u64,
}

impl Remate<'_> {
    pub const NADA: Remate<'static> =
        Remate { factor: 65536, esquina: (0, 0), suave: true, filtro: None, programa: None, ms: 0 };

    pub fn nada(&self) -> bool {
        self.factor <= 65536 && self.filtro.is_none() && self.programa.is_none()
    }
}

pub struct Compositor {
    pub ancho: i32,
    pub alto: i32,
    lienzo: Vec<u32>,
    fondo: Vec<u32>,
    /// El fondo desenfocado (vacío si no se desenfoca).
    borroso: Difusa,
    /// Lo recién reducido, hasta saber si cambió.
    nueva: Difusa,
    cristalero: Cristalero,
    cristal: Cristal,
    guardado: Guardado,
    traseros: Vec<Trasero>,
    /// Donde se pintan las ventanas que luego se copian giradas o deformadas.
    apartes: Vec<Vec<u32>>,
    /// Donde se hace una variante sin reducir.
    vidrio: Vec<u32>,
    /// Lo que se muestra si a lo compuesto se le hace algo más (vacío si no).
    salida: Vec<u32>,
    rematado: (i32, (i64, i64), Option<Filtro>),
    suave: bool,
    /// Con ella el lienzo está en su memoria y los de aquí no se usan.
    grafica: Option<Grafica>,
    /// Por qué se dejó de usar, hasta que se cuente.
    pub sin_grafica: Option<String>,
    /// En qué se fue el último cuadro y los desenfoques que se rehicieron en él.
    pub reloj: Cronometro,
    pub desenfoques: u16,
}

fn pedir(n: usize) -> Option<Vec<u32>> {
    let mut v = Vec::new();
    v.try_reserve_exact(n).ok()?;
    v.resize(n, 0xff00_0000);
    Some(v)
}

/// Dos puntos opacos mezclados, `t` de 0 a 256.
fn medio(a: u32, b: u32, t: u32) -> u32 {
    let rb = ((a & 0x00ff_00ff) * (256 - t) + (b & 0x00ff_00ff) * t) >> 8 & 0x00ff_00ff;
    let g = ((a & 0x0000_ff00) * (256 - t) + (b & 0x0000_ff00) * t) >> 8 & 0x0000_ff00;
    0xff00_0000 | rb | g
}

impl Compositor {
    /// `None` si no hay memoria para una pantalla de ese tamaño.
    pub fn nuevo(ancho: i32, alto: i32, estilo: &Estilo) -> Option<Compositor> {
        let n = (ancho.max(1) as usize).checked_mul(alto.max(1) as usize)?;
        let mut c = Compositor {
            ancho: ancho.max(1),
            alto: alto.max(1),
            lienzo: pedir(n)?,
            fondo: pedir(n)?,
            borroso: Difusa::default(),
            nueva: Difusa::default(),
            cristalero: Cristalero::default(),
            cristal: Cristal::default(),
            guardado: Guardado::default(),
            traseros: Vec::new(),
            apartes: Vec::new(),
            vidrio: Vec::new(),
            salida: Vec::new(),
            rematado: (65536, (0, 0), None),
            suave: true,
            grafica: None,
            sin_grafica: None,
            reloj: Cronometro::default(),
            desenfoques: 0,
        };
        c.vestir(estilo);
        Some(c)
    }

    /// Lo que va a la pantalla.
    pub fn pixeles(&self) -> &[u32] {
        if self.salida.is_empty() { &self.lienzo } else { &self.salida }
    }

    pub fn pantalla(&self) -> Rect {
        Rect::nuevo(0, 0, self.ancho, self.alto)
    }

    /// Calcula lo que depende del estilo: fondo, su desenfoque y la sombra.
    pub fn vestir(&mut self, estilo: &Estilo) {
        let todo = self.pantalla();
        self.cristal = estilo.efectos.desenfoque.cristal;
        self.guardado = Guardado::default();
        self.traseros.clear();
        self.cambiar_fondo(estilo.desenfoque, |l| {
            if estilo.degradado {
                l.degradado(todo, estilo.fondo_1 | 0xff00_0000, estilo.fondo_2 | 0xff00_0000, Sentido::Vertical);
            } else {
                l.poner(todo, estilo.fondo_1 | 0xff00_0000);
            }
        });
    }

    /// `f` pinta el fondo de pantalla, que tiene que quedar opaco, y se llama a la vez
    /// para varias tiras. Quien llama ensucia la pantalla entera.
    pub fn cambiar_fondo(&mut self, desenfocar: bool, f: impl Fn(&mut Lienzo<'_>)) {
        let (ancho, alto, todo) = (self.ancho, self.alto, self.pantalla());
        // SEGURIDAD: los que pintan fondos solo leen imágenes y degradados ya hechos.
        let f = unsafe { Prestado::nuevo(f) };
        por_tiras(&mut self.fondo, ancho as usize * TIRA, |i, trozo| {
            (f.ver())(&mut Lienzo::tira(trozo, ancho, alto, (i * TIRA) as i32));
        });
        for t in self.traseros.iter_mut().filter(|t| t.del_fondo) {
            t.vale = false;
        }
        if let Some(g) = &mut self.grafica {
            g.fondo_viejo = true;
        }
        if desenfocar && self.cristalero.reducir(&self.fondo, ancho as usize, todo, &self.cristal, &mut self.borroso) {
            self.cristalero.desenfocar(&mut self.borroso, &self.cristal);
        } else {
            self.borroso = Difusa::default();
        }
    }

    /// Lo que se difumina con una variante, para ensuciarlo si se mueve sola: quién es
    /// y qué se ve de él.
    pub fn vivos(&self) -> impl Iterator<Item = (u64, Rect)> + '_ {
        self.traseros.iter().filter(|t| !t.visto.vacio()).map(|t| (t.id, t.visto))
    }

    /// Antes de cada cuadro: lo compone la gráfica de `taller`, si lo hay y ella puede
    /// con todo lo que lleva, o el procesador. Al pasar de una a otro se dibuja entero.
    pub fn elegir(&mut self, taller: Option<&Rc<RefCell<Taller>>>, r: &Remate<'_>, danos: &mut Danos) {
        // Los programas de pantalla de la persona los corre el procesador.
        let taller = taller.filter(|t| r.programa.is_none() && t.borrow().sano());
        let es_ella = match (&self.grafica, taller) {
            (Some(g), Some(t)) => Rc::ptr_eq(g.taller(), t),
            (None, None) => true,
            _ => false,
        };
        if es_ella {
            return;
        }
        self.grafica = None;
        if let Some(t) = taller {
            match Grafica::nueva(t, self.ancho, self.alto) {
                Ok(g) => self.grafica = Some(g),
                Err(e) => {
                    t.borrow_mut().rendirse(&e);
                    self.sin_grafica = Some(aviso(&e));
                }
            }
        }
        self.traseros.clear();
        self.salida = Vec::new();
        self.rematado = (65536, (0, 0), None);
        danos.todo();
    }

    /// Con lo que lo compone la gráfica, si es ella.
    pub fn taller(&self) -> Option<&Rc<RefCell<Taller>>> {
        self.grafica.as_ref().map(Grafica::taller)
    }

    fn caer(&mut self, causa: String) {
        if let Some(g) = self.grafica.take() {
            g.taller().borrow_mut().rendirse(&causa);
        }
        self.sin_grafica = Some(aviso(&causa));
        self.traseros.clear();
        self.rematado = (65536, (0, 0), None);
    }

    /// Lleva `zonas` a la superficie de una pantalla, por su camino si lo tiene. `false`:
    /// lo compuesto está en `pixeles`. Si falla, hay que componer todo otra vez.
    pub fn entregar(&mut self, s: &Superficie, paso: Option<&tono::Paso>, zonas: &[Rect]) -> Result<bool, String> {
        let Some(g) = &mut self.grafica else { return Ok(false) };
        let (factor, esquina, filtro) = self.rematado;
        match g.entregar(s, paso, &Final { factor, esquina, filtro, suave: self.suave }, zonas) {
            Ok(()) => Ok(true),
            Err(e) => {
                self.caer(e.clone());
                Err(e)
            }
        }
    }

    /// Antes de pintar: lo que se desenfoca sobre otras ventanas necesita que
    /// se rehaga entero si algo cambió en él.
    pub fn preparar(&mut self, escena: &Escena<'_>, danos: &mut Danos) {
        (self.reloj, self.desenfoques) = (Cronometro::empezar(), 0);
        // Lo que deja de desenfocarse se olvida: lo de abajo puede cambiar.
        self.traseros.iter_mut().for_each(|t| t.usado = false);
        if escena.estilo.desenfoque && !escena.escondido() {
            let variante = escena.estilo.efectos.desenfoque.variante;
            let con_variante = variante != Variante::Ninguna;
            // La gráfica hace la variante al pintarla: no hay que recomponer lo de debajo.
            let nitido = self.grafica.is_none() && !variante.suave() && (variante.viva() || variante.dura() != 0);
            // En el orden en que se pintan: lo de abajo decide antes que lo de encima.
            let mut debajo = Vec::new();
            for p in escena.capas(Nivel::Fondo, Nivel::Abajo) {
                let otras = escena.capas(Nivel::Fondo, Nivel::Abajo).take_while(|q| q.capa.id != p.capa.id);
                let solo = !otras.into_iter().any(|q| !q.visto.cruzar(&p.visto).vacio());
                if escena.difumina_capa(p) && (con_variante || !solo) {
                    self.preparar_uno(p.capa.id, escena.aqui(p.visto), solo || p.regla.del_fondo, nitido, &debajo, danos);
                    self.tapar(p.capa.id, escena, 0);
                }
                debajo.push(p.capa.id);
            }
            for (n, i) in escena.items.iter().enumerate() {
                let id = u64::from(i.id);
                if let Some(c) = escena.cara(i).filter(|c| c.difumina) {
                    let del_fondo = c.del_fondo || !escena.hay_debajo(n, i.rect);
                    if con_variante || !del_fondo {
                        self.preparar_uno(id, escalado(i.rect, i.escala), del_fondo, nitido, &debajo, danos);
                        self.tapar(id, escena, n + 1);
                    }
                }
                debajo.push(id);
            }
            for p in escena.capas(Nivel::Arriba, Nivel::Arriba) {
                // Sin ventanas debajo, como la barra casi siempre, vale el del fondo.
                let solo = !escena.hay_debajo(escena.items.len(), escena.aqui(p.visto));
                if escena.difumina_capa(p) && (con_variante || !solo) {
                    if solo {
                        self.preparar_uno(p.capa.id, escena.aqui(p.visto), true, nitido, &debajo, danos);
                    } else {
                        self.preparar_capa(escena, p, con_variante, nitido, &debajo, danos);
                    }
                }
                debajo.push(p.capa.id);
            }
            for (n, (r, c)) in escena.hijas.iter().enumerate() {
                if escena.estilo.efectos.desenfoque.hijas && c.translucido {
                    self.preparar_uno(DE_HIJAS + n as u64, *r, false, nitido, &debajo, danos);
                }
                debajo.push(DE_HIJAS + n as u64);
            }
            for p in escena.capas(Nivel::Encima, Nivel::Bloqueo) {
                if escena.difumina_capa(p) {
                    self.preparar_capa(escena, p, con_variante, nitido, &debajo, danos);
                }
                debajo.push(p.capa.id);
            }
        }
        self.traseros.retain(|t| t.usado);
        self.reloj.parte(parte::PREPARAR);
    }

    /// Aparta de lo que se ve de `id` lo que tapan los elementos desde `desde`.
    fn tapar(&mut self, id: u64, escena: &Escena<'_>, desde: usize) {
        let borroso = !self.borroso.vacia();
        if let Some(t) = self.traseros.iter_mut().find(|t| t.id == id) {
            t.visto = escena.a_la_vista(t.visto, desde, borroso);
        }
    }

    fn preparar_capa(&mut self, escena: &Escena<'_>, p: &Puesta, con_variante: bool, nitido: bool, debajo: &[u64], danos: &mut Danos) {
        if p.regla.del_fondo && !con_variante {
            return;
        }
        self.preparar_uno(p.capa.id, escena.aqui(p.visto), p.regla.del_fondo, nitido, debajo, danos);
    }

    fn preparar_uno(&mut self, id: u64, rect: Rect, del_fondo: bool, nitido: bool, debajo: &[u64], danos: &mut Danos) {
        let rect = rect.cruzar(&self.pantalla());
        if rect.vacio() {
            return;
        }
        let k = match self.traseros.iter().position(|t| t.id == id) {
            Some(k) => k,
            None => {
                self.traseros.push(Trasero { id, rect, del_fondo, ..Trasero::default() });
                self.traseros.len() - 1
            }
        };
        let zona = Difusa::cuadrada(rect, self.cristal.reduccion(), self.pantalla());
        let t = &mut self.traseros[k];
        t.usado = true;
        (t.rect, t.visto) = (rect, rect);
        if (t.zona, t.del_fondo) != (zona, del_fondo) {
            (t.zona, t.del_fondo, t.vale) = (zona, del_fondo, false);
            t.reducida.clear();
        }
        // Lo que cambió debajo se ve a través; lo suyo y lo de encima, no. `nitido`: su
        // variante, que se mueve, mira lo de debajo sin difuminar y hay que componerlo.
        if !t.vale || (!del_fondo && danos.toca(zona, |x| debajo.contains(&x) || (nitido && x == id))) {
            t.vale = false;
            danos.agregar_de(id, zona);
        }
    }

    pub fn pintar(&mut self, escena: &Escena<'_>, danos: &mut Danos) {
        if danos.vacio() {
            return;
        }
        if let Some(mut g) = self.grafica.take() {
            match g.pintar(self, escena, danos.zonas()) {
                Ok(()) => {
                    self.grafica = Some(g);
                    return;
                }
                Err(e) => {
                    self.grafica = Some(g);
                    self.caer(e);
                    danos.todo();
                    self.preparar(escena, danos);
                }
            }
        }
        let zonas = danos.zonas();
        let toca = |r: Rect| zonas.iter().any(|z| !z.cruzar(&r).vacio());
        self.vestir_vivos(escena, zonas);
        self.reloj.parte(parte::DESENFOCAR);
        let mut pasos = self.pasos(escena, &toca, false);
        self.reloj.parte(parte::PREPARAR);

        // Un desenfoque por rehacer necesita ver compuesto lo que tiene debajo: hasta él
        // se pinta de una vez, y así con el siguiente.
        let pendientes: Vec<Rect> = self.traseros.iter().filter(|t| !t.vale).map(|t| t.zona).collect();
        let (mut desde, mut hojas) = (0, 0);
        while desde < pasos.len() {
            let mut hasta = desde;
            while hasta < pasos.len() && (hasta == desde || self.por_hacer(&pasos[hasta]).is_none()) {
                hasta += 1;
            }
            if let Some(k) = self.por_hacer(&pasos[desde]) {
                self.rehacer(k, escena);
                self.reloj.parte(parte::DESENFOCAR);
            }
            hojas = self.pintar_apartes(escena, &mut pasos[desde..hasta], hojas);
            self.reloj.parte(parte::APARTES);
            self.pintar_pasos(escena, zonas, &pendientes, &pasos, desde..hasta);
            self.reloj.parte(parte::PINTAR);
            desde = hasta;
        }
        self.apartes.truncate(hojas);
    }

    /// El desenfoque sin hacer que ese paso necesita.
    fn por_hacer(&self, p: &Paso<'_>) -> Option<usize> {
        let detras = match p {
            Paso::Ventana(v) => v.detras,
            Paso::Capa(_, d) | Paso::Hija(_, _, d) => *d,
            _ => Tras::Nada,
        };
        match detras {
            Tras::Propio(k) if !self.traseros[k].vale => Some(k),
            _ => None,
        }
    }

    /// Lo que sale del fondo se corta de él, y las variantes que se mueven avanzan.
    fn vestir_vivos(&mut self, escena: &Escena<'_>, zonas: &[Rect]) {
        let variante = escena.estilo.efectos.desenfoque.variante;
        let vivos = variante.viva() || variante.dura() != 0;
        for k in 0..self.traseros.len() {
            let t = &mut self.traseros[k];
            if t.del_fondo && !t.vale {
                t.vale = true;
                t.por_vestir = true;
                if self.borroso.vacia() {
                    t.base = Difusa::default();
                } else {
                    t.base.recorte_de(&self.borroso, t.zona);
                }
            }
            let entero = !t.visto.vacio() && zonas.iter().any(|z| z.cruzar(&t.visto) == t.visto);
            if t.vale && vivos && (t.del_fondo || variante.suave()) && entero {
                t.por_vestir = true;
            }
            if t.vale && core::mem::take(&mut t.por_vestir) {
                self.vestir_trasero(k, escena, false);
            }
        }
    }

    /// Desenfoca lo que ya se dibujó bajo ese.
    fn rehacer(&mut self, k: usize, escena: &Escena<'_>) {
        let t = &mut self.traseros[k];
        t.vale = true;
        if !self.cristalero.reducir(&self.lienzo, self.ancho as usize, t.zona, &self.cristal, &mut self.nueva) {
            (t.base, t.vestida, t.entera) = (Difusa::default(), Difusa::default(), Vec::new());
            return;
        }
        if t.base.vacia() || t.reducida != self.nueva.pixeles {
            t.reducida.clone_from(&self.nueva.pixeles);
            core::mem::swap(&mut t.base, &mut self.nueva);
            self.cristalero.desenfocar(&mut t.base, &self.cristal);
            self.desenfoques += 1;
        } else if escena.estilo.efectos.desenfoque.variante == Variante::Ninguna {
            // Debajo no cambió nada que se note: vale lo de antes.
            return;
        }
        self.vestir_trasero(k, escena, true);
    }

    /// Le pone su variante a lo difuminado. `compuesto`: lo de debajo está recién
    /// pintado y se puede ver sin difuminar.
    fn vestir_trasero(&mut self, k: usize, escena: &Escena<'_>, compuesto: bool) {
        let variante = escena.estilo.efectos.desenfoque.variante;
        let t = &mut self.traseros[k];
        if variante == Variante::Ninguna || t.base.vacia() {
            t.vestida.clone_from(&t.base);
            t.entera = Vec::new();
            return;
        }
        let zona = t.zona;
        let (x, y) = (escena.esquina.0 + zona.x, escena.esquina.1 + zona.y);
        let toques: Vec<Toque> = escena.toques.iter().map(|t| Toque { x: t.x - x, y: t.y - y, hace: t.hace }).collect();
        let (ancho, alto) = (zona.ancho as usize, zona.alto as usize);
        if variante.suave() {
            t.vestida.clone_from(&t.base);
            let (cw, ch) = (t.base.ancho as u32, t.base.alto as u32);
            if let Some(difusa) = Imagen::nueva(&t.base.pixeles, cw, ch, cw as usize) {
                variante.aplicar(&difusa, &difusa, t.base.reduccion, &mut t.vestida.pixeles, escena.ms, &toques);
            }
            t.entera = Vec::new();
            return;
        }
        t.vestida = Difusa::default();
        self.vidrio.resize(ancho * alto, 0);
        let base = &t.base;
        por_tiras(&mut self.vidrio, ancho * TIRA, |i, filas| {
            for (n, fila) in filas.chunks_exact_mut(ancho).enumerate() {
                base.renglon(fila, zona.x, zona.y + (i * TIRA + n) as i32);
            }
        });
        let paso = self.ancho as usize;
        let origen = if t.del_fondo { &self.fondo } else { &self.lienzo };
        t.entera.resize(ancho * alto, 0);
        let Some(difusa) = Imagen::nueva(&self.vidrio, ancho as u32, alto as u32, ancho) else { return };
        // Lo de debajo sin difuminar solo está a la mano recién compuesto.
        let nitida = origen
            .get(zona.y as usize * paso + zona.x as usize..)
            .filter(|_| compuesto || t.del_fondo)
            .and_then(|o| Imagen::nueva(o, ancho as u32, alto as u32, paso))
            .unwrap_or(difusa);
        variante.aplicar(&difusa, &nitida, 1, &mut t.entera, escena.ms, &toques);
    }

    /// Todo lo que hay que pintar donde algo cambió, de atrás hacia delante.
    /// `con_grafica`: el color de la sombra se le pone al pintarla, sea cual sea.
    fn pasos<'e>(&mut self, escena: &Escena<'e>, toca: &impl Fn(Rect) -> bool, con_grafica: bool) -> Vec<Paso<'e>> {
        let mut pasos = Vec::new();
        let ef = &escena.estilo.efectos;
        // Bloqueada: nada de lo que hay detrás llega a la pantalla.
        if escena.escondido() {
            pasos.push(Paso::Negro);
            self.pasos_de_capas(&mut pasos, escena, toca, Nivel::Bloqueo, Nivel::Bloqueo);
            return pasos;
        }
        pasos.push(Paso::Fondo);
        self.pasos_de_capas(&mut pasos, escena, toca, Nivel::Fondo, Nivel::Abajo);
        let pantalla = self.pantalla();
        let mut especial = false;
        for (n, &item) in escena.items.iter().enumerate() {
            // Lo que queda bajo un espacio especial se oscurece una vez, antes de él.
            if !especial && escena.gestor.es_especial(item.espacio) {
                especial = true;
                pasos.push(Paso::Oscuro(pantalla, ef.oscurecer_color, ef.oscurecer_especial * item.alfa.min(255) / 255));
            }
            let Some(c) = escena.cara(&item) else { continue };
            if c.v.aspecto.oscurecer_alrededor == Some(true) {
                pasos.push(Paso::Oscuro(recortado(pantalla, &item), ef.oscurecer_color, ef.oscurecer_detras * c.alfa / 255));
            } else if item.activa && c.v.dialogo {
                pasos.push(Paso::Oscuro(recortado(pantalla, &item), ef.oscurecer_color, ef.oscurecer_dialogos * c.alfa / 255));
            }
            let alcance = escena.alcance(&item, &c);
            if !toca(alcance) {
                continue;
            }
            let r = escalado(item.rect, item.escala);
            let radio = if item.escala == 65536 { c.radio } else { ((i64::from(c.radio) * i64::from(item.escala)) >> 16) as i32 };
            let sombra = c.sombra.then(|| {
                let s = &ef.sombra;
                let alfa = if !con_grafica && negra(s).is_some() { (s.pintas.activa.colores().0 >> 24) as u8 } else { 255 };
                self.guardado.sombra(s, radio, alfa)
            });
            let brilla = c.v.aspecto.resplandor.unwrap_or(escena.gestor.con_adornos(c.v));
            let luz = ef.resplandor.as_ref().filter(|_| brilla).map(|como| {
                self.guardado.resplandor(como, &c, item.rect.encoger(c.borde))
            });
            let detras = if c.difumina { self.tras(u64::from(item.id)) } else { Tras::Nada };
            pasos.push(Paso::Ventana(Box::new(Vestida { n, item, c, alcance, r, radio, sombra, luz, detras, aparte: 0 })));
        }
        self.pasos_de_capas(&mut pasos, escena, toca, Nivel::Arriba, Nivel::Arriba);
        for (n, &(r, c)) in escena.hijas.iter().enumerate() {
            if !toca(r) || (c.ancho, c.alto) != (r.ancho, r.alto) {
                continue;
            }
            let difumina = c.translucido && escena.estilo.desenfoque && ef.desenfoque.hijas;
            pasos.push(Paso::Hija(r, c, if difumina { self.tras(DE_HIJAS + n as u64) } else { Tras::Nada }));
        }
        self.pasos_de_capas(&mut pasos, escena, toca, Nivel::Encima, Nivel::Encima);
        self.pasos_de_capas(&mut pasos, escena, toca, Nivel::Bloqueo, Nivel::Bloqueo);
        if let Some((x, y, imagen)) = escena.puntero.filter(|_| !escena.bloqueada) {
            pasos.push(Paso::Puntero(x, y, imagen));
        }
        pasos
    }

    fn pasos_de_capas<'e>(&self, pasos: &mut Vec<Paso<'e>>, escena: &Escena<'e>, toca: &impl Fn(Rect) -> bool, desde: Nivel, hasta: Nivel) {
        for p in escena.capas(desde, hasta) {
            if p.oscurece() != 0 {
                pasos.push(Paso::Oscuro(self.pantalla(), escena.estilo.efectos.oscurecer_color, p.oscurece()));
            }
            if toca(escena.aqui(p.visto)) {
                pasos.push(Paso::Capa(p, if escena.difumina_capa(p) { self.tras(p.capa.id) } else { Tras::Nada }));
            }
        }
    }

    /// De dónde sale lo difuminado de `id`: lo suyo o, si no lo tiene, el fondo.
    fn tras(&self, id: u64) -> Tras {
        match self.traseros.iter().position(|t| t.id == id) {
            Some(k) => Tras::Propio(k),
            None if self.borroso.vacia() => Tras::Nada,
            None => Tras::Fondo,
        }
    }

    /// Las ventanas que se copian giradas, deformadas o con estela se pintan una vez.
    /// `van`: las hojas ya usadas en este cuadro; da las que van después.
    fn pintar_apartes(&mut self, escena: &Escena<'_>, pasos: &mut [Paso<'_>], mut van: usize) -> usize {
        for p in pasos.iter_mut() {
            let Paso::Ventana(v) = p else { continue };
            if !v.c.aparte {
                continue;
            }
            if van == self.apartes.len() {
                self.apartes.push(Vec::new());
            }
            v.aparte = van;
            let (ancho, alto) = v.medida();
            let hoja = &mut self.apartes[van];
            van += 1;
            hoja.resize(ancho as usize * alto as usize, 0);
            let detras = if v.c.en_hoja { detras_de(&self.borroso, &self.traseros, v.detras) } else { None };
            // SEGURIDAD: pintar una ventana solo lee.
            let obra = unsafe { Prestado::nuevo((escena, &**v, detras)) };
            por_tiras(hoja, (ancho as usize * TIRA).max(1), |i, trozo| {
                let (escena, v, detras) = obra.ver();
                trozo.fill(0);
                let mut l = Lienzo::tira(trozo, ancho, alto, (i * TIRA) as i32);
                if let Some(d) = detras {
                    poner_en_hoja(&mut l, d, v);
                }
                pintar_cuerpo(&mut l, escena, &v.item, &v.c, Rect::nuevo(0, 0, ancho, alto), v.luz.as_deref(), true);
            });
        }
        van
    }

    fn pintar_pasos(&mut self, escena: &Escena<'_>, zonas: &[Rect], pendientes: &[Rect], pasos: &[Paso<'_>], cuales: Range<usize>) {
        let (ancho, alto) = (self.ancho, self.alto);
        let area: i64 = zonas.iter().map(|z| i64::from(z.ancho) * i64::from(z.alto)).sum();
        let obra = Obra {
            fondo: &self.fondo,
            borroso: &self.borroso,
            traseros: &self.traseros,
            apartes: &self.apartes,
            escena,
            pasos,
            pendientes,
        };
        // SEGURIDAD: al pintar solo se lee lo que hay en la obra; cada tira escribe la suya.
        let obra = unsafe { Prestado::nuevo(obra) };
        let tira = |i: usize, trozo: &mut [u32]| {
            let y = (i * TIRA) as i32;
            let suya = Rect::nuevo(0, y, ancho, TIRA as i32);
            for z in zonas.iter().map(|z| z.cruzar(&suya)).filter(|z| !z.vacio()) {
                let mut l = Lienzo::tira(trozo, ancho, alto, y);
                l.recortar(z);
                obra.ver().zona(&mut l, cuales.clone());
            }
        };
        let largo = ancho as usize * TIRA;
        if area < POCO {
            // Despertar a los demás hilos costaría más.
            self.lienzo.chunks_mut(largo).enumerate().for_each(|(i, t)| tira(i, t));
        } else {
            por_tiras(&mut self.lienzo, largo, tira);
        }
    }

    /// El fondo de pantalla tal como está ahora.
    pub fn fondo(&self) -> &[u32] {
        &self.fondo
    }

    /// Si hay que rematar aunque nada de lo compuesto cambie.
    pub fn falta_rematar(&self, r: &Remate<'_>) -> bool {
        if self.grafica.is_some() && r.programa.is_none() {
            return self.rematado != (r.factor.max(65536), r.esquina, r.filtro);
        }
        if r.nada() {
            return !self.salida.is_empty();
        }
        self.salida.len() != self.lienzo.len()
            || self.rematado != (r.factor.max(65536), r.esquina, r.filtro)
            || r.programa.is_some_and(|p| p.con_tiempo)
    }

    /// Lo que se le hace a la pantalla entera: acercarla, filtrar sus colores y pasarle
    /// un programa. Va después de `pintar`; deja en `danos` lo que cambió de lo que se
    /// muestra. Sin nada que hacer no cuesta nada.
    pub fn rematar(&mut self, r: &Remate<'_>, danos: &mut Danos) {
        self.rematar_en(r, danos);
        self.reloj.parte(parte::REMATAR);
    }

    fn rematar_en(&mut self, r: &Remate<'_>, danos: &mut Danos) {
        if self.grafica.is_some() {
            // Se hace al entregarlo; aquí solo cambia qué hay que entregar.
            let hecho = (r.factor.max(65536), r.esquina, r.filtro);
            self.suave = r.suave;
            if self.rematado != hecho {
                self.rematado = hecho;
                danos.todo();
            } else if hecho.0 != 65536 {
                acercar(danos, hecho.0, r.esquina);
            }
            return;
        }
        if r.nada() {
            if !self.salida.is_empty() {
                self.salida = Vec::new();
                self.rematado = (65536, (0, 0), None);
                danos.todo();
            }
            return;
        }
        if self.salida.len() != self.lienzo.len() {
            match pedir(self.lienzo.len()) {
                Some(s) => self.salida = s,
                None => return,
            }
            danos.todo();
        }
        let factor = r.factor.max(65536);
        let hecho = (factor, r.esquina, r.filtro);
        if self.rematado != hecho || r.programa.is_some_and(|p| p.con_tiempo || p.vecinos) {
            self.rematado = hecho;
            danos.todo();
        } else if factor != 65536 {
            acercar(danos, factor, r.esquina);
        }
        let (ancho, alto) = (self.ancho as usize, self.alto as usize);
        let paso = (1i64 << 32) / i64::from(factor);
        let Compositor { lienzo, salida, .. } = self;
        let lienzo: &[u32] = lienzo;
        let cuadro = sombreador::Cuadro { pixeles: lienzo, ancho: ancho as i32, alto: alto as i32 };
        let zonas = danos.zonas();
        // SEGURIDAD: el programa ya compilado y el cuadro solo se leen.
        let obra = unsafe { Prestado::nuevo((r, cuadro)) };
        por_tiras(salida, ancho * TIRA, |tira, trozo| {
            let (r, cuadro) = obra.ver();
            let mut taller = None;
            let desde = tira * TIRA;
            for z in zonas {
                let (x0, x1) = (z.x.max(0) as usize, (z.derecha().max(0) as usize).min(ancho));
                let filas = trozo.len() / ancho;
                for y in (z.y.max(0) as usize).max(desde)..(z.abajo().max(0) as usize).min(desde + filas) {
                    if x1 <= x0 {
                        break;
                    }
                    let i = (y - desde) * ancho;
                    let fila = &mut trozo[i + x0..i + x1];
                    if factor == 65536 {
                        fila.copy_from_slice(&lienzo[y * ancho + x0..y * ancho + x1]);
                    } else {
                        let centro = if r.suave { 32768 } else { 0 };
                        let en = |i: usize, de: i64, tope: usize| {
                            let v = (de + i as i64 * paso + paso / 2 - centro).max(0);
                            (((v >> 16) as usize).min(tope - 1), (v >> 8 & 0xff) as u32)
                        };
                        let (fy, ty) = en(y, r.esquina.1, alto);
                        let arriba = &lienzo[fy * ancho..(fy + 1) * ancho];
                        let otro = (fy + 1).min(alto - 1);
                        let abajo = &lienzo[otro * ancho..(otro + 1) * ancho];
                        for (i, p) in fila.iter_mut().enumerate() {
                            let (fx, tx) = en(x0 + i, r.esquina.0, ancho);
                            *p = if r.suave {
                                let junto = (fx + 1).min(ancho - 1);
                                medio(medio(arriba[fx], arriba[junto], tx), medio(abajo[fx], abajo[junto], tx), ty)
                            } else {
                                arriba[fx]
                            };
                        }
                    }
                    if let Some(f) = &r.filtro {
                        fila.iter_mut().for_each(|p| *p = f.color(*p));
                    }
                    if let Some(p) = r.programa {
                        p.renglon(taller.get_or_insert_with(sombreador::Taller::default), cuadro, fila, x0 as i32, y as i32, r.ms);
                    }
                }
            }
        });
    }
}

/// Pasa los daños de lo compuesto a donde se ven con la pantalla acercada.
fn acercar(danos: &mut Danos, factor: i32, esquina: (i64, i64)) {
    let zonas = danos.zonas().to_vec();
    danos.limpiar();
    let situar = |v: i32, de: i64| (((i64::from(v) << 16) - de) * i64::from(factor) >> 32) as i32;
    for z in zonas {
        let (x, y) = (situar(z.x - 1, esquina.0) - 1, situar(z.y - 1, esquina.1) - 1);
        let (fx, fy) = (situar(z.derecha() + 1, esquina.0) + 2, situar(z.abajo() + 1, esquina.1) + 2);
        danos.agregar(Rect::nuevo(x, y, fx - x, fy - y));
    }
}

/// Lo que una ventana pintada en una hoja deja opaco: su contenido sin las orillas, o
/// nada si algo se ve a través. `con_detras`: hay algo difuminado que poner en ella.
fn lleno_de(escena: &Escena<'_>, v: &Vestida<'_>, con_detras: bool) -> Rect {
    let (c, r) = (&v.c, v.r);
    // Con lo difuminado en la hoja no hay nada a través de ella.
    let cerrada = c.en_hoja && c.alfa_difuso >= 255 && con_detras;
    let opaca = c.opacidad >= 255 && !c.translucida && escena.estilo.fondo() >> 24 == 255;
    if v.item.giro & 0xffff != 0 || !(cerrada || opaca) {
        return Rect::default();
    }
    let corrido = c.estado.map_or(0, |e| e.malla.iter().fold(0, |a, m| a.max(m.0.abs()).max(m.1.abs()))) / 16;
    let orilla = c.borde + c.radio + corrido + 8;
    let dentro = r.encoger(orilla);
    if dentro.vacio() { dentro } else { Rect::nuevo(dentro.x, dentro.y + c.titulo, dentro.ancho, dentro.alto - c.titulo) }
}

/// De dónde sale lo difuminado que va detrás de algo.
#[derive(Clone, Copy)]
enum Tras {
    Nada,
    /// El fondo de pantalla difuminado.
    Fondo,
    /// El de esa posición entre los suyos.
    Propio(usize),
}

/// Una ventana con lo que hace falta para pintarla ya buscado.
struct Vestida<'a> {
    /// Su lugar entre las de la escena.
    n: usize,
    item: Item,
    c: Cara<'a>,
    alcance: Rect,
    /// Donde se ve, con su escala, y el radio que le toca así.
    r: Rect,
    radio: i32,
    sombra: Option<Rc<Sombra>>,
    luz: Option<Rc<SombraLista>>,
    detras: Tras,
    /// En qué hoja está, si se pinta aparte.
    aparte: usize,
}

impl Vestida<'_> {
    /// Lo que mide su hoja.
    fn medida(&self) -> (i32, i32) {
        (self.item.rect.ancho.clamp(0, 16_384), self.item.rect.alto.clamp(0, 16_384))
    }
}

/// Algo que se pinta, en su orden.
enum Paso<'a> {
    Negro,
    Fondo,
    Capa(&'a Puesta, Tras),
    /// Un color con ese alfa sobre todo lo de ahí.
    Oscuro(Rect, u32, u32),
    Ventana(Box<Vestida<'a>>),
    Hija(Rect, &'a Contenido, Tras),
    Puntero(i32, i32, &'a [u32]),
}

/// Lo que varios hilos leen mientras pintan un cuadro.
struct Obra<'o, 'e> {
    fondo: &'o [u32],
    borroso: &'o Difusa,
    traseros: &'o [Trasero],
    apartes: &'o [Vec<u32>],
    escena: &'o Escena<'e>,
    pasos: &'o [Paso<'e>],
    /// Desenfoques que se rehacen en este cuadro.
    pendientes: &'o [Rect],
}

/// De dónde salen los píxeles de una forma.
#[derive(Clone, Copy)]
enum Fuente<'a> {
    Color(u32),
    /// Una imagen puesta en `(x, y)` de la pantalla.
    Imagen { pixeles: &'a [u32], paso: usize, x: i32, y: i32, opaca: bool },
    Difuso(Detras<'a>),
    /// Una imagen sin mirar su alfa.
    SinAlfa { pixeles: &'a [u32], paso: usize, x: i32, y: i32 },
}

impl Fuente<'_> {
    /// Pone sobre `destino`, que empieza en `(x, y)`, con `alfa`. `suelta`: lo de
    /// debajo puede ser transparente y su alfa cuenta.
    fn renglon(&self, destino: &mut [u32], x: i32, y: i32, alfa: u32, suelta: bool) {
        match *self {
            Fuente::Color(c) => {
                if alfa >= 255 && c >> 24 == 255 {
                    destino.fill(c);
                } else if suelta {
                    destino.iter_mut().for_each(|d| *d = mezclar(*d, c, alfa));
                } else {
                    tenir_renglon(destino, c, alfa);
                }
            }
            Fuente::Imagen { pixeles, paso, x: ix, y: iy, opaca } => {
                let i = (y - iy) as usize * paso + (x - ix) as usize;
                let origen = &pixeles[i..i + destino.len()];
                if alfa >= 255 && opaca {
                    destino.copy_from_slice(origen);
                } else if suelta {
                    destino.iter_mut().zip(origen).for_each(|(d, o)| *d = mezclar(*d, *o, alfa));
                } else {
                    mezclar_renglon(destino, origen, alfa);
                }
            }
            Fuente::Difuso(d) => d.poner(destino, x, y, alfa),
            Fuente::SinAlfa { pixeles, paso, x: ix, y: iy } => {
                let i = (y - iy) as usize * paso + (x - ix) as usize;
                for (d, o) in destino.iter_mut().zip(&pixeles[i..]) {
                    *d = mezclar(*d, o | 0xff00_0000, alfa);
                }
            }
        }
    }
}

/// Pinta la parte `zona` de una forma. `zona` tiene que caber en la imagen de la
/// fuente, si la hay.
fn pintar_forma(l: &mut Lienzo<'_>, zona: Rect, forma: &Forma, fuente: Fuente<'_>, alfa: u32, suelta: bool) {
    let r = forma.r;
    let dentro = zona.cruzar(&r).cruzar(&l.recorte());
    if dentro.vacio() || alfa == 0 {
        return;
    }
    for y in dentro.y..dentro.abajo() {
        let (izquierda, derecha) = forma.en_renglon(y);
        let Some((x0, p)) = l.renglon(y, dentro.x, dentro.ancho) else { continue };
        // En las esquinas se cubre píxel a píxel; en medio, de una vez.
        let largo = p.len() as i32;
        let a = (r.x + izquierda - x0).clamp(0, largo);
        let b = (r.derecha() - derecha - x0).clamp(a, largo);
        for i in (0..a).chain(b..largo) {
            let c = forma.cobertura(x0 + i, y) * alfa / 255;
            if c != 0 {
                fuente.renglon(&mut p[i as usize..=i as usize], x0 + i, y, c, suelta);
            }
        }
        if b > a {
            fuente.renglon(&mut p[a as usize..b as usize], x0 + a, y, alfa, suelta);
        }
    }
}

/// Una imagen en `area`, recortada por `forma`: a su tamaño, o estirada si se pide.
/// Lo que no llega a cubrir se llena con `relleno`.
#[derive(Clone, Copy)]
struct Poner<'a> {
    c: &'a Contenido,
    sin_alfa: bool,
    estirar: bool,
    relleno: u32,
}

fn pintar_contenido(l: &mut Lienzo<'_>, p: Poner<'_>, area: Rect, forma: &Forma, alfa: u32, suelta: bool) {
    let c = p.c;
    let vacio = c.ancho <= 0 || c.alto <= 0 || c.pixeles.len() < c.ancho as usize * c.alto as usize;
    if !vacio && p.estirar && (c.ancho, c.alto) != (area.ancho, area.alto) {
        // Vecino más próximo: solo mientras se abre o se cierra.
        let visto = area.cruzar(&forma.r).cruzar(&l.recorte());
        let paso_x = (i64::from(c.ancho) << 16) / i64::from(area.ancho.max(1));
        for y in visto.y..visto.abajo() {
            let sy = (i64::from(y - area.y) * i64::from(c.alto) / i64::from(area.alto.max(1))) as usize;
            let Some(origen) = c.pixeles.get(sy * c.ancho as usize..(sy + 1) * c.ancho as usize) else { continue };
            let (izquierda, derecha) = forma.en_renglon(y);
            let (desde, hasta) = (forma.r.x + izquierda, forma.r.derecha() - derecha);
            let Some((x0, fila)) = l.renglon(y, visto.x, visto.ancho) else { continue };
            let mut sx = i64::from(x0 - area.x) * paso_x;
            for (i, d) in fila.iter_mut().enumerate() {
                let x = x0 + i as i32;
                let mut s = origen[((sx >> 16) as usize).min(origen.len() - 1)];
                if p.sin_alfa {
                    s |= 0xff00_0000;
                }
                let a = if x >= desde && x < hasta { alfa } else { forma.cobertura(x, y) * alfa / 255 };
                *d = if suelta { mezclar(*d, s, a) } else { mezclar_opaco(*d, s, a) };
                sx += paso_x;
            }
        }
        return;
    }
    let (ancho, alto) = if vacio { (0, 0) } else { (c.ancho.min(area.ancho), c.alto.min(area.alto)) };
    let (pixeles, paso) = (c.pixeles.as_slice(), c.ancho.max(1) as usize);
    let fuente = if p.sin_alfa && c.translucido {
        Fuente::SinAlfa { pixeles, paso, x: area.x, y: area.y }
    } else {
        Fuente::Imagen { pixeles, paso, x: area.x, y: area.y, opaca: !c.translucido }
    };
    pintar_forma(l, Rect::nuevo(area.x, area.y, ancho, alto), forma, fuente, alfa, suelta);
    // Lo que el programa todavía no dibujó a este tamaño.
    let color = Fuente::Color(p.relleno);
    pintar_forma(l, Rect::nuevo(area.x + ancho, area.y, area.ancho - ancho, alto), forma, color, alfa, suelta);
    pintar_forma(l, Rect::nuevo(area.x, area.y + alto, area.ancho, area.alto - alto), forma, color, alfa, suelta);
}

/// Con qué se pinta el borde: lo propio de la ventana o lo general. Una imagen no vale.
fn tinta_de<'t>(suya: Option<&'t Pintura>, general: &'t Pinta, caja: Rect, giro: i32) -> Tinta<'t> {
    match suya.map(|p| &p.de) {
        Some(DePintura::Nada) => Tinta::Color(0),
        Some(DePintura::Color(c)) => Tinta::Color(*c),
        Some(DePintura::Degradado(d)) => Tinta::Degradado { degradado: d, caja, giro },
        _ => general.tinta(caja, giro),
    }
}

/// `p` pinta con la mezcla de las dos tintas (65536 = solo `activa`).
fn entre_tintas(inactiva: &Tinta<'_>, activa: &Tinta<'_>, t: i32, p: impl FnOnce(&Tinta<'_>)) {
    match t.clamp(0, 65536) >> 8 {
        0 => p(inactiva),
        256 => p(activa),
        t => p(&Tinta::Mezcla { de: inactiva, a: activa, t: t as u32 }),
    }
}

fn pintar_borde(l: &mut Lienzo<'_>, escena: &Escena<'_>, c: &Cara<'_>, forma: &Forma, suelta: bool) {
    let (ef, a, r) = (&escena.estilo.efectos, &c.v.aspecto, forma.r);
    if c.borde <= 0 || c.alfa == 0 {
        return;
    }
    let general = ef.borde_sin_grupo.as_ref().filter(|_| a.grupo_prohibido == Some(true)).unwrap_or(&ef.borde);
    // Dos colores en diagonal o uno solo: el camino de siempre.
    let llana = |p: &Pinta| match p {
        Pinta::Color(_) | Pinta::Doble(..) => Some(p.colores()),
        Pinta::Degradado(..) => None,
    };
    if !suelta
        && ef.trazo == Trazo::Solido
        && c.potencia == CIRCULO
        && c.cambio.giros[0] == 0
        && a.borde_activo.is_none()
        && a.borde_inactivo.is_none()
        && let (Some(quieto), Some(vivo)) = (llana(&general.inactiva), llana(&general.activa))
    {
        let t = (c.cambio.borde.clamp(0, 65536) >> 8) as u32;
        let color = |i: u32, a: u32| {
            let v = match t {
                0 => i,
                256 => a,
                t => color_entre(i, a, t),
            };
            v & 0x00ff_ffff | ((v >> 24) * c.alfa / 255) << 24
        };
        let radio = c.radio.min(r.ancho / 2).min(r.alto / 2).max(0);
        l.marco_degradado(r, radio, c.borde, color(quieto.0, vivo.0), color(quieto.1, vivo.1));
        return;
    }
    let inactiva = tinta_de(a.borde_inactivo.as_ref(), &general.inactiva, r, c.cambio.giros[0]);
    let activa = tinta_de(a.borde_activo.as_ref(), &general.activa, r, c.cambio.giros[0]);
    entre_tintas(&inactiva, &activa, c.cambio.borde, |t| forma.marco(l, [c.borde; 4], ef.trazo, t, c.alfa));
}

/// La ventana en `r`, sin su sombra ni lo que se ve detrás.
fn pintar_cuerpo(l: &mut Lienzo<'_>, escena: &Escena<'_>, item: &Item, c: &Cara<'_>, r: Rect, luz: Option<&SombraLista>, suelta: bool) {
    let (estilo, ef, v) = (escena.estilo, &escena.estilo.efectos, c.v);
    let forma = Forma::nueva(r, [c.radio; 4], c.potencia);
    let interior = forma.interior([c.borde; 4]);
    let dentro = interior.r;
    pintando(pintado::VENTANAS, || {
        if c.titulo > 0 {
            let barra = Rect::nuevo(dentro.x, dentro.y, dentro.ancho, c.titulo.min(dentro.alto));
            let alfa = if v.aspecto.opaca == Some(true) { c.alfa } else { c.opacidad };
            let puesto = Poner { c: &v.adorno, sin_alfa: false, estirar: item.estirar, relleno: escena.color_del_titulo(item) };
            pintar_contenido(l, puesto, barra, &interior, alfa, suelta);
        }
        let sin_alfa = v.aspecto.transparencia == Some(false);
        let puesto = Poner { c: &v.contenido, sin_alfa, estirar: item.estirar, relleno: estilo.fondo() };
        pintar_contenido(l, puesto, escena.gestor.cliente(v, r), &interior, c.opacidad, suelta);
    });
    if c.oscuro != 0 {
        pintando(pintado::OSCURECER, || interior.llenar(l, &Tinta::Color(ef.oscurecer_color | 0xff00_0000), c.oscuro));
    }
    if let (Some(luz), Some(como)) = (luz, &ef.resplandor) {
        let giro = c.cambio.giros[2];
        let (inactiva, activa) = (como.pintas.inactiva.tinta(dentro, giro), como.pintas.activa.tinta(dentro, giro));
        pintando(pintado::RESPLANDOR, || {
            entre_tintas(&inactiva, &activa, c.cambio.resplandor, |t| luz.pintar_con(l, dentro, t, c.alfa));
        });
    }
    pintando(pintado::BORDES, || pintar_borde(l, escena, c, &forma, suelta));
}

/// Un color con ese alfa sobre todo lo que se está pintando.
fn oscurecer(l: &mut Lienzo<'_>, donde: Rect, color: u32, alfa: u32) {
    if alfa == 0 {
        return;
    }
    let visto = donde.cruzar(&l.recorte());
    for y in visto.y..visto.abajo() {
        if let Some((_, p)) = l.renglon(y, visto.x, visto.ancho) {
            tenir_renglon(p, color | 0xff00_0000, alfa.min(255));
        }
    }
}

/// Lo difuminado que va detrás de algo.
#[derive(Clone, Copy)]
enum Detras<'a> {
    Reducido(&'a Difusa),
    Entero { pixeles: &'a [u32], zona: Rect },
}

impl Detras<'_> {
    /// Los puntos de un renglón que empieza en `(x, y)`.
    fn renglon(&self, sale: &mut [u32], x: i32, y: i32) {
        match *self {
            Detras::Reducido(d) => d.renglon(sale, x, y),
            Detras::Entero { pixeles, zona } => {
                let i = (y - zona.y).clamp(0, zona.alto - 1) as usize * zona.ancho as usize;
                let fila = &pixeles[i..i + zona.ancho as usize];
                match usize::try_from(x - zona.x).ok().and_then(|a| fila.get(a..a + sale.len())) {
                    Some(o) => sale.copy_from_slice(o),
                    None => {
                        for (k, p) in sale.iter_mut().enumerate() {
                            *p = fila[(x + k as i32 - zona.x).clamp(0, zona.ancho - 1) as usize];
                        }
                    }
                }
            }
        }
    }

    fn poner(&self, destino: &mut [u32], x: i32, y: i32, alfa: u32) {
        if alfa >= 255 {
            return self.renglon(destino, x, y);
        }
        let mut puntos = [0; TROZO];
        for (k, destino) in destino.chunks_mut(TROZO).enumerate() {
            let puntos = &mut puntos[..destino.len()];
            self.renglon(puntos, x + (k * TROZO) as i32, y);
            mezclar_renglon(destino, puntos, alfa);
        }
    }
}

fn detras_de<'a>(borroso: &'a Difusa, traseros: &'a [Trasero], de: Tras) -> Option<Detras<'a>> {
    match de {
        Tras::Nada => None,
        Tras::Fondo => Some(Detras::Reducido(borroso)),
        Tras::Propio(k) => {
            let t = &traseros[k];
            if !t.entera.is_empty() {
                Some(Detras::Entero { pixeles: &t.entera, zona: t.zona })
            } else {
                (!t.vestida.vacia()).then_some(Detras::Reducido(&t.vestida))
            }
        }
    }
}

/// Lo difuminado, debajo de todo en la hoja de una ventana, con su forma.
fn poner_en_hoja(l: &mut Lienzo<'_>, d: &Detras<'_>, v: &Vestida<'_>) {
    let (c, donde) = (&v.c, v.item.rect);
    let forma = Forma::nueva(l.todo(), [c.radio; 4], c.potencia);
    let dentro = l.recorte();
    for y in dentro.y..dentro.abajo() {
        let (izquierda, derecha) = forma.en_renglon(y);
        let Some((x0, p)) = l.renglon(y, dentro.x, dentro.ancho) else { continue };
        d.renglon(p, donde.x + x0, donde.y + y);
        let (a, b) = (izquierda, forma.r.derecha() - derecha);
        for (i, p) in p.iter_mut().enumerate() {
            let x = x0 + i as i32;
            let cubre = if x >= a && x < b { c.alfa_difuso } else { forma.cobertura(x, y) * c.alfa_difuso / 255 };
            if cubre < 255 {
                *p = *p & 0x00ff_ffff | cubre << 24;
            }
        }
    }
}

/// La imagen de una capa o de una hija en `r`, con lo difuminado detrás donde su alfa
/// llega a `minimo`.
fn pintar_capa(l: &mut Lienzo<'_>, c: &Contenido, r: Rect, alfa: u32, detras: Option<Detras<'_>>, minimo: u32) {
    if r.vacio() || alfa == 0 || c.ancho <= 0 || c.alto <= 0 || c.pixeles.len() < c.ancho as usize * c.alto as usize {
        return;
    }
    let igual = (c.ancho, c.alto) == (r.ancho, r.alto);
    let visto = r.cruzar(&l.recorte());
    let paso_x = (i64::from(c.ancho) << 16) / i64::from(r.ancho);
    let minimo = minimo.max(1);
    for y in visto.y..visto.abajo() {
        let sy = if igual { y - r.y } else { (i64::from(y - r.y) * i64::from(c.alto) / i64::from(r.alto)) as i32 };
        let origen = &c.pixeles[sy as usize * c.ancho as usize..(sy as usize + 1) * c.ancho as usize];
        let Some((x0, p)) = l.renglon(y, visto.x, visto.ancho) else { continue };
        let de = |i: usize| ((i64::from(x0 - r.x) + i as i64) * paso_x >> 16) as usize;
        if let Some(d) = detras {
            let mut puntos = [0; TROZO];
            for (k, p) in p.chunks_mut(TROZO).enumerate() {
                let desde = k * TROZO;
                let puntos = &mut puntos[..p.len()];
                let suyo = |i: usize| origen[if igual { (x0 - r.x) as usize + desde + i } else { de(desde + i).min(origen.len() - 1) }] >> 24;
                // Bajo lo opaco no se va a ver, y bajo lo que no se pinta no va.
                let va = |i: usize| (minimo..if alfa < 255 { 256 } else { 255 }).contains(&suyo(i));
                if !(0..p.len()).any(va) {
                    continue;
                }
                d.renglon(puntos, x0 + desde as i32, y);
                for (i, (d, b)) in p.iter_mut().zip(puntos).enumerate() {
                    if va(i) {
                        *d = mezclar_opaco(*d, *b, alfa);
                    }
                }
            }
        }
        if igual {
            let suyo = &origen[(x0 - r.x) as usize..(x0 - r.x) as usize + p.len()];
            if alfa >= 255 && !c.translucido { p.copy_from_slice(suyo) } else { mezclar_renglon(p, suyo, alfa) }
        } else {
            for (i, d) in p.iter_mut().enumerate() {
                *d = mezclar_opaco(*d, origen[de(i).min(origen.len() - 1)], alfa);
            }
        }
    }
}

impl Guardado {
    fn sombra(&mut self, s: &efectos::Sombra, radio: i32, alfa: u8) -> Rc<Sombra> {
        let k = match self.sombras.iter().position(|g| (g.0, g.1) == (radio, alfa)) {
            Some(k) => k,
            None => {
                if self.sombras.len() >= GUARDADAS {
                    self.sombras.remove(0);
                }
                self.sombras.push((radio, alfa, Rc::new(Sombra::con_caida(radio, s.alcance, alfa, s.potencia, s.nitida))));
                self.sombras.len() - 1
            }
        };
        self.sombras[k].2.clone()
    }

    fn resplandor(&mut self, como: &efectos::Resplandor, c: &Cara<'_>, dentro: Rect) -> Rc<SombraLista> {
        let g = Geometria {
            radios: [(c.radio - c.borde).max(0); 4],
            exponente: c.potencia,
            desenfoque: como.alcance,
            potencia: como.potencia,
            interior: true,
            ..Geometria::default()
        };
        let tam = g.reducida(dentro.ancho, dentro.alto);
        let sirve = |s: &Rc<SombraLista>| {
            let h = &s.geometria;
            s.tamano() == tam
                && (h.exponente, h.desenfoque, h.potencia) == (g.exponente, g.desenfoque, g.potencia)
                && h.radios == g.radios.map(|r| r.clamp(0, 256))
        };
        let k = match self.resplandores.iter().position(sirve) {
            Some(k) => k,
            None => {
                if self.resplandores.len() >= GUARDADAS {
                    self.resplandores.remove(0);
                }
                self.resplandores.push(Rc::new(SombraLista::nueva(g, dentro.ancho, dentro.alto)));
                self.resplandores.len() - 1
            }
        };
        self.resplandores[k].clone()
    }
}

/// El alfa de la sombra si es negra, igual en todas y sin escala ni corrimiento a los
/// lados: tiene un camino más corto.
fn negra(s: &efectos::Sombra) -> Option<u32> {
    match (&s.pintas.inactiva, &s.pintas.activa) {
        (Pinta::Color(a), Pinta::Color(b)) if a == b && a & 0x00ff_ffff == 0 && (s.x, s.escala) == (0, 100) => Some(a >> 24),
        _ => None,
    }
}

impl Obra<'_, '_> {
    /// Pinta esos pasos en el recorte de `l`.
    fn zona(&self, l: &mut Lienzo<'_>, cuales: Range<usize>) {
        let zona = l.recorte();
        // Lo que una ventana tapa por completo no se pinta debajo de ella,
        // salvo que haya un desenfoque por rehacer, que lee lo de sus vecinos.
        let ahorrar = !self.pendientes.iter().any(|r| !r.cruzar(&zona).vacio());
        for p in &self.pasos[cuales] {
            match p {
                Paso::Negro => l.poner(zona, 0xff00_0000),
                Paso::Fondo => {
                    let desde = if ahorrar { 0 } else { self.escena.items.len() };
                    pintando(pintado::FONDO, || self.fondo_visto(l, zona, desde));
                }
                Paso::Oscuro(donde, color, alfa) => pintando(pintado::OSCURECER, || oscurecer(l, *donde, *color, *alfa)),
                Paso::Capa(p, detras) => {
                    let r = self.escena.aqui(p.visto);
                    if !r.cruzar(&zona).vacio() {
                        let que = match p.capa.nivel {
                            Nivel::Fondo | Nivel::Abajo => pintado::WIDGETS,
                            Nivel::Arriba => pintado::BARRAS,
                            Nivel::Encima | Nivel::Bloqueo => pintado::PANELES,
                        };
                        pintando(que, || pintar_capa(l, &p.capa.contenido, r, p.alfa, self.detras(*detras), p.regla.minimo));
                    }
                }
                Paso::Hija(r, c, detras) => {
                    if !r.cruzar(&zona).vacio() {
                        let minimo = self.escena.estilo.efectos.desenfoque.hijas_minimo;
                        pintando(pintado::HIJAS, || pintar_capa(l, c, *r, 255, self.detras(*detras), minimo));
                    }
                }
                Paso::Ventana(v) => {
                    let visto = v.alcance.cruzar(&zona);
                    let tapada = |s: &Item| self.escena.tapa(s, !self.borroso.vacia()).cruzar(&visto) == visto;
                    if visto.vacio() || (ahorrar && self.escena.items[v.n + 1..].iter().any(tapada)) {
                        continue;
                    }
                    let antes = l.recortar(visto);
                    self.ventana(l, v);
                    l.recortar(antes);
                }
                Paso::Puntero(x, y, imagen) => {
                    let visto = Rect::nuevo(*x, *y, LADO as i32, LADO as i32).cruzar(&zona);
                    if visto.vacio() {
                        continue;
                    }
                    pintando(pintado::PUNTERO, || {
                        for fila in visto.y..visto.abajo() {
                            let Some((x0, p)) = l.renglon(fila, visto.x, visto.ancho) else { continue };
                            let i = (fila - y) as usize * LADO + (x0 - x) as usize;
                            for (d, o) in p.iter_mut().zip(&imagen[i..]) {
                                *d = mezclar_opaco(*d, *o, 255);
                            }
                        }
                    });
                }
            }
        }
    }

    /// El fondo en `zona`, menos lo que los elementos desde `desde` van a tapar.
    fn fondo_visto(&self, l: &mut Lienzo<'_>, zona: Rect, desde: usize) {
        if zona.vacio() {
            return;
        }
        for (n, item) in self.escena.items.iter().enumerate().skip(desde) {
            let t = self.escena.tapa(item, !self.borroso.vacia()).cruzar(&zona);
            if t.vacio() {
                continue;
            }
            for parte in alrededor(zona, t) {
                self.fondo_visto(l, parte, n + 1);
            }
            return;
        }
        let pantalla = Forma::nueva(l.todo(), [0; 4], CIRCULO);
        let del_fondo = Fuente::Imagen { pixeles: self.fondo, paso: l.paso, x: 0, y: 0, opaca: true };
        pintar_forma(l, zona, &pantalla, del_fondo, 255, false);
    }

    fn detras(&self, de: Tras) -> Option<Detras<'_>> {
        detras_de(self.borroso, self.traseros, de)
    }

    fn ventana(&self, l: &mut Lienzo<'_>, v: &Vestida<'_>) {
        let (escena, c, item, r) = (self.escena, &v.c, &v.item, v.r);
        let ef = &escena.estilo.efectos;
        if let Some(sombra) = &v.sombra {
            let s = &ef.sombra;
            pintando(pintado::SOMBRAS, || {
                if negra(s).is_some() {
                    sombra.dibujar(l, r, s.y);
                } else {
                    let (caja, giro) = (caja_de_sombra(s, r), c.cambio.giros[1]);
                    let (inactiva, activa) = (s.pintas.inactiva.tinta(caja, giro), s.pintas.activa.tinta(caja, giro));
                    entre_tintas(&inactiva, &activa, c.cambio.sombra, |t| sombra.pintar(l, r, caja, t, c.alfa));
                }
            });
        }
        if let Some(d) = self.detras(v.detras).filter(|_| !c.en_hoja) {
            pintando(pintado::DETRAS, || {
                pintar_forma(l, r, &Forma::nueva(r, [v.radio; 4], c.potencia), Fuente::Difuso(d), c.alfa_difuso, false);
            });
        }
        if !c.aparte {
            pintar_cuerpo(l, escena, item, c, item.rect, v.luz.as_deref(), false);
            return;
        }
        pintando(pintado::VENTANAS, || self.copiar_aparte(l, v));
    }

    /// Copia en su lugar la ventana que se pintó en una hoja.
    fn copiar_aparte(&self, l: &mut Lienzo<'_>, v: &Vestida<'_>) {
        let (c, item, r) = (&v.c, &v.item, v.r);
        let ef = &self.escena.estilo.efectos;
        let (ancho, alto) = v.medida();
        let Some(imagen) = Imagen::nueva(&self.apartes[v.aparte], ancho as u32, alto as u32, ancho as usize) else { return };
        // La estela: copias cada vez menos claras hacia donde estaba.
        if let Some(antes) = c.estado.and_then(|e| e.estela)
            && ef.estela > 0
        {
            // Lo que la ventana va a tapar por completo no se pinta.
            let zona = l.recorte();
            for parte in alrededor(zona, lleno_de(self.escena, v, self.detras(v.detras).is_some()).cruzar(&zona)).into_iter().filter(|p| !p.vacio()) {
                l.recortar(parte);
                for k in 0..ef.estela {
                    let t = (65536 * k / ef.estela) as i32;
                    let paso = escalado(entre_rects(antes, item.rect, t), item.escala);
                    imagenes::copiar(l, paso, &imagen, item.giro, 255 * (k + 1) / (ef.estela + 1), None);
                }
            }
            l.recortar(zona);
        }
        match c.estado.filter(|e| !e.malla.is_empty()).zip(ef.elastico) {
            Some((e, como)) => imagenes::copiar_deformada(l, r, &imagen, &e.malla, como.malla, 255),
            None => imagenes::copiar(l, r, &imagen, item.giro, 255, None),
        }
    }
}
