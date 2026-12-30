//! Los fondos de pantalla: qué toca en cada monitor y en cada espacio, las
//! imágenes (quietas, animadas o de una carpeta) y el paso de uno a otro. Leer,
//! abrir y escalar ocurre en un hilo aparte, que solo existe si hay imágenes.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

use archivos_cliente::Cliente;
use archivos_cliente::aparte::Aparte;
use aspecto::{Curva, Recursos};
use biblioteca as nv;
use dibujo::efectos::{Imagen, Sentido};
use dibujo::entero::de_grados;
use dibujo::formas::{CIRCULO, Forma};
use dibujo::transiciones::{Direccion, Transicion, mezclar_imagenes};
use dibujo::{Lienzo, Rect, mezclar};
use entorno::ajustes::{Ajustes, Objeto};
use entorno::configuracion::color;
use letras::{Lector, LectorArchivos};
use nv::Canal;
use nv::sinc::Mutex;

use crate::animaciones::Animacion;
use crate::compositor::Compositor;
use crate::efectos::Pinta;

/// Lo que ocupa como mucho una imagen animada ya acomodada a la pantalla.
const TOPE_ANIMADA: usize = 256 << 20;
/// Y lo guardado que nadie está mostrando.
const TOPE_GUARDADO: usize = 64 << 20;
/// Imágenes de una carpeta y niveles de carpetas dentro de ella.
const MAX_IMAGENES: usize = 4096;
const MAX_NIVELES: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ajuste {
    Cubrir,
    Contener,
    Estirar,
    Repetir,
    Centrar,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Orden {
    Normal,
    Azar,
    Baraja,
    Ascendente,
    Descendente,
    Nuevas,
    Viejas,
}

#[derive(Clone, Debug, PartialEq)]
enum Que {
    /// Un color, o dos de arriba abajo.
    Liso(u32, Option<u32>),
    Pinta(Pinta),
    Imagen { ruta: String, ajuste: Ajuste, relleno: u32, orden: Orden, subcarpetas: bool, animar: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pausa {
    Nunca,
    Completa,
    Maximizada,
    Activa,
}

/// Cómo se pasa de uno a otro.
#[derive(Clone, Debug)]
struct Paso {
    tipo: String,
    ns: u64,
    curva: Option<Rc<Curva>>,
    /// En milésimas de la pantalla.
    punto: (i32, i32),
    angulo: i32,
    crestas: i32,
    alto: i32,
    /// Lo menos entre dos cuadros.
    cada: u64,
    suave: i32,
}

#[derive(Clone, Debug)]
struct Regla {
    monitores: Vec<String>,
    espacios: Vec<String>,
    que: Que,
    cada: u64,
    /// En centésimas.
    velocidad: u64,
    pausar: Pausa,
    pausar_con: Vec<String>,
    soltar: bool,
    paso: Paso,
}

/// Con qué se reconoce una imagen ya acomodada.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Clave {
    ruta: String,
    ancho: u32,
    alto: u32,
    ajuste: Ajuste,
    relleno: u32,
    animar: bool,
}

/// Una imagen acomodada a su pantalla, opaca. Las animadas que no caben se guardan
/// `por` veces más chicas.
struct Puesta {
    clave: Clave,
    por: u32,
    cuadros: Vec<(Vec<u32>, u32)>,
}

impl Puesta {
    fn bytes(&self) -> usize {
        self.cuadros.iter().map(|c| c.0.len() * 4).sum()
    }
}

/// Lo que el hilo contesta.
enum Hecho {
    Lista { pedido: u64, rutas: Vec<String> },
    Imagen { clave: Clave, puesta: Result<Puesta, String> },
    /// Una forma del puntero: su nombre, 64×64 puntos y el que señala.
    Puntero { nombre: String, imagen: Result<(Vec<u32>, (u32, u32)), String> },
}

struct Viene {
    de: Vec<u32>,
    a: Vec<u32>,
    como: Transicion,
    inicio: u64,
    ultimo: u64,
}

/// Lo que se ve en una pantalla.
#[derive(Default)]
struct Lugar {
    regla: Option<Regla>,
    lista: Vec<String>,
    cual: usize,
    /// Cuándo toca otra (0 = nunca).
    cambia: u64,
    /// La lista que se espera.
    pedido: u64,
    pedida: Option<Clave>,
    puesta: Option<Rc<Puesta>>,
    /// Ya se vio algo: el primero no lleva transición.
    visto: bool,
    viene: Option<Viene>,
    cuadro: usize,
    /// Cuándo entró ese cuadro.
    desde: u64,
    soltada: bool,
    parada: bool,
    /// El compositor puso otro fondo encima.
    repintar: bool,
}

/// El hilo y por dónde contesta.
struct Obrero {
    aparte: Aparte,
    hechos: Arc<Mutex<Vec<Hecho>>>,
    casa: String,
    /// Despierta al escritorio.
    canal: Canal,
    avisa: Arc<Canal>,
}

/// Lo que hay que saber de una pantalla para elegir y mover su fondo.
pub struct Donde<'a> {
    pub vista: usize,
    pub nombre: &'a str,
    pub espacio: &'a str,
    pub desenfocar: bool,
    /// Ventanas a la vista: alguna completa, alguna maximizada, alguna.
    pub tapado: (bool, bool, bool),
    /// Si está abierto ese programa.
    pub abierto: &'a dyn Fn(&str) -> bool,
}

#[derive(Default)]
pub struct Fondos {
    reglas: Vec<Regla>,
    /// La ruta puesta a mano, que manda sobre las reglas.
    a_mano: Option<String>,
    pausados: bool,
    lugares: Vec<Lugar>,
    guardadas: Vec<Rc<Puesta>>,
    obrero: Option<Obrero>,
    pedidos: u64,
    punteros: Vec<(String, Vec<u32>, (u32, u32))>,
    pub problemas: Vec<String>,
}

fn lista(o: &Objeto<'_>, clave: &str) -> Vec<String> {
    o.texto(clave).unwrap_or("").split(',').map(str::trim).filter(|t| !t.is_empty()).map(String::from).collect()
}

/// Un número de 0 a `tope`.
fn azar(tope: usize) -> usize {
    let mut b = [0u8; 4];
    if nv::llamada::azar_obtener(&mut b).is_err() {
        b = (nv::tiempo::Instante::ahora().como_ns() as u32 / 1000).to_le_bytes();
    }
    u32::from_le_bytes(b) as usize % tope.max(1)
}

/// `~` y lo relativo, desde la carpeta de la persona.
pub fn ruta_entera(ruta: &str, casa: &str) -> String {
    let ruta = ruta.trim();
    if ruta.starts_with('/') {
        return ruta.trim_end_matches('/').to_string();
    }
    let resto = ruta.strip_prefix('~').unwrap_or(ruta).trim_matches('/');
    format!("{}/{}", casa.trim_end_matches('/'), resto)
}

impl Regla {
    fn leer(a: &Ajustes, nombre: &str, de_siempre: &Option<Rc<Animacion>>, recursos: &mut Recursos, problemas: &mut Vec<String>) -> Regla {
        let o = a.objeto("fondo", nombre, "");
        let t = |clave: &str| o.texto(clave).unwrap_or("").trim();
        let numero = |clave: &str, fabrica: i64, menor: i64, mayor: i64| {
            t(clave).parse::<i64>().unwrap_or(fabrica).clamp(menor, mayor)
        };
        let tinte = |clave: &str, fabrica: u32| color(t(clave)).unwrap_or(fabrica) | 0xff00_0000;
        let (uno, dos) = (tinte("color_1", 0xff1b_1f3b), tinte("color_2", 0xff0b_0d17));
        let mut quejarse = |clave: &str, que: &str| {
            let donde = if nombre.is_empty() { String::from("fondo") } else { format!("fondo.{}", nombre) };
            problemas.push(format!("{}.{}: {}", donde, clave, que));
        };
        let que = match t("tipo") {
            "color" => Que::Liso(uno, None),
            "pintura" => match Pinta::leer(t("pintura")) {
                Ok(p) => Que::Pinta(p),
                Err(e) => {
                    quejarse("pintura", &e);
                    Que::Liso(uno, Some(dos))
                }
            },
            "imagen" if t("ruta").is_empty() => {
                quejarse("ruta", "falta qué imagen o qué carpeta");
                Que::Liso(uno, Some(dos))
            }
            "imagen" => Que::Imagen {
                ruta: String::from(t("ruta")),
                ajuste: match t("ajuste") {
                    "contener" => Ajuste::Contener,
                    "estirar" => Ajuste::Estirar,
                    "repetir" => Ajuste::Repetir,
                    "centrar" => Ajuste::Centrar,
                    _ => Ajuste::Cubrir,
                },
                relleno: tinte("relleno", 0xff00_0000),
                orden: match t("orden") {
                    "azar" => Orden::Azar,
                    "baraja" => Orden::Baraja,
                    "ascendente" => Orden::Ascendente,
                    "descendente" => Orden::Descendente,
                    "nuevas" => Orden::Nuevas,
                    "viejas" => Orden::Viejas,
                    _ => Orden::Normal,
                },
                subcarpetas: t("subcarpetas") == "si",
                animar: t("animar") != "no",
            },
            _ => Que::Liso(uno, Some(dos)),
        };
        let mut curva = de_siempre.as_ref().map(|a| a.curva.clone());
        if !t("transicion_curva").is_empty() {
            match recursos.curva(t("transicion_curva")) {
                Ok(c) => curva = Some(c),
                Err(e) => quejarse("transicion_curva", &e),
            }
        }
        let ns = match t("transicion_ms").parse::<u64>() {
            Ok(ms) => ms.min(60_000) * 1_000_000,
            Err(_) => de_siempre.as_ref().map_or(0, |a| a.ns),
        };
        let mut punto = t("transicion_posicion").split_whitespace().map(|v| v.trim_end_matches('%').parse::<i32>().unwrap_or(50).clamp(0, 100) * 10);
        let punto = (punto.next().unwrap_or(500), punto.next().unwrap_or(500));
        let cuadros = numero("transicion_cuadros", 0, 0, 1000) as u64;
        Regla {
            monitores: lista(&o, "monitores"),
            espacios: lista(&o, "espacios"),
            que,
            cada: numero("cada", 30, 0, 604_800) as u64 * 1_000_000_000,
            velocidad: (o.milesimas("velocidad", 1000).clamp(0, 10_000) / 10) as u64,
            pausar: match t("pausar") {
                "nunca" => Pausa::Nunca,
                "maximizada" => Pausa::Maximizada,
                "activa" => Pausa::Activa,
                _ => Pausa::Completa,
            },
            pausar_con: lista(&o, "pausar_con"),
            soltar: t("soltar_al_pausar") == "si",
            paso: Paso {
                tipo: String::from(t("transicion")),
                ns,
                curva,
                punto,
                angulo: de_grados(numero("transicion_angulo", 90, 0, 360) * 100),
                crestas: numero("transicion_crestas", 5, 1, 64) as i32,
                alto: numero("transicion_alto", 5, 0, 50) as i32 * 10,
                cada: if cuadros == 0 { 0 } else { 1_000_000_000 / cuadros },
                suave: (numero("transicion_suavidad", 3, 0, 100) * 65536 / 100) as i32,
            },
        }
    }

    fn casa(&self, d: &Donde<'_>) -> bool {
        let numero = (d.vista + 1).to_string();
        let este = |m: &String| m.eq_ignore_ascii_case(d.nombre) || *m == numero || (d.vista == 0 && m == "principal");
        (self.monitores.is_empty() || self.monitores.iter().any(este))
            && (self.espacios.is_empty() || self.espacios.iter().any(|e| e.eq_ignore_ascii_case(d.espacio)))
    }
}

impl Paso {
    /// La que toca esta vez; `None`, de golpe.
    fn elegir(&self) -> Option<Transicion> {
        if self.ns == 0 {
            return None;
        }
        let barrer = |grados: i64| Transicion::Barrido { angulo: de_grados(grados * 100) };
        let (x, y) = self.punto;
        let onda = Transicion::Onda { angulo: self.angulo, crestas: self.crestas, alto: self.alto };
        let al_azar = || {
            let (x, y) = (azar(1001) as i32, azar(1001) as i32);
            if azar(2) == 0 { Transicion::Crecer { x, y } } else { Transicion::Encoger { x, y } }
        };
        Some(match self.tipo.as_str() {
            "fundido" => Transicion::Fundido,
            "izquierda" => barrer(270),
            "derecha" => barrer(90),
            "arriba" => barrer(0),
            "abajo" => barrer(180),
            "barrido" => Transicion::Barrido { angulo: self.angulo },
            "onda" => onda,
            "crecer" => Transicion::Crecer { x, y },
            "centro" => Transicion::Crecer { x: 500, y: 500 },
            "encoger" => Transicion::Encoger { x, y },
            "cualquiera" => al_azar(),
            "azar" => match azar(6) {
                0 => Transicion::Fundido,
                1 => Transicion::Barrido { angulo: azar(65536) as i32 },
                2 => Transicion::Onda { angulo: azar(65536) as i32, crestas: self.crestas, alto: self.alto },
                3 => Transicion::Pixeles,
                _ => al_azar(),
            },
            "empujar_izquierda" => Transicion::Deslizar(Direccion::Izquierda),
            "empujar_derecha" => Transicion::Deslizar(Direccion::Derecha),
            "empujar_arriba" => Transicion::Deslizar(Direccion::Arriba),
            "empujar_abajo" => Transicion::Deslizar(Direccion::Abajo),
            "pixeles" => Transicion::Pixeles,
            _ => return None,
        })
    }
}

/// Pinta en el fondo un color, un degradado o el cuadro `n` de una imagen.
fn pintar(l: &mut Lienzo<'_>, que: &Que, puesta: Option<&Puesta>, n: usize) {
    let todo = l.todo();
    match que {
        Que::Liso(uno, None) => l.poner(todo, *uno),
        Que::Liso(uno, Some(dos)) => l.degradado(todo, *uno, *dos, Sentido::Vertical),
        Que::Pinta(p) => {
            l.poner(todo, 0xff00_0000);
            Forma::nueva(todo, [0; 4], CIRCULO).llenar(l, &p.tinta(todo, 0), 255);
        }
        Que::Imagen { .. } => {
            let Some((p, cuadro)) = puesta.and_then(|p| Some((p, &p.cuadros.get(n)?.0))) else { return };
            let por = p.por.max(1) as usize;
            let ancho = (p.clave.ancho as usize).div_ceil(por);
            for y in 0..todo.alto {
                let fila = y as usize / por * ancho;
                let Some(de) = cuadro.get(fila..fila + ancho) else { continue };
                let Some((_, a)) = l.renglon(y, 0, todo.ancho) else { continue };
                if por == 1 {
                    let n = a.len().min(de.len());
                    a[..n].copy_from_slice(&de[..n]);
                } else {
                    a.iter_mut().enumerate().for_each(|(x, d)| *d = de[(x / por).min(ancho - 1)]);
                }
            }
        }
    }
}

impl Fondos {
    /// Lee `[fondo]` y sus objetos. `animacion`, la de `[animacion.fondo]`.
    pub fn configurar(&mut self, a: &Ajustes, animacion: Option<Rc<Animacion>>, recursos: &mut Recursos) {
        self.reglas.clear();
        self.a_mano = None;
        for nombre in core::iter::once("").chain(a.objetos("fondo")) {
            let mut r = Regla::leer(a, nombre, &animacion, recursos, &mut self.problemas);
            if nombre.is_empty() {
                (r.monitores, r.espacios) = (Vec::new(), Vec::new());
            }
            self.reglas.push(r);
        }
    }

    /// El compositor se vistió de nuevo: hay que volver a pintar lo que se veía.
    pub fn repintar(&mut self) {
        self.lugares.iter_mut().for_each(|l| l.repintar = true);
    }

    /// Si hay algo que mirar en cada vuelta.
    pub fn activos(&self) -> bool {
        !(self.lugares.is_empty() && self.de_fabrica())
    }

    /// Solo hay colores o degradados iguales en todas partes: lo que ya pintó el compositor.
    fn de_fabrica(&self) -> bool {
        self.a_mano.is_none() && self.reglas.len() <= 1 && self.reglas.iter().all(|r| matches!(r.que, Que::Liso(..)))
    }

    /// Pone en marcha el hilo. Lo que se le pide antes no se cumple.
    pub fn lanzar(&mut self, archivos: Canal, casa: &str) {
        let hacer = || -> Result<Obrero, nv::Error> {
            let (canal, suyo) = Canal::crear()?;
            Ok(Obrero {
                aparte: Aparte::lanzar("fondos", Cliente::nuevo(archivos))?,
                hechos: Arc::new(Mutex::new(Vec::new())),
                casa: String::from(casa),
                canal,
                avisa: Arc::new(suyo),
            })
        };
        match hacer() {
            Ok(o) => self.obrero = Some(o),
            Err(e) => self.problemas.push(format!("no se podrán abrir imágenes de fondo: {}", e.nombre())),
        }
    }

    /// Si las reglas piden imágenes.
    pub fn con_imagenes(&self) -> bool {
        self.a_mano.is_some() || self.reglas.iter().any(|r| matches!(r.que, Que::Imagen { .. }))
    }

    /// Suelta el hilo: termina con lo que tenía y se va.
    pub fn soltar(&mut self) {
        self.obrero = None;
    }

    pub fn canal(&self) -> Option<&Canal> {
        self.obrero.as_ref().map(|o| &o.canal)
    }

    /// Manda una tarea al hilo; su respuesta llega por `recoger`.
    fn pedir(&self, tarea: impl FnOnce(&Cliente, &str) -> Hecho + Send + 'static) {
        let Some(o) = &self.obrero else { return };
        let (hechos, avisa, casa) = (o.hechos.clone(), o.avisa.clone(), o.casa.clone());
        o.aparte.hacer(move |c| {
            let hecho = tarea(c, &casa);
            hechos.tomar().push(hecho);
            // Lleno ya despierta igual.
            let _ = avisa.escribir(&[1]);
        });
    }

    /// Pide la imagen de una forma del puntero, a lo que mida o a `alto`.
    pub fn pedir_puntero(&self, nombre: &str, ruta: &str, punta: (u32, u32), alto: Option<u32>) {
        let (nombre, ruta) = (String::from(nombre), String::from(ruta));
        self.pedir(move |c, casa| {
            let imagen = abrir_puntero(c, &ruta_entera(&ruta, casa), punta, alto);
            Hecho::Puntero { nombre, imagen }
        });
    }

    /// Las imágenes del puntero que llegaron.
    pub fn punteros(&mut self) -> Vec<(String, Vec<u32>, (u32, u32))> {
        core::mem::take(&mut self.punteros)
    }

    /// Lo que el hilo terminó. `false` si no había dicho nada.
    pub fn recoger(&mut self, ahora: u64) -> bool {
        let Some(o) = &self.obrero else { return false };
        let mut avisado = false;
        while o.canal.leer().is_ok() {
            avisado = true;
        }
        let hechos = core::mem::take(&mut *o.hechos.tomar());
        if hechos.is_empty() {
            return avisado;
        }
        for h in hechos {
            match h {
                Hecho::Lista { pedido, rutas } => {
                    for l in self.lugares.iter_mut().filter(|l| l.pedido == pedido) {
                        l.pedido = 0;
                        if rutas.is_empty() {
                            self.problemas.push(String::from("fondo: ahí no hay ninguna imagen que se pueda abrir"));
                        }
                        // La misma carpeta leída otra vez: se sigue por donde iba.
                        let de_nuevo = l.lista.is_empty();
                        l.lista.clone_from(&rutas);
                        if de_nuevo {
                            l.cual = 0;
                            l.cambia = ahora.max(1);
                        } else if l.cual >= l.lista.len() {
                            l.cual = 0;
                        }
                    }
                }
                Hecho::Imagen { clave, puesta } => match puesta {
                    Ok(p) => self.guardadas.push(Rc::new(p)),
                    Err(e) => {
                        self.problemas.push(format!("fondo: {}: {}", clave.ruta, e));
                        for l in self.lugares.iter_mut().filter(|l| l.pedida.as_ref() == Some(&clave)) {
                            // Se sigue con la que venga detrás, sin volver a esta.
                            l.pedida = None;
                            l.lista.retain(|r| *r != clave.ruta);
                            l.cual = if l.lista.is_empty() { 0 } else { l.cual % l.lista.len() };
                            l.cambia = if l.lista.is_empty() { 0 } else { ahora.max(1) };
                        }
                    }
                },
                Hecho::Puntero { nombre, imagen } => match imagen {
                    Ok((p, punta)) => self.punteros.push((nombre, p, punta)),
                    Err(e) => self.problemas.push(format!("forma.{}.imagen: {}", nombre, e)),
                },
            }
        }
        true
    }

    /// Suelta lo guardado que nadie muestra, de lo más viejo a lo más nuevo.
    fn aligerar(&mut self) {
        let suelto = |p: &Rc<Puesta>| Rc::strong_count(p) == 1;
        let mut total: usize = self.guardadas.iter().filter(|p| suelto(p)).map(|p| p.bytes()).sum();
        self.guardadas.retain(|p| {
            if total <= TOPE_GUARDADO || !suelto(p) {
                return true;
            }
            total -= p.bytes();
            false
        });
    }

    /// Pone al día el fondo de una pantalla: qué toca, el cambio de imagen, la
    /// transición y las animadas. `true` si cambió y hay que mostrarlo.
    pub fn mirar(&mut self, d: &Donde<'_>, c: &mut Compositor, ahora: u64) -> bool {
        if !self.activos() {
            return false;
        }
        while self.lugares.len() <= d.vista {
            self.lugares.push(Lugar::default());
        }
        let mut l = core::mem::take(&mut self.lugares[d.vista]);
        let cambio = self.mirar_uno(&mut l, d, c, ahora);
        self.lugares[d.vista] = l;
        cambio
    }

    /// Ya no hay más pantallas que esas.
    pub fn cuantas(&mut self, n: usize) {
        self.lugares.truncate(n);
        // Todo volvió a ser liso y ya está pintado: no se guarda nada.
        if self.de_fabrica() && self.lugares.iter().all(|l| l.regla.is_some() && l.viene.is_none()) {
            (self.lugares, self.guardadas) = (Vec::new(), Vec::new());
        }
        self.aligerar();
    }

    fn mirar_uno(&mut self, l: &mut Lugar, d: &Donde<'_>, c: &mut Compositor, ahora: u64) -> bool {
        let Some(toca) = self.reglas.iter().rposition(|r| r.casa(d)) else { return false };
        let regla = &self.reglas[toca];
        // Lo puesto a mano es la misma regla con otra ruta.
        let que = match (&self.a_mano, &regla.que) {
            (None, que) => que.clone(),
            (Some(ruta), Que::Imagen { ajuste, relleno, orden, subcarpetas, animar, .. }) => Que::Imagen {
                ruta: ruta.clone(),
                ajuste: *ajuste,
                relleno: *relleno,
                orden: *orden,
                subcarpetas: *subcarpetas,
                animar: *animar,
            },
            (Some(ruta), _) => Que::Imagen {
                ruta: ruta.clone(),
                ajuste: Ajuste::Cubrir,
                relleno: 0xff00_0000,
                orden: Orden::Normal,
                subcarpetas: false,
                animar: true,
            },
        };
        let tamano = (c.ancho as u32, c.alto as u32);
        let mut cambio = false;
        let igual = l.regla.as_ref().is_some_and(|r| r.que == que);
        // Primero lo que se veía: de ahí sale el paso a lo nuevo.
        if core::mem::take(&mut l.repintar)
            && let Some(de) = l.regla.as_ref().map(|r| &r.que)
            && !(matches!(de, Que::Imagen { .. }) && l.puesta.as_ref().is_none_or(|p| (p.clave.ancho, p.clave.alto) != tamano))
        {
            let (puesta, n) = (l.puesta.as_deref(), l.cuadro);
            c.cambiar_fondo(d.desenfocar, |l| pintar(l, de, puesta, n));
            cambio = true;
        }
        if !igual {
            (l.lista, l.cual, l.cambia, l.pedida) = (Vec::new(), 0, 0, None);
            l.viene = None;
            if let Que::Imagen { ruta, orden, subcarpetas, .. } = &que {
                self.pedidos += 1;
                l.pedido = self.pedidos;
                self.pedir_lista(l.pedido, ruta, *orden, *subcarpetas);
            } else {
                l.pedido = 0;
                l.puesta = None;
                l.cuadro = 0;
                cambio |= self.cambiar(l, &regla.paso, &que, None, d, c, ahora);
            }
        }
        if !igual {
            l.regla = Some(Regla { que: que.clone(), ..regla.clone() });
        } else if let Some(r) = &mut l.regla {
            // Lo que no obliga a empezar de nuevo.
            r.paso.clone_from(&regla.paso);
        }
        let Que::Imagen { ruta, ajuste, relleno, orden, subcarpetas, animar } = &que else {
            return cambio | self.avanzar_paso(l, &regla.paso, d, c, ahora);
        };

        // Toca otra imagen de la carpeta, o la primera.
        if l.cambia != 0 && ahora >= l.cambia && !l.lista.is_empty() && (!self.pausados || l.cambia == 1 || l.puesta.is_none()) {
            let primera = l.pedida.is_none();
            if !primera && l.lista.len() > 1 {
                if *orden == Orden::Azar {
                    // Cualquiera menos la que está.
                    l.cual = (l.cual + 1 + azar(l.lista.len() - 1)) % l.lista.len();
                } else {
                    l.cual += 1;
                    if l.cual >= l.lista.len() {
                        l.cual = 0;
                        // Otra vuelta: puede haber imágenes nuevas, y la baraja se corta.
                        self.pedidos += 1;
                        l.pedido = self.pedidos;
                        self.pedir_lista(l.pedido, ruta, *orden, *subcarpetas);
                    }
                }
            }
            l.pedida = Some(self.clave(&l.lista[l.cual], tamano, *ajuste, *relleno, *animar));
            self.pedir_imagen(l.pedida.as_ref());
            l.cambia = if regla.cada == 0 || l.lista.len() < 2 { 0 } else { ahora + regla.cada };
        }
        // La pantalla mide otra cosa.
        if let Some(k) = &mut l.pedida
            && (k.ancho, k.alto) != tamano
        {
            (k.ancho, k.alto) = tamano;
            self.pedir_imagen(l.pedida.as_ref());
        }
        // Llegó la que se esperaba.
        let falta = !l.soltada && l.pedida.is_some() && l.puesta.as_ref().map(|p| &p.clave) != l.pedida.as_ref();
        if falta && let Some(p) = self.guardadas.iter().find(|p| Some(&p.clave) == l.pedida.as_ref()).cloned() {
            (l.cuadro, l.desde) = (0, ahora);
            cambio |= self.cambiar(l, &regla.paso, &que, Some(&p), d, c, ahora);
            l.puesta = Some(p);
        }
        cambio |= self.avanzar_paso(l, &regla.paso, d, c, ahora);

        // Las animadas.
        let parada = self.pausados
            || match regla.pausar {
                Pausa::Nunca => false,
                Pausa::Completa => d.tapado.0,
                Pausa::Maximizada => d.tapado.0 || d.tapado.1,
                Pausa::Activa => d.tapado.2,
            }
            || regla.pausar_con.iter().any(|p| (d.abierto)(p));
        l.parada = parada;
        if parada {
            l.desde = ahora;
            if regla.soltar && l.viene.is_none() && l.puesta.as_ref().is_some_and(|p| p.cuadros.len() > 1) {
                let p = l.puesta.take();
                (l.soltada, l.cuadro) = (true, 0);
                self.guardadas.retain(|g| !p.as_ref().is_some_and(|p| Rc::ptr_eq(p, g)));
            }
            return cambio;
        }
        if core::mem::take(&mut l.soltada) {
            self.pedir_imagen(l.pedida.as_ref());
        }
        if l.viene.is_none()
            && regla.velocidad != 0
            && let Some(p) = l.puesta.clone().filter(|p| p.cuadros.len() > 1)
        {
            let antes = l.cuadro;
            // Tras un rato sin mirar no se recorren todos los que faltaron.
            for _ in 0..p.cuadros.len() {
                let dura = dura(&p, l.cuadro, regla.velocidad);
                if ahora.saturating_sub(l.desde) < dura {
                    break;
                }
                l.desde += dura;
                l.cuadro = (l.cuadro + 1) % p.cuadros.len();
            }
            if ahora.saturating_sub(l.desde) > 1_000_000_000 {
                l.desde = ahora;
            }
            if l.cuadro != antes {
                let n = l.cuadro;
                c.cambiar_fondo(d.desenfocar, |l| pintar(l, &que, Some(&p), n));
                cambio = true;
            }
        }
        cambio
    }

    /// Cuándo hay que volver a mirar (ns), si algo está en marcha; `ahora` mismo si es
    /// una transición.
    pub fn plazo(&self, ahora: u64) -> Option<u64> {
        let mut antes: Option<u64> = None;
        for l in &self.lugares {
            let Some(r) = &l.regla else { continue };
            let mut poner = |t: u64| antes = Some(antes.map_or(t, |a| a.min(t)));
            if let Some(v) = &l.viene {
                poner((v.ultimo + r.paso.cada).max(ahora));
                continue;
            }
            if let Some(p) = l.puesta.as_ref().filter(|p| p.cuadros.len() > 1 && r.velocidad != 0 && !l.parada) {
                poner(l.desde + dura(p, l.cuadro, r.velocidad));
            }
            if l.cambia != 0 && !self.pausados && !l.lista.is_empty() {
                poner(l.cambia);
            }
        }
        antes
    }

    fn clave(&self, ruta: &str, (ancho, alto): (u32, u32), ajuste: Ajuste, relleno: u32, animar: bool) -> Clave {
        Clave { ruta: String::from(ruta), ancho, alto, ajuste, relleno, animar }
    }

    fn pedir_lista(&self, pedido: u64, ruta: &str, orden: Orden, subcarpetas: bool) {
        let ruta = String::from(ruta);
        self.pedir(move |c, casa| Hecho::Lista { pedido, rutas: listar(c, &ruta_entera(&ruta, casa), orden, subcarpetas) });
    }

    fn pedir_imagen(&self, clave: Option<&Clave>) {
        let Some(clave) = clave.filter(|k| !self.guardadas.iter().any(|p| p.clave == **k)).cloned() else { return };
        self.pedir(move |c, _| Hecho::Imagen { puesta: abrir(c, &clave), clave });
    }

    /// Pone lo nuevo, de golpe o empezando la transición. `true` si ya cambió.
    fn cambiar(&self, l: &mut Lugar, paso: &Paso, que: &Que, puesta: Option<&Rc<Puesta>>, d: &Donde<'_>, c: &mut Compositor, ahora: u64) -> bool {
        let como = if core::mem::replace(&mut l.visto, true) { paso.elegir() } else { None };
        let puesta = puesta.map(|p| &**p);
        if let Some(como) = como {
            let n = c.fondo().len();
            let (mut de, mut a) = (Vec::new(), Vec::new());
            if de.try_reserve_exact(n).is_ok() && a.try_reserve_exact(n).is_ok() {
                de.extend_from_slice(c.fondo());
                a.resize(n, 0xff00_0000);
                if let Some(mut l) = Lienzo::nuevo(&mut a, c.ancho as u32, c.alto as u32, c.ancho as usize) {
                    pintar(&mut l, que, puesta, 0);
                }
                l.viene = Some(Viene { de, a, como, inicio: ahora, ultimo: 0 });
                return false;
            }
        }
        l.viene = None;
        c.cambiar_fondo(d.desenfocar, |l| pintar(l, que, puesta, 0));
        true
    }

    fn avanzar_paso(&self, l: &mut Lugar, paso: &Paso, d: &Donde<'_>, c: &mut Compositor, ahora: u64) -> bool {
        let Some(v) = &mut l.viene else { return false };
        let van = ahora.saturating_sub(v.inicio);
        let (ancho, alto) = (c.ancho as u32, c.alto as u32);
        let termina = van >= paso.ns || v.a.len() != ancho as usize * alto as usize;
        if !termina && v.ultimo != 0 && ahora < v.ultimo + paso.cada {
            return false;
        }
        v.ultimo = ahora;
        let t = (u128::from(van.min(paso.ns)) * 65536 / u128::from(paso.ns.max(1))) as u32;
        let t = if termina { 65536 } else { paso.curva.as_ref().map_or(t as i32, |c| c.valor(t)).clamp(0, 65536) as u32 };
        let (de, a) = (Imagen::nueva(&v.de, ancho, alto, ancho as usize), Imagen::nueva(&v.a, ancho, alto, ancho as usize));
        if let (Some(de), Some(a)) = (de, a) {
            c.cambiar_fondo(d.desenfocar, |l| {
                let todo = l.todo();
                if termina {
                    l.imagen(0, 0, &a, 255);
                } else {
                    mezclar_imagenes(l, todo, &de, &a, t, v.como, paso.suave);
                }
            });
        }
        if termina {
            l.viene = None;
            l.desde = ahora;
        }
        true
    }

    // --- Lo que se le manda ----------------------------------------------------------------

    /// La imagen que sigue o la de antes, en todas las pantallas con carpeta.
    pub fn pasar(&mut self, atras: bool) {
        for l in self.lugares.iter_mut().filter(|l| l.lista.len() > 1 && l.pedida.is_some()) {
            if atras {
                // Al tocar otra se suma uno.
                l.cual = (l.cual + l.lista.len() - 2) % l.lista.len();
            }
            l.cambia = 1;
        }
    }

    pub fn poner(&mut self, ruta: Option<&str>) {
        self.a_mano = ruta.map(String::from);
        // Al volver a lo liso hay que pintarlo.
        if self.lugares.is_empty() {
            self.lugares.push(Lugar { visto: true, ..Lugar::default() });
        }
    }

    /// `true` si quedaron en pausa.
    pub fn pausar(&mut self) -> bool {
        self.pausados = !self.pausados;
        self.pausados
    }

    /// Qué se ve en cada pantalla.
    pub fn cuales(&self) -> Vec<String> {
        let uno = |l: &Lugar| match (&l.puesta, l.regla.as_ref().map(|r| &r.que)) {
            (Some(p), _) => p.clave.ruta.clone(),
            (None, Some(Que::Imagen { ruta, .. })) => format!("{} (abriéndose)", ruta),
            _ => String::from("un color o un degradado"),
        };
        self.lugares.iter().map(uno).collect()
    }
}

/// Lo que dura ese cuadro, en ns.
fn dura(p: &Puesta, cuadro: usize, velocidad: u64) -> u64 {
    let ms = p.cuadros.get(cuadro).map_or(100, |c| u64::from(c.1.clamp(10, 600_000)));
    ms * 1_000_000 * 100 / velocidad.max(1)
}

// --- En el hilo ---------------------------------------------------------------------------------

fn lector(c: &Cliente) -> Option<LectorArchivos> {
    let canal = c.canal().manija().duplicar_igual().map(Canal::desde_manija).ok()?;
    Some(LectorArchivos { cliente: Cliente::nuevo(canal), casa: String::new() })
}

fn es_imagen(nombre: &str) -> bool {
    let fin = nombre.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    matches!(fin.as_str(), "png" | "apng" | "jpg" | "jpeg" | "jfif" | "gif" | "webp" | "bmp" | "svg")
}

/// Las imágenes de una carpeta, en su orden; de un archivo, él solo.
fn listar(c: &Cliente, ruta: &str, orden: Orden, subcarpetas: bool) -> Vec<String> {
    let Some(lector) = lector(c) else { return Vec::new() };
    let mut rutas = Vec::new();
    let mut carpetas = alloc::vec![(String::from(ruta), 0)];
    let mut hay = false;
    while let Some((carpeta, nivel)) = carpetas.pop() {
        for n in lector.listar(&carpeta) {
            hay = true;
            if let Some(n) = n.strip_suffix('/') {
                if subcarpetas && nivel < MAX_NIVELES && !n.starts_with('.') {
                    carpetas.push((format!("{}/{}", carpeta, n), nivel + 1));
                }
            } else if es_imagen(&n) && rutas.len() < MAX_IMAGENES {
                rutas.push(format!("{}/{}", carpeta, n));
            }
        }
    }
    if !hay && c.atributos(ruta).is_ok() {
        return alloc::vec![String::from(ruta)];
    }
    match orden {
        Orden::Normal | Orden::Azar => {}
        Orden::Ascendente => rutas.sort(),
        Orden::Descendente => rutas.sort_by(|a, b| b.cmp(a)),
        Orden::Baraja => {
            for i in (1..rutas.len()).rev() {
                rutas.swap(i, azar(i + 1));
            }
        }
        Orden::Nuevas | Orden::Viejas => {
            let de = |r: &str| c.atributos(r).map_or((0, 0), |a| (a.modificacion.segundos, a.modificacion.nanosegundos));
            let mut con: Vec<_> = rutas.into_iter().map(|r| (de(&r), r)).collect();
            con.sort();
            if orden == Orden::Nuevas {
                con.reverse();
            }
            return con.into_iter().map(|x| x.1).collect();
        }
    }
    rutas
}

/// Los píxeles con una sola superficie de `ancho` × `alto`, opacos.
fn acomodar(origen: &[u32], (ow, oh): (u32, u32), (ancho, alto): (u32, u32), k: &Clave, por: u32) -> Option<Vec<u32>> {
    let n = ancho as usize * alto as usize;
    let mut salida = Vec::new();
    salida.try_reserve_exact(n).ok()?;
    salida.resize(n, k.relleno | 0xff00_0000);
    // Lo que mide ya puesta, en puntos de la salida.
    let a_lo = |num: u64, den: u64, v: u32| (u64::from(v) * num).div_ceil(den.max(1)).clamp(1, 16_384) as u32;
    let (nw, nh) = match k.ajuste {
        Ajuste::Estirar => (ancho, alto),
        Ajuste::Repetir | Ajuste::Centrar => ((ow / por).max(1), (oh / por).max(1)),
        Ajuste::Cubrir | Ajuste::Contener => {
            let por_ancho = u64::from(ancho) * u64::from(oh) >= u64::from(alto) * u64::from(ow);
            // Cubrir se guía por el lado que más hay que crecer; contener, por el otro.
            if por_ancho == (k.ajuste == Ajuste::Cubrir) {
                (ancho, a_lo(u64::from(ancho), u64::from(ow), oh))
            } else {
                (a_lo(u64::from(alto), u64::from(oh), ow), alto)
            }
        }
    };
    let escalada;
    let puestos: &[u32] = if (nw, nh) == (ow, oh) {
        origen
    } else {
        escalada = letras::imagen::escalar(origen, ow, oh, nw, nh);
        &escalada
    };
    if puestos.len() < nw as usize * nh as usize {
        return None;
    }
    let (x0, y0) = match k.ajuste {
        Ajuste::Repetir => (0, 0),
        _ => ((i64::from(ancho) - i64::from(nw)) / 2, (i64::from(alto) - i64::from(nh)) / 2),
    };
    for (y, fila) in salida.chunks_exact_mut(ancho as usize).enumerate() {
        let mut v = y as i64 - y0;
        if k.ajuste == Ajuste::Repetir {
            v %= i64::from(nh);
        }
        if v < 0 || v >= i64::from(nh) {
            continue;
        }
        let suya = &puestos[v as usize * nw as usize..(v as usize + 1) * nw as usize];
        for (x, p) in fila.iter_mut().enumerate() {
            let mut u = x as i64 - x0;
            if k.ajuste == Ajuste::Repetir {
                u %= i64::from(nw);
            }
            if u >= 0 && u < i64::from(nw) {
                *p = mezclar(*p, suya[u as usize], 255);
            }
        }
    }
    Some(salida)
}

fn abrir(c: &Cliente, k: &Clave) -> Result<Puesta, String> {
    let sin_memoria = || String::from("no hay memoria para mostrarla");
    let datos = lector(c).and_then(|l| l.leer(&k.ruta)).ok_or_else(|| String::from("no se pudo leer"))?;
    let vectorial = k.ruta.to_ascii_lowercase().ends_with(".svg") && !matches!(k.ajuste, Ajuste::Repetir | Ajuste::Centrar);
    let imagen = if vectorial { letras::imagen::abrir_svg(&datos, k.ancho, k.alto) } else { letras::imagen::abrir(&datos) }?;
    drop(datos);
    if imagen.ancho == 0 || imagen.alto == 0 || imagen.cuadros.is_empty() {
        return Err(String::from("está vacía"));
    }
    let cuantos = if k.animar { imagen.cuadros.len() } else { 1 };
    let entera = k.ancho as usize * k.alto as usize * 4;
    let por = if cuantos == 1 { 1 } else { (1..=8).find(|p| entera / (p * p) * cuantos <= TOPE_ANIMADA).unwrap_or(8) as u32 };
    let medida = (k.ancho.div_ceil(por), k.alto.div_ceil(por));
    let caben = (TOPE_ANIMADA / (medida.0 as usize * medida.1 as usize * 4).max(1)).max(1);
    let mut cuadros = Vec::new();
    for cuadro in imagen.cuadros.into_iter().take(cuantos.min(caben)) {
        let p = acomodar(&cuadro.pixeles, (imagen.ancho, imagen.alto), medida, k, por).ok_or_else(sin_memoria)?;
        cuadros.push((p, cuadro.ms));
    }
    Ok(Puesta { clave: k.clone(), por, cuadros })
}

fn abrir_puntero(c: &Cliente, ruta: &str, punta: (u32, u32), alto: Option<u32>) -> Result<(Vec<u32>, (u32, u32)), String> {
    const LADO: u32 = crate::cursor::LADO as u32;
    let datos = lector(c).and_then(|l| l.leer(ruta)).ok_or_else(|| String::from("no se pudo leer"))?;
    let imagen = letras::imagen::abrir(&datos)?;
    let (w, h) = (imagen.ancho.max(1), imagen.alto.max(1));
    // Al alto pedido, y nunca más grande que lo que cabe.
    let mut nh = alto.unwrap_or(h).clamp(1, LADO);
    let mut nw = (u64::from(w) * u64::from(nh) / u64::from(h)).max(1).min(1 << 16) as u32;
    if nw > LADO {
        nh = (nh * LADO / nw).max(1);
        nw = LADO;
    }
    let primero = imagen.cuadros.into_iter().next().ok_or_else(|| String::from("está vacía"))?;
    let p = if (nw, nh) == (w, h) { primero.pixeles } else { letras::imagen::escalar(&primero.pixeles, w, h, nw, nh) };
    if p.len() < nw as usize * nh as usize {
        return Err(String::from("no se pudo acomodar"));
    }
    let mut salida = alloc::vec![0u32; (LADO * LADO) as usize];
    for (a, de) in salida.chunks_exact_mut(LADO as usize).zip(p.chunks_exact(nw as usize)) {
        a[..nw as usize].copy_from_slice(de);
    }
    let punto = |v: u32, n: u32, total: u32| (u64::from(v) * u64::from(n) / u64::from(total)).min(u64::from(LADO - 1)) as u32;
    Ok((salida, (punto(punta.0, nw, w), punto(punta.1, nh, h))))
}
