//! Las claves `ancla.*` y las de intentos de `cuentas`. Las lee un hilo aparte:
//! `configuracion` le pregunta al ancla mientras atiende, y si el hilo que
//! atiende esperara a `configuracion` los dos se quedarían esperándose.

use alloc::format;
use alloc::string::String;

use biblioteca::interfaz::PLAZO_INFINITO;
use biblioteca::{Canal, Error, eprintln, hilo};
use entorno::ancla::proteccion;
use entorno::codec::{Escritor, Lector};
use entorno::configuracion::Configuracion;

/// Lo vigente. Sin configuración, todo puesto y los valores de fábrica.
#[derive(Clone, Copy)]
pub struct Ajustes {
    pub puestas: u32,
    pub intentos: u32,
    pub espera_s: u64,
}

impl Default for Ajustes {
    fn default() -> Ajustes {
        Ajustes { puestas: proteccion::TODAS, intentos: 5, espera_s: 10 }
    }
}

impl Ajustes {
    pub fn de_mensaje(datos: &[u8]) -> Result<Ajustes, Error> {
        let mut l = Lector(datos);
        Ok(Ajustes { puestas: l.u32()?, intentos: l.u32()?, espera_s: u64::from(l.u32()?) })
    }
}

fn numero(c: &Configuracion, clave: &str, de_fabrica: u64) -> u64 {
    match c.entero(clave) {
        Ok(v) if v >= 0 => v as u64,
        Ok(v) => {
            eprintln!("ancla: «{}» vale {}; se usa {}", clave, v, de_fabrica);
            de_fabrica
        }
        Err(e) => {
            eprintln!("ancla: no se pudo leer «{}», se usa {}: {}", clave, de_fabrica, e);
            de_fabrica
        }
    }
}

fn leer(c: &Configuracion) -> Ajustes {
    let mut a = Ajustes::default();
    for (bit, nombre) in proteccion::NOMBRES {
        let clave: String = format!("ancla.{}", nombre);
        match c.si(&clave) {
            Ok(true) => {}
            Ok(false) => a.puestas &= !bit,
            Err(e) => eprintln!("ancla: no se pudo leer «{}», queda puesta: {}", clave, e),
        }
    }
    a.intentos = numero(c, "cuentas.intentos", u64::from(a.intentos)).clamp(1, u64::from(u32::MAX)) as u32;
    a.espera_s = numero(c, "cuentas.espera_segundos", a.espera_s).min(u64::from(u32::MAX));
    a
}

fn seguir(c: Configuracion, hacia: Canal) {
    let cambios = match c.suscribir() {
        Ok(x) => x,
        Err(e) => return eprintln!("ancla: no se pueden seguir los cambios de la configuración: {}", e),
    };
    loop {
        let a = leer(&c);
        let mut e = Escritor::default();
        e.u32(a.puestas).u32(a.intentos).u32(a.espera_s as u32);
        // Falla cuando el ancla dejó de escuchar (llegó otra configuración).
        if hacia.escribir_esperando(&e.0, PLAZO_INFINITO).is_err() {
            return;
        }
        loop {
            match cambios.esperar(PLAZO_INFINITO) {
                Ok(claves) if claves.iter().any(|k| k.starts_with("ancla.") || k.starts_with("cuentas.")) => break,
                Ok(_) => {}
                Err(Error::Interrumpido) => {}
                Err(e) => return eprintln!("ancla: se perdió la configuración: {} ({:?})", e.nombre(), e),
            }
        }
    }
}

/// Sigue la configuración de `canal`; por el canal devuelto llega cada lectura,
/// y se cierra si la configuración se pierde.
pub fn lanzar(canal: Canal) -> Result<Canal, Error> {
    let (nuestro, suyo) = Canal::crear()?;
    let c = Configuracion::nueva(canal);
    hilo::lanzar("ancla-configuracion", move || {
        seguir(c, suyo);
        0
    })?
    .desprender();
    Ok(nuestro)
}
