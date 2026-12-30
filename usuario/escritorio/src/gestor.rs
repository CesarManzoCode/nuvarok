//! Las ventanas y su lugar: espacios, acomodos y flotantes, foco, grupos,
//! animaciones y qué hay en cada punto. No sabe de canales ni de la pantalla: el
//! tiempo se le pasa, así se prueba entero.
//!
//! Cada pantalla es una **vista** que muestra un espacio; la primera es la
//! principal, con su esquina en (0, 0), y las demás se ponen con `poner_otras`. Las
//! coordenadas son las del plano donde están todas.

mod agrupar;
mod espacios;
mod foco;
mod raton;
mod regir;
mod ventanas;

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;
use core::sync::atomic::{AtomicU64, Ordering};

use dibujo::Rect;

use crate::acomodos::{Acomodo, Clase};
use crate::animaciones::{Animacion, Animaciones, Estilo as Modo, encogida, entre, entre_rects};
use crate::atajos::Direccion;
use crate::conducta::Conducta;
use crate::estilo::{Barra, Estilo};
use crate::grupos::{BordesDeGrupo, Grupo};
use crate::reglas::{AspectoDeVentana, Contiene, Estreno, Reglas, Rige};

pub use espacios::{DatosDeUno, Desliz};
pub use ventanas::Nueva;

/// Lados de un marco (para redimensionar).
pub mod lado {
    pub const IZQUIERDA: u8 = 1;
    pub const DERECHA: u8 = 2;
    pub const ARRIBA: u8 = 4;
    pub const ABAJO: u8 = 8;
}

/// Marco más chico al que se puede reducir una flotante.
const MINIMO: (i32, i32) = (160, 90);

/// Qué imagen es y qué partes cambiaron desde que se llevó a la gráfica.
#[derive(Debug)]
pub struct Marca {
    numero: u64,
    sucias: Cell<[Rect; PARTES]>,
}

/// Cuántas partes separadas se recuerdan.
const PARTES: usize = 6;

/// Cualquier imagen cabe.
const ENTERA: Rect = Rect::nuevo(0, 0, i32::MAX, i32::MAX);
const NINGUNA: [Rect; PARTES] = [Rect::nuevo(0, 0, 0, 0); PARTES];

fn area(r: &Rect) -> i64 {
    i64::from(r.ancho) * i64::from(r.alto)
}

impl Default for Marca {
    fn default() -> Marca {
        static SIGUIENTE: AtomicU64 = AtomicU64::new(1);
        let m = Marca { numero: SIGUIENTE.fetch_add(1, Ordering::Relaxed), sucias: Cell::new(NINGUNA) };
        m.toda();
        m
    }
}

impl Clone for Marca {
    fn clone(&self) -> Marca {
        Marca::default()
    }
}

impl Marca {
    pub fn numero(&self) -> u64 {
        self.numero
    }

    pub fn toda(&self) {
        let mut v = NINGUNA;
        v[0] = ENTERA;
        self.sucias.set(v);
    }

    pub fn ensuciar(&self, r: Rect) {
        if r.vacio() {
            return;
        }
        let mut v = self.sucias.get();
        // Junto con la que menos crezca, si al juntarlas no se lleva casi nada de más o si
        // ya no queda dónde recordarla aparte.
        let crece = |s: &Rect| area(&s.unir(&r)) - area(s) - area(&r);
        let libre = v.iter().position(Rect::vacio);
        let mejor = (0..PARTES).filter(|k| !v[*k].vacio()).min_by_key(|k| crece(&v[*k]));
        match (mejor, libre) {
            (Some(k), _) if crece(&v[k]) <= area(&r) / 4 => v[k] = v[k].unir(&r),
            (_, Some(k)) => v[k] = r,
            (Some(k), None) => v[k] = v[k].unir(&r),
            (None, None) => {}
        }
        self.sucias.set(v);
    }

    /// Lo que cambió desde la última vez.
    pub fn tomar(&self) -> impl Iterator<Item = Rect> + use<> {
        self.sucias.replace(NINGUNA).into_iter().filter(|r| !r.vacio())
    }
}

/// Los píxeles que presentó el programa (la copia del escritorio). Quien los cambia lo
/// dice en `marca`.
#[derive(Clone, Debug, Default)]
pub struct Contenido {
    pub pixeles: Vec<u32>,
    pub ancho: i32,
    pub alto: i32,
    /// Tiene algún píxel que deja ver lo de atrás.
    pub translucido: bool,
    pub marca: Marca,
}

impl Contenido {
    /// Pasa a ser `otro` sin dejar de ser la misma imagen para la gráfica.
    pub fn cambiar_por(&mut self, otro: Contenido) {
        let marca = core::mem::take(&mut self.marca);
        marca.toda();
        *self = Contenido { marca, ..otro };
    }
}

/// Algo que va de un valor a otro: desde cuál, cuándo empezó y cómo.
#[derive(Clone, Debug)]
struct Paso<T> {
    desde: T,
    inicio: u64,
    como: Rc<Animacion>,
}

#[derive(Clone, Debug)]
pub struct Ventana {
    pub id: u32,
    pub titulo: String,
    pub titulo_inicial: String,
    /// El nombre del programa, y de qué distribución de Linux es (vacía: de Nuvarok).
    pub programa: String,
    pub distribucion: String,
    pub dialogo: bool,
    /// La que tenía el foco cuando se abrió un diálogo.
    pub madre: Option<u32>,
    pub flotante: bool,
    pub completa: bool,
    /// Todo el lugar del mosaico, con las barras a la vista.
    pub maximizada: bool,
    /// Lo que se le dice al programa si no es lo que cubre.
    pub dicha: Option<(bool, bool)>,
    /// Fuera de la vista hasta que se restaure, y desde cuándo.
    pub minimizada: bool,
    pub oculta_desde: u64,
    /// Detrás de la activa de su grupo, o tragada por la que abrió.
    pub escondida: bool,
    /// En todos los espacios de su pantalla.
    pub fijada: bool,
    /// En el mosaico, con el tamaño que pidió.
    pub seudo: bool,
    pub urgente: bool,
    /// Sin borde ni título.
    pub sin_marco: bool,
    pub espacio: usize,
    pub grupo: Option<u32>,
    /// La que se tragó, y si se la está enseñando.
    pub traga: Option<(u32, bool)>,
    pub etiquetas: Vec<String>,
    pub contiene: Contiene,
    /// El tamaño que pidió para su contenido.
    pub pedido: (i32, i32),
    /// El marco cuando flota.
    pub libre: Rect,
    /// Dónde tiene que estar.
    pub marco: Rect,
    /// Dónde se ve ahora.
    pub visto: Rect,
    pub alfa: u32,
    pub contenido: Contenido,
    /// Las pestañas del grupo y la barra de título, ya pintadas.
    pub adorno: Contenido,
    /// Con qué se pintó el adorno.
    pub adorno_de: u64,
    /// Lo que rige en ella: el espacio, las reglas y lo que se le puso a mano.
    pub aspecto: AspectoDeVentana,
    pub propias: AspectoDeVentana,
    /// Antes de esa hora no se deja cerrar.
    pub no_cerrar_hasta: u64,
    /// Dónde estaba el puntero, desde su esquina, cuando perdió el foco.
    pub puntero: Option<(i32, i32)>,
    /// Cambia cuando cambia lo que miran las reglas y no está en `firma`.
    version: u32,
    firma: (u64, u32, u32),
    reglas: Vec<u16>,
    mueve: Option<Paso<Rect>>,
    funde: Option<Paso<u32>>,
    estirar: bool,
    nueva: bool,
}

#[derive(Clone, Debug)]
struct Fantasma {
    v: Ventana,
    alfa: u32,
    fin: Rect,
    inicio: u64,
    mueve: Option<Rc<Animacion>>,
    funde: Option<Rc<Animacion>>,
}

#[derive(Clone, Debug, Default)]
struct Espacio {
    /// Como lo llaman las reglas: `3`, `web` o `especial:notas`. Vacío: no se usa.
    nombre: String,
    /// El nombre que se le puso a uno numerado.
    rotulo: String,
    especial: bool,
    acomodo: Acomodo,
    /// El acomodo que se le puso a mano.
    clase: Option<Clase>,
    /// Las ventanas por orden de foco; la última lo tiene.
    historia: Vec<u32>,
    /// La pantalla donde se ve: al volver a conectarla, vuelve a ella.
    hogar: Option<ClaveVista>,
    /// El lugar de la pantalla para la que se acomodó.
    pantalla: Rect,
    /// De cuál se vino.
    previo: Option<usize>,
    rige: Option<Rige>,
    /// Cambia cuando cambia lo que rige en él.
    version: u32,
}

/// Con qué se reconoce una pantalla: su gráfica y su conector.
pub type ClaveVista = (u32, u32);

/// La de la pantalla principal, sea cual sea.
const PRINCIPAL: ClaveVista = (u32::MAX, u32::MAX);

/// El paso de un espacio a otro.
#[derive(Clone, Debug)]
struct Transicion {
    de: usize,
    inicio: u64,
    /// Hacia qué lado.
    sentido: i32,
    /// Lo que ya iba recorrido al empezar (65536 = todo).
    desde: i32,
    entra: Option<Rc<Animacion>>,
    sale: Option<Rc<Animacion>>,
    /// Los que las reglas del espacio digan.
    estilo: Option<Modo>,
}

/// Uno especial que se abre o se cierra encima.
#[derive(Clone, Debug)]
struct DeEspecial {
    espacio: usize,
    abre: bool,
    inicio: u64,
    como: Rc<Animacion>,
}

/// Una pantalla y el espacio que muestra. Ningún espacio está en dos.
#[derive(Clone, Debug)]
struct Vista {
    clave: ClaveVista,
    nombre: String,
    pantalla: Rect,
    espacio: usize,
    /// El que está abierto encima.
    especial: Option<usize>,
    /// El que se veía antes.
    previo: Option<usize>,
    /// Lo que toman las barras: arriba, derecha, abajo, izquierda.
    reserva: [i32; 4],
    transicion: Option<Transicion>,
    de_especial: Option<DeEspecial>,
    /// Los dedos llevan el espacio: el de al lado y cuánto se ve de él, en puntos.
    desliz: Option<(usize, i32)>,
}

impl Vista {
    fn nueva(clave: ClaveVista, pantalla: Rect, espacio: usize) -> Vista {
        Vista {
            clave,
            nombre: String::new(),
            pantalla,
            espacio,
            especial: None,
            previo: None,
            reserva: [0; 4],
            transicion: None,
            de_especial: None,
            desliz: None,
        }
    }

    /// Lo que queda sin las barras.
    fn libre(&self) -> Rect {
        con_lados(self.pantalla, self.reserva)
    }
}

/// Quita a `r` esos puntos de cada lado: arriba, derecha, abajo, izquierda.
pub(crate) fn con_lados(r: Rect, l: [i32; 4]) -> Rect {
    Rect::nuevo(r.x + l[3], r.y + l[0], (r.ancho - l[1] - l[3]).max(1), (r.alto - l[0] - l[2]).max(1))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Medidas {
    pub pantalla: Rect,
    pub barra: Barra,
    pub barra_alto: i32,
    pub separacion: i32,
    pub margen: i32,
    pub borde: i32,
    /// Alto de la barra de título (0 si no hay).
    pub titulo: i32,
    pub escala: i32,
    pub flotante: bool,
    pub espacios: usize,
    /// Cuánto dura una animación (0: no hay).
    pub animacion_ns: u64,
}

impl Medidas {
    pub fn de(e: &Estilo, ancho: i32, alto: i32) -> Medidas {
        Medidas {
            pantalla: Rect::nuevo(0, 0, ancho, alto),
            barra: e.barra,
            barra_alto: e.barra_alto,
            separacion: e.separacion,
            margen: e.margen,
            borde: e.borde,
            titulo: if e.barra_de_titulo { alto_de_titulo(e.escala) } else { 0 },
            escala: e.escala,
            flotante: e.flotante,
            espacios: e.espacios,
            animacion_ns: if e.animaciones { u64::from(e.animacion_ms) * 1_000_000 } else { 0 },
        }
    }

    pub fn barra_rect(&self) -> Rect {
        let p = self.pantalla;
        match self.barra {
            Barra::Arriba => Rect::nuevo(0, 0, p.ancho, self.barra_alto),
            Barra::Abajo => Rect::nuevo(0, p.alto - self.barra_alto, p.ancho, self.barra_alto),
            Barra::No => Rect::default(),
        }
    }
}

pub fn alto_de_titulo(escala: i32) -> i32 {
    16 * escala + 8
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Boton {
    Cerrar,
    Completa,
    Flotar,
}

/// Lo que hay en un punto de una ventana.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zona {
    /// Coordenadas dentro del contenido.
    Contenido(i32, i32),
    Titulo,
    /// Cuál de `Conducta::botones`.
    Boton(usize),
    /// Una pestaña de su grupo.
    Pestana(usize),
    /// Bits de `lado`.
    Borde(u8),
}

/// Algo que dibujar, de atrás hacia delante.
#[derive(Clone, Copy, Debug)]
pub struct Item {
    pub id: u32,
    /// Se está cerrando: está entre los fantasmas.
    pub fantasma: bool,
    pub rect: Rect,
    pub alfa: u32,
    pub activa: bool,
    pub estirar: bool,
    /// 65536 es su tamaño.
    pub escala: i32,
    pub giro: i32,
    /// Fuera de aquí no se dibuja.
    pub recorte: Rect,
    pub espacio: usize,
}

/// Quién se ve en un espacio.
#[derive(Clone, Copy)]
struct Vision {
    completa: Option<u32>,
    /// En el mosaico solo se ve esta.
    sola: Option<u32>,
}

impl Vision {
    /// En qué capa va: 0 el mosaico, 1 las que flotan. `None`: no se ve.
    fn capa(&self, v: &Ventana) -> Option<u8> {
        if v.minimizada || v.escondida {
            return None;
        }
        match self.completa {
            Some(c) if c == v.id => Some(0),
            Some(_) => v.dialogo.then_some(1),
            None if v.flotante => Some(1),
            None => self.sola.is_none_or(|s| s == v.id).then_some(0),
        }
    }
}

pub struct Gestor {
    pub medidas: Medidas,
    pub conducta: Conducta,
    pub animaciones: Animaciones,
    pub reglas: Reglas,
    version_reglas: u32,
    /// De atrás hacia delante (entre las flotantes).
    ventanas: Vec<Ventana>,
    fantasmas: Vec<Fantasma>,
    /// Los numerados y detrás los que tienen nombre.
    espacios: Vec<Espacio>,
    /// El espacio con el foco: el de la vista activa, o el especial que tiene encima.
    pub actual: usize,
    vistas: Vec<Vista>,
    activa: usize,
    siguiente: u32,
    grupos: Vec<Grupo>,
    /// Ningún grupo deja entrar ni salir.
    pub grupos_bloqueados: bool,
    /// Todas las ventanas por orden de foco.
    recientes: Vec<u32>,
    /// La que se arrastra con el ratón, con su marco de mientras.
    arrastre: Option<(u32, Rect)>,
    puntero: (i32, i32),
    /// Tamaños que recuerdan las flotantes: programa, título y medida.
    recordados: Vec<(String, String, (i32, i32))>,
    // Se reutilizan para no reservar cada vez.
    lugares: Vec<(u32, Rect)>,
    cuales: Vec<u16>,
    /// Los colores del borde de los grupos.
    pub bordes: BordesDeGrupo,
}

/// Qué tan lejos está `otro` de `de` en esa dirección; `None` si no está de ese lado.
fn hacia(de: Rect, otro: Rect, d: Direccion) -> Option<i64> {
    let centro = |r: Rect| (i64::from(r.x) * 2 + i64::from(r.ancho), i64::from(r.y) * 2 + i64::from(r.alto));
    let ((cx, cy), (x, y)) = (centro(de), centro(otro));
    let (avance, desvio) = match d {
        Direccion::Izquierda => (cx - x, (cy - y).abs()),
        Direccion::Derecha => (x - cx, (cy - y).abs()),
        Direccion::Arriba => (cy - y, (cx - x).abs()),
        Direccion::Abajo => (y - cy, (cx - x).abs()),
    };
    (avance > 0).then_some(avance + 2 * desvio)
}

impl Gestor {
    pub fn nuevo(medidas: Medidas) -> Gestor {
        let mut g = Gestor {
            medidas,
            conducta: Conducta::de_medidas(&medidas),
            animaciones: Animaciones::fabrica(medidas.animacion_ns),
            reglas: Reglas::default(),
            version_reglas: 1,
            ventanas: Vec::new(),
            fantasmas: Vec::new(),
            espacios: Vec::new(),
            actual: 0,
            vistas: alloc::vec![Vista::nueva(PRINCIPAL, medidas.pantalla, 0)],
            activa: 0,
            siguiente: 1,
            grupos: Vec::new(),
            grupos_bloqueados: false,
            recientes: Vec::new(),
            arrastre: None,
            puntero: (0, 0),
            recordados: Vec::new(),
            lugares: Vec::new(),
            cuales: Vec::new(),
            bordes: BordesDeGrupo::default(),
        };
        g.vistas[0].nombre = String::from("principal");
        g.numerar();
        g.asentar();
        g.regir_espacios();
        g
    }

    /// Aplica medidas nuevas (cambió la configuración o la pantalla).
    pub fn medir(&mut self, medidas: Medidas, ahora: u64) {
        self.medidas = medidas;
        self.vistas[0].pantalla = medidas.pantalla;
        if !self.conducta.leida {
            self.conducta = Conducta::de_medidas(&medidas);
            self.animaciones = Animaciones::fabrica(medidas.animacion_ns);
        }
        self.numerar();
        self.asentar();
        self.acomodar(ahora);
    }

    /// Lo que dice la configuración, ya leído.
    pub fn configurar(&mut self, conducta: Conducta, animaciones: Animaciones, reglas: Reglas, ahora: u64) {
        (self.conducta, self.animaciones, self.reglas) = (conducta, animaciones, reglas);
        self.version_reglas = self.version_reglas.wrapping_add(1);
        for e in &mut self.espacios {
            e.rige = None;
            e.version = e.version.wrapping_add(1);
        }
        self.numerar();
        self.abrir_persistentes();
        self.asentar();
        self.acomodar(ahora);
        self.revisar_reglas(ahora);
    }

    pub fn ventana(&self, id: u32) -> Option<&Ventana> {
        self.ventanas.iter().find(|v| v.id == id)
    }

    pub fn ventana_mut(&mut self, id: u32) -> Option<&mut Ventana> {
        self.ventanas.iter_mut().find(|v| v.id == id)
    }

    /// Todas, de atrás hacia delante.
    pub fn ventanas(&self) -> impl Iterator<Item = &Ventana> {
        self.ventanas.iter()
    }

    pub fn ventanas_mut(&mut self) -> impl Iterator<Item = &mut Ventana> {
        self.ventanas.iter_mut()
    }

    pub fn fantasma(&self, id: u32) -> Option<&Ventana> {
        self.fantasmas.iter().find(|f| f.v.id == id).map(|f| &f.v)
    }

    pub fn cuantas(&self) -> usize {
        self.ventanas.len()
    }

    /// Un número que no usa ninguna ventana del mosaico.
    pub fn numero_nuevo(&mut self) -> u32 {
        let id = self.siguiente;
        self.siguiente += 1;
        id
    }

    pub fn quitar_marco(&mut self, id: u32, ahora: u64) {
        if let Some(v) = self.ventana_mut(id) {
            v.sin_marco = true;
            v.tocar();
        }
        self.acomodar(ahora);
    }

    /// Dónde está el puntero, para lo que se acomoda según él.
    pub fn poner_puntero(&mut self, puntero: (i32, i32)) {
        self.puntero = puntero;
    }

    // --- El lugar de cada una -----------------------------------------------------------------

    /// La animación de esa rama para una ventana, si la tiene.
    fn animacion_de(&self, v: &Ventana, rama: &str) -> Option<Rc<Animacion>> {
        if v.aspecto.animar == Some(false) {
            return None;
        }
        self.animaciones.para(rama)
    }

    /// Calcula dónde va cada ventana y arranca las animaciones de las que se
    /// mueven.
    pub fn acomodar(&mut self, ahora: u64) {
        self.regir_espacios();
        let mut lugares = core::mem::take(&mut self.lugares);
        for n in 0..self.espacios.len() {
            if self.espacios[n].nombre.is_empty() {
                continue;
            }
            let pantalla = self.pantalla_del(n);
            // El espacio cambió de pantalla: las flotantes van con él.
            let antes = core::mem::replace(&mut self.espacios[n].pantalla, pantalla);
            if !antes.vacio() && (antes.x, antes.y) != (pantalla.x, pantalla.y) {
                for v in self.ventanas.iter_mut().filter(|v| v.espacio == n) {
                    v.libre.x += pantalla.x - antes.x;
                    v.libre.y += pantalla.y - antes.y;
                }
            }
            let mut acomodo = core::mem::take(&mut self.espacios[n].acomodo);
            self.con_mesa(n, |mesa| acomodo.repartir(mesa, &mut lugares));
            self.espacios[n].acomodo = acomodo;
            for &(id, r) in &lugares {
                let Some(i) = self.ventanas.iter().position(|v| v.id == id) else { continue };
                self.ventanas[i].marco = self.en_su_lugar(&self.ventanas[i], r);
            }
        }
        self.lugares = lugares;
        for i in 0..self.ventanas.len() {
            self.colocar_una(i, ahora);
        }
    }

    /// El marco de una del mosaico a la que le tocó `r`.
    fn en_su_lugar(&self, v: &Ventana, r: Rect) -> Rect {
        let mut m = r;
        if v.seudo {
            let (ancho, alto) = self.marco_para(v, v.pedido);
            (m.ancho, m.alto) = (ancho.min(r.ancho), alto.min(r.alto));
        }
        if self.conducta.limites_en_mosaico {
            let (menor, mayor) = self.limites(v);
            m.ancho = m.ancho.clamp(menor.0.min(r.ancho), mayor.0);
            m.alto = m.alto.clamp(menor.1.min(r.alto), mayor.1);
        }
        Rect::nuevo(r.x + (r.ancho - m.ancho) / 2, r.y + (r.alto - m.alto) / 2, m.ancho, m.alto)
    }

    fn colocar_una(&mut self, i: usize, ahora: u64) {
        let n = self.ventanas[i].espacio;
        if self.ventanas[i].escondida || self.espacios.get(n).is_none_or(|e| e.nombre.is_empty()) {
            return;
        }
        let (pantalla, visible) = (self.pantalla_del(n), self.visible(n));
        let area = self.area_de(n);
        let arrastre = self.arrastre.filter(|a| a.0 == self.ventanas[i].id);
        let siempre_dentro = self.conducta.siempre_dentro;
        let flotante = self.area_para_flotar(n);
        let v = &mut self.ventanas[i];
        if v.flotante {
            if siempre_dentro && arrastre.is_none() {
                v.libre.x = v.libre.x.min(flotante.derecha() - v.libre.ancho).max(flotante.x);
                v.libre.y = v.libre.y.min(flotante.abajo() - v.libre.alto).max(flotante.y);
            }
            // El título queda siempre al alcance del ratón.
            v.libre.x = v.libre.x.min(pantalla.derecha() - 60).max(pantalla.x - v.libre.ancho + 60);
            v.libre.y = v.libre.y.min(pantalla.abajo() - 30).max(pantalla.y);
            v.marco = v.libre;
        }
        if v.maximizada {
            v.marco = area;
        }
        if v.completa {
            v.marco = pantalla;
        }
        if let Some((_, r)) = arrastre {
            v.marco = r;
        }
        let v = &self.ventanas[i];
        if v.nueva {
            let mueve = self.animacion_de(v, "ventana_abrir").filter(|_| visible);
            let funde = self.animacion_de(v, "fundido_abrir").filter(|_| visible);
            let estilo = v.aspecto.animacion.or(mueve.as_ref().and_then(|a| a.estilo)).unwrap_or(Modo::Crecer(None));
            let v = &mut self.ventanas[i];
            v.nueva = false;
            (v.visto, v.alfa, v.estirar) = (v.marco, 255, false);
            if let Some(como) = mueve {
                v.visto = estilo.orilla(v.marco, pantalla);
                v.estirar = estilo.estira();
                v.mueve = Some(Paso { desde: v.visto, inicio: ahora, como });
            }
            if let Some(como) = funde {
                v.alfa = 0;
                v.funde = Some(Paso { desde: 0, inicio: ahora, como });
            }
        } else if !visible || (arrastre.is_some() && !self.animaciones.al_arrastrar) {
            self.ventanas[i].asentar();
        } else if v.marco != v.visto {
            match self.animacion_de(v, "ventana_mover") {
                Some(como) => {
                    let v = &mut self.ventanas[i];
                    v.mueve = Some(Paso { desde: v.visto, inicio: ahora, como });
                }
                None => self.ventanas[i].asentar(),
            }
        } else {
            self.ventanas[i].mueve = None;
        }
    }

    /// Avanza las animaciones; `true` si algo sigue moviéndose.
    pub fn animar(&mut self, ahora: u64) -> bool {
        let mut sigue = false;
        for v in &mut self.ventanas {
            if let Some(p) = &v.mueve {
                let (s, listo) = p.como.progreso(p.inicio, ahora);
                v.visto = if listo { v.marco } else { entre_rects(p.desde, v.marco, s) };
                if listo {
                    (v.mueve, v.estirar) = (None, false);
                } else {
                    sigue = true;
                }
            }
            if let Some(p) = &v.funde {
                let (s, listo) = p.como.progreso(p.inicio, ahora);
                v.alfa = if listo { 255 } else { entre(p.desde as i32, 255, s).clamp(0, 255) as u32 };
                if listo {
                    v.funde = None;
                } else {
                    sigue = true;
                }
            }
        }
        self.fantasmas.retain_mut(|f| {
            let paso = |a: &Option<Rc<Animacion>>| a.as_ref().map_or((65536, true), |a| a.progreso(f.inicio, ahora));
            let ((s, uno), (t, otro)) = (paso(&f.mueve), paso(&f.funde));
            f.v.visto = if f.mueve.is_some() { entre_rects(f.v.marco, f.fin, s) } else { f.v.marco };
            f.v.alfa = if f.funde.is_some() { entre(f.alfa as i32, 0, t).clamp(0, 255) as u32 } else { f.alfa };
            sigue |= !(uno && otro);
            !(uno && otro)
        });
        for v in &mut self.vistas {
            if let Some(t) = &v.transicion {
                let sin = |a: &Option<Rc<Animacion>>| a.as_ref().is_none_or(|a| a.progreso(t.inicio, ahora).1);
                if sin(&t.entra) && sin(&t.sale) {
                    v.transicion = None;
                } else {
                    sigue = true;
                }
            }
            if let Some(t) = &v.de_especial {
                if t.como.progreso(t.inicio, ahora).1 {
                    v.de_especial = None;
                } else {
                    sigue = true;
                }
            }
        }
        sigue
    }

    // --- Lo que se ve ---------------------------------------------------------------------------

    fn vision(&self, n: usize) -> Vision {
        let completa = self.completa_de(n);
        let e = &self.espacios[n];
        let en_mosaico = |id: &&u32| self.ventana(**id).is_some_and(|v| !v.flotante && !v.escondida);
        let sola = if e.acomodo.de_una() {
            e.historia.iter().rev().find(en_mosaico).copied()
        } else {
            self.ventanas.iter().find(|v| v.espacio == n && v.maximizada && !v.flotante && !v.minimizada && !v.escondida).map(|v| v.id)
        };
        Vision { completa, sola }
    }

    /// Lo que se ve de un espacio, de atrás hacia delante, corrido y con esa opacidad.
    fn de_espacio(&self, n: usize, (dx, dy): (i32, i32), alfa: i32, recorte: Rect, en: &mut Vec<Item>) {
        if self.espacios.get(n).is_none_or(|e| e.nombre.is_empty()) {
            return;
        }
        // Con varias pantallas solo una ventana tiene el foco.
        let con_foco = n == self.actual || (self.vistas.len() == 1 && self.vistas[0].especial.is_none());
        let foco = self.espacios[n].historia.last().copied().filter(|_| con_foco);
        let vision = self.vision(n);
        for capa in 0..2 {
            for v in self.ventanas.iter().filter(|v| v.espacio == n && vision.capa(v) == Some(capa)) {
                let mut rect = v.visto;
                let mut alfa = (v.alfa as i32 * alfa) >> 16;
                if v.fijada {
                    alfa = v.alfa as i32;
                } else {
                    (rect.x, rect.y) = (rect.x + dx, rect.y + dy);
                }
                if v.visto.cruzar(&self.espacios[n].pantalla).vacio() && !v.flotante {
                    continue;
                }
                en.push(Item {
                    id: v.id,
                    fantasma: false,
                    rect,
                    alfa: alfa.clamp(0, 255) as u32,
                    activa: foco == Some(v.id),
                    estirar: v.estirar,
                    escala: 65536,
                    giro: 0,
                    recorte,
                    espacio: n,
                });
            }
        }
    }

    /// Lo que se ve en la pantalla principal.
    pub fn escena(&self, ahora: u64, en: &mut Vec<Item>) {
        self.escena_de(0, ahora, en);
    }

    /// Lo que se ve en una pantalla, en coordenadas del plano.
    pub fn escena_de(&self, vista: usize, ahora: u64, en: &mut Vec<Item>) {
        en.clear();
        let Some(w) = self.vistas.get(vista) else { return };
        let (pantalla, espacio) = (w.pantalla, w.espacio);
        let ancho = pantalla.ancho + self.conducta.entre_espacios;
        if let Some((otro, visto)) = w.desliz {
            self.de_espacio(espacio, (-visto, 0), 65536, pantalla, en);
            self.de_espacio(otro, (visto.signum() * ancho - visto, 0), 65536, pantalla, en);
        } else if let Some(t) = &w.transicion {
            let paso = |a: &Option<Rc<Animacion>>, entra: bool| {
                let Some(a) = a else { return if entra { ((0, 0), 65536) } else { ((0, 0), 0) } };
                let s = t.desde + ((i64::from(65536 - t.desde) * i64::from(a.progreso(t.inicio, ahora).0)) >> 16) as i32;
                corrimiento(t.estilo.or(a.estilo), s, t.sentido, entra, pantalla, self.conducta.entre_espacios)
            };
            let (sale, alfa) = paso(&t.sale, false);
            if alfa > 0 {
                self.de_espacio(t.de, sale, alfa, pantalla, en);
            }
            let (entra, alfa) = paso(&t.entra, true);
            self.de_espacio(espacio, entra, alfa, pantalla, en);
        } else {
            self.de_espacio(espacio, (0, 0), 65536, pantalla, en);
        }
        let especial = w.especial;
        match &w.de_especial {
            Some(t) => {
                let s = t.como.progreso(t.inicio, ahora).0;
                let s = if t.abre { s } else { 65536 - s };
                let estilo = t.como.estilo.unwrap_or(Modo::DeslizarVertical);
                let (d, alfa) = corrimiento(Some(estilo), s, -1, true, pantalla, 0);
                self.de_espacio(t.espacio, d, alfa, pantalla, en);
            }
            None => {
                if let Some(n) = especial {
                    self.de_espacio(n, (0, 0), 65536, pantalla, en);
                }
            }
        }
        for f in self.fantasmas.iter().filter(|f| f.v.espacio == espacio || Some(f.v.espacio) == especial) {
            let v = &f.v;
            en.push(Item {
                id: v.id,
                fantasma: true,
                rect: v.visto,
                alfa: v.alfa,
                activa: false,
                estirar: v.estirar,
                escala: 65536,
                giro: 0,
                recorte: pantalla,
                espacio: v.espacio,
            });
        }
        let Some((id, _)) = self.arrastre else { return };
        if let Some(i) = en.iter().position(|x| x.id == id && !x.fantasma) {
            let x = en.remove(i);
            en.push(x);
        } else if let Some(v) = self.ventana(id)
            && self.visible(v.espacio)
            && !v.visto.cruzar(&pantalla).vacio()
        {
            // La que se arrastra se ve también en la pantalla a la que entra.
            en.push(Item {
                id,
                fantasma: false,
                rect: v.visto,
                alfa: v.alfa,
                activa: true,
                estirar: v.estirar,
                escala: 65536,
                giro: 0,
                recorte: pantalla,
                espacio: v.espacio,
            });
        }
    }

    /// Si la ventana está en un espacio a la vista.
    pub fn a_la_vista(&self, id: u32) -> bool {
        self.ventana(id).is_some_and(|v| self.visible(v.espacio) && self.vision(v.espacio).capa(v).is_some())
    }

    // --- Las partes de una ventana ----------------------------------------------------------------

    /// Si lleva borde, título y lo demás.
    pub fn con_adornos(&self, v: &Ventana) -> bool {
        !(v.completa || v.sin_marco) && v.aspecto.adornos != Some(false)
    }

    /// El grosor de su borde.
    pub fn borde_de(&self, v: &Ventana) -> i32 {
        if !self.con_adornos(v) {
            return 0;
        }
        let del_espacio = || self.espacios.get(v.espacio)?.rige.as_ref()?.espacio.borde;
        v.aspecto.borde.or_else(del_espacio).unwrap_or(self.medidas.borde)
    }

    /// Lo que mide de alto su barra de título.
    pub fn barra_de_titulo(&self, v: &Ventana) -> i32 {
        if !self.con_adornos(v) {
            return 0;
        }
        let lleva = v.aspecto.titulo.unwrap_or(v.dialogo || self.conducta.titulo);
        if lleva { self.conducta.titulo_alto } else { 0 }
    }

    /// Todo lo que va entre el borde de arriba y el contenido: pestañas y título.
    pub fn titulo_de(&self, v: &Ventana) -> i32 {
        self.barra_de_titulo(v) + self.alto_de_pestanas(v)
    }

    /// El lugar del contenido dentro de un marco.
    pub fn cliente(&self, v: &Ventana, marco: Rect) -> Rect {
        let (b, t) = (self.borde_de(v), self.titulo_de(v));
        Rect::nuevo(marco.x + b, marco.y + b + t, (marco.ancho - 2 * b).max(1), (marco.alto - 2 * b - t).max(1))
    }

    /// El marco para un contenido de esa medida.
    fn marco_para(&self, v: &Ventana, (ancho, alto): (i32, i32)) -> (i32, i32) {
        let (b, t) = (self.borde_de(v), self.titulo_de(v));
        (ancho + 2 * b, alto + 2 * b + t)
    }

    pub fn tamano_cliente(&self, id: u32) -> Option<(i32, i32)> {
        let v = self.ventana(id)?;
        let c = self.cliente(v, v.marco);
        Some((c.ancho, c.alto))
    }

    /// Los botones de siempre, de derecha a izquierda.
    pub fn botones(&self, v: &Ventana, marco: Rect) -> [(Rect, Boton); 3] {
        let (b, t) = (self.borde_de(v), self.barra_de_titulo(v));
        let y = marco.y + b + self.alto_de_pestanas(v);
        let mut fin = marco.derecha() - b - 2;
        [Boton::Cerrar, Boton::Completa, Boton::Flotar].map(|que| {
            fin -= t;
            (Rect::nuevo(fin, y, t, t), que)
        })
    }

    /// El lugar de cada botón configurado: los de la izquierda desde su orilla y los
    /// de la derecha terminando en la suya, en su orden.
    pub fn lugar_de_boton(&self, v: &Ventana, marco: Rect, cual: usize) -> Rect {
        let (b, t) = (self.borde_de(v), self.barra_de_titulo(v));
        let l = &self.conducta.botones;
        let Some(este) = l.get(cual) else { return Rect::default() };
        if t == 0 {
            return Rect::default();
        }
        let ancho = |i: usize| if l[i].ancho > 0 { l[i].ancho } else { t };
        let y = marco.y + b + self.alto_de_pestanas(v);
        let x = if este.a_la_derecha {
            marco.derecha() - b - 2 - (cual..l.len()).filter(|i| l[*i].a_la_derecha).map(ancho).sum::<i32>()
        } else {
            marco.x + b + 2 + (0..cual).filter(|i| !l[*i].a_la_derecha).map(ancho).sum::<i32>()
        };
        Rect::nuevo(x, y, ancho(cual), t)
    }

    /// El menor y el mayor marco que puede tener.
    fn limites(&self, v: &Ventana) -> ((i32, i32), (i32, i32)) {
        let p = self.pantalla_del(v.espacio);
        let medida = |m: Option<(crate::reglas::Medida, crate::reglas::Medida)>, si_no: (i32, i32)| {
            m.map_or(si_no, |(a, b)| self.marco_para(v, (a.en(p.ancho, 0).max(1), b.en(p.alto, 0).max(1))))
        };
        let menor = medida(v.aspecto.tamano_minimo, MINIMO);
        let mayor = medida(v.aspecto.tamano_maximo.filter(|_| v.aspecto.sin_tamano_maximo != Some(true)), (32_767, 32_767));
        (menor, (mayor.0.max(menor.0), mayor.1.max(menor.1)))
    }

    fn dentro_de_limites(&self, v: &Ventana, r: Rect) -> Rect {
        let (menor, mayor) = self.limites(v);
        Rect::nuevo(r.x, r.y, r.ancho.clamp(menor.0, mayor.0), r.alto.clamp(menor.1, mayor.1))
    }
}

impl Ventana {
    /// Se queda ya en su lugar.
    fn asentar(&mut self) {
        (self.visto, self.alfa, self.mueve, self.funde, self.estirar) = (self.marco, 255, None, None, false);
    }

    /// Mientras se abre o se cierra se ve encogida, y lo suyo se estira con ella.
    pub fn estirando(&self) -> bool {
        self.estirar
    }

    /// Cambió algo que miran las reglas.
    fn tocar(&mut self) {
        self.version = self.version.wrapping_add(1);
    }
}

/// Cuánto se corre y cuánto se ve un espacio que entra o sale; `s` de 65536.
fn corrimiento(estilo: Option<Modo>, s: i32, sentido: i32, entra: bool, pantalla: Rect, separados: i32) -> ((i32, i32), i32) {
    let falta = if entra { 65536 - s } else { -s };
    let mover = |largo: i32, sentido: i32| ((i64::from(largo) * i64::from(falta) * i64::from(sentido)) >> 16) as i32;
    let alfa = if entra { s } else { 65536 - s }.clamp(0, 65536);
    let (ancho, alto) = (pantalla.ancho + separados, pantalla.alto + separados);
    match estilo.unwrap_or(Modo::Deslizar(None)) {
        Modo::Deslizar(None) => ((mover(ancho, sentido), 0), 65536),
        Modo::Deslizar(Some(d)) => match d {
            Direccion::Izquierda => ((mover(ancho, -1), 0), 65536),
            Direccion::Derecha => ((mover(ancho, 1), 0), 65536),
            Direccion::Arriba => ((0, mover(alto, -1)), 65536),
            Direccion::Abajo => ((0, mover(alto, 1)), 65536),
        },
        Modo::DeslizarVertical => ((0, mover(alto, sentido)), 65536),
        Modo::DeslizarYFundir { parte, vertical } => {
            let largo = |l: i32| (i64::from(l) * i64::from(parte) / 1000) as i32;
            if vertical { ((0, mover(largo(alto), sentido)), alfa) } else { ((mover(largo(ancho), sentido), 0), alfa) }
        }
        Modo::Crecer(_) | Modo::Persiana | Modo::Fundir | Modo::UnaVez | Modo::SinFin => ((0, 0), alfa),
    }
}
