//! La disciplina de línea (lo que Linux hace entre quien teclea y el programa:
//! `termios`, edición del renglón, eco, señales) y lo que tienen en común todas
//! las terminales: control de trabajos, tamaño, colgar y el archivo con que el
//! programa las usa.
//!
//! Candados: el de la terminal nunca se tiene al llamar al `Lado`, ni al mandar
//! señales ni al mirar la tabla de procesos.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::any::Any;
use core::sync::atomic::{AtomicU32, Ordering};

use biblioteca::sinc::Mutex;
use biblioteca::tiempo::{Duracion, Instante};

use super::abi::{self, Termios, cc, i, l, ob};
use crate::archivo::{Archivo, Estado, modo, numero_aparato, o};
use crate::errno::{Errno, Res};
use crate::espera::{Cola, esperar, ev};
use crate::hilo::Hilo;
use crate::proceso::{Proceso, TABLA};
use crate::procesos::informe;
use crate::senales::{self, Info, num};
use crate::usuario::{self, Destino, Origen};

/// Salida que se guarda sin que nadie la lleve antes de frenar al que escribe.
const TOPE_SALIDA: usize = 64 * 1024;
/// El eco no frena a nadie: pasado esto se pierde.
const TOPE_ECO: usize = 2 * TOPE_SALIDA;
/// Entrada sin leer que se guarda en modo crudo.
const TOPE_CRUDO: usize = 64 * 1024;
/// `N_TTY_BUF_SIZE` sin el salto.
const TOPE_RENGLON: usize = 4095;
/// Renglones enteros sin leer.
const TOPE_RENGLONES: usize = 64 * 1024;
const TABULADOR: usize = 8;
/// Grupo `tty`.
pub const GRUPO_TTY: u32 = 5;

/// Quien lleva la salida de una terminal: la de Nuvarok o el maestro de un par.
pub trait Lado: Send + Sync {
    /// Hay salida nueva. Se llama sin candados de la terminal.
    fn hay_salida(&self, t: &Terminal);
    /// El trabajo que la usaba acabó.
    fn soltar(&self, _t: &Terminal) {}
}

struct Interior {
    ajustes: Termios,
    /// Entrada sin leer en modo crudo.
    crudo: VecDeque<u8>,
    /// Renglones terminados (uno vacío es el fin de archivo).
    renglones: VecDeque<Vec<u8>>,
    /// El que se está editando.
    renglon: Vec<u8>,
    en_renglones: usize,
    /// Tras `LNEXT`.
    literal: bool,
    /// En medio de un borrado con `ECHOPRT`.
    borrando: bool,
    /// Columna donde escribe la salida y donde empezó el renglón.
    columna: usize,
    columna_renglon: usize,
    salida: VecDeque<u8>,
    /// Parada con `^S` (`IXON`) o con `TCOOFF`.
    detenida: bool,
    suspendida: bool,
    /// Filas, columnas y sus píxeles (`struct winsize`).
    medida: [u16; 4],
    sesion: i32,
    frente: i32,
    colgada: bool,
    exclusiva: bool,
    /// Modo paquete del maestro y lo que le falta saber.
    paquete: bool,
    novedades: u8,
    dueno: u32,
    grupo: u32,
    permisos: u32,
}

/// Lo que se hace después de soltar el candado.
#[derive(Default)]
struct Efectos {
    senales: Vec<i32>,
    /// Pidieron saber en qué están los programas.
    informe: bool,
}

/// Una terminal, vista desde el programa que corre en ella.
pub struct Terminal {
    estado: Mutex<Interior>,
    pub cola: Cola,
    lado: Box<dyn Lado>,
    /// Índice en `/dev/pts`.
    indice: u32,
    /// Archivos abiertos sobre el lado del programa, y si alguna vez hubo.
    abiertos: AtomicU32,
    veces_abierta: AtomicU32,
}

/// `Ctrl+T`: en qué está cada proceso de la terminal.
const INFORME: u8 = 0x14;

/// Mayor de los `/dev/pts/N`.
pub const MAYOR_PTS: u32 = 136;

impl Interior {
    fn canonico(&self) -> bool {
        self.ajustes.local & l::ICANON != 0 && self.ajustes.local & l::EXTPROC == 0
    }

    fn hay(&self, b: u32) -> bool {
        self.ajustes.local & b != 0
    }

    // ---- Salida --------------------------------------------------------------

    /// `OPOST` y lo que cuelga de él.
    fn sacar(&mut self, b: u8) {
        let of = self.ajustes.salida;
        let procesar = of & ob::OPOST != 0;
        match b {
            b'\n' => {
                if procesar && of & ob::ONLCR != 0 {
                    self.salida.push_back(b'\r');
                    self.columna = 0;
                } else if procesar && of & ob::ONLRET != 0 {
                    self.columna = 0;
                }
                self.salida.push_back(b'\n');
            }
            b'\r' => {
                if procesar && of & ob::ONOCR != 0 && self.columna == 0 {
                    return;
                }
                if procesar && of & ob::OCRNL != 0 {
                    if of & ob::ONLRET != 0 {
                        self.columna = 0;
                    }
                    self.salida.push_back(b'\n');
                } else {
                    self.columna = 0;
                    self.salida.push_back(b'\r');
                }
            }
            b'\t' => {
                let n = TABULADOR - self.columna % TABULADOR;
                self.columna += n;
                if procesar && of & ob::TABDLY == ob::XTABS {
                    self.salida.extend(core::iter::repeat_n(b' ', n));
                } else {
                    self.salida.push_back(b'\t');
                }
            }
            0x08 => {
                self.columna = self.columna.saturating_sub(1);
                self.salida.push_back(b);
            }
            0..0x20 | 0x7f => self.salida.push_back(b),
            _ => {
                if !(self.ajustes.entrada & i::IUTF8 != 0 && b & 0xc0 == 0x80) {
                    self.columna += 1;
                }
                self.salida.push_back(if procesar && of & ob::OLCUC != 0 { b.to_ascii_uppercase() } else { b });
            }
        }
    }

    /// Lo que escribe el programa: los tramos sin caracteres de control pasan
    /// enteros.
    fn sacar_todo(&mut self, mut b: &[u8]) {
        let of = self.ajustes.salida;
        let mayusculas = of & ob::OPOST != 0 && of & ob::OLCUC != 0;
        let utf8 = self.ajustes.entrada & i::IUTF8 != 0;
        while !b.is_empty() {
            let n = if mayusculas { 0 } else { b.iter().position(|&c| c < 0x20 || c == 0x7f).unwrap_or(b.len()) };
            let (letras, resto) = b.split_at(n);
            let sin_columna = if utf8 { letras.iter().filter(|&&c| c & 0xc0 == 0x80).count() } else { 0 };
            self.columna += letras.len() - sin_columna;
            self.salida.extend(letras);
            let Some((&c, resto)) = resto.split_first() else { break };
            self.sacar(c);
            b = resto;
        }
    }

    // ---- Eco -----------------------------------------------------------------

    fn eco(&mut self, b: u8) {
        if self.salida.len() < TOPE_ECO {
            self.sacar(b);
        }
    }

    /// Como se ve un carácter tecleado.
    fn eco_letra(&mut self, b: u8) {
        if self.hay(l::ECHOCTL) && (b < 0x20 && b != b'\t' && b != b'\n' || b == 0x7f) {
            self.eco(b'^');
            self.eco(b ^ 0x40);
        } else {
            self.eco(b);
        }
    }

    fn fin_de_borrado(&mut self) {
        if core::mem::take(&mut self.borrando) {
            self.eco(b'/');
        }
    }

    /// Cuántas columnas ocupó el eco de un byte que empieza en `columna`.
    fn ancho_eco(&self, b: u8, columna: usize) -> usize {
        match b {
            b'\t' => TABULADOR - columna % TABULADOR,
            0..0x20 | 0x7f => {
                if self.hay(l::ECHOCTL) {
                    2
                } else {
                    0
                }
            }
            0x80..0xc0 if self.ajustes.entrada & i::IUTF8 != 0 => 0,
            _ => 1,
        }
    }

    /// Quita el último carácter del renglón y lo borra de la vista.
    fn borrar_uno(&mut self) -> bool {
        let utf8 = self.ajustes.entrada & i::IUTF8 != 0;
        let mut desde = match self.renglon.len().checked_sub(1) {
            Some(n) => n,
            None => return false,
        };
        while utf8 && desde > 0 && self.renglon[desde] & 0xc0 == 0x80 {
            desde -= 1;
        }
        let letra: Vec<u8> = self.renglon.split_off(desde);
        if !self.hay(l::ECHO) {
            return true;
        }
        if self.hay(l::ECHOPRT) {
            if !core::mem::replace(&mut self.borrando, true) {
                self.eco(b'\\');
            }
            letra.iter().for_each(|&b| self.eco_letra(b));
        } else if !self.hay(l::ECHOE) {
            self.eco_letra(self.ajustes.cc[cc::ERASE]);
        } else {
            let primero = letra[0];
            let veces = if primero == b'\t' {
                let antes = self.renglon.iter().fold(self.columna_renglon, |col, &b| col + self.ancho_eco(b, col));
                TABULADOR - antes % TABULADOR
            } else {
                self.ancho_eco(primero, 0)
            };
            for _ in 0..veces {
                self.eco(0x08);
                if primero != b'\t' {
                    self.eco(b' ');
                    self.eco(0x08);
                }
            }
        }
        true
    }

    fn borrar(&mut self, tecla: u8) {
        if self.renglon.is_empty() {
            return;
        }
        let es = |i: usize| self.ajustes.cc[i] != 0 && self.ajustes.cc[i] == tecla;
        if es(cc::ERASE) {
            self.borrar_uno();
        } else if es(cc::WERASE) {
            let mut vio = false;
            while let Some(&u) = self.renglon.last() {
                let de_palabra = u.is_ascii_alphanumeric() || u == b'_' || u >= 0x80;
                if vio && !de_palabra {
                    break;
                }
                vio |= de_palabra;
                self.borrar_uno();
            }
        } else if !self.hay(l::ECHO) {
            self.renglon.clear();
        } else if !self.hay(l::ECHOK) || !self.hay(l::ECHOKE) || !self.hay(l::ECHOE) {
            self.renglon.clear();
            self.fin_de_borrado();
            self.eco_letra(tecla);
            if self.hay(l::ECHOK) {
                self.eco(b'\n');
            }
        } else {
            while self.borrar_uno() {}
        }
    }

    // ---- Entrada -------------------------------------------------------------

    fn entrar_renglon(&mut self) {
        if self.en_renglones < TOPE_RENGLONES {
            let r = core::mem::take(&mut self.renglon);
            self.en_renglones += r.len().max(1);
            self.renglones.push_back(r);
        } else {
            self.renglon.clear();
        }
    }

    fn vaciar_entrada(&mut self) {
        self.crudo.clear();
        self.renglones.clear();
        self.renglon.clear();
        self.en_renglones = 0;
        (self.literal, self.borrando) = (false, false);
        self.novedades |= abi::PAQUETE_LECTURA;
    }

    fn vaciar_salida(&mut self) {
        self.salida.clear();
        self.novedades |= abi::PAQUETE_ESCRITURA;
    }

    fn detener(&mut self, si: bool) {
        if self.detenida != si {
            self.detenida = si;
            self.novedades &= !(abi::PAQUETE_PARADA | abi::PAQUETE_SIGUE);
            self.novedades |= if si { abi::PAQUETE_PARADA } else { abi::PAQUETE_SIGUE };
        }
    }

    /// Un byte que llega de quien teclea. `false`: no cabe.
    fn recibir(&mut self, mut b: u8, efectos: &mut Efectos) -> bool {
        let en = self.ajustes.entrada;
        let ajustes = self.ajustes;
        let es = |k: usize, b: u8| ajustes.cc[k] != 0 && ajustes.cc[k] == b;
        if en & i::ISTRIP != 0 {
            b &= 0x7f;
        }
        if en & i::IUCLC != 0 && self.hay(l::IEXTEN) {
            b = b.to_ascii_lowercase();
        }
        if self.hay(l::EXTPROC) {
            return self.a_crudo(b, false);
        }
        if core::mem::take(&mut self.literal) {
            return self.agregar(b);
        }
        if en & i::IXON != 0 {
            if es(cc::START, b) {
                self.detener(false);
                return true;
            }
            if es(cc::STOP, b) {
                self.detener(true);
                return true;
            }
            if self.detenida && en & i::IXANY != 0 {
                self.detener(false);
            }
        }
        if self.hay(l::ISIG) {
            let senal = if es(cc::INTR, b) {
                Some(num::INT)
            } else if es(cc::QUIT, b) {
                Some(num::QUIT)
            } else if es(cc::SUSP, b) {
                Some(num::TSTP)
            } else {
                None
            };
            // Un programa que lee tecla por tecla la recibe como cualquier otra.
            if senal.is_none() && b == INFORME && self.canonico() {
                efectos.informe = true;
                return true;
            }
            if let Some(s) = senal {
                if !self.hay(l::NOFLSH) {
                    self.vaciar_entrada();
                    self.vaciar_salida();
                }
                if en & i::IXON != 0 {
                    self.detener(false);
                }
                if self.hay(l::ECHO) {
                    self.eco_letra(b);
                }
                efectos.senales.push(s);
                return true;
            }
        }
        if b == b'\r' {
            if en & i::IGNCR != 0 {
                return true;
            }
            if en & i::ICRNL != 0 {
                b = b'\n';
            }
        } else if b == b'\n' && en & i::INLCR != 0 {
            b = b'\r';
        }
        if !self.canonico() {
            return self.agregar(b);
        }
        let extendido = self.hay(l::IEXTEN);
        if es(cc::ERASE, b) || es(cc::KILL, b) || extendido && es(cc::WERASE, b) {
            self.borrar(b);
        } else if extendido && es(cc::LNEXT, b) {
            self.literal = true;
            if self.hay(l::ECHO) {
                self.fin_de_borrado();
                if self.hay(l::ECHOCTL) {
                    self.eco(b'^');
                    self.eco(0x08);
                }
            }
        } else if extendido && self.hay(l::ECHO) && es(cc::REPRINT, b) {
            self.fin_de_borrado();
            self.eco_letra(b);
            self.eco(b'\n');
            self.columna_renglon = self.columna;
            for k in 0..self.renglon.len() {
                self.eco_letra(self.renglon[k]);
            }
        } else if b == b'\n' {
            if self.hay(l::ECHO) || self.hay(l::ECHONL) {
                self.fin_de_borrado();
                self.eco(b'\n');
            }
            self.renglon.push(b);
            self.entrar_renglon();
        } else if es(cc::EOF, b) {
            self.entrar_renglon();
        } else if es(cc::EOL, b) || extendido && es(cc::EOL2, b) {
            if self.hay(l::ECHO) {
                self.eco_letra(b);
            }
            self.renglon.push(b);
            self.entrar_renglon();
        } else {
            return self.agregar(b);
        }
        true
    }

    fn a_crudo(&mut self, b: u8, con_eco: bool) -> bool {
        if self.crudo.len() >= TOPE_CRUDO {
            return false;
        }
        if con_eco && self.hay(l::ECHO) {
            self.fin_de_borrado();
            if b == b'\n' { self.eco(b) } else { self.eco_letra(b) }
        }
        self.crudo.push_back(b);
        if b == 0xff && self.ajustes.entrada & i::PARMRK != 0 && self.ajustes.entrada & i::ISTRIP == 0 {
            self.crudo.push_back(b);
        }
        true
    }

    /// Un carácter más del renglón o de la entrada cruda, con su eco.
    fn agregar(&mut self, b: u8) -> bool {
        if !self.canonico() {
            return self.a_crudo(b, true);
        }
        if self.renglon.len() >= TOPE_RENGLON {
            if self.ajustes.entrada & i::IMAXBEL != 0 {
                self.eco(0x07);
            }
            return true;
        }
        if self.hay(l::ECHO) {
            self.fin_de_borrado();
            if self.renglon.is_empty() {
                self.columna_renglon = self.columna;
            }
            self.eco_letra(b);
        }
        self.renglon.push(b);
        true
    }

    // ---- Lectura -------------------------------------------------------------

    fn listos(&self) -> usize {
        if self.canonico() {
            self.renglones.front().map_or(0, Vec::len)
        } else {
            self.crudo.len()
        }
    }

    fn se_puede_leer(&self) -> bool {
        if self.canonico() {
            !self.renglones.is_empty()
        } else {
            let minimo = if self.ajustes.cc[cc::TIME] == 0 { usize::from(self.ajustes.cc[cc::MIN].max(1)) } else { 1 };
            self.crudo.len() >= minimo
        }
    }

    /// Pasa a `d` lo que haya en crudo.
    fn dar_crudo(&mut self, d: &mut Destino<'_>) -> Res<usize> {
        let mut total = 0;
        while d.restante() > 0 && !self.crudo.is_empty() {
            let n = d.poner(self.crudo.as_slices().0)?;
            self.crudo.drain(..n);
            total += n;
        }
        Ok(total)
    }

    fn dar_renglon(&mut self, d: &mut Destino<'_>) -> Res<Option<usize>> {
        let Some(r) = self.renglones.front_mut() else { return Ok(None) };
        let n = if r.is_empty() { 0 } else { d.poner(r)? };
        r.drain(..n);
        if r.is_empty() {
            self.renglones.pop_front();
        }
        self.en_renglones = self.en_renglones.saturating_sub(n.max(1));
        Ok(Some(n))
    }

    fn cambiar_ajustes(&mut self, nuevos: Termios) {
        let antes = self.ajustes;
        let era = self.canonico();
        self.ajustes = nuevos;
        let es = self.canonico();
        // Lo que esperaba no se pierde al cambiar de modo.
        if era && !es {
            for r in self.renglones.drain(..) {
                self.crudo.extend(r);
            }
            self.crudo.extend(self.renglon.drain(..));
            self.en_renglones = 0;
        } else if !era && es && !self.crudo.is_empty() {
            let r: Vec<u8> = self.crudo.drain(..).collect();
            self.en_renglones += r.len();
            self.renglones.push_back(r);
        }
        if nuevos.entrada & i::IXON == 0 {
            self.detener(false);
        }
        let de_parada = |t: &Termios| t.entrada & i::IXON != 0 && t.cc[cc::STOP] == 19 && t.cc[cc::START] == 17;
        if de_parada(&antes) != de_parada(&nuevos) {
            self.novedades |= if de_parada(&nuevos) { abi::PAQUETE_CON_PARADA } else { abi::PAQUETE_SIN_PARADA };
        }
        if (antes.local | nuevos.local) & l::EXTPROC != 0 {
            self.novedades |= abi::PAQUETE_AJUSTES;
        }
    }
}

/// El grupo no tiene a nadie cuyo padre, en otro grupo de la misma sesión,
/// pueda volver a ponerlo en marcha.
fn huerfano(grupo: i32) -> bool {
    !TABLA.del_grupo(grupo).iter().any(|p| {
        TABLA.proceso(p.padre.load(Ordering::Relaxed)).is_some_and(|padre| {
            !padre.es_zombi()
                && padre.grupo.load(Ordering::Relaxed) != grupo
                && padre.sesion.load(Ordering::Relaxed) == p.sesion.load(Ordering::Relaxed)
        })
    })
}

impl Terminal {
    pub fn nueva(lado: Box<dyn Lado>, indice: u32, dueno: u32, columnas: u32, filas: u32) -> Arc<Terminal> {
        let medida = |n: u32, por: u32| (n.min(u32::from(u16::MAX)) as u16, (n.saturating_mul(por)).min(65535) as u16);
        let (f, alto) = medida(filas, 16);
        let (col, ancho) = medida(columnas, 8);
        Arc::new(Terminal {
            estado: Mutex::new(Interior {
                ajustes: Termios::de_fabrica(),
                crudo: VecDeque::new(),
                renglones: VecDeque::new(),
                renglon: Vec::new(),
                en_renglones: 0,
                literal: false,
                borrando: false,
                columna: 0,
                columna_renglon: 0,
                salida: VecDeque::new(),
                detenida: false,
                suspendida: false,
                medida: [f, col, ancho, alto],
                sesion: 0,
                frente: 0,
                colgada: false,
                exclusiva: false,
                paquete: false,
                novedades: 0,
                dueno,
                grupo: GRUPO_TTY,
                permisos: 0o620,
            }),
            cola: Cola::nueva(),
            lado,
            indice,
            abiertos: AtomicU32::new(0),
            veces_abierta: AtomicU32::new(0),
        })
    }

    /// Mayor y menor de su aparato.
    pub fn numero(&self) -> (u32, u32) {
        (MAYOR_PTS, self.indice)
    }

    pub fn indice(&self) -> u32 {
        self.indice
    }

    /// Sin sesión todavía, la toma el líder que nació con ella por terminal.
    fn adoptar(&self) {
        if self.estado.tomar().sesion != 0 {
            return;
        }
        let lider = TABLA.todos().into_iter().find(|p| {
            p.pid == p.sesion.load(Ordering::Relaxed) && self.es_de(p)
        });
        if let Some(p) = lider {
            let mut e = self.estado.tomar();
            if e.sesion == 0 && !e.colgada {
                (e.sesion, e.frente) = (p.pid, p.grupo.load(Ordering::Relaxed));
            }
        }
    }

    pub fn sesion(&self) -> i32 {
        self.adoptar();
        self.estado.tomar().sesion
    }

    /// El grupo del frente (0 = ninguno).
    pub fn grupo_frente(&self) -> i32 {
        self.adoptar();
        self.estado.tomar().frente
    }

    fn es_de(&self, p: &Proceso) -> bool {
        p.terminal.tomar().as_ref().is_some_and(|t| core::ptr::eq(Arc::as_ptr(t), self))
    }

    /// Es la terminal de control de `p`.
    pub fn controla(&self, p: &Proceso) -> bool {
        self.es_de(p) && self.sesion() == p.sesion.load(Ordering::Relaxed)
    }

    /// `p`, líder de su sesión, la toma como terminal de control.
    pub fn asignar(self: &Arc<Terminal>, p: &Proceso) {
        {
            let mut e = self.estado.tomar();
            (e.sesion, e.frente) = (p.sesion.load(Ordering::Relaxed), p.grupo.load(Ordering::Relaxed));
        }
        *p.terminal.tomar() = Some(self.clone());
    }

    /// Quien la abre sin `O_NOCTTY`, lidera su sesión y no tiene terminal, se
    /// queda con ella si está libre.
    pub fn al_abrir(self: &Arc<Terminal>, h: &Hilo, banderas: u32) {
        let p = &h.proceso;
        if banderas & (o::SIN_TERMINAL | o::RUTA) == 0
            && p.pid == p.sesion.load(Ordering::Relaxed)
            && p.terminal.tomar().is_none()
            && self.sesion() == 0
        {
            self.asignar(p);
        }
    }

    /// Ningún proceso de `sesion` la sigue teniendo.
    fn olvidar_sesion(&self, sesion: i32) {
        for p in TABLA.de_la_sesion(sesion) {
            if self.es_de(&p) {
                p.terminal.tomar().take();
            }
        }
    }

    /// Terminó el líder de la sesión: `SIGHUP` y `SIGCONT` al frente y la
    /// terminal queda libre.
    pub fn al_morir_lider(&self) {
        // Puede que nadie la haya necesitado todavía.
        self.adoptar();
        let (sesion, frente) = {
            let mut e = self.estado.tomar();
            (core::mem::take(&mut e.sesion), core::mem::take(&mut e.frente))
        };
        senalar_colgado(frente);
        if sesion != 0 {
            self.olvidar_sesion(sesion);
        }
    }

    /// Se fue el otro lado: `SIGHUP` y `SIGCONT`, y desde ahora leer da 0.
    pub fn colgar(&self) {
        self.adoptar();
        let (sesion, frente) = {
            let mut e = self.estado.tomar();
            if e.colgada {
                return;
            }
            e.colgada = true;
            e.vaciar_entrada();
            (core::mem::take(&mut e.sesion), core::mem::take(&mut e.frente))
        };
        senalar_colgado(frente);
        if sesion != 0 {
            if let Some(lider) = TABLA.proceso(sesion)
                && lider.grupo.load(Ordering::Relaxed) != frente
            {
                // Terminar es lo único que puede fallar: que ya no esté.
                let _ = senales::a_proceso(&lider, Info::del_sistema(num::HUP));
                let _ = senales::a_proceso(&lider, Info::del_sistema(num::CONT));
            }
            self.olvidar_sesion(sesion);
        }
        self.cola.despertar(ev::LECTURA | ev::ESCRITURA | ev::COLGADO | ev::ERROR);
    }

    pub fn colgada(&self) -> bool {
        self.estado.tomar().colgada
    }

    /// Lo tecleado. Devuelve cuánto se quedó (menos si no cabe más).
    pub fn recibir(&self, datos: &[u8]) -> usize {
        if datos.is_empty() {
            return 0;
        }
        self.adoptar();
        let mut efectos = Efectos::default();
        let (hechos, frente, con_salida) = {
            let mut e = self.estado.tomar();
            if e.colgada {
                return datos.len();
            }
            let hechos = datos.iter().take_while(|&&b| e.recibir(b, &mut efectos)).count();
            // También lo que `^S` tenía parado, si esto lo soltó.
            (hechos, e.frente, !e.salida.is_empty())
        };
        if frente > 0 {
            for s in efectos.senales {
                // Un grupo que ya no está no recibe nada.
                let _ = senales::a_grupo(frente, Info::del_sistema(s));
            }
        }
        if efectos.informe {
            let texto = informe::de_la_sesion(self.sesion());
            let mut e = self.estado.tomar();
            if e.columna != 0 {
                e.sacar(b'\n');
            }
            texto.bytes().for_each(|b| e.sacar(b));
        }
        self.cola.despertar(ev::LECTURA | ev::ESCRITURA | ev::URGENTE);
        if con_salida || efectos.informe {
            self.lado.hay_salida(self);
        }
        hechos
    }

    /// Suelta la salida parada.
    pub fn reanudar(&self) {
        let mut e = self.estado.tomar();
        e.detener(false);
        e.suspendida = false;
    }

    /// Saca hasta `maximo` bytes de salida, si no está parada.
    pub fn tomar_salida(&self, maximo: usize) -> Vec<u8> {
        let v: Vec<u8> = {
            let mut e = self.estado.tomar();
            if e.detenida || e.suspendida {
                return Vec::new();
            }
            let n = e.salida.len().min(maximo);
            let mut v = Vec::with_capacity(n);
            let (a, b) = e.salida.as_slices();
            let de_a = n.min(a.len());
            v.extend_from_slice(&a[..de_a]);
            v.extend_from_slice(&b[..n - de_a]);
            e.salida.drain(..n);
            v
        };
        if !v.is_empty() {
            self.cola.despertar(ev::ESCRITURA);
        }
        v
    }

    /// Cambió la ventana: `SIGWINCH` al frente.
    pub fn cambiar_tamano(&self, columnas: u32, filas: u32) {
        let corto = |n: u32| n.min(65535) as u16;
        self.medir([corto(filas), corto(columnas), corto(columnas.saturating_mul(8)), corto(filas.saturating_mul(16))]);
    }

    fn medir(&self, medida: [u16; 4]) {
        self.adoptar();
        let frente = {
            let mut e = self.estado.tomar();
            if e.medida == medida {
                return;
            }
            e.medida = medida;
            e.frente
        };
        if frente > 0 {
            let _ = senales::a_grupo(frente, Info::del_sistema(num::WINCH));
        }
    }

    /// El control de trabajos para quien la lee, la escribe o la cambia desde
    /// el fondo.
    fn comprobar_fondo(&self, h: &Hilo, senal: i32) -> Res<()> {
        let p = &h.proceso;
        if !self.controla(p) {
            return Ok(());
        }
        let (frente, grupo) = (self.grupo_frente(), p.grupo.load(Ordering::Relaxed));
        if frente == 0 || frente == grupo {
            return Ok(());
        }
        let tapada = h.senales.tomar().mascara.tiene(senal);
        let ignorada = p.acciones.tomar().clone().tomar().0[senal as usize].manejador == 1;
        if tapada || ignorada {
            return if senal == num::TTIN { Err(Errno::EIO) } else { Ok(()) };
        }
        if huerfano(grupo) {
            return Err(Errno::EIO);
        }
        let _ = senales::a_grupo(grupo, Info::del_sistema(senal));
        Err(Errno::REINICIAR)
    }

    fn leer(&self, h: &Hilo, d: &mut Destino<'_>, espera: bool) -> Res<usize> {
        if d.restante() == 0 {
            return Ok(0);
        }
        let colas = [(&self.cola, ev::LECTURA | ev::ERROR | ev::COLGADO)];
        let mut total = 0;
        let mut plazo = {
            let e = self.estado.tomar();
            let (minimo, decimas) = (e.ajustes.cc[cc::MIN], e.ajustes.cc[cc::TIME]);
            (!e.canonico() && minimo == 0 && decimas != 0).then(|| decimas_desde_ahora(decimas))
        };
        loop {
            // `Some(true)`: ya está completa.
            let paso = esperar(h, &colas, plazo, || {
                if let Err(x) = self.comprobar_fondo(h, num::TTIN) {
                    return Some(Err(x));
                }
                let mut e = self.estado.tomar();
                if e.colgada {
                    return Some(Ok(true));
                }
                if e.canonico() {
                    return match e.dar_renglon(d) {
                        Ok(Some(n)) => {
                            total += n;
                            Some(Ok(true))
                        }
                        Ok(None) => (!espera).then_some(Err(Errno::EAGAIN)),
                        Err(x) => Some(Err(x)),
                    };
                }
                let (minimo, decimas) = (usize::from(e.ajustes.cc[cc::MIN]), e.ajustes.cc[cc::TIME]);
                // Con `TIME`, cada byte se toma al llegar para medir el hueco.
                let falta = if decimas != 0 || !espera { 1 } else { minimo.saturating_sub(total).min(d.restante()).max(1) };
                if e.crudo.len() >= falta || e.crudo.len() >= TOPE_CRUDO {
                    return match e.dar_crudo(d) {
                        Ok(n) => {
                            total += n;
                            Some(Ok(total >= minimo || d.restante() == 0 || !espera))
                        }
                        Err(x) => Some(Err(x)),
                    };
                }
                if minimo == 0 && decimas == 0 {
                    Some(Ok(true))
                } else if espera {
                    None
                } else {
                    Some(Err(Errno::EAGAIN))
                }
            });
            match paso {
                Ok(true) => break,
                Ok(false) => {
                    let decimas = self.estado.tomar().ajustes.cc[cc::TIME];
                    plazo = (decimas != 0).then(|| decimas_desde_ahora(decimas));
                }
                Err(Errno::ETIMEDOUT) => break,
                Err(_) if total > 0 => break,
                Err(x) => return Err(x),
            }
        }
        // Queda sitio para quien teclea.
        self.cola.despertar(ev::ESCRITURA);
        Ok(total)
    }

    fn escribir(&self, h: &Hilo, o: &mut Origen<'_>, espera: bool) -> Res<usize> {
        if self.estado.tomar().ajustes.local & l::TOSTOP != 0 {
            self.comprobar_fondo(h, num::TTOU)?;
        }
        let colas = [(&self.cola, ev::ESCRITURA | ev::ERROR | ev::COLGADO)];
        let mut total = 0;
        let mut trozo = [0u8; 4096];
        while o.restante() > 0 {
            let sitio = esperar(h, &colas, None, || {
                let e = self.estado.tomar();
                if e.colgada {
                    Some(Err(Errno::EIO))
                } else if !e.detenida && !e.suspendida && e.salida.len() < TOPE_SALIDA {
                    Some(Ok(()))
                } else if espera {
                    None
                } else {
                    Some(Err(Errno::EAGAIN))
                }
            });
            let n = match sitio.and_then(|()| o.sacar(&mut trozo)) {
                Ok(n) => n,
                Err(_) if total > 0 => break,
                Err(x) => return Err(x),
            };
            self.estado.tomar().sacar_todo(&trozo[..n]);
            total += n;
            self.cola.despertar(ev::LECTURA);
            self.lado.hay_salida(self);
        }
        Ok(total)
    }

    /// Escribe `texto` de parte de la personalidad, no de un programa.
    pub fn decir(&self, texto: &str) {
        self.estado.tomar().sacar_todo(texto.as_bytes());
        self.lado.hay_salida(self);
    }

    /// Pregunta algo que no se ve al teclearlo, en nombre del programa que `h` va
    /// a ejecutar. Lo tecleado antes se tira. `EACCES` si se contesta con el fin de
    /// archivo.
    pub fn pedir_clave(&self, h: &Hilo, pregunta: &str) -> Res<Vec<u8>> {
        self.comprobar_fondo(h, num::TTIN)?;
        let antes = {
            let mut e = self.estado.tomar();
            let antes = e.ajustes;
            let mut nuevos = antes;
            nuevos.entrada |= i::ICRNL;
            nuevos.local = nuevos.local & !(l::ECHO | l::EXTPROC) | l::ICANON | l::ISIG | l::ECHONL;
            e.vaciar_entrada();
            e.cambiar_ajustes(nuevos);
            antes
        };
        self.decir(pregunta);
        let colas = [(&self.cola, ev::LECTURA | ev::ERROR | ev::COLGADO)];
        let dado = esperar(h, &colas, None, || {
            if let Err(x) = self.comprobar_fondo(h, num::TTIN) {
                return Some(Err(x));
            }
            let mut e = self.estado.tomar();
            if e.colgada {
                return Some(Err(Errno::EIO));
            }
            let r = e.renglones.pop_front()?;
            e.en_renglones = e.en_renglones.saturating_sub(r.len().max(1));
            Some(Ok(r))
        });
        self.estado.tomar().cambiar_ajustes(antes);
        let mut r = dado?;
        match r.pop() {
            Some(b'\n') => Ok(r),
            // Un renglón cortado con `^D` vale sin su salto.
            Some(b) => {
                r.push(b);
                Ok(r)
            }
            None => {
                self.decir("\n");
                Err(Errno::EACCES)
            }
        }
    }

    /// Lo que está listo del lado del programa.
    fn listo(&self) -> u32 {
        let e = self.estado.tomar();
        if e.colgada {
            return ev::LECTURA | ev::ESCRITURA | ev::ERROR | ev::COLGADO;
        }
        let mut v = 0;
        if e.se_puede_leer() {
            v |= ev::LECTURA;
        }
        if !e.detenida && !e.suspendida && e.salida.len() < TOPE_SALIDA {
            v |= ev::ESCRITURA;
        }
        v
    }

    fn estado_de(&self) -> Estado {
        let e = self.estado.tomar();
        Estado {
            aparato: numero_aparato(0, 24),
            nodo: u64::from(self.indice) + 3,
            modo: modo::CARACTERES | e.permisos,
            enlaces: 1,
            dueno: e.dueno,
            grupo: e.grupo,
            aparato_propio: numero_aparato(MAYOR_PTS, self.indice),
            tamano_bloque: 1024,
            ..Estado::default()
        }
    }

    /// El estado de su nodo en `/dev/pts`.
    pub fn estado_nodo(&self) -> Estado {
        self.estado_de()
    }

    pub fn permisos(&self) -> (u32, u32, u32) {
        let e = self.estado.tomar();
        (e.dueno, e.grupo, e.permisos)
    }

    pub fn fijar_permisos(&self, dueno: u32, grupo: u32, permisos: u32) {
        let mut e = self.estado.tomar();
        (e.dueno, e.grupo, e.permisos) = (dueno, grupo, permisos & 0o7777);
    }

    pub fn exclusiva(&self) -> bool {
        self.estado.tomar().exclusiva
    }

    // ---- Para el maestro -----------------------------------------------------

    /// Entrada guardada, salida por leer, modo paquete y lo que falta avisar.
    pub fn vista_maestro(&self) -> (bool, usize, bool, u8) {
        let e = self.estado.tomar();
        let cabe = e.crudo.len() < TOPE_CRUDO && e.en_renglones < TOPE_RENGLONES;
        let salida = if e.detenida || e.suspendida { 0 } else { e.salida.len() };
        (cabe, salida, e.paquete, e.novedades)
    }

    pub fn fijar_paquete(&self, si: bool) {
        let mut e = self.estado.tomar();
        e.paquete = si;
        e.novedades = 0;
    }

    pub fn tomar_novedades(&self) -> u8 {
        core::mem::take(&mut self.estado.tomar().novedades)
    }

    /// El maestro abrió o nunca lo abrió nadie.
    pub fn sin_nadie(&self) -> bool {
        self.veces_abierta.load(Ordering::SeqCst) != 0 && self.abiertos.load(Ordering::SeqCst) == 0
    }

    pub fn soltar(&self) {
        self.lado.soltar(self);
    }

    /// Manda una señal al grupo del frente (`TIOCSIG`).
    pub fn senalar_frente(&self, senal: i32) -> Res {
        if !(1..=num::MAXIMA).contains(&senal) {
            return Err(Errno::EINVAL);
        }
        let frente = self.grupo_frente();
        if frente > 0 {
            let _ = senales::a_grupo(frente, Info::del_sistema(senal));
        }
        Ok(0)
    }

    // ---- ioctl ---------------------------------------------------------------

    /// Espera a que se haya llevado la salida (`tcdrain`).
    fn drenar(&self, h: &Hilo) -> Res<()> {
        let colas = [(&self.cola, ev::ESCRITURA | ev::ERROR | ev::COLGADO)];
        esperar(h, &colas, None, || {
            let e = self.estado.tomar();
            (e.colgada || e.salida.is_empty()).then_some(Ok(()))
        })
    }

    fn vaciar(&self, entrada: bool, salida: bool) {
        {
            let mut e = self.estado.tomar();
            if entrada {
                e.vaciar_entrada();
            }
            if salida {
                e.vaciar_salida();
            }
        }
        self.cola.despertar(ev::ESCRITURA | ev::URGENTE);
    }

    /// Las `ioctl` de los dos lados; `maestro` cambia lo que exige ser la
    /// terminal de control.
    pub fn control(self: &Arc<Terminal>, h: &Hilo, orden: u32, arg: u64, maestro: bool) -> Res {
        use abi::orden as io;
        if self.colgada() && !maestro {
            return Err(if orden == io::TIOCSPGRP { Errno::ENOTTY } else { Errno::EIO });
        }
        let p = &h.proceso;
        let raiz = h.credenciales().raiz.is_some();
        let de_control = || if maestro || self.controla(p) { Ok(()) } else { Err(Errno::ENOTTY) };
        // Cambiarla desde el fondo manda `SIGTTOU`.
        let cambiar = || if maestro { Ok(()) } else { self.comprobar_fondo(h, num::TTOU) };
        match orden {
            io::TCGETS | io::TCGETS2 | io::TCGETA => {
                // Sin el candado mientras se escribe en el programa.
                let t = self.estado.tomar().ajustes;
                match orden {
                    io::TCGETS => usuario::escribir(arg, &t.a_termios())?,
                    io::TCGETS2 => usuario::escribir(arg, &t.a_termios2())?,
                    _ => usuario::escribir(arg, &t.a_termio())?,
                }
            }
            io::TCSETS | io::TCSETSW | io::TCSETSF | io::TCSETS2 | io::TCSETSW2 | io::TCSETSF2 | io::TCSETA | io::TCSETAW | io::TCSETAF => {
                cambiar()?;
                let actual = self.estado.tomar().ajustes;
                let nuevos = match orden {
                    io::TCSETS | io::TCSETSW | io::TCSETSF => actual.con_termios(&usuario::leer(arg)?),
                    io::TCSETS2 | io::TCSETSW2 | io::TCSETSF2 => actual.con_termios2(&usuario::leer(arg)?),
                    _ => actual.con_termio(&usuario::leer(arg)?),
                };
                if matches!(orden, io::TCSETSW | io::TCSETSF | io::TCSETSW2 | io::TCSETSF2 | io::TCSETAW | io::TCSETAF) {
                    self.drenar(h)?;
                }
                if matches!(orden, io::TCSETSF | io::TCSETSF2 | io::TCSETAF) {
                    self.vaciar(true, false);
                }
                self.estado.tomar().cambiar_ajustes(nuevos);
                self.cola.despertar(ev::LECTURA | ev::ESCRITURA | ev::URGENTE);
                self.lado.hay_salida(self);
            }
            io::TCSBRK | io::TCSBRKP => {
                cambiar()?;
                // No hay línea que cortar: solo `tcdrain` hace algo.
                self.drenar(h)?;
            }
            io::TIOCSBRK | io::TIOCCBRK => cambiar()?,
            io::TCXONC => {
                cambiar()?;
                match arg {
                    0 | 1 => self.estado.tomar().suspendida = arg == 0,
                    2 | 3 => {
                        let mut e = self.estado.tomar();
                        let letra = e.ajustes.cc[if arg == 2 { cc::STOP } else { cc::START }];
                        if letra != 0 {
                            e.salida.push_back(letra);
                        }
                    }
                    _ => return Err(Errno::EINVAL),
                }
                self.cola.despertar(ev::ESCRITURA);
                self.lado.hay_salida(self);
            }
            io::TCFLSH => {
                cambiar()?;
                // Desde el maestro, la entrada de uno es la salida del otro.
                let (entrada, salida) = match arg {
                    0 => (true, false),
                    1 => (false, true),
                    2 => (true, true),
                    _ => return Err(Errno::EINVAL),
                };
                if maestro { self.vaciar(salida, entrada) } else { self.vaciar(entrada, salida) }
            }
            io::TIOCEXCL | io::TIOCNXCL => self.estado.tomar().exclusiva = orden == io::TIOCEXCL,
            io::TIOCGEXCL => usuario::escribir(arg, &i32::from(self.exclusiva()))?,
            io::TIOCSCTTY => {
                let lider = p.pid == p.sesion.load(Ordering::Relaxed);
                if lider && self.controla(p) {
                    return Ok(0);
                }
                if !lider || p.terminal.tomar().is_some() {
                    return Err(Errno::EPERM);
                }
                let de_otra = self.sesion();
                if de_otra != 0 && de_otra != p.pid {
                    if arg != 1 || !raiz {
                        return Err(Errno::EPERM);
                    }
                    self.olvidar_sesion(de_otra);
                }
                self.asignar(p);
            }
            io::TIOCNOTTY => {
                if !self.controla(p) {
                    return Err(Errno::ENOTTY);
                }
                if p.pid == p.sesion.load(Ordering::Relaxed) {
                    self.al_morir_lider();
                } else {
                    p.terminal.tomar().take();
                }
            }
            io::TIOCGPGRP => {
                de_control()?;
                usuario::escribir(arg, &p.visto(self.grupo_frente()))?;
            }
            io::TIOCSPGRP => {
                if !self.controla(p) {
                    return Err(Errno::ENOTTY);
                }
                cambiar()?;
                let grupo: i32 = usuario::leer(arg)?;
                if grupo < 0 {
                    return Err(Errno::EINVAL);
                }
                let grupo = p.global(grupo).ok_or(Errno::ESRCH)?;
                let miembros = TABLA.del_grupo(grupo);
                let Some(uno) = miembros.first() else { return Err(Errno::ESRCH) };
                if uno.sesion.load(Ordering::Relaxed) != p.sesion.load(Ordering::Relaxed) {
                    return Err(Errno::EPERM);
                }
                self.estado.tomar().frente = grupo;
                self.cola.despertar(ev::LECTURA | ev::ESCRITURA);
            }
            io::TIOCGSID => {
                de_control()?;
                let sesion = self.sesion();
                if sesion == 0 {
                    return Err(Errno::ENOTTY);
                }
                usuario::escribir(arg, &p.visto(sesion))?;
            }
            io::TIOCSTI => {
                // Como un Linux con `dev.tty.legacy_tiocsti` apagado.
                if !raiz {
                    return Err(Errno::EIO);
                }
                let b: u8 = usuario::leer(arg)?;
                self.recibir(&[b]);
            }
            io::TIOCGWINSZ => {
                let medida = self.estado.tomar().medida;
                usuario::escribir(arg, &medida)?;
            }
            io::TIOCSWINSZ => self.medir(usuario::leer(arg)?),
            io::FIONREAD => {
                let n = self.estado.tomar().listos();
                usuario::escribir(arg, &(n.min(i32::MAX as usize) as i32))?;
            }
            io::TIOCOUTQ => {
                let n = self.estado.tomar().salida.len();
                usuario::escribir(arg, &(n.min(i32::MAX as usize) as i32))?;
            }
            io::TIOCGETD => usuario::escribir(arg, &0i32)?,
            io::TIOCSETD => {
                if usuario::leer::<i32>(arg)? != 0 {
                    return Err(Errno::EINVAL);
                }
            }
            io::TIOCGDEV => usuario::escribir(arg, &(MAYOR_PTS << 8 | self.indice & 0xff | (self.indice & !0xff) << 12))?,
            io::TIOCVHANGUP => {
                if !raiz {
                    return Err(Errno::EPERM);
                }
                self.colgar();
            }
            io::TIOCCONS => return Err(if raiz { Errno::EINVAL } else { Errno::EPERM }),
            _ => return Err(Errno::ENOTTY),
        }
        Ok(0)
    }
}

fn senalar_colgado(grupo: i32) {
    if grupo > 0 {
        // Un grupo que ya no está no recibe nada.
        let _ = senales::a_grupo(grupo, Info::del_sistema(num::HUP));
        let _ = senales::a_grupo(grupo, Info::del_sistema(num::CONT));
    }
}

fn decimas_desde_ahora(decimas: u8) -> Instante {
    Instante::ahora().mas(Duracion::desde_ms(u64::from(decimas) * 100))
}

/// El archivo con que un programa usa una terminal.
pub struct ArchivoTerminal {
    pub terminal: Arc<Terminal>,
    /// Lo que dice `/proc/self/fd`.
    nombre: String,
    /// Abierta por `/dev/tty` o `/dev/console`: `stat` da el de ese aparato.
    aparato: Option<(u32, u32)>,
}

impl ArchivoTerminal {
    pub fn nuevo(terminal: Arc<Terminal>, nombre: String) -> Arc<ArchivoTerminal> {
        ArchivoTerminal::armar(terminal, nombre, None)
    }

    /// Por un aparato que no es su nodo en `/dev/pts`.
    pub fn como(terminal: Arc<Terminal>, nombre: String, aparato: (u32, u32)) -> Arc<ArchivoTerminal> {
        ArchivoTerminal::armar(terminal, nombre, Some(aparato))
    }

    fn armar(terminal: Arc<Terminal>, nombre: String, aparato: Option<(u32, u32)>) -> Arc<ArchivoTerminal> {
        terminal.abiertos.fetch_add(1, Ordering::SeqCst);
        terminal.veces_abierta.fetch_add(1, Ordering::SeqCst);
        Arc::new(ArchivoTerminal { terminal, nombre, aparato })
    }
}

impl Drop for ArchivoTerminal {
    fn drop(&mut self) {
        if self.terminal.abiertos.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.terminal.estado.tomar().exclusiva = false;
            self.terminal.cola.despertar(ev::LECTURA | ev::COLGADO);
        }
    }
}

impl Archivo for ArchivoTerminal {
    fn leer(&self, h: &Hilo, _posicion: u64, d: &mut Destino<'_>, espera: bool) -> Res<usize> {
        self.terminal.leer(h, d, espera)
    }

    fn escribir(&self, h: &Hilo, _posicion: u64, o: &mut Origen<'_>, espera: bool) -> Res<usize> {
        self.terminal.escribir(h, o, espera)
    }

    fn estado(&self, _h: &Hilo) -> Res<Estado> {
        let mut e = self.terminal.estado_de();
        if let Some((mayor, menor)) = self.aparato {
            e.aparato_propio = numero_aparato(mayor, menor);
        }
        Ok(e)
    }

    fn listo(&self, _h: &Hilo) -> u32 {
        self.terminal.listo()
    }

    fn colas(&self) -> Vec<&Cola> {
        alloc::vec![&self.terminal.cola]
    }

    fn control(&self, h: &Hilo, orden: u32, argumento: u64) -> Res {
        self.terminal.control(h, orden, argumento, false)
    }

    fn nombre(&self) -> String {
        self.nombre.clone()
    }

    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}

