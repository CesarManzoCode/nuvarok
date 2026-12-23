//! Una seudoterminal con control de trabajos: el proceso de la prueba tiene el
//! maestro; un hijo abre sesión, hace suya la otra punta y maneja sus trabajos
//! como un intérprete.

use core::sync::atomic::{AtomicU32, Ordering};

use crate::hijos::{self, CONTINUADOS, DETENIDOS};
use crate::senal::{self, Contexto, Info};
use crate::sis::{self, Espera, R, Ruta, n};
use crate::{decir, exigir, ruta};

const TIOCSCTTY: u64 = 0x540e;
const TIOCGPGRP: u64 = 0x540f;
const TIOCSPGRP: u64 = 0x5410;
const TIOCGWINSZ: u64 = 0x5413;
const TIOCSWINSZ: u64 = 0x5414;
const TIOCGSID: u64 = 0x5429;
const TIOCSPTLCK: u64 = 0x4004_5431;
const TIOCGPTN: u64 = 0x8004_5430;
const TCGETS: u64 = 0x5401;

static CAMBIOS_DE_TAMANO: AtomicU32 = AtomicU32::new(0);

extern "C" fn cambio(_s: i32, _i: *const Info, _c: *mut Contexto) {
    CAMBIOS_DE_TAMANO.fetch_add(1, Ordering::SeqCst);
}

fn ioctl(fd: u64, orden: u64, dato: u64) -> sis::S {
    sis::ll3(n::IOCTL, fd, orden, dato)
}

fn entero(fd: u64, orden: u64, que: &str) -> R<u64> {
    let mut v = 0i32;
    ioctl(fd, orden, &mut v as *mut i32 as u64).en(que)?;
    Ok(v as u64)
}

fn al_frente(tty: u64, grupo: u64) -> R {
    let g = grupo as i32;
    ioctl(tty, TIOCSPGRP, &g as *const i32 as u64).en("tcsetpgrp").map(drop)
}

fn avisar(tubo: u64, que: &[u8]) -> R {
    sis::escribir(tubo, que).en("avisar").map(drop)
}

/// El trabajo en primer plano: lee un renglón y se queda ahí.
fn trabajo(tty: u64, aviso: u64, permiso: u64) -> R {
    let mut b = [0u8; 32];
    sis::leer_con_plazo(permiso, &mut b, "quedar en primer plano")?;
    let k = sis::leer_con_plazo(tty, &mut b, "el renglón que se escribe en el maestro")?;
    exigir!(&b[..k] == b"hola\n", "en la terminal se esperaba el renglón «hola» y llegó «{}»", sis::texto(&b[..k]));
    avisar(aviso, b"LEIDO;")?;
    for _ in 0..1000 {
        sis::dormir(10);
    }
    Err(sis::Mal)
}

/// Lo que hace el intérprete de mentira, líder de la sesión.
fn lider(ruta: &Ruta, aviso: u64) -> R {
    let yo = sis::ll0(n::SETSID).en("setsid")?;
    let tty = sis::abrir(ruta, sis::LEER_ESCRIBIR, 0).en("abrir el esclavo")?;
    // Al abrirlo sin terminal de control ya es la suya; pedirlo otra vez no falla.
    ioctl(tty, TIOCSCTTY, 0).en("TIOCSCTTY")?;
    let s = entero(tty, TIOCGSID, "TIOCGSID")?;
    let f = entero(tty, TIOCGPGRP, "tcgetpgrp")?;
    exigir!(s == yo && f == yo, "tras abrirlo: sesión {} y frente {}; se esperaba {}", s, f, yo);
    let mut modos = [0u8; 64];
    ioctl(tty, TCGETS, modos.as_mut_ptr() as u64).en("tcgetattr")?;
    senal::ignorar(senal::TTOU)?;

    let (permiso, dar) = sis::tubo(0)?;
    let t = hijos::bifurcar(|| {
        sis::ll2(n::SETPGID, 0, 0).en("setpgid del trabajo")?;
        trabajo(tty, aviso, permiso)
    })?;
    // Los dos lo hacen: no importa quién llegue antes.
    let _ = sis::ll2(n::SETPGID, t, t);
    al_frente(tty, t)?;
    avisar(dar, b"x")?;
    avisar(aviso, b"LISTO;")?;

    hijos::esperar_que(t, DETENIDOS, hijos::detenido(senal::TSTP), "ctrl+Z en la terminal")?;
    al_frente(tty, yo)?;
    sis::ll2(n::KILL, -(t as i64) as u64, senal::CONT as u64).en("SIGCONT al trabajo")?;
    hijos::esperar_que(t, CONTINUADOS, hijos::CONTINUADO, "SIGCONT")?;
    al_frente(tty, t)?;
    avisar(aviso, b"SIGUE;")?;
    hijos::esperar_que(t, 0, hijos::matado(senal::INT), "ctrl+C en la terminal")?;
    al_frente(tty, yo)?;

    let fondo = hijos::bifurcar(|| {
        sis::ll2(n::SETPGID, 0, 0).en("setpgid del trabajo de fondo")?;
        let mut b = [0u8; 8];
        let r = sis::leer(tty, &mut b);
        decir!("un trabajo de fondo leyó la terminal sin detenerse: {}", r.is_ok());
        Err(sis::Mal)
    })?;
    hijos::esperar_que(fondo, DETENIDOS, hijos::detenido(senal::TTIN), "leer desde el fondo")?;
    sis::ll2(n::KILL, fondo, senal::KILL as u64).en("matar al de fondo")?;
    hijos::esperar_que(fondo, 0, hijos::matado(senal::KILL), "el de fondo")?;

    senal::atender(senal::WINCH, cambio, senal::REINICIAR)?;
    avisar(aviso, b"TAMANO;")?;
    let fin = sis::ahora_ms() + 5000;
    while CAMBIOS_DE_TAMANO.load(Ordering::SeqCst) == 0 {
        exigir!(sis::ahora_ms() < fin, "cambiar el tamaño en el maestro: no llegó SIGWINCH en 5 s");
        sis::dormir(5);
    }
    let mut t = [0u16; 4];
    ioctl(tty, TIOCGWINSZ, t.as_mut_ptr() as u64).en("TIOCGWINSZ")?;
    exigir!(t[0] == 40 && t[1] == 100, "tamaño: se esperaba 40×100 y es {}×{}", t[0], t[1]);
    avisar(aviso, b"FIN;")
}

pub fn pty() -> R {
    decir!("paso: abrir /dev/ptmx");
    let maestro = sis::abrir(&ruta!("/dev/ptmx"), sis::LEER_ESCRIBIR | sis::SIN_CONTROL, 0).en("abrir /dev/ptmx")?;
    let abierto = 0i32;
    ioctl(maestro, TIOCSPTLCK, &abierto as *const i32 as u64).en("TIOCSPTLCK")?;
    let numero = entero(maestro, TIOCGPTN, "TIOCGPTN")?;
    let esclavo = ruta!("/dev/pts/{}", numero);
    let (lee, escribe) = sis::tubo(0)?;
    let hijo = hijos::bifurcar(|| lider(&esclavo, escribe))?;

    decir!("paso: entrada y eco");
    sis::esperar_texto(lee, b"LISTO;", "el trabajo en primer plano")?;
    sis::escribir(maestro, b"hola\r").en("escribir en el maestro")?;
    sis::esperar_texto(maestro, b"hola\r\n", "el eco de lo escrito")?;
    sis::esperar_texto(lee, b"LEIDO;", "que el trabajo lea el renglón")?;
    decir!("paso: ctrl+Z, fg y ctrl+C");
    sis::escribir(maestro, b"\x1a").en("escribir ctrl+Z")?;
    sis::esperar_texto(lee, b"SIGUE;", "detener y seguir el trabajo")?;
    sis::escribir(maestro, b"\x03").en("escribir ctrl+C")?;
    decir!("paso: fondo y tamaño");
    sis::esperar_texto(lee, b"TAMANO;", "el trabajo de fondo")?;
    let tamano: [u16; 4] = [40, 100, 0, 0];
    ioctl(maestro, TIOCSWINSZ, tamano.as_ptr() as u64).en("TIOCSWINSZ")?;
    sis::esperar_texto(lee, b"FIN;", "el cambio de tamaño")?;
    hijos::esperar_que(hijo, 0, hijos::SALIO_BIEN, "el líder de la sesión")?;
    sis::cerrar(maestro, "cerrar el maestro")
}
