//! La terminal: pestañas y divisiones, cada una con su programa (el intérprete,
//! otro de Nuvarok o una orden de Linux), todo según `[terminal]`.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use dibujo::Rect;
use dibujo::rejilla::Suceso as DeRejilla;
use entorno::ajustes::Ajustes;
use entorno::sesion::Sesion;
use entorno::terminal::{Entrada, Tecla, tecla};
use entorno::ventanas::{Escritorio, Suceso, cursor};
use nv::interfaz::{PLAZO_INFINITO, modo_espera, senales};
use nv::tiempo::{Duracion, Instante};
use nv::{Error, Puerto};

use crate::base::App;

#[path = "terminal/acciones.rs"]
mod acciones;
#[path = "terminal/acomodos.rs"]
mod acomodos;
#[path = "terminal/config.rs"]
mod config;
#[path = "terminal/disposicion.rs"]
mod disposicion;
#[path = "terminal/extras.rs"]
mod extras;
#[path = "terminal/lamina.rs"]
mod lamina;
#[path = "terminal/modal.rs"]
mod modal;
#[path = "terminal/panel.rs"]
mod panel;
#[path = "terminal/pintar.rs"]
mod pintar;
#[path = "terminal/raton.rs"]
mod raton;
#[path = "terminal/teclas.rs"]
mod teclas;
#[path = "terminal/trazo.rs"]
mod trazo;

use config::{Opciones, texto};
use disposicion::Pestana;
use lamina::Lamina;
use modal::Modal;
use panel::{Corre, Panel};
use teclas::{Atajo, Atajos};
use trazo::Tipografia;

/// Entre un dibujo y el siguiente.
const CUADRO: Duracion = Duracion::desde_ms(16);
const PANELES: usize = 64;
const PUERTO_VENTANA: u64 = 1;
const PUERTO_CAMBIOS: u64 = 2;

/// Milisegundos del reloj que no retrocede.
fn ahora() -> u64 {
    (Instante::ahora().como_ns() / 1_000_000).max(0) as u64
}

struct Terminal<'s> {
    s: &'s Sesion,
    app: App,
    /// Todas las claves que rigen, para las secciones abiertas.
    pares: Vec<(String, String)>,
    atajos: Atajos,
    opciones: Vec<(String, Rc<Opciones>)>,
    tipografias: Vec<(String, Tipografia)>,
    paneles: Vec<Panel>,
    pestanas: Vec<Pestana>,
    actual: usize,
    /// Los identificadores de las pestañas ya usadas, la última al final.
    usadas: Vec<u32>,
    siguiente: u32,
    /// Puntos que se suman a la letra.
    aumento: i32,
    opacidad: Option<u32>,
    lamina: Option<Lamina>,
    /// Dónde va la barra de pestañas.
    barra_en: Rect,
    /// Lo que hay que rehacer.
    medir: bool,
    repintar: bool,
    sucia: bool,
    modal: Option<Modal>,
    /// Ctrl, alt y mayús apretadas.
    mods: [bool; 3],
    raton: raton::Estado,
    /// Portapapeles propios con nombre.
    bufs: Vec<(String, String)>,
    ultima_tecla: u64,
    /// (división, hasta cuándo).
    destello: Option<(u32, u64)>,
    sonando: Option<extras::Sonando>,
    /// Los canales de las órdenes que corren sin mostrarse.
    sueltos: Vec<nv::Canal>,
    /// La opacidad con que se dibujó el cursor.
    latido: u32,
    /// Solo cambió esa opacidad.
    late: bool,
    fondo: pintar::Fondo,
    puerto: Puerto,
    completa: bool,
    salir: bool,
}

impl<'s> Terminal<'s> {
    fn opciones_de(&mut self, perfil: &str) -> Rc<Opciones> {
        if let Some((_, o)) = self.opciones.iter().find(|x| x.0 == perfil) {
            return o.clone();
        }
        let o = Rc::new(Opciones::de(&self.app.ajustes, perfil));
        self.opciones.push((String::from(perfil), o.clone()));
        o
    }

    /// La letra del perfil, hecha una sola vez.
    fn tipografia(&mut self, perfil: &str) -> usize {
        if let Some(i) = self.tipografias.iter().position(|x| x.0 == perfil) {
            return i;
        }
        let o = self.opciones_de(perfil);
        let t = Tipografia::nueva(&o.letras, self.app.estilos.escala, self.aumento, &mut self.app.recursos);
        self.tipografias.push((String::from(perfil), t));
        self.tipografias.len() - 1
    }

    fn indice(&self, id: u32) -> Option<usize> {
        self.paneles.iter().position(|p| p.id == id)
    }

    fn activo(&self) -> u32 {
        self.pestanas.get(self.actual).map_or(0, |p| p.activo)
    }

    fn panel(&mut self) -> Option<&mut Panel> {
        let id = self.activo();
        self.paneles.iter_mut().find(|p| p.id == id)
    }

    /// Las opciones de la división activa.
    fn op(&mut self) -> Rc<Opciones> {
        match self.panel() {
            Some(p) => p.op.clone(),
            None => self.opciones_de(""),
        }
    }

    fn toda_de_nuevo(&mut self) {
        (self.repintar, self.sucia) = (true, true);
    }

    /// Abre una división con `orden` (vacía = la del perfil) sin colocarla.
    fn crear_panel(&mut self, perfil: &str, orden: Vec<String>, directorio: &str) -> Option<u32> {
        if self.paneles.len() >= PANELES {
            return None;
        }
        let op = self.opciones_de(perfil);
        let id = self.siguiente;
        self.siguiente += 1;
        let mut p = Panel::nuevo(id, perfil, op.clone());
        // Nace con el tamaño de la activa; al colocarla se ajusta.
        let tamano = self.panel().map_or((80, 24), |a| (a.columnas, a.filas));
        p.medir(tamano.0, tamano.1, (8, 16));
        let orden = if orden.is_empty() { op.programa.split_whitespace().map(String::from).collect() } else { orden };
        match panel::lanzar(self.s, &self.app.esc, &orden, tamano) {
            Ok((canal, corre)) => {
                let cuando = senales::LEGIBLE | senales::PAR_CERRADO;
                if let Err(e) = self.puerto.observar(canal.manija(), 10 + 2 * u64::from(id), cuando, modo_espera::NIVEL) {
                    p.decir(&format!("no se pudo esperar: {}", e.nombre()));
                }
                let (fin, senal) = corre.final_en();
                if let Err(e) = self.puerto.observar(fin, 11 + 2 * u64::from(id), senal, modo_espera::UNA_VEZ) {
                    p.decir(&format!("no se pudo esperar: {}", e.nombre()));
                }
                (p.canal, p.corre) = (Some(canal), Some(corre));
                p.mandar(Entrada::Tamano(tamano.0, tamano.1));
                // El intérprete empieza en la carpeta de siempre: se le pide la otra.
                if !directorio.is_empty() && orden.is_empty() && !directorio.contains('\'') {
                    for c in format!("ir '{}'", directorio).chars() {
                        let t = Tecla { codigo: 0, caracter: Some(c), ctrl: false, alt: false, mayus: false, superior: false, presionada: true };
                        p.mandar(Entrada::Tecla(t));
                    }
                    let entrar = Tecla { codigo: tecla::ENTRAR, caracter: None, ctrl: false, alt: false, mayus: false, superior: false, presionada: true };
                    p.mandar(Entrada::Tecla(entrar));
                }
            }
            // La división se queda abierta con el fallo entero a la vista.
            Err(e) => p.rejilla.escribir(&format!("{}\r\n", e.replace('\n', "\r\n"))),
        }
        self.paneles.push(p);
        Some(id)
    }

    /// Lo que la rejilla de `id` pide de fuera.
    fn atender(&mut self, id: u32) {
        let Some(i) = self.indice(id) else { return };
        for s in self.paneles[i].rejilla.sucesos() {
            // Una acción de las anteriores pudo cerrar divisiones.
            let Some(i) = self.indice(id) else { return };
            let op = self.paneles[i].op.clone();
            match s {
                DeRejilla::Campana => self.campana(id),
                DeRejilla::Copiar(t) => {
                    if let Err(f) = self.app.esc.copiar(&t) {
                        self.paneles[i].decir(&format!("no se pudo copiar: {}", f));
                    }
                }
                DeRejilla::PedirPortapapeles(c) => {
                    let t = self.app.esc.pegar().unwrap_or_default();
                    let p = &mut self.paneles[i];
                    p.rejilla.contestar_portapapeles(c, &t);
                    let v = p.rejilla.respuestas();
                    p.mandar_todas(v);
                }
                DeRejilla::Aviso { titulo, cuerpo } => {
                    let f = &op.avisos_filtro;
                    if f.is_empty() || !(titulo.contains(f.as_str()) || cuerpo.contains(f.as_str())) {
                        let titulo = if titulo.is_empty() { String::from(self.paneles[i].titulo()) } else { titulo };
                        self.avisar(&titulo, &cuerpo);
                    }
                }
                DeRejilla::Progreso(estado, valor) => {
                    self.paneles[i].progreso = (estado, valor);
                    self.sucia = true;
                }
                DeRejilla::EmpezoOrden => self.paneles[i].orden_desde = Some(Instante::ahora()),
                DeRejilla::TerminoOrden(codigo) => self.termino_orden(id, codigo),
                DeRejilla::Accion { clave, accion } => {
                    let o = self.app.ajustes.objeto("terminal", &self.paneles[i].perfil, "");
                    let permitido = match o.texto("control") {
                        Some("si") => true,
                        Some("clave") => {
                            let suya = texto(&o, "control_clave", "");
                            !suya.is_empty() && suya == clave
                        }
                        _ => false,
                    };
                    if permitido {
                        self.ejecutar_en(id, &accion);
                    }
                }
            }
        }
    }

    fn avisar(&mut self, titulo: &str, cuerpo: &str) {
        if let Err(f) = self.app.esc.avisar(titulo, cuerpo) {
            nv::eprintln!("terminal: el aviso no salió: {}", f);
        }
    }

    /// Lee lo que hayan escrito los programas y cierra lo que terminó.
    fn leer(&mut self) {
        // Se junta lo que haya, con un tope para no dejar de dibujar.
        let hasta = Instante::ahora().mas(CUADRO);
        let ids: Vec<u32> = self.paneles.iter().filter(|p| p.corre.is_some() || p.canal.is_some()).map(|p| p.id).collect();
        for id in ids {
            let Some(i) = self.indice(id) else { continue };
            let a_la_vista = self.pestanas.get(self.actual).is_some_and(|t| t.ids.contains(&id));
            let activo = self.activo() == id;
            let p = &mut self.paneles[i];
            let terminado = p.corre.as_ref().is_some_and(|c| {
                let (fin, cuando) = c.final_en();
                fin.esperar(cuando, Instante::ahora().plazo()).is_ok()
            });
            let mut junto = String::new();
            let mut cerrado = false;
            if let Some(c) = &p.canal {
                while junto.len() < 256 * 1024 && !hasta.vencido() {
                    match c.leer() {
                        Ok(m) => junto.push_str(&String::from_utf8_lossy(&m.datos)),
                        Err(Error::DebeEsperar) => break,
                        Err(_) => {
                            cerrado = true;
                            break;
                        }
                    }
                }
            }
            if !junto.is_empty() {
                p.escribir(&junto);
                if let Some(t) = p.rejilla.titulo_nuevo() {
                    p.titulo = String::from(if t.is_empty() { "Terminal" } else { t });
                }
                p.actividad |= !activo;
                self.sucia |= a_la_vista || p.actividad;
                self.atender(id);
            }
            let Some(i) = self.indice(id) else { continue };
            let p = &mut self.paneles[i];
            if cerrado {
                let _ = self.puerto.cancelar_espera(10 + 2 * u64::from(id));
                p.canal = None;
            }
            let interprete = matches!(p.corre, Some(Corre::Programa(_)));
            let acabo = (interprete && (cerrado || (terminado && junto.is_empty()))) || (!interprete && terminado && junto.is_empty());
            if terminado && !acabo {
                // Queda texto por leer: se vuelve enseguida.
                let _ = self.puerto.encolar_usuario(3, [0; 4]);
            }
            if !acabo {
                continue;
            }
            let como = if interprete { None } else { p.final_de() };
            let _ = self.puerto.cancelar_espera(10 + 2 * u64::from(id));
            let _ = self.puerto.cancelar_espera(11 + 2 * u64::from(id));
            (p.canal, p.corre) = (None, None);
            // Una orden de Linux que salió mal deja lo que dijo a la vista.
            let mal = match como {
                Some(Ok(0)) | None => false,
                Some(Ok(c)) => {
                    p.decir(&format!("terminó con código {}", c));
                    true
                }
                Some(Err(e)) => {
                    p.decir(&format!("linux se fue: {}", e.nombre()));
                    true
                }
            };
            self.sucia = true;
            if !mal && p.op.cerrar_al_terminar {
                self.cerrar_panel(id);
            }
        }
    }

    fn vaciar(&mut self) -> bool {
        self.paneles.iter_mut().fold(false, |queda, p| p.vaciar() | queda)
    }

    fn recargar(&mut self) {
        if let Ok(p) = self.s.configuracion.todo() {
            self.pares = p;
        }
        let modo = core::mem::take(&mut self.atajos.modo);
        self.atajos = Atajos::leer(&self.app.ajustes, &self.pares);
        self.atajos.modo = modo;
        self.opciones.clear();
        self.tipografias.clear();
        for i in 0..self.paneles.len() {
            let perfil = self.paneles[i].perfil.clone();
            let op = self.opciones_de(&perfil);
            self.paneles[i].vestir(op);
        }
        self.fondo.olvidar();
        self.medir = true;
        self.toda_de_nuevo();
    }

    fn tecla(&mut self, t: Tecla) {
        match t.codigo {
            tecla::MAYUS_IZQ | tecla::MAYUS_DER => self.mods[2] = t.presionada,
            0xe0 | 0xe4 => self.mods[0] = t.presionada,
            0xe2 | 0xe6 => self.mods[1] = t.presionada,
            _ => self.mods = [t.ctrl, t.alt, t.mayus],
        }
        if t.presionada && !t.es_modificador() {
            self.ultima_tecla = ahora();
            self.ocultar_al_escribir();
            if self.modal.is_some() {
                self.sucia = true;
                return self.tecla_en_modal(t);
            }
            match self.atajos.tecla(&t, ahora()) {
                Atajo::Accion(a) => {
                    self.sucia = true;
                    return self.ejecutar(&a);
                }
                Atajo::Espera => {
                    self.sucia = true;
                    return;
                }
                Atajo::Nada => {}
            }
        } else if self.modal.is_some() {
            return;
        }
        let Some(p) = self.panel() else { return };
        if let Some(e) = p.rejilla.tecla(t) {
            if t.presionada && !t.es_modificador() {
                p.al_final();
                p.campana = false;
                self.sucia = true;
            }
            if let Some(p) = self.panel() {
                p.mandar(e);
            }
        }
    }

    fn suceso(&mut self, s: &Suceso) {
        match *s {
            Suceso::Tecla(t) => self.tecla(t),
            Suceso::Raton { x, y, botones, cambiados } => self.mover_raton(x, y, botones, cambiados),
            Suceso::Rueda { x, y, pasos } => self.rueda(x, y, pasos),
            Suceso::Fuera => self.fuera(),
            Suceso::Foco(tiene) => {
                // Lo que se suelte sin el foco no llega.
                if !tiene {
                    self.mods = [false; 3];
                }
                if let Some(p) = self.panel() {
                    let v = p.rejilla.foco(tiene);
                    p.mandar_todas(v);
                }
                self.sucia = true;
            }
            Suceso::Tema => self.recargar(),
            Suceso::Tamano { .. } => {
                self.medir = true;
                self.toda_de_nuevo();
            }
            Suceso::Cerrar => self.pedir_salir(),
            _ => self.sucia = true,
        }
    }

    /// Hasta cuándo se puede dormir.
    fn plazo(&self, pendiente: bool, ultimo: Instante) -> nv::interfaz::Instante {
        if self.sucia || self.late {
            return ultimo.mas(CUADRO).plazo();
        }
        let mut en: Option<u64> = pendiente.then_some(16);
        let mut antes = |ms: u64| en = Some(en.map_or(ms, |e| e.min(ms)));
        if let Some(d) = self.destello {
            antes(d.1.saturating_sub(ahora()));
        }
        if let Some(ms) = self.parpadeo_en() {
            antes(ms);
        }
        if let Some(ms) = self.puntero_en() {
            antes(ms);
        }
        if self.sonando.is_some() {
            antes(500);
        }
        en.map_or(PLAZO_INFINITO, |ms| Instante::ahora().mas(Duracion::desde_ms(ms.max(1))).plazo())
    }

    fn correr(&mut self) -> Result<(), String> {
        let mut ultimo = Instante::desde_ns(0);
        loop {
            let pendiente = self.vaciar();
            match self.puerto.esperar_uno(self.plazo(pendiente, ultimo)) {
                Ok(_) | Err(Error::PlazoVencido) => {}
                Err(e) => return Err(format!("al esperar: {}", e.nombre())),
            }
            let sucesos = match self.app.pendientes() {
                Ok(l) => l,
                Err(e) => return Err(format!("se perdió la ventana: {}", e.nombre())),
            };
            for s in &sucesos {
                self.suceso(s);
            }
            self.leer();
            if self.salir || self.pestanas.is_empty() {
                return Ok(());
            }
            self.vencer();
            if self.medir {
                self.acomodar();
            }
            if (self.sucia || self.late) && ultimo.mas(CUADRO).vencido() {
                let titulo = self.panel().map(|p| String::from(p.titulo()));
                if let Some(t) = titulo {
                    self.app.titular(t);
                }
                self.late = false;
                let solo_cursor = !core::mem::take(&mut self.sucia);
                self.dibujar(solo_cursor);
                ultimo = Instante::ahora();
            }
        }
    }
}

/// El tamaño de la ventana al abrirse: `720` en puntos o `80c` en celdas.
fn inicial(t: &str, celda: i32, relleno: i32, fabrica: u32) -> u32 {
    let n = match t.strip_suffix('c') {
        Some(c) => c.trim().parse::<i32>().ok().map(|c| c.clamp(1, 1000) * celda + relleno),
        None => t.trim().parse().ok(),
    };
    n.map_or(fabrica, |n| n.clamp(100, 16384) as u32)
}

pub fn correr(s: &Sesion, esc: Escritorio) -> Result<(), String> {
    // `terminal [--perfil NOMBRE] [distribución orden…]`.
    let mut argumentos = s.argumentos.get(1..).unwrap_or_default();
    let ajustes = Ajustes::leer(&s.configuracion).unwrap_or_default();
    let mut perfil = String::from(ajustes.texto("terminal.perfil").unwrap_or(""));
    if let [a, n, resto @ ..] = argumentos
        && a == "--perfil"
    {
        (perfil, argumentos) = (n.clone(), resto);
    }
    let o = ajustes.objeto("terminal", &perfil, "");
    // Las celdas pedidas, con la letra escrita (sin ella, 8×16).
    let tamano = o.milesimas("letra_tamano", 0) / 1000;
    let (cw, ch) = if tamano > 0 { ((tamano / 2).max(1) as i32, tamano as i32) } else { (8, 16) };
    let ancho = inicial(&texto(&o, "ancho_inicial", "720"), cw, 13, 720);
    let alto = inicial(&texto(&o, "alto_inicial", "440"), ch, 8, 440);
    let app = App::nueva(esc, "Terminal", ancho, alto)?;
    let puerto = Puerto::crear().map_err(|e| format!("no se pudo crear el puerto: {}", e.nombre()))?;
    let observar = |r: Result<(), Error>| r.map_err(|e| format!("no se pudo esperar: {}", e.nombre()));
    observar(puerto.observar(app.v.sucesos.manija(), PUERTO_VENTANA, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL))?;
    observar(app.observar(&puerto, PUERTO_CAMBIOS))?;
    let pares = s.configuracion.todo().unwrap_or_default();
    let atajos = Atajos::leer(&app.ajustes, &pares);
    let mut t = Terminal {
        s,
        app,
        pares,
        atajos,
        opciones: Vec::new(),
        tipografias: Vec::new(),
        paneles: Vec::new(),
        pestanas: Vec::new(),
        actual: 0,
        usadas: Vec::new(),
        siguiente: 1,
        aumento: 0,
        opacidad: None,
        lamina: None,
        barra_en: Rect::default(),
        medir: true,
        repintar: true,
        sucia: true,
        modal: None,
        mods: [false; 3],
        raton: raton::Estado::default(),
        bufs: Vec::new(),
        ultima_tecla: ahora(),
        destello: None,
        sonando: None,
        sueltos: Vec::new(),
        latido: 255,
        late: false,
        fondo: pintar::Fondo::default(),
        puerto,
        completa: false,
        salir: false,
    };
    let sesion = String::from(t.app.ajustes.objeto("terminal", &perfil, "").texto("sesion").unwrap_or(""));
    if !argumentos.is_empty() {
        let mut orden = alloc::vec![String::from("linux")];
        orden.extend_from_slice(argumentos);
        t.pestana_nueva(&perfil, orden, "");
    } else if sesion.is_empty() || !t.abrir_sesion(&sesion) {
        t.pestana_nueva(&perfil, Vec::new(), "");
    }
    // Sin ninguna división (no se pudo leer la sesión) queda la de siempre.
    if t.pestanas.is_empty() {
        t.pestana_nueva(&perfil, Vec::new(), "");
    }
    let _ = t.app.esc.cursor(t.app.v.id, cursor::FLECHA);
    let fin = t.correr();
    t.app.cerrar();
    fin
}
