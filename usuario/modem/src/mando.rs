//! Lo que viaja entre la familia `modem` de `buses` y sus clientes (la
//! configuración, la consola y el escritorio), con el contrato de
//! `entorno::llamar`, y el cliente que lo habla.
//!
//! El canal lo abre quien tiene la conexión con `buses` (`desde_buses`):
//! `sistema` se lo da limitado a cada programa que lo pide (`sesion::MODEM`):
//! no cambia el PIN de la SIM ni toca la eSIM. El entero
//! (`sesion::MODEM_ENTERO`), solo mientras el super sudo siga levantado.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use entorno::codec::{Escritor, Lector};
use entorno::llamar::{Conexion, Fallo, Pendiente, R};
use nv::canal::Adjunto;
use nv::tiempo::Duracion;
use nv::{Canal, Error};

use crate::esim::Tarjeta;
use crate::{Apn, Autenticacion, ErrorModem, R as Resultado, TipoIp};

/// El canal de servicio de `buses`, donde está la familia.
pub const SERVICIO: &str = "buses";
const FAMILIA: &str = "modem";
/// Las operaciones de `buses` que se usan (`buses::protocolo::operacion`).
const BUSES_CONECTAR_FAMILIA: u32 = 4;
const BUSES_ALMACEN: u32 = 9;

pub mod operacion {
    /// → `u32` cuántos y cada `InfoModem`.
    pub const ESTADO: u32 = 1;
    /// Texto: una orden como las de la consola (`[modemN] orden…`) → texto.
    pub const ORDEN: u32 = 2;
    /// Módem, `u32` `pin::*`, dos textos y `u32` recordar. → texto.
    pub const PIN: u32 = 3;
    /// Módem, `u32` sesión y `Apn` → texto. Queda guardada y se reconecta sola.
    pub const CONECTAR: u32 = 4;
    /// Módem y `u32` sesión. Deja de reconectarse.
    pub const DESCONECTAR: u32 = 5;
    /// Módem → `u32` cuántos y cada `Mensaje`.
    pub const SMS_LISTAR: u32 = 6;
    /// Módem, número y texto → texto.
    pub const SMS_ENVIAR: u32 = 7;
    /// Módem, `u32` cuántos y cada índice.
    pub const SMS_BORRAR: u32 = 8;
    /// Módem → `u32` canal lógico hacia la eUICC.
    pub const ESIM_ABRIR: u32 = 9;
    /// Módem, `u32` canal y la APDU → la respuesta. Solo STORE DATA y GET
    /// RESPONSE.
    pub const ESIM_APDU: u32 = 10;
    /// Módem y `u32` canal.
    pub const ESIM_CERRAR: u32 = 11;
}

/// Qué se hace con el PIN (`operacion::PIN`); entre paréntesis, los textos.
pub mod pin {
    /// (PIN, -)
    pub const INGRESAR: u32 = 1;
    /// (PUK, PIN nuevo)
    pub const DESBLOQUEAR: u32 = 2;
    /// (PIN, PIN nuevo)
    pub const CAMBIAR: u32 = 3;
    /// (PIN, -)
    pub const EXIGIR: u32 = 4;
    /// (PIN, -)
    pub const NO_EXIGIR: u32 = 5;
    /// Borra el PIN guardado.
    pub const OLVIDAR: u32 = 6;
}

/// `InfoModem::sim`.
pub mod sim {
    pub const DESCONOCIDA: u32 = 0;
    pub const AUSENTE: u32 = 1;
    pub const PIDE_PIN: u32 = 2;
    pub const PIDE_PUK: u32 = 3;
    pub const LISTA: u32 = 4;
    pub const OTRA: u32 = 5;
}

/// Si una orden `modem` (sin el nombre del módem delante) cambia el PIN de la
/// SIM o la eSIM: pide la conexión entera.
pub fn cambia_pin_o_esim(palabras: &[&str]) -> bool {
    match palabras {
        ["puk" | "pin-cambiar" | "pin-exigir" | "pin-olvidar", ..] => true,
        ["esim", que, ..] => !matches!(*que, "eid" | "perfiles" | "avisos"),
        _ => false,
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Conectada {
    pub sesion: u8,
    pub apn: String,
    pub conectada: bool,
    /// Direcciones y MTU, si está conectada.
    pub config: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InfoModem {
    /// «modem0»…, con el que se le nombra en las demás operaciones.
    pub nombre: String,
    pub modelo: String,
    pub protocolo: String,
    pub sim: u32,
    pub sim_texto: String,
    pub registrado: bool,
    pub registro: String,
    pub operador: String,
    pub tecnologia: String,
    /// De 0 a 5.
    pub barras: u32,
    pub senal: String,
    /// El interruptor del equipo la permite.
    pub radio_fisica: bool,
    pub radio: bool,
    pub itinerancia: bool,
    pub despertar: bool,
    pub pin_guardado: bool,
    pub imei: String,
    pub conexiones: Vec<Conectada>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Mensaje {
    /// Los índices de sus partes en el módem.
    pub indices: Vec<u32>,
    pub numero: String,
    pub fecha: String,
    pub texto: String,
}

fn si(l: &mut Lector<'_>) -> Result<bool, Error> {
    Ok(l.u32()? != 0)
}

/// Cada elemento ocupa al menos cuatro bytes: una cuenta mayor es mentira.
fn cuantos(l: &mut Lector<'_>) -> Result<usize, Error> {
    let n = l.u32()? as usize;
    if n > l.0.len() / 4 { Err(Error::FormatoInvalido) } else { Ok(n) }
}

impl InfoModem {
    pub fn escribir(&self, e: &mut Escritor) {
        e.texto(&self.nombre).texto(&self.modelo).texto(&self.protocolo);
        e.u32(self.sim).texto(&self.sim_texto);
        e.u32(u32::from(self.registrado)).texto(&self.registro).texto(&self.operador).texto(&self.tecnologia);
        e.u32(self.barras).texto(&self.senal);
        for b in [self.radio_fisica, self.radio, self.itinerancia, self.despertar, self.pin_guardado] {
            e.u32(u32::from(b));
        }
        e.texto(&self.imei);
        e.u32(self.conexiones.len() as u32);
        for c in &self.conexiones {
            e.u32(u32::from(c.sesion)).texto(&c.apn).u32(u32::from(c.conectada)).texto(&c.config);
        }
    }

    pub fn leer(l: &mut Lector<'_>) -> Result<InfoModem, Error> {
        let mut m = InfoModem {
            nombre: l.texto()?,
            modelo: l.texto()?,
            protocolo: l.texto()?,
            sim: l.u32()?,
            sim_texto: l.texto()?,
            registrado: si(l)?,
            registro: l.texto()?,
            operador: l.texto()?,
            tecnologia: l.texto()?,
            barras: l.u32()?,
            senal: l.texto()?,
            radio_fisica: si(l)?,
            radio: si(l)?,
            itinerancia: si(l)?,
            despertar: si(l)?,
            pin_guardado: si(l)?,
            imei: l.texto()?,
            conexiones: Vec::new(),
        };
        for _ in 0..cuantos(l)? {
            m.conexiones.push(Conectada { sesion: l.u32()? as u8, apn: l.texto()?, conectada: si(l)?, config: l.texto()? });
        }
        Ok(m)
    }
}

pub fn poner_apn(e: &mut Escritor, a: &Apn) {
    let auth = match a.autenticacion {
        Autenticacion::Ninguna => 0,
        Autenticacion::Pap => 1,
        Autenticacion::Chap => 2,
    };
    let tipo = match a.tipo {
        TipoIp::V4 => 1,
        TipoIp::V6 => 2,
        TipoIp::V4V6 => 3,
    };
    e.texto(&a.nombre).texto(&a.usuario).texto(&a.clave).u32(auth).u32(tipo);
}

pub fn leer_apn(l: &mut Lector<'_>) -> Result<Apn, Error> {
    Ok(Apn {
        nombre: l.texto()?,
        usuario: l.texto()?,
        clave: l.texto()?,
        autenticacion: match l.u32()? {
            1 => Autenticacion::Pap,
            2 => Autenticacion::Chap,
            _ => Autenticacion::Ninguna,
        },
        tipo: match l.u32()? {
            1 => TipoIp::V4,
            2 => TipoIp::V6,
            _ => TipoIp::V4V6,
        },
    })
}

/// Le manda a `buses` una operación con una manija, sin esperar respuesta: si
/// todavía no corre, espera en el canal hasta que lo lancen.
fn a_buses(buses: &Canal, operacion: u32, texto: &str, adjunta: &Canal) -> Result<(), Error> {
    // Las respuestas de las veces anteriores.
    while buses.leer().is_ok() {}
    let mut pedido = Vec::from([0u8; 4]);
    pedido.extend_from_slice(&operacion.to_le_bytes());
    pedido.extend_from_slice(texto.as_bytes());
    buses.escribir_duplicando(&pedido, &[Adjunto::igual(adjunta)])
}

/// Un canal nuevo con la familia, desde una conexión con `buses`.
/// Con `marca` es la entera, que se quita con `REVOCAR`; sin ella, limitada.
pub fn desde_buses(buses: &Canal, marca: Option<u32>) -> Result<Canal, Error> {
    let (nuestro, suyo) = Canal::crear()?;
    let texto = match marca {
        Some(n) => format!("{} ={}", FAMILIA, n),
        None => format!("{} limitada", FAMILIA),
    };
    a_buses(buses, BUSES_CONECTAR_FAMILIA, &texto, &suyo)?;
    Ok(nuestro)
}

/// Le da a la familia dónde guardar APN, preferencias y PIN. Solo puede quien
/// tiene la conexión con `buses`.
pub fn dar_almacen(buses: &Canal, archivos: &Canal) -> Result<(), Error> {
    a_buses(buses, BUSES_ALMACEN, FAMILIA, archivos)
}

/// Buscar redes o conectar tarda minutos.
const ESPERA: Duracion = Duracion::desde_s(200);

#[derive(Debug)]
pub struct Cliente(pub Conexion);

impl Cliente {
    pub fn nuevo(canal: Canal) -> Cliente {
        let mut c = Conexion::nueva(canal);
        c.espera = ESPERA;
        Cliente(c)
    }

    fn texto(&self, operacion: u32, cuerpo: &Escritor) -> R<String> {
        Ok(self.0.pedir(operacion, cuerpo, &[])?.lector().texto()?)
    }

    fn modems(cuerpo: &mut Lector<'_>) -> Result<Vec<InfoModem>, Error> {
        (0..cuantos(cuerpo)?).map(|_| InfoModem::leer(cuerpo)).collect()
    }

    pub fn estado(&self) -> R<Vec<InfoModem>> {
        Ok(Self::modems(&mut self.0.orden(operacion::ESTADO)?.lector())?)
    }

    /// Como `estado`, sin esperar la respuesta.
    pub fn pedir_estado(&self) -> R<Pendiente> {
        self.0.enviar(operacion::ESTADO, &Escritor::default())
    }

    /// Lo pedido con `pedir_estado`; `None` si todavía no llegó.
    pub fn mirar_estado(&self, p: &Pendiente) -> Option<R<Vec<InfoModem>>> {
        Some(self.0.mirar(p)?.and_then(|v| Ok(Self::modems(&mut v.lector())?)))
    }

    pub fn orden(&self, linea: &str) -> R<String> {
        let mut e = Escritor::default();
        e.texto(linea);
        self.texto(operacion::ORDEN, &e)
    }

    /// `que`: `pin::*`, con sus dos textos. `recordar` guarda cifrado el PIN que
    /// quede valiendo.
    pub fn pin(&self, modem: &str, que: u32, uno: &str, otro: &str, recordar: bool) -> R<()> {
        // Sin crecer al escribirlo, para que no queden copias.
        let mut e = Escritor(Vec::with_capacity(32 + modem.len() + uno.len() + otro.len()));
        e.texto(modem).u32(que).texto(uno).texto(otro).u32(u32::from(recordar));
        self.0.pedir_secreto(operacion::PIN, e)
    }

    pub fn conectar(&self, modem: &str, sesion: u8, apn: &Apn) -> R<String> {
        let mut e = Escritor::default();
        e.texto(modem).u32(u32::from(sesion));
        poner_apn(&mut e, apn);
        self.texto(operacion::CONECTAR, &e)
    }

    pub fn desconectar(&self, modem: &str, sesion: u8) -> R<()> {
        let mut e = Escritor::default();
        e.texto(modem).u32(u32::from(sesion));
        self.0.pedir(operacion::DESCONECTAR, &e, &[]).map(drop)
    }

    pub fn sms_listar(&self, modem: &str) -> R<Vec<Mensaje>> {
        let mut e = Escritor::default();
        e.texto(modem);
        let v = self.0.pedir(operacion::SMS_LISTAR, &e, &[])?;
        let mut l = v.lector();
        let mut lista = Vec::new();
        for _ in 0..cuantos(&mut l)? {
            let mut indices = Vec::new();
            for _ in 0..cuantos(&mut l)? {
                indices.push(l.u32()?);
            }
            lista.push(Mensaje { indices, numero: l.texto()?, fecha: l.texto()?, texto: l.texto()? });
        }
        Ok(lista)
    }

    pub fn sms_enviar(&self, modem: &str, numero: &str, texto: &str) -> R<String> {
        let mut e = Escritor::default();
        e.texto(modem).texto(numero).texto(texto);
        self.texto(operacion::SMS_ENVIAR, &e)
    }

    pub fn sms_borrar(&self, modem: &str, indices: &[u32]) -> R<()> {
        let mut e = Escritor::default();
        e.texto(modem).u32(indices.len() as u32);
        for i in indices {
            e.u32(*i);
        }
        self.0.pedir(operacion::SMS_BORRAR, &e, &[]).map(drop)
    }

    /// La eUICC del módem `modem`, para `esim` y `descarga`.
    pub fn tarjeta<'a>(&'a self, modem: &'a str) -> TarjetaRemota<'a> {
        TarjetaRemota { cliente: self, modem }
    }

    /// El fallo que se da cuando la familia no contesta nada.
    pub fn sin_modem() -> Fallo {
        Fallo::nuevo(Error::NoEncontrado, "no hay módems celulares")
    }
}

pub struct TarjetaRemota<'a> {
    cliente: &'a Cliente,
    modem: &'a str,
}

fn fallo(f: Fallo) -> ErrorModem {
    ErrorModem::rechazado(f.texto)
}

impl Tarjeta for TarjetaRemota<'_> {
    /// Siempre a la eUICC: el servicio no abre otra aplicación.
    fn canal_abrir(&mut self, _aid: &[u8]) -> Resultado<u8> {
        let mut e = Escritor::default();
        e.texto(self.modem);
        let v = self.cliente.0.pedir(operacion::ESIM_ABRIR, &e, &[]).map_err(fallo)?;
        let canal = v.lector().u32().map_err(|_| ErrorModem::formato("respuesta rota"))?;
        Ok(canal as u8)
    }

    fn apdu(&mut self, canal: u8, apdu: &[u8]) -> Resultado<Vec<u8>> {
        let mut e = Escritor::default();
        e.texto(self.modem).u32(u32::from(canal)).trozo(apdu);
        let v = self.cliente.0.pedir(operacion::ESIM_APDU, &e, &[]).map_err(fallo)?;
        let r = v.lector().trozo().map(<[u8]>::to_vec).map_err(|_| ErrorModem::formato("respuesta rota"))?;
        Ok(r)
    }

    fn canal_cerrar(&mut self, canal: u8) -> Resultado<()> {
        let mut e = Escritor::default();
        e.texto(self.modem).u32(u32::from(canal));
        self.cliente.0.pedir(operacion::ESIM_CERRAR, &e, &[]).map(drop).map_err(fallo)
    }
}
