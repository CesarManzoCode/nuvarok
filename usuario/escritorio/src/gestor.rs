//! Las ventanas y su lugar: espacios, mosaico y flotantes, foco, animaciones y
//! qué hay en cada punto. No sabe de canales ni de la pantalla: el tiempo se le
//! pasa, así se prueba entero.
//!
//! Cada pantalla es una **vista** que muestra un espacio; la primera es la
//! principal, con su esquina en (0, 0), y las demás se ponen con `poner_otras`. Las
//! coordenadas son las del plano donde están todas.

use alloc::string::String;
use alloc::vec::Vec;

use dibujo::Rect;

use crate::atajos::Direccion;
use crate::estilo::{Barra, Estilo};
use crate::mosaico::Arbol;

/// Lados de un marco (para redimensionar).
pub mod lado {
    pub const IZQUIERDA: u8 = 1;
    pub const DERECHA: u8 = 2;
    pub const ARRIBA: u8 = 4;
    pub const ABAJO: u8 = 8;
}

/// Lo que se agarra de un borde aunque se vea más fino.
const AGARRE: i32 = 5;
/// Marco más chico al que se puede reducir una flotante.
const MINIMO: (i32, i32) = (160, 90);

/// Los píxeles que presentó el programa (la copia del escritorio).
#[derive(Clone, Debug, Default)]
pub struct Contenido {
    pub pixeles: Vec<u32>,
    pub ancho: i32,
    pub alto: i32,
    /// Tiene algún píxel que deja ver lo de atrás.
    pub translucido: bool,
}

#[derive(Clone, Copy, Debug)]
struct Animacion {
    desde: Rect,
    alfa: u32,
    inicio: u64,
    /// Se estira el contenido (al abrir y cerrar); si no, se recorta.
    estirar: bool,
}

#[derive(Clone, Debug)]
pub struct Ventana {
    pub id: u32,
    pub titulo: String,
    pub dialogo: bool,
    pub flotante: bool,
    pub completa: bool,
    /// Fuera de la vista hasta que se restaure.
    pub minimizada: bool,
    /// Sin borde ni título.
    pub sin_marco: bool,
    pub espacio: usize,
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
    animacion: Option<Animacion>,
    estirar: bool,
    nueva: bool,
}

#[derive(Clone, Debug, Default)]
struct Espacio {
    arbol: Arbol,
    /// Las ventanas por orden de foco; la última lo tiene.
    historia: Vec<u32>,
    /// La pantalla donde se ve: al volver a conectarla, vuelve a ella.
    hogar: Option<ClaveVista>,
    /// El lugar de la pantalla para la que se acomodó.
    pantalla: Rect,
}

/// Con qué se reconoce una pantalla: su gráfica y su conector.
pub type ClaveVista = (u32, u32);

/// La de la pantalla principal, sea cual sea.
const PRINCIPAL: ClaveVista = (u32::MAX, u32::MAX);

/// Una pantalla y el espacio que muestra. Ningún espacio está en dos.
#[derive(Clone, Copy, Debug)]
struct Vista {
    clave: ClaveVista,
    pantalla: Rect,
    espacio: usize,
    /// Espacio del que se viene, cuándo empezó y hacia qué lado.
    transicion: Option<(usize, u64, i32)>,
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

    /// Lo que queda para las ventanas.
    pub fn area(&self) -> Rect {
        let mut r = self.pantalla;
        if self.barra != Barra::No {
            r.alto -= self.barra_alto;
            if self.barra == Barra::Arriba {
                r.y += self.barra_alto;
            }
        }
        r.encoger(self.margen)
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
    Boton(Boton),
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
}

pub struct Gestor {
    pub medidas: Medidas,
    /// De atrás hacia delante (entre las flotantes).
    ventanas: Vec<Ventana>,
    fantasmas: Vec<(Ventana, u64)>,
    espacios: Vec<Espacio>,
    /// El espacio con el foco: el de la vista activa.
    pub actual: usize,
    vistas: Vec<Vista>,
    activa: usize,
    siguiente: u32,
    /// La que se arrastra con el ratón, con su marco de mientras.
    arrastre: Option<(u32, Rect)>,
}

/// Suavizado de salida: rápido al principio. `p` y el resultado van a 1024.
fn suave(p: u64) -> i64 {
    let q = 1024 - p.min(1024) as i64;
    1024 - q * q / 1024 * q / 1024
}

fn entre(a: i32, b: i32, p: i64) -> i32 {
    a + (i64::from(b - a) * p / 1024) as i32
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

fn encogida(r: Rect) -> Rect {
    let (dx, dy) = (r.ancho / 12, r.alto / 12);
    Rect::nuevo(r.x + dx, r.y + dy, r.ancho - 2 * dx, r.alto - 2 * dy)
}

impl Gestor {
    pub fn nuevo(medidas: Medidas) -> Gestor {
        Gestor {
            medidas,
            ventanas: Vec::new(),
            fantasmas: Vec::new(),
            espacios: (0..medidas.espacios.max(1)).map(|_| Espacio::default()).collect(),
            actual: 0,
            vistas: alloc::vec![Vista { clave: PRINCIPAL, pantalla: medidas.pantalla, espacio: 0, transicion: None }],
            activa: 0,
            siguiente: 1,
            arrastre: None,
        }
    }

    /// Aplica medidas nuevas (cambió la configuración o la pantalla).
    pub fn medir(&mut self, medidas: Medidas, ahora: u64) {
        let flotaban = self.medidas.flotante;
        self.medidas = medidas;
        self.vistas[0].pantalla = medidas.pantalla;
        self.asentar();
        if flotaban != medidas.flotante {
            for i in 0..self.ventanas.len() {
                let (id, dialogo) = (self.ventanas[i].id, self.ventanas[i].dialogo);
                if !dialogo {
                    self.poner_flotante(id, medidas.flotante);
                }
            }
        }
        self.acomodar(ahora);
    }

    /// Deja los espacios que tocan, al menos uno por pantalla, y a cada pantalla
    /// con uno suyo.
    fn asentar(&mut self) {
        let cuantos = self.medidas.espacios.max(self.vistas.len());
        // Las ventanas de los espacios que ya no existen van al último.
        while self.espacios.len() > cuantos {
            let quitado = self.espacios.pop().unwrap_or_default();
            let ultimo = self.espacios.len() - 1;
            for id in quitado.arbol.ids() {
                self.espacios[ultimo].arbol.insertar(id, None);
            }
            self.espacios[ultimo].historia.extend(quitado.historia);
            for v in self.ventanas.iter_mut().filter(|v| v.espacio > ultimo) {
                v.espacio = ultimo;
            }
        }
        self.espacios.resize_with(cuantos, Espacio::default);
        self.vistas[0].espacio = self.vistas[0].espacio.min(cuantos - 1);
        for i in 0..self.vistas.len() {
            let n = self.vistas[i].espacio;
            if n >= cuantos || self.vistas[..i].iter().any(|v| v.espacio == n) {
                self.vistas[i].espacio = self.espacio_para(i);
            }
            self.vistas[i].transicion = None;
            let Vista { clave, espacio, .. } = self.vistas[i];
            self.espacios[espacio].hogar.get_or_insert(clave);
        }
        self.actual = self.vistas[self.activa].espacio;
    }

    /// El espacio que le toca a una pantalla que no tiene: uno que se veía en ella,
    /// uno vacío o el que haya.
    fn espacio_para(&self, vista: usize) -> usize {
        let clave = self.vistas[vista].clave;
        let libres = || {
            (0..self.espacios.len())
                .filter(move |n| !self.vistas.iter().enumerate().any(|(i, v)| i != vista && v.espacio == *n))
        };
        let suyo = |n: &usize| self.espacios[*n].hogar == Some(clave);
        libres()
            .find(|n| suyo(n) && self.ocupado(*n))
            .or_else(|| libres().find(suyo))
            .or_else(|| libres().find(|n| !self.ocupado(*n)))
            .or_else(|| libres().next())
            .unwrap_or(0)
    }

    // --- Las pantallas ---------------------------------------------------------------------

    /// Qué pantallas hay además de la principal y dónde está cada una en el plano. Lo
    /// de una que se fue queda en su espacio, al que se llega como a cualquiera, y
    /// vuelve con ella.
    pub fn poner_otras(&mut self, otras: &[(ClaveVista, Rect)], ahora: u64) {
        let iguales = self.vistas.len() == otras.len() + 1
            && self.vistas[1..].iter().zip(otras).all(|(v, o)| (v.clave, v.pantalla) == *o);
        if iguales {
            return;
        }
        let activa = self.vistas[self.activa].clave;
        let mut nuevas = alloc::vec![self.vistas[0]];
        for &(clave, pantalla) in otras {
            // Sin espacio todavía: se lo da `asentar`.
            let espacio = self.vistas.iter().find(|v| v.clave == clave).map_or(usize::MAX, |v| v.espacio);
            nuevas.push(Vista { clave, pantalla, espacio, transicion: None });
        }
        self.vistas = nuevas;
        self.activa = self.vistas.iter().position(|v| v.clave == activa).unwrap_or(0);
        self.arrastre = None;
        self.asentar();
        self.fantasmas.clear();
        self.acomodar(ahora);
    }

    /// Cuántas pantallas hay.
    pub fn vistas(&self) -> usize {
        self.vistas.len()
    }

    /// La que tiene el foco.
    pub fn vista_activa(&self) -> usize {
        self.activa
    }

    pub fn pantalla_de(&self, vista: usize) -> Rect {
        self.vistas.get(vista).map_or(self.medidas.pantalla, |v| v.pantalla)
    }

    /// La que tiene ese punto.
    pub fn vista_en(&self, x: i32, y: i32) -> Option<usize> {
        self.vistas.iter().position(|v| v.pantalla.contiene(x, y))
    }

    fn visible(&self, espacio: usize) -> bool {
        self.vistas.iter().any(|v| v.espacio == espacio)
    }

    /// Si esa pantalla muestra una ventana completa.
    pub fn completa_en(&self, vista: usize) -> bool {
        self.vistas.get(vista).is_some_and(|v| self.completa_de(v.espacio).is_some())
    }

    /// Las medidas con que se acomoda un espacio: las de la pantalla que lo muestra; si
    /// ninguna, las de la suya, y si ya no está, las de la principal. La barra solo
    /// está en la principal.
    fn medidas_de(&self, espacio: usize) -> Medidas {
        let hogar = self.espacios.get(espacio).and_then(|e| e.hogar);
        let i = self
            .vistas
            .iter()
            .position(|v| v.espacio == espacio)
            .or_else(|| self.vistas.iter().position(|v| Some(v.clave) == hogar))
            .unwrap_or(0);
        match i {
            0 => self.medidas,
            _ => Medidas { pantalla: self.vistas[i].pantalla, barra: Barra::No, ..self.medidas },
        }
    }

    /// La pantalla más cercana a la activa en esa dirección.
    fn vista_hacia(&self, d: Direccion) -> Option<usize> {
        let de = self.vistas[self.activa].pantalla;
        (0..self.vistas.len())
            .filter(|i| *i != self.activa)
            .filter_map(|i| hacia(de, self.vistas[i].pantalla, d).map(|lejos| (lejos, i)))
            .min()
            .map(|v| v.1)
    }

    /// El foco pasa a otra pantalla.
    fn ir_a_vista(&mut self, vista: usize, ahora: u64) {
        if let Some(v) = self.vistas.get(vista) {
            self.ir_a(v.espacio, ahora);
        }
    }

    /// Lleva una ventana a otra pantalla, con el foco.
    fn llevar_a_vista(&mut self, id: u32, vista: usize, ahora: u64) {
        let Some(n) = self.vistas.get(vista).map(|v| v.espacio) else { return };
        self.llevar(id, n, ahora);
        self.enfocar(id, ahora);
    }

    /// El foco pasa a la pantalla que sigue, y con `ventana`, la que lo tiene va con él.
    pub fn otra_pantalla(&mut self, ventana: bool, ahora: u64) {
        let otra = (self.activa + 1) % self.vistas.len();
        if otra == self.activa {
            return;
        }
        match self.foco().filter(|_| ventana) {
            Some(id) => self.llevar_a_vista(id, otra, ahora),
            None => self.ir_a_vista(otra, ahora),
        }
    }

    pub fn ventana(&self, id: u32) -> Option<&Ventana> {
        self.ventanas.iter().find(|v| v.id == id)
    }

    pub fn ventana_mut(&mut self, id: u32) -> Option<&mut Ventana> {
        self.ventanas.iter_mut().find(|v| v.id == id)
    }

    pub fn fantasma(&self, id: u32) -> Option<&Ventana> {
        self.fantasmas.iter().find(|f| f.0.id == id).map(|f| &f.0)
    }

    pub fn cuantas(&self) -> usize {
        self.ventanas.len()
    }

    pub fn ocupado(&self, espacio: usize) -> bool {
        self.ventanas.iter().any(|v| v.espacio == espacio && !v.minimizada)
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
        }
        self.acomodar(ahora);
    }

    /// Las minimizadas y sus títulos.
    pub fn minimizadas(&self) -> impl Iterator<Item = (u32, &str)> {
        self.ventanas.iter().filter(|v| v.minimizada).map(|v| (v.id, v.titulo.as_str()))
    }

    pub fn minimizar(&mut self, id: u32, ahora: u64) {
        let Some(v) = self.ventana_mut(id) else { return };
        if v.minimizada {
            return;
        }
        v.minimizada = true;
        v.completa = false;
        let n = v.espacio;
        self.espacios[n].arbol.quitar(id);
        self.espacios[n].historia.retain(|x| *x != id);
        if self.arrastre.is_some_and(|a| a.0 == id) {
            self.arrastre = None;
        }
        self.acomodar(ahora);
    }

    /// Vuelve a la vista, en el espacio actual y con el foco.
    pub fn restaurar(&mut self, id: u32, ahora: u64) {
        let actual = self.actual;
        let Some(v) = self.ventana_mut(id) else { return };
        if !v.minimizada {
            return;
        }
        (v.minimizada, v.espacio) = (false, actual);
        if !v.flotante {
            let junto = self.espacios[actual].historia.last().copied();
            self.espacios[actual].arbol.insertar(id, junto);
        }
        self.espacios[actual].historia.push(id);
        self.acomodar(ahora);
    }

    pub fn foco(&self) -> Option<u32> {
        self.espacios[self.actual].historia.last().copied()
    }

    pub fn crear(&mut self, titulo: &str, pedido: (i32, i32), dialogo: bool, ahora: u64) -> u32 {
        let id = self.siguiente;
        self.siguiente += 1;
        let flotante = dialogo || self.medidas.flotante;
        let libre = self.lugar_libre(pedido, dialogo);
        let junto = self.foco();
        // Una ventana nueva sale de la pantalla completa de otra.
        if !dialogo {
            let actual = self.actual;
            self.ventanas.iter_mut().filter(|v| v.espacio == actual).for_each(|v| v.completa = false);
        }
        if !flotante {
            self.espacios[self.actual].arbol.insertar(id, junto);
        }
        self.espacios[self.actual].historia.push(id);
        self.ventanas.push(Ventana {
            id,
            titulo: String::from(titulo),
            dialogo,
            flotante,
            completa: false,
            minimizada: false,
            sin_marco: false,
            espacio: self.actual,
            pedido,
            libre,
            marco: Rect::default(),
            visto: Rect::default(),
            alfa: 255,
            contenido: Contenido::default(),
            animacion: None,
            estirar: false,
            nueva: true,
        });
        self.acomodar(ahora);
        id
    }

    /// Un marco centrado (sobre la del foco si es un diálogo), en cascada.
    fn lugar_libre(&self, pedido: (i32, i32), dialogo: bool) -> Rect {
        let m = self.medidas_de(self.actual);
        let area = m.area();
        let titulo = if dialogo { alto_de_titulo(m.escala) } else { m.titulo };
        let ancho = (pedido.0 + 2 * m.borde).clamp(MINIMO.0, area.ancho.max(MINIMO.0));
        let alto = (pedido.1 + 2 * m.borde + titulo).clamp(MINIMO.1, area.alto.max(MINIMO.1));
        let sobre = self.foco().and_then(|f| self.ventana(f)).filter(|_| dialogo).map_or(area, |v| v.marco);
        let corrida = if dialogo { 0 } else { 28 * (self.ventanas.iter().filter(|v| v.flotante).count() as i32 % 8) };
        Rect::nuevo(
            (sobre.x + (sobre.ancho - ancho) / 2 + corrida).clamp(area.x, (area.derecha() - ancho).max(area.x)),
            (sobre.y + (sobre.alto - alto) / 2 + corrida).clamp(area.y, (area.abajo() - alto).max(area.y)),
            ancho,
            alto,
        )
    }

    pub fn quitar(&mut self, id: u32, ahora: u64) {
        let Some(i) = self.ventanas.iter().position(|v| v.id == id) else { return };
        let v = self.ventanas.remove(i);
        for e in &mut self.espacios {
            e.arbol.quitar(id);
            e.historia.retain(|h| *h != id);
        }
        if self.arrastre.is_some_and(|a| a.0 == id) {
            self.arrastre = None;
        }
        if self.medidas.animacion_ns != 0 && self.visible(v.espacio) && !v.contenido.pixeles.is_empty() {
            self.fantasmas.push((v, ahora));
        }
        self.acomodar(ahora);
    }

    pub fn enfocar(&mut self, id: u32, ahora: u64) {
        if self.ventana(id).is_some_and(|v| v.minimizada) {
            self.restaurar(id, ahora);
        }
        let Some(v) = self.ventana(id) else { return };
        let (espacio, flotante) = (v.espacio, v.flotante);
        self.ir_a(espacio, ahora);
        let h = &mut self.espacios[espacio].historia;
        h.retain(|x| *x != id);
        h.push(id);
        if flotante && let Some(i) = self.ventanas.iter().position(|v| v.id == id) {
            let v = self.ventanas.remove(i);
            self.ventanas.push(v);
        }
    }

    /// La ventana a pantalla completa del espacio, si hay.
    fn completa_de(&self, espacio: usize) -> Option<u32> {
        self.ventanas.iter().rev().find(|v| v.espacio == espacio && v.completa).map(|v| v.id)
    }

    /// Calcula dónde va cada ventana y arranca las animaciones de las que se
    /// mueven.
    pub fn acomodar(&mut self, ahora: u64) {
        let medidas: Vec<(Medidas, bool)> =
            (0..self.espacios.len()).map(|n| (self.medidas_de(n), self.visible(n))).collect();
        for (n, &(m, _)) in medidas.iter().enumerate() {
            let area = m.area();
            // El espacio cambió de pantalla: las flotantes van con él.
            let antes = core::mem::replace(&mut self.espacios[n].pantalla, m.pantalla);
            if !antes.vacio() && (antes.x, antes.y) != (m.pantalla.x, m.pantalla.y) {
                for v in self.ventanas.iter_mut().filter(|v| v.espacio == n) {
                    v.libre.x += m.pantalla.x - antes.x;
                    v.libre.y += m.pantalla.y - antes.y;
                }
            }
            let lugares = self.espacios[n].arbol.repartir(area, m.separacion);
            for (id, r) in lugares {
                if let Some(v) = self.ventana_mut(id) {
                    v.marco = r;
                }
            }
        }
        let arrastre = self.arrastre;
        for v in &mut self.ventanas {
            let Some(&(m, visible)) = medidas.get(v.espacio) else { continue };
            if v.flotante {
                // El título queda siempre al alcance del ratón.
                v.libre.x = v.libre.x.clamp(m.pantalla.x - v.libre.ancho + 60, m.pantalla.derecha() - 60);
                v.libre.y = v.libre.y.clamp(m.area().y.min(m.pantalla.y), m.pantalla.abajo() - 30);
                v.marco = v.libre;
            }
            if v.completa {
                v.marco = m.pantalla;
            }
            if let Some((id, r)) = arrastre
                && id == v.id
            {
                v.marco = r;
            }
            let arrastrada = arrastre.is_some_and(|a| a.0 == v.id);
            if v.nueva {
                v.nueva = false;
                v.visto = v.marco;
                if m.animacion_ns != 0 {
                    v.animacion = Some(Animacion { desde: encogida(v.marco), alfa: 0, inicio: ahora, estirar: true });
                    v.visto = encogida(v.marco);
                    v.alfa = 0;
                    v.estirar = true;
                }
            } else if m.animacion_ns == 0 || arrastrada || !visible {
                (v.visto, v.alfa, v.animacion, v.estirar) = (v.marco, 255, None, false);
            } else if v.marco != v.visto {
                v.animacion = Some(Animacion { desde: v.visto, alfa: v.alfa, inicio: ahora, estirar: v.estirar });
            }
        }
    }

    /// Avanza las animaciones; `true` si algo sigue moviéndose.
    pub fn animar(&mut self, ahora: u64) -> bool {
        let dura = self.medidas.animacion_ns.max(1);
        let progreso = |inicio: u64| (ahora.saturating_sub(inicio).saturating_mul(1024) / dura).min(1024);
        let mut sigue = false;
        for v in &mut self.ventanas {
            let Some(a) = v.animacion else { continue };
            let p = progreso(a.inicio);
            let s = suave(p);
            v.visto = Rect::nuevo(
                entre(a.desde.x, v.marco.x, s),
                entre(a.desde.y, v.marco.y, s),
                entre(a.desde.ancho, v.marco.ancho, s),
                entre(a.desde.alto, v.marco.alto, s),
            );
            v.alfa = entre(a.alfa as i32, 255, s) as u32;
            v.estirar = a.estirar;
            if p >= 1024 {
                (v.visto, v.alfa, v.animacion, v.estirar) = (v.marco, 255, None, false);
            } else {
                sigue = true;
            }
        }
        self.fantasmas.retain(|f| progreso(f.1) < 1024);
        for (v, inicio) in &mut self.fantasmas {
            let p = progreso(*inicio);
            let s = suave(p);
            let fin = encogida(v.marco);
            v.visto = Rect::nuevo(
                entre(v.marco.x, fin.x, s),
                entre(v.marco.y, fin.y, s),
                entre(v.marco.ancho, fin.ancho, s),
                entre(v.marco.alto, fin.alto, s),
            );
            v.alfa = entre(255, 0, s) as u32;
            sigue = true;
        }
        for v in &mut self.vistas {
            if let Some((_, inicio, _)) = v.transicion {
                if progreso(inicio) >= 1024 {
                    v.transicion = None;
                } else {
                    sigue = true;
                }
            }
        }
        sigue
    }

    /// Lo que se ve de un espacio, de atrás hacia delante.
    fn de_espacio(&self, n: usize, dx: i32, en: &mut Vec<Item>) {
        // Con varias pantallas solo una ventana tiene el foco.
        let foco = self.espacios[n].historia.last().copied().filter(|_| n == self.actual || self.vistas.len() == 1);
        let mut poner = |v: &Ventana| {
            let mut rect = v.visto;
            rect.x += dx;
            en.push(Item {
                id: v.id,
                fantasma: false,
                rect,
                alfa: v.alfa,
                activa: foco == Some(v.id),
                estirar: v.estirar,
            });
        };
        let todas = &self.ventanas;
        let aqui = || todas.iter().filter(move |v| v.espacio == n && !v.minimizada);
        if let Some(c) = self.completa_de(n) {
            aqui().filter(|v| v.id == c).for_each(&mut poner);
            aqui().filter(|v| v.dialogo && v.id != c).for_each(&mut poner);
        } else {
            aqui().filter(|v| !v.flotante).for_each(&mut poner);
            aqui().filter(|v| v.flotante).for_each(&mut poner);
        }
    }

    /// Lo que se ve en la pantalla principal.
    pub fn escena(&self, ahora: u64, en: &mut Vec<Item>) {
        self.escena_de(0, ahora, en);
    }

    /// Lo que se ve en una pantalla, en coordenadas del plano.
    pub fn escena_de(&self, vista: usize, ahora: u64, en: &mut Vec<Item>) {
        en.clear();
        let Some(&Vista { pantalla, espacio, transicion, .. }) = self.vistas.get(vista) else { return };
        match transicion {
            Some((de, inicio, sentido)) => {
                let dura = self.medidas.animacion_ns.max(1);
                let s = suave(ahora.saturating_sub(inicio).saturating_mul(1024) / dura);
                let ancho = pantalla.ancho;
                self.de_espacio(de, -sentido * entre(0, ancho, s), en);
                self.de_espacio(espacio, sentido * entre(ancho, 0, s), en);
            }
            None => self.de_espacio(espacio, 0, en),
        }
        for (v, _) in self.fantasmas.iter().filter(|f| f.0.espacio == espacio) {
            en.push(Item { id: v.id, fantasma: true, rect: v.visto, alfa: v.alfa, activa: false, estirar: true });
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
            en.push(Item { id, fantasma: false, rect: v.visto, alfa: v.alfa, activa: true, estirar: v.estirar });
        }
    }

    /// Si la ventana está en un espacio a la vista.
    pub fn a_la_vista(&self, id: u32) -> bool {
        self.ventana(id).is_some_and(|v| {
            !v.minimizada && self.visible(v.espacio) && self.completa_de(v.espacio).is_none_or(|c| c == id || v.dialogo)
        })
    }

    pub fn titulo_de(&self, v: &Ventana) -> i32 {
        if v.completa || v.sin_marco {
            0
        } else if v.dialogo {
            alto_de_titulo(self.medidas.escala)
        } else {
            self.medidas.titulo
        }
    }

    /// El lugar del contenido dentro de un marco.
    pub fn cliente(&self, v: &Ventana, marco: Rect) -> Rect {
        if v.completa || v.sin_marco {
            return marco;
        }
        let (b, t) = (self.medidas.borde, self.titulo_de(v));
        Rect::nuevo(marco.x + b, marco.y + b + t, (marco.ancho - 2 * b).max(1), (marco.alto - 2 * b - t).max(1))
    }

    pub fn tamano_cliente(&self, id: u32) -> Option<(i32, i32)> {
        let v = self.ventana(id)?;
        let c = self.cliente(v, v.marco);
        Some((c.ancho, c.alto))
    }

    /// Los botones del título, de derecha a izquierda.
    pub fn botones(&self, v: &Ventana, marco: Rect) -> [(Rect, Boton); 3] {
        let (b, t) = (self.medidas.borde, self.titulo_de(v));
        let mut fin = marco.derecha() - b - 2;
        [Boton::Cerrar, Boton::Completa, Boton::Flotar].map(|que| {
            fin -= t;
            (Rect::nuevo(fin, marco.y + b, t, t), que)
        })
    }

    /// La ventana que está en `(x, y)` y qué parte de ella.
    pub fn golpe(&self, x: i32, y: i32) -> Option<(u32, Zona)> {
        let mut escena = Vec::new();
        self.de_espacio(self.vistas[self.vista_en(x, y).unwrap_or(self.activa)].espacio, 0, &mut escena);
        for item in escena.iter().rev() {
            let v = self.ventana(item.id)?;
            let r = v.marco;
            if v.completa || v.sin_marco {
                if r.contiene(x, y) {
                    return Some((v.id, Zona::Contenido(x - r.x, y - r.y)));
                }
                continue;
            }
            let grueso = self.medidas.borde.max(AGARRE);
            let fuera = (grueso - self.medidas.borde).min(AGARRE);
            if !r.encoger(-fuera).contiene(x, y) {
                continue;
            }
            let dentro = r.encoger(self.medidas.borde.max(2));
            if !dentro.contiene(x, y) {
                let mut lados = 0;
                // Cerca de una esquina se agarran los dos lados.
                let esquina = 16;
                if x < r.x + esquina {
                    lados |= lado::IZQUIERDA;
                } else if x >= r.derecha() - esquina {
                    lados |= lado::DERECHA;
                }
                if y < r.y + esquina {
                    lados |= lado::ARRIBA;
                } else if y >= r.abajo() - esquina {
                    lados |= lado::ABAJO;
                }
                return Some((v.id, Zona::Borde(lados)));
            }
            let t = self.titulo_de(v);
            if y < r.y + self.medidas.borde + t {
                let boton = self.botones(v, r).into_iter().find(|b| b.0.contiene(x, y));
                return Some((v.id, boton.map_or(Zona::Titulo, |b| Zona::Boton(b.1))));
            }
            let c = self.cliente(v, r);
            return Some((v.id, Zona::Contenido(x - c.x, y - c.y)));
        }
        None
    }

    /// La ventana más cercana en esa dirección, en su misma pantalla.
    fn vecina(&self, de: u32, d: Direccion, solo_mosaico: bool) -> Option<u32> {
        let de = self.ventana(de)?;
        self.ventanas
            .iter()
            .filter(|v| v.id != de.id && v.espacio == de.espacio && self.a_la_vista(v.id) && !(solo_mosaico && v.flotante))
            .filter_map(|v| hacia(de.marco, v.marco, d).map(|lejos| (lejos, v.id)))
            .min()
            .map(|v| v.1)
    }

    /// El foco pasa a la ventana de ese lado; si no hay, a la pantalla de ese lado.
    pub fn foco_hacia(&mut self, d: Direccion, ahora: u64) {
        if let Some(v) = self.foco().and_then(|f| self.vecina(f, d, false)) {
            self.enfocar(v, ahora);
        } else if let Some(v) = self.vista_hacia(d) {
            self.ir_a_vista(v, ahora);
        }
    }

    pub fn mover_hacia(&mut self, d: Direccion, ahora: u64) {
        let Some(f) = self.foco() else { return };
        if self.ventana(f).is_some_and(|v| v.flotante) {
            let pantalla = self.medidas_de(self.actual).pantalla;
            let paso = (pantalla.ancho / 16).max(20);
            let mut centro = (0, 0);
            if let Some(v) = self.ventana_mut(f) {
                match d {
                    Direccion::Izquierda => v.libre.x -= paso,
                    Direccion::Derecha => v.libre.x += paso,
                    Direccion::Arriba => v.libre.y -= paso,
                    Direccion::Abajo => v.libre.y += paso,
                }
                centro = (v.libre.x + v.libre.ancho / 2, v.libre.y + v.libre.alto / 2);
            }
            // Con el centro en otra pantalla, ya es de esa.
            if let Some(i) = self.vista_en(centro.0, centro.1).filter(|i| *i != self.activa) {
                self.dejar_en(f, i, None, ahora);
            }
        } else if let Some(otra) = self.vecina(f, d, true) {
            self.espacios[self.actual].arbol.intercambiar(f, otra);
        } else if let Some(i) = self.vista_hacia(d) {
            self.llevar_a_vista(f, i, ahora);
        }
        self.acomodar(ahora);
    }

    /// Pasa una ventana a otra pantalla sin moverla del plano, o con ese marco.
    fn dejar_en(&mut self, id: u32, vista: usize, marco: Option<Rect>, ahora: u64) {
        let Some(libre) = self.ventana(id).map(|v| marco.unwrap_or(v.libre)) else { return };
        self.llevar_a_vista(id, vista, ahora);
        if let Some(v) = self.ventana_mut(id).filter(|v| v.flotante) {
            v.libre = libre;
        }
    }

    fn poner_flotante(&mut self, id: u32, flotante: bool) {
        let Some(v) = self.ventana(id) else { return };
        if v.flotante == flotante {
            return;
        }
        let (n, pedido, visto) = (v.espacio, v.pedido, v.marco);
        let libre = if visto.vacio() { self.lugar_libre(pedido, false) } else { encogida(visto) };
        if flotante {
            self.espacios[n].arbol.quitar(id);
        } else {
            let junto = self.espacios[n].historia.iter().rev().find(|x| **x != id).copied();
            self.espacios[n].arbol.insertar(id, junto);
        }
        if let Some(v) = self.ventana_mut(id) {
            v.flotante = flotante;
            v.libre = libre;
        }
    }

    pub fn alternar_flotante(&mut self, id: u32, ahora: u64) {
        let Some(v) = self.ventana(id) else { return };
        if v.dialogo {
            return;
        }
        let flotante = v.flotante;
        self.poner_flotante(id, !flotante);
        if let Some(v) = self.ventana_mut(id) {
            v.completa = false;
        }
        self.enfocar(id, ahora);
        self.acomodar(ahora);
    }

    pub fn alternar_completa(&mut self, id: u32, ahora: u64) {
        let Some(v) = self.ventana(id) else { return };
        if v.dialogo {
            return;
        }
        let (n, completa) = (v.espacio, v.completa);
        self.ventanas.iter_mut().filter(|v| v.espacio == n).for_each(|v| v.completa = false);
        if let Some(v) = self.ventana_mut(id) {
            v.completa = !completa;
        }
        self.enfocar(id, ahora);
        self.acomodar(ahora);
    }

    pub fn ir_a(&mut self, n: usize, ahora: u64) {
        if n >= self.espacios.len() || n == self.actual {
            return;
        }
        // Ya se ve en otra pantalla: solo cambia el foco.
        if let Some(i) = self.vistas.iter().position(|v| v.espacio == n) {
            (self.activa, self.actual) = (i, n);
            return;
        }
        let de = self.actual;
        self.actual = n;
        self.vistas[self.activa].espacio = n;
        // Lo de una pantalla que no está la sigue esperando.
        if self.espacios[n].hogar.is_none_or(|h| self.vistas.iter().any(|v| v.clave == h)) {
            self.espacios[n].hogar = Some(self.vistas[self.activa].clave);
        }
        self.arrastre = None;
        let vistas = &self.vistas;
        self.fantasmas.retain(|f| vistas.iter().any(|v| v.espacio == f.0.espacio));
        if self.vistas.len() > 1 {
            self.acomodar(ahora);
        }
        for v in &mut self.ventanas {
            (v.visto, v.alfa, v.animacion, v.estirar) = (v.marco, 255, None, false);
        }
        if self.medidas.animacion_ns != 0 {
            self.vistas[self.activa].transicion = Some((de, ahora, if n > de { 1 } else { -1 }));
        }
    }

    pub fn llevar(&mut self, id: u32, n: usize, ahora: u64) {
        let Some(v) = self.ventana(id) else { return };
        let (de, flotante) = (v.espacio, v.flotante);
        if n >= self.espacios.len() || n == de {
            return;
        }
        self.espacios[de].arbol.quitar(id);
        self.espacios[de].historia.retain(|x| *x != id);
        if !flotante {
            let junto = self.espacios[n].historia.last().copied();
            self.espacios[n].arbol.insertar(id, junto);
        }
        self.espacios[n].historia.push(id);
        let (antes, despues) = (self.espacios[de].pantalla, self.espacios[n].pantalla);
        if let Some(v) = self.ventana_mut(id) {
            v.espacio = n;
            v.completa = false;
            v.libre.x += despues.x - antes.x;
            v.libre.y += despues.y - antes.y;
        }
        self.acomodar(ahora);
    }

    /// El foco pasa a la ventana siguiente, del espacio que sea.
    pub fn siguiente(&mut self, ahora: u64) {
        let mut ids: Vec<(usize, u32)> = self.ventanas.iter().map(|v| (v.espacio, v.id)).collect();
        ids.sort_unstable();
        let actual = self.foco();
        let i = ids.iter().position(|x| Some(x.1) == actual);
        let otra = i.map_or(ids.first(), |i| ids.get((i + 1) % ids.len()));
        if let Some(&(_, id)) = otra {
            self.enfocar(id, ahora);
        }
    }

    /// La ventana sigue al ratón con este marco hasta `soltar`.
    pub fn arrastrar(&mut self, id: u32, marco: Rect, ahora: u64) {
        let Some(v) = self.ventana_mut(id) else { return };
        if v.flotante {
            v.libre = marco;
        }
        v.completa = false;
        self.arrastre = Some((id, marco));
        self.acomodar(ahora);
    }

    /// Termina el arrastre: en el mosaico cambia de lugar con la que quede bajo
    /// el puntero. En otra pantalla, pasa a ella.
    pub fn soltar(&mut self, x: i32, y: i32, ahora: u64) {
        let Some((id, marco)) = self.arrastre.take() else { return };
        let suya = self.ventana(id).and_then(|v| self.vistas.iter().position(|w| w.espacio == v.espacio));
        if let (Some(suya), Some(otra)) = (suya, self.vista_en(x, y))
            && suya != otra
        {
            self.dejar_en(id, otra, Some(marco), ahora);
        }
        if self.ventana(id).is_some_and(|v| !v.flotante) {
            let otra = self
                .ventanas
                .iter()
                .find(|v| v.id != id && !v.flotante && v.espacio == self.actual && v.marco.contiene(x, y))
                .map(|v| v.id);
            if let Some(otra) = otra {
                self.espacios[self.actual].arbol.intercambiar(id, otra);
            }
        }
        self.acomodar(ahora);
    }

    /// Tira de los lados `lados` (bits de `lado`) `dx`, `dy` píxeles.
    pub fn redimensionar(&mut self, id: u32, lados: u8, dx: i32, dy: i32, ahora: u64) {
        let Some(v) = self.ventana(id) else { return };
        if v.completa || (v.dialogo && v.marco.vacio()) {
            return;
        }
        if v.flotante {
            let mut r = v.libre;
            if lados & lado::IZQUIERDA != 0 {
                let w = (r.ancho - dx).max(MINIMO.0);
                r.x += r.ancho - w;
                r.ancho = w;
            } else if lados & lado::DERECHA != 0 {
                r.ancho = (r.ancho + dx).max(MINIMO.0);
            }
            if lados & lado::ARRIBA != 0 {
                let h = (r.alto - dy).max(MINIMO.1);
                r.y += r.alto - h;
                r.alto = h;
            } else if lados & lado::ABAJO != 0 {
                r.alto = (r.alto + dy).max(MINIMO.1);
            }
            if let Some(v) = self.ventana_mut(id) {
                v.libre = r;
            }
        } else {
            let n = v.espacio;
            let arbol = &mut self.espacios[n].arbol;
            // La división que toca ese lado; si no hay, la más cercana.
            if lados & (lado::IZQUIERDA | lado::DERECHA) != 0 {
                let en_a = lados & lado::DERECHA != 0;
                if !arbol.empujar(id, true, Some(en_a), dx) {
                    arbol.empujar(id, true, None, dx);
                }
            }
            if lados & (lado::ARRIBA | lado::ABAJO) != 0 {
                let en_a = lados & lado::ABAJO != 0;
                if !arbol.empujar(id, false, Some(en_a), dy) {
                    arbol.empujar(id, false, None, dy);
                }
            }
        }
        self.acomodar(ahora);
        // Con el ratón no se anima: sigue a la mano.
        for v in &mut self.ventanas {
            (v.visto, v.alfa, v.animacion, v.estirar) = (v.marco, 255, None, false);
        }
    }
}
