//! Contrato de `linux`, la personalidad que corre los programas de Linux
//! (puntos 21 a 25, D-016, D-031 y D-044), y su cliente. Hay una por sesión:
//! la arranca `sistema` y le llega a cada programa como `sesion::LINUX`.
//!
//! La personalidad le habla a quien le pidió un trabajo por el canal que le
//! da al empezarlo; al cerrarlo, el programa recibe `SIGHUP`.

use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::interfaz::{Instante, PLAZO_INFINITO};
use biblioteca::{Canal, Error};

use crate::codec::{Escritor, Lector};
use crate::distribuciones::EnCurso;
use crate::llamar::{Conexion, Fallo, Pendiente, R, Vuelta};

pub const NOMBRE_ARCHIVO: &str = "linux.elf";
/// La primera conexión, en el mensaje inicial de `linux.elf`: la de `sistema`.
pub const NOMBRE_CANAL: &str = "linux";
/// Ranuras de la zona huésped de `linux.elf`: dan la vuelta. La personalidad vive
/// en medio, de la 248 a la 252, y sus programas tienen lo demás, hasta el final.
pub const RANURAS: (u32, u32) = (252, 248);
/// Donde viven las distribuciones: `/linux/<id>/` es la raíz de cada una y
/// `/linux/<id>.conf` lo que se sabe de ella (`entorno::distribuciones`).
pub const RUTA: &str = "/linux";
/// El `estado` de `/linux/<id>.conf` cuando está instalada del todo; con cualquier
/// otro no se corre nada de ella.
pub const ESTADO_LISTA: &str = "lista";

/// La clave con la que el usuario elige su personalidad (P-13), y el valor con
/// que corren los programas de Linux.
pub const CLAVE_PERSONALIDAD: &str = "sistema.personalidad";
pub const PERSONALIDAD: &str = "linux";

pub mod orden {
    /// `Trabajo` → canal del trabajo. Adjuntas, en este orden y solo las que
    /// digan sus banderas: terminal, ancla, escritorio.
    pub const EJECUTAR: u32 = 1;
    /// Textos distribución (vacío = todas, la predeterminada primero) y orden
    /// → textos distribución y ruta dentro de ella. `NoEncontrado` si no está.
    pub const BUSCAR: u32 = 2;
    /// → `u32` cuántas y cada `Aplicacion`.
    pub const APLICACIONES: u32 = 3;
    /// Texto prefijo → textos: órdenes de todas las distribuciones que empiezan así.
    pub const COMPLETAR: u32 = 4;
    /// Las distribuciones cambiaron: se vuelve a leer `/linux`.
    pub const RELEER: u32 = 5;
    /// Texto distribución recién instalada; adjunta una conexión con `archivos`
    /// que es root dentro de ella → canal con `distribuciones::Avance`. La
    /// estrena y prueba que corra (D-057).
    pub const ESTRENAR: u32 = 6;
}

/// Lo que se quiere correr.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Trabajo {
    /// Vacía = la primera que tenga la orden, empezando por la predeterminada.
    pub distribucion: String,
    /// La orden (nombre o ruta de Linux) y sus argumentos. Vacío = la terminal
    /// de la persona: su shell, de entrada si no hay escritorio.
    pub argumentos: Vec<String>,
    /// Variables que se agregan a las del entorno normal (`NOMBRE=valor`).
    pub entorno: Vec<String>,
    /// Directorio actual, en rutas de Nuvarok (vacío = el inicio de la persona).
    pub directorio: String,
    /// Va adjunta una terminal (`entorno::terminal`), con este tamaño. Mientras
    /// el trabajo corre, solo él lee de ella.
    pub terminal: Option<(u32, u32)>,
    /// Va adjunta una conexión con `ancla`. Con el sudo abierto, el programa
    /// corre como root de su distribución y en lo demás es la persona; con
    /// `SISTEMA` abierta, es root en toda la máquina.
    pub ancla: bool,
    /// Va adjunta una conexión con el escritorio.
    pub escritorio: bool,
    /// Quien lo pide atiende `Aviso::Nuvarok` en la terminal que presta.
    pub nuvarok: bool,
}

impl Trabajo {
    pub fn escribir(&self, e: &mut Escritor) {
        let (columnas, filas) = self.terminal.unwrap_or_default();
        let banderas = u32::from(self.terminal.is_some()) | u32::from(self.ancla) << 1 | u32::from(self.escritorio) << 2 | u32::from(self.nuvarok) << 3;
        e.texto(&self.distribucion).textos(&self.argumentos).textos(&self.entorno).texto(&self.directorio);
        e.u32(banderas).u32(columnas).u32(filas);
    }

    pub fn leer(l: &mut Lector<'_>) -> Result<Trabajo, Error> {
        let (distribucion, argumentos, entorno, directorio) = (l.texto()?, l.textos()?, l.textos()?, l.texto()?);
        let (b, columnas, filas) = (l.u32()?, l.u32()?, l.u32()?);
        Ok(Trabajo {
            distribucion,
            argumentos,
            entorno,
            directorio,
            terminal: (b & 1 != 0).then_some((columnas, filas)),
            ancla: b & 2 != 0,
            escritorio: b & 4 != 0,
            nuvarok: b & 8 != 0,
        })
    }
}

/// Una aplicación con ventana instalada en una distribución (su `.desktop`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Aplicacion {
    pub distribucion: String,
    /// Nombre del archivo, sin `.desktop`.
    pub id: String,
    pub nombre: String,
    pub comentario: String,
    pub argumentos: Vec<String>,
    pub en_terminal: bool,
}

impl Aplicacion {
    pub fn escribir(&self, e: &mut Escritor) {
        e.texto(&self.distribucion).texto(&self.id).texto(&self.nombre).texto(&self.comentario);
        e.textos(&self.argumentos).u32(u32::from(self.en_terminal));
    }

    pub fn leer(l: &mut Lector<'_>) -> Result<Aplicacion, Error> {
        Ok(Aplicacion {
            distribucion: l.texto()?,
            id: l.texto()?,
            nombre: l.texto()?,
            comentario: l.texto()?,
            argumentos: l.textos()?,
            en_terminal: l.u32()? != 0,
        })
    }
}

/// Cómo acabó un trabajo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Final {
    /// Terminó con este código.
    Codigo(i32),
    /// Lo mató esta señal.
    Senal(i32),
}

impl Final {
    pub fn bytes(self) -> Vec<u8> {
        let mut e = Escritor::default();
        match self {
            Final::Codigo(c) => e.u32(1).i32(c),
            Final::Senal(s) => e.u32(2).i32(s),
        };
        e.0
    }

    pub fn leer(datos: &[u8]) -> Result<Final, Error> {
        let mut l = Lector(datos);
        match (l.u32()?, l.i32()?) {
            (1, c) => Ok(Final::Codigo(c)),
            (2, s) => Ok(Final::Senal(s)),
            _ => Err(Error::FormatoInvalido),
        }
    }

    /// El código como lo da un intérprete (128 + señal).
    pub fn como_codigo(self) -> i32 {
        match self {
            Final::Codigo(c) => c,
            Final::Senal(s) => 128 + s,
        }
    }
}

/// Un programa del trabajo pide la terminal de Nuvarok (`nuvarok [orden…]`).
#[derive(Debug)]
pub struct Peticion {
    /// Dónde está, en rutas de Nuvarok (vacío = no se sabe).
    pub directorio: String,
    /// La orden y sus argumentos; vacío = el intérprete, hasta que se salga.
    pub orden: Vec<String>,
    /// Por aquí se contesta el código (`u32`). Cerrarlo es no atenderla.
    respuesta: Canal,
}

impl Peticion {
    const TIPO: u32 = 3;

    pub fn bytes(directorio: &str, orden: &[String]) -> Vec<u8> {
        let mut e = Escritor::default();
        e.u32(Peticion::TIPO).texto(directorio).textos(orden);
        e.0
    }

    pub fn contestar(self, codigo: u32) {
        let mut e = Escritor::default();
        e.u32(codigo);
        // Si quien la pidió ya terminó, no hay a quién decírselo.
        let _ = self.respuesta.escribir(&e.0);
    }
}

/// Lo que un trabajo le dice a quien lo pidió.
#[derive(Debug)]
pub enum Aviso {
    Final(Final),
    Nuvarok(Peticion),
}

/// Un trabajo corriendo.
#[derive(Debug)]
pub struct EnMarcha(pub Canal);

impl EnMarcha {
    /// Espera a que termine. `ParCerrado` si la personalidad se fue.
    pub fn esperar(&self) -> Result<Final, Error> {
        self.esperar_hasta(PLAZO_INFINITO)
    }

    /// El siguiente aviso, para quien pidió el trabajo con `nuvarok`.
    pub fn siguiente(&self) -> Result<Aviso, Error> {
        loop {
            let m = match self.0.esperar_mensaje(PLAZO_INFINITO) {
                Ok(m) => m,
                Err(Error::Interrumpido) => continue,
                Err(e) => return Err(e),
            };
            let mut l = Lector(&m.datos);
            if l.u32()? != Peticion::TIPO {
                return Final::leer(&m.datos).map(Aviso::Final);
            }
            let (directorio, orden) = (l.texto()?, l.textos()?);
            let respuesta = m.manijas.into_iter().next().ok_or(Error::FormatoInvalido)?;
            let respuesta = Canal::desde_manija(respuesta.manija);
            return Ok(Aviso::Nuvarok(Peticion { directorio, orden, respuesta }));
        }
    }

    pub fn esperar_hasta(&self, plazo: Instante) -> Result<Final, Error> {
        loop {
            match self.0.esperar_mensaje(plazo) {
                Ok(m) => return Final::leer(&m.datos),
                Err(Error::Interrumpido) => {}
                Err(e) => return Err(e),
            }
        }
    }
}

#[derive(Debug)]
pub struct Linux(pub Conexion);

impl Linux {
    pub fn nuevo(canal: Canal) -> Linux {
        Linux(Conexion::nueva(canal))
    }

    /// `t` dice cuáles de los canales van; se envía una copia de cada uno.
    pub fn ejecutar(&self, t: &Trabajo, terminal: Option<&Canal>, ancla: Option<&Canal>, escritorio: Option<&Canal>) -> R<EnMarcha> {
        let t = Trabajo {
            terminal: terminal.map(|_| t.terminal.unwrap_or((80, 25))),
            ancla: ancla.is_some(),
            escritorio: escritorio.is_some(),
            ..t.clone()
        };
        let mut e = Escritor::default();
        t.escribir(&mut e);
        let adjuntas: Vec<&biblioteca::Manija> = [terminal, ancla, escritorio].into_iter().flatten().map(|c| c.manija()).collect();
        Ok(EnMarcha(self.0.pedir(orden::EJECUTAR, &e, &adjuntas)?.canal()?))
    }

    pub fn buscar(&self, distribucion: &str, orden: &str) -> R<(String, String)> {
        let v = self.0.pedir(orden::BUSCAR, Escritor::default().texto(distribucion).texto(orden), &[])?;
        let mut l = v.lector();
        Ok((l.texto()?, l.texto()?))
    }

    /// Pide las aplicaciones sin esperarlas: se recogen con `mirar_aplicaciones`.
    pub fn pedir_aplicaciones(&self) -> R<Pendiente> {
        self.0.enviar(orden::APLICACIONES, &Escritor::default())
    }

    /// `None` si todavía no llegan.
    pub fn mirar_aplicaciones(&self, p: &Pendiente) -> Option<R<Vec<Aplicacion>>> {
        let leer = |v: Vuelta| {
            let mut l = v.lector();
            let n = l.u32()?;
            (0..n).map(|_| Aplicacion::leer(&mut l).map_err(Fallo::from)).collect()
        };
        Some(self.0.mirar(p)?.and_then(leer))
    }

    pub fn completar(&self, prefijo: &str) -> R<Vec<String>> {
        Ok(self.0.pedir(orden::COMPLETAR, Escritor::default().texto(prefijo), &[])?.lector().textos()?)
    }

    pub fn releer(&self) -> R<()> {
        self.0.orden(orden::RELEER).map(drop)
    }

    pub fn estrenar(&self, distribucion: &str, raiz: &Canal) -> R<EnCurso> {
        Ok(EnCurso(self.0.pedir(orden::ESTRENAR, Escritor::default().texto(distribucion), &[raiz])?.canal()?))
    }

    pub fn conectar(&self) -> R<Linux> {
        Ok(Linux::nuevo(self.0.conectar_canal()?))
    }
}
