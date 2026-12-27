//! El editor de texto. Con el archivo de configuración, además, dice tras
//! guardar lo que el servicio no aceptó y pide el super sudo para lo protegido.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use aplicaciones::{protegidas, rutas};
use aplicaciones::texto::{Buffer, Pos};
use archivos::Cliente;
use archivos::protocolo::abrir;
use biblioteca as nv;
use comun::archivos::ErrorArchivos;
use dibujo::Rect;
use entorno::ancla::proteccion;
use entorno::configuracion;
use entorno::sesion::{self, Sesion};
use entorno::terminal::{Tecla, tecla};
use entorno::ventanas::{Escritorio, NOMBRE_APLICACIONES, Suceso};
use nv::Canal;
use nv::interfaz::PLAZO_INFINITO;

use crate::base::{App, Escena, Pieza};
use crate::dedo::{self, Dedo, Mirada};
use crate::imprimir::{self, Impresion};
use crate::controles::{
    Barra, Campo, DERECHO, DeMenu, Dialogo, IZQUIERDO, Menu, Raton, ancho_barra, boton, botonera, pide_menu,
};

const F3: u16 = tecla::F1 + 2;
/// Más que esto no se abre: cabe entero en memoria.
const MAX_ARCHIVO: u64 = 64 * 1024 * 1024;

const GUARDAR: u32 = 0;
const DESHACER: u32 = 1;
const REHACER: u32 = 2;
const COPIAR: u32 = 3;
const CORTAR: u32 = 4;
const PEGAR: u32 = 5;
const BUSCAR: u32 = 6;
const GUARDAR_COMO: u32 = 7;
const TODO: u32 = 8;
const IMPRIMIR: u32 = 10;

const BOTONES: [&str; 7] = ["Guardar", "Deshacer", "Rehacer", "Copiar", "Cortar", "Pegar", "Buscar"];
/// Con la configuración abierta hay además este: es donde se cambian los
/// ajustes.
const BOTONES_DE_AJUSTES: [&str; 8] =
    ["Guardar", "Deshacer", "Rehacer", "Copiar", "Cortar", "Pegar", "Buscar", "Distribuciones"];
const DISTRIBUCIONES: u32 = 9;

enum Para {
    Nada,
    /// `true`: cerrar después.
    GuardarComo(bool),
    Cerrar,
    /// Guardar en `/sistema` con la conexión del dueño.
    ConSuperSudo(bool),
    SuperSudo,
}

struct Editor<'s> {
    s: &'s Sesion,
    disco: Cliente,
    ruta: Option<String>,
    texto: Buffer,
    cursor: Pos,
    ancla: Option<Pos>,
    primera: usize,
    izquierda: usize,
    seguir: bool,
    barra: Barra,
    arrastrando: bool,
    buscando: Option<Campo>,
    menu: Option<Menu>,
    dialogo: Option<(Dialogo, Para)>,
    /// La lectura que acompaña al diálogo del super sudo.
    dedo: Option<Dedo>,
    impresion: Option<Impresion>,
    estado: String,
    salir: bool,
}

struct Zonas {
    botones: Vec<Rect>,
    buscar: Rect,
    numeros: Rect,
    texto: Rect,
    barra: Rect,
    estado: Rect,
}

impl Editor<'_> {
    fn zonas(&self, escena: &Escena) -> Zonas {
        let (botones, mut y) = botonera(escena, self.botones());
        let (em, r) = (escena.em(), escena.renglon());
        let buscar = Rect::nuevo(9 * em, y, escena.ancho - 10 * em, 24 * escena.e);
        if self.buscando.is_some() {
            y = buscar.abajo() + em / 2;
        }
        let estado = Rect::nuevo(em / 2, escena.alto - r, escena.ancho - em, r);
        let digitos = 1 + self.texto.lineas().checked_ilog10().unwrap_or(0) as i32;
        let numeros = Rect::nuevo(0, y, (digitos + 2) * em, estado.y - y);
        let barra = Rect::nuevo(escena.ancho - ancho_barra(escena.e), y, ancho_barra(escena.e), numeros.alto);
        let texto = Rect::nuevo(numeros.derecha(), y, barra.x - numeros.derecha(), numeros.alto);
        Zonas { botones, buscar, numeros, texto, barra, estado }
    }

    /// Abre el diálogo de impresión con lo que se está editando, guardado o no.
    fn imprimir(&mut self) {
        let nombre = self.ruta.as_deref().map_or("sin nombre", rutas::nombre);
        match Impresion::abrir(self.s, nombre, self.texto.texto().into_bytes(), "texto") {
            Ok(x) => self.impresion = Some(x),
            Err(texto) => self.fallo("No se puede imprimir", texto),
        }
    }

    fn fallo(&mut self, que: &str, texto: String) {
        self.dialogo = Some((Dialogo::error(que, texto), Para::Nada));
    }

    fn tramo(&self) -> Option<(Pos, Pos)> {
        self.ancla.filter(|&a| a != self.cursor).map(|a| (a.min(self.cursor), a.max(self.cursor)))
    }

    fn mover(&mut self, a: Pos, marcando: bool) {
        self.ancla = if marcando { self.ancla.or(Some(self.cursor)) } else { None };
        self.cursor = self.texto.ajustar(a);
        self.seguir = true;
    }

    /// Cambia lo elegido (o mete en el cursor) `nuevo`.
    fn meter(&mut self, nuevo: &str, tecleado: bool) {
        let (a, b) = self.tramo().unwrap_or((self.cursor, self.cursor));
        self.cursor = self.texto.reemplazar(a, b, nuevo, self.cursor, tecleado && a == b);
        self.ancla = None;
        self.seguir = true;
    }

    fn cargar(&mut self, ruta: String) {
        let leido = (|| {
            let a = match self.disco.abrir_lectura(&ruta) {
                Ok(a) => a,
                Err(e) if e.es(ErrorArchivos::NoExiste) => return Ok(None),
                Err(e) => return Err(format!("{}: {}", ruta, e)),
            };
            if a.atributos.tamano > MAX_ARCHIVO {
                return Err(format!("{} pesa {}: el editor abre hasta {}", ruta, rutas::tamano(a.atributos.tamano), rutas::tamano(MAX_ARCHIVO)));
            }
            let bytes = a.leer_todo().map_err(|e| format!("{}: {}", ruta, e))?;
            String::from_utf8(bytes)
                .map(Some)
                .map_err(|e| format!("{}: no es texto UTF-8 (byte {}): no se abre para no dañarlo", ruta, e.utf8_error().valid_up_to()))
        })();
        match leido {
            Ok(t) => {
                if t.is_none() {
                    self.estado = String::from("Archivo nuevo");
                }
                self.texto = Buffer::nuevo(t.as_deref().unwrap_or(""));
                self.ruta = Some(ruta);
            }
            // Sin ruta: guardar no puede pisar lo que no se leyó.
            Err(texto) => self.fallo("No se pudo abrir", texto),
        }
    }

    fn escribir_en(disco: &Cliente, ruta: &str, datos: &[u8]) -> Result<(), archivos::ErrorServicio> {
        // Se escribe encima y se recorta al final: si falla a la mitad no queda vacío.
        let a = disco.abrir(ruta, abrir::ESCRIBIR | abrir::CREAR, 0o644)?;
        let n = a.escribir(datos)?;
        if n != datos.len() {
            return Err(archivos::ErrorServicio::Archivos {
                error: ErrorArchivos::SinEspacio,
                texto: format!("solo se escribieron {} de {} bytes", n, datos.len()),
            });
        }
        a.truncar(datos.len() as u64)?;
        a.vaciar()
    }

    fn guardar(&mut self, cerrar: bool) {
        let Some(ruta) = self.ruta.clone() else { return self.pedir_ruta(cerrar) };
        match Editor::escribir_en(&self.disco, &ruta, self.texto.texto().as_bytes()) {
            Ok(()) => self.guardado(&ruta, cerrar),
            Err(e) if e.es(ErrorArchivos::SinPermiso) && rutas::dentro(&ruta, "/sistema") => {
                let texto = format!("{}: {}\nCon el super sudo se puede guardar.", ruta, e);
                let mut campo = Campo::nuevo("");
                campo.oculto = true;
                self.dedo = Dedo::pedir(&self.s.ancla, proteccion::SISTEMA, 1);
                let texto = if self.dedo.is_some() { format!("{}\n{}", texto, dedo::AVISO) } else { texto };
                let d = Dialogo::nuevo("Sin permiso: super sudo", texto, Some(campo), &["Guardar", "Cancelar"]);
                self.dialogo = Some((d, Para::ConSuperSudo(cerrar)));
            }
            Err(e) => self.fallo("No se pudo guardar", format!("{}: {}", ruta, e)),
        }
    }

    /// Sin clave: ya lo levantó el dedo.
    fn guardar_con_super_sudo(&mut self, clave: Option<&[u8]>, cerrar: bool) {
        let Some(ruta) = self.ruta.clone() else { return };
        let ancla = &self.s.ancla;
        let hecho = (|| {
            if let Some(clave) = clave {
                ancla.levantar(proteccion::SISTEMA, 1, clave).map_err(|f| format!("{}", f))?;
            }
            let escrito = ancla.archivos().map_err(|f| format!("{}", f)).and_then(|c| {
                Editor::escribir_en(&Cliente::nuevo(c), &ruta, self.texto.texto().as_bytes())
                    .map_err(|e| format!("{}: {}", ruta, e))
            });
            let bajado = ancla.bajar().map_err(|f| format!("el super sudo no se pudo bajar: {}", f));
            escrito.and(bajado)
        })();
        match hecho {
            Ok(()) => self.guardado(&ruta, cerrar),
            Err(texto) => self.fallo("No se pudo guardar", texto),
        }
    }

    fn guardado(&mut self, ruta: &str, cerrar: bool) {
        self.texto.marcar_guardado();
        self.estado = format!("Guardado: {}", ruta);
        if ruta == configuracion::RUTA {
            self.revisar_configuracion();
        }
        // Con algo que decir, la ventana se queda hasta que se lea.
        self.salir = cerrar && self.dialogo.is_none();
    }

    /// Las claves protegidas cuyo valor escrito no es el que rige.
    fn pendientes(&self) -> Result<Vec<String>, String> {
        let mut lista = Vec::new();
        for (clave, escrito) in protegidas::escritas(&self.texto.texto()) {
            let rige = self.s.configuracion.leer(clave).map_err(|f| format!("{}: {}", clave, f))?;
            if !protegidas::iguales(&escrito, &rige) {
                lista.push(format!("{} = {} (rige «{}»)", clave, escrito, rige));
            }
        }
        Ok(lista)
    }

    fn revisar_configuracion(&mut self) {
        let c = &self.s.configuracion;
        let problemas = c.aplicar(None).and_then(|_| c.problemas());
        let mut problemas = match problemas {
            Ok(p) => p,
            Err(f) => return self.fallo("La configuración se guardó pero no se pudo comprobar", format!("{}", f)),
        };
        let pendientes = match self.pendientes() {
            Ok(p) => p,
            Err(texto) => {
                problemas.push(texto);
                Vec::new()
            }
        };
        if !pendientes.is_empty() {
            // Si el ancla no protege lo del sistema, no hace falta la clave.
            if self.s.ancla.estado().is_ok_and(|e| e.abiertas() & proteccion::SISTEMA != 0) {
                return self.aplicar_protegidas();
            }
            let texto = format!(
                "{}\n\nPiden super sudo y siguen pendientes:\n{}",
                problemas.join("\n"),
                pendientes.join("\n")
            );
            let mut campo = Campo::nuevo("");
            campo.oculto = true;
            self.dedo = Dedo::pedir(&self.s.ancla, proteccion::SISTEMA, 1);
            let mut texto = String::from(texto.trim_start());
            if self.dedo.is_some() {
                texto = format!("{}\n{}", texto, dedo::AVISO);
            }
            let d = Dialogo::nuevo("Super sudo", texto, Some(campo), &["Aplicar", "Dejar pendiente"]);
            self.dialogo = Some((d, Para::SuperSudo));
        } else if !problemas.is_empty() {
            self.fallo("La configuración tiene problemas", problemas.join("\n"));
        }
    }

    fn aplicar_y_bajar(&mut self) {
        self.aplicar_protegidas();
        if let Err(f) = self.s.ancla.bajar() {
            self.fallo("El super sudo no se pudo bajar", format!("{}", f));
        }
    }

    /// Si el dedo levantó, hace lo que el diálogo abierto iba a hacer.
    fn mirar_dedo(&mut self) {
        let Some(dedo) = &mut self.dedo else { return };
        match dedo.mirar(&self.s.ancla) {
            Mirada::Sigue => {}
            Mirada::No(texto) => {
                self.dedo = None;
                self.estado = format!("el dedo no sirvió ({}): escriba la clave", texto);
            }
            Mirada::Levantado => {
                self.dedo = None;
                match self.dialogo.take() {
                    Some((_, Para::ConSuperSudo(cerrar))) => self.guardar_con_super_sudo(None, cerrar),
                    Some((_, Para::SuperSudo)) => self.aplicar_y_bajar(),
                    otro => self.dialogo = otro,
                }
            }
        }
    }

    fn aplicar_protegidas(&mut self) {
        match self.s.configuracion.aplicar(Some(&self.s.ancla)) {
            Ok(p) if p.is_empty() => self.estado = String::from("Guardado y aplicado"),
            Ok(p) => self.fallo("La configuración tiene problemas", p.join("\n")),
            Err(f) => self.fallo("No se pudo aplicar", format!("{}", f)),
        }
    }

    fn pedir_ruta(&mut self, cerrar: bool) {
        let inicial = self.ruta.clone().unwrap_or_else(|| match self.s.sistema.estado() {
            Ok(e) => format!("/personas/{}/", e.persona),
            Err(_) => String::from("/"),
        });
        let d = Dialogo::nuevo("Guardar como", "Ruta:", Some(Campo::nuevo(&inicial)), &["Guardar", "Cancelar"]);
        self.dialogo = Some((d, Para::GuardarComo(cerrar)));
    }

    fn contestar(&mut self, boton: usize) {
        let Some((d, para)) = self.dialogo.take() else { return };
        if let Some(dedo) = self.dedo.take() {
            dedo.soltar(&self.s.ancla);
        }
        let valor = d.campo.as_ref().map(Campo::valor).unwrap_or_default();
        match para {
            Para::Cerrar => match boton {
                0 => self.guardar(true),
                1 => self.salir = true,
                _ => {}
            },
            _ if boton != 0 => {}
            Para::GuardarComo(cerrar) => {
                if valor.is_empty() || valor.ends_with('/') {
                    return self.fallo("No se pudo guardar", format!("«{}» no es un archivo", valor));
                }
                self.ruta = Some(rutas::normalizar("/", &valor));
                self.guardar(cerrar);
            }
            Para::ConSuperSudo(cerrar) => self.guardar_con_super_sudo(Some(valor.as_bytes()), cerrar),
            Para::SuperSudo => {
                if let Err(f) = self.s.ancla.levantar(proteccion::SISTEMA, 1, valor.as_bytes()) {
                    return self.fallo("El super sudo no se levantó", format!("{}", f));
                }
                self.aplicar_y_bajar();
            }
            Para::Nada => {}
        }
    }

    fn cerrar(&mut self) {
        self.menu = None;
        if !self.texto.modificado() {
            self.salir = true;
            return;
        }
        let texto = "Hay cambios sin guardar.";
        let d = Dialogo::nuevo("Cerrar", texto, None, &["Guardar", "Descartar", "Cancelar"]);
        self.dialogo = Some((d, Para::Cerrar));
    }

    fn buscar(&mut self, atras: bool) {
        let Some(que) = self.buscando.as_ref().map(Campo::valor) else { return };
        let desde = match self.tramo() {
            Some((a, b)) => {
                if atras { a } else { b }
            }
            None => self.cursor,
        };
        match self.texto.buscar(&que, desde, atras) {
            Some((a, b)) => {
                (self.ancla, self.cursor, self.seguir) = (Some(a), b, true);
                self.estado.clear();
            }
            None => self.estado = format!("No se encontró «{}»", que),
        }
    }

    fn botones(&self) -> &'static [&'static str] {
        if self.ruta.as_deref() == Some(configuracion::RUTA) { &BOTONES_DE_AJUSTES } else { &BOTONES }
    }

    fn abrir_distribuciones(&mut self, app: &App) {
        let hecho = app.esc.0.conectar_canal().and_then(|c| {
            self.s.sistema.lanzar(NOMBRE_APLICACIONES, &["distribuciones"], &[(sesion::ESCRITORIO, &c)])
        });
        if let Err(f) = hecho {
            self.fallo("No se pudo abrir", format!("{}", f));
        }
    }

    fn hacer(&mut self, que: u32, app: &App) {
        match que {
            DISTRIBUCIONES => self.abrir_distribuciones(app),
            GUARDAR => self.guardar(false),
            IMPRIMIR => self.imprimir(),
            GUARDAR_COMO => self.pedir_ruta(false),
            DESHACER | REHACER => {
                let p = if que == DESHACER { self.texto.deshacer() } else { self.texto.rehacer() };
                match p {
                    Some(p) => self.mover(p, false),
                    None => self.estado = String::from("No hay más que deshacer o rehacer"),
                }
            }
            COPIAR | CORTAR => {
                if let Some((a, b)) = self.tramo() {
                    match app.esc.copiar(&self.texto.tramo(a, b)) {
                        Ok(()) if que == CORTAR => self.meter("", false),
                        Ok(()) => {}
                        Err(f) => self.fallo("No se pudo copiar", format!("{}", f)),
                    }
                }
            }
            PEGAR => match app.esc.pegar() {
                Ok(s) => self.meter(&s, false),
                Err(f) => self.fallo("No se pudo pegar", format!("{}", f)),
            },
            BUSCAR => {
                let inicial = match self.tramo() {
                    Some((a, b)) if a.linea == b.linea => self.texto.tramo(a, b),
                    _ => String::new(),
                };
                self.buscando = Some(Campo::nuevo(&inicial));
            }
            TODO => {
                self.ancla = Some(Pos::default());
                self.cursor = self.texto.fin();
            }
            _ => {}
        }
    }

    fn tecla(&mut self, t: &Tecla, app: &App, escena: &Escena) {
        if t.codigo == F3 {
            if self.buscando.is_none() {
                return self.hacer(BUSCAR, app);
            }
            return self.buscar(t.mayus);
        }
        if let Some(campo) = &mut self.buscando {
            if t.codigo == tecla::ESCAPE {
                self.buscando = None;
                return;
            } else if t.es_entrar() {
                self.buscar(t.mayus);
                return;
            } else if campo.tecla(t, &app.esc) {
                return;
            }
            // Lo que el campo no usa (ctrl+S, ctrl+Z…) sigue valiendo.
        }
        let pagina = (self.zonas(escena).texto.alto / (16 * escena.e)).max(1) as usize;
        let c = self.cursor;
        let vertical = |yo: &Editor<'_>, linea: usize| {
            let linea = linea.min(yo.texto.lineas() - 1);
            Pos { linea, columna: yo.texto.columna(linea, yo.texto.visual(c.linea, c.columna)) }
        };
        let destino = match t.codigo {
            tecla::IZQUIERDA if t.ctrl => Some(self.texto.palabra_izquierda(c)),
            tecla::DERECHA if t.ctrl => Some(self.texto.palabra_derecha(c)),
            tecla::IZQUIERDA => Some(self.texto.izquierda(c)),
            tecla::DERECHA => Some(self.texto.derecha(c)),
            tecla::ARRIBA => Some(vertical(self, c.linea.saturating_sub(1))),
            tecla::ABAJO => Some(vertical(self, c.linea + 1)),
            tecla::RE_PAG => Some(vertical(self, c.linea.saturating_sub(pagina))),
            tecla::AV_PAG => Some(vertical(self, c.linea + pagina)),
            tecla::INICIO if t.ctrl => Some(Pos::default()),
            tecla::FIN if t.ctrl => Some(self.texto.fin()),
            tecla::INICIO => Some(Pos { columna: 0, ..c }),
            tecla::FIN => Some(Pos { columna: self.texto.largo(c.linea), ..c }),
            _ => None,
        };
        if let Some(d) = destino {
            return self.mover(d, t.mayus);
        }
        if t.codigo == tecla::RETROCESO || t.codigo == tecla::SUPRIMIR {
            if self.tramo().is_none() {
                let otro = if t.codigo == tecla::RETROCESO { self.texto.izquierda(c) } else { self.texto.derecha(c) };
                self.ancla = Some(otro);
            }
            self.meter("", false);
        } else if t.es_entrar() {
            self.meter("\n", false);
        } else if t.codigo == tecla::TABULADOR && !t.ctrl && !t.alt {
            self.meter("\t", false);
        } else if pide_menu(t) {
            let z = self.zonas(escena);
            let y = z.texto.y + (c.linea.saturating_sub(self.primera) as i32 + 1) * 16 * escena.e;
            self.menu_en(z.texto.x + 16, y);
        } else if t.es_ctrl('s') {
            self.hacer(if t.mayus { GUARDAR_COMO } else { GUARDAR }, app);
        } else if t.es_ctrl('z') {
            self.hacer(if t.mayus { REHACER } else { DESHACER }, app);
        } else if t.es_ctrl('y') {
            self.hacer(REHACER, app);
        } else if t.es_ctrl('c') {
            self.hacer(COPIAR, app);
        } else if t.es_ctrl('x') {
            self.hacer(CORTAR, app);
        } else if t.es_ctrl('v') {
            self.hacer(PEGAR, app);
        } else if t.es_ctrl('p') {
            self.hacer(IMPRIMIR, app);
        } else if t.es_ctrl('f') {
            self.hacer(BUSCAR, app);
        } else if t.es_ctrl('a') {
            self.hacer(TODO, app);
        } else if t.es_ctrl('w') || t.es_ctrl('q') {
            self.cerrar();
        } else if let (Some(ch), false, false) = (t.caracter, t.ctrl, t.alt)
            && !ch.is_control()
        {
            let mut b = [0u8; 4];
            self.meter(ch.encode_utf8(&mut b), true);
        }
    }

    fn menu_en(&mut self, x: i32, y: i32) {
        let opciones = vec![
            ("Deshacer", DESHACER),
            ("Rehacer", REHACER),
            ("Copiar", COPIAR),
            ("Cortar", CORTAR),
            ("Pegar", PEGAR),
            ("Elegir todo", TODO),
            ("Buscar", BUSCAR),
            ("Guardar", GUARDAR),
            ("Guardar como", GUARDAR_COMO),
            ("Imprimir", IMPRIMIR),
        ];
        self.menu = Some(Menu::nuevo(x, y, opciones));
    }

    fn raton(&mut self, m: Raton, app: &App, escena: &Escena) {
        let z = self.zonas(escena);
        let (em, alto) = (escena.em(), 16 * escena.e);
        if m.pulsado(IZQUIERDO)
            && let Some(i) = z.botones.iter().position(|r| m.en(*r))
        {
            return self.hacer(if i == BOTONES.len() { DISTRIBUCIONES } else { i as u32 }, app);
        }
        let visibles = (z.texto.alto / alto).max(1) as usize;
        if let Some(p) = self.barra.raton(z.barra, m, visibles, self.texto.lineas()) {
            self.primera = p;
            return;
        }
        if let Some(campo) = &mut self.buscando {
            campo.raton(z.buscar, escena.e, m);
        }
        let linea = (self.primera + ((m.y - z.texto.y).max(0) / alto) as usize).min(self.texto.lineas() - 1);
        let visual = self.izquierda + ((m.x - z.texto.x + em / 2).max(0) / em) as usize;
        let p = Pos { linea, columna: self.texto.columna(linea, visual) };
        if m.pulsado(IZQUIERDO) && (m.en(z.texto) || m.en(z.numeros)) {
            self.arrastrando = true;
            self.mover(p, false);
            self.ancla = Some(p);
        } else if self.arrastrando && m.botones & IZQUIERDO != 0 {
            (self.cursor, self.seguir) = (p, true);
        } else if m.pulsado(DERECHO) && m.en(z.texto) {
            if self.tramo().is_none() {
                self.mover(p, false);
            }
            self.menu_en(m.x, m.y);
        } else {
            self.arrastrando = false;
        }
    }

    fn suceso(&mut self, s: &Suceso, app: &App) {
        let escena = app.escena();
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
                self.contestar(b);
            }
            return;
        }
        if let Some(m) = &mut self.menu {
            match m.suceso(&escena, s) {
                DeMenu::Nada => {}
                DeMenu::Cerrar => self.menu = None,
                DeMenu::Elegido(que) => {
                    self.menu = None;
                    self.hacer(que, app);
                }
            }
            return;
        }
        match s {
            Suceso::Tecla(t) if t.presionada => self.tecla(t, app, &escena),
            Suceso::Rueda { pasos, .. } => {
                let tope = self.texto.lineas().saturating_sub(1) as i64;
                self.primera = (self.primera as i64 - i64::from(*pasos)).clamp(0, tope) as usize;
            }
            Suceso::Raton { .. } => {
                if let Some(m) = Raton::de(s) {
                    self.raton(m, app, &escena);
                }
            }
            _ => {}
        }
    }

    fn dibujar(&mut self, app: &mut App) {
        let mut escena = app.escena();
        let t = escena.tema;
        let z = self.zonas(&escena);
        let (em, e) = (escena.em(), escena.e);
        let alto = 16 * e;
        for (r, texto) in z.botones.iter().zip(self.botones()) {
            boton(&mut escena, *r, texto, false);
        }
        if let Some(campo) = &mut self.buscando {
            escena.texto(Rect::nuevo(em / 2, z.buscar.y, 8 * em, z.buscar.alto), "Buscar:", t.tenue);
            campo.dibujar(&mut escena, z.buscar, true);
        }
        let visibles = (z.texto.alto / alto).max(1) as usize;
        let columnas = (z.texto.ancho / em).max(1) as usize;
        if core::mem::take(&mut self.seguir) {
            if self.cursor.linea < self.primera {
                self.primera = self.cursor.linea;
            } else if self.cursor.linea >= self.primera + visibles {
                self.primera = self.cursor.linea + 1 - visibles;
            }
            let v = self.texto.visual(self.cursor.linea, self.cursor.columna);
            if v < self.izquierda {
                self.izquierda = v;
            } else if v >= self.izquierda + columnas {
                self.izquierda = v + 1 - columnas;
            }
        }
        let tramo = self.tramo();
        for (n, i) in (self.primera..self.texto.lineas()).take(visibles).enumerate() {
            let y = z.texto.y + n as i32 * alto;
            let color = if i == self.cursor.linea { t.texto } else { t.tenue };
            let numero = format!("{:>1$} ", i + 1, (z.numeros.ancho / em - 1).max(1) as usize);
            escena.texto(Rect::nuevo(0, y, z.numeros.ancho, alto), numero, color);
            let marca = tramo.filter(|(a, b)| i >= a.linea && i <= b.linea).map(|(a, b)| {
                let desde = if i == a.linea { self.texto.visual(i, a.columna) } else { 0 };
                // El salto de renglón elegido se ve como una columna más.
                let hasta = if i == b.linea {
                    self.texto.visual(i, b.columna)
                } else {
                    self.texto.visual(i, self.texto.largo(i)) + 1
                };
                (desde, hasta)
            });
            let cursor = (app.foco && i == self.cursor.linea && self.buscando.is_none())
                .then(|| self.texto.visual(i, self.cursor.columna));
            let mut letras = self.texto.a_la_vista(i, self.izquierda, columnas);
            let largo = letras.chars().count();
            letras.extend(core::iter::repeat_n(' ', columnas - largo.min(columnas)));
            let celdas = letras
                .chars()
                .enumerate()
                .map(|(k, c)| {
                    let v = self.izquierda + k;
                    if cursor == Some(v) {
                        (c, t.fondo, t.acento)
                    } else if marca.is_some_and(|(a, b)| v >= a && v < b) {
                        (c, t.texto, t.realce)
                    } else {
                        (c, t.texto, 0)
                    }
                })
                .collect();
            escena.poner(Rect::nuevo(z.texto.x, y, columnas as i32 * em, alto), Pieza::Celdas(celdas));
        }
        self.barra.dibujar(&mut escena, z.barra, self.primera, visibles, self.texto.lineas());
        let marca = if self.texto.modificado() { "• sin guardar · " } else { "" };
        let estado = format!(
            "{}Ln {}, Col {} · {} · {}",
            marca,
            self.cursor.linea + 1,
            self.texto.visual(self.cursor.linea, self.cursor.columna) + 1,
            self.ruta.as_deref().unwrap_or("sin nombre"),
            self.estado
        );
        escena.texto(z.estado, estado, t.tenue);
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
    let mut app = App::nueva(esc, "Editor", 760, 500)?;
    let canal = s.archivos.manija().duplicar_igual().map_err(|e| format!("el canal de archivos: {}", e.nombre()))?;
    let mut x = Editor {
        s,
        disco: Cliente::nuevo(Canal::desde_manija(canal)),
        ruta: None,
        texto: Buffer::nuevo(""),
        cursor: Pos::default(),
        ancla: None,
        primera: 0,
        izquierda: 0,
        seguir: false,
        barra: Barra::default(),
        arrastrando: false,
        buscando: None,
        menu: None,
        dialogo: None,
        dedo: None,
        impresion: None,
        estado: String::new(),
        salir: false,
    };
    if let Some(r) = s.argumentos.get(1) {
        x.cargar(rutas::normalizar("/", r));
    }
    loop {
        let nombre = x.ruta.as_deref().map_or("sin nombre", rutas::nombre);
        app.titular(format!("{}{} — Editor", if x.texto.modificado() { "• " } else { "" }, nombre));
        x.dibujar(&mut app);
        let plazo = x.dedo.as_ref().map_or(PLAZO_INFINITO, Dedo::plazo);
        let sucesos = app.esperar(plazo).map_err(|e| format!("se perdió la ventana: {}", e.nombre()))?;
        x.mirar_dedo();
        if x.salir {
            app.cerrar();
            return Ok(());
        }
        for suceso in &sucesos {
            if *suceso == Suceso::Cerrar {
                // Con otro diálogo a la vista, primero se contesta ese.
                if x.dialogo.is_none() {
                    x.cerrar();
                }
            } else {
                x.suceso(suceso, &app);
            }
            if x.salir {
                app.cerrar();
                return Ok(());
            }
        }
    }
}
