//! Terminales entre programas de Linux: `/dev/ptmx` y `/dev/pts`. Las
//! terminales de Nuvarok también tienen su número aquí, para `ttyname`.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::any::Any;
use core::sync::atomic::{AtomicBool, Ordering};

use biblioteca::sinc::Mutex;
use comun::archivos::TipoNodo;

use super::abi::orden as io;
use super::linea::{ArchivoTerminal, GRUPO_TTY, Lado, Terminal};
use crate::archivo::{Abierto, Archivo, CambioEstado, Entrada, Estado, Nodo, modo, numero_aparato, o};
use crate::archivos::virtuales::{self, Aparato};
use crate::errno::{Errno, Res};
use crate::espera::{Cola, esperar, ev};
use crate::hilo::Hilo;
use crate::sistema::limite;
use crate::usuario::{self, Destino, Origen};

/// Terminales a la vez (`kernel.pty.max`).
const MAXIMO: u32 = 4096;
const CAP_CHOWN: u32 = 0;
const CAP_DAC_OVERRIDE: u32 = 1;
const CAP_FOWNER: u32 = 3;

#[derive(Clone)]
struct Par {
    terminal: Arc<Terminal>,
    /// Hasta `unlockpt` no se puede abrir.
    bloqueada: Arc<AtomicBool>,
}

static PARES: Mutex<BTreeMap<u32, Par>> = Mutex::new(BTreeMap::new());

fn alojar_par(crear: impl FnOnce(u32) -> Arc<Terminal>, bloqueada: bool) -> Res<Par> {
    let mut pares = PARES.tomar();
    let indice = (0..MAXIMO).find(|i| !pares.contains_key(i)).ok_or(Errno::ENOSPC)?;
    let par = Par { terminal: crear(indice), bloqueada: Arc::new(AtomicBool::new(bloqueada)) };
    pares.insert(indice, par.clone());
    Ok(par)
}

/// Da un número a una terminal de Nuvarok.
pub(super) fn alojar(crear: impl FnOnce(u32) -> Arc<Terminal>) -> Res<Arc<Terminal>> {
    alojar_par(crear, false).map(|p| p.terminal)
}

pub(super) fn desalojar(t: &Arc<Terminal>) {
    let ido = {
        let mut pares = PARES.tomar();
        match pares.get(&t.indice()) {
            Some(p) if Arc::ptr_eq(&p.terminal, t) => pares.remove(&t.indice()),
            _ => None,
        }
    };
    drop(ido);
}

fn par(indice: u32) -> Option<Par> {
    PARES.tomar().get(&indice).cloned()
}

/// El lado de un par no necesita que lo empujen: el maestro espera en la cola.
struct Maestrado;

impl Lado for Maestrado {
    fn hay_salida(&self, _t: &Terminal) {}
}

fn estado_de_aparato(nodo: u64, permisos: u32, mayor: u32, menor: u32) -> Estado {
    Estado {
        aparato: numero_aparato(0, 24),
        nodo,
        modo: modo::CARACTERES | permisos,
        enlaces: 1,
        aparato_propio: numero_aparato(mayor, menor),
        tamano_bloque: 1024,
        ..Estado::default()
    }
}

/// Abre `/dev/ptmx`: un par nuevo, del que se queda el maestro.
fn abrir_ptmx(h: &Hilo) -> Res<Arc<dyn Archivo>> {
    let dueno = h.credenciales().fsuid;
    let p = alojar_par(|indice| Terminal::nueva(Box::new(Maestrado), indice, dueno, 0, 0), true)?;
    Ok(Arc::new(Maestro { par: p }))
}

/// Permiso para abrir el lado del programa.
fn comprobar_permiso(h: &Hilo, t: &Terminal, banderas: u32) -> Res<()> {
    let c = h.credenciales();
    if banderas & o::RUTA != 0 || c.puede(CAP_DAC_OVERRIDE) {
        return Ok(());
    }
    let (dueno, grupo, permisos) = t.permisos();
    let desde = if c.fsuid == dueno {
        6
    } else if c.es_del_grupo(grupo) {
        3
    } else {
        0
    };
    let pide = match banderas & o::MODO {
        o::SOLO_LEER => 4,
        o::SOLO_ESCRIBIR => 2,
        _ => 6,
    };
    if permisos >> desde & pide == pide { Ok(()) } else { Err(Errno::EACCES) }
}

fn abrir_lado(h: &Hilo, p: &Par, banderas: u32) -> Res<Arc<dyn Archivo>> {
    if p.bloqueada.load(Ordering::SeqCst) || p.terminal.colgada() {
        return Err(Errno::EIO);
    }
    comprobar_permiso(h, &p.terminal, banderas)?;
    if p.terminal.exclusiva() && h.credenciales().raiz.is_none() {
        return Err(Errno::EBUSY);
    }
    let archivo = ArchivoTerminal::nuevo(p.terminal.clone(), format!("/dev/pts/{}", p.terminal.indice()));
    p.terminal.al_abrir(h, banderas);
    Ok(archivo)
}

// ---- El maestro ----------------------------------------------------------

struct Maestro {
    par: Par,
}

impl Drop for Maestro {
    fn drop(&mut self) {
        self.par.terminal.colgar();
        desalojar(&self.par.terminal);
    }
}

impl Maestro {
    fn abrir_pareja(&self, h: &Hilo, banderas: u32) -> Res {
        let t = &self.par.terminal;
        let archivo = ArchivoTerminal::nuevo(t.clone(), format!("/dev/pts/{}", t.indice()));
        t.al_abrir(h, banderas);
        let abierto = Abierto::nuevo(archivo, banderas & (o::MODO | o::SIN_ESPERAR), None);
        let maximo = h.proceso.limites.tomar().0[limite::DESCRIPTORES].0;
        let fd = h.descriptores().poner(abierto, banderas & o::CERRAR_AL_EJECUTAR != 0, 0, maximo)?;
        Ok(i64::from(fd))
    }
}

impl Archivo for Maestro {
    fn leer(&self, h: &Hilo, _posicion: u64, d: &mut Destino<'_>, espera: bool) -> Res<usize> {
        if d.restante() == 0 {
            return Ok(0);
        }
        let t = &self.par.terminal;
        let colas = [(&t.cola, ev::LECTURA | ev::COLGADO | ev::URGENTE | ev::ERROR)];
        esperar(h, &colas, None, || {
            let (_, salida, paquete, novedades) = t.vista_maestro();
            if paquete && novedades != 0 {
                return Some(d.poner(&[t.tomar_novedades()]));
            }
            if salida > 0 {
                let marca = if paquete { d.poner(&[0]) } else { Ok(0) };
                return Some(marca.and_then(|n| d.poner(&t.tomar_salida(d.restante())).map(|m| n + m)));
            }
            if t.sin_nadie() {
                Some(Err(Errno::EIO))
            } else if espera {
                None
            } else {
                Some(Err(Errno::EAGAIN))
            }
        })
    }

    fn escribir(&self, h: &Hilo, _posicion: u64, o: &mut Origen<'_>, espera: bool) -> Res<usize> {
        let t = &self.par.terminal;
        let colas = [(&t.cola, ev::ESCRITURA | ev::ERROR)];
        let mut trozo = [0u8; 4096];
        let (mut total, mut hay, mut puesto) = (0, 0, 0);
        while puesto < hay || o.restante() > 0 {
            let sitio = esperar(h, &colas, None, || {
                if t.vista_maestro().0 {
                    Some(Ok(()))
                } else if espera {
                    None
                } else {
                    Some(Err(Errno::EAGAIN))
                }
            });
            let paso = sitio.and_then(|()| {
                if puesto == hay {
                    (hay, puesto) = (o.sacar(&mut trozo)?, 0);
                }
                Ok(())
            });
            match paso {
                Ok(()) => {
                    let n = t.recibir(&trozo[puesto..hay]);
                    puesto += n;
                    total += n;
                }
                Err(_) if total > 0 => break,
                Err(x) => return Err(x),
            }
        }
        Ok(total)
    }

    fn estado(&self, _h: &Hilo) -> Res<Estado> {
        Ok(estado_de_aparato(2, 0o666, 5, 2))
    }

    fn listo(&self, _h: &Hilo) -> u32 {
        let t = &self.par.terminal;
        let (cabe, salida, paquete, novedades) = t.vista_maestro();
        let mut v = 0;
        if salida > 0 {
            v |= ev::LECTURA;
        }
        if paquete && novedades != 0 {
            v |= ev::LECTURA | ev::URGENTE;
        }
        if cabe {
            v |= ev::ESCRITURA;
        }
        if t.sin_nadie() {
            v |= ev::COLGADO;
        }
        v
    }

    fn colas(&self) -> Vec<&Cola> {
        alloc::vec![&self.par.terminal.cola]
    }

    fn control(&self, h: &Hilo, orden: u32, arg: u64) -> Res {
        let t = &self.par.terminal;
        match orden {
            io::TIOCGPTN => usuario::escribir(arg, &t.indice())?,
            io::TIOCSPTLCK => self.par.bloqueada.store(usuario::leer::<i32>(arg)? != 0, Ordering::SeqCst),
            io::TIOCGPTLCK => usuario::escribir(arg, &i32::from(self.par.bloqueada.load(Ordering::SeqCst)))?,
            io::TIOCPKT => t.fijar_paquete(usuario::leer::<i32>(arg)? != 0),
            io::TIOCGPKT => usuario::escribir(arg, &i32::from(t.vista_maestro().2))?,
            // La señal va en el argumento mismo.
            io::TIOCSIG => return t.senalar_frente(arg as i32),
            io::TIOCGPTPEER => return self.abrir_pareja(h, arg as u32),
            io::FIONREAD => usuario::escribir(arg, &(t.vista_maestro().1.min(i32::MAX as usize) as i32))?,
            io::TIOCSCTTY | io::TIOCNOTTY => return Err(Errno::ENOTTY),
            _ => return t.control(h, orden, arg, true),
        }
        Ok(0)
    }

    fn nombre(&self) -> String {
        String::from("/dev/ptmx")
    }

    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}

// ---- /dev/pts ------------------------------------------------------------

/// El nodo `/dev/pts/N`.
struct NodoPar(Par);

impl Nodo for NodoPar {
    fn estado(&self, _h: &Hilo) -> Res<Estado> {
        Ok(self.0.terminal.estado_nodo())
    }

    fn abrir(self: Arc<Self>, h: &Hilo, banderas: u32) -> Res<Arc<dyn Archivo>> {
        abrir_lado(h, &self.0, banderas)
    }

    fn cambiar(&self, h: &Hilo, cambio: &CambioEstado) -> Res<()> {
        let t = &self.0.terminal;
        let c = h.credenciales();
        let (dueno, grupo, permisos) = t.permisos();
        let nuevo_dueno = cambio.dueno.unwrap_or(dueno);
        let nuevo_grupo = cambio.grupo.unwrap_or(grupo);
        let propio = c.fsuid == dueno;
        if cambio.permisos.is_some() && !propio && !c.puede(CAP_FOWNER) {
            return Err(Errno::EPERM);
        }
        let regala = nuevo_dueno != dueno || nuevo_grupo != grupo && !(propio && c.es_del_grupo(nuevo_grupo));
        if regala && !c.puede(CAP_CHOWN) {
            return Err(Errno::EPERM);
        }
        t.fijar_permisos(nuevo_dueno, nuevo_grupo, cambio.permisos.unwrap_or(permisos));
        Ok(())
    }

    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}

/// `/dev/pts/ptmx`.
struct NodoPtmx;

impl Nodo for NodoPtmx {
    fn estado(&self, _h: &Hilo) -> Res<Estado> {
        Ok(estado_de_aparato(2, 0o666, 5, 2))
    }

    fn abrir(self: Arc<Self>, h: &Hilo, _banderas: u32) -> Res<Arc<dyn Archivo>> {
        abrir_ptmx(h)
    }

    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}

fn estado_carpeta() -> Estado {
    Estado {
        aparato: numero_aparato(0, 24),
        nodo: 1,
        modo: modo::DIRECTORIO | 0o755,
        enlaces: 2,
        grupo: GRUPO_TTY,
        tamano_bloque: 1024,
        ..Estado::default()
    }
}

/// `/dev/pts`: los nombres son los pares que haya en cada momento.
struct Carpeta;

impl Nodo for Carpeta {
    fn estado(&self, _h: &Hilo) -> Res<Estado> {
        Ok(estado_carpeta())
    }

    fn abrir(self: Arc<Self>, _h: &Hilo, banderas: u32) -> Res<Arc<dyn Archivo>> {
        if banderas & o::MODO != o::SOLO_LEER {
            return Err(Errno::EISDIR);
        }
        Ok(Arc::new(CarpetaAbierta))
    }

    fn buscar(&self, _h: &Hilo, nombre: &[u8]) -> Res<Arc<dyn Nodo>> {
        if nombre == b"ptmx" {
            return Ok(Arc::new(NodoPtmx));
        }
        let texto = core::str::from_utf8(nombre).map_err(|_| Errno::ENOENT)?;
        // Sin ceros delante ni signos: cada nodo tiene un solo nombre.
        let indice = texto.parse::<u32>().ok().filter(|n| format!("{}", n) == texto).ok_or(Errno::ENOENT)?;
        let p = par(indice).ok_or(Errno::ENOENT)?;
        Ok(Arc::new(NodoPar(p)))
    }

    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}

struct CarpetaAbierta;

impl Archivo for CarpetaAbierta {
    fn leer(&self, _h: &Hilo, _posicion: u64, _d: &mut Destino<'_>, _espera: bool) -> Res<usize> {
        Err(Errno::EISDIR)
    }

    fn estado(&self, _h: &Hilo) -> Res<Estado> {
        Ok(estado_carpeta())
    }

    fn entradas(&self, _h: &Hilo, posicion: u64, f: &mut dyn FnMut(Entrada, u64) -> bool) -> Res<()> {
        let entrada = |nodo, tipo, nombre: &[u8]| Entrada { nodo, tipo, nombre: Vec::from(nombre) };
        let mut todas = alloc::vec![
            entrada(1, TipoNodo::Directorio, b"."),
            entrada(1, TipoNodo::Directorio, b".."),
            entrada(2, TipoNodo::AparatoCaracteres, b"ptmx"),
        ];
        let numeros: Vec<u32> = PARES.tomar().keys().copied().collect();
        todas.extend(numeros.iter().map(|n| entrada(u64::from(*n) + 3, TipoNodo::AparatoCaracteres, format!("{}", n).as_bytes())));
        for (i, e) in todas.into_iter().enumerate().skip(usize::try_from(posicion).unwrap_or(usize::MAX)) {
            if !f(e, i as u64 + 1) {
                break;
            }
        }
        Ok(())
    }

    fn nombre(&self) -> String {
        String::from("/dev/pts")
    }

    fn como_cualquiera(&self) -> &dyn Any {
        self
    }
}

/// La terminal de control de quien llama.
fn la_de(h: &Hilo, nombre: &str, aparato: (u32, u32)) -> Res<Arc<dyn Archivo>> {
    let t = h.proceso.terminal.tomar().clone().ok_or(Errno::ENXIO)?;
    if !t.controla(&h.proceso) {
        return Err(Errno::ENXIO);
    }
    Ok(ArchivoTerminal::como(t, String::from(nombre), aparato))
}

/// Registra `/dev/tty`, `/dev/ptmx` y `/dev/console`. Al arrancar.
pub fn arrancar() {
    let aparato = |ruta: &str, permisos, grupo, mayor, menor, abrir: virtuales::AbrirAparato| Aparato {
        ruta: String::from(ruta),
        modo: modo::CARACTERES | permisos,
        grupo,
        mayor,
        menor,
        abrir,
    };
    virtuales::registrar(aparato("tty", 0o666, GRUPO_TTY, 5, 0, Box::new(|h: &Hilo, _| la_de(h, "/dev/tty", (5, 0)))));
    virtuales::registrar(aparato("console", 0o600, 0, 5, 1, Box::new(|h: &Hilo, _| la_de(h, "/dev/console", (5, 1)))));
    virtuales::registrar(aparato("ptmx", 0o666, GRUPO_TTY, 5, 2, Box::new(|h: &Hilo, _| abrir_ptmx(h))));
}

/// Raíz de `/dev/pts`.
pub fn raiz() -> Arc<dyn Nodo> {
    Arc::new(Carpeta)
}
