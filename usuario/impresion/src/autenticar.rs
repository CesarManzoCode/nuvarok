//! Usuario y clave ante un equipo: HTTP Basic (RFC 7617) y Digest (RFC 7616, con
//! MD5 o SHA-256) para IPP, eSCL y WSD, y el permiso de SANE por red.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use biblioteca as nv;

use crate::flujo::hexadecimal;

/// Lo que el usuario dio para un equipo.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Credencial {
    pub usuario: String,
    pub clave: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Resumen {
    Md5,
    Sha256,
}

impl Resumen {
    fn de(self, texto: &str) -> String {
        match self {
            Resumen::Md5 => hexadecimal(&cripto::md::md5(&[texto.as_bytes()])),
            Resumen::Sha256 => hexadecimal(&cripto::sha256::sha256(texto.as_bytes())),
        }
    }

    fn nombre(self) -> &'static str {
        match self {
            Resumen::Md5 => "MD5",
            Resumen::Sha256 => "SHA-256",
        }
    }
}

/// Lo que un equipo pidió al contestar 401.
#[derive(Clone)]
pub struct Reto {
    digest: Option<Digest>,
    /// Los pedidos ya hechos con este `nonce`.
    cuenta: u32,
}

#[derive(Clone)]
struct Digest {
    realm: String,
    nonce: String,
    opaque: Option<String>,
    resumen: Resumen,
    /// `algorithm=…-sess`.
    sesion: bool,
    qop_auth: bool,
    userhash: bool,
    /// Si el equipo nombró el algoritmo (entonces se le repite).
    nombrado: bool,
}

struct Trozo {
    esquema: String,
    parametros: Vec<(String, String)>,
}

/// Los retos de una cabecera `WWW-Authenticate`, que puede traer varios.
fn partir_retos(valor: &str) -> Vec<Trozo> {
    let mut retos: Vec<Trozo> = Vec::new();
    let mut c = valor.chars().peekable();
    while retos.len() < 8 {
        while c.peek().is_some_and(|&x| x == ',' || x.is_whitespace()) {
            c.next();
        }
        let mut palabra = String::new();
        while let Some(&x) = c.peek() {
            if x == ',' || x == '=' || x.is_whitespace() {
                break;
            }
            palabra.push(x);
            c.next();
        }
        if palabra.is_empty() {
            // Un `=` suelto u otra basura: se pasa.
            if c.next().is_none() {
                break;
            }
            continue;
        }
        while c.peek().is_some_and(|x| x.is_whitespace()) {
            c.next();
        }
        if c.peek() != Some(&'=') {
            retos.push(Trozo { esquema: palabra.to_ascii_lowercase(), parametros: Vec::new() });
            continue;
        }
        c.next();
        while c.peek().is_some_and(|x| x.is_whitespace()) {
            c.next();
        }
        let mut v = String::new();
        if c.peek() == Some(&'"') {
            c.next();
            while let Some(x) = c.next() {
                match x {
                    '"' => break,
                    '\\' => v.extend(c.next()),
                    x => v.push(x),
                }
            }
        } else {
            while let Some(&x) = c.peek() {
                if x == ',' || x.is_whitespace() {
                    break;
                }
                v.push(x);
                c.next();
            }
        }
        if let Some(r) = retos.last_mut()
            && r.parametros.len() < 32
        {
            r.parametros.push((palabra.to_ascii_lowercase(), v));
        }
    }
    retos
}

/// Lo que se lee de un 401: el mejor reto que se sabe contestar y si el equipo dice
/// que solo caducó el `nonce`.
pub fn leer_reto<'a>(cabeceras: impl Iterator<Item = &'a str>) -> Option<(Reto, bool)> {
    let mut mejor: Option<(u8, Reto, bool)> = None;
    for valor in cabeceras {
        for r in partir_retos(valor) {
            let p = |n: &str| r.parametros.iter().find(|(k, _)| k == n).map(|(_, v)| v.as_str());
            let (orden, reto, caducado) = match r.esquema.as_str() {
                "basic" => (1, Reto { digest: None, cuenta: 0 }, false),
                "digest" => {
                    let algoritmo = p("algorithm");
                    let en_mayusculas = algoritmo.unwrap_or("MD5").to_ascii_uppercase();
                    let (base, sesion) = match en_mayusculas.strip_suffix("-SESS") {
                        Some(b) => (b, true),
                        None => (en_mayusculas.as_str(), false),
                    };
                    let resumen = match base {
                        "MD5" => Resumen::Md5,
                        "SHA-256" => Resumen::Sha256,
                        _ => continue,
                    };
                    let (Some(realm), Some(nonce)) = (p("realm"), p("nonce")) else { continue };
                    let qop = p("qop");
                    let qop_auth = qop.is_some_and(|q| q.split(',').any(|x| x.trim().eq_ignore_ascii_case("auth")));
                    // Solo `auth-int` obliga a resumir el cuerpo antes de mandarlo.
                    if qop.is_some() && !qop_auth {
                        continue;
                    }
                    let digest = Digest {
                        realm: realm.to_string(),
                        nonce: nonce.to_string(),
                        opaque: p("opaque").map(String::from),
                        resumen,
                        sesion,
                        qop_auth,
                        userhash: p("userhash").is_some_and(|v| v.eq_ignore_ascii_case("true")),
                        nombrado: algoritmo.is_some(),
                    };
                    let caducado = p("stale").is_some_and(|v| v.eq_ignore_ascii_case("true"));
                    (if resumen == Resumen::Sha256 { 3 } else { 2 }, Reto { digest: Some(digest), cuenta: 0 }, caducado)
                }
                _ => continue,
            };
            if mejor.as_ref().is_none_or(|m| orden > m.0) {
                mejor = Some((orden, reto, caducado));
            }
        }
    }
    mejor.map(|(_, r, c)| (r, c))
}

/// Base 64 (RFC 4648, con relleno).
fn base64(datos: &[u8]) -> String {
    const LETRAS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for trozo in datos.chunks(3) {
        let mut v = 0u32;
        for i in 0..3 {
            v = v << 8 | u32::from(trozo.get(i).copied().unwrap_or(0));
        }
        for i in 0..4 {
            if i <= trozo.len() {
                s.push(char::from(LETRAS.get((v >> (18 - 6 * i)) as usize & 63).copied().unwrap_or(b'A')));
            } else {
                s.push('=');
            }
        }
    }
    s
}

/// Para una cadena entre comillas.
fn entre_comillas(t: &str) -> String {
    t.replace('\\', "\\\\").replace('"', "\\\"").chars().filter(|c| !c.is_control()).collect()
}

impl Reto {
    /// El valor de la cabecera `Authorization` para un pedido.
    pub fn autorizacion(&mut self, c: &Credencial, metodo: &str, ruta: &str) -> Result<String, String> {
        let Some(d) = &self.digest else {
            if c.usuario.contains(':') {
                return Err(String::from("un usuario con «:» no se puede mandar con HTTP Basic"));
            }
            return Ok(format!("Basic {}", base64(format!("{}:{}", c.usuario, c.clave).as_bytes())));
        };
        self.cuenta = self.cuenta.wrapping_add(1).max(1);
        let mut azar = [0u8; 16];
        nv::llamada::azar_obtener(&mut azar).map_err(|e| format!("el sistema no da azar: {}", e.nombre()))?;
        let cnonce = hexadecimal(&azar);
        let nc = format!("{:08x}", self.cuenta);
        let h = |t: String| d.resumen.de(&t);
        let mut a1 = h(format!("{}:{}:{}", c.usuario, d.realm, c.clave));
        if d.sesion {
            a1 = h(format!("{}:{}:{}", a1, d.nonce, cnonce));
        }
        let a2 = h(format!("{}:{}", metodo, ruta));
        let respuesta = if d.qop_auth {
            h(format!("{}:{}:{}:{}:auth:{}", a1, d.nonce, nc, cnonce, a2))
        } else {
            h(format!("{}:{}:{}", a1, d.nonce, a2))
        };
        let usuario = if d.userhash { h(format!("{}:{}", c.usuario, d.realm)) } else { c.usuario.clone() };
        let mut s = format!(
            "Digest username=\"{}\", realm=\"{}\", nonce=\"{}\", uri=\"{}\", response=\"{}\"",
            entre_comillas(&usuario),
            entre_comillas(&d.realm),
            entre_comillas(&d.nonce),
            entre_comillas(ruta),
            respuesta
        );
        if d.nombrado {
            s.push_str(&format!(", algorithm={}{}", d.resumen.nombre(), if d.sesion { "-sess" } else { "" }));
        }
        if d.qop_auth || d.sesion {
            s.push_str(&format!(", cnonce=\"{}\"", cnonce));
        }
        if d.qop_auth {
            s.push_str(&format!(", qop=auth, nc={}", nc));
        }
        if let Some(o) = &d.opaque {
            s.push_str(&format!(", opaque=\"{}\"", entre_comillas(o)));
        }
        if d.userhash {
            s.push_str(", userhash=true");
        }
        Ok(s)
    }
}

/// Lo que se manda como clave a un servidor SANE que pidió `recurso`. Si el recurso
/// trae `$MD5$` seguido de una cadena al azar, se manda el MD5 de esa cadena y la
/// clave; si no, el protocolo solo admite la clave tal cual.
pub fn clave_sane(recurso: &str, clave: &str) -> String {
    match recurso.split_once("$MD5$") {
        Some((_, azar)) => {
            // Como `saned`: a lo sumo 128 bytes de la cadena al azar, en ISO 8859-1.
            let mut b: Vec<u8> = azar.chars().take(128).map(|c| u8::try_from(u32::from(c)).unwrap_or(b'?')).collect();
            b.extend_from_slice(clave.as_bytes());
            format!("$MD5${}", hexadecimal(&cripto::md::md5(&[&b])))
        }
        None => String::from(clave),
    }
}
