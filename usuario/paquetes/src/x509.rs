//! Certificados X.509 (RFC 5280) y la cadena desde el de un servidor hasta una
//! raíz de las que da quien llama: firmas, fechas, nombre, usos, largo de la
//! ruta y restricciones de nombres. No consulta listas de revocación ni OCSP.

pub(crate) mod der;
pub(crate) mod nombre;

use alloc::vec::Vec;

use cripto::ec::{self, Curva};
use cripto::hash::Hash;
use cripto::{ed25519, rsa};

use self::der::Der;
use crate::base64;

/// Certificados intermedios que se admiten en una ruta.
const PROFUNDIDAD: usize = 8;
/// Firmas que se comprueban como mucho al buscar la ruta.
const INTENTOS: u32 = 64;

const OID_RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01];
const OID_RSA_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0b];
const OID_RSA_SHA384: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0c];
const OID_RSA_SHA512: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0d];
const OID_PSS: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x0a];
const OID_MGF1: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x08];
const OID_EC: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
const OID_P256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
const OID_P384: &[u8] = &[0x2b, 0x81, 0x04, 0x00, 0x22];
const OID_ECDSA_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02];
const OID_ECDSA_SHA384: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x03];
const OID_ECDSA_SHA512: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x04];
const OID_ED25519: &[u8] = &[0x2b, 0x65, 0x70];
const OID_SHA256: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01];
const OID_SHA384: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x02];
const OID_SHA512: &[u8] = &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x03];
const OID_SERVIDOR: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01];
const OID_CUALQUIER_USO: &[u8] = &[0x55, 0x1d, 0x25, 0x00];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorCert {
    Formato,
    /// El certificado del servidor no es para este nombre.
    Nombre,
    /// Caducado o todavía sin valer.
    Fecha,
    /// No se llega a ninguna raíz con firmas buenas.
    Desconocido,
    /// El certificado no es para lo que se está usando.
    Uso,
    /// Exige algo (una extensión crítica) que no se entiende.
    Exigencia,
    /// Una restricción de nombres de la autoridad lo prohíbe.
    Restriccion,
}

impl core::fmt::Display for ErrorCert {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            ErrorCert::Formato => "certificado mal formado",
            ErrorCert::Nombre => "el certificado no es para este nombre",
            ErrorCert::Fecha => "el certificado caducó o todavía no vale (¿el reloj está mal?)",
            ErrorCert::Desconocido => "el certificado no lo avala ninguna raíz de confianza",
            ErrorCert::Uso => "el certificado no es para identificar un servidor",
            ErrorCert::Exigencia => "el certificado exige algo que no se entiende",
            ErrorCert::Restriccion => "la autoridad no puede avalar ese nombre",
        })
    }
}

#[derive(Clone)]
pub(crate) enum ClavePublica {
    Rsa(rsa::Publica),
    Ec(Curva, Vec<u8>),
    Ed25519(Vec<u8>),
    Otra,
}

#[derive(Clone, Copy)]
pub(crate) enum Esquema {
    Pkcs1(Hash),
    /// Con la sal de tantos bytes.
    Pss(Hash, usize),
    Ecdsa(Hash),
    Ed25519,
    Otro,
}

impl ClavePublica {
    /// Si `firma` de `mensaje` con ese esquema es de esta clave.
    pub fn verificar(&self, esquema: Esquema, mensaje: &[u8], firma: &[u8]) -> bool {
        match (self, esquema) {
            (ClavePublica::Rsa(p), Esquema::Pkcs1(h)) => p.verificar_pkcs1(h, &h.resumir(&[mensaje]), firma),
            (ClavePublica::Rsa(p), Esquema::Pss(h, sal)) => p.verificar_pss(h, sal, &h.resumir(&[mensaje]), firma),
            (ClavePublica::Ec(curva, punto), Esquema::Ecdsa(h)) => {
                let partes = || {
                    let mut d = Der(firma);
                    let mut s = d.secuencia()?;
                    let par = (s.natural()?, s.natural()?);
                    (d.vacio() && s.vacio()).then_some(par)
                };
                partes().is_some_and(|(r, s)| ec::verificar(*curva, punto, &h.resumir(&[mensaje]), r, s))
            }
            (ClavePublica::Ed25519(p), Esquema::Ed25519) => ed25519::verificar(p, mensaje, firma),
            _ => false,
        }
    }
}

fn resumen_de(oid: &[u8]) -> Option<Hash> {
    match oid {
        OID_SHA256 => Some(Hash::Sha256),
        OID_SHA384 => Some(Hash::Sha384),
        OID_SHA512 => Some(Hash::Sha512),
        _ => None,
    }
}

/// Los parámetros de RSASSA-PSS: el resumen, MGF1 con el mismo y la sal.
fn pss(mut d: Der<'_>) -> Option<Esquema> {
    let mut p = d.secuencia()?;
    let mut h = Der(p.opcional(0xa0)??).secuencia()?;
    let h = resumen_de(h.esperar(der::OID)?)?;
    let mut mgf = Der(p.opcional(0xa1)??).secuencia()?;
    if mgf.esperar(der::OID)? != OID_MGF1 {
        return None;
    }
    if resumen_de(mgf.secuencia()?.esperar(der::OID)?)? != h {
        return None;
    }
    let sal = match p.opcional(0xa2)? {
        Some(s) => Der(s).natural()?.iter().try_fold(0usize, |a, &b| (a < 1024).then(|| (a << 8) | usize::from(b)))?,
        None => 20,
    };
    Some(Esquema::Pss(h, sal))
}

fn esquema(mut d: Der<'_>) -> Option<Esquema> {
    let oid = d.esperar(der::OID)?;
    Some(match oid {
        OID_RSA_SHA256 => Esquema::Pkcs1(Hash::Sha256),
        OID_RSA_SHA384 => Esquema::Pkcs1(Hash::Sha384),
        OID_RSA_SHA512 => Esquema::Pkcs1(Hash::Sha512),
        OID_PSS => pss(d).unwrap_or(Esquema::Otro),
        OID_ECDSA_SHA256 => Esquema::Ecdsa(Hash::Sha256),
        OID_ECDSA_SHA384 => Esquema::Ecdsa(Hash::Sha384),
        OID_ECDSA_SHA512 => Esquema::Ecdsa(Hash::Sha512),
        OID_ED25519 => Esquema::Ed25519,
        _ => Esquema::Otro,
    })
}

fn clave_publica(mut spki: Der<'_>) -> Option<ClavePublica> {
    let mut alg = spki.secuencia()?;
    let oid = alg.esperar(der::OID)?;
    let bits = spki.bits()?;
    Some(match oid {
        OID_RSA => {
            let mut s = Der(bits).secuencia()?;
            let (n, e) = (s.natural()?, s.natural()?);
            match rsa::Publica::nueva(n, e) {
                Some(p) if p.bits() >= 2048 => ClavePublica::Rsa(p),
                _ => ClavePublica::Otra,
            }
        }
        OID_EC => match alg.esperar(der::OID)? {
            OID_P256 => ClavePublica::Ec(Curva::P256, bits.to_vec()),
            OID_P384 => ClavePublica::Ec(Curva::P384, bits.to_vec()),
            _ => ClavePublica::Otra,
        },
        OID_ED25519 => ClavePublica::Ed25519(bits.to_vec()),
        _ => ClavePublica::Otra,
    })
}

/// Segundos Unix de un `UTCTime` o `GeneralizedTime`.
fn fecha(etiqueta: u8, d: &[u8]) -> Option<u64> {
    let d = d.strip_suffix(b"Z")?;
    let cifras = |d: &[u8]| {
        d.iter().try_fold(0u64, |a, &c| c.is_ascii_digit().then(|| a * 10 + u64::from(c - b'0')))
    };
    let (anio, resto) = match (etiqueta, d.len()) {
        (0x17, 12) => {
            let a = cifras(&d[..2])?;
            (if a >= 50 { 1900 + a } else { 2000 + a }, &d[2..])
        }
        (0x18, 14) => (cifras(&d[..4])?, &d[4..]),
        _ => return None,
    };
    let campo = |i: usize| cifras(&resto[2 * i..2 * i + 2]);
    let (mes, dia, hora, minuto, segundo) = (campo(0)?, campo(1)?, campo(2)?, campo(3)?, campo(4)?);
    if !(1..=12).contains(&mes) || !(1..=31).contains(&dia) || hora > 23 || minuto > 59 || segundo > 60 {
        return None;
    }
    // Antes de 1970 se toma como el principio de los tiempos.
    if anio < 1970 {
        return Some(0);
    }
    // Días desde 1970 contando los años desde marzo.
    let a = if mes <= 2 { anio - 1 } else { anio };
    let era = a / 400;
    let de_era = a - era * 400;
    let del_anio = (153 * ((mes + 9) % 12) + 2) / 5 + dia - 1;
    let dias = era * 146_097 + de_era * 365 + de_era / 4 - de_era / 100 + del_anio - 719_468;
    Some(dias * 86_400 + hora * 3600 + minuto * 60 + segundo)
}

#[derive(Clone)]
pub(crate) struct Certificado {
    /// Lo firmado, con su cabecera.
    tbs: Vec<u8>,
    esquema: Esquema,
    firma: Vec<u8>,
    emisor: Vec<u8>,
    sujeto: Vec<u8>,
    desde: u64,
    hasta: u64,
    pub publica: ClavePublica,
    es_ca: bool,
    largo_ruta: Option<u32>,
    /// El primer byte de `keyUsage`.
    uso: Option<u8>,
    /// Si tiene `extKeyUsage`: si admite identificar un servidor.
    para_servidor: Option<bool>,
    dns: Vec<Vec<u8>>,
    direcciones: Vec<Vec<u8>>,
    restricciones: Vec<nombre::Restriccion>,
    exige: bool,
}

/// El bit de `keyUsage` para firmar y el de firmar certificados.
const USO_FIRMAR: u8 = 0x80;
const USO_CERTIFICAR: u8 = 0x04;

impl Certificado {
    pub fn leer(datos: &[u8]) -> Result<Certificado, ErrorCert> {
        Certificado::leer_der(datos).ok_or(ErrorCert::Formato)
    }

    fn leer_der(datos: &[u8]) -> Option<Certificado> {
        if datos.len() > 1 << 16 {
            return None;
        }
        let mut todo = Der(datos);
        let mut cert = todo.secuencia()?;
        let tbs = cert.siguiente()?;
        let algoritmo = cert.esperar(der::SECUENCIA)?;
        let firma = cert.bits()?;
        if !todo.vacio() || !cert.vacio() || tbs.etiqueta != der::SECUENCIA {
            return None;
        }
        let mut t = Der(tbs.contenido);
        let version = t.opcional(0xa0)?;
        t.esperar(der::ENTERO)?;
        if t.esperar(der::SECUENCIA)? != algoritmo {
            return None;
        }
        let emisor = t.esperar(der::SECUENCIA)?;
        let mut validez = t.secuencia()?;
        let a = validez.siguiente()?;
        let b = validez.siguiente()?;
        let sujeto = t.esperar(der::SECUENCIA)?;
        let spki = t.secuencia()?;
        let mut c = Certificado {
            tbs: tbs.entero.to_vec(),
            esquema: esquema(Der(algoritmo))?,
            firma: firma.to_vec(),
            emisor: emisor.to_vec(),
            sujeto: sujeto.to_vec(),
            desde: fecha(a.etiqueta, a.contenido)?,
            hasta: fecha(b.etiqueta, b.contenido)?,
            publica: clave_publica(spki)?,
            es_ca: false,
            largo_ruta: None,
            uso: None,
            para_servidor: None,
            dns: Vec::new(),
            direcciones: Vec::new(),
            restricciones: Vec::new(),
            exige: false,
        };
        while !t.vacio() {
            let v = t.siguiente()?;
            // Los identificadores únicos (1 y 2) no interesan.
            if v.etiqueta != 0xa3 {
                continue;
            }
            version?;
            let mut lista = Der(v.contenido).secuencia()?;
            while !lista.vacio() {
                let mut e = lista.secuencia()?;
                let oid = e.esperar(der::OID)?;
                let critica = e.opcional(der::BOOLEANO)?.is_some_and(|v| v != [0]);
                let valor = e.esperar(der::OCTETOS)?;
                c.extension(oid, critica, Der(valor))?;
            }
        }
        Some(c)
    }

    fn extension(&mut self, oid: &[u8], critica: bool, mut d: Der<'_>) -> Option<()> {
        match oid {
            // basicConstraints
            [0x55, 0x1d, 0x13] => {
                let mut s = d.secuencia()?;
                self.es_ca = s.opcional(der::BOOLEANO)?.is_some_and(|v| v != [0]);
                if !s.vacio() {
                    let n = s.natural()?.iter().try_fold(0u32, |a, &b| a.checked_mul(256)?.checked_add(u32::from(b)))?;
                    self.largo_ruta = Some(n);
                }
            }
            // keyUsage
            [0x55, 0x1d, 0x0f] => self.uso = Some(*d.esperar(der::BITS)?.get(1)?),
            // extKeyUsage
            [0x55, 0x1d, 0x25] => {
                let mut s = d.secuencia()?;
                let mut servidor = false;
                while !s.vacio() {
                    let u = s.esperar(der::OID)?;
                    servidor |= u == OID_SERVIDOR || u == OID_CUALQUIER_USO;
                }
                self.para_servidor = Some(servidor);
            }
            // subjectAltName
            [0x55, 0x1d, 0x11] => {
                let mut s = d.secuencia()?;
                while !s.vacio() {
                    let v = s.siguiente()?;
                    match v.etiqueta {
                        0x82 => self.dns.push(v.contenido.to_ascii_lowercase()),
                        0x87 => self.direcciones.push(v.contenido.to_vec()),
                        _ => {}
                    }
                }
            }
            // nameConstraints
            [0x55, 0x1d, 0x1e] => self.restricciones = nombre::restricciones(d)?,
            // Identificadores de claves, políticas y puntos de distribución:
            // no cambian nada de lo que aquí se comprueba.
            [0x55, 0x1d, 0x0e | 0x1f | 0x20 | 0x21 | 0x23 | 0x24 | 0x36] => {}
            _ => self.exige |= critica,
        }
        Some(())
    }

    fn en_fecha(&self, ahora: u64) -> bool {
        (self.desde..=self.hasta).contains(&ahora)
    }

    fn firmado_por(&self, emisor: &Certificado) -> bool {
        emisor.publica.verificar(self.esquema, &self.tbs, &self.firma)
    }

    /// Lo que se le pide a una autoridad que va en la ruta.
    fn puede_certificar(&self, debajo: u32, ahora: u64) -> Result<(), ErrorCert> {
        if !self.en_fecha(ahora) {
            return Err(ErrorCert::Fecha);
        }
        if self.exige {
            return Err(ErrorCert::Exigencia);
        }
        if self.uso.is_some_and(|u| u & USO_CERTIFICAR == 0)
            || self.para_servidor == Some(false)
            || self.largo_ruta.is_some_and(|n| debajo > n)
        {
            return Err(ErrorCert::Uso);
        }
        Ok(())
    }
}

/// Las raíces en las que se confía.
#[derive(Clone, Default)]
pub struct Raices {
    lista: Vec<Certificado>,
}

impl Raices {
    pub fn nuevas() -> Raices {
        Raices::default()
    }

    pub fn cuantas(&self) -> usize {
        self.lista.len()
    }

    pub fn agregar_der(&mut self, der: &[u8]) -> Result<(), ErrorCert> {
        self.lista.push(Certificado::leer(der)?);
        Ok(())
    }

    /// Un archivo PEM con los certificados que sea (como el de
    /// `ca-certificates`); devuelve cuántos se pudieron leer.
    pub fn agregar_pem(&mut self, pem: &[u8]) -> usize {
        let antes = self.lista.len();
        let mut b64: Option<Vec<u8>> = None;
        for linea in pem.split(|&c| c == b'\n') {
            let linea = linea.trim_ascii();
            if linea == b"-----BEGIN CERTIFICATE-----" {
                b64 = Some(Vec::new());
            } else if linea == b"-----END CERTIFICATE-----" {
                let mut der = Vec::new();
                if let Some(b) = b64.take() {
                    if base64::decodificar(&b, &mut der).is_some() {
                        // Una raíz que no se entiende solo deja de estar.
                        let _ = self.agregar_der(&der);
                    }
                }
            } else if let Some(b) = &mut b64 {
                b.extend_from_slice(linea);
            }
        }
        self.lista.len() - antes
    }
}

struct Busqueda<'a> {
    raices: &'a Raices,
    intermedios: &'a [Certificado],
    hoja: &'a Certificado,
    ahora: u64,
    intentos: u32,
}

impl Busqueda<'_> {
    /// Busca quién avala a `cert`. `ruta` son los intermedios ya usados.
    fn subir(&mut self, cert: &Certificado, ruta: &mut Vec<usize>) -> Result<(), ErrorCert> {
        let mut motivo = ErrorCert::Desconocido;
        let (raices, intermedios) = (self.raices, self.intermedios);
        // Los propios emisores no cuentan para el largo de la ruta.
        let debajo = ruta.iter().filter(|&&i| intermedios.get(i).is_some_and(|c| c.sujeto != c.emisor)).count() as u32;
        for raiz in raices.lista.iter().filter(|r| r.sujeto == cert.emisor) {
            if self.intentos == 0 {
                return Err(motivo);
            }
            self.intentos -= 1;
            if !cert.firmado_por(raiz) {
                continue;
            }
            match raiz.puede_certificar(debajo, self.ahora).and_then(|()| nombre::permite(&raiz.restricciones, self.hoja)) {
                Ok(()) => return Ok(()),
                Err(e) => motivo = e,
            }
        }
        if ruta.len() >= PROFUNDIDAD {
            return Err(motivo);
        }
        for (i, c) in intermedios.iter().enumerate() {
            if c.sujeto != cert.emisor || ruta.contains(&i) || !c.es_ca {
                continue;
            }
            if self.intentos == 0 {
                break;
            }
            self.intentos -= 1;
            if !cert.firmado_por(c) {
                continue;
            }
            if let Err(e) = c.puede_certificar(debajo, self.ahora).and_then(|()| nombre::permite(&c.restricciones, self.hoja)) {
                motivo = e;
                continue;
            }
            ruta.push(i);
            let r = self.subir(c, ruta);
            ruta.pop();
            match r {
                Ok(()) => return Ok(()),
                Err(ErrorCert::Desconocido) => {}
                Err(e) => motivo = e,
            }
        }
        Err(motivo)
    }
}

/// Comprueba la cadena que mandó un servidor (el suyo primero) para `nombre`
/// en `ahora`; devuelve la clave pública del servidor.
pub(crate) fn verificar_cadena(
    cadena: &[Certificado],
    raices: &Raices,
    nombre_pedido: &str,
    ahora: u64,
) -> Result<ClavePublica, ErrorCert> {
    comprobar_cadena(cadena, raices, Some(nombre_pedido), ahora)
}

/// Como `verificar_cadena` para un servidor del que no se sabe el nombre
/// (802.1X con solo la autoridad): basta con que lo avale una de las raíces.
pub(crate) fn verificar_sin_nombre(cadena: &[Certificado], raices: &Raices, ahora: u64) -> Result<ClavePublica, ErrorCert> {
    comprobar_cadena(cadena, raices, None, ahora)
}

fn comprobar_cadena(
    cadena: &[Certificado],
    raices: &Raices,
    nombre_pedido: Option<&str>,
    ahora: u64,
) -> Result<ClavePublica, ErrorCert> {
    let (hoja, intermedios) = cadena.split_first().ok_or(ErrorCert::Formato)?;
    if !hoja.en_fecha(ahora) {
        return Err(ErrorCert::Fecha);
    }
    if hoja.exige {
        return Err(ErrorCert::Exigencia);
    }
    if hoja.para_servidor == Some(false) || hoja.uso.is_some_and(|u| u & USO_FIRMAR == 0) {
        return Err(ErrorCert::Uso);
    }
    if nombre_pedido.is_some_and(|n| !nombre::coincide(hoja, n)) {
        return Err(ErrorCert::Nombre);
    }
    let mut b = Busqueda { raices, intermedios, hoja, ahora, intentos: INTENTOS };
    b.subir(hoja, &mut Vec::new())?;
    Ok(hoja.publica.clone())
}
