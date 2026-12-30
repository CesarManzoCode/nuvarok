//! El explorador de archivos.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cmp::Ordering;

use aplicaciones::rutas;
use archivos::protocolo::abrir;
use archivos::{Cliente, ErrorServicio};
use biblioteca as nv;
use comun::archivos::{Cambios, ErrorArchivos, Permisos, TipoNodo};
use dibujo::Rect;
use entorno::ancla::{Unidad, clase_unidad};
use entorno::sesion::{self, Sesion};
use entorno::terminal::{Tecla, tecla};
use entorno::ventanas::{Escritorio, NOMBRE_APLICACIONES, Suceso};
use nv::interfaz::PLAZO_INFINITO;
use nv::tiempo::{Duracion, Instante};

use crate::base::{App, Escena};
use crate::imprimir::{self, Impresion, MAX_DOCUMENTO};
use crate::controles::{
    Botones, Campo, Columna, DERECHO, DeMenu, Dialogo, IZQUIERDO, Lista, MEDIO, Menu, Raton, alto_boton, ancho_desplazamiento,
    barra_estado, encabezados, parte, pide_menu, repartir, repartir_columnas, todo,
};
use crate::estilos::{self, Control, Estilo};

/// Desde aquí, lo que se hace con cada unidad óptica: `ACCIONES` por unidad.
const DE_UNIDAD: u32 = 1000;
const ACCIONES: u32 = 3;
const VER_DISCO: u32 = 0;
const EXPULSAR: u32 = 1;
const CERRAR: u32 = 2;

const BOTONES: [(&str, &str); 10] = [
    ("volver", "Volver"),
    ("subir", "Subir"),
    ("nueva_carpeta", "Nueva carpeta"),
    ("renombrar", "Renombrar"),
    ("copiar", "Copiar"),
    ("cortar", "Cortar"),
    ("pegar", "Pegar"),
    ("borrar", "Borrar"),
    ("ocultos", "Ocultos"),
    ("discos", "Discos"),
];
/// El menú de un archivo, en su orden.
const MENU: [(&str, &str); 9] = [
    ("abrir", "Abrir"),
    ("imprimir", "Imprimir"),
    ("renombrar", "Renombrar"),
    ("copiar", "Copiar"),
    ("cortar", "Cortar"),
    ("pegar", "Pegar"),
    ("borrar", "Borrar"),
    ("nueva_carpeta", "Nueva carpeta"),
    ("actualizar", "Actualizar"),
];
const ATAJOS: [(&str, &str); 14] = [
    ("alt+arriba", "subir"),
    ("alt+izquierda", "volver"),
    ("ctrl+l", "ruta"),
    ("enter", "abrir"),
    ("retroceso", "subir"),
    ("f2", "renombrar"),
    ("f5", "actualizar"),
    ("suprimir", "borrar"),
    ("ctrl+c", "copiar"),
    ("ctrl+x", "cortar"),
    ("ctrl+v", "pegar"),
    ("ctrl+h", "ocultos"),
    ("ctrl+p", "imprimir"),
    ("ctrl+n", "nueva_carpeta"),
];
const PARTES: [&str; 5] = ["botones", "ruta", "cabecera", "lista", "estado"];
const COLUMNAS: [Columna; 4] = [("nombre", "Nombre", 0), ("tamano", "Tamaño", 12), ("fecha", "Modificado", 17), ("tipo", "Tipo", 12)];
/// Lo más que se abre en el árbol.
const HONDO: u16 = 16;
const MAX_ENTRADAS: usize = 20_000;
/// De un texto, lo que se lee para la vista previa; de una imagen, lo más que
/// se intenta.
const PREVIA_TEXTO: usize = 16 * 1024;
const PREVIA_IMAGEN: u64 = 32 << 20;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Forma {
    #[default]
    Lista,
    Rejilla,
    Arbol,
}

/// Lo que la configuración decide de esta ventana.
#[derive(Default)]
struct Opciones {
    botones: Botones,
    partes: Vec<&'static str>,
    columnas: Vec<Columna>,
    orden: (String, bool),
    carpetas_primero: bool,
    iconos: bool,
    ocultos: bool,
    forma: Forma,
    lugares: bool,
    previa: bool,
    /// Los que se escribieron; sin escribir, la casa y la raíz.
    sitios: Vec<String>,
    /// `(extensión, programa y sus argumentos)`.
    abrir_con: Vec<(String, String)>,
}

impl Opciones {
    fn de(app: &App) -> Opciones {
        let columnas = match app.opcion("columnas") {
            None => COLUMNAS[..3].to_vec(),
            Some(_) => app.columnas(&COLUMNAS),
        };
        let (orden, atras) = app.orden("nombre");
        let lista = |clave: &str| {
            app.opcion(clave)
                .unwrap_or("")
                .split(',')
                .map(str::trim)
                .filter(|x| !x.is_empty())
                .map(String::from)
                .collect::<Vec<_>>()
        };
        Opciones {
            botones: Botones::nuevos(app, &BOTONES, &ATAJOS),
            partes: app.partes(&PARTES),
            columnas,
            orden: (String::from(orden), atras),
            carpetas_primero: app.si("carpetas_primero", true),
            iconos: app.si("iconos", false),
            ocultos: app.si("ocultos", false),
            forma: match app.opcion("vista") {
                Some("rejilla") => Forma::Rejilla,
                Some("arbol") => Forma::Arbol,
                _ => Forma::Lista,
            },
            lugares: app.si("panel_lugares", false),
            previa: app.si("panel_previa", false),
            sitios: lista("lugares"),
            abrir_con: lista("abrir_con")
                .iter()
                .filter_map(|x| x.split_once('='))
                .map(|(a, b)| (a.trim().to_lowercase(), String::from(b.trim())))
                .collect(),
        }
    }
}

struct Entrada {
    /// Relativo a la carpeta que se mira (en el árbol, con las de en medio).
    nombre: String,
    directorio: bool,
    /// `None` si no se pudieron leer sus atributos.
    datos: Option<(u64, i64)>,
    hondo: u16,
}

fn extension(nombre: &str) -> String {
    rutas::nombre(nombre).rsplit_once('.').filter(|x| !x.0.is_empty()).map_or_else(String::new, |x| x.1.to_lowercase())
}

/// La clase de un archivo por su extensión y el color de su icono.
fn clase(e: &Entrada) -> (&'static str, u32) {
    if e.directorio {
        return ("carpeta", 0);
    }
    match extension(&e.nombre).as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp" | "tif" => ("imagen", 0xff9e_ce6a),
        "txt" | "md" | "conf" | "log" | "pdf" => ("texto", 0xffc0_caf5),
        "rs" | "c" | "h" | "py" | "sh" | "js" | "json" | "toml" => ("código", 0xffbb_9af7),
        "mp3" | "flac" | "wav" | "ogg" | "m4a" => ("audio", 0xffff_9e64),
        "mp4" | "mkv" | "webm" | "avi" | "mov" => ("video", 0xfff7_768e),
        "zip" | "tar" | "gz" | "xz" | "zst" | "7z" => ("paquete", 0xffe0_af68),
        _ => ("archivo", 0xff56_5f89),
    }
}

/// El icono, dibujado con cajas en un cuadrado dentro de `r`.
fn icono(escena: &mut Escena, r: Rect, e: &Entrada) {
    let lado = r.ancho.min(r.alto);
    let (x, y) = (r.x + (r.ancho - lado) / 2, r.y + (r.alto - lado) / 2);
    let en = |a: i32, b: i32, c: i32, d: i32| Rect::nuevo(x + a * lado / 16, y + b * lado / 16, c * lado / 16, d * lado / 16);
    if e.directorio {
        let color = escena.tema.acento;
        escena.fondo(en(1, 3, 6, 2), color);
        escena.fondo(en(1, 5, 14, 9), color);
    } else {
        let color = clase(e).1;
        escena.fondo(en(3, 1, 10, 14), color);
        escena.fondo(en(5, 4, 6, 1), escena.tema.fondo);
        escena.fondo(en(5, 7, 6, 1), escena.tema.fondo);
        escena.fondo(en(5, 10, 4, 1), escena.tema.fondo);
    }
}

enum Para {
    Nada,
    Carpeta,
    Renombrar(String),
    Borrar(String),
}

/// Lo que se ve de lo señalado.
enum Previa {
    Texto(Vec<String>),
    Imagen(Rc<Estilo>),
    Dicho(String),
}

struct Explorador<'s> {
    s: &'s Sesion,
    /// En `Rc` para seguir usándolo mientras se dibuja el avance.
    disco: Rc<Cliente>,
    ruta: String,
    historial: Vec<String>,
    entradas: Vec<Entrada>,
    ocultos: bool,
    lista: Lista,
    campo: Campo,
    editando: bool,
    /// La ruta copiada o cortada aquí.
    llevado: Option<(String, bool)>,
    menu: Option<Menu>,
    /// Las unidades ópticas del menú abierto.
    unidades: Vec<Unidad>,
    dialogo: Option<(Dialogo, Para)>,
    impresion: Option<Impresion>,
    estado: String,
    zona: i64,
    opciones: Opciones,
    /// Las carpetas abiertas del árbol.
    abiertas: Vec<String>,
    /// La casa de quien está.
    casa: String,
    previa: Option<(String, Previa)>,
}

fn dicho(ruta: &str, e: ErrorServicio) -> String {
    format!("{}: {}", ruta, e)
}

struct Zonas {
    botones: Rect,
    ruta: Rect,
    cabecera: Rect,
    lista: Rect,
    estado: Rect,
    lugares: Rect,
    previa: Rect,
}

fn zonas(escena: &Escena, o: &Opciones) -> Zonas {
    let (em, r) = (escena.em(), escena.renglon());
    let campo = alto_boton(escena);
    let con_cabecera = o.forma != Forma::Rejilla;
    let alto = |p: &str| match p {
        "botones" => o.botones.alto(escena),
        "ruta" => campo + em / 2,
        "cabecera" => r,
        "estado" => r,
        _ => 0,
    };
    let partes: Vec<&'static str> = o.partes.iter().copied().filter(|p| con_cabecera || *p != "cabecera").collect();
    let l = repartir(&partes, todo(escena), alto);
    let franja = |p: &str, alto: i32| {
        let p = parte(&l, p);
        if p.vacio() { p } else { Rect::nuevo(em / 2, p.y, escena.ancho - em, alto.min(p.alto)) }
    };
    let mut lista = franja("lista", escena.alto);
    let mut cabecera = franja("cabecera", r);
    let (mut lugares, mut previa) = (Rect::default(), Rect::default());
    if o.lugares && !lista.vacio() {
        let ancho = (18 * em).min(lista.ancho / 3);
        lugares = Rect::nuevo(lista.x, lista.y, ancho - em, lista.alto);
        (lista.x, lista.ancho) = (lista.x + ancho, lista.ancho - ancho);
    }
    if o.previa && !lista.vacio() {
        let ancho = (40 * em).min(lista.ancho / 3);
        previa = Rect::nuevo(lista.derecha() - ancho + em, lista.y, ancho - em, lista.alto);
        lista.ancho -= ancho;
    }
    if !cabecera.vacio() && !lista.vacio() {
        (cabecera.x, cabecera.ancho) = (lista.x, lista.ancho);
    }
    Zonas { botones: parte(&l, "botones"), ruta: franja("ruta", campo), cabecera, lista, estado: franja("estado", r), lugares, previa }
}

/// Las medidas de la rejilla: columnas, ancho y alto de cada celda.
fn rejilla(escena: &Escena, lista: Rect) -> (usize, i32, i32) {
    let (em, r) = (escena.em(), escena.renglon());
    let util = lista.ancho - ancho_desplazamiento(escena);
    let columnas = (util / (16 * em)).max(1);
    (columnas as usize, util / columnas, 3 * r + em / 2)
}

impl Explorador<'_> {
    fn fallo(&mut self, que: &str, texto: String) {
        self.dialogo = Some((Dialogo::error(que, texto), Para::Nada));
    }

    fn comparar(&self, a: &Entrada, b: &Entrada) -> Ordering {
        let o = &self.opciones;
        let (da, db) = (o.carpetas_primero && a.directorio, o.carpetas_primero && b.directorio);
        let nombres = || rutas::comparar(da, &a.nombre, db, &b.nombre);
        if da != db {
            return nombres();
        }
        let dato = |e: &Entrada| e.datos.unwrap_or((0, 0));
        let clave = match o.orden.0.as_str() {
            "tamano" => dato(a).0.cmp(&dato(b).0),
            "fecha" => dato(a).1.cmp(&dato(b).1),
            "tipo" => clase(a).0.cmp(clase(b).0).then_with(|| extension(&a.nombre).cmp(&extension(&b.nombre))),
            _ => nombres(),
        };
        let clave = if o.orden.1 { clave.reverse() } else { clave };
        clave.then_with(nombres)
    }

    /// Lo que hay en `ruta/dentro`, ya ordenado.
    fn leer_carpeta(&self, ruta: &str, dentro: &str, hondo: u16, errores: &mut Vec<String>) -> Result<Vec<Entrada>, String> {
        let de = if dentro.is_empty() { String::from(ruta) } else { rutas::unir(ruta, dentro) };
        let mut lista = Vec::new();
        for e in self.disco.directorio(&de).map_err(|e| dicho(&de, e))? {
            let corto = e.nombre_texto();
            if !self.ocultos && corto.starts_with('.') {
                continue;
            }
            let completa = rutas::unir(&de, &corto);
            let mut directorio = e.tipo == TipoNodo::Directorio;
            if e.tipo == TipoNodo::EnlaceSimbolico {
                directorio = self.disco.atributos(&completa).is_ok_and(|a| a.tipo == TipoNodo::Directorio);
            }
            let datos = match self.disco.atributos_sin_seguir(&completa) {
                Ok(a) => Some((a.tamano, a.modificacion.segundos)),
                Err(e) => {
                    errores.push(dicho(&completa, e));
                    None
                }
            };
            let nombre = if dentro.is_empty() { String::from(&*corto) } else { format!("{}/{}", dentro, corto) };
            lista.push(Entrada { nombre, directorio, datos, hondo });
        }
        lista.sort_by(|a, b| self.comparar(a, b));
        Ok(lista)
    }

    fn leer(&self, ruta: &str) -> Result<(Vec<Entrada>, Vec<String>), String> {
        let mut errores = Vec::new();
        let mut lista = self.leer_carpeta(ruta, "", 0, &mut errores)?;
        if self.opciones.forma == Forma::Arbol && ruta == self.ruta {
            let mut i = 0;
            while i < lista.len() && lista.len() < MAX_ENTRADAS {
                let e = &lista[i];
                if e.directorio && e.hondo < HONDO && self.abiertas.contains(&e.nombre) {
                    match self.leer_carpeta(ruta, &e.nombre, e.hondo + 1, &mut errores) {
                        Ok(hijos) => drop(lista.splice(i + 1..i + 1, hijos)),
                        Err(t) => errores.push(t),
                    }
                }
                i += 1;
            }
        }
        Ok((lista, errores))
    }

    /// Muestra `ruta`; si no se puede, se queda donde estaba y dice por qué.
    fn ir(&mut self, ruta: String, recordar: bool) {
        match self.leer(&ruta) {
            Ok((entradas, errores)) => {
                if ruta != self.ruta {
                    if recordar {
                        self.historial.push(core::mem::take(&mut self.ruta));
                    }
                    self.lista = Lista::default();
                    self.abiertas.clear();
                    self.estado.clear();
                }
                (self.ruta, self.entradas) = (ruta, entradas);
                self.campo = Campo::nuevo(&self.ruta);
                self.editando = false;
                if !errores.is_empty() {
                    self.fallo("No se pudo leer todo", errores.join("\n"));
                }
            }
            Err(texto) => self.fallo("No se pudo abrir la carpeta", texto),
        }
    }

    fn refrescar(&mut self) {
        let antes = self.entradas.get(self.lista.elegido).map(|e| e.nombre.clone());
        self.previa = None;
        match self.leer(&self.ruta) {
            Ok((entradas, _)) => self.entradas = entradas,
            Err(texto) => {
                self.entradas.clear();
                self.fallo("No se pudo leer la carpeta", texto);
            }
        }
        if let Some(i) = antes.and_then(|n| self.entradas.iter().position(|e| e.nombre == n)) {
            self.lista.senalar(i);
        }
    }

    /// Abre o cierra en el árbol la carpeta señalada.
    fn desplegar(&mut self, abrir: bool) {
        let Some(e) = self.entradas.get(self.lista.elegido) else { return };
        let nombre = e.nombre.clone();
        let ya = self.abiertas.contains(&nombre);
        if abrir && e.directorio && !ya {
            self.abiertas.push(nombre);
            self.refrescar();
        } else if !abrir && ya {
            self.abiertas.retain(|a| *a != nombre);
            self.refrescar();
        } else if !abrir
            && let Some((arriba, _)) = nombre.rsplit_once('/')
            && let Some(i) = self.entradas.iter().position(|e| e.nombre == arriba)
        {
            self.lista.senalar(i);
        }
    }

    /// Abre el diálogo de impresión con el archivo elegido.
    fn imprimir(&mut self) {
        let Some(e) = self.entradas.get(self.lista.elegido) else { return };
        if e.directorio {
            return self.fallo("No se puede imprimir", String::from("una carpeta no se imprime: elija un archivo"));
        }
        let ruta = rutas::unir(&self.ruta, &e.nombre);
        let leido = (|| -> Result<Vec<u8>, String> {
            let a = self.disco.abrir_lectura(&ruta).map_err(|e| dicho(&ruta, e))?;
            if a.atributos.tamano > MAX_DOCUMENTO {
                return Err(format!("{} pasa de {}", ruta, rutas::tamano(MAX_DOCUMENTO)));
            }
            let datos = a.leer_todo().map_err(|e| format!("{}: {}", ruta, e))?;
            imprimir::imprimible(&datos)?;
            Ok(datos)
        })();
        match leido.and_then(|d| Impresion::abrir(self.s, rutas::nombre(&ruta), d, "auto")) {
            Ok(x) => self.impresion = Some(x),
            Err(texto) => self.fallo("No se puede imprimir", texto),
        }
    }

    fn elegida(&self) -> Option<String> {
        self.entradas.get(self.lista.elegido).map(|e| rutas::unir(&self.ruta, &e.nombre))
    }

    fn abrir(&mut self, app: &App) {
        let Some(e) = self.entradas.get(self.lista.elegido) else { return };
        let ruta = rutas::unir(&self.ruta, &e.nombre);
        if e.directorio {
            return self.ir(ruta, true);
        }
        let ext = extension(&e.nombre);
        let con = self.opciones.abrir_con.iter().find(|a| a.0 == ext).map_or("editor", |a| a.1.as_str());
        // Un programa de Linux se abre con su terminal: `linux DISTRIBUCION ORDEN…`.
        let mut argumentos: Vec<&str> = con.split_whitespace().collect();
        let mut suya = ruta.clone();
        if argumentos.first() == Some(&"linux") {
            argumentos[0] = "terminal";
            suya = rutas::en_linux(argumentos.get(1).copied().unwrap_or_default(), &ruta);
        }
        argumentos.push(&suya);
        let hecho = app.esc.0.conectar_canal().and_then(|c| {
            self.s.sistema.lanzar(NOMBRE_APLICACIONES, &argumentos, &[(sesion::ESCRITORIO, &c)]).map(drop)
        });
        let fallo = hecho.err().map(|f| format!("{} con «{}»: {}", ruta, con, f));
        if let Some(t) = fallo {
            self.fallo("No se pudo abrir", t);
        }
    }

    fn hacer(&mut self, que: &str, app: &mut App, menu: (i32, i32)) {
        match que {
            "volver" => {
                if let Some(r) = self.historial.pop() {
                    self.ir(r, false);
                }
            }
            "subir" => {
                let hija = String::from(rutas::nombre(&self.ruta));
                self.ir(rutas::padre(&self.ruta), true);
                if let Some(i) = self.entradas.iter().position(|e| e.nombre == hija) {
                    self.lista.senalar(i);
                }
            }
            "nueva_carpeta" => {
                let d = Dialogo::nuevo("Nueva carpeta", "Nombre:", Some(Campo::nuevo("")), &["Crear", "Cancelar"]);
                self.dialogo = Some((d, Para::Carpeta));
            }
            "renombrar" => {
                if let Some(ruta) = self.elegida() {
                    let campo = Campo::nuevo(rutas::nombre(&ruta));
                    let d = Dialogo::nuevo("Renombrar", "Nombre nuevo:", Some(campo), &["Renombrar", "Cancelar"]);
                    self.dialogo = Some((d, Para::Renombrar(ruta)));
                }
            }
            "copiar" | "cortar" => {
                if let Some(ruta) = self.elegida() {
                    let cortar = que == "cortar";
                    match app.esc.copiar(&ruta) {
                        Ok(()) => {
                            let verbo = if cortar { "Cortado" } else { "Copiado" };
                            self.estado = format!("{}: {}", verbo, ruta);
                            self.llevado = Some((ruta, cortar));
                        }
                        Err(f) => self.fallo("No se pudo copiar", format!("{}", f)),
                    }
                }
            }
            "pegar" => self.pegar(app),
            "borrar" => {
                if let Some(ruta) = self.elegida() {
                    let texto = format!("Se borra para siempre, con todo lo que tenga dentro:\n{}", ruta);
                    let mut d = Dialogo::nuevo("Borrar", texto, None, &["Borrar", "Cancelar"]);
                    // `Entrar` de corrido no debe borrar: el foco empieza en cancelar.
                    d.enfocar(1);
                    self.dialogo = Some((d, Para::Borrar(ruta)));
                    if !app.confirmar() {
                        self.contestar(app, 0);
                    }
                }
            }
            "ocultos" => {
                self.ocultos = !self.ocultos;
                self.refrescar();
                self.estado = String::from(if self.ocultos { "Se ven los ocultos" } else { "Sin los ocultos" });
            }
            "abrir" => self.abrir(app),
            "imprimir" => self.imprimir(),
            "actualizar" => self.refrescar(),
            "discos" => {
                let escena = app.escena();
                let area = zonas(&escena, &self.opciones).botones;
                let boton = self.opciones.botones.sitios(&escena, area.y).into_iter().find(|b| b.1 == "discos").map(|b| b.0);
                self.menu_discos(boton);
            }
            "menu" => self.menu_en(menu.0, menu.1),
            "ruta" => {
                self.editando = true;
                self.campo = Campo::nuevo(&self.ruta);
            }
            "vista" => {
                self.opciones.forma = match self.opciones.forma {
                    Forma::Lista => Forma::Rejilla,
                    Forma::Rejilla => Forma::Arbol,
                    Forma::Arbol => Forma::Lista,
                };
                self.lista = Lista::default();
                self.refrescar();
            }
            "lugares" => self.opciones.lugares = !self.opciones.lugares,
            "vista_previa" => self.opciones.previa = !self.opciones.previa,
            _ => {}
        }
    }

    /// Muestra el avance de algo largo; `false` si piden pararlo (`Escape`).
    fn avance(&mut self, app: &mut App, ultimo: &mut Instante, texto: &str) -> bool {
        if ultimo.transcurrido() < Duracion::desde_ms(150) {
            return true;
        }
        *ultimo = Instante::ahora();
        let seguir = app.pendientes().map_or(false, |l| {
            !l.iter().any(|s| match s {
                Suceso::Tecla(t) => t.presionada && t.codigo == tecla::ESCAPE,
                Suceso::Cerrar => true,
                _ => false,
            })
        });
        self.estado = format!("{} (Escape para parar)", texto);
        self.dibujar(app);
        seguir
    }

    /// Copia un árbol; devuelve todo lo que falló.
    fn copiar_arbol(&mut self, app: &mut App, origen: &str, destino: &str) -> Vec<String> {
        let mut errores = Vec::new();
        let mut pendientes = vec![(String::from(origen), String::from(destino))];
        let mut ultimo = Instante::ahora();
        // Los permisos de las carpetas van al final: una de solo lectura no impide llenar la copia.
        let mut carpetas = Vec::new();
        while let Some((de, a)) = pendientes.pop() {
            if !self.avance(app, &mut ultimo, &format!("Copiando {}", de)) {
                errores.push(String::from("Se paró antes de terminar: lo copiado hasta ahí se queda."));
                break;
            }
            let atributos = match self.disco.atributos_sin_seguir(&de) {
                Ok(x) => x,
                Err(e) => {
                    errores.push(dicho(&de, e));
                    continue;
                }
            };
            let permisos = atributos.permisos;
            match atributos.tipo {
                TipoNodo::Directorio => {
                    if let Err(e) = self.disco.crear_directorio(&a, 0o700) {
                        errores.push(dicho(&a, e));
                        continue;
                    }
                    match self.disco.directorio(&de) {
                        Ok(hijos) => pendientes.extend(hijos.iter().map(|h| {
                            let n = h.nombre_texto();
                            (rutas::unir(&de, &n), rutas::unir(&a, &n))
                        })),
                        Err(e) => errores.push(dicho(&de, e)),
                    }
                    carpetas.push((a, permisos));
                    continue;
                }
                TipoNodo::EnlaceSimbolico => {
                    let hecho = self.disco.leer_enlace(&de).and_then(|d| self.disco.crear_simbolico(&a, &String::from_utf8_lossy(&d)));
                    if let Err(e) = hecho {
                        errores.push(dicho(&a, e));
                    }
                    continue;
                }
                TipoNodo::Archivo => {
                    if let Err(e) = self.copiar_archivo(app, &de, &a, &mut ultimo) {
                        errores.push(e);
                        continue;
                    }
                }
                _ => {
                    errores.push(format!("{}: no es un archivo, carpeta ni enlace: no se copia", de));
                    continue;
                }
            }
            self.poner_permisos(&a, permisos, &mut errores);
        }
        for (a, permisos) in carpetas.into_iter().rev() {
            self.poner_permisos(&a, permisos, &mut errores);
        }
        errores
    }

    fn poner_permisos(&self, ruta: &str, permisos: Permisos, errores: &mut Vec<String>) {
        let cambios = Cambios { permisos: Some(permisos), ..Cambios::NINGUNO };
        if let Err(e) = self.disco.cambiar(ruta, &cambios, false)
            && !e.es(ErrorArchivos::NoSoportado)
        {
            errores.push(format!("permisos de {}", dicho(ruta, e)));
        }
    }

    fn copiar_archivo(&mut self, app: &mut App, de: &str, a: &str, ultimo: &mut Instante) -> Result<(), String> {
        let disco = self.disco.clone();
        let resultado = (|| {
            let origen = disco.abrir_lectura(de).map_err(|e| dicho(de, e))?;
            let destino = disco.abrir(a, abrir::ESCRIBIR | abrir::CREAR | abrir::EXCLUSIVO, 0o600).map_err(|e| dicho(a, e))?;
            let mut trozo = vec![0u8; 256 * 1024];
            let mut hecho = 0u64;
            loop {
                let n = origen.leer(&mut trozo).map_err(|e| dicho(de, e))?;
                if n == 0 {
                    return Ok(());
                }
                let escritos = destino.escribir(&trozo[..n]).map_err(|e| dicho(a, e))?;
                if escritos != n {
                    return Err(format!("{}: solo se escribieron {} de {} bytes", a, escritos, n));
                }
                hecho += n as u64;
                if !self.avance(app, ultimo, &format!("Copiando {} ({})", de, rutas::tamano(hecho))) {
                    return Err(format!("{}: se paró a la mitad, quedó incompleto", a));
                }
            }
        })();
        resultado
    }

    fn borrar_arbol(&mut self, app: &mut App, ruta: &str) -> Vec<String> {
        let mut errores = Vec::new();
        // El booleano dice que el contenido de la carpeta ya se borró.
        let mut pendientes = vec![(String::from(ruta), false)];
        let mut ultimo = Instante::ahora();
        while let Some((r, vaciada)) = pendientes.pop() {
            if !self.avance(app, &mut ultimo, &format!("Borrando {}", r)) {
                errores.push(String::from("Se paró antes de terminar."));
                break;
            }
            if vaciada {
                if let Err(e) = self.disco.quitar_directorio(&r) {
                    errores.push(dicho(&r, e));
                }
                continue;
            }
            match self.disco.atributos_sin_seguir(&r) {
                Ok(a) if a.tipo == TipoNodo::Directorio => match self.disco.directorio(&r) {
                    Ok(hijos) => {
                        pendientes.push((r.clone(), true));
                        pendientes.extend(hijos.iter().map(|h| (rutas::unir(&r, &h.nombre_texto()), false)));
                    }
                    Err(e) => errores.push(dicho(&r, e)),
                },
                Ok(_) => {
                    if let Err(e) = self.disco.borrar(&r) {
                        errores.push(dicho(&r, e));
                    }
                }
                Err(e) => errores.push(dicho(&r, e)),
            }
        }
        errores
    }

    fn pegar(&mut self, app: &mut App) {
        let origen = match app.esc.pegar() {
            Ok(t) if t.starts_with('/') && !t.contains('\n') => rutas::normalizar("/", &t),
            Ok(_) => return self.estado = String::from("No hay un archivo que pegar"),
            Err(f) => return self.fallo("No se pudo pegar", format!("{}", f)),
        };
        if let Err(e) = self.disco.atributos_sin_seguir(&origen) {
            return self.fallo("No se pudo pegar", dicho(&origen, e));
        }
        let cortar = matches!(&self.llevado, Some((r, true)) if *r == origen);
        if cortar && rutas::padre(&origen) == self.ruta {
            return self.estado = String::from("Ya está en esta carpeta");
        }
        if rutas::dentro(&self.ruta, &origen) {
            return self.fallo("No se pudo pegar", format!("{} no puede ir dentro de sí misma", origen));
        }
        let disco = &self.disco;
        let ruta = &self.ruta;
        let nombre = rutas::nombre_libre(rutas::nombre(&origen), |n| {
            disco.atributos_sin_seguir(&rutas::unir(ruta, n)).is_ok()
        });
        let destino = rutas::unir(&self.ruta, &nombre);
        let mut errores = Vec::new();
        let mut copiar = !cortar;
        if cortar {
            match self.disco.renombrar(&origen, &destino) {
                Ok(()) => {}
                // A otro volumen no se renombra: se copia y se borra.
                Err(e) if e.es(ErrorArchivos::CruceDeVolumenes) => copiar = true,
                Err(e) => errores.push(dicho(&origen, e)),
            }
        }
        if copiar {
            errores = self.copiar_arbol(app, &origen, &destino);
            // El origen solo se borra si la copia quedó entera.
            if cortar && errores.is_empty() {
                errores = self.borrar_arbol(app, &origen);
            }
        }
        if cortar && errores.is_empty() {
            self.llevado = None;
        }
        self.estado = format!("Pegado: {}", destino);
        self.refrescar();
        if let Some(i) = self.entradas.iter().position(|e| e.nombre == nombre) {
            self.lista.senalar(i);
        }
        if !errores.is_empty() {
            self.estado = format!("Pegar falló en {} cosas", errores.len());
            self.fallo("No se pudo pegar todo", errores.join("\n"));
        }
    }

    fn contestar(&mut self, app: &mut App, boton: usize) {
        let Some((d, para)) = self.dialogo.take() else { return };
        if boton != 0 {
            return;
        }
        let nombre = d.campo.as_ref().map(Campo::valor).unwrap_or_default();
        let valido = !nombre.is_empty() && !nombre.contains('/') && nombre != "." && nombre != "..";
        let nueva = rutas::unir(&self.ruta, &nombre);
        match para {
            Para::Nada => {}
            Para::Carpeta | Para::Renombrar(_) if !valido => {
                self.fallo("Nombre no válido", format!("«{}» no puede ser un nombre", nombre));
            }
            Para::Carpeta => match self.disco.crear_directorio(&nueva, 0o755) {
                Ok(()) => self.refrescar(),
                Err(e) => self.fallo("No se pudo crear la carpeta", dicho(&nueva, e)),
            },
            Para::Renombrar(vieja) => {
                let nueva = rutas::unir(&rutas::padre(&vieja), &nombre);
                if vieja == nueva {
                } else if self.disco.atributos_sin_seguir(&nueva).is_ok() {
                    self.fallo("No se pudo renombrar", format!("{} ya existe", nueva));
                } else {
                    match self.disco.renombrar(&vieja, &nueva) {
                        Ok(()) => self.refrescar(),
                        Err(e) => self.fallo("No se pudo renombrar", dicho(&vieja, e)),
                    }
                }
            }
            Para::Borrar(ruta) => {
                let errores = self.borrar_arbol(app, &ruta);
                self.estado = format!("Borrado: {}", ruta);
                self.refrescar();
                if !errores.is_empty() {
                    self.estado = format!("Borrar falló en {} cosas", errores.len());
                    self.fallo("No se pudo borrar todo", errores.join("\n"));
                }
            }
        }
    }

    /// Los discos ópticos: abrir el que hay, expulsarlo o mover la bandeja.
    fn menu_discos(&mut self, boton: Option<Rect>) {
        self.unidades = match self.s.ancla.unidades() {
            Ok(v) => v.into_iter().filter(|u| u.clase == clase_unidad::OPTICA).collect(),
            Err(f) => return self.fallo("No se pudieron ver las unidades", format!("{}", f)),
        };
        if self.unidades.is_empty() {
            return self.estado = String::from("No hay unidades de CD, DVD ni Blu-ray");
        }
        let mut opciones: Vec<(String, u32)> = Vec::new();
        for (i, u) in self.unidades.iter().enumerate() {
            let base = DE_UNIDAD + i as u32 * ACCIONES;
            if u.con_medio {
                let nombre: &str = if u.punto.is_empty() { &u.nombre } else { rutas::nombre(&u.punto) };
                if !u.punto.is_empty() {
                    opciones.push((format!("Ver «{}»", nombre), base + VER_DISCO));
                }
                opciones.push((format!("Expulsar «{}»", nombre), base + EXPULSAR));
            } else {
                opciones.push((format!("Abrir la bandeja de «{}»", u.nombre), base + EXPULSAR));
                opciones.push((format!("Cerrar la bandeja de «{}»", u.nombre), base + CERRAR));
            }
        }
        let (x, y) = boton.map_or((0, 0), |r| (r.x, r.abajo()));
        self.menu = Some(Menu::nuevo(x, y, opciones));
    }

    fn con_unidad(&mut self, que: u32) {
        let Some(u) = self.unidades.get((que / ACCIONES) as usize).cloned() else { return };
        let expulsa = que % ACCIONES == EXPULSAR;
        if que % ACCIONES == VER_DISCO {
            return self.ir(u.punto, true);
        }
        let hecho = self.s.ancla.unidad(u.id, false, expulsa).map_err(|f| format!("{}", f)).and_then(|canal| {
            let medio = if expulsa { disco::Medio::Expulsar } else { disco::Medio::Cargar };
            disco::Cliente::nuevo(canal).medio(u.id, medio).map_err(|e| format!("la unidad no obedeció: {} ({:?})", e.nombre(), e))
        });
        // Lo que se estaba viendo del disco ya no está.
        if expulsa && !u.punto.is_empty() && rutas::dentro(&self.ruta, &u.punto) && self.disco.atributos(&self.ruta).is_err() {
            self.ir(String::from("/"), false);
        }
        match hecho {
            Ok(()) => self.estado = format!("{}: {}", u.nombre, if expulsa { "expulsado" } else { "bandeja cerrada" }),
            Err(texto) => self.fallo("No se pudo mover el disco", texto),
        }
    }

    fn menu_en(&mut self, x: i32, y: i32) {
        let opciones = MENU.iter().enumerate().map(|(i, m)| (m.1, i as u32)).collect();
        self.menu = Some(Menu::nuevo(x, y, opciones));
    }

    /// Los lugares del panel.
    fn lugares(&self) -> Vec<String> {
        match self.opciones.sitios.as_slice() {
            [] if self.casa == "/" => vec![String::from("/")],
            [] => vec![self.casa.clone(), String::from("/")],
            v => v.to_vec(),
        }
    }

    /// Lee lo que la vista previa enseña de lo señalado, si cambió.
    fn mirar_previa(&mut self, app: &mut App) {
        if !self.opciones.previa {
            self.previa = None;
            return;
        }
        let Some(e) = self.entradas.get(self.lista.elegido) else {
            self.previa = None;
            return;
        };
        let ruta = rutas::unir(&self.ruta, &e.nombre);
        if self.previa.as_ref().is_some_and(|p| p.0 == ruta) {
            return;
        }
        let tamano = e.datos.map_or(0, |d| d.0);
        let que = if e.directorio {
            Previa::Dicho(String::from("Carpeta"))
        } else if !self.disco.atributos(&ruta).is_ok_and(|a| a.tipo == TipoNodo::Archivo) {
            Previa::Dicho(String::from("No es un archivo que se pueda ver"))
        } else if clase(e).0 == "imagen" {
            let imagen = (tamano <= PREVIA_IMAGEN).then(|| estilos::imagen(&ruta, &app.tema, &mut app.recursos)).flatten();
            imagen.map_or_else(|| Previa::Dicho(String::from("Esta imagen no se puede mostrar")), Previa::Imagen)
        } else {
            let mut trozo = vec![0u8; PREVIA_TEXTO];
            match self.disco.abrir_lectura(&ruta).map_err(|e| dicho(&ruta, e)).and_then(|a| a.leer(&mut trozo).map_err(|e| dicho(&ruta, e))) {
                Ok(n) => {
                    trozo.truncate(n);
                    if trozo.contains(&0) {
                        Previa::Dicho(format!("Binario, {}", rutas::tamano(tamano)))
                    } else {
                        let texto = String::from_utf8_lossy(&trozo);
                        Previa::Texto(texto.lines().take(200).map(|l| l.replace('\t', "    ")).collect())
                    }
                }
                Err(t) => Previa::Dicho(t),
            }
        };
        self.previa = Some((ruta, que));
    }

    fn tecla(&mut self, t: &Tecla, app: &mut App, z: &Zonas, renglon: i32) {
        if self.editando {
            if t.codigo == tecla::ESCAPE {
                self.editando = false;
                self.campo = Campo::nuevo(&self.ruta);
            } else if t.es_entrar() {
                let ruta = rutas::normalizar(&self.ruta, &self.campo.valor());
                self.ir(ruta, true);
            } else {
                self.campo.tecla(t, &app.esc);
            }
            return;
        }
        let fila = self.lista.elegido.saturating_sub(self.lista.primero) as i32;
        let junto = (z.lista.x + 40, z.lista.y + (fila + 1) * renglon);
        if let Some(a) = app.atajo(t, &ATAJOS) {
            return self.hacer(&a, app, junto);
        }
        let total = self.entradas.len();
        if pide_menu(t) {
            return self.hacer("menu", app, junto);
        }
        let suelta = !t.ctrl && !t.alt;
        match self.opciones.forma {
            Forma::Rejilla => {
                let escena = app.escena();
                let (columnas, _, alto) = rejilla(&escena, z.lista);
                let filas = (z.lista.alto / alto.max(1)).max(1) as usize;
                let i = self.lista.elegido;
                let nuevo = match t.codigo {
                    tecla::IZQUIERDA if suelta => i.saturating_sub(1),
                    tecla::DERECHA if suelta => i + 1,
                    tecla::ARRIBA if suelta => i.saturating_sub(columnas),
                    tecla::ABAJO if suelta => i + columnas,
                    tecla::RE_PAG => i.saturating_sub(columnas * filas),
                    tecla::AV_PAG => i + columnas * filas,
                    tecla::INICIO => 0,
                    tecla::FIN => total,
                    _ => return,
                };
                self.lista.senalar(nuevo.min(total.saturating_sub(1)));
            }
            forma => {
                if forma == Forma::Arbol && suelta && matches!(t.codigo, tecla::DERECHA | tecla::IZQUIERDA) {
                    return self.desplegar(t.codigo == tecla::DERECHA);
                }
                self.lista.tecla(t, total, Lista::visibles(z.lista, renglon));
            }
        }
    }

    fn suceso(&mut self, s: &Suceso, app: &mut App) {
        if *s == Suceso::Tema {
            let antes = self.opciones.ocultos;
            self.opciones = Opciones::de(app);
            if antes != self.opciones.ocultos {
                self.ocultos = self.opciones.ocultos;
            }
            if let Ok(z) = self.s.configuracion.leer("hora.zona") {
                self.zona = rutas::zona(&z);
            }
            return self.refrescar();
        }
        let escena = app.escena();
        let z = zonas(&escena, &self.opciones);
        if let Some(i) = &mut self.impresion {
            match i.suceso(&escena, s, &app.esc) {
                imprimir::Fin::Sigue => {}
                imprimir::Fin::Cerrar => self.impresion = None,
                imprimir::Fin::Enviado(m) => {
                    self.impresion = None;
                    self.estado = m;
                }
            }
            return;
        }
        if let Some((d, _)) = &mut self.dialogo {
            if let Some(b) = d.suceso(&escena, s, &app.esc) {
                self.contestar(app, b);
            }
            return;
        }
        if let Some(m) = &mut self.menu {
            match m.suceso(&escena, s) {
                DeMenu::Nada => {}
                DeMenu::Cerrar => self.menu = None,
                DeMenu::Elegido(que) => {
                    self.menu = None;
                    if que >= DE_UNIDAD {
                        self.con_unidad(que - DE_UNIDAD);
                    } else if let Some(m) = MENU.get(que as usize) {
                        self.hacer(m.0, app, (0, 0));
                    }
                }
            }
            return;
        }
        let renglon = escena.alto_fila();
        let (columnas, ancho_celda, alto_celda) = rejilla(&escena, z.lista);
        let filas_de_rejilla = (z.lista.alto / alto_celda.max(1)).max(1) as usize;
        match s {
            Suceso::Tecla(t) if t.presionada => self.tecla(t, app, &z, renglon),
            Suceso::Rueda { pasos, .. } => match self.opciones.forma {
                Forma::Rejilla => self.lista.rueda(*pasos, self.entradas.len().div_ceil(columnas), filas_de_rejilla),
                _ => self.lista.rueda(*pasos, self.entradas.len(), Lista::visibles(z.lista, renglon)),
            },
            Suceso::Raton { .. } => {
                let Some(m) = Raton::de(s) else { return };
                if m.pulsado(IZQUIERDO) {
                    if let Some(a) = self.opciones.botones.en(&escena, z.botones, m) {
                        return self.hacer(a, app, (0, 0));
                    }
                    self.editando = m.en(z.ruta);
                    if m.en(z.lugares) {
                        let i = ((m.y - z.lugares.y) / renglon.max(1)) as usize;
                        if let Some(r) = self.lugares().get(i) {
                            self.ir(rutas::normalizar("/", r), true);
                        }
                        return;
                    }
                }
                if self.editando {
                    self.campo.raton(z.ruta, escena.em(), m);
                }
                let pulsa = m.pulsado(IZQUIERDO) || m.pulsado(DERECHO) || m.pulsado(MEDIO);
                let barra = ancho_desplazamiento(&escena);
                let clic = if self.opciones.forma == Forma::Rejilla {
                    let filas = self.entradas.len().div_ceil(columnas);
                    let junto = Rect::nuevo(z.lista.derecha() - barra, z.lista.y, barra, z.lista.alto);
                    if let Some(p) = self.lista.barra.raton(junto, m, filas_de_rejilla, filas) {
                        self.lista.primero = p;
                        return;
                    }
                    let columna = ((m.x - z.lista.x) / ancho_celda.max(1)) as usize;
                    let fila = self.lista.primero + ((m.y - z.lista.y) / alto_celda.max(1)) as usize;
                    let i = fila * columnas + columna;
                    (pulsa && m.en(z.lista) && !m.en(junto) && columna < columnas && i < self.entradas.len())
                        .then(|| self.lista.tocar(i, m))
                } else {
                    let c = self.lista.raton(z.lista, renglon, barra, self.entradas.len(), m);
                    // En el árbol, un clic en la marca abre o cierra la carpeta.
                    if let Some(c) = &c
                        && self.opciones.forma == Forma::Arbol
                        && !c.derecho
                        && !c.medio
                        && let Some(e) = self.entradas.get(self.lista.elegido)
                        && e.directorio
                    {
                        let em = escena.em();
                        let marca = z.lista.x + em / 2 + i32::from(e.hondo) * 2 * em;
                        if (marca..marca + 2 * em).contains(&m.x) {
                            let abrir = !self.abiertas.contains(&e.nombre);
                            return self.desplegar(abrir);
                        }
                    }
                    c
                };
                match clic {
                    Some(c) => {
                        let que = app.clic(&c, ["", "abrir", "menu", ""]);
                        self.hacer(&que, app, (m.x, m.y));
                    }
                    None if m.pulsado(DERECHO) && m.en(z.lista) => self.menu_en(m.x, m.y),
                    None => {}
                }
            }
            _ => {}
        }
    }

    fn dibujar_lista(&mut self, escena: &mut Escena, area: Rect) {
        if area.vacio() {
            return;
        }
        let t = escena.tema;
        let em = escena.em();
        let zona = self.zona;
        let (entradas, o, abiertas) = (&self.entradas, &self.opciones, &self.abiertas);
        if o.forma != Forma::Rejilla {
            self.lista.ajustar(entradas.len(), Lista::visibles(area, escena.alto_fila()));
            self.lista.dibujar(escena, area, entradas.len(), |escena, i, r| {
                let e = &entradas[i];
                let texto = escena.tema.texto;
                for (id, mut c) in repartir_columnas(r, em, &o.columnas) {
                    match id {
                        "nombre" => {
                            let mut corto = e.nombre.as_str();
                            if o.forma == Forma::Arbol {
                                corto = rutas::nombre(corto);
                                let sangria = i32::from(e.hondo) * 2 * em;
                                (c.x, c.ancho) = (c.x + sangria, (c.ancho - sangria).max(0));
                                if e.directorio {
                                    let marca = if abiertas.contains(&e.nombre) { "▾" } else { "▸" };
                                    escena.texto(Rect::nuevo(c.x, c.y, 2 * em, c.alto), marca, t.tenue);
                                }
                                (c.x, c.ancho) = (c.x + 2 * em, (c.ancho - 2 * em).max(0));
                            }
                            if o.iconos {
                                icono(escena, Rect::nuevo(c.x, c.y + 1, 2 * em, c.alto - 2), e);
                                (c.x, c.ancho) = (c.x + 3 * em, (c.ancho - 3 * em).max(0));
                            }
                            let barra = if e.directorio { "/" } else { "" };
                            escena.texto(c, format!("{}{}", corto, barra), if e.directorio { t.acento } else { texto });
                        }
                        "tipo" => escena.texto(c, clase(e).0, t.tenue),
                        "tamano" => match e.datos {
                            Some((tamano, _)) if !e.directorio => escena.texto(c, rutas::tamano(tamano), texto),
                            Some(_) => {}
                            None => escena.texto(c, "ilegible", t.error),
                        },
                        _ => {
                            if let Some((_, fecha)) = e.datos {
                                escena.texto(c, rutas::fecha(fecha, zona), t.tenue);
                            }
                        }
                    }
                }
            });
            return;
        }
        let (columnas, ancho, alto) = rejilla(escena, area);
        let total = entradas.len().div_ceil(columnas);
        let visibles = (area.alto / alto.max(1)).max(1) as usize;
        self.lista.elegido = self.lista.elegido.min(entradas.len().saturating_sub(1));
        // La fila de lo señalado queda a la vista.
        let fila = self.lista.elegido / columnas;
        self.lista.primero = self.lista.primero.min(total.saturating_sub(visibles)).clamp((fila + 1).saturating_sub(visibles), fila);
        let fondo = escena.estilo(Control::Lista, &[]);
        escena.caja(area, &fondo);
        let r = escena.renglon();
        let desde = self.lista.primero * columnas;
        for (n, e) in entradas.iter().skip(desde).take(visibles * columnas).enumerate() {
            let celda = Rect::nuevo(area.x + (n % columnas) as i32 * ancho, area.y + (n / columnas) as i32 * alto, ancho, alto);
            let color = Lista::renglon(escena, celda, desde + n == self.lista.elegido);
            icono(escena, Rect::nuevo(celda.x, celda.y + em / 4, celda.ancho, 2 * r), e);
            let largo = escena.medir(&e.nombre).min(celda.ancho - em);
            let color = if e.directorio { t.acento } else { color };
            escena.texto(Rect::nuevo(celda.x + (celda.ancho - largo) / 2, celda.y + 2 * r + em / 4, largo, r), e.nombre.as_str(), color);
        }
        let grosor = ancho_desplazamiento(escena);
        let barra = Rect::nuevo(area.derecha() - grosor, area.y, grosor, area.alto);
        self.lista.barra.dibujar(escena, barra, self.lista.primero, visibles, total);
    }

    fn dibujar(&mut self, app: &mut App) {
        self.mirar_previa(app);
        let mut escena = app.escena();
        let t = escena.tema;
        let z = zonas(&escena, &self.opciones);
        let ocultos = self.ocultos;
        self.opciones.botones.dibujar(&mut escena, z.botones, |a| a == "ocultos" && ocultos);
        self.campo.dibujar(&mut escena, z.ruta, self.editando);
        encabezados(&mut escena, z.cabecera, &self.opciones.columnas);
        self.dibujar_lista(&mut escena, z.lista);
        if !z.lugares.vacio() {
            let alto = escena.alto_fila();
            for (i, l) in self.lugares().iter().enumerate() {
                let r = Rect::nuevo(z.lugares.x, z.lugares.y + i as i32 * alto, z.lugares.ancho, alto);
                if r.abajo() > z.lugares.abajo() {
                    break;
                }
                let color = Lista::renglon(&mut escena, r, *l == self.ruta);
                let nombre = if l == "/" { "/" } else { rutas::nombre(l) };
                escena.texto(Rect::nuevo(r.x + escena.em() / 2, r.y, r.ancho - escena.em(), r.alto), nombre, color);
            }
        }
        if !z.previa.vacio() {
            let r = escena.renglon();
            match self.previa.as_ref().map(|p| &p.1) {
                Some(Previa::Texto(lineas)) => {
                    for (n, l) in lineas.iter().take((z.previa.alto / r).max(0) as usize).enumerate() {
                        let renglon = Rect::nuevo(z.previa.x, z.previa.y + n as i32 * r, z.previa.ancho, r);
                        escena.texto(renglon, l.as_str(), t.tenue);
                    }
                }
                Some(Previa::Imagen(e)) => escena.caja(z.previa, e),
                Some(Previa::Dicho(texto)) => {
                    escena.texto(Rect::nuevo(z.previa.x, z.previa.y, z.previa.ancho, r), texto.as_str(), t.tenue)
                }
                None => {}
            }
        }
        let estado = if self.estado.is_empty() { format!("{} elementos", self.entradas.len()) } else { self.estado.clone() };
        barra_estado(&mut escena, z.estado, estado, None);
        if let Some(m) = &self.menu {
            m.dibujar(&mut escena);
        }
        if let Some((d, _)) = &mut self.dialogo {
            d.dibujar(&mut escena);
        }
        if let Some(i) = &mut self.impresion {
            i.dibujar(&mut escena);
        }
        app.mostrar(escena);
    }
}

pub fn correr(s: &Sesion, esc: Escritorio) -> Result<(), String> {
    let mut app = App::nueva(esc, "Archivos", 760, 480)?;
    let canal = s.archivos.manija().duplicar_igual().map_err(|e| format!("el canal de archivos: {}", e.nombre()))?;
    let zona = s.configuracion.leer("hora.zona").map(|z| rutas::zona(&z));
    let mut x = Explorador {
        s,
        disco: Rc::new(Cliente::nuevo(nv::Canal::desde_manija(canal))),
        ruta: String::from("/"),
        historial: Vec::new(),
        entradas: Vec::new(),
        ocultos: app.si("ocultos", false),
        lista: Lista::default(),
        campo: Campo::nuevo("/"),
        editando: false,
        llevado: None,
        menu: None,
        unidades: Vec::new(),
        dialogo: None,
        impresion: None,
        estado: String::new(),
        zona: *zona.as_ref().unwrap_or(&0),
        opciones: Opciones::de(&app),
        abiertas: Vec::new(),
        casa: String::from("/"),
        previa: None,
    };
    if let Err(f) = zona {
        x.estado = format!("Las fechas van en UTC: {}", f);
    }
    if let Ok(e) = s.sistema.estado() {
        let casa = rutas::unir("/personas", &e.persona);
        if x.disco.atributos(&casa).is_ok() {
            x.casa = casa;
        }
    }
    let inicial = match s.argumentos.get(1) {
        Some(r) => rutas::normalizar("/", r),
        None => x.casa.clone(),
    };
    x.ir(inicial, false);
    // Si la carpeta pedida no se abrió, se ve la raíz detrás del aviso.
    if x.ruta == "/" {
        x.refrescar();
    }
    loop {
        app.titular(format!("Archivos — {}", x.ruta));
        x.dibujar(&mut app);
        let plazo = if app.opcion("cada").is_some_and(|c| c != "0") {
            Instante::ahora().mas(app.cada(0)).plazo()
        } else {
            PLAZO_INFINITO
        };
        let sucesos = app.esperar(plazo).map_err(|e| format!("se perdió la ventana: {}", e.nombre()))?;
        // Venció el plazo de `cada`: se vuelve a mirar la carpeta.
        if sucesos.is_empty() && x.dialogo.is_none() && x.menu.is_none() {
            x.refrescar();
        }
        for suceso in &sucesos {
            if *suceso == Suceso::Cerrar {
                app.cerrar();
                return Ok(());
            }
            x.suceso(suceso, &mut app);
        }
    }
}
