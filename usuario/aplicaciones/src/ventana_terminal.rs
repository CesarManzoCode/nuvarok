//! La terminal: muestra la rejilla y lleva al intérprete lo que se teclea.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use dibujo::Rect;
use dibujo::rejilla::Rejilla;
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
/// Columna y fila a la vista.
type Punto = (u32, u32);

struct Vista {
    rejilla: Rejilla,
    columnas: u32,
    filas: u32,
    /// Los colores de una celda sin color propio, para poner los del tema.
    base: (u32, u32),
    seleccion: Option<(Punto, Punto)>,
    seleccionando: bool,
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

    fn pulsar(&mut self, codigo: u16, caracter: Option<char>) {
        self.mandar(Entrada::Tecla(Tecla { codigo, caracter, presionada: true, ..Tecla::default() }));
    }

    fn pegar(&mut self, texto: &str) {
        for c in texto.replace("\r\n", "\n").chars() {
            match c {
                '\n' => self.pulsar(tecla::ENTRAR, None),
                '\t' => self.pulsar(tecla::TABULADOR, Some('\t')),
                c if !c.is_control() => self.pulsar(0, Some(c)),
                _ => {}
            }
        }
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
        for f in a.1..=b.1 {
            let desde = if f == a.1 { a.0 } else { 0 };
            let hasta = if f == b.1 { b.0 + 1 } else { self.columnas };
            let linea: String = (desde..hasta.min(self.columnas)).map(|c| self.rejilla.celda(c, f).c).collect();
            if f > a.1 {
                s.push('\n');
            }
            s.push_str(linea.trim_end_matches([' ', '\0']));
        }
        Some(s)
    }

    fn tecla(&mut self, t: Tecla, app: &App) {
        if !t.presionada {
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
            self.seleccion = None;
        } else {
            self.rejilla.desplazar(-1_000_000);
            self.mandar(Entrada::Tecla(t));
        }
    }

    fn raton(&mut self, m: Raton, e: i32) {
        let columna = ((m.x - margen(e)).max(0) / (8 * e)) as u32;
        let fila = ((m.y - margen(e)).max(0) / (16 * e)) as u32;
        let p = (columna.min(self.columnas - 1), fila.min(self.filas - 1));
        if m.pulsado(IZQUIERDO) {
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
        for f in 0..self.filas {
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
                    if elegido.is_some_and(|(a, b)| (f, c) >= (a.1, a.0) && (f, c) <= (b.1, b.0)) {
                        fondo = t.realce;
                    }
                    if app.foco && cursor == Some((c, f)) {
                        (frente, fondo) = (t.fondo, t.acento);
                    }
                    (if celda.c == '\0' { ' ' } else { celda.c }, frente, fondo)
                })
                .collect();
            let r = Rect::nuevo(margen(e), margen(e) + f as i32 * 16 * e, self.columnas as i32 * 8 * e, 16 * e);
            escena.poner(r, Pieza::Celdas(celdas));
        }
        if !app.foco
            && let Some((c, f)) = cursor
        {
            let r = Rect::nuevo(margen(e) + c as i32 * 8 * e, margen(e) + f as i32 * 16 * e, 8 * e, 16 * e);
            escena.poner(r, Pieza::Marco { radio: 0, grueso: e, color: t.acento });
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

fn lanzar(s: &Sesion, app: &App) -> Result<(Canal, Proceso), String> {
    let (nuestro, suyo) = Canal::crear().map_err(|e| format!("no se pudo crear el canal de la terminal: {}", e.nombre()))?;
    let escritorio = app.esc.0.conectar_canal().map_err(|f| format!("no hay otra conexión con el escritorio: {}", f))?;
    let proceso = s
        .sistema
        .lanzar(INTERPRETE, &[], &[(sesion::TERMINAL, &suyo), (sesion::ESCRITORIO, &escritorio)])
        .map_err(|f| format!("no se pudo lanzar {}: {}", INTERPRETE, f))?;
    Ok((nuestro, proceso))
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
        pendientes: VecDeque::new(),
    };
    vista.mandar(Entrada::Tamano(columnas, filas));
    let (canal, proceso) = match lanzar(s, &app) {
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
    if let (Some(c), Some(p)) = (&canal, &proceso) {
        observar(puerto.observar(c.manija(), 2, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL))?;
        observar(puerto.observar(p.manija(), 3, senales::TERMINADO, modo_espera::UNA_VEZ))?;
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
            sucia = true;
            match *suceso {
                Suceso::Tecla(t) => vista.tecla(t, &app),
                Suceso::Raton { .. } => {
                    if let Some(m) = Raton::de(suceso) {
                        vista.raton(m, app.tema.escala.clamp(1, 4) as i32);
                    }
                }
                Suceso::Rueda { pasos, .. } => {
                    vista.rejilla.desplazar(pasos.saturating_mul(3));
                    vista.seleccion = None;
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
        let terminado = proceso
            .as_ref()
            .is_some_and(|p| p.esperar(senales::TERMINADO, Instante::ahora().plazo()).is_ok());
        if let Some(c) = &canal {
            // Se junta lo que haya, con un tope para no dejar de dibujar.
            let hasta = Instante::ahora().mas(CUADRO);
            let mut junto = String::new();
            let mut cerrado = false;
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
                vista.rejilla.escribir(&junto);
                vista.seleccion = None;
                sucia = true;
            }
            if cerrado || (terminado && junto.is_empty()) {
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
        if sucia && ultimo.mas(CUADRO).vencido() {
            vista.dibujar(&mut app);
            ultimo = Instante::ahora();
            sucia = false;
        }
    }
}
