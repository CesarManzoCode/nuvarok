//! Letras de verdad e imágenes para el escritorio y los programas: TrueType,
//! OpenType con CFF y colecciones, fuentes variables, ligaduras, interletraje y
//! emoji en color, además de la letra de puntos de 8×16 de siempre (la familia
//! `puntos`, la de fábrica). Declaración: `docs/declaraciones/letras.md`.
//!
//! Los glifos se dibujan una vez y se guardan; medir y dibujar algo ya visto es
//! aritmética entera y no reserva memoria.

#![no_std]

extern crate alloc;

mod cajas;
mod cara;
mod formar;
mod glifo;
pub mod imagen;
mod lector;
mod sfnt;

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use dibujo::{Lienzo, Rect, mezclar};
use rasterizar::fuentes::variacion::Variacion;

pub use cajas::{dibujar as dibujar_de_celda, es_de_celda};
pub use lector::LectorArchivos;

use cara::Cara;
use formar::G;
use glifo::{Datos, Forma, Glifo};
use sfnt::{Archivo, Info, Tablas};

/// De dónde salen los archivos de letras.
pub trait Lector {
    /// Los nombres que hay en una carpeta; los de carpetas, mejor con `/` al final.
    fn listar(&self, carpeta: &str) -> Vec<String>;
    fn leer(&self, ruta: &str) -> Option<Vec<u8>>;
    /// Hasta `largo` bytes desde `desde`; `None` si no sabe leer por tramos (se lee
    /// entero).
    fn tramo(&self, _ruta: &str, _desde: u64, _largo: usize) -> Option<Vec<u8>> {
        None
    }
    /// Lo que vale `~`.
    fn casa(&self) -> String {
        String::from("~")
    }
}

/// Qué letra se quiere.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pedido {
    /// Por orden de preferencia; `puntos` es la de 8×16.
    pub familias: Vec<String>,
    /// En centésimas de píxel; 0 es 16 píxeles.
    pub tamano: i32,
    pub peso: u16,
    pub cursiva: bool,
    /// Lo que se suma tras cada carácter, en centésimas de píxel.
    pub espaciado: i32,
    pub ligaduras: bool,
    /// Rasgos de OpenType y su valor (0 lo apaga; en los de alternativas, cuál).
    pub rasgos: Vec<([u8; 4], u32)>,
}

const FAMILIA_PUNTOS: &str = "puntos";
/// Lo que se guarda de glifos dibujados.
const MAX_CACHE: usize = 16 << 20;
const MAX_ARCHIVOS: usize = 2000;
const MAX_LETRAS: usize = 128;
/// Textos formados que se guardan por generación.
const MAX_TEXTOS: usize = 1024;
const MAX_TEXTO: usize = 4096;

/// Una letra a un tamaño: lo que distingue a sus glifos.
struct Instancia {
    /// `None`: la de puntos.
    cara: Option<usize>,
    /// En centésimas de píxel.
    tamano: i32,
    negrita: bool,
    cursiva: bool,
    peso: u16,
    variacion: Option<Rc<Variacion>>,
    /// Los avances ya calculados con esa variación, en unidades de la fuente.
    avances: BTreeMap<u16, i32>,
    /// Dónde está cada glifo en `Almacen::glifos`, de 256 en 256; `SIN_DIBUJAR` si no está.
    paginas: Vec<Option<Box<[u32; 256]>>>,
}

const SIN_DIBUJAR: u32 = u32::MAX;

impl Instancia {
    fn donde(&self, gid: u32) -> Option<usize> {
        let k = self.paginas.get((gid >> 8) as usize)?.as_ref()?[(gid & 255) as usize];
        (k != SIN_DIBUJAR).then_some(k as usize)
    }
}

struct Almacen {
    lector: Box<dyn Lector>,
    indexado: bool,
    vistos: BTreeSet<String>,
    caras: Vec<Info>,
    abiertas: BTreeMap<usize, Option<Rc<Cara>>>,
    instancias: Vec<Instancia>,
    glifos: Vec<Glifo>,
    bytes: usize,
    /// Qué letra de la máquina tiene cada carácter que faltó (y si se quería en color).
    faltantes: BTreeMap<(char, bool), Option<usize>>,
}

fn normal(nombre: &str) -> String {
    nombre.chars().filter(|c| !c.is_whitespace() && *c != '-' && *c != '_').flat_map(char::to_lowercase).collect()
}

fn es_de_letras(nombre: &str) -> bool {
    let n = nombre.len();
    n > 4 && nombre.get(n - 4..).is_some_and(|e| [".ttf", ".otf", ".ttc"].iter().any(|x| e.eq_ignore_ascii_case(x)))
}

impl Almacen {
    fn recorrer(&self, carpeta: &str, hondura: u32, salida: &mut Vec<String>) {
        for e in self.lector.listar(carpeta) {
            if salida.len() >= MAX_ARCHIVOS {
                return;
            }
            let limpio = e.trim_end_matches('/');
            let base = limpio.rsplit('/').next().unwrap_or("");
            if base.is_empty() || base == "." || base == ".." {
                continue;
            }
            let ruta = if limpio.starts_with('/') { String::from(limpio) } else { format!("{}/{}", carpeta, limpio) };
            if es_de_letras(base) && !e.ends_with('/') {
                salida.push(ruta);
            } else if hondura < 5 && (e.ends_with('/') || !base.contains('.')) {
                self.recorrer(&ruta, hondura + 1, salida);
            }
        }
    }

    /// Lee de qué es cada archivo nuevo; devuelve si hubo alguno.
    fn indexar(&mut self) -> bool {
        self.indexado = true;
        let mut carpetas = alloc::vec![format!("{}/.local/share/fonts", self.lector.casa()), String::from("/sistema/letras")];
        for d in self.lector.listar("/linux").iter().take(32) {
            let d = d.trim_end_matches('/').rsplit('/').next().unwrap_or("");
            if !d.is_empty() && d != "." && d != ".." {
                carpetas.push(format!("/linux/{}/usr/share/fonts", d));
            }
        }
        let mut rutas = Vec::new();
        for c in &carpetas {
            self.recorrer(c, 0, &mut rutas);
        }
        let mut hubo = false;
        for r in rutas {
            if !self.vistos.contains(&r) && self.caras.len() < 4 * MAX_ARCHIVOS {
                let nuevas = sfnt::indexar(self.lector.as_ref(), &r);
                hubo |= !nuevas.is_empty();
                // Lo que no se pudo leer (a medio copiar) se vuelve a mirar.
                if !nuevas.is_empty() {
                    self.vistos.insert(r);
                }
                self.caras.extend(nuevas);
            }
        }
        if hubo {
            self.faltantes.clear();
        }
        hubo
    }

    fn preparar(&mut self) {
        if !self.indexado {
            self.indexar();
        }
    }

    fn abrir(&mut self, i: usize) -> Option<Rc<Cara>> {
        if !self.abiertas.contains_key(&i) {
            let c = self.caras.get(i).and_then(|info| Cara::abrir(self.lector.as_ref(), info)).map(Rc::new);
            self.abiertas.insert(i, c);
        }
        self.abiertas.get(&i).cloned().flatten()
    }

    fn cubre(&mut self, i: usize, c: char) -> bool {
        if let Some(Some(cara)) = self.abiertas.get(&i) {
            return cara.glifo(c).is_some();
        }
        let Some(info) = self.caras.get_mut(i) else { return false };
        if info.cmap.is_none() {
            let a = Archivo::nuevo(self.lector.as_ref(), &info.ruta);
            info.cmap = Some(Tablas::leer(&a, info.base).map(|t| t.cargar(&a, b"cmap")).unwrap_or_default());
        }
        info.cmap.as_ref().is_some_and(|m| rasterizar::fuentes::truetype::glifo_en_cmap(m, u32::from(c)).is_some())
    }

    /// La letra de la máquina que tiene `c`: primero las rectas y de peso normal.
    fn quien_tiene(&mut self, c: char, color: bool) -> Option<usize> {
        if let Some(&r) = self.faltantes.get(&(c, color)) {
            return r;
        }
        self.preparar();
        let mut orden: Vec<usize> = (0..self.caras.len()).filter(|&i| !color || self.caras[i].color).collect();
        orden.sort_by_key(|&i| {
            let f = &self.caras[i];
            u32::from(f.cursiva) * 10_000 + u32::from(f.peso.abs_diff(400))
        });
        let r = orden.into_iter().find(|&i| self.cubre(i, c));
        if self.faltantes.len() >= 8192 {
            self.faltantes.clear();
        }
        self.faltantes.insert((c, color), r);
        r
    }

    /// La letra de una familia que mejor casa con el pedido.
    fn de_familia(&mut self, familia: &str, peso: u16, cursiva: bool) -> Option<usize> {
        self.preparar();
        let mut n = normal(familia);
        if matches!(n.as_str(), "sans" | "sansserif") {
            n = String::from("notosans");
        }
        let generica_fija = matches!(n.as_str(), "mono" | "monospace");
        let color = n == "emoji";
        (0..self.caras.len())
            .filter(|&i| {
                let f = &self.caras[i];
                (generica_fija && f.fija && !f.color) || (color && f.color) || f.familias.iter().any(|x| normal(x) == n)
            })
            .min_by_key(|&i| {
                let f = &self.caras[i];
                let distancia = match f.pesos {
                    Some((a, z)) if peso >= a && peso <= z => 0,
                    _ => u32::from(f.peso.abs_diff(peso)),
                };
                u32::from(f.cursiva != cursiva) * 10_000 + distancia
            })
    }

    /// El número de la instancia de esa letra para ese pedido.
    fn instancia(&mut self, cara: Option<usize>, p: &Pedido, tamano: i32) -> u32 {
        let (mut negrita, mut cursiva, mut peso) = (p.peso >= 600, p.cursiva, 0);
        if let Some(f) = cara.and_then(|i| self.caras.get(i)) {
            let varia = f.pesos.is_some_and(|(a, z)| z > a);
            if varia {
                peso = p.peso;
            }
            let cubre = f.pesos.is_some_and(|(_, z)| z >= p.peso);
            negrita = p.peso >= 600 && !cubre && f.peso + 200 <= p.peso && !f.color;
            cursiva = p.cursiva && !f.cursiva && !f.color;
        }
        let ya = self.instancias.iter().position(|i| {
            i.cara == cara && i.tamano == tamano && i.negrita == negrita && i.cursiva == cursiva && i.peso == peso
        });
        if let Some(k) = ya {
            return k as u32;
        }
        let variacion = match cara {
            Some(i) if peso > 0 => self.abrir(i).and_then(|c| c.variacion(peso)).map(Rc::new),
            _ => None,
        };
        self.instancias.push(Instancia { cara, tamano, negrita, cursiva, peso, variacion, avances: BTreeMap::new(), paginas: Vec::new() });
        (self.instancias.len() - 1) as u32
    }

    /// El glifo, dibujado ahora si no estaba. En la de puntos, `gid` es el carácter.
    fn glifo(&mut self, inst: u32, gid: u32) -> Option<&Glifo> {
        let i = self.instancias.get(inst as usize)?;
        if let Some(k) = i.donde(gid) {
            return self.glifos.get(k);
        }
        let (cara, negrita, cursiva, tamano) = (i.cara, i.negrita, i.cursiva, i.tamano);
        let variacion = i.variacion.clone();
        let g = match cara {
            None => glifo::de_puntos(char::from_u32(gid).unwrap_or('\u{fffd}'), (tamano + 50) / 100, negrita, cursiva),
            Some(c) => match self.abrir(c) {
                Some(c) => {
                    let px = f64::from(tamano) / 100.0;
                    let forma = Forma {
                        px,
                        negrita: if negrita { (tamano * 8 / 100).max(64) as u32 } else { 0 },
                        cursiva,
                        variacion: variacion.as_deref(),
                    };
                    glifo::crear(&c, gid as u16, &forma)
                }
                None => Glifo::vacio(),
            },
        };
        if self.bytes + g.bytes() > MAX_CACHE {
            self.glifos.clear();
            self.instancias.iter_mut().for_each(|i| i.paginas.clear());
            self.bytes = 0;
        }
        self.bytes += g.bytes();
        let i = self.instancias.get_mut(inst as usize)?;
        let pagina = (gid >> 8) as usize;
        if i.paginas.len() <= pagina {
            i.paginas.resize_with(pagina + 1, || None);
        }
        i.paginas[pagina].get_or_insert_with(|| Box::new([SIN_DIBUJAR; 256]))[(gid & 255) as usize] = self.glifos.len() as u32;
        self.glifos.push(g);
        self.glifos.last()
    }

    /// El avance de un glifo en unidades de la fuente.
    fn avance(&mut self, inst: u32, c: &Cara, gid: u16) -> i32 {
        match self.instancias.get_mut(inst as usize) {
            Some(Instancia { variacion: Some(v), avances, .. }) => *avances.entry(gid).or_insert_with(|| c.avance(gid, Some(&**v))),
            _ => c.avance(gid, None),
        }
    }
}

/// El índice de las letras de la máquina, que abre solo las que se usan.
pub struct Coleccion {
    almacen: Rc<RefCell<Almacen>>,
    hechas: Vec<(Pedido, Rc<RefCell<Letra>>)>,
}

impl Coleccion {
    pub fn nueva(lector: Box<dyn Lector>) -> Coleccion {
        let almacen = Almacen {
            lector,
            indexado: false,
            vistos: BTreeSet::new(),
            caras: Vec::new(),
            abiertas: BTreeMap::new(),
            instancias: Vec::new(),
            glifos: Vec::new(),
            bytes: 0,
            faltantes: BTreeMap::new(),
        };
        Coleccion { almacen: Rc::new(RefCell::new(almacen)), hechas: Vec::new() }
    }

    pub fn elegir(&mut self, p: &Pedido) -> Rc<RefCell<Letra>> {
        if let Some((_, l)) = self.hechas.iter().find(|h| &h.0 == p) {
            return Rc::clone(l);
        }
        let l = Rc::new(RefCell::new(Letra::crear(Rc::clone(&self.almacen), p)));
        if self.hechas.len() >= MAX_LETRAS {
            self.hechas.remove(0);
        }
        self.hechas.push((p.clone(), Rc::clone(&l)));
        l
    }

    pub fn familias(&mut self) -> Vec<String> {
        let mut a = self.almacen.borrow_mut();
        a.preparar();
        let mut v: Vec<String> = a.caras.iter().filter_map(|c| c.familias.first().cloned()).collect();
        v.push(String::from(FAMILIA_PUNTOS));
        v.sort_unstable();
        v.dedup();
        v
    }

    /// Vuelve a mirar las carpetas; si hay letras nuevas, rehace las ya elegidas
    /// (las mismas, para quien las tenga) y devuelve `true`.
    pub fn revisar(&mut self) -> bool {
        {
            let mut a = self.almacen.borrow_mut();
            if !a.indexado || !a.indexar() {
                return false;
            }
        }
        for (p, l) in &self.hechas {
            let nueva = Letra::crear(Rc::clone(&self.almacen), p);
            if let Ok(mut l) = l.try_borrow_mut() {
                *l = nueva;
            }
        }
        true
    }
}

/// Un glifo ya puesto en un texto formado.
#[derive(Clone, Copy)]
struct Puesto {
    inst: u32,
    gid: u32,
    /// Desde el principio del texto y desde la línea base, en 1/64 de píxel.
    x: i32,
    /// Cuánto avanza.
    avance: i32,
    /// El corrimiento propio dentro de su lugar, en 1/64 de píxel.
    corrido: i32,
    /// El carácter del que salió.
    celda: u32,
    /// De una de las familias pedidas en primer lugar.
    propio: bool,
}

#[derive(Default)]
struct Formado {
    glifos: Vec<Puesto>,
    ancho: i32,
}

#[derive(Default)]
struct Guardados {
    nuevos: BTreeMap<String, Formado>,
    viejos: BTreeMap<String, Formado>,
}

impl Guardados {
    /// Si `t` está; lo de la generación vieja que se vuelve a usar pasa a la nueva.
    fn tiene(&mut self, t: &str) -> bool {
        if self.nuevos.contains_key(t) {
            return true;
        }
        let Some((t, f)) = self.viejos.remove_entry(t) else { return false };
        self.guardar(t, f);
        true
    }

    fn dar(&self, t: &str) -> Option<&Formado> {
        self.nuevos.get(t)
    }

    fn guardar(&mut self, t: String, f: Formado) {
        if self.nuevos.len() >= MAX_TEXTOS {
            self.viejos = core::mem::take(&mut self.nuevos);
        }
        self.nuevos.insert(t, f);
    }
}

pub struct Letra {
    almacen: Rc<RefCell<Almacen>>,
    pedido: Pedido,
    tamano: i32,
    /// Las instancias de las familias pedidas que están, en orden.
    elegidas: Vec<(Option<usize>, u32)>,
    alto: i32,
    subida: i32,
    celda: i32,
    textos: Guardados,
    /// Los de `dibujar_celdas`, formados sin interletraje.
    celdas: Guardados,
    /// Las búsquedas de `GSUB` que tocan en cada letra con los rasgos del pedido.
    planes: BTreeMap<usize, Rc<[(u16, u32)]>>,
}

/// Lo que se pega a lo de antes y va con su misma letra.
fn pegado(c: char) -> bool {
    matches!(c, '\u{200C}' | '\u{200D}' | '\u{FE00}'..='\u{FE0F}' | '\u{0300}'..='\u{036F}' | '\u{20D0}'..='\u{20FF}'
        | '\u{1F3FB}'..='\u{1F3FF}' | '\u{E0020}'..='\u{E007F}')
}

/// Lo que no se ve si la letra no lo tiene.
fn invisible(c: char) -> bool {
    matches!(c, '\u{200B}'..='\u{200F}' | '\u{2060}'..='\u{2064}' | '\u{FE00}'..='\u{FE0F}' | '\u{FEFF}' | '\u{E0000}'..='\u{E007F}')
        || (c.is_control() && c != '\t')
}

impl Letra {
    fn crear(almacen: Rc<RefCell<Almacen>>, p: &Pedido) -> Letra {
        // Cuartos de píxel, de 4 a 512.
        let tamano = if p.tamano <= 0 { 1600 } else { (p.tamano.clamp(400, 51_200) + 12) / 25 * 25 };
        let mut pedido = p.clone();
        if pedido.peso == 0 {
            pedido.peso = 400;
        }
        let mut elegidas = Vec::new();
        {
            let mut a = almacen.borrow_mut();
            for f in &pedido.familias {
                let cara = if normal(f) == FAMILIA_PUNTOS {
                    None
                } else {
                    match a.de_familia(f, pedido.peso, pedido.cursiva) {
                        Some(i) => Some(i),
                        None => continue,
                    }
                };
                let inst = a.instancia(cara, &pedido, tamano);
                elegidas.push((cara, inst));
            }
            if elegidas.is_empty() {
                let inst = a.instancia(None, &pedido, tamano);
                elegidas.push((None, inst));
            }
        }
        let px = (tamano + 50) / 100;
        let mut letra = Letra {
            almacen,
            pedido,
            tamano,
            elegidas,
            alto: px,
            subida: (px * 13 + 8) / 16,
            celda: (px / 2).max(1),
            textos: Guardados::default(),
            celdas: Guardados::default(),
            planes: BTreeMap::new(),
        };
        if let Some(i) = letra.elegidas[0].0 {
            let cara = letra.almacen.borrow_mut().abrir(i);
            if let Some(c) = cara {
                let a_px = |u: i32| (i64::from(u) * i64::from(tamano) / (100 * i64::from(c.unidades))) as i32;
                let arriba = |u: i32| {
                    let d = 100 * i64::from(c.unidades);
                    ((i64::from(u.max(0)) * i64::from(tamano) + d - 1) / d) as i32
                };
                let hueco = a_px(c.hueco);
                letra.subida = arriba(c.subida) + hueco / 2;
                letra.alto = (arriba(c.subida) + arriba(c.bajada) + hueco).max(1);
                let gid = ['0', 'M', ' '].iter().find_map(|&x| c.glifo(x));
                if let Some(g) = gid {
                    let ancho = i64::from(c.avance(g, None)) * i64::from(tamano);
                    let d = 100 * i64::from(c.unidades);
                    letra.celda = (((ancho + d / 2) / d) as i32).max(1);
                }
            }
        }
        letra
    }

    pub fn alto(&self) -> i32 {
        self.alto
    }

    pub fn subida(&self) -> i32 {
        self.subida
    }

    pub fn avance_celda(&self) -> i32 {
        self.celda
    }

    /// Los rasgos de `GSUB` que rigen.
    fn rasgos(&self) -> Vec<([u8; 4], u32)> {
        let mut r = self.pedido.rasgos.clone();
        let mut falta = |n: &[u8; 4]| {
            if !r.iter().any(|x| &x.0 == n) {
                r.push((*n, 1));
            }
        };
        falta(b"ccmp");
        falta(b"locl");
        falta(b"rlig");
        if self.pedido.ligaduras {
            falta(b"liga");
            falta(b"clig");
            falta(b"calt");
        }
        r
    }

    /// Con qué letra se dibuja `c`: (instancia, de cuál, si es de las primeras).
    fn quien(&self, a: &mut Almacen, c: char, color: bool) -> (u32, Option<usize>, bool) {
        if color && let Some(i) = a.quien_tiene(c, true) {
            return (a.instancia(Some(i), &self.pedido, self.tamano), Some(i), false);
        }
        for (k, &(cara, inst)) in self.elegidas.iter().enumerate() {
            let la_tiene = match cara {
                None => comun::fuente::cubre(c),
                Some(i) => a.cubre(i, c),
            };
            if la_tiene {
                return (inst, cara, k == 0);
            }
        }
        // Lo que la de puntos no tiene y las pedidas tampoco, en las demás.
        if !c.is_control()
            && c != ' '
            && let Some(i) = a.quien_tiene(c, false)
        {
            return (a.instancia(Some(i), &self.pedido, self.tamano), Some(i), false);
        }
        (a.instancia(None, &self.pedido, self.tamano), None, false)
    }

    /// Lo que hay que buscar en `GSUB` de la letra `k`, ya abierta en `c`.
    fn plan(&mut self, k: usize, c: &Cara) -> Rc<[(u16, u32)]> {
        if let Some(p) = self.planes.get(&k) {
            return Rc::clone(p);
        }
        let p: Rc<[(u16, u32)]> = if c.gsub.len() < 10 { Rc::new([]) } else { formar::busquedas(&c.gsub, &self.rasgos()).into() };
        self.planes.insert(k, Rc::clone(&p));
        p
    }

    fn formar(&mut self, t: &str, por_celdas: bool) -> Formado {
        let letras: Vec<char> = t.chars().take(MAX_TEXTO).collect();
        let almacen = Rc::clone(&self.almacen);
        let mut a = almacen.borrow_mut();
        // Qué letra toca a cada carácter.
        let mut de: Vec<(u32, Option<usize>, bool)> = Vec::with_capacity(letras.len());
        for (i, &c) in letras.iter().enumerate() {
            let sigue = letras.get(i + 1).copied();
            let color = matches!(c, '\u{1F1E6}'..='\u{1F1FF}' | '\u{1F300}'..='\u{1FAFF}') || sigue == Some('\u{FE0F}');
            let junto = pegado(c) || i.checked_sub(1).is_some_and(|j| letras[j] == '\u{200D}');
            let antes = de.last().copied().filter(|_| junto);
            let esta = match antes {
                Some(x) if invisible(c) || x.1.is_some_and(|k| a.cubre(k, c)) => x,
                _ => self.quien(&mut a, c, color),
            };
            de.push(esta);
        }
        let mut salida = Formado::default();
        let mut pluma = 0i64;
        let espaciado = i64::from(self.pedido.espaciado) * 64 / 100;
        let mut i = 0;
        while i < letras.len() {
            let (inst, cara, propio) = de[i];
            let mut j = i + 1;
            while j < letras.len() && de[j].0 == inst {
                j += 1;
            }
            let negrita = a.instancias.get(inst as usize).is_some_and(|x| x.negrita);
            let abierta = cara.and_then(|k| Some((k, a.abrir(k)?)));
            match abierta {
                Some((k, c)) => {
                    let mut g: Vec<G> = (i..j)
                        .filter_map(|k| {
                            let x = letras[k];
                            let gid = c.glifo(if x == '\t' { ' ' } else { x });
                            if gid.is_none() && invisible(x) {
                                return None;
                            }
                            Some(G { gid: gid.unwrap_or(0), celda: k as u32 })
                        })
                        .collect();
                    formar::sustituir(&c.gsub, &c.gdef, &c.preparadas, &self.plan(k, &c), &mut g);
                    let mut ajustes = alloc::vec![(0i32, 0i32); g.len()];
                    if !por_celdas {
                        formar::interletrar(&c.gpos, &c.kern, &c.gdef, &c.preparadas, &g, &self.pedido.rasgos, &mut ajustes);
                    }
                    let d = 100 * i64::from(c.unidades);
                    let lleva = |u: i64| u * i64::from(self.tamano) * 64 / d;
                    let extra = if negrita { i64::from(self.tamano) * 64 / 3200 } else { 0 };
                    for (g, (dx, da)) in g.iter().zip(ajustes) {
                        // Lo que diga la letra, acotado.
                        let avance = (lleva(i64::from(a.avance(inst, &c, g.gid))) + extra).clamp(0, 1 << 24);
                        let corrido = lleva(i64::from(dx)).clamp(-(1 << 24), 1 << 24);
                        salida.glifos.push(Puesto {
                            inst,
                            gid: u32::from(g.gid),
                            x: pluma as i32,
                            corrido: corrido as i32,
                            avance: avance as i32,
                            celda: g.celda,
                            propio,
                        });
                        pluma = (pluma + avance + lleva(i64::from(da)) + if avance > 0 { espaciado } else { 0 }).clamp(0, 1 << 30);
                    }
                }
                None => {
                    let px = (self.tamano + 50) / 100;
                    for (k, &x) in letras.iter().enumerate().take(j).skip(i) {
                        if invisible(x) || pegado(x) {
                            continue;
                        }
                        let pasos = if x == '\t' { 4 } else { 1 };
                        let avance = i64::from((px / 2).max(1) * pasos) * 64;
                        salida.glifos.push(Puesto {
                            inst,
                            gid: u32::from(if x == '\t' { ' ' } else { x }),
                            x: pluma as i32,
                            corrido: 0,
                            avance: avance as i32,
                            celda: k as u32,
                            propio,
                        });
                        pluma = (pluma + avance + espaciado).clamp(0, 1 << 30);
                    }
                }
            }
            i = j;
        }
        salida.ancho = pluma as i32;
        salida
    }

    /// El ancho en píxeles.
    pub fn medir(&mut self, t: &str) -> i32 {
        if !self.textos.tiene(t) {
            let f = self.formar(t, false);
            self.textos.guardar(String::from(t), f);
        }
        self.textos.dar(t).map_or(0, |f| (f.ancho + 32) >> 6)
    }

    /// Dibuja `t` desde `x` con la línea base en `base`; devuelve la columna que sigue.
    pub fn dibujar(&mut self, l: &mut Lienzo<'_>, x: i32, base: i32, t: &str, color: u32) -> i32 {
        let ancho = self.medir(t);
        let Some(f) = self.textos.dar(t) else { return x };
        let mut a = self.almacen.borrow_mut();
        let recorte = l.recorte();
        // Lo que queda del todo a un lado no se toca.
        let holgura = 4 * self.alto;
        if base + holgura < recorte.y || base - holgura > recorte.abajo() {
            return x + ancho;
        }
        for p in &f.glifos {
            let gx = x + ((p.x + p.corrido + 32) >> 6);
            if gx - holgura > recorte.derecha() || gx + holgura + (p.avance >> 6) < recorte.x {
                continue;
            }
            if let Some(g) = a.glifo(p.inst, p.gid) {
                pintar(l, g, gx + g.x, base + g.y, color);
            }
        }
        x + ancho
    }

    /// Un tramo de terminal: cada carácter de `texto` ocupa una celda de
    /// `ancho` × `alto` desde (x, y); un `\0` es la celda que sigue ocupando el
    /// carácter ancho de antes. Las ligaduras no cambian el ancho de las celdas, y las
    /// cajas y demás se dibujan para que unan exacto.
    #[allow(clippy::too_many_arguments)]
    pub fn dibujar_celdas(&mut self, l: &mut Lienzo<'_>, x: i32, y: i32, ancho: i32, alto: i32, texto: &str, color: u32) {
        if ancho <= 0 || alto <= 0 {
            return;
        }
        if !self.celdas.tiene(texto) {
            // Lo que se dibuja por programa y las continuaciones cortan las ligaduras.
            let limpio: String = texto.chars().map(|c| if c == '\0' || es_de_celda(c) { ' ' } else { c }).collect();
            let mut f = self.formar(&limpio, true);
            let originales: Vec<char> = texto.chars().take(MAX_TEXTO).collect();
            f.glifos.retain(|p| originales.get(p.celda as usize).is_some_and(|&c| c != '\0' && c != ' ' && !es_de_celda(c)));
            self.celdas.guardar(String::from(texto), f);
        }
        for (k, c) in texto.chars().take(MAX_TEXTO).enumerate() {
            if es_de_celda(c) {
                cajas::dibujar(l, Rect::nuevo(x + k as i32 * ancho, y, ancho, alto), c, color);
            }
        }
        let Some(f) = self.celdas.dar(texto) else { return };
        let base = y + (alto - self.alto) / 2 + self.subida;
        let mut a = self.almacen.borrow_mut();
        // Cuántas celdas ocupa el carácter de cada glifo se cuenta avanzando.
        let mut letras = texto.chars().enumerate().peekable();
        for p in &f.glifos {
            while letras.peek().is_some_and(|&(k, _)| k < p.celda as usize) {
                letras.next();
            }
            let mut ocupa = 1;
            let mut despues = letras.clone();
            despues.next();
            while despues.next().is_some_and(|(_, c)| c == '\0') {
                ocupa += 1;
            }
            let hueco = ocupa * ancho;
            let mut gx = x + p.celda as i32 * ancho + ((p.corrido + 32) >> 6);
            // Lo que viene de otra letra se centra en su hueco.
            if !p.propio && p.avance > 0 {
                gx += (hueco - ((p.avance + 32) >> 6)) / 2;
            }
            let Some(g) = a.glifo(p.inst, p.gid) else { continue };
            if !p.propio && g.ancho > hueco + ancho / 4 {
                pintar_encogido(l, g, x + p.celda as i32 * ancho, base, hueco, color);
            } else {
                pintar(l, g, gx + g.x, base + g.y, color);
            }
        }
    }
}

/// Pone un glifo con su esquina en (x, y).
fn pintar(l: &mut Lienzo<'_>, g: &Glifo, x: i32, y: i32, color: u32) {
    let ancho = g.ancho.max(0) as usize;
    let visto = Rect::nuevo(x, y, g.ancho, g.alto).cruzar(&l.recorte());
    for y1 in visto.y..visto.abajo() {
        let Some((x0, p)) = l.renglon(y1, visto.x, visto.ancho) else { continue };
        let desde = (y1 - y) as usize * ancho + (x0 - x) as usize;
        match &g.datos {
            Datos::Cobertura(v) => {
                let Some(v) = v.get(desde..desde + p.len()) else { continue };
                for (p, &c) in p.iter_mut().zip(v) {
                    if c != 0 {
                        *p = mezclar(*p, color, u32::from(c));
                    }
                }
            }
            Datos::Color(v) => {
                let Some(v) = v.get(desde..desde + p.len()) else { continue };
                for (p, &c) in p.iter_mut().zip(v) {
                    *p = mezclar(*p, c, color >> 24);
                }
            }
            Datos::Capas(capas) => {
                for (tinta, v) in capas {
                    let Some(v) = v.get(desde..desde + p.len()) else { continue };
                    let tinta = tinta.unwrap_or(color);
                    for (p, &c) in p.iter_mut().zip(v) {
                        if c != 0 {
                            *p = mezclar(*p, tinta, u32::from(c) * (color >> 24) / 255);
                        }
                    }
                }
            }
        }
    }
}

/// Un glifo más ancho que su hueco, reducido para caber (vecino más cercano de
/// cuatro muestras), con la línea base en su sitio.
fn pintar_encogido(l: &mut Lienzo<'_>, g: &Glifo, x: i32, base: i32, hueco: i32, color: u32) {
    let (w, h) = (i64::from(g.ancho), i64::from(g.alto));
    if w <= 0 || h <= 0 {
        return;
    }
    let nw = i64::from(hueco);
    let nh = (h * nw / w).max(1);
    let arriba = base + (i64::from(g.y) * nw / w) as i32;
    let en = |sx: i64, sy: i64| (sy * w + sx) as usize;
    for y in 0..nh {
        for dx in 0..nw {
            let muestras = [(1, 1), (3, 1), (1, 3), (3, 3)]
                .map(|(i, j)| en(((dx * 4 + i) * w / (nw * 4)).min(w - 1), ((y * 4 + j) * h / (nh * 4)).min(h - 1)));
            let (px, py) = (x + dx as i32, arriba + y as i32);
            match &g.datos {
                Datos::Cobertura(v) => {
                    let c: u32 = muestras.iter().map(|&m| v.get(m).map_or(0, |&c| u32::from(c))).sum();
                    l.punto(px, py, color, c / 4);
                }
                Datos::Color(v) => {
                    let mut suma = [0u32; 4];
                    for &m in &muestras {
                        let c = v.get(m).copied().unwrap_or(0);
                        let a = c >> 24;
                        suma[0] += a;
                        suma[1] += (c >> 16 & 255) * a;
                        suma[2] += (c >> 8 & 255) * a;
                        suma[3] += (c & 255) * a;
                    }
                    if suma[0] > 0 {
                        let c = (suma[0] / 4) << 24 | (suma[1] / suma[0]) << 16 | (suma[2] / suma[0]) << 8 | suma[3] / suma[0];
                        l.punto(px, py, c, color >> 24);
                    }
                }
                Datos::Capas(capas) => {
                    for (tinta, v) in capas {
                        let c: u32 = muestras.iter().map(|&m| v.get(m).map_or(0, |&c| u32::from(c))).sum();
                        l.punto(px, py, tinta.unwrap_or(color), c / 4 * (color >> 24) / 255);
                    }
                }
            }
        }
    }
}
