//! Lo que recibe todo programa que `sistema` lanza dentro de una sesión.
//!
//! Son canales del mensaje inicial (`papel::CANAL`) con estos nombres. Todas
//! las conexiones ya llevan la identidad de la persona de la sesión; el
//! programa no la dice nunca.

use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::interfaz::{TipoObjeto, papel};
use nv::{Canal, Error, Inicio, Manija};

use crate::ancla::Ancla;
use crate::codec::Lector;
use crate::configuracion::Configuracion;
use crate::distribuciones::Distribuciones;
use crate::linux::Linux;
use crate::sistema::Sistema;
use crate::terminal::Terminal;
use crate::ventanas::Escritorio;

/// Conexión con `archivos` con la credencial de la persona (`archivos::Cliente`).
pub const ARCHIVOS: &str = "archivos";
/// Conexión con `usuarios` ya dentro de su sesión (`usuarios::Cliente`).
pub const USUARIOS: &str = "usuarios";
pub const ANCLA: &str = "ancla";
pub const CONFIGURACION: &str = "configuracion";
pub const SISTEMA: &str = "sistema";
/// Solo si corre en una terminal.
pub const TERMINAL: &str = "terminal";
/// Solo si corre dentro del escritorio.
pub const ESCRITORIO: &str = "escritorio";
/// Conexión con la personalidad de Linux de la sesión (`linux::Linux`).
pub const LINUX: &str = "linux";
/// Conexión con el servicio de distribuciones (`distribuciones::Distribuciones`).
pub const DISTRIBUCIONES: &str = "distribuciones";
/// Conexión con el servicio de impresión (`impresion::Cliente`); se pide con
/// `sistema.canal`.
pub const IMPRESION: &str = "impresion";
/// Al lanzarse, solo `linux.elf` y `distribuciones.elf`: conexión con `red`; y
/// solo `linux.elf`: conexión con `sonido`. Los demás piden `red` al `sistema`
/// (`CANAL`), que la da como las enteras: mientras el super sudo siga levantado.
pub const RED: &str = "red";
/// Los demás piden `sonido` al `sistema` (`CANAL`), que la da solo para tocar:
/// sin grabar ni cambiar volúmenes.
pub const SONIDO: &str = "sonido";
/// Con volúmenes y micrófono: solo se le da a `escritorio.elf`.
pub const SONIDO_MANDO: &str = "sonido-mando";
/// Se pide al `sistema` (`CANAL`): conexión con `wifi`.
pub const WIFI: &str = "wifi";
/// Se pide al `sistema` (`CANAL`): conexión con `buses`, para los periféricos,
/// limitada a abrir y usar lo que el usuario no haya negado.
pub const BUSES: &str = "buses";
/// Se pide al `sistema` (`CANAL`): la conexión entera con `buses` (órdenes y
/// permisos). Solo si la sesión tiene levantado el super sudo de `aparatos`, y
/// se cierra en cuanto deja de tenerlo; no importa qué programa la pida.
pub const BUSES_ENTERO: &str = "buses.entero";
/// Se pide al `sistema` (`CANAL`): conexión con la familia de módems celulares
/// (`modem::mando`), sin cambiar el PIN ni tocar la eSIM.
pub const MODEM: &str = "modem";
/// Como `MODEM`, entera: con la misma regla que `BUSES_ENTERO`.
pub const MODEM_ENTERO: &str = "modem.entero";
/// Se pide al `sistema` (`CANAL`): conexión con `camara` a nombre de quien la
/// pide, y sus permisos deciden. La del intérprete o las aplicaciones lanzados
/// por otro programa va a nombre de ese otro; la personalidad de Linux recibe
/// una desde la que abre las de sus programas. Ninguna es la del dueño.
pub const CAMARA: &str = "camara";
/// Se pide al `sistema` (`CANAL`): la conexión del dueño con `camara` (ver y
/// cambiar los permisos), con la misma regla que `BUSES_ENTERO`.
pub const CAMARA_ENTERO: &str = "camara.entero";
/// Se pide a `sistema` (`Sistema::canal`): conexión con `bluetooth`.
pub const BLUETOOTH: &str = "bluetooth";
/// Canal con un solo mensaje: los argumentos (`Escritor::textos`).
pub const ARGUMENTOS: &str = "argumentos";
/// Solo `escritorio.elf`: conexiones con `video` y con `usb`.
pub const VIDEO: &str = "video";
pub const USB: &str = "usb";
/// `entrada`: se lee como `usb` (su vista básica); sin él se usa `USB`.
pub const ENTRADA: &str = "entrada";
/// Lo que `sistema` le dice al escritorio (`crate::bloqueo`).
pub const BLOQUEO: &str = "bloqueo";
/// Solo `escritorio.elf` y solo dentro de una máquina virtual: el canal con
/// `integracion` (`entorno::integracion::Mensaje`).
pub const INTEGRACION: &str = "integracion";

/// Las conexiones de un programa de la sesión.
#[derive(Debug)]
pub struct Sesion {
    pub archivos: Canal,
    pub usuarios: Canal,
    pub ancla: Ancla,
    pub configuracion: Configuracion,
    pub sistema: Sistema,
    pub terminal: Option<Terminal>,
    pub escritorio: Option<Escritorio>,
    /// Faltan si esa pieza no corre.
    pub linux: Option<Linux>,
    pub distribuciones: Option<Distribuciones>,
    pub argumentos: Vec<String>,
}

/// Toma del mensaje inicial el canal llamado `nombre`.
pub fn tomar_canal(inicio: &mut Inicio, nombre: &str) -> Option<Canal> {
    match inicio.tomar_papel(papel::CANAL, Some(nombre)) {
        Some(m) if m.tipo == Some(TipoObjeto::Canal) => Some(Canal::desde_manija(m.manija)),
        _ => None,
    }
}

/// Toma del mensaje inicial la manija con ese papel, nombre y tipo.
pub fn tomar(inicio: &mut Inicio, que: u32, nombre: &str, tipo: TipoObjeto) -> Option<Manija> {
    match inicio.tomar_papel(que, Some(nombre)) {
        Some(m) if m.tipo == Some(tipo) => Some(m.manija),
        _ => None,
    }
}

impl Sesion {
    /// Toma las conexiones del mensaje inicial. `Err` dice cuál falta.
    pub fn tomar(inicio: &mut Inicio) -> Result<Sesion, &'static str> {
        let archivos = tomar_canal(inicio, ARCHIVOS).ok_or(ARCHIVOS)?;
        let usuarios = tomar_canal(inicio, USUARIOS).ok_or(USUARIOS)?;
        let ancla = Ancla::nueva(tomar_canal(inicio, ANCLA).ok_or(ANCLA)?);
        let configuracion = Configuracion::nueva(tomar_canal(inicio, CONFIGURACION).ok_or(CONFIGURACION)?);
        let sistema = Sistema::nuevo(tomar_canal(inicio, SISTEMA).ok_or(SISTEMA)?);
        let argumentos = tomar_canal(inicio, ARGUMENTOS)
            .and_then(|c| c.leer().ok())
            .and_then(|m| Lector(&m.datos).textos().ok())
            .unwrap_or_default();
        Ok(Sesion {
            archivos,
            usuarios,
            ancla,
            configuracion,
            sistema,
            terminal: tomar_canal(inicio, TERMINAL).map(Terminal::nueva),
            escritorio: tomar_canal(inicio, ESCRITORIO).map(Escritorio::nuevo),
            linux: tomar_canal(inicio, LINUX).map(Linux::nuevo),
            distribuciones: tomar_canal(inicio, DISTRIBUCIONES).map(Distribuciones::nuevo),
            argumentos,
        })
    }
}

/// Para `main`: el código de salida cuando falta una conexión, ya dicho.
pub fn falta(programa: &str, cual: &str) -> i64 {
    nv::eprintln!("{}: el mensaje inicial no trae el canal «{}» (papel::CANAL)", programa, cual);
    -(Error::NoEncontrado as i64)
}
