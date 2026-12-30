//! Las barras: cuáles hay, qué módulos lleva cada una, cómo se ven, qué hace
//! el ratón en ellas y lo que hay que pedirle al escritorio. Aquí no se habla
//! con ningún servicio: eso lo hace `principal::barra`.

pub mod datos;
pub mod formato;
pub mod iconos;
pub mod modulos;
pub mod tarjeta;

use alloc::rc::Rc;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use aspecto::arbol::{Nodo, Vista};
use aspecto::{Caja, Recursos};
use dibujo::{Lienzo, Rect};
use entorno::ajustes::Ajustes;

use crate::atajos::Accion;
use crate::capas::Nivel;
use crate::gestor::Contenido;

use datos::Orden;
use modulos::{Contexto, Modulo, Tipo, pieza};
use tarjeta::Clase;

/// Las capas de las barras y sus tarjetas.
pub const PRIMERA_CAPA: u64 = 1 << 32;
const MAX_BARRAS: usize = 16;
const MAX_MODULOS: usize = 96;
/// Lado de los trozos en que se busca lo que cambió de una imagen.
const TROZO: usize = 32;
/// Cuánto se deja el ratón quieto para el texto emergente.
const ESPERA_EMERGENTE: u64 = 600_000_000;
/// Cuánto aguanta una tarjeta después de salir de ella.
const ESPERA_CIERRE: u64 = 500_000_000;
const DOBLE_CLIC: u64 = 400_000_000;
const CLAVE_ZONA: u64 = 0xffff_fff0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lado {
    Arriba,
    Abajo,
    Izquierda,
    Derecha,
}

impl Lado {
    pub fn vertical(self) -> bool {
        matches!(self, Lado::Izquierda | Lado::Derecha)
    }
}

/// Los botones como llegan (`usb::boton` y los laterales).
pub mod boton {
    pub const IZQUIERDO: u32 = 1;
    pub const DERECHO: u32 = 2;
    pub const MEDIO: u32 = 4;
    pub const ATRAS: u32 = 8;
    pub const ADELANTE: u32 = 16;
}

/// Lo que el escritorio tiene que hacer por las barras.
pub enum Efecto {
    Accion(Accion),
    /// Una acción escrita en la configuración.
    Texto(String),
    Fijar(&'static str, String),
    Equipo(Orden),
    Abrir(&'static str),
    /// Enfocar o traer de minimizada.
    Ventana(u32),
    Cerrar(u32),
    Llevar(u32, usize),
}

pub enum Raton {
    Mover,
    Apretar(u32),
    Soltar(u32),
    /// Positivo hacia arriba.
    Rueda(i32),
    Salir,
}

pub struct Barra {
    pub nombre: String,
    pub lado: Lado,
    pub pantalla: usize,
    pub id: u64,
    zonas: [Vec<usize>; 3],
    vista: Vista,
    /// Dónde quedó, en el plano; vacío si no está puesta.
    pub rect: Rect,
    /// Con el ratón encima se asoma la que se oculta.
    asomada: bool,
    esconder_en: u64,
    /// Lo que ocupa a la vista, para reservarlo.
    grosor: i32,
    pub reservar: bool,
    pub nivel: Nivel,
    pub entrada: bool,
    /// Con qué se armó: su árbol, su pantalla y si quedó escondida.
    compuesta: Option<(Nodo, Rect, bool)>,
    encima: u64,
}

pub struct Tarjeta {
    pub barra: u64,
    modulo: usize,
    clase: Clase,
    vista: Vista,
    pub id: u64,
    pub rect: Rect,
    /// Cuándo se cierra si el ratón no vuelve (`u64::MAX`: no).
    cerrar_en: u64,
    pub puesta: bool,
    nivel_menu: bool,
    /// Con qué se armó: su árbol y su pantalla.
    compuesta: Option<(Nodo, Rect)>,
}

impl Barra {
    /// Escondida no hay nada que mover ni que pintar.
    fn a_la_vista(&self) -> bool {
        self.compuesta.as_ref().is_some_and(|c| !c.2)
    }
}

/// Qué hacer con la capa.
pub enum Cambio {
    Nada,
    Poner(Contenido),
    /// La misma capa en el mismo sitio con otra imagen (`diferencias`).
    Repintar(Contenido),
    Quitar,
}

/// Dónde difieren dos imágenes, por trozos de su lado más largo: lo que cambia en
/// las dos puntas de una barra son dos zonas, no la barra entera.
pub fn diferencias(a: &Contenido, b: &Contenido) -> Vec<Rect> {
    if (a.ancho, a.alto, a.pixeles.len()) != (b.ancho, b.alto, b.pixeles.len()) {
        return alloc::vec![Rect::nuevo(0, 0, b.ancho, b.alto)];
    }
    let acostada = b.ancho >= b.alto;
    let ancho = b.ancho.max(1) as usize;
    let mut trozos = alloc::vec![Rect::default(); b.ancho.max(b.alto).max(0) as usize / TROZO + 1];
    for (y, (f, g)) in a.pixeles.chunks(ancho).zip(b.pixeles.chunks(ancho)).enumerate() {
        if f == g {
            continue;
        }
        for (k, (f, g)) in f.chunks(TROZO).zip(g.chunks(TROZO)).enumerate() {
            let Some(desde) = f.iter().zip(g).position(|(p, q)| p != q) else { continue };
            let hasta = f.iter().zip(g).rposition(|(p, q)| p != q).unwrap_or(desde);
            let r = Rect::nuevo((k * TROZO + desde) as i32, y as i32, (hasta - desde) as i32 + 1, 1);
            if let Some(t) = trozos.get_mut(if acostada { k } else { y / TROZO }) {
                *t = t.unir(&r);
            }
        }
    }
    let mut zonas: Vec<Rect> = Vec::new();
    for t in trozos.into_iter().filter(|t| !t.vacio()) {
        match zonas.last_mut() {
            Some(z) if (if acostada { t.x - z.derecha() } else { t.y - z.abajo() }) < TROZO as i32 => *z = z.unir(&t),
            _ => zonas.push(t),
        }
    }
    zonas
}

#[derive(Default)]
pub struct Barras {
    pub barras: Vec<Barra>,
    pub modulos: Vec<Modulo>,
    pub tarjeta: Option<Tarjeta>,
    /// Escondidas o mostradas por una acción, y el modo cambiado.
    a_mano: Vec<(String, Option<bool>, Option<String>)>,
    siguiente_id: u64,
    /// Capas que ya no tienen barra.
    pub sobran: Vec<u64>,
    /// Lo apretado: barra, clave y botón.
    apretado: Option<(u64, u64, u32)>,
    ultimo_clic: (u64, u64),
    emergente_en: Option<(u64, u64, u64)>,
    /// Hay que volver a armarlas.
    pub sucio: bool,
}

/// Lo que se sabe de la pantalla al armar una barra.
pub struct Lienzos<'a> {
    pub recursos: &'a mut Recursos,
    /// Centésimas.
    pub escala: i32,
    pub ahora: u64,
}

impl Barras {
    /// Si hay alguna: sin ninguna no se pide nada.
    pub fn hay(&self) -> bool {
        !self.barras.is_empty()
    }

    pub fn configurar(&mut self, a: &Ajustes, pantallas: usize) {
        let mut viejas = core::mem::take(&mut self.barras);
        let mut modulos_viejos = core::mem::take(&mut self.modulos);
        self.sobran.extend(self.tarjeta.take().map(|t| t.id));
        (self.apretado, self.emergente_en) = (None, None);
        let mut nombres = alloc::vec!["principal"];
        nombres.extend(a.objetos("barra").into_iter().filter(|n| *n != "principal"));
        for nombre in nombres.into_iter().take(MAX_BARRAS) {
            let o = a.objeto("barra", nombre, "");
            let (mostrada, modo) = self.a_mano.iter().find(|x| x.0 == nombre).map_or((None, None), |x| (x.1, x.2.clone()));
            let modo = modo.unwrap_or_else(|| String::from(o.texto("modo").unwrap_or("normal")));
            let lado = match o.texto("lado") {
                Some("abajo") => Lado::Abajo,
                Some("izquierda") => Lado::Izquierda,
                Some("derecha") => Lado::Derecha,
                Some("no") => continue,
                _ => Lado::Arriba,
            };
            if !mostrada.unwrap_or_else(|| o.si("activa", true)) || modo == "invisible" {
                continue;
            }
            let de: Vec<usize> = match o.texto("monitor").unwrap_or("principal") {
                "todos" => (0..pantallas).collect(),
                n => {
                    let i = n.parse::<usize>().map_or(0, |n| n.saturating_sub(1));
                    if i < pantallas { alloc::vec![i] } else { Vec::new() }
                }
            };
            let partes = o.texto("partes").unwrap_or("espacios,titulo,estado,reloj");
            for pantalla in de {
                if self.barras.len() >= MAX_BARRAS {
                    break;
                }
                let zonas = ["inicio", "centro", "fin"].map(|z| {
                    o.texto(z)
                        .unwrap_or("")
                        .split(',')
                        .map(str::trim)
                        .filter(|n| !n.is_empty())
                        // `partes` quita las de siempre.
                        .filter(|n| !["espacios", "titulo", "estado", "reloj"].contains(n) || partes.split(',').any(|p| p.trim() == *n))
                        .filter_map(|n| self.modulo(n, a, &mut modulos_viejos, 0))
                        .collect::<Vec<_>>()
                });
                let previa = viejas.iter().position(|b| b.nombre == nombre && b.pantalla == pantalla);
                let previa = previa.map(|i| viejas.swap_remove(i));
                let id = previa.as_ref().map_or_else(|| self.capa_nueva(), |b| b.id);
                let oculta = modo == "oculta";
                let superpuesta = modo == "superpuesta";
                self.barras.push(Barra {
                    nombre: String::from(nombre),
                    lado,
                    pantalla,
                    id,
                    zonas,
                    vista: Vista::default(),
                    rect: previa.as_ref().map_or_else(Rect::default, |b| b.rect),
                    asomada: previa.as_ref().is_some_and(|b| b.asomada),
                    esconder_en: u64::MAX,
                    grosor: 0,
                    reservar: o.si("reservar", true) && !superpuesta && !oculta && o.texto("ocultar").unwrap_or("no") == "no",
                    nivel: match o.texto("nivel") {
                        _ if superpuesta => Nivel::Encima,
                        Some("fondo") => Nivel::Fondo,
                        Some("abajo") => Nivel::Abajo,
                        Some("encima") => Nivel::Encima,
                        _ => Nivel::Arriba,
                    },
                    entrada: !superpuesta,
                    compuesta: None,
                    encima: 0,
                });
            }
        }
        self.sobran.extend(viejas.iter().map(|b| b.id));
        self.sucio = true;
    }

    fn capa_nueva(&mut self) -> u64 {
        self.siguiente_id += 1;
        PRIMERA_CAPA + self.siguiente_id
    }

    /// El índice del módulo `nombre`, creándolo (y los de su grupo).
    fn modulo(&mut self, nombre: &str, a: &Ajustes, viejos: &mut Vec<Modulo>, hondo: u32) -> Option<usize> {
        if let Some(i) = self.modulos.iter().position(|m| m.nombre == nombre) {
            return Some(i);
        }
        if self.modulos.len() >= MAX_MODULOS {
            return None;
        }
        let mut nuevo = Modulo::nuevo(nombre, a)?;
        if let Some(i) = viejos.iter().position(|m| m.nombre == nombre && m.tipo == nuevo.tipo) {
            let viejo = viejos.swap_remove(i);
            (nuevo.alterno, nuevo.zona, nuevo.propio, nuevo.historia) = (viejo.alterno, viejo.zona, viejo.propio, viejo.historia);
        }
        let grupo = nuevo.tipo == Tipo::Grupo;
        self.modulos.push(nuevo);
        let i = self.modulos.len() - 1;
        if grupo && hondo < 3 {
            for n in modulos::lista(a, nombre, "modulos") {
                self.modulo(n, a, viejos, hondo + 1);
            }
        }
        Some(i)
    }

    /// Las fuentes que piden los módulos puestos.
    pub fn fuentes(&self, a: &Ajustes) -> u32 {
        self.modulos.iter().fold(0, |f, m| f | m.fuentes(a))
    }

    fn arbol(&self, b: &Barra, c: &Contexto<'_>, junto: bool) -> Nodo {
        let vertical = b.lado.vertical();
        let separacion = c.ajustes.objeto("barra", &b.nombre, "").entero("separacion", 2).clamp(0, 256) as i32;
        let zona = |z: usize, nombre: &str| {
            let hijos = b.zonas[z].iter().filter_map(|&i| modulos::nodo(&self.modulos, i, c, vertical, 0)).collect();
            let mut n = Nodo::caja("zona", nombre, hijos);
            let propia = c.ajustes.objeto("zona", nombre, "").entero("separacion", i64::from(separacion));
            (n.clave, n.vertical, n.separacion) = (CLAVE_ZONA + z as u64, vertical, propia.clamp(0, 256) as i32);
            n
        };
        let (inicio, centro, fin) = (zona(0, "inicio"), zona(1, "centro"), zona(2, "fin"));
        let hueco = || Nodo { crece: true, ..Nodo::caja("hueco", "", Vec::new()) };
        let linea = |hijos: Vec<Nodo>| Nodo { vertical, crece: true, ..Nodo::caja("hueco", "", hijos) };
        let mut raiz = Nodo::caja("barra", &b.nombre, Vec::new());
        raiz.crece = true;
        raiz.vertical = vertical;
        if junto {
            raiz.hijos = alloc::vec![inicio, hueco(), centro, hueco(), fin];
        } else {
            // El centro queda en el centro de la pantalla, mida lo que midan
            // las orillas.
            raiz.encimar = true;
            raiz.hijos = alloc::vec![
                linea(alloc::vec![inicio, hueco()]),
                linea(alloc::vec![hueco(), centro, hueco()]),
                linea(alloc::vec![hueco(), fin]),
            ];
        }
        raiz
    }

    /// Vuelve a armar la barra `i` sobre `pantalla` y dice qué hacer con su capa.
    pub fn componer(&mut self, i: usize, c: &Contexto<'_>, pantalla: Rect, l: &mut Lienzos<'_>) -> Cambio {
        let b = &self.barras[i];
        let a = c.ajustes;
        let o = a.objeto("barra", &b.nombre, "");
        let contenido_propio = o.texto("largo") == Some("contenido");
        let ocultar = o.texto("ocultar").unwrap_or("no");
        let modo = self.a_mano.iter().find(|x| x.0 == b.nombre).and_then(|x| x.2.as_deref()).or_else(|| o.texto("modo"));
        let tapada = ocultar == "ventanas" && c.mundo.ventanas.iter().any(|w| w.espacio == c.mundo.actual && !w.minimizada);
        let oculta = (modo == Some("oculta") || ocultar == "sola" || tapada) && !b.asomada && self.tarjeta.as_ref().is_none_or(|t| t.barra != b.id);
        let arbol = self.arbol(b, c, contenido_propio);
        let previa = b.compuesta.as_ref().filter(|p| (p.1, p.2) == (pantalla, oculta));
        if previa.is_some_and(|p| p.0 == arbol) {
            return Cambio::Nada;
        }
        let antes = previa.map(|_| b.rect);
        let mut b_vista = core::mem::take(&mut self.barras[i].vista);
        let b = &self.barras[i];
        let o = a.objeto("barra", &b.nombre, "");
        let caja = Caja::de(&o, l.escala, l.recursos);
        let px = |n: i64| (n * i64::from(l.escala) / 100).clamp(0, 16384) as i32;
        let vertical = b.lado.vertical();
        let grosor = px(o.entero("grosor", 32).clamp(16, 256));
        let (margen_cruz, margen_largo) = {
            let m = caja.margen;
            if vertical { (m[1] + m[3], m[0] + m[2]) } else { (m[0] + m[2], m[1] + m[3]) }
        };
        let toda = if vertical { pantalla.alto } else { pantalla.ancho };
        let hueco = |largo: i32| if vertical { (grosor + margen_cruz, largo) } else { (largo, grosor + margen_cruz) };
        let de_largo = |v: (i32, i32)| if vertical { v.1 } else { v.0 };
        let largo = match o.texto("largo").unwrap_or("completo") {
            "completo" => toda,
            "contenido" => {
                let mut raiz = arbol.clone();
                raiz.crece = false;
                raiz.hijos.retain(|h| h.tipo == "zona");
                let ms = l.ahora / 1_000_000;
                (de_largo(b_vista.poner(raiz, hueco(toda), a, l.recursos, l.escala, ms)) + margen_largo).min(toda)
            }
            t => match t.strip_suffix('%') {
                Some(p) => (i64::from(toda) * p.trim().parse::<i64>().unwrap_or(100).clamp(1, 100) / 100) as i32,
                None => t.parse::<i64>().map_or(toda, px).min(toda),
            },
        };
        let ms = l.ahora / 1_000_000;
        let (ancho, alto) = b_vista.poner(arbol.clone(), hueco(largo), a, l.recursos, l.escala, ms);
        if !contenido_propio {
            // Si el centro pisa una orilla, se ponen los tres uno tras otro.
            let zona = |z: u64| b_vista.rect_de(CLAVE_ZONA + z).unwrap_or_default();
            let (ini, cen, fin) = (zona(0), zona(1), zona(2));
            let pisa = |a: Rect, b: Rect| !a.vacio() && !b.vacio() && !a.cruzar(&b).vacio();
            if pisa(ini, cen) || pisa(cen, fin) || pisa(ini, fin) {
                b_vista.poner(self.arbol(b, c, true), hueco(largo), a, l.recursos, l.escala, ms);
            }
        }
        let corrido = match o.texto("alineacion") {
            Some("inicio") => 0,
            Some("fin") => toda - de_largo((ancho, alto)),
            _ => (toda - de_largo((ancho, alto))) / 2,
        };
        let (x, y) = match b.lado {
            Lado::Arriba => (pantalla.x + corrido, pantalla.y),
            Lado::Abajo => (pantalla.x + corrido, pantalla.abajo() - alto),
            Lado::Izquierda => (pantalla.x, pantalla.y + corrido),
            Lado::Derecha => (pantalla.derecha() - ancho, pantalla.y + corrido),
        };
        let mut rect = Rect::nuevo(x, y, ancho, alto);
        let grueso = if vertical { ancho } else { alto };
        if oculta {
            // Queda una tira en la orilla para llamarla.
            match b.lado {
                Lado::Arriba => rect.alto = 2,
                Lado::Abajo => (rect.y, rect.alto) = (rect.abajo() - 2, 2),
                Lado::Izquierda => rect.ancho = 2,
                Lado::Derecha => (rect.x, rect.ancho) = (rect.derecha() - 2, 2),
            }
        }
        let b = &mut self.barras[i];
        (b.vista, b.rect, b.grosor) = (b_vista, rect, if oculta { 0 } else { grueso });
        b.compuesta = Some((arbol, pantalla, oculta));
        if rect.vacio() {
            return Cambio::Quitar;
        }
        let misma = antes == Some(rect);
        // La tira que queda de una escondida es siempre igual.
        if misma && oculta {
            return Cambio::Nada;
        }
        let mut contenido = Contenido {
            pixeles: alloc::vec![if oculta { 0x0100_0000 } else { 0 }; (rect.ancho.max(0) as usize) * (rect.alto.max(0) as usize)],
            ancho: rect.ancho,
            alto: rect.alto,
            translucido: true,
            ..Contenido::default()
        };
        if !oculta {
            let id = self.barras[i].id;
            self.pintar(id, &mut contenido, l.recursos, &[]);
        }
        if misma { Cambio::Repintar(contenido) } else { Cambio::Poner(contenido) }
    }

    /// Pinta la barra o la tarjeta de la capa `id`; `zonas` vacío = toda.
    /// Devuelve lo pintado, desde la esquina de la capa.
    pub fn pintar(&mut self, id: u64, en: &mut Contenido, recursos: &mut Recursos, zonas: &[Rect]) -> Rect {
        let vista = match &mut self.tarjeta {
            Some(t) if t.id == id => Some(&mut t.vista),
            _ => self.barras.iter_mut().find(|b| b.id == id).map(|b| &mut b.vista),
        };
        let todo = Rect::nuevo(0, 0, en.ancho, en.alto);
        let Some(vista) = vista else { return Rect::default() };
        let paso = en.ancho.max(0) as usize;
        let mut pintado = Rect::default();
        for zona in if zonas.is_empty() { core::slice::from_ref(&todo) } else { zonas } {
            let zona = zona.cruzar(&todo);
            if zona.vacio() {
                continue;
            }
            for y in zona.y..zona.abajo() {
                let desde = y as usize * paso + zona.x as usize;
                if let Some(r) = en.pixeles.get_mut(desde..desde + zona.ancho as usize) {
                    r.fill(0);
                }
            }
            if let Some(mut l) = Lienzo::nuevo(&mut en.pixeles, en.ancho as u32, en.alto as u32, paso) {
                l.recortar(zona);
                vista.pintar(&mut l, recursos);
            }
            pintado = if pintado.vacio() { zona } else { pintado.unir(&zona) };
        }
        pintado
    }

    /// Lo que cada pantalla tiene que apartar: arriba, derecha, abajo, izquierda.
    pub fn reservas(&self, pantalla: usize) -> [i32; 4] {
        let mut r = [0; 4];
        for b in self.barras.iter().filter(|b| b.pantalla == pantalla && b.reservar) {
            let i = match b.lado {
                Lado::Arriba => 0,
                Lado::Derecha => 1,
                Lado::Abajo => 2,
                Lado::Izquierda => 3,
            };
            r[i] += b.grosor;
        }
        r
    }

    /// Las transiciones en curso: lo que hay que repintar de cada capa.
    pub fn animar(&mut self, ahora_ms: u64) -> Vec<(u64, Rect)> {
        let mut r: Vec<(u64, Rect)> =
            self.barras.iter_mut().filter(|b| b.a_la_vista()).filter_map(|b| Some((b.id, b.vista.avanzar(ahora_ms)?))).collect();
        if let Some(t) = &mut self.tarjeta
            && let Some(z) = t.vista.avanzar(ahora_ms)
        {
            r.push((t.id, z));
        }
        r
    }

    pub fn en_marcha(&self) -> bool {
        self.barras.iter().any(|b| b.a_la_vista() && b.vista.en_marcha()) || self.tarjeta.as_ref().is_some_and(|t| t.vista.en_marcha())
    }

    /// Arma la tarjeta junto a su módulo; `None` si no tiene nada o sigue igual.
    pub fn componer_tarjeta(&mut self, c: &Contexto<'_>, pantalla: impl Fn(usize) -> Rect, l: &mut Lienzos<'_>) -> Option<(Cambio, usize)> {
        let t = self.tarjeta.as_mut()?;
        let Some(b) = self.barras.iter().find(|b| b.id == t.barra) else {
            self.sobran.extend(self.tarjeta.take().map(|t| t.id));
            return None;
        };
        let p = pantalla(b.pantalla);
        let Some(raiz) = self.modulos.get(t.modulo).and_then(|m| tarjeta::nodo(m, c, t.clase)) else {
            self.sobran.extend(self.tarjeta.take().map(|t| t.id));
            return None;
        };
        let ms = l.ahora / 1_000_000;
        let igual = t.compuesta.as_ref().is_some_and(|x| x.0 == raiz && x.1 == p);
        let (ancho, alto) = if igual {
            (t.rect.ancho, t.rect.alto)
        } else {
            t.vista.poner(raiz.clone(), (p.ancho / 2, p.alto * 3 / 4), c.ajustes, l.recursos, l.escala, ms)
        };
        let junto = b.vista.rect_de((t.modulo as u64 + 1) << 32).unwrap_or_default();
        let (cx, cy) = (b.rect.x + junto.x + junto.ancho / 2, b.rect.y + junto.y + junto.alto / 2);
        let dentro = |v: i32, desde: i32, hasta: i32| v.min(hasta).max(desde);
        let (x, y) = match b.lado {
            Lado::Arriba => (cx - ancho / 2, b.rect.abajo()),
            Lado::Abajo => (cx - ancho / 2, b.rect.y - alto),
            Lado::Izquierda => (b.rect.derecha(), cy - alto / 2),
            Lado::Derecha => (b.rect.x - ancho, cy - alto / 2),
        };
        let rect = Rect::nuevo(dentro(x, p.x, p.derecha() - ancho), dentro(y, p.y, p.abajo() - alto), ancho, alto);
        let en_su_sitio = t.compuesta.is_some() && rect == t.rect;
        if igual && en_su_sitio {
            return None;
        }
        (t.rect, t.puesta, t.compuesta) = (rect, true, Some((raiz, p)));
        let (id, pant) = (t.id, b.pantalla);
        let mut contenido = Contenido {
            pixeles: alloc::vec![0; (ancho.max(0) as usize) * (alto.max(0) as usize)],
            ancho,
            alto,
            translucido: true,
            ..Contenido::default()
        };
        self.pintar(id, &mut contenido, l.recursos, &[]);
        Some((if en_su_sitio { Cambio::Repintar(contenido) } else { Cambio::Poner(contenido) }, pant))
    }

    fn abrir_tarjeta(&mut self, barra: u64, modulo: usize, clase: Clase) {
        let previa = self.tarjeta.take();
        let id = previa.as_ref().map_or_else(|| self.capa_nueva(), |t| t.id);
        let puesta = previa.is_some_and(|t| t.puesta);
        let nivel_menu = matches!(clase, Clase::Menu);
        self.tarjeta = Some(Tarjeta {
            barra,
            modulo,
            clase,
            vista: Vista::default(),
            id,
            rect: Rect::default(),
            cerrar_en: u64::MAX,
            puesta,
            nivel_menu,
            compuesta: None,
        });
        self.sucio = true;
    }

    pub fn cerrar_tarjeta(&mut self) {
        if let Some(t) = self.tarjeta.take() {
            self.sobran.push(t.id);
            self.sucio = true;
        }
    }

    /// Lo que un módulo hace con la rueda o con `modulo mas`.
    fn mover(&mut self, i: usize, c: &Contexto<'_>, pasos: i32, e: &mut Vec<Efecto>) -> bool {
        let m = &self.modulos[i];
        let paso = c.ajustes.objeto("modulo", &m.nombre, "").entero("paso", 5).clamp(1, 50) as i32 * pasos.signum();
        let porciento = |clave: &str, fabrica: i64, minimo: i64| {
            (c.ajustes.entero(clave, fabrica) + i64::from(paso)).clamp(minimo, 100)
        };
        match m.tipo {
            Tipo::Sonido => {
                e.push(Efecto::Fijar("sonido.volumen", format!("{}", porciento("sonido.volumen", 70, 0))));
                e.push(Efecto::Fijar("sonido.silencio", String::from("no")));
            }
            Tipo::Microfono => {
                let v = c.datos.hilo.microfono.map_or(0, |m| m.0 as i32);
                e.push(Efecto::Equipo(Orden::Microfono((v + paso).clamp(0, 100) as u32)));
            }
            Tipo::Brillo => match c.datos.hilo.equipo.pantalla.as_ref().and_then(|l| Some((l.parte, l.mover(paso)?))) {
                Some((parte, nivel)) => e.push(Efecto::Equipo(Orden::Luz { parte, nivel })),
                None => e.push(Efecto::Fijar("pantalla.brillo", format!("{}", porciento("pantalla.brillo", 100, 10)))),
            },
            Tipo::LuzTeclado => {
                if let Some(l) = &c.datos.hilo.equipo.teclado
                    && let Some(nivel) = l.mover(paso)
                {
                    e.push(Efecto::Equipo(Orden::Luz { parte: l.parte, nivel }));
                }
            }
            Tipo::Espacios => {
                let n = c.mundo.actual as i64 - i64::from(pasos.signum());
                if n >= 0 {
                    e.push(Efecto::Accion(Accion::Espacio(n as usize)));
                }
            }
            Tipo::Reloj => {
                let m = &mut self.modulos[i];
                m.zona = m.zona.wrapping_add(if pasos > 0 { 1 } else { usize::MAX });
                self.sucio = true;
            }
            _ => return false,
        }
        true
    }

    fn conmutar(&mut self, i: usize, c: &Contexto<'_>, e: &mut Vec<Efecto>) {
        let si = |b: bool| String::from(if b { "si" } else { "no" });
        match self.modulos[i].tipo {
            Tipo::Sonido => e.push(Efecto::Fijar("sonido.silencio", si(!c.ajustes.si("sonido.silencio", false)))),
            Tipo::Microfono => {
                let v = c.datos.hilo.microfono.map_or(0, |m| m.0);
                e.push(Efecto::Equipo(Orden::Microfono(if v == 0 { 100 } else { 0 })));
            }
            Tipo::NoSuspender => {
                let despierto = c.ajustes.entero("energia.suspender_minutos", 0) == 0;
                let antes = self.modulos[i].propio.porcentaje.unwrap_or(30);
                if !despierto {
                    self.modulos[i].propio.porcentaje = Some(c.ajustes.entero("energia.suspender_minutos", 30).clamp(1, 1440) as u32);
                }
                e.push(Efecto::Fijar("energia.suspender_minutos", format!("{}", if despierto { antes } else { 0 })));
            }
            Tipo::Perfil => {
                let nuevo = match c.ajustes.texto("energia.perfil") {
                    Some("ahorro") => "equilibrado",
                    Some("equilibrado") | None => "rendimiento",
                    _ => "ahorro",
                };
                e.push(Efecto::Fijar("energia.perfil", String::from(nuevo)));
            }
            _ => {}
        }
    }

    /// Un clic izquierdo sin acción escrita.
    fn clic(&mut self, barra: u64, i: usize, clave: u64, c: &Contexto<'_>, e: &mut Vec<Efecto>) {
        let parte = clave as u32;
        let tipo = self.modulos[i].tipo;
        if parte >= pieza::VENTANA {
            e.push(Efecto::Ventana(parte - pieza::VENTANA));
            return;
        }
        if tipo == Tipo::Espacios && parte >= pieza::ESPACIO {
            e.push(Efecto::Accion(Accion::Espacio((parte - pieza::ESPACIO) as usize)));
            return;
        }
        match tipo {
            Tipo::Programas => e.push(Efecto::Accion(Accion::Lanzador)),
            Tipo::Salir => e.push(Efecto::Accion(Accion::Menu)),
            Tipo::Wifi => e.push(Efecto::Abrir("wifi")),
            Tipo::Red => e.push(Efecto::Abrir("wifi")),
            Tipo::Movil => e.push(Efecto::Abrir("modem")),
            Tipo::Bluetooth => e.push(Efecto::Abrir("bluetooth")),
            Tipo::Procesador | Tipo::Memoria | Tipo::Carga | Tipo::Temperatura => e.push(Efecto::Abrir("monitor")),
            Tipo::Disco => e.push(Efecto::Abrir("archivos")),
            Tipo::Avisos => e.push(Efecto::Texto(String::from("avisos panel"))),
            Tipo::Reloj => self.alternar_tarjeta(barra, i, Clase::Calendario(0)),
            Tipo::Sonido | Tipo::Brillo | Tipo::LuzTeclado | Tipo::Microfono => self.alternar_tarjeta(barra, i, Clase::Deslizador),
            Tipo::Perfil | Tipo::NoSuspender => self.conmutar(i, c, e),
            _ => {}
        }
    }

    fn alternar_tarjeta(&mut self, barra: u64, i: usize, clase: Clase) {
        let abierta = self.tarjeta.as_ref().is_some_and(|t| {
            t.barra == barra && t.modulo == i && core::mem::discriminant(&t.clase) == core::mem::discriminant(&clase)
        });
        if abierta {
            self.cerrar_tarjeta();
        } else {
            self.abrir_tarjeta(barra, i, clase);
        }
    }

    /// El ratón en la capa `id`, en su esquina. Lo que se ve distinto lo dice
    /// luego `animar`.
    pub fn raton(&mut self, id: u64, x: i32, y: i32, s: Raton, c: &Contexto<'_>, ahora: u64) -> Vec<Efecto> {
        let mut e = Vec::new();
        if self.tarjeta.as_ref().is_some_and(|t| t.id == id) {
            self.en_tarjeta(x, y, s, c, ahora, &mut e);
            return e;
        }
        let Some(n) = self.barras.iter().position(|b| b.id == id) else { return e };
        let b = &mut self.barras[n];
        let pulsable = |x, y| b.vista.golpe(x, y).filter(|k| *k >= 1 << 32);
        // Un módulo se alcanza en todo el grueso de la barra: en el borde de la
        // pantalla se apunta sin mirar.
        let (cx, cy) = if b.lado.vertical() { (b.rect.ancho / 2, y) } else { (x, b.rect.alto / 2) };
        let clave = pulsable(x, y).or_else(|| pulsable(cx, cy)).unwrap_or(0);
        let modulo = (clave >> 32).checked_sub(1).map(|i| i as usize).filter(|i| *i < self.modulos.len());
        match s {
            Raton::Mover => {
                b.vista.puntero(Some((x, y)), self.apretado.is_some());
                b.esconder_en = u64::MAX;
                if !b.asomada {
                    b.asomada = true;
                    self.sucio = true;
                }
                if let Some(t) = &mut self.tarjeta
                    && !t.nivel_menu
                {
                    t.cerrar_en = if modulo == Some(t.modulo) { u64::MAX } else { t.cerrar_en.min(ahora + ESPERA_CIERRE) };
                }
                if clave >> 32 != b.encima >> 32 {
                    self.emergente_en = modulo.map(|_| (id, clave, ahora + ESPERA_EMERGENTE));
                    self.cajon(modulo);
                    if let Some(i) = modulo
                        && let Some(a) = c.ajustes.objeto("modulo", &self.modulos[i].nombre, "").texto("al_encima").filter(|a| !a.is_empty())
                    {
                        e.push(Efecto::Texto(String::from(a)));
                    }
                }
                self.barras[n].encima = clave;
            }
            Raton::Salir => {
                b.vista.puntero(None, false);
                b.encima = 0;
                let espera = c.ajustes.objeto("barra", &b.nombre, "").entero("ocultar_ms", 500).clamp(0, 60_000) as u64;
                b.esconder_en = ahora + espera * 1_000_000;
                self.emergente_en = None;
                if let Some(t) = &mut self.tarjeta
                    && !t.nivel_menu
                {
                    t.cerrar_en = ahora + ESPERA_CIERRE;
                }
                self.cajon(None);
            }
            Raton::Apretar(boton) => {
                b.vista.puntero(Some((x, y)), true);
                self.emergente_en = None;
                self.apretado = Some((id, clave, boton));
            }
            Raton::Soltar(soltado) => {
                b.vista.puntero(Some((x, y)), false);
                let Some((de, donde, cual)) = self.apretado.take() else { return e };
                if de != id || cual != soltado {
                    return e;
                }
                if donde != clave {
                    self.arrastre(donde, clave, c, &mut e);
                    return e;
                }
                let Some(i) = modulo else { return e };
                self.pulsar(id, i, clave, cual, c, ahora, &mut e);
            }
            Raton::Rueda(pasos) => {
                let nombre = modulo.map(|i| self.modulos[i].nombre.as_str()).unwrap_or("");
                let invertida = !nombre.is_empty() && c.ajustes.objeto("modulo", nombre, "").si("invertir_rueda", false);
                let pasos = if invertida { -pasos } else { pasos };
                let clave_de = if pasos > 0 { "al_rueda_arriba" } else { "al_rueda_abajo" };
                let escrita = c.ajustes.objeto("modulo", nombre, "").texto(clave_de).filter(|a| !a.is_empty() && !nombre.is_empty());
                if let Some(a) = escrita {
                    e.push(Efecto::Texto(String::from(a)));
                } else if !modulo.is_some_and(|i| self.mover(i, c, pasos, &mut e)) {
                    // En el resto de la barra la rueda cambia de espacio.
                    let n = c.mundo.actual as i64 - i64::from(pasos.signum());
                    if n >= 0 && pasos != 0 {
                        e.push(Efecto::Accion(Accion::Espacio(n as usize)));
                    }
                }
            }
        }
        e
    }

    #[allow(clippy::too_many_arguments)]
    fn pulsar(&mut self, barra: u64, i: usize, clave: u64, cual: u32, c: &Contexto<'_>, ahora: u64, e: &mut Vec<Efecto>) {
        let nombre = self.modulos[i].nombre.clone();
        let o = c.ajustes.objeto("modulo", &nombre, "");
        let escrita = |k: &str| o.texto(k).filter(|a| !a.is_empty());
        let propia = match cual {
            boton::DERECHO => escrita("al_clic_derecho"),
            boton::MEDIO => escrita("al_clic_medio"),
            boton::ATRAS => escrita("al_atras"),
            boton::ADELANTE => escrita("al_adelante"),
            _ => {
                let doble = escrita("al_doble_clic").filter(|_| {
                    self.ultimo_clic.0 == clave && ahora.saturating_sub(self.ultimo_clic.1) < DOBLE_CLIC
                });
                self.ultimo_clic = (clave, ahora);
                doble.or_else(|| escrita("al_clic"))
            }
        };
        if let Some(a) = propia {
            e.push(Efecto::Texto(String::from(a)));
            return;
        }
        match cual {
            boton::IZQUIERDO => self.clic(barra, i, clave, c, e),
            boton::DERECHO if escrita("menu").is_some() => self.alternar_tarjeta(barra, i, Clase::Menu),
            boton::DERECHO => self.conmutar(i, c, e),
            boton::MEDIO if clave as u32 >= pieza::VENTANA => e.push(Efecto::Cerrar(clave as u32 - pieza::VENTANA)),
            _ => {}
        }
    }

    /// Soltar en otro sitio: una ventana en un espacio.
    fn arrastre(&self, de: u64, a: u64, c: &Contexto<'_>, e: &mut Vec<Efecto>) {
        let (origen, destino) = (de as u32, a as u32);
        let de_espacios = |k: u64| {
            (k >> 32)
                .checked_sub(1)
                .and_then(|i| self.modulos.get(i as usize))
                .filter(|m| m.tipo == Tipo::Espacios && c.ajustes.objeto("modulo", &m.nombre, "").si("arrastrar", true))
        };
        if de_espacios(a).is_none() || !(pieza::ESPACIO..pieza::VENTANA).contains(&destino) {
            return;
        }
        let ventana = if origen >= pieza::VENTANA {
            Some(origen - pieza::VENTANA)
        } else if de_espacios(de).is_some() && origen >= pieza::ESPACIO {
            // De un espacio a otro: su última ventana.
            let n = (origen - pieza::ESPACIO) as usize;
            c.mundo.ventanas.iter().rev().find(|w| w.espacio == n).map(|w| w.id)
        } else {
            None
        };
        if let Some(v) = ventana {
            e.push(Efecto::Llevar(v, (destino - pieza::ESPACIO) as usize));
        }
    }

    /// Abre el cajón del módulo bajo el puntero (o el que lo contiene).
    fn cajon(&mut self, modulo: Option<usize>) {
        let encima = modulo.map(|i| self.modulos[i].nombre.clone());
        for m in self.modulos.iter_mut().filter(|m| m.tipo == Tipo::Grupo) {
            let abierto = encima.as_deref() == Some(m.nombre.as_str());
            if abierto != m.abierto {
                m.abierto = abierto;
                self.sucio = true;
            }
        }
    }

    /// El puntero que pide lo que hay debajo en esa capa.
    pub fn forma(&self, id: u64) -> Option<Rc<str>> {
        if let Some(t) = self.tarjeta.as_ref().filter(|t| t.id == id) {
            return t.vista.forma();
        }
        self.barras.iter().find(|b| b.id == id)?.vista.forma()
    }

    fn en_tarjeta(&mut self, x: i32, y: i32, s: Raton, c: &Contexto<'_>, ahora: u64, e: &mut Vec<Efecto>) {
        let Some(t) = &mut self.tarjeta else { return };
        let clave = t.vista.golpe(x, y).unwrap_or(0);
        let (modulo, clase) = (t.modulo, t.clase);
        match s {
            Raton::Mover => {
                t.cerrar_en = u64::MAX;
                t.vista.puntero(Some((x, y)), self.apretado.is_some());
                if clase == Clase::Deslizador && self.apretado.is_some_and(|a| a.1 == tarjeta::PISTA) {
                    self.arrastrar_pista(x, c, e);
                }
            }
            Raton::Salir => {
                t.cerrar_en = ahora + if t.nivel_menu { ESPERA_CIERRE * 3 } else { ESPERA_CIERRE };
                t.vista.puntero(None, false);
            }
            Raton::Apretar(_) => {
                t.vista.puntero(Some((x, y)), true);
                self.apretado = Some((t.id, clave, boton::IZQUIERDO));
                if clave == tarjeta::PISTA && clase == Clase::Deslizador {
                    self.arrastrar_pista(x, c, e);
                }
            }
            Raton::Soltar(_) => {
                t.vista.puntero(Some((x, y)), false);
                let apretada = self.apretado.take().map(|a| a.1);
                if apretada != Some(clave) {
                    return;
                }
                match (clase, clave) {
                    (Clase::Calendario(n), tarjeta::ANTERIOR) => self.mes(n - 1),
                    (Clase::Calendario(n), tarjeta::SIGUIENTE) => self.mes(n + 1),
                    (Clase::Menu, k) if k >= tarjeta::ENTRADA => {
                        if let Some(m) = self.modulos.get(modulo)
                            && let Some(x) = tarjeta::entradas(m, c).get((k - tarjeta::ENTRADA) as usize)
                        {
                            e.push(Efecto::Texto(String::from(x.1)));
                        }
                        self.cerrar_tarjeta();
                    }
                    _ => {}
                }
            }
            Raton::Rueda(pasos) => match clase {
                Clase::Calendario(n) => self.mes(n - pasos.signum()),
                Clase::Deslizador => drop(self.mover(modulo, c, pasos, e)),
                _ => {}
            },
        }
    }

    fn mes(&mut self, n: i32) {
        if let Some(t) = &mut self.tarjeta {
            t.clase = Clase::Calendario(n.clamp(-1200, 1200));
            self.sucio = true;
        }
    }

    /// El deslizador de la tarjeta se pone donde está el puntero.
    fn arrastrar_pista(&mut self, x: i32, c: &Contexto<'_>, e: &mut Vec<Efecto>) {
        let Some(t) = &self.tarjeta else { return };
        let Some(r) = t.vista.rect_de(tarjeta::PISTA) else { return };
        let p = ((i64::from(x - r.x) * 100 / i64::from(r.ancho.max(1))).clamp(0, 100)) as u32;
        let Some(m) = self.modulos.get(t.modulo) else { return };
        match m.tipo {
            Tipo::Sonido => e.push(Efecto::Fijar("sonido.volumen", format!("{}", p))),
            Tipo::Microfono => e.push(Efecto::Equipo(Orden::Microfono(p))),
            Tipo::Brillo if c.datos.hilo.equipo.pantalla.is_none() => {
                e.push(Efecto::Fijar("pantalla.brillo", format!("{}", p.max(10))))
            }
            Tipo::Brillo | Tipo::LuzTeclado => {
                let luz = if m.tipo == Tipo::Brillo { &c.datos.hilo.equipo.pantalla } else { &c.datos.hilo.equipo.teclado };
                if let Some(l) = luz
                    && let Some(&nivel) = l.niveles.get(p as usize * l.niveles.len().saturating_sub(1) / 100)
                {
                    e.push(Efecto::Equipo(Orden::Luz { parte: l.parte, nivel }));
                }
            }
            _ => {}
        }
    }

    /// Lo que vence: el texto emergente, el cierre de la tarjeta y el ocultarse.
    pub fn vencer(&mut self, ahora: u64) {
        if let Some((barra, clave, cuando)) = self.emergente_en
            && ahora >= cuando
        {
            self.emergente_en = None;
            if self.tarjeta.as_ref().is_none_or(|t| !t.nivel_menu && t.clase == Clase::Emergente) {
                let i = (clave >> 32) as usize;
                if i >= 1 && i <= self.modulos.len() {
                    self.abrir_tarjeta(barra, i - 1, Clase::Emergente);
                }
            }
        }
        if self.tarjeta.as_ref().is_some_and(|t| ahora >= t.cerrar_en) {
            self.cerrar_tarjeta();
        }
        for b in &mut self.barras {
            if b.asomada && ahora >= b.esconder_en {
                (b.asomada, b.esconder_en) = (false, u64::MAX);
                self.sucio = true;
            }
        }
    }

    /// `barra …` y `modulo …`. `Err` dice qué no se entendió.
    pub fn accion(&mut self, args: &[String], c: &Contexto<'_>) -> Result<(Vec<Efecto>, bool), String> {
        let mut e = Vec::new();
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let mut volver_a_configurar = false;
        match args[..] {
            ["barra", que @ ("mostrar" | "ocultar" | "alternar"), ref nombre @ ..] => {
                let cuales: Vec<String> = match nombre.first() {
                    Some(n) => alloc::vec![String::from(*n)],
                    None => {
                        let mut v = alloc::vec![String::from("principal")];
                        v.extend(c.ajustes.objetos("barra").into_iter().filter(|n| *n != "principal").map(String::from));
                        v
                    }
                };
                // Sin nombre, todas van a lo mismo.
                let destino = match que {
                    "mostrar" => Some(true),
                    "ocultar" => Some(false),
                    _ if nombre.is_empty() => Some(self.barras.is_empty()),
                    _ => None,
                };
                for n in cuales {
                    let visible = self.barras.iter().any(|b| b.nombre == n);
                    self.de_mano(&n).1 = Some(destino.unwrap_or(!visible));
                }
                volver_a_configurar = true;
            }
            ["barra", "modo", nombre, modo @ ("normal" | "oculta" | "invisible" | "superpuesta")] => {
                self.de_mano(nombre).2 = Some(String::from(modo));
                volver_a_configurar = true;
            }
            ["modulo", "senal", n] => {
                for m in self.modulos.iter_mut().filter(|m| m.tipo == Tipo::Propio) {
                    if c.ajustes.objeto("modulo", &m.nombre, "").texto("senal") == Some(n) {
                        m.propio.proximo_ns = 0;
                    }
                }
            }
            ["modulo", "poner", nombre, ref texto @ ..] => {
                let m = self.modulos.iter_mut().find(|m| m.nombre == nombre).ok_or_else(|| format!("no hay un módulo «{}» puesto", nombre))?;
                m.propio.texto = formato::sin_marcas(&texto.join(" "));
                self.sucio = true;
            }
            ["modulo", que, nombre] => {
                let i = self.modulos.iter().position(|m| m.nombre == nombre).ok_or_else(|| format!("no hay un módulo «{}» puesto", nombre))?;
                let barra = self.barras.iter().find(|b| b.zonas.iter().any(|z| z.contains(&i))).map(|b| b.id);
                match que {
                    "alternar" => {
                        self.modulos[i].alterno = !self.modulos[i].alterno;
                        self.sucio = true;
                    }
                    "menu" => barra.into_iter().for_each(|b| self.alternar_tarjeta(b, i, Clase::Menu)),
                    "emergente" => {
                        let clase = match self.modulos[i].tipo {
                            Tipo::Reloj => Clase::Calendario(0),
                            Tipo::Sonido | Tipo::Brillo | Tipo::LuzTeclado | Tipo::Microfono => Clase::Deslizador,
                            _ => Clase::Emergente,
                        };
                        barra.into_iter().for_each(|b| self.alternar_tarjeta(b, i, clase));
                    }
                    "mas" => drop(self.mover(i, c, 1, &mut e)),
                    "menos" => drop(self.mover(i, c, -1, &mut e)),
                    "conmutar" => self.conmutar(i, c, &mut e),
                    "actualizar" => {
                        self.modulos[i].propio.proximo_ns = 0;
                        self.sucio = true;
                    }
                    _ => return Err(format!("«modulo {}» no existe", que)),
                }
            }
            _ => return Err(format!("no se entiende «{}»", args.join(" "))),
        }
        Ok((e, volver_a_configurar))
    }

    fn de_mano(&mut self, nombre: &str) -> &mut (String, Option<bool>, Option<String>) {
        let i = self.a_mano.iter().position(|x| x.0 == nombre).unwrap_or_else(|| {
            self.a_mano.push((String::from(nombre), None, None));
            self.a_mano.len() - 1
        });
        &mut self.a_mano[i]
    }
}
