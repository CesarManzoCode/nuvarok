//! Las direcciones de los equipos de red: `ipp://`, `ipps://`, `http://`,
//! `https://`, `lpd://`, `socket://` y `sane://`.

use alloc::format;
use alloc::string::{String, ToString};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Esquema {
    Ipp,
    Ipps,
    Http,
    Https,
    Lpd,
    Tubo,
    Sane,
}

impl Esquema {
    fn nombre(self) -> &'static str {
        match self {
            Esquema::Ipp => "ipp",
            Esquema::Ipps => "ipps",
            Esquema::Http => "http",
            Esquema::Https => "https",
            Esquema::Lpd => "lpd",
            Esquema::Tubo => "socket",
            Esquema::Sane => "sane",
        }
    }

    fn puerto(self) -> u16 {
        match self {
            Esquema::Ipp | Esquema::Ipps => 631,
            Esquema::Http => 80,
            Esquema::Https => 443,
            Esquema::Lpd => 515,
            Esquema::Tubo => 9100,
            Esquema::Sane => 6566,
        }
    }

    /// Si va sobre TLS.
    pub fn cifrado(self) -> bool {
        matches!(self, Esquema::Ipps | Esquema::Https)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Uri {
    pub esquema: Esquema,
    /// Nombre o dirección; una IPv6 sin corchetes, con su `%ámbito` si lo lleva.
    pub equipo: String,
    pub puerto: u16,
    /// Empieza por `/`.
    pub ruta: String,
}

impl Uri {
    pub fn nueva(esquema: Esquema, equipo: &str, puerto: u16, ruta: &str) -> Uri {
        let ruta = if ruta.starts_with('/') { ruta.to_string() } else { format!("/{}", ruta) };
        Uri { esquema, equipo: equipo.to_string(), puerto: if puerto == 0 { esquema.puerto() } else { puerto }, ruta }
    }

    pub fn leer(texto: &str) -> Result<Uri, String> {
        let mal = || format!("«{}» no es una dirección (ipp://equipo/ruta, ipps://, lpd://equipo/cola, socket://equipo:9100, sane://equipo/aparato)", texto);
        if texto.len() > 1024 || texto.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(mal());
        }
        let (esquema, resto) = texto.split_once("://").ok_or_else(mal)?;
        let esquema = match esquema {
            "ipp" => Esquema::Ipp,
            "ipps" => Esquema::Ipps,
            "http" => Esquema::Http,
            "https" => Esquema::Https,
            "lpd" => Esquema::Lpd,
            "socket" | "jetdirect" => Esquema::Tubo,
            "sane" => Esquema::Sane,
            _ => return Err(mal()),
        };
        let (autoridad, ruta) = match resto.find('/') {
            Some(i) => resto.split_at(i),
            None => (resto, "/"),
        };
        let (equipo, puerto) = if let Some(dentro) = autoridad.strip_prefix('[') {
            let (equipo, cola) = dentro.split_once(']').ok_or_else(mal)?;
            (equipo, cola.strip_prefix(':'))
        } else {
            match autoridad.rsplit_once(':') {
                Some((e, p)) => (e, Some(p)),
                None => (autoridad, None),
            }
        };
        if equipo.is_empty() {
            return Err(mal());
        }
        let puerto = match puerto {
            Some(p) => p.parse().map_err(|_| mal())?,
            None => 0,
        };
        Ok(Uri::nueva(esquema, equipo, puerto, ruta))
    }

    /// El `equipo[:puerto]` de la cabecera `Host`.
    pub fn autoridad(&self) -> String {
        // El ámbito de una dirección de enlace local no se manda.
        let equipo = self.equipo.split('%').next().unwrap_or(&self.equipo);
        if equipo.contains(':') { format!("[{}]:{}", equipo, self.puerto) } else { format!("{}:{}", equipo, self.puerto) }
    }

    pub fn texto(&self) -> String {
        format!("{}://{}{}", self.esquema.nombre(), self.autoridad(), self.ruta)
    }
}
