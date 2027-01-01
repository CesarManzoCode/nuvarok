//! Los programas de Linux con ventana: la personalidad les es el compositor de
//! Wayland y convierte sus superficies en ventanas del escritorio. Un
//! servidor por `Mundo` (cada uno tiene su `$XDG_RUNTIME_DIR`), con su propia
//! conexión con el escritorio. Declaración:
//! `docs/declaraciones/linux-pantalla.md`.

mod asiento;
mod cable;
mod datos;
mod servidor;
mod superficie;
mod tubos;
mod ventanas;
mod x11;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use biblioteca as nv;
use entorno::configuracion::Configuracion;
use entorno::ventanas::{Escritorio, Monitor};
use nv::Canal;
use nv::eprintln;
use nv::sinc::Mutex;

use crate::contexto::contexto;
use crate::errno::{Errno, Res};
use crate::hilo::Timbre;
use crate::mundo::Mundo;

/// El nombre del socket dentro de `$XDG_RUNTIME_DIR`.
const NOMBRE: &str = "wayland-0";

/// Lo que un proceso tiene en la pantalla.
#[derive(Clone, Copy, Default)]
pub struct Vista {
    pub superficies: usize,
    pub pedidas: usize,
    pub abiertas: usize,
}

/// Por servidor (el número de su hilo) y proceso.
static VISTAS: Mutex<Vec<(usize, i32, Vista)>> = Mutex::new(Vec::new());

/// Lo que `pid` tiene en la pantalla; `None` = no está conectado.
pub fn vista(pid: i32) -> Option<Vista> {
    let mut suma = None;
    for (_, _, v) in VISTAS.tomar().iter().filter(|x| x.1 == pid) {
        let s: &mut Vista = suma.get_or_insert_default();
        s.superficies += v.superficies;
        s.pedidas += v.pedidas;
        s.abiertas += v.abiertas;
    }
    suma
}

/// Un servidor en marcha.
struct EnMarcha {
    mundo: String,
    vivo: Arc<AtomicBool>,
    /// El número de `DISPLAY`, si escucha para X11.
    pantalla: Option<u32>,
    /// Por donde se le pasan los sockets de X11.
    llegada: Arc<Mutex<Option<x11::Escuchas>>>,
    timbre: Arc<Timbre>,
}

static SERVIDORES: Mutex<Vec<EnMarcha>> = Mutex::new(Vec::new());

/// Lo que ve el programa para usar el servidor y dibujar por software: no hay
/// aceleración.
const ENTORNO: [&str; 14] = [
    "XDG_SESSION_TYPE=wayland",
    "XDG_CURRENT_DESKTOP=Nuvarok",
    "GDK_BACKEND=wayland,x11",
    "QT_QPA_PLATFORM=wayland;xcb",
    "SDL_VIDEODRIVER=wayland",
    "SDL_VIDEO_DRIVER=wayland",
    "MOZ_ENABLE_WAYLAND=1",
    "ELECTRON_OZONE_PLATFORM_HINT=auto",
    "CLUTTER_BACKEND=wayland",
    "LIBGL_ALWAYS_SOFTWARE=1",
    "GALLIUM_DRIVER=llvmpipe",
    "GSK_RENDERER=cairo",
    "QT_QUICK_BACKEND=software",
    // Chromium no tiene variable propia: la leen sus lanzadores.
    "CHROMIUM_FLAGS=--ozone-platform-hint=auto",
];

fn fallo(que: &str, texto: impl core::fmt::Display) -> Errno {
    eprintln!("linux: wayland: {}: {}", que, texto);
    Errno::EIO
}

/// Arranca el servidor de `mundo` si no está y devuelve las variables de
/// entorno (`NOMBRE=valor`) que van a sus programas. `escritorio` es la
/// conexión de quien lanza: de ella sale la del servidor.
pub fn preparar(mundo: &Mundo, escritorio: Canal) -> Res<Vec<String>> {
    // Con el candado puesto: dos arranques a la vez no hacen dos servidores.
    let mut servidores = SERVIDORES.tomar();
    servidores.retain(|s| s.vivo.load(Ordering::SeqCst));
    let i = match servidores.iter().position(|s| s.mundo == mundo.nombre) {
        Some(i) => i,
        None => {
            let nuevo = arrancar(mundo, escritorio)?;
            servidores.push(nuevo);
            servidores.len() - 1
        }
    };
    let mut v: Vec<String> = ENTORNO.iter().map(|x| String::from(*x)).collect();
    v.push(format!("WAYLAND_DISPLAY={}", NOMBRE));
    // Se mira cada vez: Xwayland se puede instalar con la sesión abierta.
    let servidor = &mut servidores[i];
    if servidor.pantalla.is_none()
        && x11::disponible(mundo)
        && let Some(escuchas) = x11::abrir(mundo)
    {
        servidor.pantalla = Some(escuchas.numero);
        *servidor.llegada.tomar() = Some(escuchas);
        servidor.timbre.tocar();
    }
    if let Some(n) = servidor.pantalla {
        v.push(format!("DISPLAY=:{}", n));
        v.push(format!("XMODIFIERS=@im={}", x11::METODO_DE_ENTRADA));
    }
    Ok(v)
}

fn arrancar(mundo: &Mundo, escritorio: Canal) -> Res<EnMarcha> {
    let propia = Escritorio::nuevo(escritorio)
        .0
        .conectar_canal()
        .map_err(|f| fallo("no se pudo abrir la conexión con el escritorio", f))?;
    let propia = Escritorio::nuevo(propia);
    match propia.0.conectar_canal() {
        Ok(c) => crate::avisos::escritorio(&mundo.nombre, c),
        Err(f) => eprintln!("linux: avisos: sin escritorio: {}", f),
    }
    let monitor: Monitor = propia.pantalla().map_err(|f| fallo("el escritorio no dijo cómo es la pantalla", f))?;
    let configuracion = contexto().sesion.tomar().configuracion.0.conectar_canal();
    let configuracion = match configuracion {
        Ok(c) => Some(Configuracion::nueva(c)),
        Err(f) => {
            eprintln!("linux: wayland: sin configuración, el teclado es el de fábrica: {}", f);
            None
        }
    };
    let ruta = format!("/run/user/{}/{}", contexto().persona.uid, NOMBRE);
    let escucha = crate::red::escuchar_interno(mundo, ruta.as_bytes())?;
    let vivo = Arc::new(AtomicBool::new(true));
    let suyo = vivo.clone();
    let llegada = Arc::new(Mutex::new(None));
    let su_llegada = llegada.clone();
    let timbre = Arc::new(Timbre::nuevo());
    let su_timbre = timbre.clone();
    let hilo = nv::hilo::crear(
        "wayland",
        512 * 1024,
        Box::new(move || {
            let mut s = servidor::Servidor::nuevo(propia, escucha, monitor, su_timbre, su_llegada);
            s.asiento = asiento::Asiento::nuevo(configuracion);
            s.correr(suyo);
            0
        }),
    )
    .map_err(|e| fallo("no se pudo crear el hilo", e.nombre()))?;
    hilo.desprender();
    Ok(EnMarcha { mundo: mundo.nombre.clone(), vivo, pantalla: None, llegada, timbre })
}
