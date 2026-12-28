//! La ventana y su memoria compartida. Cada programa describe lo que se ve
//! como una lista de piezas; solo se redibuja y presenta lo que cambió.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use dibujo::rejilla::{Celda, pintar_celda};
use dibujo::{Lienzo, Rect};
use entorno::ventanas::{Escritorio, Suceso, Tema, Ventana};
use nv::interfaz::{Instante, mapeo};
use nv::{Error, Memoria};

#[derive(Clone, PartialEq)]
pub enum Pieza {
    /// El color tal cual, sin esquinas.
    Fondo(u32),
    Redondo { radio: i32, color: u32 },
    Marco { radio: i32, grueso: i32, color: u32 },
    /// Un renglón centrado en vertical, con `…` si no cabe.
    Texto { texto: String, color: u32 },
    /// Celdas de ancho fijo: carácter, frente y fondo.
    Celdas(Vec<(char, u32, u32)>),
    /// Un renglón de una terminal. Un fondo 0 no se pinta.
    Terminal(Vec<Celda>),
    /// Una imagen, estirada al rectángulo.
    Imagen(Imagen),
}

/// Píxeles B G R X de `ancho` por `alto`, sin relleno entre líneas.
#[derive(Clone)]
pub struct Imagen {
    pub ancho: u32,
    pub alto: u32,
    /// Cambia con cada imagen distinta: es lo que se compara.
    pub serie: u64,
    pub pixeles: Rc<Vec<u32>>,
}

impl PartialEq for Imagen {
    fn eq(&self, o: &Imagen) -> bool {
        (self.serie, self.ancho, self.alto) == (o.serie, o.ancho, o.alto)
    }
}

impl Imagen {
    /// El mayor rectángulo con sus proporciones centrado en `area`.
    pub fn caber(&self, area: Rect) -> Rect {
        let (w, h) = (i64::from(self.ancho.max(1)), i64::from(self.alto.max(1)));
        let (maximo_w, maximo_h) = (i64::from(area.ancho.max(0)), i64::from(area.alto.max(0)));
        let (ancho, alto) =
            if maximo_w * h <= maximo_h * w { (maximo_w, maximo_w * h / w) } else { (maximo_h * w / h, maximo_h) };
        let (ancho, alto) = (ancho as i32, alto as i32);
        Rect::nuevo(area.x + (area.ancho - ancho) / 2, area.y + (area.alto - alto) / 2, ancho, alto)
    }
}

/// Lo que se ve, de abajo hacia arriba.
pub struct Escena {
    pub ancho: i32,
    pub alto: i32,
    pub tema: Tema,
    /// Escala del texto.
    pub e: i32,
    piezas: Vec<(Rect, Pieza)>,
}

impl Escena {
    pub fn poner(&mut self, r: Rect, pieza: Pieza) {
        if !r.vacio() {
            self.piezas.push((r, pieza));
        }
    }

    pub fn fondo(&mut self, r: Rect, color: u32) {
        self.poner(r, Pieza::Fondo(color));
    }

    pub fn redondo(&mut self, r: Rect, color: u32) {
        self.poner(r, Pieza::Redondo { radio: self.tema.radio as i32, color });
    }

    pub fn marco(&mut self, r: Rect, color: u32) {
        self.poner(r, Pieza::Marco { radio: self.tema.radio as i32, grueso: self.e, color });
    }

    pub fn texto(&mut self, r: Rect, texto: impl Into<String>, color: u32) {
        let texto = texto.into();
        if !texto.is_empty() {
            self.poner(r, Pieza::Texto { texto, color });
        }
    }

    /// Ancho de un carácter.
    pub fn em(&self) -> i32 {
        8 * self.e
    }

    /// Alto de un renglón de lista.
    pub fn renglon(&self) -> i32 {
        20 * self.e
    }
}

struct Superficie {
    memoria: Memoria,
    direccion: usize,
    bytes: usize,
    ancho: u32,
    alto: u32,
}

impl Superficie {
    fn nueva(ancho: u32, alto: u32) -> Result<Superficie, Error> {
        let bytes = (ancho as usize).checked_mul(alto as usize).and_then(|n| n.checked_mul(4)).ok_or(Error::FueraDeRango)?;
        let bytes = bytes.max(4).next_multiple_of(nv::memoria::TAMANO_PAGINA);
        let bruta = nv::llamada::memoria_crear(bytes as u64, 0)?;
        // SEGURIDAD: la manija la acaba de crear el núcleo para este proceso.
        let memoria = unsafe { Memoria::desde_bruto(bruta) };
        let direccion = nv::memoria::mapear(&memoria, 0, bytes, mapeo::LEER | mapeo::ESCRIBIR)?;
        Ok(Superficie { memoria, direccion, bytes, ancho, alto })
    }

    fn pixeles(&mut self) -> &mut [u32] {
        // SEGURIDAD: el mapeo es propio, alineado a página, de al menos
        // `ancho * alto * 4` bytes y vive lo que `self`. El escritorio solo lo
        // lee mientras este programa espera la respuesta de `PRESENTAR`.
        unsafe { core::slice::from_raw_parts_mut(self.direccion as *mut u32, self.ancho as usize * self.alto as usize) }
    }
}

impl Drop for Superficie {
    fn drop(&mut self) {
        // SEGURIDAD: solo `pixeles` presta el mapeo y ese préstamo ya terminó.
        let _ = unsafe { nv::memoria::desmapear(self.direccion, self.bytes) };
    }
}

pub struct App {
    pub esc: Escritorio,
    pub v: Ventana,
    pub tema: Tema,
    pub foco: bool,
    superficie: Option<Superficie>,
    /// El escritorio todavía no tiene la memoria actual.
    nueva: bool,
    anterior: Vec<(Rect, Pieza)>,
    repintar: bool,
    titulo: String,
    dicho: bool,
}

fn tema_de(esc: &Escritorio) -> Tema {
    match esc.tema() {
        Ok(t) => t,
        Err(f) => {
            nv::eprintln!("aplicaciones: sin el tema del escritorio ({}): van los colores de fábrica", f);
            Tema {
                fondo: 0xff1a_1b26,
                texto: 0xffc0_caf5,
                tenue: 0xff56_5f89,
                acento: 0xff7a_a2f7,
                realce: 0xff28_3457,
                error: 0xfff7_768e,
                escala: 1,
                radio: 12,
            }
        }
    }
}

impl App {
    pub fn nueva(esc: Escritorio, titulo: &str, ancho: u32, alto: u32) -> Result<App, String> {
        let tema = tema_de(&esc);
        let e = tema.escala.clamp(1, 4);
        let v = esc.crear(titulo, ancho * e, alto * e, 0).map_err(|f| format!("no se pudo crear la ventana: {}", f))?;
        Ok(App {
            esc,
            v,
            tema,
            foco: true,
            superficie: None,
            nueva: true,
            anterior: Vec::new(),
            repintar: true,
            titulo: String::from(titulo),
            dicho: false,
        })
    }

    pub fn escena(&self) -> Escena {
        let (ancho, alto) = (self.v.ancho as i32, self.v.alto as i32);
        let mut escena =
            Escena { ancho, alto, tema: self.tema, e: self.tema.escala.clamp(1, 4) as i32, piezas: Vec::new() };
        escena.fondo(Rect::nuevo(0, 0, ancho, alto), self.tema.fondo);
        escena
    }

    pub fn titular(&mut self, titulo: String) {
        if titulo != self.titulo {
            if let Err(f) = self.esc.titulo(&self.v, &titulo) {
                nv::eprintln!("aplicaciones: el título no se pudo poner: {}", f);
            }
            self.titulo = titulo;
        }
    }

    /// Lo que todos hacen con un suceso de la ventana.
    pub fn seguir(&mut self, s: &Suceso) {
        match *s {
            Suceso::Tamano { ancho, alto } => (self.v.ancho, self.v.alto) = (ancho, alto),
            Suceso::Foco(si) => self.foco = si,
            Suceso::Tema => {
                self.tema = tema_de(&self.esc);
                self.repintar = true;
            }
            _ => {}
        }
    }

    /// Lo que ya llegó, sin esperar. `Err` si la ventana se perdió.
    pub fn pendientes(&mut self) -> Result<Vec<Suceso>, Error> {
        let mut lista = Vec::new();
        while lista.len() < 256 {
            match self.v.sucesos.leer() {
                Ok(m) => {
                    let s = Suceso::leer(&m.datos)?;
                    self.seguir(&s);
                    lista.push(s);
                }
                Err(Error::DebeEsperar) => break,
                Err(e) if lista.is_empty() => return Err(e),
                Err(_) => break,
            }
        }
        Ok(lista)
    }

    /// Espera al menos un suceso hasta `plazo` (ninguno si vence).
    pub fn esperar(&mut self, plazo: Instante) -> Result<Vec<Suceso>, Error> {
        match self.v.esperar(plazo) {
            Ok(s) => {
                self.seguir(&s);
                let mut lista = vec![s];
                lista.extend(self.pendientes().unwrap_or_default());
                Ok(lista)
            }
            Err(Error::PlazoVencido) => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }

    pub fn mostrar(&mut self, escena: Escena) {
        let (ancho, alto) = (escena.ancho.max(1) as u32, escena.alto.max(1) as u32);
        if self.superficie.as_ref().is_none_or(|s| (s.ancho, s.alto) != (ancho, alto)) {
            self.superficie = None;
            match Superficie::nueva(ancho, alto) {
                Ok(s) => self.superficie = Some(s),
                Err(e) => return self.decir(&format!("sin memoria para la ventana de {}×{}: {}", ancho, alto, e.nombre())),
            }
            (self.nueva, self.repintar) = (true, true);
        }
        let Some(superficie) = &mut self.superficie else { return };
        let todo = Rect::nuevo(0, 0, ancho as i32, alto as i32);
        let sucio = if self.repintar { todo } else { cambiado(&self.anterior, &escena.piezas).cruzar(&todo) };
        if sucio.vacio() {
            self.anterior = escena.piezas;
            return;
        }
        if let Some(mut l) = Lienzo::nuevo(superficie.pixeles(), ancho, alto, ancho as usize) {
            l.recortar(sucio);
            for (i, (r, pieza)) in escena.piezas.iter().enumerate() {
                // La primera es el fondo de la ventana: se pone tal cual, sin
                // mezclar con lo del dibujo anterior.
                if let (0, Pieza::Fondo(c)) = (i, pieza) {
                    l.poner(*r, *c);
                } else if !r.cruzar(&sucio).vacio() {
                    pintar(&mut l, *r, pieza, escena.e, sucio);
                }
            }
        }
        let cambio = [sucio.x as u32, sucio.y as u32, sucio.ancho as u32, sucio.alto as u32];
        let memoria = self.nueva.then_some(&superficie.memoria);
        match self.esc.presentar(&self.v, memoria, ancho, alto, cambio) {
            Ok(()) => {
                (self.nueva, self.repintar) = (false, false);
                self.anterior = escena.piezas;
            }
            Err(f) => self.decir(&format!("el escritorio no presentó la ventana: {}", f)),
        }
    }

    fn decir(&mut self, texto: &str) {
        if !self.dicho {
            nv::eprintln!("aplicaciones: {}", texto);
            self.dicho = true;
        }
    }

    pub fn cerrar(self) {
        if let Err(f) = self.esc.cerrar(self.v) {
            nv::eprintln!("aplicaciones: al cerrar la ventana: {}", f);
        }
    }
}

/// La zona que cubre las piezas que aparecieron o se fueron.
fn cambiado(antes: &[(Rect, Pieza)], ahora: &[(Rect, Pieza)]) -> Rect {
    let mut usada = vec![false; antes.len()];
    let mut sucio = Rect::default();
    for (i, p) in ahora.iter().enumerate() {
        let igual = (i.min(antes.len())..antes.len()).chain(0..i.min(antes.len())).find(|&j| !usada[j] && antes[j] == *p);
        match igual {
            Some(j) => usada[j] = true,
            None => sucio = sucio.unir(&p.0),
        }
    }
    antes.iter().zip(usada).filter(|(_, u)| !u).fold(sucio, |s, (p, _)| s.unir(&p.0))
}

fn pintar(l: &mut Lienzo<'_>, r: Rect, pieza: &Pieza, e: i32, sucio: Rect) {
    match pieza {
        Pieza::Fondo(c) => l.llenar(r, *c),
        Pieza::Redondo { radio, color } => l.redondo(r, *radio, *color),
        Pieza::Marco { radio, grueso, color } => l.marco(r, *radio, *grueso, *color),
        Pieza::Texto { texto, color } => l.renglon_de_texto(r, texto, e, *color),
        Pieza::Celdas(celdas) => {
            let antes = l.recortar(r.cruzar(&sucio));
            for (i, &(c, frente, fondo)) in celdas.iter().enumerate() {
                let x = r.x + i as i32 * 8 * e;
                if fondo != 0 {
                    l.llenar(Rect::nuevo(x, r.y, 8 * e, r.alto), fondo);
                }
                l.caracter(x, r.y, c, e, frente);
            }
            l.recortar(antes);
        }
        Pieza::Imagen(imagen) => pintar_imagen(l, r, imagen, sucio),
        Pieza::Terminal(celdas) => {
            let antes = l.recortar(r.cruzar(&sucio));
            // Primero los fondos: un carácter ancho invade la celda siguiente.
            for (i, c) in celdas.iter().enumerate() {
                if c.fondo != 0 {
                    l.llenar(Rect::nuevo(r.x + i as i32 * 8 * e, r.y, 8 * e, r.alto), c.fondo);
                }
            }
            for (i, c) in celdas.iter().enumerate() {
                pintar_celda(l, r.x + i as i32 * 8 * e, r.y, c, e);
            }
            l.recortar(antes);
        }
    }
}

/// La imagen en `r`, tomando el píxel más cercano.
fn pintar_imagen(l: &mut Lienzo<'_>, r: Rect, imagen: &Imagen, sucio: Rect) {
    let zona = r.cruzar(&sucio);
    let (w, h) = (i64::from(imagen.ancho), i64::from(imagen.alto));
    if r.ancho <= 0 || r.alto <= 0 || w == 0 {
        return;
    }
    for y in zona.y..zona.abajo() {
        let fila = i64::from(y - r.y) * h / i64::from(r.alto);
        let desde = (fila * w) as usize;
        let Some(origen) = imagen.pixeles.get(desde..desde + w as usize) else { continue };
        let Some((x0, destino)) = l.renglon(y, zona.x, zona.ancho) else { continue };
        for (i, p) in destino.iter_mut().enumerate() {
            let columna = i64::from(x0 - r.x + i as i32) * w / i64::from(r.ancho);
            *p = origen.get(columna as usize).map_or(0, |c| c | 0xff00_0000);
        }
    }
}
