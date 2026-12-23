//! Las aplicaciones de Linux que se abren desde el escritorio.

use alloc::format;
use alloc::string::String;

use biblioteca as nv;
use entorno::linux::{EnMarcha, Trabajo};
use entorno::sesion::Sesion;
use entorno::terminal::{Entrada, Terminal};
use entorno::ventanas::Escritorio;
use nv::Canal;
use nv::tiempo::{Duracion, plazo_en};

/// Corre `datos` (la distribución y la orden) con la terminal por el extremo
/// `terminal`, el ancla y el escritorio.
pub fn empezar(s: &Sesion, esc: &Escritorio, datos: &[String], terminal: &Canal, tamano: (u32, u32)) -> Result<EnMarcha, String> {
    let linux = s.linux.as_ref().ok_or_else(|| String::from("la personalidad de Linux no corre"))?;
    let (distribucion, argumentos) = datos.split_first().ok_or_else(|| String::from("falta la orden de Linux"))?;
    let trabajo = Trabajo {
        distribucion: distribucion.clone(),
        argumentos: argumentos.to_vec(),
        terminal: Some(tamano),
        ..Trabajo::default()
    };
    let ancla = s.ancla.conectar().map_err(|f| format!("otra conexión con ancla: {}", f))?;
    let escritorio = esc.0.conectar_canal().map_err(|f| format!("no hay otra conexión con el escritorio: {}", f))?;
    linux
        .ejecutar(&trabajo, Some(terminal), Some(ancla.0.canal()), Some(&escritorio))
        .map_err(|f| format!("{}", f))
}

/// Una aplicación con ventana: su terminal es la que dio el escritorio, y solo
/// se ve si escribe algo. Devuelve el código con que acabó.
pub fn correr_aparte(s: &Sesion, esc: &Escritorio, datos: &[String]) -> Result<i64, String> {
    let terminal: &Terminal = s.terminal.as_ref().ok_or_else(|| String::from("no se dio la terminal"))?;
    // El primer mensaje es su tamaño.
    let tamano = match terminal.leer(plazo_en(Duracion::desde_ms(200))) {
        Ok(Entrada::Tamano(c, f)) => (c, f),
        _ => terminal.tamano(),
    };
    let en_marcha = empezar(s, esc, datos, terminal.canal(), tamano)?;
    let fin = en_marcha.esperar().map_err(|e| format!("linux se fue sin decir cómo terminó: {}", e.nombre()))?;
    Ok(i64::from(fin.como_codigo()))
}
