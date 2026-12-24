//! El sudo de Nuvarok para quien corre `sudo` o `su` desde un programa de Linux
//! (`makepkg`, una terminal, un guion): D-058, E-309.
//!
//! En Linux esos dos programas son root antes de preguntar nada, por ser setuid.
//! Aquí root solo sale de `ancla`: al ejecutarlos se pide en la terminal la
//! contraseña de la persona, `ancla` la comprueba y da la conexión de root de la
//! distribución. El programa empieza ya autorizado y no vuelve a preguntar.

use alloc::format;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use biblioteca::Error;
use biblioteca::sinc::Mutex;
use biblioteca::tiempo::{Duracion, Instante};
use entorno::ancla::{Ancla, proteccion};
use entorno::llamar::{Fallo, borrar};

use super::{Credenciales, identidad};
use crate::archivos::montajes::DISCO;
use crate::archivos::rutas::Lugar;
use crate::contexto::contexto;
use crate::errno::{Errno, Res};
use crate::espera::{Cola, esperar, ev};
use crate::hilo::Hilo;
use crate::mundo::{self, Mundo};
use crate::terminal::Terminal;

/// Lo que se conserva sin volver a preguntar, desde la última vez que se usó.
const VIGENCIA: Duracion = Duracion::desde_s(5 * 60);
const INTENTOS: usize = 3;

/// Un sudo abierto. Al soltarlo se cierra su conexión con `ancla`, que retira la
/// de archivos.
pub struct Abierto {
    _ancla: Mutex<Ancla>,
    _raiz: archivos::Cliente,
}

/// El que se abrió en una terminal, para quien lo vuelva a pedir en ella.
struct Guardado {
    terminal: Weak<Terminal>,
    sesion: i32,
    distribucion: String,
    hasta: Instante,
    root: Arc<Credenciales>,
}

static GUARDADOS: Mutex<Vec<Guardado>> = Mutex::new(Vec::new());

/// Las terminales en las que ya se está preguntando, y quien espera su turno.
static PREGUNTANDO: Mutex<Vec<u32>> = Mutex::new(Vec::new());
static TURNO: Cola = Cola::nueva();

struct Turno(u32);

impl Turno {
    fn tomar(h: &Hilo, t: &Terminal) -> Res<Turno> {
        esperar(h, &[(&TURNO, ev::TODOS)], None, || {
            let mut v = PREGUNTANDO.tomar();
            if v.contains(&t.indice()) {
                return None;
            }
            v.push(t.indice());
            Some(Ok(Turno(t.indice())))
        })
    }
}

impl Drop for Turno {
    fn drop(&mut self) {
        PREGUNTANDO.tomar().retain(|i| *i != self.0);
        TURNO.despertar(ev::TODOS);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Puerta {
    Sudo,
    Su,
}

fn puerta(l: &Lugar) -> Option<Puerta> {
    // Solo los de la raíz de la distribución, donde nada más escribe su root.
    if !l.montaje.as_ref().is_some_and(|m| m.sistema == DISCO && m.punto == b"/") {
        return None;
    }
    match &l.ruta[..] {
        b"/usr/bin/sudo" | b"/bin/sudo" => Some(Puerta::Sudo),
        b"/usr/bin/su" | b"/bin/su" => Some(Puerta::Su),
        _ => None,
    }
}

/// Las opciones de `sudo` que importan antes de correrlo: no preguntar (`-n`) y
/// olvidar lo guardado (`-k`, `-K`).
fn opciones(argumentos: &[Vec<u8>]) -> (bool, bool) {
    let (mut callado, mut olvidar) = (false, false);
    for a in argumentos.iter().skip(1).take_while(|a| a.first() == Some(&b'-') && a[..] != *b"--") {
        match &a[..] {
            b"--non-interactive" => callado = true,
            b"--reset-timestamp" | b"--remove-timestamp" => olvidar = true,
            [b'-', b'-', ..] => {}
            [_, letras @ ..] => {
                // Lo que sigue a una letra con valor es su valor.
                let fin = letras.iter().position(|l| b"CDghpRrTtUu".contains(l)).unwrap_or(letras.len());
                callado |= letras[..fin].contains(&b'n');
                olvidar |= letras[..fin].iter().any(|l| matches!(l, b'k' | b'K'));
            }
            [] => {}
        }
    }
    (callado, olvidar)
}

/// Olvida lo vencido y lo de terminales que ya no están.
pub fn recoger() {
    // Se sueltan sin el candado: cerrar le habla a `ancla` y a `archivos`.
    let mut fuera = Vec::new();
    let mut v = GUARDADOS.tomar();
    let mut i = 0;
    while i < v.len() {
        if v[i].hasta.vencido() || v[i].terminal.strong_count() == 0 {
            fuera.push(v.swap_remove(i));
        } else {
            i += 1;
        }
    }
    drop(v);
    drop(fuera);
}

fn es_de(g: &Guardado, t: &Arc<Terminal>, sesion: i32, m: &Mundo) -> bool {
    g.sesion == sesion && g.distribucion == m.nombre && core::ptr::eq(g.terminal.as_ptr(), Arc::as_ptr(t))
}

fn guardado(t: &Arc<Terminal>, sesion: i32, m: &Mundo) -> Option<Arc<Credenciales>> {
    recoger();
    let mut v = GUARDADOS.tomar();
    let g = v.iter_mut().find(|g| es_de(g, t, sesion, m))?;
    g.hasta = Instante::ahora().mas(VIGENCIA);
    Some(g.root.clone())
}

fn olvidar(t: &Arc<Terminal>, sesion: i32, m: &Mundo) {
    let mut fuera = Vec::new();
    let mut v = GUARDADOS.tomar();
    while let Some(i) = v.iter().position(|g| es_de(g, t, sesion, m)) {
        fuera.push(v.swap_remove(i));
    }
    drop(v);
    drop(fuera);
}

/// Las credenciales con las que se ejecuta `sudo` o `su`; `None` si `l` no es
/// ninguno o aquí no se puede preguntar, y entonces su setuid se ignora.
pub fn elevar(h: &Hilo, l: &Lugar, argumentos: &[Vec<u8>]) -> Res<Option<Arc<Credenciales>>> {
    let c = h.credenciales();
    let Some(cual) = puerta(l) else { return Ok(None) };
    let p = &h.proceso;
    // Un programa seguido por otro no gana privilegios: ese otro los tendría.
    if c.raiz.is_some()
        || c.espacio.is_some()
        || p.no_privilegios_nuevos.load(Ordering::SeqCst)
        || h.depuracion.tomar().trazador.is_some()
    {
        return Ok(None);
    }
    let Some(t) = p.terminal.tomar().clone() else { return Ok(None) };
    if !t.controla(p) {
        return Ok(None);
    }
    let (callado, borrar_lo_guardado) = if cual == Puerta::Sudo { opciones(argumentos) } else { (false, false) };
    let sesion = p.sesion.load(Ordering::SeqCst);
    let root = match guardado(&t, sesion, &p.mundo) {
        Some(r) => r,
        None if callado => return Ok(None),
        None => {
            let _turno = Turno::tomar(h, &t)?;
            // Otro de la misma tubería pudo abrirlo mientras tanto.
            match guardado(&t, sesion, &p.mundo) {
                Some(r) => r,
                None => abrir(h, &t, sesion)?,
            }
        }
    };
    if borrar_lo_guardado {
        olvidar(&t, sesion, &p.mundo);
    }
    if cual == Puerta::Su {
        // La cuenta root no tiene contraseña: ya se dio la de la persona, así que
        // corre como si root lo llamara.
        return Ok(Some(root));
    }
    // `sudo` necesita saber quién lo llama: sigue siendo la persona, y lleva con qué
    // volverse root.
    let mut nuevas = (*c).clone();
    nuevas.raiz = root.raiz.clone();
    nuevas.sudo = root.sudo.clone();
    Ok(Some(Arc::new(nuevas)))
}

/// Pregunta la contraseña y abre el sudo de la distribución de `h`.
fn abrir(h: &Hilo, t: &Arc<Terminal>, sesion: i32) -> Res<Arc<Credenciales>> {
    let mundo = &h.proceso.mundo;
    let falla = |que: &str, f: Fallo| {
        t.decir(&format!("sudo: {}: {}\n", que, f));
        Errno::EACCES
    };
    let ancla = contexto().sesion.tomar().ancla.conectar().map_err(|f| falla("no hay conexión con ancla", f))?;
    let estado = ancla.estado().map_err(|f| falla("ancla no contesta", f))?;
    // Con el super sudo levantado ya es root de toda la máquina.
    if estado.abiertas() & proteccion::SISTEMA != 0 {
        let canal = ancla.archivos().map_err(|f| falla("sin la conexión del dueño", f))?;
        return con_raiz(ancla, archivos::Cliente::nuevo(canal));
    }
    let pregunta =
        if estado.dueno { String::from("clave del super sudo: ") } else { format!("contraseña de {}: ", estado.persona) };
    let mut quedan = INTENTOS;
    loop {
        let mut clave = t.pedir_clave(h, &pregunta)?;
        let hecho = ancla.sudo(&clave);
        borrar(&mut clave);
        let Err(f) = hecho else { break };
        t.decir(&format!("sudo: {}\n", f));
        quedan -= 1;
        // Otro fallo que no sea la clave no cambia por repetirla.
        if quedan == 0 || f.error != Error::SinDerechos {
            return Err(Errno::EACCES);
        }
    }
    let canal = ancla.distribucion(&mundo.nombre).map_err(|f| falla("no se pudo ser root de la distribución", f))?;
    let raiz = archivos::Cliente::nuevo(canal);
    {
        let _turno = mundo.turno_de_estreno();
        for hecho in [mundo::escribir_cuentas(mundo, &raiz), mundo::permitir_sudo(mundo, &raiz)] {
            if let Err(texto) = hecho {
                t.decir(&format!("sudo: {}\n", texto));
            }
        }
    }
    let root = con_raiz(ancla, raiz)?;
    GUARDADOS.tomar().push(Guardado {
        terminal: Arc::downgrade(t),
        sesion,
        distribucion: mundo.nombre.clone(),
        hasta: Instante::ahora().mas(VIGENCIA),
        root: root.clone(),
    });
    Ok(root)
}

fn con_raiz(ancla: Ancla, raiz: archivos::Cliente) -> Res<Arc<Credenciales>> {
    let mut root = (*identidad::de_raiz(&raiz)?).clone();
    root.sudo = Some(Arc::new(Abierto { _ancla: Mutex::new(ancla), _raiz: raiz }));
    Ok(Arc::new(root))
}
