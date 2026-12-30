//! Lo que las pantallas de una gráfica comparten para componerse en ella: su espacio,
//! los programas, la memoria, las imágenes ya subidas y las máscaras. Cada cuadro
//! espera a que termine lo del anterior, así nada se cambia mientras se lee.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::familias::video::INICIO_CLIENTE;
use dibujo::cuadrilla::{Prestado, repartir};
use dibujo::degradados::Tinta;
use dibujo::{Lienzo, Rect};
use video::cliente::{Cliente, ErrorVideo, Superficie as Memoria};
use video::dibujo::{AnchoIndice, Borde, Cuadro, Filtro, Llamada, Mezcla, Programa, Propios, Recurso, Sombreado, ValorRecurso, Zona};
use video::interfaz::{FormatoPixel, Superficie};
use video::protocolo::{formato, permiso};

use super::programas::{self, Ensamblado};
use crate::gestor::Contenido;
use crate::pantalla::bytes;

pub type Res<T> = Result<T, String>;

/// Las gráficas que corren los programas de `programas`.
const ARQUITECTURAS: [&str; 4] = ["gfx90c", "gfx902", "gfx909", "gfx900"];
/// Lo que se pide de memoria de una vez, y para lo que dura un cuadro.
const TROZO: usize = 32 << 20;
const EFIMERO: usize = 2 << 20;
/// Todo empieza en un múltiplo de esto: lo piden las texturas.
const PASO: usize = 256;
/// Rectángulos de un dibujo.
const RECTANGULOS: usize = 4096;
/// Dibujos y palabras de un mensaje, que lleva 64 KiB.
const DIBUJOS: usize = 96;
const PALABRAS: usize = 15_000;
/// Palabras de un dibujo sin sus constantes, como mucho.
const DE_CADA_UNO: usize = 128;
/// Cuadros tras los que se suelta lo que nadie usa, y desde cuánta memoria.
const VIEJO: u64 = 600;
const HOLGURA: usize = 128 << 20;
/// Los mismos cuadros, si la memoria ya es mucha.
const POCOS: u64 = 8;
/// Superficies de pantalla que se recuerdan.
const DESTINOS: usize = 12;
const MASCARAS: usize = 96;
/// Una instrucción que no hace nada: la gráfica lee por delante de lo que corre.
const NADA: u32 = 0xbf80_0000;

/// Dónde espera cada cosa `sombreadores/compositor.c`.
const TEXTURAS: u32 = 0x100;
const MASCARA: u32 = 0x160;
const DATOS: u32 = 0x170;
const MUESTREADOR: u32 = 0x180;
const CONSTANTES: u32 = 0x190;

#[derive(Clone, Copy, Debug)]
pub enum Cual {
    Pintar = 1,
    Imagen,
    Difuso,
    Puesta,
    Aparte,
    Estela,
    Reducir,
    Pasada,
    Rematar,
}

const PROGRAMAS: [&Ensamblado; 10] = [
    &programas::VERTICES,
    &programas::PINTAR,
    &programas::IMAGEN,
    &programas::DIFUSO,
    &programas::PUESTA,
    &programas::APARTE,
    &programas::ESTELA,
    &programas::REDUCIR,
    &programas::PASADA,
    &programas::REMATAR,
];

/// Un trozo de la memoria del taller.
#[derive(Clone, Copy, Debug)]
pub struct Pieza {
    trozo: usize,
    desde: usize,
    largo: usize,
}

struct Trozo {
    memoria: Memoria,
    direccion: u64,
    /// Lo libre: desde y largo, en orden y sin tocarse.
    libre: Vec<(usize, usize)>,
}

/// Una imagen en la gráfica, de 32 bits por punto.
#[derive(Clone, Copy, Debug)]
pub struct Lamina {
    pieza: Pieza,
    pub ancho: i32,
    pub alto: i32,
    pub superficie: Superficie,
}

impl Lamina {
    /// Su memoria, para leerla como datos.
    pub fn zona(&self) -> Zona {
        Zona::nueva(self.superficie.direccion, u64::from(self.superficie.paso) * u64::from(self.superficie.alto))
    }
}

struct Subida {
    marca: u64,
    lamina: Lamina,
    usada: u64,
}

/// Una máscara de un byte por punto: `borde` de cada orilla va tal cual y lo del medio
/// se repite.
#[derive(Clone, Copy, Debug)]
pub struct Mascara {
    pub zona: Zona,
    pub ancho: i32,
    pub alto: i32,
    pub borde: i32,
}

pub type Clave = [i32; 14];

struct Guardada {
    clave: Clave,
    pieza: Pieza,
    mascara: Mascara,
    usada: u64,
}

/// Lo que lee un dibujo.
#[derive(Clone, Default)]
pub struct Lee {
    pub texturas: [Option<Superficie>; 3],
    pub mascara: Option<Zona>,
    pub datos: Vec<u32>,
    /// En lugar de `datos`, si ya están en la gráfica.
    pub tabla: Option<Zona>,
}

/// Dibujos que van juntos a un mismo destino.
pub struct Lote {
    destino: Superficie,
    limpiar: Option<[f32; 4]>,
    dibujos: Vec<Llamada>,
    palabras: usize,
}

impl Lote {
    /// `limpio`: empieza transparente, y no con lo que hubiera.
    pub fn nuevo(destino: Superficie, limpio: bool) -> Lote {
        Lote { destino, limpiar: limpio.then_some([0.0; 4]), dibujos: Vec::new(), palabras: 0 }
    }
}

pub struct Taller {
    video: Cliente,
    /// La siguiente dirección libre del espacio.
    siguiente: u64,
    /// Los programas y los índices de los rectángulos, que no cambian.
    fijos: Vec<Memoria>,
    programas: Vec<Programa>,
    indices: Zona,
    trozos: Vec<Trozo>,
    por_soltar: Vec<Pieza>,
    /// Lo que dura un cuadro: cuál se está llenando y hasta dónde.
    efimeros: Vec<(Memoria, u64)>,
    van: (usize, usize),
    subidas: Vec<Subida>,
    mascaras: Vec<Guardada>,
    /// Las superficies de las pantallas: su número y dónde se ven aquí.
    destinos: Vec<(u32, u64)>,
    ultimo: Option<u64>,
    cuadro: u64,
    /// Por qué ya no se puede usar.
    fallo: Option<String>,
    cerrado: bool,
}

fn dice(que: &str, e: ErrorVideo) -> String {
    format!("la gráfica: {}: {}", que, e)
}

fn paso_de(ancho: i32) -> usize {
    (ancho.max(1) as usize * 4).next_multiple_of(PASO)
}

/// Copia `r` de `pixeles` a una imagen de `memoria` que empieza en `en`.
fn volcar(memoria: &Memoria, en: usize, paso: usize, pixeles: &[u32], ancho: usize, r: Rect) {
    const FILAS: usize = 64;
    // SEGURIDAD: cada parte escribe solo sus renglones.
    let obra = unsafe { Prestado::nuevo((memoria, pixeles)) };
    let copiar = |parte: usize| {
        let (memoria, pixeles) = obra.ver();
        let desde = r.y + (parte * FILAS) as i32;
        for y in desde..r.abajo().min(desde + FILAS as i32) {
            let i = y as usize * ancho + r.x as usize;
            memoria.escribir(en + y as usize * paso + r.x as usize * 4, bytes(&pixeles[i..i + r.ancho as usize]));
        }
    };
    let partes = (r.alto.max(0) as usize).div_ceil(FILAS);
    if i64::from(r.ancho) * i64::from(r.alto) < 128 * 1024 { (0..partes).for_each(copiar) } else { repartir(partes, &copiar) }
}

impl Taller {
    pub fn sirve(arquitectura: &str) -> bool {
        ARQUITECTURAS.contains(&arquitectura)
    }

    /// Abre el espacio de la conexión de `video` y prepara lo que no cambia.
    pub fn abrir(video: Cliente) -> Res<Taller> {
        video.abrir_espacio().map_err(|e| dice("ABRIR_ESPACIO", e))?;
        let nada = Zona::nueva(0, 0);
        let mut t = Taller {
            video,
            siguiente: INICIO_CLIENTE,
            fijos: Vec::new(),
            programas: Vec::new(),
            indices: nada,
            trozos: Vec::new(),
            por_soltar: Vec::new(),
            efimeros: Vec::new(),
            van: (0, 0),
            subidas: Vec::new(),
            mascaras: Vec::new(),
            destinos: Vec::new(),
            ultimo: None,
            cuadro: 0,
            fallo: None,
            cerrado: false,
        };
        // Al fallar lo cierra `Drop`.
        let mut codigo: Vec<u32> = Vec::new();
        let mut desde = Vec::new();
        for p in PROGRAMAS {
            desde.push(codigo.len() * 4);
            codigo.extend_from_slice(p.codigo);
            codigo.resize((codigo.len() + 64).next_multiple_of(PASO / 4), NADA);
        }
        let (memoria, direccion) = t.reservar(codigo.len() * 4, permiso::EJECUTAR)?;
        memoria.escribir(0, bytes(&codigo));
        t.fijos.push(memoria);
        t.programas = PROGRAMAS
            .iter()
            .zip(desde)
            .enumerate()
            .map(|(n, (p, desde))| Programa {
                direccion: direccion + desde as u64,
                largo: (p.codigo.len() * 4) as u32,
                escalares: p.escalares as u8,
                vectoriales: p.vectoriales as u16,
                parametros: 1,
                // Los pesos en el centro del punto.
                entradas: if n == 0 { 0 } else { 1 << 1 },
                descarta: false,
            })
            .collect();
        let indices: Vec<u32> = (0..RECTANGULOS as u32)
            .flat_map(|n| {
                let v = n * 4;
                [v | (v + 1) << 16, (v + 2) | (v + 2) << 16, (v + 1) | (v + 3) << 16]
            })
            .collect();
        let (memoria, direccion) = t.reservar(indices.len() * 4, 0)?;
        memoria.escribir(0, bytes(&indices));
        t.fijos.push(memoria);
        t.indices = Zona::nueva(direccion, indices.len() as u64 * 4);
        Ok(t)
    }

    /// Memoria nueva ya puesta en el espacio: de video y, si no queda, del sistema.
    fn reservar(&mut self, largo: usize, permisos: u64) -> Res<(Memoria, u64)> {
        let largo = largo.next_multiple_of(4096) as u64;
        let memoria = match self.video.crear_bufer(largo, false) {
            Ok(m) => m,
            Err(_) => self.video.crear_bufer(largo, true).map_err(|e| dice("CREAR_BUFER", e))?,
        };
        match self.poner(memoria.id(), largo, permisos) {
            Ok(d) => Ok((memoria, d)),
            Err(e) => {
                let _ = self.video.destruir(memoria);
                Err(e)
            }
        }
    }

    fn poner(&mut self, id: u32, largo: u64, permisos: u64) -> Res<u64> {
        let en = self.siguiente;
        self.video.mapear(id, en, permisos).map_err(|e| dice("MAPEAR", e))?;
        self.siguiente = (en + largo).next_multiple_of(1 << 21) + (1 << 21);
        Ok(en)
    }

    pub fn sano(&self) -> bool {
        self.fallo.is_none() && !self.cerrado
    }

    /// No se vuelve a usar: con ella no salió un cuadro.
    pub fn rendirse(&mut self, causa: &str) {
        if self.fallo.is_none() {
            self.fallo = Some(String::from(causa));
        }
    }

    /// Suelta el espacio y toda su memoria.
    pub fn cerrar(&mut self) {
        if core::mem::replace(&mut self.cerrado, true) {
            return;
        }
        let _ = self.video.cerrar_espacio();
        let trozos = self.trozos.drain(..).map(|t| t.memoria);
        for m in self.fijos.drain(..).chain(trozos).chain(self.efimeros.drain(..).map(|e| e.0)) {
            let _ = self.video.destruir(m);
        }
    }

    // --- Memoria ---------------------------------------------------------------------------

    fn apartar(&mut self, largo: usize) -> Res<Pieza> {
        let largo = largo.max(1).next_multiple_of(PASO);
        for (trozo, t) in self.trozos.iter_mut().enumerate() {
            if let Some(k) = t.libre.iter().position(|l| l.1 >= largo) {
                let desde = t.libre[k].0;
                if t.libre[k].1 == largo {
                    t.libre.remove(k);
                } else {
                    t.libre[k] = (desde + largo, t.libre[k].1 - largo);
                }
                return Ok(Pieza { trozo, desde, largo });
            }
        }
        let todo = largo.max(TROZO);
        let (memoria, direccion) = self.reservar(todo, permiso::ESCRIBIR)?;
        let libre = if todo > largo { alloc::vec![(largo, todo - largo)] } else { Vec::new() };
        self.trozos.push(Trozo { memoria, direccion, libre });
        Ok(Pieza { trozo: self.trozos.len() - 1, desde: 0, largo })
    }

    /// Lo devuelve cuando termine lo que ya se mandó.
    fn soltar_pieza(&mut self, p: Pieza) {
        self.por_soltar.push(p);
    }

    fn devolver(&mut self, p: Pieza) {
        let Some(t) = self.trozos.get_mut(p.trozo) else { return };
        let k = t.libre.partition_point(|l| l.0 < p.desde);
        t.libre.insert(k, (p.desde, p.largo));
        if k + 1 < t.libre.len() && t.libre[k].0 + t.libre[k].1 == t.libre[k + 1].0 {
            t.libre[k].1 += t.libre.remove(k + 1).1;
        }
        if k > 0 && t.libre[k - 1].0 + t.libre[k - 1].1 == t.libre[k].0 {
            t.libre[k - 1].1 += t.libre.remove(k).1;
        }
    }

    pub fn lamina(&mut self, ancho: i32, alto: i32, con_alfa: bool) -> Res<Lamina> {
        let (ancho, alto) = (ancho.max(1), alto.max(1));
        let paso = paso_de(ancho);
        let pieza = self.apartar(paso * alto as usize)?;
        let superficie = Superficie {
            direccion: self.trozos[pieza.trozo].direccion + pieza.desde as u64,
            ancho: ancho as u32,
            alto: alto as u32,
            paso: paso as u32,
            formato: if con_alfa { FormatoPixel::Argb8888 } else { FormatoPixel::Xrgb8888 },
        };
        Ok(Lamina { pieza, ancho, alto, superficie })
    }

    pub fn soltar(&mut self, l: Lamina) {
        self.soltar_pieza(l.pieza);
    }

    /// Deja en `en` una imagen de esa medida; la que hubiera sirve si mide lo mismo.
    pub fn a_medida(&mut self, en: &mut Option<Lamina>, ancho: i32, alto: i32, con_alfa: bool) -> Res<Lamina> {
        if let Some(l) = en {
            if (l.ancho, l.alto) == (ancho.max(1), alto.max(1)) {
                return Ok(*l);
            }
            self.soltar(*l);
            *en = None;
        }
        let l = self.lamina(ancho, alto, con_alfa)?;
        *en = Some(l);
        Ok(l)
    }

    /// Lleva `r` de una imagen del procesador, que mide lo que `l`.
    pub fn volcar(&self, l: &Lamina, pixeles: &[u32], r: Rect) {
        let r = r.cruzar(&Rect::nuevo(0, 0, l.ancho, l.alto));
        if !r.vacio() && pixeles.len() >= l.ancho as usize * l.alto as usize {
            volcar(&self.trozos[l.pieza.trozo].memoria, l.pieza.desde, l.superficie.paso as usize, pixeles, l.ancho as usize, r);
        }
    }

    /// Memoria para este cuadro, con `palabras` ya puestas.
    fn efimera(&mut self, palabras: &[u32]) -> Res<Zona> {
        let largo = palabras.len() * 4;
        loop {
            let (k, en) = self.van;
            if let Some((m, direccion)) = self.efimeros.get(k) {
                if en + largo <= m.datos.bytes as usize {
                    m.escribir(en, bytes(palabras));
                    self.van.1 = (en + largo).next_multiple_of(PASO);
                    return Ok(Zona::nueva(direccion + en as u64, largo as u64));
                }
                self.van = (k + 1, 0);
                continue;
            }
            let nueva = self.reservar(largo.max(EFIMERO), 0)?;
            self.efimeros.push(nueva);
        }
    }

    /// Una imagen que solo se usa en este cuadro.
    pub fn suelta(&mut self, pixeles: &[u32], ancho: usize, alto: usize) -> Res<Superficie> {
        let paso = paso_de(ancho as i32);
        let mut filas = Vec::with_capacity(paso / 4 * alto);
        for f in pixeles.chunks(ancho.max(1)).take(alto) {
            filas.extend_from_slice(f);
            filas.resize(filas.len().next_multiple_of(paso / 4), 0);
        }
        filas.resize(paso / 4 * alto, 0);
        let zona = self.efimera(&filas)?;
        Ok(Superficie {
            direccion: zona.direccion,
            ancho: ancho as u32,
            alto: alto as u32,
            paso: paso as u32,
            formato: FormatoPixel::Argb8888,
        })
    }

    /// La imagen de `c` en la gráfica, con lo que haya cambiado; `None` si no tiene.
    pub fn imagen(&mut self, c: &Contenido) -> Res<Option<Superficie>> {
        if c.ancho <= 0 || c.alto <= 0 || c.pixeles.len() < c.ancho as usize * c.alto as usize {
            return Ok(None);
        }
        let k = match self.subidas.iter().position(|s| s.marca == c.marca.numero()) {
            Some(k) if (self.subidas[k].lamina.ancho, self.subidas[k].lamina.alto) == (c.ancho, c.alto) => k,
            otra => {
                if let Some(k) = otra {
                    let vieja = self.subidas.swap_remove(k);
                    self.soltar(vieja.lamina);
                }
                let lamina = self.lamina(c.ancho, c.alto, true)?;
                c.marca.toda();
                self.subidas.push(Subida { marca: c.marca.numero(), lamina, usada: 0 });
                self.subidas.len() - 1
            }
        };
        self.subidas[k].usada = self.cuadro;
        let lamina = self.subidas[k].lamina;
        for r in c.marca.tomar() {
            self.volcar(&lamina, &c.pixeles, r);
        }
        Ok(Some(lamina.superficie))
    }

    /// La máscara de esa clave para una caja de `ancho`×`alto`; si no está, la pinta
    /// `pinta`, en blanco, en una caja que puede ser menor.
    pub fn mascara(&mut self, mut clave: Clave, ancho: i32, alto: i32, borde: i32, pinta: impl FnOnce(&mut Lienzo<'_>, Rect)) -> Res<Mascara> {
        let lado = borde.saturating_mul(2).saturating_add(1);
        let (ancho, alto) = (ancho.clamp(1, lado.max(1)), alto.clamp(1, lado.max(1)));
        (clave[12], clave[13]) = (ancho, alto);
        if let Some(g) = self.mascaras.iter_mut().find(|g| g.clave == clave) {
            g.usada = self.cuadro;
            return Ok(g.mascara);
        }
        let (w, h) = (ancho as usize, alto as usize);
        let mut puntos = alloc::vec![0u32; w * h];
        if let Some(mut l) = Lienzo::nuevo(&mut puntos, w as u32, h as u32, w) {
            pinta(&mut l, Rect::nuevo(0, 0, ancho, alto));
        }
        let cubre: Vec<u8> = puntos.iter().map(|p| (p >> 24) as u8).collect();
        let pieza = self.apartar(cubre.len())?;
        self.trozos[pieza.trozo].memoria.escribir(pieza.desde, &cubre);
        let direccion = self.trozos[pieza.trozo].direccion + pieza.desde as u64;
        let mascara = Mascara { zona: Zona::nueva(direccion, cubre.len() as u64), ancho, alto, borde };
        // Las de una ventana que cambia de tamaño no se vuelven a usar.
        if self.mascaras.len() >= MASCARAS
            && let Some(k) = (0..self.mascaras.len()).min_by_key(|k| self.mascaras[*k].usada)
        {
            let vieja = self.mascaras.swap_remove(k);
            self.soltar_pieza(vieja.pieza);
        }
        self.mascaras.push(Guardada { clave, pieza, mascara, usada: self.cuadro });
        Ok(mascara)
    }

    /// Una superficie de una pantalla, como destino.
    pub fn destino(&mut self, s: &Memoria) -> Res<Superficie> {
        let direccion = match self.destinos.iter().position(|d| d.0 == s.id()) {
            Some(k) => {
                // Las que más se usan, al final.
                let d = self.destinos.remove(k);
                self.destinos.push(d);
                d.1
            }
            None => {
                if self.destinos.len() >= DESTINOS {
                    let vieja = self.destinos.remove(0);
                    let _ = self.video.desmapear(vieja.1);
                }
                let d = self.poner(s.id(), s.datos.bytes, permiso::ESCRIBIR)?;
                self.destinos.push((s.id(), d));
                d
            }
        };
        let formato = match s.datos.formato {
            formato::XRGB8888 => FormatoPixel::Xrgb8888,
            formato::ARGB8888 => FormatoPixel::Argb8888,
            formato::XRGB2101010 => FormatoPixel::Xrgb2101010,
            otro => return Err(format!("la gráfica: no dibuja en el formato {}", otro)),
        };
        Ok(Superficie { direccion, ancho: s.datos.ancho, alto: s.datos.alto, paso: s.datos.paso, formato })
    }

    // --- Cuadros ---------------------------------------------------------------------------

    /// Empieza un cuadro: espera lo del anterior, que ya casi siempre terminó.
    pub fn empezar(&mut self) -> Res<()> {
        if let Some(f) = &self.fallo {
            return Err(f.clone());
        }
        if self.cerrado {
            return Err(String::from("la gráfica: su espacio ya se cerró"));
        }
        self.terminar()?;
        for p in core::mem::take(&mut self.por_soltar) {
            self.devolver(p);
        }
        self.van = (0, 0);
        self.cuadro += 1;
        let mut total: usize = self.subidas.iter().map(|s| s.lamina.pieza.largo).sum();
        let viejo = self.cuadro.saturating_sub(if total > 4 * HOLGURA { POCOS } else { VIEJO });
        while total > HOLGURA
            && let Some(k) = self.subidas.iter().position(|s| s.usada < viejo)
        {
            let s = self.subidas.swap_remove(k);
            total -= s.lamina.pieza.largo;
            self.devolver(s.lamina.pieza);
        }
        Ok(())
    }

    /// Espera a que esté dibujado todo lo que se mandó.
    pub fn terminar(&mut self) -> Res<()> {
        match self.ultimo.take().map(|t| self.video.esperar_trabajo(t)) {
            Some(Err(e)) => Err(self.fallar(dice("un dibujo no terminó", e))),
            _ => Ok(()),
        }
    }

    /// Un punto de una imagen, leído de la gráfica: es lento.
    pub fn punto(&self, l: &Lamina, x: usize, y: usize) -> u32 {
        self.trozos[l.pieza.trozo].memoria.palabra(l.pieza.desde + y * l.superficie.paso as usize + x * 4)
    }

    /// Esa superficie de una pantalla se va a destruir.
    pub fn olvidar(&mut self, id: u32) {
        if let Some(k) = self.destinos.iter().position(|d| d.0 == id) {
            let d = self.destinos.remove(k);
            let _ = self.video.desmapear(d.1);
        }
    }

    fn fallar(&mut self, causa: String) -> String {
        self.fallo = Some(causa.clone());
        causa
    }

    /// Agrega al lote los rectángulos `donde`, que son puntos de su destino.
    pub fn agregar(&mut self, lote: &mut Lote, cual: Cual, donde: &[Rect], lee: Lee, constantes: Vec<u32>, mezcla: Mezcla) -> Res<()> {
        let todo = Rect::nuevo(0, 0, lote.destino.ancho as i32, lote.destino.alto as i32);
        let mut vertices: Vec<u32> = Vec::with_capacity(donde.len() * 8);
        for r in donde.iter().map(|r| r.cruzar(&todo)).filter(|r| !r.vacio()) {
            let [x0, y0, x1, y1] = [r.x, r.y, r.derecha(), r.abajo()].map(|v| (v as f32).to_bits());
            vertices.extend_from_slice(&[x0, y0, x1, y0, x0, y1, x1, y1]);
        }
        if vertices.is_empty() {
            return Ok(());
        }
        let datos = if lee.datos.is_empty() { lee.tabla } else { Some(self.efimera(&lee.datos)?) };
        for grupo in vertices.chunks(RECTANGULOS * 8) {
            let palabras = DE_CADA_UNO + constantes.len();
            if lote.dibujos.len() >= DIBUJOS || lote.palabras + palabras > PALABRAS {
                self.enviar(lote)?;
            }
            let mut recursos = Vec::with_capacity(7);
            for (n, t) in lee.texturas.iter().enumerate() {
                if let Some(t) = t {
                    recursos.push(Recurso { desplazamiento: TEXTURAS + 0x20 * n as u32, valor: ValorRecurso::Textura(*t) });
                }
            }
            for (desplazamiento, zona) in [(MASCARA, lee.mascara), (DATOS, datos)] {
                if let Some(zona) = zona {
                    recursos.push(Recurso { desplazamiento, valor: ValorRecurso::Bufer { zona, paso: 0 } });
                }
            }
            let muestreador = ValorRecurso::Muestreador { filtro: Filtro::Bilineal, borde: Borde::Estirar };
            recursos.push(Recurso { desplazamiento: MUESTREADOR, valor: muestreador });
            recursos.push(Recurso { desplazamiento: CONSTANTES, valor: ValorRecurso::Constantes(constantes.clone()) });
            let propios = Propios {
                vertices: self.programas[0],
                pixeles: self.programas[cual as usize],
                paso_vertices: 8,
                textura: None,
                recursos,
            };
            let en = self.efimera(grupo)?;
            let cuenta = (grupo.len() / 8 * 6) as u32;
            let mut l = Llamada::nueva(en, self.indices, AnchoIndice::Bits16, cuenta, Sombreado::Propios(propios));
            l.color = [2.0 / lote.destino.ancho as f32, 2.0 / lote.destino.alto as f32, 0.0, 0.0];
            l.mezcla = mezcla;
            lote.dibujos.push(l);
            lote.palabras += palabras;
        }
        Ok(())
    }

    /// Manda lo que el lote tenga; sigue sirviendo para lo que vaya encima.
    pub fn enviar(&mut self, lote: &mut Lote) -> Res<()> {
        if lote.dibujos.is_empty() && lote.limpiar.is_none() {
            return Ok(());
        }
        lote.palabras = 0;
        let cuadro = Cuadro {
            destino: lote.destino,
            profundidad: None,
            limpiar: lote.limpiar.take(),
            limpiar_z: None,
            dibujos: core::mem::take(&mut lote.dibujos),
        };
        match self.video.dibujar(&cuadro) {
            Ok(t) => {
                self.ultimo = Some(t);
                Ok(())
            }
            Err(e) => Err(self.fallar(dice("DIBUJAR", e))),
        }
    }
}

impl Drop for Taller {
    fn drop(&mut self) {
        self.cerrar();
        if let Some(f) = &self.fallo {
            nv::eprintln!("escritorio: {}", f);
        }
    }
}

/// Con lo que se pintan las máscaras.
pub const BLANCO: Tinta<'static> = Tinta::Color(0xffff_ffff);
