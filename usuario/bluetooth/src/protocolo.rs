//! Lo que viaja entre el servicio `bluetooth` y sus clientes.
//!
//! Cada petición es `[operacion u32]` y sus datos; cada respuesta,
//! `[estado u32]` (0 bien) y, si no, un texto con el motivo, o los datos. Los
//! enteros van con el menos significativo primero; los textos, con su largo
//! (u16) delante.

use alloc::string::String;
use alloc::vec::Vec;

use bluetooth_pila::datos::{Direccion, Lector, TipoDireccion};
use bluetooth_pila::seguridad::Pregunta;

pub const NOMBRE_ARCHIVO: &str = "bluetooth.elf";
pub const NOMBRE_CANAL: &str = "bluetooth";
/// Los canales del mensaje inicial del servicio, además del suyo.
pub const NOMBRE_ADMINISTRADOR: &str = "administrador";

/// Aparatos por respuesta, para que quepa en un mensaje.
pub const APARATOS_POR_RESPUESTA: usize = 32;
/// `Aparato::bateria` cuando no se sabe.
pub const SIN_BATERIA: u8 = 0xff;

pub mod operacion {
    /// Otra conexión con el servicio (llega como manija).
    pub const CONECTAR: u32 = 1;
    pub const ESTADO: u32 = 2;
    /// u8: 1 encender, 0 apagar (suelta el chip).
    pub const ENCENDER: u32 = 3;
    pub const VISIBLE: u32 = 4;
    pub const NOMBRE: u32 = 5;
    pub const BUSCAR: u32 = 6;
    /// u32: desde cuál → u32 total y aparatos.
    pub const APARATOS: u32 = 7;
    pub const EMPAREJAR: u32 = 8;
    /// Dirección y respuesta a lo que se preguntó.
    pub const RESPONDER: u32 = 9;
    pub const CONFIAR: u32 = 10;
    pub const CONECTAR_APARATO: u32 = 11;
    pub const DESCONECTAR: u32 = 12;
    pub const OLVIDAR: u32 = 13;
    /// u8 capacidad y un canal adjunto: por él llegan los avisos.
    pub const SUSCRIBIR: u32 = 14;
    /// Un canal con `archivos` adjunto: donde guardar los vínculos.
    pub const ALMACEN: u32 = 15;
    /// Dirección → texto con lo que se sabe del aparato.
    pub const DETALLE: u32 = 16;
    /// Texto perfil, dirección y bytes → lo que conteste el perfil.
    pub const PERFIL: u32 = 17;
    /// Un canal adjunto: avisos para quien solo mira (no contesta preguntas ni
    /// cuenta como alguien a quien preguntar).
    pub const OBSERVAR: u32 = 18;
    /// Un canal con `sonido` adjunto: para oír lo que mande un teléfono.
    pub const SONIDO: u32 = 19;
    /// Un canal con `red` adjunto: para las interfaces de red personal.
    pub const RED: u32 = 20;
}

#[derive(Default)]
pub struct Escritor(pub Vec<u8>);

impl Escritor {
    pub fn u8(&mut self, v: u8) -> &mut Self {
        self.0.push(v);
        self
    }

    pub fn u16(&mut self, v: u16) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn u32(&mut self, v: u32) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    pub fn bytes(&mut self, v: &[u8]) -> &mut Self {
        let n = v.len().min(usize::from(u16::MAX));
        self.u16(n as u16);
        self.0.extend_from_slice(&v[..n]);
        self
    }

    pub fn texto(&mut self, v: &str) -> &mut Self {
        self.bytes(v.as_bytes())
    }

    pub fn direccion(&mut self, d: Direccion) -> &mut Self {
        self.0.extend_from_slice(&d.bytes);
        self.u8(match d.tipo {
            TipoDireccion::Bredr => 0,
            TipoDireccion::Publica => 1,
            TipoDireccion::Aleatoria => 2,
        })
    }
}

pub fn bytes<'a>(l: &mut Lector<'a>) -> Option<&'a [u8]> {
    let n = l.u16()?;
    l.bytes(n.into())
}

pub fn texto(l: &mut Lector) -> Option<String> {
    bytes(l).map(|b| String::from_utf8_lossy(b).into_owned())
}

pub fn direccion(l: &mut Lector) -> Option<Direccion> {
    let b = l.arreglo::<6>()?;
    let tipo = match l.u8()? {
        0 => TipoDireccion::Bredr,
        1 => TipoDireccion::Publica,
        2 => TipoDireccion::Aleatoria,
        _ => return None,
    };
    Some(Direccion::nueva(b, tipo))
}

/// El adaptador y lo que el usuario decidió.
#[derive(Clone, Debug, Default)]
pub struct Estado {
    /// Hay un adaptador y arrancó.
    pub listo: bool,
    pub encendido: bool,
    pub visible: bool,
    pub buscando: bool,
    pub nombre: String,
    /// `AA:BB:CC:DD:EE:FF`, o vacío.
    pub direccion: String,
    pub chip: String,
    /// Por qué no está listo, completo.
    pub problema: String,
}

impl Estado {
    pub fn escribir(&self, e: &mut Escritor) {
        let banderas = u8::from(self.listo)
            | u8::from(self.encendido) << 1
            | u8::from(self.visible) << 2
            | u8::from(self.buscando) << 3;
        e.u8(banderas).texto(&self.nombre).texto(&self.direccion).texto(&self.chip).texto(&self.problema);
    }

    pub fn leer(l: &mut Lector) -> Option<Estado> {
        let b = l.u8()?;
        Some(Estado {
            listo: b & 1 != 0,
            encendido: b & 2 != 0,
            visible: b & 4 != 0,
            buscando: b & 8 != 0,
            nombre: texto(l)?,
            direccion: texto(l)?,
            chip: texto(l)?,
            problema: texto(l)?,
        })
    }
}

/// Un aparato encontrado o emparejado.
#[derive(Clone, Debug)]
pub struct Aparato {
    pub direccion: Direccion,
    pub nombre: String,
    /// Clase de aparato (BR/EDR) o 0.
    pub clase: u32,
    /// Apariencia (LE) o 0.
    pub apariencia: u16,
    /// Potencia recibida, o 127 si no se sabe.
    pub rssi: i8,
    pub emparejado: bool,
    pub confiado: bool,
    pub conectado: bool,
    /// 0 a 100, o [`SIN_BATERIA`].
    pub bateria: u8,
}

impl Aparato {
    pub fn escribir(&self, e: &mut Escritor) {
        let banderas = u8::from(self.emparejado) | u8::from(self.confiado) << 1 | u8::from(self.conectado) << 2;
        e.direccion(self.direccion)
            .texto(&self.nombre)
            .u32(self.clase)
            .u16(self.apariencia)
            .u8(self.rssi as u8)
            .u8(banderas)
            .u8(self.bateria);
    }

    pub fn leer(l: &mut Lector) -> Option<Aparato> {
        let direccion = direccion(l)?;
        let nombre = texto(l)?;
        let (clase, apariencia, rssi, b, bateria) = (l.u32()?, l.u16()?, l.u8()? as i8, l.u8()?, l.u8()?);
        Some(Aparato {
            direccion,
            nombre,
            clase,
            apariencia,
            rssi,
            emparejado: b & 1 != 0,
            confiado: b & 2 != 0,
            conectado: b & 4 != 0,
            bateria,
        })
    }
}

/// Lo que llega a quien se suscribió.
#[derive(Clone, Debug)]
pub enum Aviso {
    /// Un aparato apareció o cambió.
    Aparato(Aparato),
    /// Hay que preguntarle al usuario; se contesta con `responder`.
    Pregunta(Direccion, Pregunta),
    /// Terminó un emparejamiento; el texto vacío es que salió bien.
    Emparejado(Direccion, String),
    /// Cambió el adaptador.
    Estado(Estado),
    /// Algo que mostrar tal cual.
    Texto(String),
}

impl Aviso {
    pub fn escribir(&self, e: &mut Escritor) {
        match self {
            Aviso::Aparato(a) => {
                e.u8(1);
                a.escribir(e);
            }
            Aviso::Pregunta(d, p) => {
                e.u8(2).direccion(*d);
                let (tipo, numero) = match p {
                    Pregunta::Confirmar(n) => (1, *n),
                    Pregunta::Mostrar(n) => (2, *n),
                    Pregunta::PedirClave => (3, 0),
                    Pregunta::PedirPin => (4, 0),
                    Pregunta::Autorizar => (5, 0),
                };
                e.u8(tipo).u32(numero);
            }
            Aviso::Emparejado(d, t) => {
                e.u8(3).direccion(*d).texto(t);
            }
            Aviso::Estado(s) => {
                e.u8(4);
                s.escribir(e);
            }
            Aviso::Texto(t) => {
                e.u8(5).texto(t);
            }
        }
    }

    pub fn leer(l: &mut Lector) -> Option<Aviso> {
        Some(match l.u8()? {
            1 => Aviso::Aparato(Aparato::leer(l)?),
            2 => {
                let d = direccion(l)?;
                let (tipo, n) = (l.u8()?, l.u32()?);
                let p = match tipo {
                    1 => Pregunta::Confirmar(n),
                    2 => Pregunta::Mostrar(n),
                    3 => Pregunta::PedirClave,
                    4 => Pregunta::PedirPin,
                    5 => Pregunta::Autorizar,
                    _ => return None,
                };
                Aviso::Pregunta(d, p)
            }
            3 => Aviso::Emparejado(direccion(l)?, texto(l)?),
            4 => Aviso::Estado(Estado::leer(l)?),
            5 => Aviso::Texto(texto(l)?),
            _ => return None,
        })
    }
}
