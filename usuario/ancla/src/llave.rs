//! El super sudo guardado: su derivación lenta (la de `usuarios::contrasenas`)
//! en `/sistema/ancla/super-sudo`, que solo lee el dueño. La clave nunca se
//! escribe ni se copia.

use alloc::format;
use alloc::string::String;

use archivos::{Cliente, ErrorServicio};
use biblioteca::Error;
use comun::archivos::{Cambios, ErrorArchivos, Nodo, Permisos, Tiempo};
use entorno::ancla::RUTA;
use entorno::llamar::{Fallo, R};
use usuarios::contrasenas;

const ARCHIVO: &str = "super-sudo";
const MAX_CLAVE: usize = 1024;

/// Un fallo de `archivos` con lo que se estaba haciendo y todo lo que dijo.
pub fn de_archivos(e: ErrorServicio, que: &str) -> Fallo {
    let error = match &e {
        ErrorServicio::Sistema(e) => *e,
        ErrorServicio::Archivos { error, .. } => match error {
            ErrorArchivos::NoExiste => Error::NoEncontrado,
            ErrorArchivos::YaExiste => Error::YaExiste,
            ErrorArchivos::SinPermiso | ErrorArchivos::NoPermitido | ErrorArchivos::SoloLectura => Error::SinDerechos,
            ErrorArchivos::Ocupado => Error::Ocupado,
            ErrorArchivos::NoSoportado => Error::NoSoportado,
            _ => Error::EstadoIncorrecto,
        },
    };
    Fallo::nuevo(error, format!("{}: {}", que, e))
}

fn ruta() -> String {
    format!("{}/{}", RUTA, ARCHIVO)
}

pub fn validar(clave: &[u8]) -> R<()> {
    if clave.is_empty() {
        return Err(Fallo::nuevo(Error::ArgumentoInvalido, "el super sudo no puede estar vacío"));
    }
    if clave.len() > MAX_CLAVE {
        return Err(Fallo::nuevo(Error::ArgumentoInvalido, format!("el super sudo pasa de {} bytes", MAX_CLAVE)));
    }
    Ok(())
}

/// Lo guardado, o `None` si todavía no hay super sudo. Cualquier otra cosa es
/// un error: así no se define uno nuevo encima de uno que no se pudo leer.
pub fn guardada(a: &Cliente) -> R<Option<String>> {
    let ruta = ruta();
    match a.leer_todo(&ruta) {
        Ok(b) => String::from_utf8(b)
            .map(Some)
            .map_err(|_| Fallo::nuevo(Error::FormatoInvalido, format!("«{}» no es texto: el super sudo guardado está dañado", ruta))),
        Err(e) if e.es(ErrorArchivos::NoExiste) => Ok(None),
        Err(e) => Err(de_archivos(e, &ruta)),
    }
}

/// Lo que cambia si la llave guardada se escribe o se reemplaza: nodo, tamaño,
/// modificación y cambio.
pub type Marca = (Nodo, u64, Tiempo, Tiempo);

/// Si hay super sudo. `vista` es la del archivo que ya se leyó entero y estaba
/// bien: mientras siga igual basta preguntar por sus atributos, una petición a
/// `archivos` en vez de abrir, leer y cerrar.
pub fn definida(a: &Cliente, vista: &mut Option<Marca>) -> R<bool> {
    let ruta = ruta();
    let marca = match a.atributos(&ruta) {
        Ok(x) => (x.nodo, x.tamano, x.modificacion, x.cambio),
        Err(e) if e.es(ErrorArchivos::NoExiste) => return Ok(false),
        Err(e) => return Err(de_archivos(e, &ruta)),
    };
    if *vista == Some(marca) {
        return Ok(true);
    }
    let hay = guardada(a)?.is_some();
    *vista = hay.then_some(marca);
    Ok(hay)
}

pub fn comprobar(clave: &[u8], guardada: &str) -> R<bool> {
    contrasenas::verificar(clave, guardada)
        .map_err(|e| Fallo::nuevo(Error::FormatoInvalido, format!("el super sudo guardado no se puede comprobar: {}", e)))
}

fn crear_directorio(a: &Cliente, ruta: &str, permisos: u32) -> R<()> {
    match a.crear_directorio(ruta, permisos) {
        Ok(()) => Ok(()),
        Err(e) if e.es(ErrorArchivos::YaExiste) => Ok(()),
        Err(e) => Err(de_archivos(e, ruta)),
    }
}

/// Guarda la derivación de `clave`: a un archivo provisional, al medio y
/// renombrado, para que un corte deje la vieja o la nueva.
pub fn guardar(a: &Cliente, clave: &[u8]) -> R<()> {
    validar(clave)?;
    let texto = contrasenas::derivar(clave, &contrasenas::PARAMETROS_PREDETERMINADOS)
        .map_err(|e| Fallo::nuevo(Error::Interno, format!("no se pudo derivar el super sudo: {}", e)))?;
    crear_directorio(a, "/sistema", 0o755)?;
    crear_directorio(a, RUTA, 0o700)?;
    let cambios = Cambios { permisos: Some(Permisos(0o700)), ..Cambios::NINGUNO };
    a.cambiar(RUTA, &cambios, false).map_err(|e| de_archivos(e, RUTA))?;
    let (ruta, nueva) = (ruta(), format!("{}.nuevo", ruta()));
    match a.borrar(&nueva) {
        Ok(()) => {}
        Err(e) if e.es(ErrorArchivos::NoExiste) => {}
        Err(e) => return Err(de_archivos(e, &nueva)),
    }
    let archivo = a.crear_nuevo(&nueva, 0o600).map_err(|e| de_archivos(e, &nueva))?;
    let cambios = Cambios { permisos: Some(Permisos(0o600)), ..Cambios::NINGUNO };
    a.cambiar(&nueva, &cambios, false).map_err(|e| de_archivos(e, &nueva))?;
    let n = archivo.escribir(texto.as_bytes()).map_err(|e| de_archivos(e, &nueva))?;
    if n != texto.len() {
        return Err(Fallo::nuevo(Error::EstadoIncorrecto, format!("«{}»: se escribieron {} de {} bytes", nueva, n, texto.len())));
    }
    archivo.vaciar().map_err(|e| de_archivos(e, &nueva))?;
    drop(archivo);
    a.renombrar(&nueva, &ruta).map_err(|e| de_archivos(e, &ruta))?;
    a.vaciar_todo().map_err(|e| de_archivos(e, "llevar el super sudo al medio"))
}
