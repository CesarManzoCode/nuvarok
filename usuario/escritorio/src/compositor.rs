//! Compone el cuadro en memoria normal del programa, solo donde hay daño: el
//! fondo y su versión desenfocada se calculan una vez, y el resto se recorre
//! por renglones. Nunca lee la memoria de video.

use alloc::vec::Vec;

use aspecto::Fuente as DePintura;
use aspecto::Pintura;
use dibujo::borroso::{Cristal, Cristalero};
use dibujo::degradados::Tinta;
use dibujo::efectos::{Desenfoque, Imagen, Sentido, Sombra, color_entre};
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
use crate::sombreador::{self, Programa};

/// El alfa desde el que una ventana que aparece lleva su sombra.
const CON_SOMBRA: u32 = 96;
/// Entre los fondos desenfocados: las ventanas llevan su número, las capas el
/// suyo (desde 1 << 32) y las hijas, desde aquí.
const DE_HIJAS: u64 = 9 << 32;
/// Sombras y resplandores distintos que se guardan.
const GUARDADAS: usize = 8;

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

/// `r` agrandado alrededor de su centro (65536 = igual).
fn escalado(r: Rect, escala: i32) -> Rect {
    if escala == 65536 {
        return r;
    }
    let de = |v: i32| ((i64::from(v) * i64::from(escala.clamp(0, 16 << 16))) >> 16) as i32;
    let (ancho, alto) = (de(r.ancho), de(r.alto));
    Rect::nuevo(r.x + (r.ancho - ancho) / 2, r.y + (r.alto - alto) / 2, ancho, alto)
}

/// Si es el desenfoque de siempre, que tiene su camino rápido.
fn de_siempre(c: &Cristal) -> bool {
    (c.tamano, c.pasadas, c.ruido, c.contraste, c.brillo, c.viveza) == (12, 3, 0, 100, 100, 0)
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
        // La sombra y el difuminado siguen a un rectángulo derecho.
        let sombra = quieta
            && !v.completa
            && a.sombra.unwrap_or(estilo.sombra && con_adornos)
            && alfa > CON_SOMBRA
            && ef.sombra.alcance > 0;
        let deja_ver = if v.completa { suya < 255 } else { opacidad < 255 || translucida };
        let difumina = quieta && estilo.desenfoque && deja_ver && a.desenfoque.unwrap_or(!v.sin_marco);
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

    /// Lo que se ve en la barra de título donde el adorno no llega.
    fn color_del_titulo(&self, i: &Item) -> u32 {
        if i.activa { self.estilo.realce() } else { self.estilo.fondo() }
    }

    /// Si entre el fondo y `r` hay alguna ventana (de las `n` primeras) o una capa de
    /// las que van debajo.
    fn hay_debajo(&self, n: usize, r: Rect) -> bool {
        // Sin contar sombras: la que caiga detrás se pierde en el desenfoque.
        self.items[..n].iter().any(|i| !i.rect.cruzar(&r).vacio())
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
struct Trasero {
    id: u64,
    rect: Rect,
    pixeles: Vec<u32>,
    /// La imagen reducida de la que salieron: si no cambia, tampoco ellos.
    reducida: Vec<u32>,
    /// Sale del fondo de pantalla y no de lo ya compuesto.
    del_fondo: bool,
    vale: bool,
    usado: bool,
}

/// Las sombras y resplandores ya calculados, que cambian con el radio.
#[derive(Default)]
struct Guardado {
    /// Radio, alfa y su sombra.
    sombras: Vec<(i32, u8, Sombra)>,
    resplandores: Vec<SombraLista>,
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
    borroso: Vec<u32>,
    desenfoque: Desenfoque,
    cristalero: Cristalero,
    cristal: Cristal,
    guardado: Guardado,
    traseros: Vec<Trasero>,
    /// Donde se pinta una ventana que luego se copia girada o deformada.
    aparte: Vec<u32>,
    /// Donde se hace la variante del desenfoque.
    vidrio: Vec<u32>,
    toques: Vec<Toque>,
    /// Lo que se muestra si a lo compuesto se le hace algo más (vacío si no).
    salida: Vec<u32>,
    rematado: (i32, (i64, i64), Option<Filtro>),
    taller: Option<sombreador::Taller>,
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
            borroso: Vec::new(),
            desenfoque: Desenfoque::default(),
            cristalero: Cristalero::default(),
            cristal: Cristal::default(),
            guardado: Guardado::default(),
            traseros: Vec::new(),
            aparte: Vec::new(),
            vidrio: Vec::new(),
            toques: Vec::new(),
            salida: Vec::new(),
            rematado: (65536, (0, 0), None),
            taller: None,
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

    /// `f` pinta el fondo de pantalla, que tiene que quedar opaco. Quien llama ensucia
    /// la pantalla entera.
    pub fn cambiar_fondo(&mut self, desenfocar: bool, f: impl FnOnce(&mut Lienzo<'_>)) {
        if let Some(mut l) = Lienzo::nuevo(&mut self.fondo, self.ancho as u32, self.alto as u32, self.ancho as usize) {
            f(&mut l);
        }
        let (paso, todo) = (self.ancho as usize, self.pantalla());
        if !desenfocar {
            self.borroso = Vec::new();
        } else if de_siempre(&self.cristal) {
            self.desenfoque.aplicar(&self.fondo, paso, todo, &mut self.borroso);
        } else {
            self.borroso.clear();
            if let Some(p) = self.cristalero.aplicar(&self.fondo, paso, todo, &self.cristal) {
                self.borroso.extend_from_slice(p);
            }
        }
    }

    /// Si algo de lo pintado se mueve solo: dónde, para ensuciarlo en cada cuadro.
    pub fn vivos(&self) -> impl Iterator<Item = Rect> + '_ {
        self.traseros.iter().map(|t| t.rect)
    }

    /// Antes de pintar: lo que se desenfoca sobre otras ventanas necesita que
    /// se rehaga entero si algo cambió en él.
    pub fn preparar(&mut self, escena: &Escena<'_>, danos: &mut Danos) {
        // Lo que deja de desenfocarse se olvida: lo de abajo puede cambiar.
        self.traseros.iter_mut().for_each(|t| t.usado = false);
        if escena.estilo.desenfoque && !escena.escondido() {
            let con_variante = escena.estilo.efectos.desenfoque.variante != Variante::Ninguna;
            // En el orden en que se pintan: lo de abajo decide antes que lo de encima.
            for p in escena.capas(Nivel::Fondo, Nivel::Abajo).filter(|p| escena.difumina_capa(p)) {
                self.preparar_capa(escena, p, con_variante, danos);
            }
            for (n, i) in escena.items.iter().enumerate() {
                let Some(c) = escena.cara(i).filter(|c| c.difumina) else { continue };
                if con_variante || (!c.del_fondo && escena.hay_debajo(n, i.rect)) {
                    self.preparar_uno(u64::from(i.id), escalado(i.rect, i.escala), c.del_fondo, danos);
                }
            }
            for p in escena.capas(Nivel::Arriba, Nivel::Arriba).filter(|p| escena.difumina_capa(p)) {
                // Sin ventanas debajo, como la barra casi siempre, vale el del fondo.
                if con_variante || escena.hay_debajo(escena.items.len(), escena.aqui(p.visto)) {
                    self.preparar_capa(escena, p, con_variante, danos);
                }
            }
            if escena.estilo.efectos.desenfoque.hijas {
                for (n, (r, _)) in escena.hijas.iter().enumerate().filter(|(_, h)| h.1.translucido) {
                    self.preparar_uno(DE_HIJAS + n as u64, *r, false, danos);
                }
            }
            for p in escena.capas(Nivel::Encima, Nivel::Bloqueo).filter(|p| escena.difumina_capa(p)) {
                self.preparar_capa(escena, p, con_variante, danos);
            }
        }
        self.traseros.retain(|t| t.usado);
    }

    fn preparar_capa(&mut self, escena: &Escena<'_>, p: &Puesta, con_variante: bool, danos: &mut Danos) {
        if p.regla.del_fondo && !con_variante {
            return;
        }
        self.preparar_uno(p.capa.id, escena.aqui(p.visto), p.regla.del_fondo, danos);
    }

    fn preparar_uno(&mut self, id: u64, rect: Rect, del_fondo: bool, danos: &mut Danos) {
        let rect = rect.cruzar(&self.pantalla());
        if rect.vacio() {
            return;
        }
        let k = match self.traseros.iter().position(|t| t.id == id) {
            Some(k) => k,
            None => {
                self.traseros.push(Trasero {
                    id,
                    rect,
                    pixeles: Vec::new(),
                    reducida: Vec::new(),
                    del_fondo,
                    vale: false,
                    usado: true,
                });
                self.traseros.len() - 1
            }
        };
        let t = &mut self.traseros[k];
        t.usado = true;
        if (t.rect, t.del_fondo) != (rect, del_fondo) {
            (t.rect, t.del_fondo, t.vale) = (rect, del_fondo, false);
            t.reducida.clear();
        }
        // Cualquier daño dentro puede venir de abajo: se rehace.
        if danos.toca(rect) || !t.vale {
            t.vale = false;
            danos.agregar(rect);
        }
    }

    pub fn pintar(&mut self, escena: &Escena<'_>, danos: &Danos) {
        let (ancho, alto) = (self.ancho, self.alto);
        let Compositor { lienzo, fondo, borroso, desenfoque, cristalero, cristal, guardado, traseros, aparte, vidrio, toques, .. } =
            self;
        let Some(mut l) = Lienzo::nuevo(lienzo, ancho as u32, alto as u32, ancho as usize) else { return };
        let mut taller = Taller {
            fondo,
            borroso,
            desenfoque,
            cristalero,
            cristal,
            guardado,
            traseros,
            aparte,
            aparte_de: None,
            vidrio,
            toques,
        };
        for &zona in danos.zonas() {
            l.recortar(zona);
            taller.zona(&mut l, escena);
        }
    }

    /// El fondo de pantalla tal como está ahora.
    pub fn fondo(&self) -> &[u32] {
        &self.fondo
    }

    /// Si hay que rematar aunque nada de lo compuesto cambie.
    pub fn falta_rematar(&self, r: &Remate<'_>) -> bool {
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
        if r.nada() {
            if !self.salida.is_empty() {
                (self.salida, self.taller) = (Vec::new(), None);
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
            // De lo compuesto a donde se ve.
            let mut zonas = [Rect::default(); 16];
            let n = danos.zonas().len().min(zonas.len());
            zonas[..n].copy_from_slice(&danos.zonas()[..n]);
            danos.limpiar();
            let situar = |v: i32, de: i64| (((i64::from(v) << 16) - de) * i64::from(factor) >> 32) as i32;
            for z in &zonas[..n] {
                let (x, y) = (situar(z.x - 1, r.esquina.0) - 1, situar(z.y - 1, r.esquina.1) - 1);
                let (fx, fy) = (situar(z.derecha() + 1, r.esquina.0) + 2, situar(z.abajo() + 1, r.esquina.1) + 2);
                danos.agregar(Rect::nuevo(x, y, fx - x, fy - y));
            }
        }
        let (ancho, alto) = (self.ancho as usize, self.alto as usize);
        let paso = (1i64 << 32) / i64::from(factor);
        let Compositor { lienzo, salida, taller, .. } = self;
        let lienzo: &[u32] = lienzo;
        let cuadro = sombreador::Cuadro { pixeles: lienzo, ancho: ancho as i32, alto: alto as i32 };
        for z in danos.zonas() {
            let (x0, x1) = (z.x.max(0) as usize, (z.derecha().max(0) as usize).min(ancho));
            for y in z.y.max(0) as usize..(z.abajo().max(0) as usize).min(alto) {
                if x1 <= x0 {
                    break;
                }
                let fila = &mut salida[y * ancho + x0..y * ancho + x1];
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
                    p.renglon(taller.get_or_insert_default(), &cuadro, fila, x0 as i32, y as i32, r.ms);
                }
            }
        }
    }
}

struct Taller<'a> {
    fondo: &'a [u32],
    borroso: &'a [u32],
    desenfoque: &'a mut Desenfoque,
    cristalero: &'a mut Cristalero,
    cristal: &'a Cristal,
    guardado: &'a mut Guardado,
    traseros: &'a mut Vec<Trasero>,
    aparte: &'a mut Vec<u32>,
    /// La ventana que está pintada en `aparte`.
    aparte_de: Option<(u32, bool)>,
    vidrio: &'a mut Vec<u32>,
    toques: &'a mut Vec<Toque>,
}

/// De dónde salen los píxeles de una forma.
#[derive(Clone, Copy)]
enum Fuente<'a> {
    Color(u32),
    /// Una imagen puesta en `(x, y)` de la pantalla.
    Imagen { pixeles: &'a [u32], paso: usize, x: i32, y: i32, opaca: bool },
    /// Lo mismo sin mirar su alfa.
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
    if c.titulo > 0 {
        let barra = Rect::nuevo(dentro.x, dentro.y, dentro.ancho, c.titulo.min(dentro.alto));
        let alfa = if v.aspecto.opaca == Some(true) { c.alfa } else { c.opacidad };
        let puesto = Poner { c: &v.adorno, sin_alfa: false, estirar: item.estirar, relleno: escena.color_del_titulo(item) };
        pintar_contenido(l, puesto, barra, &interior, alfa, suelta);
    }
    let sin_alfa = v.aspecto.transparencia == Some(false);
    let puesto = Poner { c: &v.contenido, sin_alfa, estirar: item.estirar, relleno: estilo.fondo() };
    pintar_contenido(l, puesto, escena.gestor.cliente(v, r), &interior, c.opacidad, suelta);
    if c.oscuro != 0 {
        interior.llenar(l, &Tinta::Color(ef.oscurecer_color | 0xff00_0000), c.oscuro);
    }
    if let (Some(luz), Some(como)) = (luz, &ef.resplandor) {
        let giro = c.cambio.giros[2];
        let (inactiva, activa) = (como.pintas.inactiva.tinta(dentro, giro), como.pintas.activa.tinta(dentro, giro));
        entre_tintas(&inactiva, &activa, c.cambio.resplandor, |t| luz.pintar_con(l, dentro, t, c.alfa));
    }
    pintar_borde(l, escena, c, &forma, suelta);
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

/// Lo difuminado que va detrás de algo, puesto en `r`.
#[derive(Clone, Copy)]
struct Detras<'a> {
    pixeles: &'a [u32],
    paso: usize,
    r: Rect,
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
        let difuso = detras.filter(|d| y >= d.r.y && y < d.r.abajo() && x0 >= d.r.x && x0 + p.len() as i32 <= d.r.derecha()).and_then(|d| {
            let i = (y - d.r.y) as usize * d.paso + (x0 - d.r.x) as usize;
            d.pixeles.get(i..i + p.len())
        });
        let de = |i: usize| ((i64::from(x0 - r.x) + i as i64) * paso_x >> 16) as usize;
        if let Some(difuso) = difuso {
            for (i, (d, b)) in p.iter_mut().zip(difuso).enumerate() {
                let a = origen[if igual { (x0 - r.x) as usize + i } else { de(i).min(origen.len() - 1) }] >> 24;
                // Bajo lo opaco no se va a ver.
                if a >= minimo && (a < 255 || alfa < 255) {
                    *d = mezclar_opaco(*d, *b, alfa);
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
    fn sombra(&mut self, s: &efectos::Sombra, radio: i32, alfa: u8) -> &Sombra {
        let k = match self.sombras.iter().position(|g| (g.0, g.1) == (radio, alfa)) {
            Some(k) => k,
            None => {
                if self.sombras.len() >= GUARDADAS {
                    self.sombras.remove(0);
                }
                self.sombras.push((radio, alfa, Sombra::con_caida(radio, s.alcance, alfa, s.potencia, s.nitida)));
                self.sombras.len() - 1
            }
        };
        &self.sombras[k].2
    }

    fn resplandor(&mut self, como: &efectos::Resplandor, c: &Cara<'_>, dentro: Rect) -> &SombraLista {
        let g = Geometria {
            radios: [(c.radio - c.borde).max(0); 4],
            exponente: c.potencia,
            desenfoque: como.alcance,
            potencia: como.potencia,
            interior: true,
            ..Geometria::default()
        };
        let tam = g.reducida(dentro.ancho, dentro.alto);
        let sirve = |s: &SombraLista| {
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
                self.resplandores.push(SombraLista::nueva(g, dentro.ancho, dentro.alto));
                self.resplandores.len() - 1
            }
        };
        &self.resplandores[k]
    }
}

impl Taller<'_> {
    fn zona(&mut self, l: &mut Lienzo<'_>, escena: &Escena<'_>) {
        let zona = l.recorte();
        let pantalla = l.todo();
        let ef = &escena.estilo.efectos;
        // Bloqueada: nada de lo que hay detrás llega a la pantalla.
        if escena.escondido() {
            l.poner(zona, 0xff00_0000);
            self.capas(l, escena, Nivel::Bloqueo, Nivel::Bloqueo);
            return;
        }
        // Lo que una ventana tapa por completo no se pinta debajo de ella,
        // salvo que haya un desenfoque por rehacer, que lee lo de sus vecinos.
        let ahorrar = !self.traseros.iter().any(|t| !t.vale && !t.rect.cruzar(&zona).vacio());
        self.fondo_visto(l, escena, zona, if ahorrar { 0 } else { escena.items.len() });
        self.capas(l, escena, Nivel::Fondo, Nivel::Abajo);

        let mut especial = false;
        for (n, item) in escena.items.iter().enumerate() {
            // Lo que queda bajo un espacio especial se oscurece una vez, antes de él.
            if !especial && escena.gestor.es_especial(item.espacio) {
                especial = true;
                oscurecer(l, pantalla, ef.oscurecer_color, ef.oscurecer_especial * item.alfa.min(255) / 255);
            }
            let Some(c) = escena.cara(item) else { continue };
            if c.v.aspecto.oscurecer_alrededor == Some(true) {
                oscurecer(l, recortado(pantalla, item), ef.oscurecer_color, ef.oscurecer_detras * c.alfa / 255);
            } else if item.activa && c.v.dialogo {
                oscurecer(l, recortado(pantalla, item), ef.oscurecer_color, ef.oscurecer_dialogos * c.alfa / 255);
            }
            let visto = escena.alcance(item, &c).cruzar(&zona);
            if visto.vacio() {
                continue;
            }
            let borroso = !self.borroso.is_empty();
            if ahorrar && escena.items[n + 1..].iter().any(|s| escena.tapa(s, borroso).cruzar(&visto) == visto) {
                continue;
            }
            let antes = l.recortar(visto);
            self.ventana(l, escena, n, item, &c);
            l.recortar(antes);
        }
        self.capas(l, escena, Nivel::Arriba, Nivel::Arriba);
        for (n, &(r, c)) in escena.hijas.iter().enumerate() {
            if r.cruzar(&zona).vacio() || (c.ancho, c.alto) != (r.ancho, r.alto) {
                continue;
            }
            let difumina = c.translucido && escena.estilo.desenfoque && ef.desenfoque.hijas;
            let detras = if difumina { self.difuso(l, escena, DE_HIJAS + n as u64) } else { None };
            pintar_capa(l, c, r, 255, detras, ef.desenfoque.hijas_minimo);
        }
        self.capas(l, escena, Nivel::Encima, Nivel::Encima);
        self.capas(l, escena, Nivel::Bloqueo, Nivel::Bloqueo);
        if escena.bloqueada {
            return;
        }
        if let Some((x, y, imagen)) = escena.puntero {
            let visto = Rect::nuevo(x, y, LADO as i32, LADO as i32).cruzar(&l.recorte());
            for fila in visto.y..visto.abajo() {
                let Some((x0, p)) = l.renglon(fila, visto.x, visto.ancho) else { continue };
                let i = (fila - y) as usize * LADO + (x0 - x) as usize;
                for (d, o) in p.iter_mut().zip(&imagen[i..]) {
                    *d = mezclar_opaco(*d, *o, 255);
                }
            }
        }
    }

    /// Las capas de esos niveles, de atrás hacia delante.
    fn capas(&mut self, l: &mut Lienzo<'_>, escena: &Escena<'_>, desde: Nivel, hasta: Nivel) {
        let (zona, pantalla) = (l.recorte(), l.todo());
        for p in escena.capas(desde, hasta) {
            oscurecer(l, pantalla, escena.estilo.efectos.oscurecer_color, p.oscurece());
            let r = escena.aqui(p.visto);
            if r.cruzar(&zona).vacio() {
                continue;
            }
            let detras = if !escena.difumina_capa(p) {
                None
            } else if self.traseros.iter().any(|t| t.id == p.capa.id) {
                self.difuso(l, escena, p.capa.id)
            } else {
                self.del_fondo(l)
            };
            pintar_capa(l, &p.capa.contenido, r, p.alfa, detras, p.regla.minimo);
        }
    }

    /// El fondo en `zona`, menos lo que los elementos desde `desde` van a tapar.
    fn fondo_visto(&self, l: &mut Lienzo<'_>, escena: &Escena<'_>, zona: Rect, desde: usize) {
        if zona.vacio() {
            return;
        }
        let borroso = !self.borroso.is_empty();
        for (n, item) in escena.items.iter().enumerate().skip(desde) {
            let t = escena.tapa(item, borroso).cruzar(&zona);
            if t.vacio() {
                continue;
            }
            let alrededor = [
                Rect::nuevo(zona.x, zona.y, zona.ancho, t.y - zona.y),
                Rect::nuevo(zona.x, t.abajo(), zona.ancho, zona.abajo() - t.abajo()),
                Rect::nuevo(zona.x, t.y, t.x - zona.x, t.alto),
                Rect::nuevo(t.derecha(), t.y, zona.derecha() - t.derecha(), t.alto),
            ];
            for parte in alrededor {
                self.fondo_visto(l, escena, parte, n + 1);
            }
            return;
        }
        let pantalla = Forma::nueva(l.todo(), [0; 4], CIRCULO);
        let del_fondo = Fuente::Imagen { pixeles: self.fondo, paso: l.paso, x: 0, y: 0, opaca: true };
        pintar_forma(l, zona, &pantalla, del_fondo, 255, false);
    }

    /// El fondo de pantalla difuminado, si se difumina algo.
    fn del_fondo(&self, l: &Lienzo<'_>) -> Option<Detras<'_>> {
        (!self.borroso.is_empty()).then(|| Detras { pixeles: self.borroso, paso: l.paso, r: l.todo() })
    }

    /// Lo difuminado de lo que ya se dibujó bajo `id`, con su variante.
    fn difuso(&mut self, l: &mut Lienzo<'_>, escena: &Escena<'_>, id: u64) -> Option<Detras<'_>> {
        let k = self.traseros.iter().position(|t| t.id == id)?;
        let t = &mut self.traseros[k];
        let r = t.rect;
        let (ancho, alto) = (r.ancho.max(0) as usize, r.alto.max(0) as usize);
        if !t.vale {
            t.vale = true;
            let origen: &[u32] = if t.del_fondo { self.fondo } else { l.pixeles };
            if de_siempre(self.cristal) {
                self.desenfoque.rehacer(origen, l.paso, r, &mut t.reducida, &mut t.pixeles);
            } else {
                t.pixeles.clear();
                if let Some(p) = self.cristalero.aplicar(origen, l.paso, r, self.cristal) {
                    t.pixeles.extend_from_slice(p);
                }
            }
            let variante = escena.estilo.efectos.desenfoque.variante;
            if variante != Variante::Ninguna
                && let Some(desde) = origen.get(r.y as usize * l.paso + r.x as usize..)
                && let Some(nitida) = Imagen::nueva(desde, r.ancho as u32, r.alto as u32, l.paso)
                && let Some(difusa) = Imagen::nueva(&t.pixeles, r.ancho as u32, r.alto as u32, ancho)
            {
                self.toques.clear();
                let (x, y) = (escena.esquina.0 + r.x, escena.esquina.1 + r.y);
                self.toques.extend(escena.toques.iter().map(|t| Toque { x: t.x - x, y: t.y - y, hace: t.hace }));
                self.vidrio.clear();
                self.vidrio.resize(ancho * alto, 0xff00_0000);
                variante.aplicar(&difusa, &nitida, self.vidrio, escena.ms, self.toques);
                core::mem::swap(self.vidrio, &mut t.pixeles);
                // Ya no es lo que sale de la reducida.
                t.reducida.clear();
            }
        }
        let t = &self.traseros[k];
        (t.pixeles.len() == ancho * alto).then(|| Detras { pixeles: &t.pixeles, paso: ancho, r })
    }

    fn ventana(&mut self, l: &mut Lienzo<'_>, escena: &Escena<'_>, n: usize, item: &Item, c: &Cara<'_>) {
        let ef = &escena.estilo.efectos;
        let r = escalado(item.rect, item.escala);
        let radio = if item.escala == 65536 { c.radio } else { ((i64::from(c.radio) * i64::from(item.escala)) >> 16) as i32 };
        if c.sombra {
            self.sombra(l, ef, c, r, radio);
        }
        if c.difumina {
            let id = u64::from(item.id);
            let vivo = self.traseros.iter().any(|t| t.id == id);
            let detras = if vivo { self.difuso(l, escena, id) } else { self.del_fondo(l) };
            if let Some(d) = detras {
                let fuente = Fuente::Imagen { pixeles: d.pixeles, paso: d.paso, x: d.r.x, y: d.r.y, opaca: true };
                pintar_forma(l, d.r, &Forma::nueva(r, [radio; 4], c.potencia), fuente, c.alfa_difuso, false);
            }
        }
        let brilla = c.v.aspecto.resplandor.unwrap_or(escena.gestor.con_adornos(c.v));
        let luz = ef.resplandor.as_ref().filter(|_| brilla);
        if !c.aparte {
            let luz = match luz {
                Some(luz) => Some(self.guardado.resplandor(luz, c, item.rect.encoger(c.borde))),
                None => None,
            };
            pintar_cuerpo(l, escena, item, c, item.rect, luz, false);
            return;
        }
        let (ancho, alto) = (item.rect.ancho.clamp(0, 16_384), item.rect.alto.clamp(0, 16_384));
        let aqui = Rect::nuevo(0, 0, ancho, alto);
        if self.aparte_de != Some((item.id, item.fantasma)) {
            self.aparte.clear();
            self.aparte.resize(ancho as usize * alto as usize, 0);
            let Some(mut suyo) = Lienzo::nuevo(self.aparte, ancho as u32, alto as u32, ancho as usize) else { return };
            let luz = match luz {
                Some(luz) => Some(self.guardado.resplandor(luz, c, aqui.encoger(c.borde))),
                None => None,
            };
            pintar_cuerpo(&mut suyo, escena, item, c, aqui, luz, true);
            self.aparte_de = Some((item.id, item.fantasma));
        }
        let Some(imagen) = Imagen::nueva(self.aparte, ancho as u32, alto as u32, ancho as usize) else { return };
        // La estela: copias cada vez menos claras hacia donde estaba.
        if let Some(antes) = c.estado.and_then(|e| e.estela)
            && ef.estela > 0
        {
            for k in 0..ef.estela {
                let t = (65536 * k / ef.estela) as i32;
                let paso = escalado(entre_rects(antes, item.rect, t), item.escala);
                imagenes::copiar(l, paso, &imagen, item.giro, 255 * (k + 1) / (ef.estela + 1), None);
            }
        }
        match c.estado.filter(|e| !e.malla.is_empty()).zip(ef.elastico) {
            Some((e, como)) => imagenes::copiar_deformada(l, r, &imagen, &e.malla, como.malla, 255),
            None => imagenes::copiar(l, r, &imagen, item.giro, 255, None),
        }
    }

    fn sombra(&mut self, l: &mut Lienzo<'_>, ef: &efectos::Efectos, c: &Cara<'_>, r: Rect, radio: i32) {
        let s = &ef.sombra;
        let caja = caja_de_sombra(s, r);
        // Negra, sin escala ni corrimiento a los lados: el camino de siempre.
        if let (Pinta::Color(a), Pinta::Color(b)) = (&s.pintas.inactiva, &s.pintas.activa)
            && a == b
            && a & 0x00ff_ffff == 0
            && (s.x, s.escala) == (0, 100)
        {
            self.guardado.sombra(s, radio, (a >> 24) as u8).dibujar(l, r, s.y);
            return;
        }
        let giro = c.cambio.giros[1];
        let (inactiva, activa) = (s.pintas.inactiva.tinta(caja, giro), s.pintas.activa.tinta(caja, giro));
        let sombra = self.guardado.sombra(s, radio, 255);
        entre_tintas(&inactiva, &activa, c.cambio.sombra, |t| sombra.pintar(l, r, caja, t, c.alfa));
    }
}
