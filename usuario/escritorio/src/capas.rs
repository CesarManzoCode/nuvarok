//! Las capas: barras, paneles, avisos, widgets y bloqueo. Cada una trae su
//! imagen ya pintada y aquí se guardan su lugar, su nivel, sus reglas y su
//! entrada y salida; quien las compone es `compositor`.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use dibujo::Rect;
use entorno::ajustes::Ajustes;

use crate::animaciones::{Animacion, Animaciones, Estilo, entre, entre_rects};
use crate::dano::DanosDelPlano;
use crate::gestor::Contenido;

/// Dónde va respecto de las ventanas, de atrás hacia delante.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Nivel {
    Fondo,
    /// Sobre el fondo y bajo las ventanas.
    Abajo,
    /// Sobre las ventanas; una a pantalla completa la tapa.
    Arriba,
    /// Sobre todo, también la pantalla completa.
    Encima,
    Bloqueo,
}

pub struct Capa {
    /// P desde 1<<32, L desde 2<<32, E desde 3<<32.
    pub id: u64,
    /// Como `barra.principal`: con él la hallan las reglas `[capa.…]`.
    pub nombre: String,
    /// La pantalla donde se ve (la 0 es la principal). No se sale de ella.
    pub vista: usize,
    pub nivel: Nivel,
    /// En el plano; mide lo que `contenido`.
    pub rect: Rect,
    /// ARGB sin premultiplicar, con su sombra ya pintada.
    pub contenido: Contenido,
    /// De 0 a 255.
    pub opacidad: u32,
    /// Difuminar lo que se ve detrás.
    pub desenfoque: bool,
    /// Atiende el ratón.
    pub entrada: bool,
}

/// Lo que las reglas dicen de una capa.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reglada {
    /// De 0 a 255, por la de la capa.
    pub opacidad: u32,
    pub desenfoque: Option<bool>,
    /// Alfa (0 a 255) desde el que se difumina lo de detrás.
    pub minimo: u32,
    /// El difuminado es del fondo, sin lo que haya en medio.
    pub del_fondo: bool,
    pub animar: bool,
    /// Alfa del negro que se pone detrás, en toda la pantalla.
    pub oscurecer: u32,
    pub orden: i32,
}

impl Reglada {
    const NADA: Reglada =
        Reglada { opacidad: 255, desenfoque: None, minimo: 51, del_fondo: false, animar: true, oscurecer: 0, orden: 0 };
}

struct Regla {
    /// Nombres de capas; `*` al final vale por lo que siga.
    para: Vec<String>,
    opacidad: Option<u32>,
    desenfoque: Option<bool>,
    minimo: Option<u32>,
    del_fondo: Option<bool>,
    animar: Option<bool>,
    oscurecer: Option<u32>,
    orden: Option<i32>,
}

/// Las de abrir y cerrar; sin poner, de golpe.
#[derive(Clone, Default)]
struct Movimientos {
    abrir: Option<Rc<Animacion>>,
    cerrar: Option<Rc<Animacion>>,
    aparecer: Option<Rc<Animacion>>,
    desaparecer: Option<Rc<Animacion>>,
}

/// Una cantidad (65536 = puesta del todo) en camino.
struct Tramo {
    valor: i32,
    desde: i32,
    hasta: i32,
    inicio: u64,
    con: Option<Rc<Animacion>>,
}

impl Tramo {
    fn nuevo(desde: i32, hasta: i32, inicio: u64, con: Option<Rc<Animacion>>) -> Tramo {
        let valor = if con.is_some() { desde } else { hasta };
        Tramo { valor, desde, hasta, inicio, con }
    }

    /// `true` si sigue.
    fn avanzar(&mut self, ahora: u64) -> bool {
        let Some(m) = &self.con else { return false };
        let (p, llego) = m.progreso(self.inicio, ahora);
        if llego {
            (self.valor, self.con) = (self.hasta, None);
            return false;
        }
        self.valor = entre(self.desde, self.hasta, p);
        true
    }
}

pub struct Puesta {
    pub capa: Capa,
    pub regla: Reglada,
    mover: Tramo,
    fundir: Tramo,
    como: Estilo,
    /// Ya se quitó: solo termina de salir.
    yendose: bool,
    /// Dónde se ve y con qué alfa, contando su opacidad y su regla.
    pub visto: Rect,
    pub alfa: u32,
}

impl Puesta {
    pub fn desenfoca(&self) -> bool {
        self.regla.desenfoque.unwrap_or(self.capa.desenfoque) && self.capa.contenido.translucido
    }

    /// Ya terminó de entrar y no se está yendo.
    pub fn quieta(&self) -> bool {
        !self.yendose && self.mover.con.is_none() && self.fundir.con.is_none()
    }

    /// El alfa del negro que pone detrás.
    pub fn oscurece(&self) -> u32 {
        self.regla.oscurecer * self.fundir.valor.clamp(0, 65536) as u32 / 65536
    }

    /// Lo que deja escrito entero sin leer lo de debajo.
    pub fn tapa(&self) -> Rect {
        let c = &self.capa.contenido;
        let entera = !c.translucido && self.alfa >= 255 && (c.ancho, c.alto) == (self.visto.ancho, self.visto.alto);
        if entera { self.visto } else { Rect::default() }
    }

    fn situar(&mut self, pantalla: Rect) {
        let r = self.capa.rect;
        self.visto = if self.mover.valor == 65536 { r } else { entre_rects(self.como.orilla(r, pantalla), r, self.mover.valor) };
        let fundido = self.fundir.valor.clamp(0, 65536) as u32;
        self.alfa = self.capa.opacidad.min(255) * self.regla.opacidad / 255 * fundido / 65536;
    }
}

#[derive(Default)]
pub struct Capas {
    /// De atrás hacia delante.
    puestas: Vec<Puesta>,
    reglas: Vec<Regla>,
    movimientos: Movimientos,
    /// Dónde está cada pantalla y si la llena una ventana.
    pantallas: Vec<(Rect, bool)>,
}

/// Una capa sale de la orilla más cercana si su animación no dice otra cosa.
fn como(a: &Option<Rc<Animacion>>) -> Estilo {
    a.as_ref().map_or(Estilo::Fundir, |a| a.estilo.unwrap_or(Estilo::Deslizar(None)))
}

fn casa(patron: &str, nombre: &str) -> bool {
    match patron.strip_suffix('*') {
        Some(p) => nombre.starts_with(p),
        None => nombre == patron,
    }
}

impl Capas {
    /// Lee `[capa.…]` y se queda con las animaciones de entrada y de salida.
    pub fn configurar(&mut self, a: &Ajustes, animaciones: &Animaciones, danos: &mut DanosDelPlano) {
        self.movimientos = Movimientos {
            abrir: animaciones.para("capa_abrir"),
            cerrar: animaciones.para("capa_cerrar"),
            aparecer: animaciones.para("fundido_capa_abrir"),
            desaparecer: animaciones.para("fundido_capa_cerrar"),
        };
        self.reglas.clear();
        for nombre in a.objetos("capa") {
            let o = a.objeto("capa", nombre, "");
            let si = |clave: &str| match o.texto(clave) {
                Some("si") => Some(true),
                Some("no") => Some(false),
                _ => None,
            };
            let numero = |clave: &str, menor: i64, mayor: i64| {
                o.texto(clave).and_then(|v| v.parse::<i64>().ok()).map(|v| v.clamp(menor, mayor))
            };
            let parte = |clave: &str| numero(clave, 0, 100).map(|v| (v * 255 / 100) as u32);
            // Sin decir a cuáles, es la que se llama como la regla.
            let para: Vec<String> = o
                .texto("para")
                .filter(|p| !p.trim().is_empty())
                .unwrap_or(nombre)
                .split(',')
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(String::from)
                .collect();
            self.reglas.push(Regla {
                para,
                opacidad: parte("opacidad"),
                desenfoque: si("desenfoque"),
                minimo: parte("desenfoque_minimo"),
                del_fondo: si("desenfoque_del_fondo"),
                animar: si("animar"),
                oscurecer: parte("oscurecer_detras"),
                orden: numero("orden", -1000, 1000).map(|v| v as i32),
            });
        }
        for i in 0..self.puestas.len() {
            self.ensuciar(i, danos);
            let regla = self.regla_de(&self.puestas[i].capa.nombre);
            self.puestas[i].regla = regla;
            let pantalla = self.pantalla(self.puestas[i].capa.vista);
            self.puestas[i].situar(pantalla);
            self.ensuciar(i, danos);
        }
        self.ordenar();
    }

    /// Dónde está cada pantalla y si la llena una ventana: entonces lo de
    /// `Arriba` no se ve ahí.
    pub fn poner_pantallas(&mut self, pantallas: impl Iterator<Item = (Rect, bool)>, danos: &mut DanosDelPlano) {
        let antes = self.pantallas.len();
        let mut n = 0;
        for (i, p) in pantallas.enumerate() {
            n = i + 1;
            match self.pantallas.get_mut(i) {
                Some(v) if *v == p => {}
                Some(v) => {
                    *v = p;
                    danos.agregar(p.0);
                }
                None => {
                    self.pantallas.push(p);
                    danos.agregar(p.0);
                }
            }
        }
        if n != antes {
            self.pantallas.truncate(n);
        }
    }

    fn pantalla(&self, vista: usize) -> Rect {
        self.pantallas.get(vista).map_or(Rect::default(), |p| p.0)
    }

    fn regla_de(&self, nombre: &str) -> Reglada {
        let mut r = Reglada::NADA;
        for x in self.reglas.iter().filter(|x| x.para.iter().any(|p| casa(p, nombre))) {
            r.opacidad = x.opacidad.unwrap_or(r.opacidad);
            r.desenfoque = x.desenfoque.or(r.desenfoque);
            r.minimo = x.minimo.unwrap_or(r.minimo);
            r.del_fondo = x.del_fondo.unwrap_or(r.del_fondo);
            r.animar = x.animar.unwrap_or(r.animar);
            r.oscurecer = x.oscurecer.unwrap_or(r.oscurecer);
            r.orden = x.orden.unwrap_or(r.orden);
        }
        r
    }

    /// El orden entre las del mismo nivel es el de llegada (la ordenación es estable).
    fn ordenar(&mut self) {
        self.puestas.sort_by_key(|p| (p.capa.nivel, p.regla.orden));
    }

    fn ensuciar(&self, i: usize, danos: &mut DanosDelPlano) {
        let p = &self.puestas[i];
        danos.agregar(p.visto);
        if p.regla.oscurecer != 0 {
            danos.agregar(self.pantalla(p.capa.vista));
        }
    }

    fn lugar(&self, id: u64) -> Option<usize> {
        self.puestas.iter().position(|p| p.capa.id == id)
    }

    /// Nueva, o la reemplaza si ya está. `ahora`, en nanosegundos.
    pub fn poner(&mut self, mut c: Capa, danos: &mut DanosDelPlano, ahora: u64) {
        let regla = self.regla_de(&c.nombre);
        let pantalla = self.pantalla(c.vista);
        let i = match self.lugar(c.id) {
            Some(i) => {
                self.ensuciar(i, danos);
                let p = &mut self.puestas[i];
                // Para la gráfica sigue siendo la misma imagen.
                let mut antes = core::mem::take(&mut p.capa.contenido);
                antes.cambiar_por(core::mem::take(&mut c.contenido));
                c.contenido = antes;
                (p.capa, p.regla) = (c, regla);
                if core::mem::take(&mut p.yendose) {
                    let m = if regla.animar { self.movimientos.clone() } else { Movimientos::default() };
                    p.como = como(&m.abrir);
                    p.mover = Tramo::nuevo(p.mover.valor, 65536, ahora, m.abrir);
                    p.fundir = Tramo::nuevo(p.fundir.valor, 65536, ahora, m.aparecer);
                }
                i
            }
            None => {
                let m = if regla.animar { self.movimientos.clone() } else { Movimientos::default() };
                self.puestas.push(Puesta {
                    capa: c,
                    regla,
                    como: como(&m.abrir),
                    mover: Tramo::nuevo(0, 65536, ahora, m.abrir),
                    fundir: Tramo::nuevo(0, 65536, ahora, m.aparecer),
                    yendose: false,
                    visto: Rect::default(),
                    alfa: 0,
                });
                self.puestas.len() - 1
            }
        };
        self.puestas[i].situar(pantalla);
        self.ensuciar(i, danos);
        self.ordenar();
    }

    /// `f` cambia la imagen y da lo que cambió, desde la esquina de la capa.
    pub fn repintar(&mut self, id: u64, danos: &mut DanosDelPlano, f: impl FnOnce(&mut Contenido) -> Rect) {
        let Some(p) = self.puestas.iter_mut().find(|p| p.capa.id == id) else { return };
        let r = f(&mut p.capa.contenido);
        p.capa.contenido.marca.ensuciar(r);
        let v = p.visto;
        if (v.ancho, v.alto) != (p.capa.rect.ancho, p.capa.rect.alto) {
            danos.agregar(v);
        } else if !r.vacio() {
            danos.agregar_de(id, Rect::nuevo(v.x + r.x, v.y + r.y, r.ancho, r.alto).cruzar(&v));
        }
    }

    pub fn quitar(&mut self, id: u64, danos: &mut DanosDelPlano, ahora: u64) {
        let Some(i) = self.lugar(id) else { return };
        self.ensuciar(i, danos);
        let m = self.movimientos.clone();
        let p = &mut self.puestas[i];
        if p.yendose {
            return;
        }
        let anima = p.regla.animar && (m.cerrar.is_some() || m.desaparecer.is_some());
        // Lo que tapa una sesión bloqueada no se queda a medias.
        if !anima || p.capa.nivel == Nivel::Bloqueo {
            self.puestas.remove(i);
            return;
        }
        p.yendose = true;
        p.como = como(&m.cerrar);
        // Con una sola de las dos, la otra parte se queda como está.
        if m.cerrar.is_some() {
            p.mover = Tramo::nuevo(p.mover.valor, 0, ahora, m.cerrar);
        }
        if m.desaparecer.is_some() {
            p.fundir = Tramo::nuevo(p.fundir.valor, 0, ahora, m.desaparecer);
        }
    }

    /// Adelanta las entradas y salidas; `true` si alguna sigue.
    pub fn animar(&mut self, ahora: u64, danos: &mut DanosDelPlano) -> bool {
        let mut sigue = false;
        let mut i = 0;
        while i < self.puestas.len() {
            let p = &self.puestas[i];
            if p.mover.con.is_none() && p.fundir.con.is_none() && !p.yendose {
                i += 1;
                continue;
            }
            self.ensuciar(i, danos);
            let pantalla = self.pantalla(p.capa.vista);
            let p = &mut self.puestas[i];
            let mueve = p.mover.avanzar(ahora);
            let funde = p.fundir.avanzar(ahora);
            if p.yendose && !mueve && !funde {
                self.puestas.remove(i);
                continue;
            }
            p.situar(pantalla);
            self.ensuciar(i, danos);
            sigue |= mueve || funde;
            i += 1;
        }
        sigue
    }

    /// Dónde está, sin contar su animación.
    pub fn rect(&self, id: u64) -> Option<Rect> {
        self.puestas.iter().find(|p| p.capa.id == id && !p.yendose).map(|p| p.capa.rect)
    }

    /// La de más arriba con `entrada` en ese punto del plano, y el punto desde su
    /// esquina. `sobre_ventanas`: solo las que van sobre las ventanas; si no, solo
    /// las que van debajo.
    pub fn golpe(&self, x: i32, y: i32, sobre_ventanas: bool) -> Option<(u64, i32, i32)> {
        self.puestas
            .iter()
            .rev()
            .filter(|p| p.capa.entrada && !p.yendose && (p.capa.nivel >= Nivel::Arriba) == sobre_ventanas)
            .filter(|p| self.a_la_vista(p) && p.capa.rect.contiene(x, y))
            .map(|p| (p.capa.id, x - p.capa.rect.x, y - p.capa.rect.y))
            .next()
    }

    fn a_la_vista(&self, p: &Puesta) -> bool {
        let Some((_, llena)) = self.pantallas.get(p.capa.vista) else { return false };
        !(*llena && p.capa.nivel == Nivel::Arriba)
    }

    /// Las de una pantalla en esos niveles, de atrás hacia delante.
    pub fn de(&self, vista: usize, niveles: core::ops::RangeInclusive<Nivel>) -> impl Iterator<Item = &Puesta> {
        self.puestas
            .iter()
            .filter(move |p| p.capa.vista == vista && niveles.contains(&p.capa.nivel) && p.alfa != 0 && self.a_la_vista(p))
    }

    pub fn vacias(&self) -> bool {
        self.puestas.is_empty()
    }
}
