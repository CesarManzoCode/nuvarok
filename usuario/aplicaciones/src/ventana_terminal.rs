//! La terminal: muestra la rejilla y lleva al intérprete, o a una orden de
//! Linux, lo que se teclea.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use dibujo::Rect;
use dibujo::rejilla::{Celda, FormaCursor, Rejilla};
use entorno::linux::{EnMarcha, Final};
use entorno::sesion::{self, Sesion};
use entorno::terminal::{Entrada, Tecla, tecla};
use entorno::ventanas::{Escritorio, Suceso};
use nv::interfaz::{PLAZO_INFINITO, modo_espera, senales};
use nv::tiempo::{Duracion, Instante};
use nv::{Canal, Error, Proceso, Puerto};

use crate::base::{App, Pieza};
use crate::controles::{IZQUIERDO, Raton, ancho_barra};

const INTERPRETE: &str = "interprete.elf";
/// Entre un dibujo y el siguiente.
const CUADRO: Duracion = Duracion::desde_ms(16);
/// Columna y número de renglón (`Rejilla::linea`): lo elegido sigue en su texto
/// aunque la pantalla suba.
type Punto = (u32, u64);

struct Vista {
    rejilla: Rejilla,
    columnas: u32,
    filas: u32,
    /// Los colores de una celda sin color propio, para poner los del tema.
    base: (u32, u32),
    seleccion: Option<(Punto, Punto)>,
    seleccionando: bool,
    /// Mayús está apretada: con ella el ratón elige texto aunque lo pida el programa.
    mayus: bool,
    pendientes: VecDeque<Vec<u8>>,
}

fn margen(e: i32) -> i32 {
    4 * e
}

fn medidas(app: &App) -> (u32, u32) {
    let e = app.tema.escala.clamp(1, 4) as i32;
    let ancho = app.v.ancho as i32 - 2 * margen(e) - ancho_barra(e) / 2;
    let alto = app.v.alto as i32 - 2 * margen(e);
    ((ancho / (8 * e)).max(1) as u32, (alto / (16 * e)).max(1) as u32)
}

impl Vista {
    fn mandar(&mut self, e: Entrada) {
        self.pendientes.push_back(e.bytes());
    }

    fn mandar_todas(&mut self, v: impl IntoIterator<Item = Entrada>) {
        for e in v {
            self.mandar(e);
        }
    }

    fn pegar(&mut self, texto: &str) {
        let v = self.rejilla.pegado(texto);
        self.mandar_todas(v);
    }

    fn elegido(&self) -> Option<(Punto, Punto)> {
        let (a, b) = self.seleccion?;
        if a == b {
            return None;
        }
        Some(if (a.1, a.0) <= (b.1, b.0) { (a, b) } else { (b, a) })
    }

    fn texto_elegido(&self) -> Option<String> {
        let (a, b) = self.elegido()?;
        let mut s = String::new();
        for n in a.1..=b.1 {
            let desde = if n == a.1 { a.0 } else { 0 };
            let hasta = if n == b.1 { b.0 + 1 } else { self.columnas };
            let linea = self.rejilla.texto_en(n, desde, hasta.min(self.columnas));
            if n > a.1 {
                s.push('\n');
            }
            s.push_str(linea.trim_end_matches([' ', '\0']));
        }
        Some(s)
    }

    /// Escribe lo del programa. Lo elegido se suelta solo si cambió su texto.
    fn escribir(&mut self, texto: &str) {
        let antes = self.texto_elegido();
        self.rejilla.escribir(texto);
        if antes.is_some() && self.texto_elegido() != antes {
            self.seleccion = None;
        }
    }

    fn tecla(&mut self, t: Tecla, app: &App) {
        self.mayus = if matches!(t.codigo, tecla::MAYUS_IZQ | tecla::MAYUS_DER) { t.presionada } else { t.mayus };
        // Apretar ctrl o mayús para un atajo no es escribirle al programa: su
        // eco soltaría lo elegido antes de copiarlo (E-445).
        if !t.presionada || t.es_modificador() {
            return;
        }
        if t.es_ctrl('c') && t.mayus {
            if let Some(s) = self.texto_elegido()
                && let Err(f) = app.esc.copiar(&s)
            {
                self.rejilla.escribir(&format!("\r\n[no se pudo copiar: {}]\r\n", f));
            }
        } else if t.es_ctrl('v') && t.mayus {
            self.rejilla.desplazar(-1_000_000);
            match app.esc.pegar() {
                Ok(s) => self.pegar(&s),
                Err(f) => self.rejilla.escribir(&format!("\r\n[no se pudo pegar: {}]\r\n", f)),
            }
        } else if t.mayus && (t.codigo == tecla::RE_PAG || t.codigo == tecla::AV_PAG) {
            let n = self.filas.saturating_sub(1).max(1) as i32;
            self.rejilla.desplazar(if t.codigo == tecla::RE_PAG { n } else { -n });
        } else {
            self.rejilla.desplazar(-1_000_000);
            self.mandar(Entrada::Tecla(t));
        }
    }

    fn raton(&mut self, m: Raton, e: i32) {
        let columna = ((m.x - margen(e)).max(0) / (8 * e)) as u32;
        let fila = ((m.y - margen(e)).max(0) / (16 * e)) as u32;
        let (columna, fila) = (columna.min(self.columnas - 1), fila.min(self.filas - 1));
        let p = (columna, self.rejilla.linea(fila));
        // Con el programa pidiendo el ratón, es suyo, menos con mayús.
        if self.rejilla.quiere_raton() && self.rejilla.atras() == 0 && !self.mayus && !self.seleccionando {
            if m.cambiados != 0 {
                self.seleccion = None;
            }
            let v = self.rejilla.raton_de_bits(m.botones, m.cambiados, columna, fila);
            self.mandar_todas(v);
        } else if m.pulsado(IZQUIERDO) {
            self.seleccion = Some((p, p));
            self.seleccionando = true;
        } else if self.seleccionando && m.botones & IZQUIERDO != 0 {
            if let Some((_, b)) = &mut self.seleccion {
                *b = p;
            }
        } else {
            self.seleccionando = false;
        }
    }

    fn dibujar(&self, app: &mut App) {
        let mut escena = app.escena();
        let (e, t) = (escena.e, escena.tema);
        let elegido = self.elegido();
        let cursor = self.rejilla.cursor();
        let forma = self.rejilla.forma_cursor();
        for f in 0..self.filas {
            let n = self.rejilla.linea(f);
            let celdas = (0..self.columnas)
                .map(|c| {
                    let celda = self.rejilla.celda(c, f);
                    // Los colores propios, también intercambiados (texto
                    // invertido), son los del tema.
                    let mut frente = match celda.frente {
                        c if c == self.base.0 => t.texto,
                        c if c == self.base.1 => t.fondo,
                        c => c,
                    };
                    let mut fondo = match celda.fondo {
                        c if c == self.base.1 => 0,
                        c if c == self.base.0 => t.texto,
                        c => c,
                    };
                    if elegido.is_some_and(|(a, b)| (n, c) >= (a.1, a.0) && (n, c) <= (b.1, b.0)) {
                        fondo = t.realce;
                    }
                    if app.foco && forma == FormaCursor::Bloque && cursor == Some((c, f)) {
                        (frente, fondo) = (t.fondo, t.acento);
                    }
                    Celda { frente, fondo, ..celda }
                })
                .collect();
            let r = Rect::nuevo(margen(e), margen(e) + f as i32 * 16 * e, self.columnas as i32 * 8 * e, 16 * e);
            escena.poner(r, Pieza::Terminal(celdas));
        }
        if let Some((c, f)) = cursor {
            let (x, y) = (margen(e) + c as i32 * 8 * e, margen(e) + f as i32 * 16 * e);
            if !app.foco {
                escena.poner(Rect::nuevo(x, y, 8 * e, 16 * e), Pieza::Marco { radio: 0, grueso: e, color: t.acento });
            } else if forma == FormaCursor::Subrayado {
                escena.fondo(Rect::nuevo(x, y + 14 * e, 8 * e, 2 * e), t.acento);
            } else if forma == FormaCursor::Barra {
                escena.fondo(Rect::nuevo(x, y, 2 * e, 16 * e), t.acento);
            }
        }
        app.mostrar(escena);
    }

    fn escribir_pendientes(&mut self, canal: &Canal) {
        while let Some(m) = self.pendientes.front() {
            match canal.escribir(m) {
                Ok(()) => drop(self.pendientes.pop_front()),
                // Sin nadie al otro lado no hay a quién mandarlo.
                Err(Error::ParCerrado) => self.pendientes.clear(),
                Err(_) => break,
            }
        }
    }
}

/// Lo que corre en la terminal.
enum Corre {
    Interprete(Proceso),
    Linux(EnMarcha),
}

impl Corre {
    fn final_en(&self) -> (&nv::Manija, u32) {
        match self {
            Corre::Interprete(p) => (p.manija(), senales::TERMINADO),
            Corre::Linux(e) => (e.0.manija(), senales::LEGIBLE | senales::PAR_CERRADO),
        }
    }
}

/// `linux`: la distribución y la orden; vacío = el intérprete.
fn lanzar(s: &Sesion, app: &App, linux: &[String], tamano: (u32, u32)) -> Result<(Canal, Corre), String> {
    let (nuestro, suyo) = Canal::crear().map_err(|e| format!("no se pudo crear el canal de la terminal: {}", e.nombre()))?;
    if !linux.is_empty() {
        let en_marcha = crate::linux::empezar(s, &app.esc, linux, &suyo, tamano)?;
        return Ok((nuestro, Corre::Linux(en_marcha)));
    }
    let escritorio = app.esc.0.conectar_canal().map_err(|f| format!("no hay otra conexión con el escritorio: {}", f))?;
    let proceso = s
        .sistema
        .lanzar(INTERPRETE, &[], &[(sesion::TERMINAL, &suyo), (sesion::ESCRITORIO, &escritorio)])
        .map_err(|f| format!("no se pudo lanzar {}: {}", INTERPRETE, f))?;
    Ok((nuestro, Corre::Interprete(proceso)))
}

pub fn correr(s: &Sesion, esc: Escritorio) -> Result<(), String> {
    let mut app = App::nueva(esc, "Terminal", 720, 440)?;
    let (columnas, filas) = medidas(&app);
    let rejilla = Rejilla::nueva(columnas, filas);
    let limpia = rejilla.celda(0, 0);
    let mut vista = Vista {
        rejilla,
        columnas,
        filas,
        base: (limpia.frente, limpia.fondo),
        seleccion: None,
        seleccionando: false,
        mayus: false,
        pendientes: VecDeque::new(),
    };
    vista.mandar(Entrada::Tamano(columnas, filas));
    let de_linux = s.argumentos.get(1..).unwrap_or_default();
    let (mut canal, mut corre) = match lanzar(s, &app, de_linux, (columnas, filas)) {
        Ok((c, p)) => (Some(c), Some(p)),
        // La ventana se queda abierta con el fallo entero a la vista.
        Err(texto) => {
            vista.rejilla.escribir(&format!("{}\r\n", texto.replace('\n', "\r\n")));
            (None, None)
        }
    };
    let puerto = Puerto::crear().map_err(|e| format!("no se pudo crear el puerto: {}", e.nombre()))?;
    let observar = |r: Result<(), Error>| r.map_err(|e| format!("no se pudo esperar: {}", e.nombre()));
    observar(puerto.observar(app.v.sucesos.manija(), 1, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL))?;
    if let (Some(c), Some(p)) = (&canal, &corre) {
        observar(puerto.observar(c.manija(), 2, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL))?;
        let (fin, cuando) = p.final_en();
        observar(puerto.observar(fin, 3, cuando, modo_espera::UNA_VEZ))?;
    }
    let mut ultimo = Instante::desde_ns(0);
    let mut sucia = true;
    loop {
        let plazo = if sucia {
            ultimo.mas(CUADRO).plazo()
        } else if !vista.pendientes.is_empty() {
            Instante::ahora().mas(CUADRO).plazo()
        } else {
            PLAZO_INFINITO
        };
        match puerto.esperar_uno(plazo) {
            Ok(_) | Err(Error::PlazoVencido) => {}
            Err(e) => return Err(format!("al esperar: {}", e.nombre())),
        }
        let sucesos = match app.pendientes() {
            Ok(l) => l,
            Err(e) => return Err(format!("se perdió la ventana: {}", e.nombre())),
        };
        for suceso in &sucesos {
            // Mover el ratón por encima solo cambia lo que se ve si elige texto.
            let antes = vista.seleccion;
            let de_paso = matches!(suceso, Suceso::Raton { .. } | Suceso::Fuera);
            sucia |= !de_paso;
            match *suceso {
                Suceso::Tecla(t) => vista.tecla(t, &app),
                Suceso::Raton { .. } => {
                    if let Some(m) = Raton::de(suceso) {
                        vista.raton(m, app.tema.escala.clamp(1, 4) as i32);
                    }
                    sucia |= vista.seleccion != antes;
                }
                Suceso::Rueda { x, y, pasos } => {
                    let e = app.tema.escala.clamp(1, 4) as i32;
                    let columna = (((x - margen(e)).max(0) / (8 * e)) as u32).min(vista.columnas - 1);
                    let fila = (((y - margen(e)).max(0) / (16 * e)) as u32).min(vista.filas - 1);
                    let v = vista.rejilla.rueda(pasos, columna, fila);
                    vista.mandar_todas(v);
                }
                Suceso::Foco(tiene) => {
                    // Lo que se suelte sin el foco no llega.
                    vista.mayus &= tiene;
                    let v = vista.rejilla.foco(tiene);
                    vista.mandar_todas(v);
                }
                Suceso::Cerrar => {
                    app.cerrar();
                    return Ok(());
                }
                _ => {}
            }
        }
        let medida = medidas(&app);
        if medida != (vista.columnas, vista.filas) {
            (vista.columnas, vista.filas) = medida;
            vista.rejilla.cambiar_tamano(medida.0, medida.1);
            vista.seleccion = None;
            vista.mandar(Entrada::Tamano(medida.0, medida.1));
            sucia = true;
        }
        let terminado = corre.as_ref().is_some_and(|p| {
            let (fin, cuando) = p.final_en();
            fin.esperar(cuando, Instante::ahora().plazo()).is_ok()
        });
        let mut leido = true;
        let mut cerrado = false;
        if let Some(c) = &canal {
            // Se junta lo que haya, con un tope para no dejar de dibujar.
            let hasta = Instante::ahora().mas(CUADRO);
            let mut junto = String::new();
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
            if !junto.is_empty() {
                vista.escribir(&junto);
                let v = vista.rejilla.respuestas();
                vista.mandar_todas(v);
                if let Some(titulo) = vista.rejilla.titulo_nuevo() {
                    app.titular(String::from(titulo));
                }
                sucia = true;
            }
            leido = junto.is_empty();
            if matches!(corre, Some(Corre::Interprete(_))) && (cerrado || (terminado && junto.is_empty())) {
                app.cerrar();
                return Ok(());
            }
            if terminado {
                // Queda texto por leer: se vuelve enseguida.
                let _ = puerto.encolar_usuario(4, [0; 4]);
            }
            vista.escribir_pendientes(c);
        } else {
            vista.pendientes.clear();
        }
        if cerrado {
            let _ = puerto.cancelar_espera(2);
            canal = None;
        }
        // Una orden de Linux que salió bien cierra la ventana; si no, se queda
        // con lo que dijo a la vista.
        if terminado && leido && let Some(Corre::Linux(e)) = &corre {
            let como = e.esperar_hasta(Instante::ahora().plazo());
            if como == Ok(Final::Codigo(0)) {
                app.cerrar();
                return Ok(());
            }
            vista.rejilla.escribir(&match como {
                Ok(f) => format!("\r\n[terminó con código {}]\r\n", f.como_codigo()),
                Err(e) => format!("\r\n[linux se fue: {}]\r\n", e.nombre()),
            });
            let _ = puerto.cancelar_espera(2);
            (canal, corre, sucia) = (None, None, true);
        }
        if sucia && ultimo.mas(CUADRO).vencido() {
            vista.dibujar(&mut app);
            ultimo = Instante::ahora();
            sucia = false;
        }
    }
}
