//! Una terminal de Nuvarok (`entorno::terminal`) como tty de Linux.
//!
//! La terminal entiende las secuencias de xterm y contesta sus consultas, así
//! que aquí solo se lleva el texto como UTF-8 y se traduce lo que llega a los
//! bytes de xterm.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::fmt::Write;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use biblioteca as nv;
use biblioteca::Canal;
use entorno::terminal::{Entrada, Pulso, Raton, Tecla, boton, tecla};
use nv::Error;
use nv::interfaz::senales;
use nv::sinc::{Mutex, Una};
use nv::tiempo::{Duracion, plazo_en};

use super::linea::{ArchivoTerminal, Lado, Terminal};
use super::pty;
use crate::archivo::Archivo;
use crate::errno::{Errno, Res};
use crate::reactor::{self, Observacion, Observador};

/// Al empezar: la terminal se porta como xterm (`\n` solo baja).
const PREPARAR: &str = "\x1b[20l";
/// Al soltarla: fuera de cadenas a medias y de la pantalla alterna, con los
/// modos y los colores de fábrica.
const LIMPIAR: &str = "\x18\x1b\\\x1b[?1049l\x1b[!p\x1b[20h\x1b[m";
/// Que la terminal repita su tamaño: le llega a quien la prestó.
const PEDIR_TAMANO: &str = "\x1b[?18t";

struct Lectura {
    suelta: bool,
    observacion: Option<Observacion>,
}

/// Dónde va el texto que se mira para saber los modos que puso el programa.
#[derive(Clone, Copy, Default)]
enum Mirando {
    #[default]
    Texto,
    Escape,
    Secuencia {
        privada: bool,
        numero: u32,
        /// Modos ya leídos de la secuencia: bits de `MODOS`.
        cuales: u8,
    },
}

/// Los modos privados que cambian lo que se le manda al programa.
const MODOS: [u32; 2] = [1, 1006];

#[derive(Default)]
struct Escritura {
    /// Un carácter partido entre dos escrituras.
    resto: Vec<u8>,
    /// Lo que no cupo en el canal.
    pendiente: String,
    mirando: Mirando,
}

struct Consola {
    canal: Canal,
    terminal: Una<Weak<Terminal>>,
    lectura: Mutex<Lectura>,
    escritura: Mutex<Escritura>,
    cursor_aplicacion: AtomicBool,
    teclado_aplicacion: AtomicBool,
    raton_sgr: AtomicBool,
    /// Columnas y filas, juntas.
    tamano: AtomicU64,
    redimensionada: AtomicBool,
}

impl Consola {
    /// Junta UTF-8 válido y anota los modos.
    fn juntar(&self, e: &mut Escritura, bytes: Vec<u8>) {
        let mut junto = core::mem::take(&mut e.resto);
        if junto.is_empty() {
            junto = bytes;
        } else {
            junto.extend(bytes);
        }
        // Lo normal es que sea válido entero: pasa sin copiarse.
        let texto = String::from_utf8(junto).unwrap_or_else(|x| {
            let junto = x.into_bytes();
            let mut texto = String::new();
            let mut hecho = 0;
            while hecho < junto.len() {
                match core::str::from_utf8(&junto[hecho..]) {
                    Ok(t) => {
                        texto.push_str(t);
                        hecho = junto.len();
                    }
                    Err(x) => {
                        let bueno = hecho + x.valid_up_to();
                        texto.push_str(core::str::from_utf8(&junto[hecho..bueno]).unwrap_or_default());
                        hecho = bueno;
                        let Some(malos) = x.error_len() else { break };
                        texto.push('\u{fffd}');
                        hecho += malos;
                    }
                }
            }
            e.resto.extend_from_slice(&junto[hecho..]);
            texto
        });
        let mut falta = texto.as_str();
        loop {
            // En el texto corriente solo importa el `ESC`.
            if matches!(e.mirando, Mirando::Texto) {
                let Some(i) = falta.find('\x1b') else { break };
                falta = &falta[i..];
            }
            let mut letras = falta.chars();
            let Some(c) = letras.next() else { break };
            self.mirar(&mut e.mirando, c);
            falta = letras.as_str();
        }
        e.pendiente = texto;
    }

    fn mirar(&self, m: &mut Mirando, c: char) {
        *m = match (*m, c) {
            (_, '\x1b') => Mirando::Escape,
            (Mirando::Escape, '[') => Mirando::Secuencia { privada: false, numero: 0, cuales: 0 },
            (Mirando::Escape, '=' | '>') => {
                self.teclado_aplicacion.store(c == '=', Ordering::Relaxed);
                Mirando::Texto
            }
            (Mirando::Escape, 'c') => {
                self.cursor_aplicacion.store(false, Ordering::Relaxed);
                self.teclado_aplicacion.store(false, Ordering::Relaxed);
                self.raton_sgr.store(false, Ordering::Relaxed);
                Mirando::Texto
            }
            (Mirando::Secuencia { privada: false, numero: 0, cuales }, '?') => {
                Mirando::Secuencia { privada: true, numero: 0, cuales }
            }
            (Mirando::Secuencia { privada, numero, cuales }, '0'..='9') => {
                let numero = numero.saturating_mul(10).saturating_add(c as u32 - '0' as u32);
                Mirando::Secuencia { privada, numero, cuales }
            }
            (Mirando::Secuencia { privada, numero, cuales }, ';' | 'h' | 'l') => {
                let cuales = cuales | MODOS.iter().position(|m| *m == numero).map_or(0, |i| 1 << i);
                if c == ';' {
                    Mirando::Secuencia { privada, numero: 0, cuales }
                } else {
                    if privada {
                        if cuales & 1 != 0 {
                            self.cursor_aplicacion.store(c == 'h', Ordering::Relaxed);
                        }
                        if cuales & 2 != 0 {
                            self.raton_sgr.store(c == 'h', Ordering::Relaxed);
                        }
                    }
                    Mirando::Texto
                }
            }
            _ => Mirando::Texto,
        };
    }

    /// Lleva a la terminal lo que haya, hasta que el canal se llene.
    fn llevar(&self, t: &Terminal) {
        let mut e = self.escritura.tomar();
        loop {
            if !e.pendiente.is_empty() {
                match self.canal.escribir(e.pendiente.as_bytes()) {
                    Err(Error::DebeEsperar) => return,
                    // Sin nadie al otro lado se pierde; el reactor cuelga.
                    _ => e.pendiente.clear(),
                }
            }
            let bytes = t.tomar_salida(8192);
            if bytes.is_empty() {
                return;
            }
            self.juntar(&mut e, bytes);
        }
    }

    fn entrada(&self, t: &Terminal, e: Entrada) {
        let bytes = match e {
            Entrada::Tecla(k) if k.presionada => traducir(
                &k,
                self.cursor_aplicacion.load(Ordering::Relaxed),
                self.teclado_aplicacion.load(Ordering::Relaxed),
            ),
            Entrada::Tecla(_) => return,
            Entrada::Tamano(c, f) => {
                let junto = u64::from(c) << 32 | u64::from(f);
                if self.tamano.swap(junto, Ordering::Relaxed) != junto {
                    self.redimensionada.store(true, Ordering::Relaxed);
                    t.cambiar_tamano(c, f);
                }
                return;
            }
            Entrada::Raton(r) => raton(&r, self.raton_sgr.load(Ordering::Relaxed)),
            Entrada::Pegado { texto, empieza, acaba } => {
                let mut v = Vec::with_capacity(texto.len() + 12);
                if empieza {
                    v.extend_from_slice(b"\x1b[200~");
                }
                v.extend_from_slice(texto.as_bytes());
                if acaba {
                    v.extend_from_slice(b"\x1b[201~");
                }
                v
            }
            Entrada::Foco(tiene) => Vec::from(if tiene { b"\x1b[I" } else { b"\x1b[O" }),
            Entrada::Respuesta(texto) => texto.into_bytes(),
        };
        // Lo que no cabe en una terminal que nadie lee se pierde.
        t.recibir(&bytes);
    }

    fn terminal(&self) -> Option<Arc<Terminal>> {
        self.terminal.obtener().and_then(Weak::upgrade)
    }
}

impl Observador for Consola {
    fn paso(&self, observadas: u32) {
        let mut l = self.lectura.tomar();
        if l.suelta {
            return;
        }
        let Some(t) = self.terminal() else { return };
        if observadas & senales::ESCRIBIBLE != 0 {
            self.llevar(&t);
        }
        loop {
            match self.canal.leer() {
                Ok(m) => match Entrada::leer(&m.datos) {
                    Ok(e) => self.entrada(&t, e),
                    Err(x) => nv::eprintln!("linux: la terminal mandó algo que no se entiende: {} ({:?})", x.nombre(), x),
                },
                Err(Error::DebeEsperar) => return,
                Err(x) => {
                    if x != Error::ParCerrado {
                        nv::eprintln!("linux: no se pudo leer la terminal: {} ({:?})", x.nombre(), x);
                    }
                    l.observacion = None;
                    t.colgar();
                    return;
                }
            }
        }
    }
}

struct DeConsola(Arc<Consola>);

impl Lado for DeConsola {
    fn hay_salida(&self, t: &Terminal) {
        self.0.llevar(t);
    }

    fn soltar(&self, t: &Terminal) {
        let c = &self.0;
        {
            // Tras esto no se lee ni un mensaje más: las teclas son de quien la prestó.
            let mut l = c.lectura.tomar();
            if core::mem::replace(&mut l.suelta, true) {
                return;
            }
            l.observacion = None;
        }
        // Desde aquí el programa no escribe más: lo que queda tiene fin.
        t.colgar();
        t.reanudar();
        let mut final_ = String::from(LIMPIAR);
        if c.redimensionada.load(Ordering::Relaxed) {
            final_.push_str(PEDIR_TAMANO);
        }
        // Se lleva lo que quede; una terminal que no lee no retiene a nadie.
        let plazo = plazo_en(Duracion::desde_ms(1000));
        loop {
            c.llevar(t);
            {
                let mut e = c.escritura.tomar();
                if e.pendiente.is_empty() {
                    if final_.is_empty() {
                        return;
                    }
                    e.pendiente = core::mem::take(&mut final_);
                    continue;
                }
            }
            if c.canal.esperar(senales::ESCRIBIBLE | senales::PAR_CERRADO, plazo).is_err() {
                return;
            }
        }
    }
}

/// La terminal de un trabajo y el archivo con que el programa la usa (sus
/// descriptores 0, 1 y 2).
pub fn nueva(canal: Canal, columnas: u32, filas: u32) -> Res<(Arc<Terminal>, Arc<dyn Archivo>)> {
    let consola = Arc::new(Consola {
        canal,
        terminal: Una::new(),
        lectura: Mutex::new(Lectura { suelta: false, observacion: None }),
        escritura: Mutex::new(Escritura { pendiente: String::from(PREPARAR), ..Escritura::default() }),
        cursor_aplicacion: AtomicBool::new(false),
        teclado_aplicacion: AtomicBool::new(false),
        raton_sgr: AtomicBool::new(false),
        tamano: AtomicU64::new(u64::from(columnas) << 32 | u64::from(filas)),
        redimensionada: AtomicBool::new(false),
    });
    let dueno = crate::contexto::contexto().persona.uid;
    let lado = Box::new(DeConsola(consola.clone()));
    let t = pty::alojar(|indice| Terminal::nueva(lado, indice, dueno, columnas, filas))?;
    // Está recién creada: no tenía otra.
    let _ = consola.terminal.iniciar(Arc::downgrade(&t));
    consola.llevar(&t);
    let observador: Arc<dyn Observador> = consola.clone();
    let todas = senales::LEGIBLE | senales::ESCRIBIBLE | senales::PAR_CERRADO;
    let observacion = match reactor::observar(consola.canal.manija(), todas, &observador) {
        Ok(o) => o,
        Err(x) => {
            nv::eprintln!("linux: no se pudo observar la terminal: {} ({:?})", x.nombre(), x);
            pty::desalojar(&t);
            return Err(Errno::from(x));
        }
    };
    consola.lectura.tomar().observacion = Some(observacion);
    // Lo que ya esperaba en el canal.
    consola.paso(senales::LEGIBLE);
    let archivo = ArchivoTerminal::nuevo(t.clone(), format!("/dev/pts/{}", t.indice()));
    Ok((t, archivo))
}

/// El trabajo acabó: la terminal deja de leerse y vuelve a quien la prestó.
pub fn soltar(t: &Arc<Terminal>) {
    t.soltar();
    pty::desalojar(t);
}

// ---- Teclas --------------------------------------------------------------

/// El número de los modificadores en las secuencias de xterm.
fn modificadores(k: &Tecla) -> u32 {
    1 + u32::from(k.mayus) + 2 * u32::from(k.alt) + 4 * u32::from(k.ctrl) + 8 * u32::from(k.superior)
}

/// Teclas `ESC [ n ~`: inicio de la tabla de F5 a F12.
const DE_F5: [u32; 8] = [15, 17, 18, 19, 20, 21, 23, 24];

/// Los bytes que manda xterm por una tecla.
fn traducir(k: &Tecla, cursor_aplicacion: bool, teclado_aplicacion: bool) -> Vec<u8> {
    let m = modificadores(k);
    // `ESC [ 1 ; m L`, o sin modificadores `ESC [ L` / `ESC O L`.
    let letra = |l: char, ss3: bool| -> Vec<u8> {
        if m > 1 {
            format!("\x1b[1;{}{}", m, l).into_bytes()
        } else {
            format!("\x1b{}{}", if ss3 { 'O' } else { '[' }, l).into_bytes()
        }
    };
    let numero = |n: u32| -> Vec<u8> {
        let mut s = format!("\x1b[{}", n);
        if m > 1 {
            // Escribir en una `String` no falla.
            let _ = write!(s, ";{}", m);
        }
        s.push('~');
        s.into_bytes()
    };
    // Los que son un byte: `Alt` es un `ESC` delante.
    let con_alt = |b: &[u8]| -> Vec<u8> {
        let mut v = Vec::with_capacity(b.len() + 1);
        if k.alt {
            v.push(0x1b);
        }
        v.extend_from_slice(b);
        v
    };
    match k.codigo {
        tecla::ARRIBA => letra('A', cursor_aplicacion),
        tecla::ABAJO => letra('B', cursor_aplicacion),
        tecla::DERECHA => letra('C', cursor_aplicacion),
        tecla::IZQUIERDA => letra('D', cursor_aplicacion),
        tecla::INICIO => letra('H', cursor_aplicacion),
        tecla::FIN => letra('F', cursor_aplicacion),
        tecla::INSERTAR => numero(2),
        tecla::SUPRIMIR => numero(3),
        tecla::RE_PAG => numero(5),
        tecla::AV_PAG => numero(6),
        c @ 0x3a..=0x3d => letra(char::from(b'P' + (c - tecla::F1) as u8), true),
        c @ 0x3e..=0x45 => numero(DE_F5[usize::from(c - 0x3e)]),
        tecla::ENTRAR_NUM if teclado_aplicacion => letra('M', true),
        tecla::ENTRAR | tecla::ENTRAR_NUM => con_alt(b"\r"),
        tecla::RETROCESO => con_alt(if k.ctrl { b"\x08" } else { b"\x7f" }),
        tecla::TABULADOR if k.mayus => Vec::from(b"\x1b[Z"),
        tecla::TABULADOR => con_alt(b"\t"),
        tecla::ESCAPE => con_alt(b"\x1b"),
        _ => {
            let Some(c) = k.caracter else { return Vec::new() };
            if k.ctrl {
                let b = match c {
                    'a'..='z' | 'A'..='Z' | '@' | '[' | '\\' | ']' | '^' | '_' => c as u8 & 0x1f,
                    ' ' | '2' => 0,
                    '3'..='7' => c as u8 - b'3' + 0x1b,
                    '-' | '/' => 0x1f,
                    '8' | '?' => 0x7f,
                    _ => return con_alt(c.encode_utf8(&mut [0; 4]).as_bytes()),
                };
                con_alt(&[b])
            } else {
                con_alt(c.encode_utf8(&mut [0; 4]).as_bytes())
            }
        }
    }
}

/// El informe del ratón, en la forma SGR o en la de tres bytes.
fn raton(r: &Raton, sgr: bool) -> Vec<u8> {
    let mut codigo: u32 = match r.boton {
        boton::RUEDA_ARRIBA => 64,
        boton::RUEDA_ABAJO => 65,
        b => u32::from(b.min(boton::NINGUNO)),
    };
    codigo += 4 * u32::from(r.mayus) + 8 * u32::from(r.alt) + 16 * u32::from(r.ctrl);
    if r.pulso == Pulso::Movido {
        codigo += 32;
    }
    let (x, y) = (r.columna.saturating_add(1), r.fila.saturating_add(1));
    if sgr {
        let fin = if r.pulso == Pulso::Soltado { 'm' } else { 'M' };
        return format!("\x1b[<{};{};{}{}", codigo, x, y, fin).into_bytes();
    }
    if r.pulso == Pulso::Soltado {
        codigo |= 3;
    }
    let byte = |n: u32| n.saturating_add(32).min(255) as u8;
    alloc::vec![0x1b, b'[', b'M', byte(codigo), byte(x), byte(y)]
}
