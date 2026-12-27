//! El explorador de archivos.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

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
use crate::controles::{Campo, DeMenu, Dialogo, IZQUIERDO, Lista, Menu, Raton, boton, botonera, pide_menu};

const F2: u16 = tecla::F1 + 1;
const F5: u16 = tecla::F1 + 4;

const VOLVER: u32 = 0;
const SUBIR: u32 = 1;
const CARPETA: u32 = 2;
const RENOMBRAR: u32 = 3;
const COPIAR: u32 = 4;
const CORTAR: u32 = 5;
const PEGAR: u32 = 6;
const BORRAR: u32 = 7;
const OCULTOS: u32 = 8;
const DISCOS: u32 = 9;
const ABRIR: u32 = 10;
const ACTUALIZAR: u32 = 11;
const IMPRIMIR: u32 = 12;
/// Desde aquí, lo que se hace con cada unidad óptica: `ACCIONES` por unidad.
const DE_UNIDAD: u32 = 1000;
const ACCIONES: u32 = 3;
const VER_DISCO: u32 = 0;
const EXPULSAR: u32 = 1;
const CERRAR: u32 = 2;

const BOTONES: [&str; 10] =
    ["Volver", "Subir", "Nueva carpeta", "Renombrar", "Copiar", "Cortar", "Pegar", "Borrar", "Ocultos", "Discos"];

struct Entrada {
    nombre: String,
    directorio: bool,
    /// `None` si no se pudieron leer sus atributos.
    datos: Option<(u64, i64)>,
}

enum Para {
    Nada,
    Carpeta,
    Renombrar(String),
    Borrar(String),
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
}

fn dicho(ruta: &str, e: ErrorServicio) -> String {
    format!("{}: {}", ruta, e)
}

struct Zonas {
    botones: Vec<Rect>,
    ruta: Rect,
    cabecera: Rect,
    lista: Rect,
    estado: Rect,
}

fn zonas(escena: &Escena) -> Zonas {
    let (botones, y) = botonera(escena, &BOTONES);
    let (em, r) = (escena.em(), escena.renglon());
    let ruta = Rect::nuevo(em / 2, y, escena.ancho - em, 24 * escena.e);
    let cabecera = Rect::nuevo(em / 2, ruta.abajo() + em / 2, escena.ancho - em, r);
    let estado = Rect::nuevo(em / 2, escena.alto - r, escena.ancho - em, r);
    let lista = Rect::nuevo(em / 2, cabecera.abajo(), escena.ancho - em, estado.y - cabecera.abajo());
    Zonas { botones, ruta, cabecera, lista, estado }
}

/// Columnas de nombre, tamaño y fecha.
fn columnas(r: Rect, em: i32) -> [Rect; 3] {
    let (fecha, tamano) = (17 * em, 12 * em);
    let nombre = (r.ancho - fecha - tamano).max(10 * em);
    [
        Rect::nuevo(r.x + em / 2, r.y, nombre - em, r.alto),
        Rect::nuevo(r.x + nombre, r.y, tamano, r.alto),
        Rect::nuevo(r.x + nombre + tamano, r.y, fecha, r.alto),
    ]
}

impl Explorador<'_> {
    fn fallo(&mut self, que: &str, texto: String) {
        self.dialogo = Some((Dialogo::error(que, texto), Para::Nada));
    }

    fn leer(&self, ruta: &str) -> Result<(Vec<Entrada>, Vec<String>), String> {
        let mut errores = Vec::new();
        let mut lista = Vec::new();
        for e in self.disco.directorio(ruta).map_err(|e| dicho(ruta, e))? {
            let nombre = e.nombre_texto();
            if !self.ocultos && nombre.starts_with('.') {
                continue;
            }
            let completa = rutas::unir(ruta, &nombre);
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
            lista.push(Entrada { nombre, directorio, datos });
        }
        lista.sort_by(|a, b| rutas::comparar(a.directorio, &a.nombre, b.directorio, &b.nombre));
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
        let hecho = app.esc.0.conectar_canal().and_then(|c| {
            self.s.sistema.lanzar(NOMBRE_APLICACIONES, &["editor", &ruta], &[(sesion::ESCRITORIO, &c)]).map(drop)
        });
        if let Err(f) = hecho {
            self.fallo("No se pudo abrir en el editor", format!("{}: {}", ruta, f));
        }
    }

    fn hacer(&mut self, que: u32, app: &mut App) {
        match que {
            VOLVER => {
                if let Some(r) = self.historial.pop() {
                    self.ir(r, false);
                }
            }
            SUBIR => {
                let hija = String::from(rutas::nombre(&self.ruta));
                self.ir(rutas::padre(&self.ruta), true);
                if let Some(i) = self.entradas.iter().position(|e| e.nombre == hija) {
                    self.lista.senalar(i);
                }
            }
            CARPETA => {
                let d = Dialogo::nuevo("Nueva carpeta", "Nombre:", Some(Campo::nuevo("")), &["Crear", "Cancelar"]);
                self.dialogo = Some((d, Para::Carpeta));
            }
            RENOMBRAR => {
                if let Some(ruta) = self.elegida() {
                    let campo = Campo::nuevo(rutas::nombre(&ruta));
                    let d = Dialogo::nuevo("Renombrar", "Nombre nuevo:", Some(campo), &["Renombrar", "Cancelar"]);
                    self.dialogo = Some((d, Para::Renombrar(ruta)));
                }
            }
            COPIAR | CORTAR => {
                if let Some(ruta) = self.elegida() {
                    match app.esc.copiar(&ruta) {
                        Ok(()) => {
                            let verbo = if que == CORTAR { "Cortado" } else { "Copiado" };
                            self.estado = format!("{}: {}", verbo, ruta);
                            self.llevado = Some((ruta, que == CORTAR));
                        }
                        Err(f) => self.fallo("No se pudo copiar", format!("{}", f)),
                    }
                }
            }
            PEGAR => self.pegar(app),
            BORRAR => {
                if let Some(ruta) = self.elegida() {
                    let texto = format!("Se borra para siempre, con todo lo que tenga dentro:\n{}", ruta);
                    let mut d = Dialogo::nuevo("Borrar", texto, None, &["Borrar", "Cancelar"]);
                    // `Entrar` de corrido no debe borrar: el foco empieza en cancelar.
                    d.enfocar(1);
                    self.dialogo = Some((d, Para::Borrar(ruta)));
                }
            }
            OCULTOS => {
                self.ocultos = !self.ocultos;
                self.refrescar();
                self.estado = String::from(if self.ocultos { "Se ven los ocultos" } else { "Sin los ocultos" });
            }
            ABRIR => self.abrir(app),
            IMPRIMIR => self.imprimir(),
            ACTUALIZAR => self.refrescar(),
            DISCOS => {
                let boton = zonas(&app.escena()).botones.get(DISCOS as usize).copied();
                self.menu_discos(boton);
            }
            _ if que >= DE_UNIDAD => self.con_unidad(que - DE_UNIDAD),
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
        let mut opciones = Vec::new();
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
        let opciones = vec![
            ("Abrir", ABRIR),
            ("Imprimir", IMPRIMIR),
            ("Renombrar", RENOMBRAR),
            ("Copiar", COPIAR),
            ("Cortar", CORTAR),
            ("Pegar", PEGAR),
            ("Borrar", BORRAR),
            ("Nueva carpeta", CARPETA),
            ("Actualizar", ACTUALIZAR),
        ];
        self.menu = Some(Menu::nuevo(x, y, opciones));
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
        let visibles = Lista::visibles(z.lista, renglon);
        let que = if t.alt && t.codigo == tecla::ARRIBA {
            SUBIR
        } else if t.alt && t.codigo == tecla::IZQUIERDA {
            VOLVER
        } else if self.lista.tecla(t, self.entradas.len(), visibles) {
            return;
        } else if t.es_ctrl('l') {
            self.editando = true;
            self.campo = Campo::nuevo(&self.ruta);
            return;
        } else if pide_menu(t) {
            let fila = self.lista.elegido.saturating_sub(self.lista.primero) as i32;
            return self.menu_en(z.lista.x + 40, z.lista.y + (fila + 1) * renglon);
        } else if t.es_entrar() {
            ABRIR
        } else if t.codigo == tecla::RETROCESO {
            SUBIR
        } else if t.codigo == F2 {
            RENOMBRAR
        } else if t.codigo == F5 {
            ACTUALIZAR
        } else if t.codigo == tecla::SUPRIMIR {
            BORRAR
        } else if t.es_ctrl('c') {
            COPIAR
        } else if t.es_ctrl('x') {
            CORTAR
        } else if t.es_ctrl('v') {
            PEGAR
        } else if t.es_ctrl('h') {
            OCULTOS
        } else if t.es_ctrl('p') {
            IMPRIMIR
        } else if t.es_ctrl('n') {
            CARPETA
        } else {
            return;
        };
        self.hacer(que, app);
    }

    fn suceso(&mut self, s: &Suceso, app: &mut App) {
        let escena = app.escena();
        let z = zonas(&escena);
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
                    self.hacer(que, app);
                }
            }
            return;
        }
        let renglon = escena.renglon();
        match s {
            Suceso::Tecla(t) if t.presionada => self.tecla(t, app, &z, renglon),
            Suceso::Rueda { pasos, .. } => {
                self.lista.rueda(*pasos, self.entradas.len(), Lista::visibles(z.lista, renglon));
            }
            Suceso::Raton { .. } => {
                let Some(m) = Raton::de(s) else { return };
                if m.pulsado(IZQUIERDO) {
                    if let Some(i) = z.botones.iter().position(|r| m.en(*r)) {
                        return self.hacer(i as u32, app);
                    }
                    self.editando = m.en(z.ruta);
                }
                if self.editando {
                    self.campo.raton(z.ruta, escena.e, m);
                }
                match self.lista.raton(z.lista, renglon, escena.e, self.entradas.len(), m) {
                    Some(c) if c.derecho => self.menu_en(m.x, m.y),
                    Some(c) if c.doble => self.abrir(app),
                    Some(_) => {}
                    None if m.pulsado(crate::controles::DERECHO) && m.en(z.lista) => self.menu_en(m.x, m.y),
                    None => {}
                }
            }
            _ => {}
        }
    }

    fn dibujar(&mut self, app: &mut App) {
        let mut escena = app.escena();
        let t = escena.tema;
        let z = zonas(&escena);
        let em = escena.em();
        for (i, (r, texto)) in z.botones.iter().zip(BOTONES).enumerate() {
            boton(&mut escena, *r, texto, i as u32 == OCULTOS && self.ocultos);
        }
        self.campo.dibujar(&mut escena, z.ruta, self.editando);
        for (r, texto) in columnas(z.cabecera, em).into_iter().zip(["Nombre", "Tamaño", "Modificado"]) {
            escena.texto(r, texto, t.tenue);
        }
        self.lista.ajustar(self.entradas.len(), Lista::visibles(z.lista, escena.renglon()));
        let (entradas, zona) = (&self.entradas, self.zona);
        self.lista.dibujar(&mut escena, z.lista, entradas.len(), |escena, i, r| {
            let e = &entradas[i];
            let [n, m, f] = columnas(r, em);
            let barra = if e.directorio { "/" } else { "" };
            escena.texto(n, format!("{}{}", e.nombre, barra), if e.directorio { t.acento } else { t.texto });
            match e.datos {
                Some((tamano, fecha)) => {
                    if !e.directorio {
                        escena.texto(m, rutas::tamano(tamano), t.texto);
                    }
                    escena.texto(f, rutas::fecha(fecha, zona), t.tenue);
                }
                None => escena.texto(m, "ilegible", t.error),
            }
        });
        let estado = if self.estado.is_empty() { format!("{} elementos", entradas.len()) } else { self.estado.clone() };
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
    let mut app = App::nueva(esc, "Archivos", 760, 480)?;
    let canal = s.archivos.manija().duplicar_igual().map_err(|e| format!("el canal de archivos: {}", e.nombre()))?;
    let zona = s.configuracion.leer("hora.zona").map(|z| rutas::zona(&z));
    let mut x = Explorador {
        s,
        disco: Rc::new(Cliente::nuevo(nv::Canal::desde_manija(canal))),
        ruta: String::from("/"),
        historial: Vec::new(),
        entradas: Vec::new(),
        ocultos: false,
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
    };
    if let Err(f) = zona {
        x.estado = format!("Las fechas van en UTC: {}", f);
    }
    let inicial = match s.argumentos.get(1) {
        Some(r) => rutas::normalizar("/", r),
        None => match s.sistema.estado() {
            Ok(e) if x.disco.atributos(&rutas::unir("/personas", &e.persona)).is_ok() => rutas::unir("/personas", &e.persona),
            _ => String::from("/"),
        },
    };
    x.ir(inicial, false);
    // Si la carpeta pedida no se abrió, se ve la raíz detrás del aviso.
    if x.ruta == "/" {
        x.refrescar();
    }
    loop {
        app.titular(format!("Archivos — {}", x.ruta));
        x.dibujar(&mut app);
        let sucesos = app.esperar(PLAZO_INFINITO).map_err(|e| format!("se perdió la ventana: {}", e.nombre()))?;
        for suceso in &sucesos {
            match suceso {
                Suceso::Cerrar => {
                    app.cerrar();
                    return Ok(());
                }
                Suceso::Tema => {
                    if let Ok(z) = s.configuracion.leer("hora.zona") {
                        x.zona = rutas::zona(&z);
                    }
                }
                _ => x.suceso(suceso, &mut app),
            }
        }
    }
}
