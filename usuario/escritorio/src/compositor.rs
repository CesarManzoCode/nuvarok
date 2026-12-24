//! Compone el cuadro en memoria normal del programa, solo donde hay daño: el
//! fondo y su versión desenfocada se calculan una vez, y el resto se recorre
//! por renglones. Nunca lee la memoria de video.

use alloc::vec::Vec;

use dibujo::efectos::{Desenfoque, Sentido, Sombra};
use dibujo::{Lienzo, Rect, alto_texto, ancho_texto, cobertura, mezclar_opaco, mezclar_renglon, tenir_renglon};

use crate::cursor::LADO;
use crate::dano::Danos;
use crate::estilo::Estilo;
use crate::gestor::{Boton, Contenido, Gestor, Item, Ventana};
use crate::paneles::{self, Avisos, Barra, Menu};

/// Tamaño, caída y alfa de la sombra.
const SOMBRA: i32 = 24;
const CAIDA: i32 = 6;
const SOMBRA_ALFA: u8 = 120;
/// Identificador del menú entre los fondos desenfocados.
const DEL_MENU: u32 = u32::MAX;

/// Todo lo que hay que dibujar en un cuadro.
pub struct Escena<'a> {
    pub estilo: &'a Estilo,
    pub gestor: &'a Gestor,
    pub items: &'a [Item],
    pub barra: Option<&'a Barra>,
    pub menu: Option<&'a Menu>,
    /// Ventanas hijas a la vista, de atrás hacia delante, con su lugar.
    pub hijas: &'a [(Rect, &'a Contenido)],
    pub avisos: &'a Avisos,
    /// Puntero dibujado por programa: dónde va su esquina y su imagen.
    pub puntero: Option<(i32, i32, &'a [u32])>,
}

impl Escena<'_> {
    fn ventana(&self, i: &Item) -> Option<&Ventana> {
        if i.fantasma { self.gestor.fantasma(i.id) } else { self.gestor.ventana(i.id) }
    }

    fn opacidad(&self, i: &Item) -> u32 {
        let base = if i.activa { self.estilo.opacidad_activa } else { self.estilo.opacidad_inactiva };
        base * i.alfa.min(255) / 255
    }

    /// Si hay que desenfocar lo de detrás de esa ventana.
    fn pide_fondo(&self, i: &Item) -> bool {
        self.estilo.desenfoque
            && self.ventana(i).is_some_and(|v| !v.completa && (self.opacidad(i) < 255 || v.contenido.translucido))
    }

    /// Lo que un elemento ensucia: su marco y su sombra.
    pub fn alcance(&self, r: Rect) -> Rect {
        if self.estilo.sombra { r.encoger(-SOMBRA - 1).unir(&Rect::nuevo(r.x, r.y + CAIDA, r.ancho, r.alto).encoger(-SOMBRA - 1)) } else { r }
    }

    /// Lo que ese elemento deja escrito por entero sin depender de lo que
    /// hubiera debajo (vacío si no hay nada así). `borroso`: hay fondo
    /// desenfocado que copiar.
    fn tapa(&self, i: &Item, borroso: bool) -> Rect {
        let Some(v) = self.ventana(i) else { return Rect::default() };
        let (estilo, r) = (self.estilo, i.rect);
        let sin_marco = v.completa || v.sin_marco;
        // La página pone su fondo tal cual sobre todo su marco.
        if estilo.crudo() && !sin_marco {
            return r;
        }
        // Lo que el programa no dibujó se rellena con el color de fondo.
        let lleno = !v.contenido.translucido && estilo.fondo() >> 24 == 255;
        if sin_marco {
            return if lleno && (estilo.crudo() || i.alfa >= 255) { r } else { Rect::default() };
        }
        if i.alfa < 255 {
            return Rect::default();
        }
        let radio = estilo.radio.min(r.ancho / 2).min(r.alto / 2).max(0);
        // Las filas de las esquinas quedan fuera: ahí se ve lo de detrás.
        let filas = |r: Rect, radio: i32| Rect::nuevo(r.x, r.y + radio, r.ancho, r.alto - 2 * radio);
        if self.pide_fondo(i) {
            // El desenfoque se copia sobre todo el marco antes que lo demás.
            return if borroso { filas(r, radio) } else { Rect::default() };
        }
        let titulo = if i.activa { estilo.realce() } else { estilo.fondo() };
        if !lleno || titulo >> 24 != 255 || self.opacidad(i) < 255 {
            return Rect::default();
        }
        let borde = self.gestor.medidas.borde;
        filas(r.encoger(borde), (radio - borde).max(0))
    }

    /// Si entre el fondo y `r` hay alguna ventana (de las `n` primeras).
    fn hay_debajo(&self, n: usize, r: Rect) -> bool {
        // Sin contar sombras: la que caiga detrás se pierde en el desenfoque.
        self.items[..n].iter().any(|i| !i.rect.cruzar(&r).vacio())
    }
}

struct Trasero {
    id: u32,
    rect: Rect,
    pixeles: Vec<u32>,
    /// La imagen reducida de la que salieron: si no cambia, tampoco ellos.
    reducida: Vec<u32>,
    vale: bool,
    usado: bool,
}

pub struct Compositor {
    pub ancho: i32,
    pub alto: i32,
    lienzo: Vec<u32>,
    fondo: Vec<u32>,
    /// El fondo desenfocado (vacío si no se desenfoca).
    borroso: Vec<u32>,
    sombra: Sombra,
    desenfoque: Desenfoque,
    traseros: Vec<Trasero>,
}

fn pedir(n: usize) -> Option<Vec<u32>> {
    let mut v = Vec::new();
    v.try_reserve_exact(n).ok()?;
    v.resize(n, 0xff00_0000);
    Some(v)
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
            sombra: Sombra::default(),
            desenfoque: Desenfoque::default(),
            traseros: Vec::new(),
        };
        c.vestir(estilo);
        Some(c)
    }

    pub fn pixeles(&self) -> &[u32] {
        &self.lienzo
    }

    pub fn pantalla(&self) -> Rect {
        Rect::nuevo(0, 0, self.ancho, self.alto)
    }

    /// Calcula lo que depende del estilo: fondo, su desenfoque y la sombra.
    pub fn vestir(&mut self, estilo: &Estilo) {
        let todo = self.pantalla();
        if let Some(mut l) = Lienzo::nuevo(&mut self.fondo, self.ancho as u32, self.alto as u32, self.ancho as usize) {
            if estilo.degradado {
                l.degradado(todo, estilo.fondo_1 | 0xff00_0000, estilo.fondo_2 | 0xff00_0000, Sentido::Vertical);
            } else {
                l.poner(todo, estilo.fondo_1 | 0xff00_0000);
            }
        }
        if estilo.desenfoque {
            self.desenfoque.aplicar(&self.fondo, self.ancho as usize, todo, &mut self.borroso);
        } else {
            self.borroso = Vec::new();
        }
        self.sombra = Sombra::nueva(estilo.radio, SOMBRA, SOMBRA_ALFA);
        self.traseros.clear();
    }

    /// Antes de pintar: lo que se desenfoca sobre otras ventanas necesita que
    /// se rehaga entero si algo cambió en él.
    pub fn preparar(&mut self, escena: &Escena<'_>, danos: &mut Danos) {
        let pantalla = self.pantalla();
        // Lo que deja de desenfocarse se olvida: lo de abajo puede cambiar.
        self.traseros.iter_mut().for_each(|t| t.usado = false);
        let vivos = escena
            .items
            .iter()
            .enumerate()
            .filter(|(n, i)| escena.pide_fondo(i) && escena.hay_debajo(*n, i.rect))
            .map(|(_, i)| (i.id, i.rect))
            .chain(escena.menu.filter(|_| escena.estilo.desenfoque).map(|m| (DEL_MENU, m.rect)));
        for (id, rect) in vivos {
            let rect = rect.cruzar(&pantalla);
            let k = match self.traseros.iter().position(|t| t.id == id) {
                Some(k) => k,
                None => {
                    self.traseros.push(Trasero { id, rect, pixeles: Vec::new(), reducida: Vec::new(), vale: false, usado: true });
                    self.traseros.len() - 1
                }
            };
            let t = &mut self.traseros[k];
            t.usado = true;
            if t.rect != rect {
                (t.rect, t.vale) = (rect, false);
                t.reducida.clear();
            }
            // Cualquier daño dentro puede venir de abajo: se rehace.
            if danos.toca(rect) || !t.vale {
                t.vale = false;
                danos.agregar(rect);
            }
        }
        self.traseros.retain(|t| t.usado);
    }

    pub fn pintar(&mut self, escena: &Escena<'_>, danos: &Danos) {
        let (ancho, alto) = (self.ancho, self.alto);
        let Compositor { lienzo, fondo, borroso, sombra, desenfoque, traseros, .. } = self;
        let Some(mut l) = Lienzo::nuevo(lienzo, ancho as u32, alto as u32, ancho as usize) else { return };
        let mut taller = Taller { fondo, borroso, sombra, desenfoque, traseros };
        for &zona in danos.zonas() {
            l.recortar(zona);
            taller.zona(&mut l, escena);
        }
    }
}

struct Taller<'a> {
    fondo: &'a [u32],
    borroso: &'a [u32],
    sombra: &'a Sombra,
    desenfoque: &'a mut Desenfoque,
    traseros: &'a mut Vec<Trasero>,
}

/// De dónde salen los píxeles de una forma.
#[derive(Clone, Copy)]
enum Fuente<'a> {
    Color(u32),
    /// Una imagen puesta en `(x, y)` de la pantalla.
    Imagen { pixeles: &'a [u32], paso: usize, x: i32, y: i32, opaca: bool },
}

impl Fuente<'_> {
    /// Pone sobre `destino`, que empieza en `(x, y)`, con `alfa`.
    fn renglon(&self, destino: &mut [u32], x: i32, y: i32, alfa: u32) {
        match *self {
            Fuente::Color(c) => {
                if alfa >= 255 && c >> 24 == 255 {
                    destino.fill(c);
                } else {
                    tenir_renglon(destino, c, alfa);
                }
            }
            Fuente::Imagen { pixeles, paso, x: ix, y: iy, opaca } => {
                let i = (y - iy) as usize * paso + (x - ix) as usize;
                let origen = &pixeles[i..i + destino.len()];
                if alfa >= 255 && opaca {
                    destino.copy_from_slice(origen);
                } else {
                    mezclar_renglon(destino, origen, alfa);
                }
            }
        }
    }
}

/// Pinta la parte `zona` de una forma de esquinas redondas. `zona` tiene que
/// caber en la imagen de la fuente, si la hay.
fn pintar_forma(l: &mut Lienzo<'_>, zona: Rect, forma: Rect, radio: i32, fuente: Fuente<'_>, alfa: u32) {
    let dentro = zona.cruzar(&forma).cruzar(&l.recorte());
    if dentro.vacio() || alfa == 0 {
        return;
    }
    let radio = radio.min(forma.ancho / 2).min(forma.alto / 2).max(0);
    for y in dentro.y..dentro.abajo() {
        let Some((x0, p)) = l.renglon(y, dentro.x, dentro.ancho) else { continue };
        let fin = x0 + p.len() as i32;
        if radio == 0 || (y >= forma.y + radio && y < forma.abajo() - radio) {
            fuente.renglon(p, x0, y, alfa);
            continue;
        }
        // En las esquinas se cubre píxel a píxel; en medio, de una vez.
        let medio = ((forma.x + radio).clamp(x0, fin), (forma.derecha() - radio).clamp(x0, fin));
        let (izquierda, resto) = p.split_at_mut((medio.0 - x0) as usize);
        let (centro, derecha) = resto.split_at_mut((medio.1.max(medio.0) - medio.0) as usize);
        if !centro.is_empty() {
            fuente.renglon(centro, medio.0, y, alfa);
        }
        for (tramo, desde) in [(izquierda, x0), (derecha, medio.1.max(medio.0))] {
            for (i, d) in tramo.iter_mut().enumerate() {
                let x = desde + i as i32;
                let c = cobertura(&forma, radio, x, y) * alfa / 255;
                if c != 0 {
                    fuente.renglon(core::slice::from_mut(d), x, y, c);
                }
            }
        }
    }
}

/// Pinta el contenido del programa en `area`, recortado por `forma`.
fn pintar_contenido(l: &mut Lienzo<'_>, v: &Ventana, area: Rect, forma: Rect, radio: i32, estirar: bool, alfa: u32, relleno: u32) {
    let c = &v.contenido;
    let vacio = c.pixeles.is_empty() || c.ancho <= 0 || c.alto <= 0;
    if !vacio && estirar && (c.ancho, c.alto) != (area.ancho, area.alto) {
        // Vecino más próximo: solo mientras se abre o se cierra.
        let visto = area.cruzar(&l.recorte());
        let paso_x = (i64::from(c.ancho) << 16) / i64::from(area.ancho.max(1));
        for y in visto.y..visto.abajo() {
            let sy = (i64::from(y - area.y) * i64::from(c.alto) / i64::from(area.alto.max(1))) as usize;
            let Some(origen) = c.pixeles.get(sy * c.ancho as usize..(sy + 1) * c.ancho as usize) else { continue };
            let Some((x0, p)) = l.renglon(y, visto.x, visto.ancho) else { continue };
            let mut sx = i64::from(x0 - area.x) * paso_x;
            for (i, d) in p.iter_mut().enumerate() {
                let s = origen[((sx >> 16) as usize).min(origen.len() - 1)];
                let a = if radio == 0 { alfa } else { cobertura(&forma, radio, x0 + i as i32, y) * alfa / 255 };
                *d = mezclar_opaco(*d, s, a);
                sx += paso_x;
            }
        }
        return;
    }
    let (ancho, alto) = if vacio { (0, 0) } else { (c.ancho.min(area.ancho), c.alto.min(area.alto)) };
    let fuente = Fuente::Imagen { pixeles: &c.pixeles, paso: c.ancho.max(1) as usize, x: area.x, y: area.y, opaca: !c.translucido };
    pintar_forma(l, Rect::nuevo(area.x, area.y, ancho, alto), forma, radio, fuente, alfa);
    // Lo que el programa todavía no dibujó a este tamaño.
    let color = Fuente::Color(relleno);
    pintar_forma(l, Rect::nuevo(area.x + ancho, area.y, area.ancho - ancho, alto), forma, radio, color, alfa);
    pintar_forma(l, Rect::nuevo(area.x, area.y + alto, area.ancho, area.alto - alto), forma, radio, color, alfa);
}

impl Taller<'_> {
    fn zona(&mut self, l: &mut Lienzo<'_>, escena: &Escena<'_>) {
        let zona = l.recorte();
        // Lo que una ventana tapa por completo no se pinta debajo de ella,
        // salvo que haya un desenfoque por rehacer, que lee lo de sus vecinos.
        let ahorrar = !self.traseros.iter().any(|t| !t.vale && !t.rect.cruzar(&zona).vacio());
        self.fondo_visto(l, escena, zona, if ahorrar { 0 } else { escena.items.len() });

        for (n, item) in escena.items.iter().enumerate() {
            let visto = escena.alcance(item.rect).cruzar(&zona);
            if visto.vacio() {
                continue;
            }
            let borroso = !self.borroso.is_empty();
            if ahorrar && escena.items[n + 1..].iter().any(|s| escena.tapa(s, borroso).cruzar(&visto) == visto) {
                continue;
            }
            let Some(v) = escena.ventana(item) else { continue };
            if escena.estilo.crudo() {
                self.pagina(l, escena, item, v);
            } else {
                self.ventana(l, escena, n, item, v);
            }
        }
        if let Some(barra) = escena.barra
            && !barra.rect.cruzar(&zona).vacio()
        {
            if escena.estilo.desenfoque && !escena.hay_debajo(escena.items.len(), barra.rect) {
                self.fondo_borroso(l, barra.rect, barra.rect, 0, 255);
            }
            barra.pintar(l, escena.estilo);
        }
        for &(r, c) in escena.hijas {
            let r_visto = r.cruzar(&zona);
            if r_visto.vacio() || c.ancho != r.ancho || c.alto != r.alto || c.pixeles.len() != r.ancho as usize * r.alto as usize {
                continue;
            }
            let fuente = Fuente::Imagen { pixeles: &c.pixeles, paso: c.ancho.max(1) as usize, x: r.x, y: r.y, opaca: !c.translucido };
            pintar_forma(l, r, r, 0, fuente, 255);
        }
        if let Some(menu) = escena.menu
            && !escena.alcance(menu.rect).cruzar(&zona).vacio()
        {
            if escena.estilo.sombra {
                self.sombra.dibujar(l, menu.rect, CAIDA);
            }
            if escena.estilo.desenfoque {
                self.fondo_vivo(l, DEL_MENU, menu.rect, escena.estilo.radio, 255);
            }
            menu.pintar(l, escena.estilo);
        }
        if !escena.avisos.lista.is_empty() {
            let area = escena.gestor.medidas.area();
            for r in escena.avisos.rects(escena.estilo, area) {
                if escena.estilo.sombra {
                    self.sombra.dibujar(l, r, CAIDA);
                }
            }
            escena.avisos.pintar(l, escena.estilo, area);
        }
        if let Some((x, y, imagen)) = escena.puntero {
            let visto = Rect::nuevo(x, y, LADO as i32, LADO as i32).cruzar(&l.recorte());
            for fila in visto.y..visto.abajo() {
                let Some((x0, p)) = l.renglon(fila, visto.x, visto.ancho) else { continue };
                let i = (fila - y) as usize * LADO + (x0 - x) as usize;
                for (d, o) in p.iter_mut().zip(&imagen[i..]) {
                    if o >> 24 != 0 {
                        *d = *o;
                    }
                }
            }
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
        let pantalla = l.todo();
        let del_fondo = Fuente::Imagen { pixeles: self.fondo, paso: l.paso, x: 0, y: 0, opaca: true };
        pintar_forma(l, zona, pantalla, 0, del_fondo, 255);
    }

    /// El fondo desenfocado detrás de `forma`, cuando debajo no hay ventanas.
    fn fondo_borroso(&mut self, l: &mut Lienzo<'_>, zona: Rect, forma: Rect, radio: i32, alfa: u32) {
        if self.borroso.is_empty() {
            return;
        }
        let pantalla = l.todo();
        let fuente = Fuente::Imagen { pixeles: self.borroso, paso: l.paso, x: 0, y: 0, opaca: true };
        pintar_forma(l, zona.cruzar(&pantalla), forma, radio, fuente, alfa);
    }

    /// El desenfoque de lo que ya se dibujó bajo `forma`.
    fn fondo_vivo(&mut self, l: &mut Lienzo<'_>, id: u32, forma: Rect, radio: i32, alfa: u32) {
        let Some(t) = self.traseros.iter_mut().find(|t| t.id == id) else { return };
        if !t.vale {
            self.desenfoque.rehacer(l.pixeles, l.paso, t.rect, &mut t.reducida, &mut t.pixeles);
            t.vale = true;
        }
        if t.pixeles.len() == t.rect.ancho.max(0) as usize * t.rect.alto.max(0) as usize {
            let fuente = Fuente::Imagen { pixeles: &t.pixeles, paso: t.rect.ancho.max(1) as usize, x: t.rect.x, y: t.rect.y, opaca: true };
            pintar_forma(l, t.rect, forma, radio, fuente, alfa);
        }
    }

    fn ventana(&mut self, l: &mut Lienzo<'_>, escena: &Escena<'_>, n: usize, item: &Item, v: &Ventana) {
        let estilo = escena.estilo;
        let r = item.rect;
        let gestor = escena.gestor;
        let alfa = escena.opacidad(item);
        if v.completa || v.sin_marco {
            pintar_contenido(l, v, gestor.cliente(v, r), r, 0, item.estirar, item.alfa, estilo.fondo());
            return;
        }
        let radio = estilo.radio.min(r.ancho / 2).min(r.alto / 2);
        if estilo.sombra && item.alfa > 96 {
            self.sombra.dibujar(l, r, CAIDA);
        }
        if escena.pide_fondo(item) {
            if escena.hay_debajo(n, r) {
                self.fondo_vivo(l, item.id, r, radio, item.alfa);
            } else {
                self.fondo_borroso(l, r, r, radio, item.alfa);
            }
        }
        let borde = gestor.medidas.borde;
        let dentro = r.encoger(borde);
        let radio_dentro = (radio - borde).max(0);
        let titulo = gestor.titulo_de(v);
        let color_titulo = if item.activa { estilo.realce() } else { estilo.fondo() };
        let barra = Rect::nuevo(dentro.x, dentro.y, dentro.ancho, titulo.min(dentro.alto));
        pintar_forma(l, barra, dentro, radio_dentro, Fuente::Color(color_titulo), alfa);
        pintar_contenido(l, v, gestor.cliente(v, r), dentro, radio_dentro, item.estirar, alfa, estilo.fondo());
        let opaco = |c: u32| c & 0x00ff_ffff | ((c >> 24) * item.alfa.min(255) / 255) << 24;
        let (de, a) = if item.activa {
            (estilo.borde_activo, estilo.borde_activo_2)
        } else {
            (estilo.borde_inactivo, estilo.borde_inactivo)
        };
        l.marco_degradado(r, radio, borde, opaco(de), opaco(a));
        if titulo == 0 || item.alfa < 128 {
            return;
        }
        let antes = l.recortar(l.recorte().cruzar(&barra));
        let e = estilo.escala;
        let botones = gestor.botones(v, r);
        for (b, que) in botones {
            let (cx, cy) = (b.x + b.ancho / 2, b.y + b.alto / 2);
            let lado = 5 * e;
            let caja = Rect::nuevo(cx - lado, cy - lado, 2 * lado, 2 * lado);
            match que {
                Boton::Cerrar => l.redondo(caja, lado, estilo.error()),
                Boton::Completa => l.marco(caja, 2 * e, e.max(1) + 1, estilo.acento()),
                Boton::Flotar => l.marco(caja, lado, e.max(1) + 1, estilo.tenue()),
            }
        }
        let izquierda = dentro.x + 10;
        let fin = botones[2].0.x - 6;
        let ancho = ancho_texto(&v.titulo, e).min(fin - izquierda);
        if ancho > 0 {
            let x = (r.x + (r.ancho - ancho) / 2).clamp(izquierda, fin - ancho);
            let color = if item.activa { estilo.texto() } else { estilo.tenue() };
            l.renglon_de_texto(Rect::nuevo(x, barra.y, ancho, titulo), &v.titulo, e, color);
        }
        l.recortar(antes);
    }

    /// Una ventana del estilo crudo: una tabla con su título y sus enlaces.
    fn pagina(&mut self, l: &mut Lienzo<'_>, escena: &Escena<'_>, item: &Item, v: &Ventana) {
        let estilo = escena.estilo;
        let gestor = escena.gestor;
        let r = item.rect;
        let area = gestor.cliente(v, r);
        if v.completa || v.sin_marco {
            pintar_contenido(l, v, area, r, 0, false, 255, estilo.fondo());
            return;
        }
        l.poner(r, estilo.fondo());
        l.marco(r, 0, 1, 0xff80_8080);
        l.marco(r.encoger(1), 0, 1, 0xffc0_c0c0);
        let titulo = gestor.titulo_de(v);
        let botones = gestor.botones(v, r);
        for (b, que) in botones {
            let texto = match que {
                Boton::Cerrar => "[cerrar]",
                Boton::Completa => "[completa]",
                Boton::Flotar => "[flotar]",
            };
            paneles::enlace(l, Rect::nuevo(b.x - 3, b.y, b.ancho, b.alto), texto, estilo.escala);
        }
        let e = estilo.escala;
        let ancho = botones[2].0.x - r.x - 16;
        if ancho > 0 && titulo > 0 {
            let fila = Rect::nuevo(r.x + 8, r.y + 2 + (titulo - alto_texto(e)) / 2, ancho, alto_texto(e));
            // La del foco lleva la marca de una lista.
            let x = if item.activa { l.texto(fila.x, fila.y, "• ", e, estilo.texto()) } else { fila.x };
            l.renglon_de_texto(Rect::nuevo(x, fila.y, fila.derecha() - x, fila.alto), &v.titulo, e, estilo.texto());
        }
        l.poner(Rect::nuevo(r.x + 2, area.y - 1, r.ancho - 4, 1), 0xff80_8080);
        pintar_contenido(l, v, area, r, 0, false, 255, estilo.fondo());
    }
}
