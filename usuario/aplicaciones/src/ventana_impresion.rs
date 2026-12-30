//! La ventana de impresoras y escáneres: los que hay, buscarlos en la red,
//! agregarlos y ajustarlos, imprimir un archivo, escanear a la carpeta de quien
//! está y ver la cola.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use aplicaciones::rutas;
use archivos::Cliente as Archivos;
use archivos::protocolo::abrir;
use biblioteca as nv;
use comun::archivos::ErrorArchivos;
use dibujo::Rect;
use entorno::sesion::Sesion;
use entorno::ventanas::{Escritorio, Suceso};
use impresion::Cliente;
use nv::tiempo::Instante;

use crate::base::{App, Escena};
use crate::controles::{
    Botones, Campo, Dialogo, IZQUIERDO, Lista, Raton, ancho_desplazamiento, barra_estado, parte, repartir, todo,
};
use crate::imprimir::{self, Impresion, MAX_DOCUMENTO};

/// La página escaneada más grande que se guarda.
const MAX_PAGINA: usize = 512 << 20;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Vista {
    Impresoras,
    Escaneres,
    Trabajos,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Que {
    Ver(Vista),
    Buscar,
    Agregar,
    Archivo,
    Estado,
    Predeterminada,
    Ajustar,
    Quitar,
    Escanear,
    CancelarTrabajo,
}

/// Para qué es el diálogo abierto.
enum Para {
    Nada,
    Agregar,
    Archivo,
    Ajustar(String),
    Escanear(String),
    Quitar(String),
}

/// Una línea de la lista: con qué se la nombra en las órdenes y cómo se ve.
struct Fila {
    clave: String,
    texto: String,
}

struct Ventana<'s> {
    s: &'s Sesion,
    cliente: Cliente,
    disco: Archivos,
    vista: Vista,
    filas: Vec<Fila>,
    lista: Lista,
    /// Lo último que pasó.
    estado: String,
    /// El escaneo que se está esperando.
    escaneo: Option<u32>,
    dialogo: Option<(Dialogo, Para)>,
    impresion: Option<Impresion>,
    /// Los de cada vista, según su orden.
    botones: Vec<(Vista, Botones)>,
    partes: Vec<&'static str>,
}

const BOTONES: [(&str, &str); 12] = [
    ("impresoras", "Impresoras"),
    ("escaneres", "Escáneres"),
    ("trabajos", "Trabajos"),
    ("buscar", "Buscar en la red"),
    ("agregar", "Agregar"),
    ("imprimir", "Imprimir archivo"),
    ("estado", "Estado"),
    ("predeterminada", "Predeterminada"),
    ("ajustar", "Ajustar"),
    ("escanear", "Escanear"),
    ("quitar", "Quitar"),
    ("cancelar", "Cancelar trabajo"),
];
const PARTES: [&str; 3] = ["botones", "lista", "estado"];
const CADA: u64 = 2000;

fn que(accion: &str) -> Option<Que> {
    Some(match accion {
        "impresoras" => Que::Ver(Vista::Impresoras),
        "escaneres" => Que::Ver(Vista::Escaneres),
        "trabajos" => Que::Ver(Vista::Trabajos),
        "buscar" => Que::Buscar,
        "agregar" => Que::Agregar,
        "imprimir" => Que::Archivo,
        "estado" => Que::Estado,
        "predeterminada" => Que::Predeterminada,
        "ajustar" => Que::Ajustar,
        "escanear" => Que::Escanear,
        "quitar" => Que::Quitar,
        "cancelar" => Que::CancelarTrabajo,
        _ => return None,
    })
}

/// Si ese botón va en esa vista.
fn toca(vista: Vista, accion: &str) -> bool {
    match accion {
        "impresoras" | "escaneres" | "trabajos" => true,
        "buscar" | "agregar" | "estado" | "quitar" => vista != Vista::Trabajos,
        "imprimir" | "predeterminada" | "ajustar" => vista == Vista::Impresoras,
        "escanear" => vista == Vista::Escaneres,
        "cancelar" => vista == Vista::Trabajos,
        _ => false,
    }
}

/// El valor de `clave=` en una línea, hasta donde empieza `hasta`.
fn entre<'a>(linea: &'a str, clave: &str, hasta: Option<&str>) -> &'a str {
    let Some((_, resto)) = linea.split_once(clave) else { return "" };
    match hasta.and_then(|h| resto.split_once(h)) {
        Some((v, _)) => v,
        None => resto,
    }
}

fn filas_de(vista: Vista, texto: &str) -> Vec<Fila> {
    texto
        .lines()
        .filter_map(|l| match vista {
            Vista::Trabajos => {
                let clave = l.strip_prefix("trabajo=")?.split_whitespace().next()?;
                Some(Fila { clave: String::from(clave), texto: String::from(l) })
            }
            _ => {
                let resto = l.strip_prefix(if vista == Vista::Impresoras { "impresora=" } else { "escáner=" })?;
                let nombre = resto.split_whitespace().next()?;
                let camino = entre(l, " camino=", Some(" modelo="));
                let modelo = entre(l, " modelo=", None);
                let marca = match modelo.strip_suffix(" (predeterminada)") {
                    Some(m) => format!("{} · predeterminada", m),
                    None => String::from(modelo),
                };
                let texto = format!("{} · {} · {}", nombre, marca.trim(), camino);
                Some(Fila { clave: String::from(nombre), texto })
            }
        })
        .collect()
}

fn extension(tipo: &str) -> &'static str {
    match tipo {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "application/pdf" => "pdf",
        "image/tiff" => "tif",
        "image/bmp" => "bmp",
        "image/x-portable-anymap" => "pnm",
        _ => "bin",
    }
}

impl Ventana<'_> {
    fn opciones(&mut self, app: &App) {
        self.botones = [Vista::Impresoras, Vista::Escaneres, Vista::Trabajos]
            .into_iter()
            .map(|v| {
                let suyos: Vec<_> = BOTONES.iter().copied().filter(|b| toca(v, b.0)).collect();
                (v, Botones::nuevos(app, &suyos, &[]))
            })
            .collect();
        self.partes = app.partes(&PARTES);
    }

    fn botones(&self) -> Option<&Botones> {
        self.botones.iter().find(|b| b.0 == self.vista).map(|b| &b.1)
    }

    fn orden(&mut self, linea: &str) -> Option<String> {
        match self.cliente.orden(linea) {
            Ok(t) => Some(t),
            Err(e) => {
                self.estado = e;
                None
            }
        }
    }

    fn fallo(&mut self, titulo: &str, texto: impl Into<String>) {
        self.dialogo = Some((Dialogo::error(titulo, texto), Para::Nada));
    }

    fn medir(&mut self) {
        let orden = match self.vista {
            Vista::Impresoras => "impresoras",
            Vista::Escaneres => "escaneres",
            Vista::Trabajos => "trabajos",
        };
        if let Some(t) = self.orden(orden) {
            let elegida = self.filas.get(self.lista.elegido).map(|f| f.clave.clone());
            self.filas = filas_de(self.vista, &t);
            // La elegida sigue siendo la misma aunque la lista cambie.
            if let Some(i) = elegida.and_then(|c| self.filas.iter().position(|f| f.clave == c)) {
                self.lista.elegido = i;
            }
        }
    }

    fn elegida(&mut self) -> Option<String> {
        let c = self.filas.get(self.lista.elegido).map(|f| f.clave.clone());
        if c.is_none() {
            self.estado = String::from("Elija una de la lista");
        }
        c
    }

    fn preguntar(&mut self, titulo: &str, texto: &str, inicial: &str, aceptar: &'static str, para: Para) {
        let d = Dialogo::nuevo(titulo, texto, Some(Campo::nuevo(inicial)), &[aceptar, "Cancelar"]);
        self.dialogo = Some((d, para));
    }

    fn pulsar(&mut self, accion: &str, app: &mut App) {
        let Some(que) = que(accion).filter(|_| toca(self.vista, accion)) else { return };
        match que {
            Que::Ver(v) => {
                self.vista = v;
                self.filas.clear();
                self.lista = Lista::default();
                self.estado.clear();
                self.medir();
            }
            Que::Buscar => {
                self.estado = String::from("Buscando en la red…");
                self.dibujar(app);
                if let Some(t) = self.orden("buscar") {
                    self.estado = t.lines().collect::<Vec<_>>().join(" · ");
                }
                self.medir();
            }
            Que::Agregar => self.preguntar(
                "Agregar por su dirección",
                "La dirección (ipp://, ipps://, lpd://, socket://, http://, https:// o sane://), después un nombre si quiere \
                 y «escaner» si lo es.",
                if self.vista == Vista::Escaneres { "http://equipo  escaner" } else { "ipp://equipo/ipp/print" },
                "Agregar",
                Para::Agregar,
            ),
            Que::Archivo => {
                let carpeta = self.carpeta();
                self.preguntar("Imprimir un archivo", "Su ruta:", &format!("{}/", carpeta.trim_end_matches('/')), "Seguir", Para::Archivo);
            }
            Que::Estado => {
                let Some(n) = self.elegida() else { return };
                self.estado = String::from("Preguntando…");
                self.dibujar(app);
                self.estado.clear();
                match self.cliente.orden(&format!("estado {}", n)) {
                    Ok(t) => self.dialogo = Some((Dialogo::nuevo(format!("Estado de {}", n), t, None, &["Cerrar"]), Para::Nada)),
                    Err(e) => self.fallo("No se pudo saber el estado", e),
                }
            }
            Que::Predeterminada => {
                let Some(n) = self.elegida() else { return };
                if let Some(t) = self.orden(&format!("predeterminada {}", n)) {
                    self.estado = t;
                }
                self.medir();
            }
            Que::Ajustar => {
                let Some(n) = self.elegida() else { return };
                self.preguntar(
                    "Ajustar",
                    "Una o varias: papel=carta color=si duplex=largo calidad=alta copias=1 lenguaje=auto huella=… \
                     usuario=… clave=… (la clave va al final).",
                    "",
                    "Guardar",
                    Para::Ajustar(n),
                );
            }
            Que::Quitar => {
                let Some(n) = self.elegida() else { return };
                if !app.confirmar() {
                    return self.contestar(0, String::new(), Para::Quitar(n));
                }
                let d = Dialogo::nuevo("Quitar", format!("¿Quitar «{}»?", n), None, &["Quitar", "Cancelar"]);
                self.dialogo = Some((d, Para::Quitar(n)));
            }
            Que::Escanear => {
                let Some(n) = self.elegida() else { return };
                if self.escaneo.is_some() {
                    self.estado = String::from("Ya hay un escaneo en marcha");
                    return;
                }
                self.preguntar(
                    "Escanear",
                    "fuente=plana, alimentador o doble; color=color, gris o bn; ppp= los puntos por pulgada.",
                    "fuente=plana color=color ppp=300",
                    "Escanear",
                    Para::Escanear(n),
                );
            }
            Que::CancelarTrabajo => {
                let Some(n) = self.elegida() else { return };
                if let Some(t) = self.orden(&format!("cancelar {}", n)) {
                    self.estado = t;
                }
                self.medir();
            }
        }
    }

    /// La carpeta de quien está.
    fn carpeta(&self) -> String {
        match self.s.sistema.estado() {
            Ok(e) if self.disco.atributos(&rutas::unir("/personas", &e.persona)).is_ok() => rutas::unir("/personas", &e.persona),
            _ => String::from("/"),
        }
    }

    fn abrir_impresion(&mut self, ruta: &str) {
        let leido = (|| -> Result<Vec<u8>, String> {
            let a = self.disco.abrir_lectura(ruta).map_err(|e| format!("{}: {}", ruta, e))?;
            if a.atributos.tamano > MAX_DOCUMENTO {
                return Err(format!("{} pasa de {}", ruta, rutas::tamano(MAX_DOCUMENTO)));
            }
            let datos = a.leer_todo().map_err(|e| format!("{}: {}", ruta, e))?;
            imprimir::imprimible(&datos)?;
            Ok(datos)
        })();
        match leido.and_then(|d| Impresion::abrir(self.s, rutas::nombre(ruta), d, "auto")) {
            Ok(x) => self.impresion = Some(x),
            Err(e) => self.fallo("No se puede imprimir", e),
        }
    }

    fn contestar(&mut self, boton: usize, valor: String, para: Para) {
        if boton != 0 {
            return;
        }
        let valor = valor.trim();
        match para {
            Para::Nada => {}
            Para::Agregar => {
                match self.cliente.orden(&format!("agregar {}", valor)) {
                    Ok(t) => self.estado = t,
                    Err(e) => self.fallo("No se pudo agregar", e),
                }
                self.medir();
            }
            Para::Archivo => {
                let ruta = rutas::normalizar("/", valor);
                self.abrir_impresion(&ruta);
            }
            Para::Ajustar(n) => match self.cliente.orden(&format!("ajustar {} {}", n, valor)) {
                Ok(t) => self.estado = t,
                Err(e) => self.fallo("No se pudo ajustar", e),
            },
            Para::Quitar(n) => {
                match self.cliente.orden(&format!("quitar {}", n)) {
                    Ok(t) => self.estado = t,
                    Err(e) => self.fallo("No se pudo quitar", e),
                }
                self.medir();
            }
            Para::Escanear(n) => match self.cliente.orden(&format!("escanear {} {}", n, valor)) {
                Ok(t) => {
                    self.escaneo = t.split_whitespace().find_map(|p| p.strip_prefix("escaneo=")).and_then(|x| x.parse().ok());
                    self.estado = String::from("Escaneando…");
                }
                Err(e) => self.fallo("No se pudo escanear", e),
            },
        }
    }

    /// Guarda una página sin pisar nada: si el nombre está, prueba el siguiente.
    fn guardar_pagina(&self, id: u32, pagina: u32, tipo: &str) -> Result<String, String> {
        let mut datos = Vec::new();
        loop {
            let trozo = self.cliente.leer_escaneo(id, pagina, datos.len() as u64)?;
            if trozo.is_empty() {
                break;
            }
            if datos.len().saturating_add(trozo.len()) > MAX_PAGINA {
                return Err(String::from("la página es demasiado grande"));
            }
            datos.try_reserve(trozo.len()).map_err(|_| String::from("sin memoria para la página"))?;
            datos.extend_from_slice(&trozo);
        }
        let carpeta = self.carpeta();
        for intento in 1..1000u32 {
            let ruta = rutas::unir(&carpeta, &format!("escaneo-{}-{}.{}", intento, pagina.saturating_add(1), extension(tipo)));
            let a = match self.disco.abrir(&ruta, abrir::ESCRIBIR | abrir::CREAR | abrir::EXCLUSIVO, 0o644) {
                Ok(a) => a,
                Err(e) if e.es(ErrorArchivos::YaExiste) => continue,
                Err(e) => return Err(format!("{}: {}", ruta, e)),
            };
            let n = a.escribir(&datos).map_err(|e| format!("{}: {}", ruta, e))?;
            if n != datos.len() {
                return Err(format!("{}: solo se escribieron {} de {} bytes", ruta, n, datos.len()));
            }
            a.vaciar().map_err(|e| format!("{}: {}", ruta, e))?;
            return Ok(ruta);
        }
        Err(format!("en {} no queda un nombre libre para la página", carpeta))
    }

    /// Mira cómo va el escaneo y, al terminar, guarda sus páginas.
    fn mirar_escaneo(&mut self) {
        let Some(id) = self.escaneo else { return };
        let Some(detalle) = self.orden(&format!("escaneo {}", id)) else {
            self.escaneo = None;
            return;
        };
        let primera = detalle.lines().next().unwrap_or_default();
        let estado = entre(primera, " estado=", None);
        if estado == "escaneando" {
            let paginas = entre(primera, " páginas=", Some(" "));
            self.estado = format!("Escaneando… {} página(s)", paginas);
            return;
        }
        self.escaneo = None;
        let mut guardadas = Vec::new();
        let mut fallos = Vec::new();
        if estado != "terminado" {
            fallos.push(String::from(estado));
        }
        // Las páginas que llegaron se guardan aunque después haya fallado.
        for l in detalle.lines().filter(|l| l.starts_with("pagina=")) {
            let Ok(k) = entre(l, "pagina=", Some(" ")).parse::<u32>() else { continue };
            match self.guardar_pagina(id, k, entre(l, " tipo=", Some(" "))) {
                Ok(r) => guardadas.push(r),
                Err(e) => fallos.push(e),
            }
        }
        // Lo que no se pudo guardar se queda en el servicio.
        if fallos.is_empty() {
            let _ = self.cliente.orden(&format!("descartar {}", id));
            self.estado = format!("Guardado: {}", guardadas.join(", "));
        } else {
            if !guardadas.is_empty() {
                fallos.push(format!("Guardado: {}", guardadas.join(", ")));
            }
            self.estado.clear();
            self.fallo("El escaneo falló", fallos.join("\n"));
        }
    }

    fn zonas(&self, escena: &Escena) -> (Rect, Rect, Rect) {
        let (em, r) = (escena.em(), escena.renglon());
        let alto = |p: &str| match p {
            "botones" => self.botones().map_or(0, |b| b.alto(escena)),
            "estado" => r + em / 2,
            _ => 0,
        };
        let l = repartir(&self.partes, todo(escena), alto);
        let dentro = |p: &str| {
            let p = parte(&l, p);
            if p.vacio() { p } else { Rect::nuevo(em / 2, p.y, escena.ancho - em, (p.alto - em / 2).max(0)) }
        };
        (parte(&l, "botones"), dentro("lista"), dentro("estado"))
    }

    fn suceso(&mut self, x: &Suceso, app: &mut App) {
        if *x == Suceso::Tema {
            return self.opciones(app);
        }
        let escena = app.escena();
        if let Some(i) = &mut self.impresion {
            match i.suceso(&escena, x, &app.esc) {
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
            if let Some(b) = d.suceso(&escena, x, &app.esc)
                && let Some((d, para)) = self.dialogo.take()
            {
                self.contestar(b, d.campo.map(|c| c.valor()).unwrap_or_default(), para);
            }
            return;
        }
        let (botones, lista, _) = self.zonas(&escena);
        let r = escena.alto_fila();
        let visibles = Lista::visibles(lista, r);
        let total = self.filas.len();
        match x {
            Suceso::Tecla(t) if t.presionada => {
                if let Some(a) = app.atajo(t, &[]) {
                    self.pulsar(&a, app);
                } else {
                    self.lista.tecla(t, total, visibles);
                }
            }
            Suceso::Rueda { pasos, .. } => self.lista.rueda(*pasos, total, visibles),
            Suceso::Raton { .. } => {
                let Some(m) = Raton::de(x) else { return };
                if m.pulsado(IZQUIERDO)
                    && let Some(a) = self.botones().and_then(|b| b.en(&escena, botones, m))
                {
                    return self.pulsar(a, app);
                }
                let barra = ancho_desplazamiento(&escena);
                if let Some(c) = self.lista.raton(lista, r, barra, total, m) {
                    self.pulsar(&app.clic(&c, [""; 4]), app);
                }
            }
            _ => {}
        }
    }

    fn dibujar(&mut self, app: &mut App) {
        let mut escena = app.escena();
        let t = escena.tema;
        let (botones, lista, estado) = self.zonas(&escena);
        let vista = self.vista;
        if let Some(b) = self.botones() {
            b.dibujar(&mut escena, botones, |a| que(a) == Some(Que::Ver(vista)));
        }
        let (em, r) = (escena.em(), escena.renglon());
        self.lista.ajustar(self.filas.len(), Lista::visibles(lista, escena.alto_fila()));
        let filas = &self.filas;
        self.lista.dibujar(&mut escena, lista, filas.len(), |escena, i, rect| {
            if let Some(f) = filas.get(i) {
                escena.texto(Rect::nuevo(rect.x + em / 2, rect.y, rect.ancho - em, rect.alto), f.texto.as_str(), escena.tema.texto);
            }
        });
        if filas.is_empty() && !lista.vacio() {
            let vacio = match self.vista {
                Vista::Impresoras => "No hay impresoras: enchufe una, búsquela en la red o agregue su dirección",
                Vista::Escaneres => "No hay escáneres: enchufe uno, búsquelo en la red o agregue su dirección",
                Vista::Trabajos => "No hay trabajos",
            };
            escena.texto(Rect::nuevo(lista.x + em / 2, lista.y, lista.ancho - em, r), vacio, t.tenue);
        }
        barra_estado(&mut escena, estado, self.estado.to_string(), None);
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
    let mut app = App::nueva(esc, "Impresoras y escáneres", 760, 480)?;
    let disco = s.archivos.manija().duplicar_igual().map_err(|e| format!("el canal de archivos: {}", e.nombre()))?;
    let mut x = Ventana {
        s,
        cliente: imprimir::conectar(s)?,
        disco: Archivos::nuevo(nv::Canal::desde_manija(disco)),
        vista: Vista::Impresoras,
        filas: Vec::new(),
        lista: Lista::default(),
        estado: String::new(),
        escaneo: None,
        dialogo: None,
        impresion: None,
        botones: Vec::new(),
        partes: Vec::new(),
    };
    x.opciones(&app);
    let mut proxima = Instante::ahora();
    loop {
        if proxima.vencido() {
            x.medir();
            x.mirar_escaneo();
            proxima = Instante::ahora().mas(app.cada(CADA));
        }
        x.dibujar(&mut app);
        let sucesos = app.esperar(proxima.plazo()).map_err(|e| format!("se perdió la ventana: {}", e.nombre()))?;
        for suceso in &sucesos {
            if *suceso == Suceso::Cerrar {
                app.cerrar();
                return Ok(());
            }
            x.suceso(suceso, &mut app);
        }
    }
}
