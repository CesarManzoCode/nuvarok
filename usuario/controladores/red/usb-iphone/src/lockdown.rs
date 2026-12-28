//! El emparejamiento con `lockdownd` (puerto 62078): pide la clave pública del
//! teléfono, arma el registro de emparejamiento y pide `Pair` hasta que el
//! usuario acepta en la pantalla. De lo emparejado se guardan los dos
//! identificadores del equipo; con ellos `StartSession` dice si el teléfono
//! todavía confía, sin preguntar nada.

use alloc::vec::Vec;

use biblioteca::llamada::azar_obtener;
use red_usb::preludio::*;

use crate::cert::{self, Para, base64};
use crate::mux::{Canales, Conexion, Mux};
use crate::rsa::Clave;

const PUERTO: u16 = 62078;
const RESPUESTA_MAXIMA: usize = 64 * 1024;

pub enum Paso {
    Hecho,
    /// El teléfono ya no conoce lo guardado: se borra y se empareja de nuevo.
    Rechazado,
    /// Falta algo del usuario; dice qué.
    Espera(&'static str),
    Negado,
}

/// Con lo que el teléfono reconoce a este equipo.
#[derive(Clone)]
pub struct Identidad {
    equipo: String,
    sistema: String,
}

impl Identidad {
    pub fn bytes(&self) -> Vec<u8> {
        format!("{}\n{}\n", self.equipo, self.sistema).into_bytes()
    }

    /// Solo dos identificadores bien formados: van dentro del plist.
    pub fn leer(datos: &[u8]) -> Option<Identidad> {
        let valido = |t: &&str| t.len() == 36 && t.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-');
        let mut l = core::str::from_utf8(datos).ok()?.lines();
        let equipo = String::from(l.next().filter(valido)?);
        let sistema = String::from(l.next().filter(valido)?);
        Some(Identidad { equipo, sistema })
    }
}

/// Lo que viaja en el pedido `Pair`, ya en base64.
struct Registro {
    telefono: String,
    equipo: String,
    raiz: String,
    id_equipo: String,
    id_sistema: String,
}

pub struct Emparejador {
    canales: Canales,
    sesion: Option<(Mux, Conexion)>,
    registro: Option<Registro>,
    /// Lo guardado de un emparejamiento anterior.
    conocida: Option<Identidad>,
}

fn uuid() -> Result<String, Fallo> {
    let mut b = [0u8; 16];
    azar_obtener(&mut b).map_err(|e| Fallo::sistema("pedir azar para un identificador", e))?;
    b[6] = b[6] & 0x0f | 0x40;
    b[8] = b[8] & 0x3f | 0x80;
    let mut s = String::new();
    for (i, x) in b.iter().enumerate() {
        if matches!(i, 4 | 6 | 8 | 10) {
            s.push('-');
        }
        s.push_str(&format!("{:02X}", x));
    }
    Ok(s)
}

/// El texto entre `<etiqueta>` y su cierre que sigue a `<key>clave</key>`.
fn valor<'a>(xml: &'a str, clave: &str, etiqueta: &str) -> Option<&'a str> {
    let (_, resto) = xml.split_once(&format!("<key>{}</key>", clave))?;
    let resto = resto.trim_start().strip_prefix(&format!("<{}>", etiqueta))?;
    resto.split_once(&format!("</{}>", etiqueta)).map(|(v, _)| v)
}

fn plist(cuerpo: &str) -> Vec<u8> {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\">\n<dict>\n\
         <key>Label</key><string>nuvarok</string>\n{}</dict>\n</plist>\n",
        cuerpo
    )
    .into_bytes()
}

impl Emparejador {
    pub fn nuevo(canales: Canales) -> Emparejador {
        Emparejador { canales, sesion: None, registro: None, conocida: None }
    }

    pub fn conocer(&mut self, identidad: Identidad) {
        self.conocida = Some(identidad);
        self.sesion = None;
    }

    /// La identidad del emparejamiento que se acaba de aceptar.
    pub fn identidad(&self) -> Option<Identidad> {
        self.conocida
            .clone()
            .or_else(|| self.registro.as_ref().map(|r| Identidad { equipo: r.id_equipo.clone(), sistema: r.id_sistema.clone() }))
    }

    /// `StartSession` con lo guardado. No se sigue con TLS: basta saber que el
    /// teléfono lo reconoce, y la conexión se cierra.
    fn comprobar(&mut self, usb: &Usb, id: &Identidad) -> Result<Paso, Fallo> {
        let cuerpo = format!(
            "<key>HostID</key><string>{}</string>\n<key>Request</key><string>StartSession</string>\n\
             <key>SystemBUID</key><string>{}</string>\n",
            id.equipo, id.sistema
        );
        let r = self.pedir(usb, &cuerpo)?;
        self.sesion = None;
        match valor(&r, "Error", "string") {
            None if valor(&r, "Request", "string") == Some("StartSession") => Ok(Paso::Hecho),
            Some("InvalidHostID" | "MissingHostID" | "InvalidPairRecord") => {
                self.conocida = None;
                Ok(Paso::Rechazado)
            }
            Some("PasswordProtected") => Ok(Paso::Espera("desbloquee el iPhone")),
            otro => Err(Fallo::protocolo(format!(
                "lockdownd no abrió la sesión: {}",
                otro.unwrap_or("respuesta sin «StartSession»")
            ))),
        }
    }

    /// Tras suspender hay que abrir de nuevo; el registro se conserva.
    pub fn olvidar_sesion(&mut self) {
        self.sesion = None;
    }

    /// Cada mensaje va precedido de su largo en orden de red.
    fn pedir(&mut self, usb: &Usb, cuerpo: &str) -> Result<String, Fallo> {
        if self.sesion.is_none() {
            let mut m = Mux::abrir(usb, self.canales)?;
            let c = m.conectar(usb, PUERTO)?;
            self.sesion = Some((m, c));
        }
        let Some((m, c)) = self.sesion.as_mut() else { return Err(Fallo::protocolo("sin sesión de usbmux")) };
        let xml = plist(cuerpo);
        let mut p = Vec::from((xml.len() as u32).to_be_bytes());
        p.extend(xml);
        m.mandar(usb, c, &p)?;
        let l = m.tomar(usb, c, 4)?;
        let largo = l.first_chunk().map_or(0, |l| u32::from_be_bytes(*l) as usize);
        if largo > RESPUESTA_MAXIMA {
            return Err(Fallo::protocolo(format!("lockdownd anuncia una respuesta de {} bytes", largo)));
        }
        let r = m.tomar(usb, c, largo)?;
        String::from_utf8(r).map_err(|_| Fallo::protocolo("lockdownd contestó algo que no es un plist en texto"))
    }

    fn registrar(&mut self, usb: &Usb) -> Result<Registro, Fallo> {
        let r = self.pedir(usb, "<key>Request</key><string>GetValue</string>\n<key>Key</key><string>DevicePublicKey</string>\n")?;
        let publica = valor(&r, "Value", "data")
            .and_then(|d| cert::publica_de_pem(&cert::de_base64(d.as_bytes())))
            .ok_or_else(|| {
                Fallo::protocolo(format!("el teléfono no dio su clave pública: {}", valor(&r, "Error", "string").unwrap_or("sin motivo")))
            })?;
        let (raiz, equipo) = (Clave::generar()?, Clave::generar()?);
        let envuelto = |para, publica: &[u8]| base64(&cert::pem(&cert::certificado(para, publica, &raiz)));
        Ok(Registro {
            telefono: envuelto(Para::Telefono, &publica),
            equipo: envuelto(Para::Equipo, &equipo.publica_der()),
            raiz: envuelto(Para::Raiz, &raiz.publica_der()),
            id_equipo: uuid()?,
            id_sistema: uuid()?,
        })
    }

    fn intentar(&mut self, usb: &Usb) -> Result<Paso, Fallo> {
        if let Some(id) = self.conocida.clone() {
            return self.comprobar(usb, &id);
        }
        if self.registro.is_none() {
            self.registro = Some(self.registrar(usb)?);
        }
        let Some(g) = &self.registro else { return Err(Fallo::protocolo("sin registro de emparejamiento")) };
        let cuerpo = format!(
            "<key>PairRecord</key>\n<dict>\n<key>DeviceCertificate</key><data>{}</data>\n\
             <key>HostCertificate</key><data>{}</data>\n<key>HostID</key><string>{}</string>\n\
             <key>RootCertificate</key><data>{}</data>\n<key>SystemBUID</key><string>{}</string>\n</dict>\n\
             <key>Request</key><string>Pair</string>\n<key>ProtocolVersion</key><string>2</string>\n\
             <key>PairingOptions</key>\n<dict>\n<key>ExtendedPairingErrors</key><true/>\n</dict>\n",
            g.telefono, g.equipo, g.id_equipo, g.raiz, g.id_sistema
        );
        let r = self.pedir(usb, &cuerpo)?;
        match valor(&r, "Error", "string") {
            None if valor(&r, "Request", "string") == Some("Pair") => Ok(Paso::Hecho),
            Some("PairingDialogResponsePending") => Ok(Paso::Espera("toque «Confiar» en el iPhone y escriba su código")),
            Some("PasswordProtected") => Ok(Paso::Espera("desbloquee el iPhone")),
            Some("UserDeniedPairing") => Ok(Paso::Negado),
            otro => Err(Fallo::protocolo(format!("lockdownd rechazó el emparejamiento: {}", otro.unwrap_or("respuesta sin «Pair»")))),
        }
    }

    /// Un intento de emparejar. Si la conexión falla, la próxima abre otra.
    pub fn paso(&mut self, usb: &Usb) -> Result<Paso, Fallo> {
        let r = self.intentar(usb);
        if r.is_err() {
            self.sesion = None;
        }
        r
    }
}
