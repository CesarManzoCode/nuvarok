//! Las ventanas y su lugar: espacios, mosaico y flotantes, foco, animaciones y
//! qué hay en cada punto. No sabe de canales ni de la pantalla: el tiempo se le
//! pasa, así se prueba entero.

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
    /// Cuánto se ha bajado por la página (estilo crudo).
    rodado: i32,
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
    pub crudo: bool,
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
            crudo: e.crudo(),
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
    pub actual: usize,
    /// Espacio del que se viene, cuándo empezó y hacia qué lado.
    transicion: Option<(usize, u64, i32)>,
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
            transicion: None,
            siguiente: 1,
            arrastre: None,
        }
    }

    /// Aplica medidas nuevas (cambió la configuración o la pantalla).
    pub fn medir(&mut self, medidas: Medidas, ahora: u64) {
        let flotaban = self.medidas.flotante;
        self.medidas = medidas;
        let cuantos = medidas.espacios.max(1);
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
        self.actual = self.actual.min(cuantos - 1);
        self.transicion = None;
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
        let m = self.medidas;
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
        if self.medidas.animacion_ns != 0 && v.espacio == self.actual && !v.contenido.pixeles.is_empty() {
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
        if self.medidas.crudo {
            self.acomodar(ahora);
        }
    }

    /// La ventana a pantalla completa del espacio, si hay.
    fn completa_de(&self, espacio: usize) -> Option<u32> {
        self.ventanas.iter().rev().find(|v| v.espacio == espacio && v.completa).map(|v| v.id)
    }

    /// Calcula dónde va cada ventana y arranca las animaciones de las que se
    /// mueven.
    pub fn acomodar(&mut self, ahora: u64) {
        let m = self.medidas;
        let area = m.area();
        for n in 0..self.espacios.len() {
            let lugares = if m.crudo {
                self.paginas(n, area)
            } else {
                self.espacios[n].arbol.repartir(area, m.separacion)
            };
            for (id, r) in lugares {
                if let Some(v) = self.ventana_mut(id) {
                    v.marco = r;
                }
            }
        }
        let arrastre = self.arrastre;
        for v in &mut self.ventanas {
            if v.flotante {
                // El título queda siempre al alcance del ratón.
                v.libre.x = v.libre.x.clamp(m.pantalla.x - v.libre.ancho + 60, m.pantalla.derecha() - 60);
                v.libre.y = v.libre.y.clamp(area.y.min(0), m.pantalla.abajo() - 30);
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
            } else if m.animacion_ns == 0 || arrastrada || v.espacio != self.actual {
                (v.visto, v.alfa, v.animacion, v.estirar) = (v.marco, 255, None, false);
            } else if v.marco != v.visto {
                v.animacion = Some(Animacion { desde: v.visto, alfa: v.alfa, inicio: ahora, estirar: v.estirar });
            }
        }
    }

    /// El estilo crudo: las ventanas una debajo de otra, como en una página.
    fn paginas(&mut self, n: usize, area: Rect) -> Vec<(u32, Rect)> {
        let ids = self.espacios[n].arbol.ids();
        let separacion = self.medidas.separacion;
        let alto = if ids.len() > 1 { (area.alto * 2 / 3).max(200) } else { area.alto };
        let total = ids.len() as i32 * (alto + separacion) - separacion;
        let e = &mut self.espacios[n];
        if let Some(i) = e.historia.last().and_then(|f| ids.iter().position(|x| x == f)) {
            let arriba = i as i32 * (alto + separacion);
            e.rodado = e.rodado.min(arriba).max(arriba + alto - area.alto);
        }
        e.rodado = e.rodado.clamp(0, (total - area.alto).max(0));
        let rodado = e.rodado;
        ids.iter()
            .enumerate()
            .map(|(i, id)| (*id, Rect::nuevo(area.x, area.y + i as i32 * (alto + separacion) - rodado, area.ancho, alto)))
            .collect()
    }

    /// Baja (positivo) o sube por la página del estilo crudo.
    pub fn rodar(&mut self, pixeles: i32) {
        if !self.medidas.crudo {
            return;
        }
        // Sin ventana que seguir: se mueve la página sola.
        let area = self.medidas.area();
        let e = &mut self.espacios[self.actual];
        let ids = e.arbol.ids();
        let alto = if ids.len() > 1 { (area.alto * 2 / 3).max(200) } else { area.alto };
        let total = ids.len() as i32 * (alto + self.medidas.separacion) - self.medidas.separacion;
        e.rodado = (e.rodado + pixeles).clamp(0, (total - area.alto).max(0));
        let rodado = e.rodado;
        for (i, id) in ids.iter().enumerate() {
            let y = area.y + i as i32 * (alto + self.medidas.separacion) - rodado;
            if let Some(v) = self.ventana_mut(*id)
                && !v.completa
            {
                v.marco = Rect::nuevo(area.x, y, area.ancho, alto);
                (v.visto, v.animacion) = (v.marco, None);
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
        if let Some((_, inicio, _)) = self.transicion {
            if progreso(inicio) >= 1024 {
                self.transicion = None;
            } else {
                sigue = true;
            }
        }
        sigue
    }

    /// Lo que se ve de un espacio, de atrás hacia delante.
    fn de_espacio(&self, n: usize, dx: i32, en: &mut Vec<Item>) {
        let foco = self.espacios[n].historia.last().copied();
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

    pub fn escena(&self, ahora: u64, en: &mut Vec<Item>) {
        en.clear();
        match self.transicion {
            Some((de, inicio, sentido)) => {
                let dura = self.medidas.animacion_ns.max(1);
                let s = suave(ahora.saturating_sub(inicio).saturating_mul(1024) / dura);
                let ancho = self.medidas.pantalla.ancho;
                self.de_espacio(de, -sentido * entre(0, ancho, s), en);
                self.de_espacio(self.actual, sentido * entre(ancho, 0, s), en);
            }
            None => self.de_espacio(self.actual, 0, en),
        }
        for (v, _) in &self.fantasmas {
            en.push(Item { id: v.id, fantasma: true, rect: v.visto, alfa: v.alfa, activa: false, estirar: true });
        }
        if let Some((id, _)) = self.arrastre
            && let Some(i) = en.iter().position(|x| x.id == id && !x.fantasma)
        {
            let x = en.remove(i);
            en.push(x);
        }
    }

    /// Si la ventana está en el espacio a la vista.
    pub fn a_la_vista(&self, id: u32) -> bool {
        self.ventana(id).is_some_and(|v| {
            !v.minimizada && v.espacio == self.actual && self.completa_de(v.espacio).is_none_or(|c| c == id || v.dialogo)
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
        [(Boton::Cerrar, "[cerrar]"), (Boton::Completa, "[completa]"), (Boton::Flotar, "[flotar]")].map(|(que, texto)| {
            let ancho = if self.medidas.crudo { dibujo::ancho_texto(texto, self.medidas.escala) + 6 } else { t };
            fin -= ancho;
            (Rect::nuevo(fin, marco.y + b, ancho, t), que)
        })
    }

    /// La ventana que está en `(x, y)` y qué parte de ella.
    pub fn golpe(&self, x: i32, y: i32) -> Option<(u32, Zona)> {
        let mut escena = Vec::new();
        self.de_espacio(self.actual, 0, &mut escena);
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

    /// La ventana más cercana en esa dirección.
    fn vecina(&self, de: u32, d: Direccion, solo_mosaico: bool) -> Option<u32> {
        let r = self.ventana(de)?.marco;
        let centro = |r: Rect| (i64::from(r.x) * 2 + i64::from(r.ancho), i64::from(r.y) * 2 + i64::from(r.alto));
        let (cx, cy) = centro(r);
        self.ventanas
            .iter()
            .filter(|v| v.id != de && self.a_la_vista(v.id) && !(solo_mosaico && v.flotante))
            .filter_map(|v| {
                let (x, y) = centro(v.marco);
                let (avance, desvio) = match d {
                    Direccion::Izquierda => (cx - x, (cy - y).abs()),
                    Direccion::Derecha => (x - cx, (cy - y).abs()),
                    Direccion::Arriba => (cy - y, (cx - x).abs()),
                    Direccion::Abajo => (y - cy, (cx - x).abs()),
                };
                (avance > 0).then_some((avance + 2 * desvio, v.id))
            })
            .min()
            .map(|v| v.1)
    }

    pub fn foco_hacia(&mut self, d: Direccion, ahora: u64) {
        if let Some(v) = self.foco().and_then(|f| self.vecina(f, d, false)) {
            self.enfocar(v, ahora);
        }
    }

    pub fn mover_hacia(&mut self, d: Direccion, ahora: u64) {
        let Some(f) = self.foco() else { return };
        if self.ventana(f).is_some_and(|v| v.flotante) {
            let paso = (self.medidas.pantalla.ancho / 16).max(20);
            if let Some(v) = self.ventana_mut(f) {
                match d {
                    Direccion::Izquierda => v.libre.x -= paso,
                    Direccion::Derecha => v.libre.x += paso,
                    Direccion::Arriba => v.libre.y -= paso,
                    Direccion::Abajo => v.libre.y += paso,
                }
            }
        } else if let Some(otra) = self.vecina(f, d, true) {
            self.espacios[self.actual].arbol.intercambiar(f, otra);
        }
        self.acomodar(ahora);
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
        let de = self.actual;
        self.actual = n;
        self.arrastre = None;
        self.fantasmas.clear();
        for v in &mut self.ventanas {
            (v.visto, v.alfa, v.animacion, v.estirar) = (v.marco, 255, None, false);
        }
        if self.medidas.animacion_ns != 0 {
            self.transicion = Some((de, ahora, if n > de { 1 } else { -1 }));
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
        if let Some(v) = self.ventana_mut(id) {
            v.espacio = n;
            v.completa = false;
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
    /// el puntero.
    pub fn soltar(&mut self, x: i32, y: i32, ahora: u64) {
        let Some((id, _)) = self.arrastre.take() else { return };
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
