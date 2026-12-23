//! Las superficies de un cliente: lo pendiente hasta el `commit`, los búferes
//! en memoria compartida y la composición del árbol de una ventana.

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use biblioteca::Memoria;

/// Lado máximo de una superficie y sus puntos (los de una ventana).
pub const LADO_MAXIMO: i32 = 4096;
pub const PIXELES_MAXIMOS: i64 = 4096 * 2304;
/// Lo que puede sumar lo que se guarda de las superficies de un cliente.
pub const PIXELES_POR_CLIENTE: usize = 48 << 20;
/// Profundidad máxima del árbol de subsuperficies.
const PROFUNDIDAD: u32 = 16;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Caja {
    pub x: i32,
    pub y: i32,
    pub ancho: i32,
    pub alto: i32,
}

impl Caja {
    pub const fn nueva(x: i32, y: i32, ancho: i32, alto: i32) -> Caja {
        Caja { x, y, ancho, alto }
    }

    pub fn vacia(&self) -> bool {
        self.ancho <= 0 || self.alto <= 0
    }

    pub fn derecha(&self) -> i32 {
        self.x.saturating_add(self.ancho.max(0))
    }

    pub fn abajo(&self) -> i32 {
        self.y.saturating_add(self.alto.max(0))
    }

    pub fn cruzar(&self, o: &Caja) -> Caja {
        let (x, y) = (self.x.max(o.x), self.y.max(o.y));
        let (d, a) = (self.derecha().min(o.derecha()), self.abajo().min(o.abajo()));
        Caja::nueva(x, y, d.saturating_sub(x).max(0), a.saturating_sub(y).max(0))
    }

    pub fn unir(&self, o: &Caja) -> Caja {
        if self.vacia() {
            return *o;
        }
        if o.vacia() {
            return *self;
        }
        let (x, y) = (self.x.min(o.x), self.y.min(o.y));
        Caja::nueva(x, y, self.derecha().max(o.derecha()).saturating_sub(x), self.abajo().max(o.abajo()).saturating_sub(y))
    }

    pub fn mover(&self, dx: i32, dy: i32) -> Caja {
        Caja::nueva(self.x.saturating_add(dx), self.y.saturating_add(dy), self.ancho, self.alto)
    }

    pub fn contiene(&self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.derecha() && y < self.abajo()
    }
}

/// Una `wl_region`: rectángulos que se suman y se restan, en orden.
#[derive(Clone, Default)]
pub struct Region(pub Vec<(bool, Caja)>);

impl Region {
    pub const MAXIMO: usize = 256;

    pub fn contiene(&self, x: i32, y: i32) -> bool {
        self.0.iter().rev().find(|r| r.1.contiene(x, y)).is_some_and(|r| r.0)
    }
}

/// Un `wl_shm_pool`: la memoria del descriptor. Su tamaño real lo comprueba
/// cada lectura, no lo que diga el cliente.
pub struct Almacen {
    pub memoria: Arc<Memoria>,
    pub tamano: AtomicU64,
}

/// Un formato de `wl_shm`.
pub fn bytes_por_punto(formato: u32) -> Option<u32> {
    Some(match formato {
        // ARGB8888, XRGB8888, ABGR8888, XBGR8888, ARGB2101010, XRGB2101010.
        0 | 1 | 0x3432_4241 | 0x3432_4258 | 0x3033_5241 | 0x3033_5258 => 4,
        // RGB888 y BGR888.
        0x3432_4752 | 0x3432_4742 => 3,
        // RGB565.
        0x3631_4752 => 2,
        _ => return None,
    })
}

pub const FORMATOS: [u32; 9] = [0, 1, 0x3432_4241, 0x3432_4258, 0x3432_4752, 0x3432_4742, 0x3631_4752, 0x3033_5241, 0x3033_5258];

/// A ARGB premultiplicado.
fn convertir(formato: u32, b: &[u8]) -> u32 {
    let palabra = || u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    match formato {
        0 => palabra(),
        1 => palabra() | 0xff00_0000,
        0x3432_4241 | 0x3432_4258 => {
            let p = palabra();
            let a = if formato == 0x3432_4258 { 0xff00_0000 } else { p & 0xff00_0000 };
            a | (p & 0x0000_ff00) | (p & 0x00ff_0000) >> 16 | (p & 0x0000_00ff) << 16
        }
        0x3033_5241 | 0x3033_5258 => {
            let p = palabra();
            let a = if formato == 0x3033_5258 { 255 } else { (p >> 30) * 85 };
            a << 24 | ((p >> 22) & 0xff) << 16 | ((p >> 12) & 0xff) << 8 | ((p >> 2) & 0xff)
        }
        0x3432_4752 => 0xff00_0000 | u32::from(b[2]) << 16 | u32::from(b[1]) << 8 | u32::from(b[0]),
        0x3432_4742 => 0xff00_0000 | u32::from(b[0]) << 16 | u32::from(b[1]) << 8 | u32::from(b[2]),
        _ => {
            let p = u32::from(u16::from_le_bytes([b[0], b[1]]));
            let (r, g, a) = (p >> 11, (p >> 5) & 63, p & 31);
            0xff00_0000 | (r << 3 | r >> 2) << 16 | (g << 2 | g >> 4) << 8 | (a << 3 | a >> 2)
        }
    }
}

/// Un `wl_buffer`.
pub enum Bufer {
    Compartido { almacen: Arc<Almacen>, desplazamiento: u64, ancho: i32, alto: i32, paso: u32, formato: u32 },
    /// `wp_single_pixel_buffer_manager_v1`.
    Color(u32),
}

impl Bufer {
    pub fn medidas(&self) -> (i32, i32) {
        match self {
            Bufer::Compartido { ancho, alto, .. } => (*ancho, *alto),
            Bufer::Color(_) => (1, 1),
        }
    }

    /// Copia `zona` a `destino` (de `ancho` puntos por renglón). `false` si la
    /// memoria no alcanza.
    fn copiar(&self, zona: Caja, destino: &mut [u32], ancho: usize) -> bool {
        match *self {
            Bufer::Color(c) => {
                destino.fill(c);
                true
            }
            Bufer::Compartido { ref almacen, desplazamiento, paso, formato, .. } => {
                let Some(bpp) = bytes_por_punto(formato) else { return false };
                let bpp = bpp as usize;
                let mut renglon = alloc::vec![0u8; zona.ancho as usize * bpp];
                for y in zona.y..zona.abajo() {
                    let donde = desplazamiento + u64::from(paso) * y as u64 + (zona.x as usize * bpp) as u64;
                    if almacen.memoria.leer(donde, &mut renglon).is_err() {
                        return false;
                    }
                    let desde = y as usize * ancho + zona.x as usize;
                    let Some(puntos) = destino.get_mut(desde..desde + zona.ancho as usize) else { return false };
                    for (d, o) in puntos.iter_mut().zip(renglon.chunks_exact(bpp)) {
                        *d = convertir(formato, o);
                    }
                }
                true
            }
        }
    }
}

/// Lo que se junta hasta el `commit`.
#[derive(Default)]
pub struct Pendiente {
    /// `Some(None)` = se quitó el contenido. Con el número del `wl_buffer` y el
    /// desplazamiento de `attach`.
    pub bufer: Option<Option<(u32, Arc<Bufer>)>>,
    /// Daño en coordenadas de la superficie y del búfer.
    pub dano: Caja,
    pub dano_bufer: Caja,
    pub escala: Option<i32>,
    pub transformacion: Option<u32>,
    pub entrada: Option<Option<Region>>,
    pub marcos: Vec<u32>,
    pub presentaciones: Vec<u32>,
    /// `wp_viewport`: origen en 24.8 y destino.
    pub origen: Option<Option<[i32; 4]>>,
    pub destino: Option<Option<(i32, i32)>>,
}

impl Pendiente {
    /// Junta lo de un `commit` de subsuperficie sincronizada que espera a su madre.
    pub fn absorber(&mut self, n: Pendiente) -> Option<u32> {
        let mut soltado = None;
        if n.bufer.is_some() {
            if let Some(Some((id, _))) = &self.bufer {
                soltado = Some(*id);
            }
            self.bufer = n.bufer;
        }
        self.dano = self.dano.unir(&n.dano);
        self.dano_bufer = self.dano_bufer.unir(&n.dano_bufer);
        self.escala = n.escala.or(self.escala);
        self.transformacion = n.transformacion.or(self.transformacion);
        self.entrada = n.entrada.or(self.entrada.take());
        self.origen = n.origen.or(self.origen);
        self.destino = n.destino.or(self.destino);
        self.marcos.extend(n.marcos);
        self.presentaciones.extend(n.presentaciones);
        soltado
    }
}

/// Datos de una subsuperficie.
pub struct Sub {
    pub madre: u32,
    pub x: i32,
    pub y: i32,
    /// Vale en el próximo `commit` de la madre.
    pub posicion: Option<(i32, i32)>,
    pub sincrona: bool,
    pub guardado: Option<Box<Pendiente>>,
}

pub enum Papel {
    Ninguno,
    Sub(Sub),
    Toplevel,
    Popup,
    Cursor { punta: (i32, i32) },
    Icono,
    /// Una ventana de X11 (`xwayland_shell_v1`): se casa por su número de serie.
    Xwayland { serie: u64 },
}

/// Lo de `xdg_surface`.
pub struct Xdg {
    pub objeto: u32,
    pub geometria: Option<Caja>,
    /// Ya se le mandó la primera configuración.
    pub configurada: bool,
}

pub struct Superficie {
    pub pendiente: Pendiente,
    pub pixeles: Vec<u32>,
    pub ancho_bufer: i32,
    pub alto_bufer: i32,
    pub escala: i32,
    pub transformacion: u32,
    pub origen: Option<[i32; 4]>,
    pub destino: Option<(i32, i32)>,
    pub entrada: Option<Region>,
    pub papel: Papel,
    pub xdg: Option<Xdg>,
    /// Sus subsuperficies de atrás hacia delante; el 0 es ella misma.
    pub orden: Vec<u32>,
    /// Ya se le dijo en qué salida está.
    pub en_salida: bool,
}

impl Default for Superficie {
    fn default() -> Superficie {
        Superficie {
            pendiente: Pendiente::default(),
            pixeles: Vec::new(),
            ancho_bufer: 0,
            alto_bufer: 0,
            escala: 1,
            transformacion: 0,
            origen: None,
            destino: None,
            entrada: None,
            papel: Papel::Ninguno,
            xdg: None,
            orden: alloc::vec![0],
            en_salida: false,
        }
    }
}

impl Superficie {
    pub fn con_contenido(&self) -> bool {
        !self.pixeles.is_empty()
    }

    /// El búfer ya girado.
    fn girado(&self) -> (i32, i32) {
        if self.transformacion & 1 != 0 {
            (self.alto_bufer, self.ancho_bufer)
        } else {
            (self.ancho_bufer, self.alto_bufer)
        }
    }

    /// Cuánto mide en sus propias coordenadas.
    pub fn medidas(&self) -> (i32, i32) {
        if !self.con_contenido() {
            return (0, 0);
        }
        if let Some(d) = self.destino {
            return d;
        }
        if let Some(o) = self.origen {
            return ((o[2] / 256).clamp(0, LADO_MAXIMO), (o[3] / 256).clamp(0, LADO_MAXIMO));
        }
        let (a, b) = self.girado();
        (a / self.escala.max(1), b / self.escala.max(1))
    }

    /// Aplica lo pendiente. Devuelve la zona que cambió (en sus coordenadas),
    /// el `wl_buffer` que ya se puede soltar y si cambió de medidas; `Err` si la
    /// memoria del búfer no alcanza.
    pub fn aplicar(&mut self, p: &mut Pendiente, libres: usize) -> Result<(Caja, Option<u32>, bool), ()> {
        let antes = self.medidas();
        let mut soltar = None;
        let mut entera = false;
        entera |= p.escala.is_some_and(|e| e != self.escala) || p.transformacion.is_some_and(|t| t != self.transformacion);
        self.escala = p.escala.take().unwrap_or(self.escala);
        self.transformacion = p.transformacion.take().unwrap_or(self.transformacion);
        if let Some(o) = p.origen.take() {
            entera |= o != self.origen;
            self.origen = o;
        }
        if let Some(d) = p.destino.take() {
            entera |= d != self.destino;
            self.destino = d;
        }
        if let Some(e) = p.entrada.take() {
            self.entrada = e;
        }
        let dano = core::mem::take(&mut p.dano);
        let dano_bufer = core::mem::take(&mut p.dano_bufer);
        let mut copiado = Caja::default();
        match p.bufer.take() {
            Some(Some((id, b))) => {
                let (ancho, alto) = b.medidas();
                let todo = Caja::nueva(0, 0, ancho, alto);
                let n = ancho as usize * alto as usize;
                let otra = (ancho, alto) != (self.ancho_bufer, self.alto_bufer) || self.pixeles.len() != n;
                if otra {
                    if n.saturating_sub(self.pixeles.len()) > libres {
                        return Err(());
                    }
                    let mut v = Vec::new();
                    v.try_reserve_exact(n).map_err(|_| ())?;
                    v.resize(n, 0);
                    (self.pixeles, self.ancho_bufer, self.alto_bufer) = (v, ancho, alto);
                    entera = true;
                }
                // Con giro o recorte el daño de la superficie no se traduce al
                // búfer con una cuenta: se copia entero.
                let complejo = self.transformacion != 0 || self.origen.is_some() || self.destino.is_some();
                let zona = if otra || complejo && !dano.vacia() {
                    todo
                } else {
                    let e = self.escala.max(1);
                    let d = Caja::nueva(dano.x.saturating_mul(e), dano.y.saturating_mul(e), dano.ancho.saturating_mul(e), dano.alto.saturating_mul(e));
                    d.unir(&dano_bufer).cruzar(&todo)
                };
                if !zona.vacia() && !b.copiar(zona, &mut self.pixeles, ancho as usize) {
                    return Err(());
                }
                copiado = zona;
                soltar = Some(id);
            }
            Some(None) => {
                self.pixeles = Vec::new();
                (self.ancho_bufer, self.alto_bufer) = (0, 0);
                entera = true;
            }
            None => {}
        }
        let (ancho, alto) = self.medidas();
        let todo = Caja::nueva(0, 0, ancho.max(antes.0), alto.max(antes.1));
        let complejo = self.transformacion != 0 || self.origen.is_some() || self.destino.is_some();
        let zona = if entera || complejo && !copiado.vacia() {
            todo
        } else {
            let e = self.escala.max(1);
            let (x, y) = (copiado.x / e, copiado.y / e);
            Caja::nueva(x, y, (copiado.derecha() + e - 1) / e - x, (copiado.abajo() + e - 1) / e - y).cruzar(&todo)
        };
        Ok((zona, soltar, antes != (ancho, alto)))
    }

    /// Pinta `zona` del lienzo (de `ancho` puntos por renglón) con esta
    /// superficie puesta en `(x, y)` del lienzo.
    pub fn pintar(&self, lienzo: &mut [u32], ancho: usize, zona: Caja, x: i32, y: i32) {
        let (w, h) = self.medidas();
        let dentro = Caja::nueva(x, y, w, h).cruzar(&zona);
        if dentro.vacia() || !self.con_contenido() {
            return;
        }
        let directa = self.transformacion == 0 && self.escala == 1 && self.origen.is_none() && self.destino.is_none();
        let (tw, th) = self.girado();
        let e = i64::from(self.escala.max(1));
        // La parte del búfer girado que se ve, en 1/256 de punto.
        let origen = self.origen.map_or([0, 0, i64::from(tw) * 256, i64::from(th) * 256], |o| {
            [i64::from(o[0]) * e, i64::from(o[1]) * e, i64::from(o[2]) * e, i64::from(o[3]) * e]
        });
        for fila in dentro.y..dentro.abajo() {
            let i = fila as usize * ancho + dentro.x as usize;
            let Some(destino) = lienzo.get_mut(i..i + dentro.ancho as usize) else { return };
            if directa {
                let j = (fila - y) as usize * self.ancho_bufer as usize + (dentro.x - x) as usize;
                if let Some(o) = self.pixeles.get(j..j + destino.len()) {
                    destino.iter_mut().zip(o).for_each(|(d, o)| *d = encima(*d, *o));
                }
                continue;
            }
            for (n, d) in destino.iter_mut().enumerate() {
                let (sx, sy) = (i64::from(dentro.x - x) + n as i64, i64::from(fila - y));
                let u = (origen[0] + (2 * sx + 1) * origen[2] / (2 * i64::from(w))) / 256;
                let v = (origen[1] + (2 * sy + 1) * origen[3] / (2 * i64::from(h))) / 256;
                let (u, v) = (u.clamp(0, i64::from(tw) - 1) as i32, v.clamp(0, i64::from(th) - 1) as i32);
                let (bx, by) = match self.transformacion {
                    1 => (th - 1 - v, u),
                    2 => (tw - 1 - u, th - 1 - v),
                    3 => (v, tw - 1 - u),
                    4 => (tw - 1 - u, v),
                    5 => (th - 1 - v, tw - 1 - u),
                    6 => (u, th - 1 - v),
                    7 => (v, u),
                    _ => (u, v),
                };
                let j = by as usize * self.ancho_bufer as usize + bx as usize;
                *d = encima(*d, self.pixeles.get(j).copied().unwrap_or(0));
            }
        }
    }

    pub fn acepta(&self, x: i32, y: i32) -> bool {
        let (w, h) = self.medidas();
        Caja::nueva(0, 0, w, h).contiene(x, y) && self.entrada.as_ref().is_none_or(|r| r.contiene(x, y))
    }
}

/// `o` sobre `d`, los dos premultiplicados.
fn encima(d: u32, o: u32) -> u32 {
    let a = o >> 24;
    if a == 255 || d == 0 {
        return o;
    }
    if o == 0 {
        return d;
    }
    let resto = 255 - a;
    let canal = |n: u32| (((o >> n) & 255) + (((d >> n) & 255) * resto + 127) / 255).min(255) << n;
    canal(0) | canal(8) | canal(16) | canal(24)
}

/// De premultiplicado al alfa suelto que pide el escritorio.
pub fn sin_premultiplicar(p: u32) -> u32 {
    let a = p >> 24;
    match a {
        255 => p,
        0 => 0,
        _ => {
            let canal = |n: u32| (((p >> n) & 255) * 255 / a).min(255) << n;
            a << 24 | canal(0) | canal(8) | canal(16)
        }
    }
}

/// Las superficies de un cliente.
pub type Superficies = alloc::collections::BTreeMap<u32, Superficie>;

/// Recorre el árbol de `raiz` de atrás hacia delante, con la posición de cada
/// superficie respecto a ella.
pub fn recorrer(s: &Superficies, raiz: u32, f: &mut dyn FnMut(u32, &Superficie, i32, i32)) {
    bajar(s, raiz, (0, 0), 0, f);
}

fn bajar(s: &Superficies, id: u32, en: (i32, i32), nivel: u32, f: &mut dyn FnMut(u32, &Superficie, i32, i32)) {
    let Some(sup) = s.get(&id) else { return };
    // Sin contenido no se ve ni ella ni lo que cuelga.
    if nivel > PROFUNDIDAD || !sup.con_contenido() {
        return;
    }
    for &hija in &sup.orden {
        if hija == 0 {
            f(id, sup, en.0, en.1);
        } else if let Some(Papel::Sub(sub)) = s.get(&hija).map(|h| &h.papel) {
            bajar(s, hija, (en.0.saturating_add(sub.x), en.1.saturating_add(sub.y)), nivel + 1, f);
        }
    }
}

/// La raíz del árbol de `id` y su posición respecto a ella.
pub fn raiz_de(s: &Superficies, mut id: u32) -> (u32, i32, i32) {
    let (mut x, mut y) = (0i32, 0i32);
    for _ in 0..=PROFUNDIDAD {
        match s.get(&id).map(|sup| &sup.papel) {
            Some(Papel::Sub(sub)) => {
                (x, y) = (x.saturating_add(sub.x), y.saturating_add(sub.y));
                id = sub.madre;
            }
            _ => break,
        }
    }
    (id, x, y)
}

/// La caja que ocupa todo el árbol.
pub fn extension(s: &Superficies, raiz: u32) -> Caja {
    let mut c = Caja::default();
    recorrer(s, raiz, &mut |_, sup, x, y| {
        let (w, h) = sup.medidas();
        c = c.unir(&Caja::nueva(x, y, w, h));
    });
    c
}

/// Cuenta los puntos guardados, para el tope por cliente.
pub fn guardados(s: &Superficies) -> usize {
    s.values().map(|x| x.pixeles.len()).sum()
}

/// Cambia el tamaño de un almacén (solo crece, como pide el protocolo).
pub fn crecer(a: &Almacen, nuevo: u64) {
    a.tamano.fetch_max(nuevo, Ordering::Relaxed);
}
