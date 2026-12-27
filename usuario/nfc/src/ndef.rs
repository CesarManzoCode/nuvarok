//! Los mensajes NDEF (NFC Forum) y el TLV en que los guardan las etiquetas.

use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;

/// Qué dice el nombre del tipo (TNF).
pub mod tnf {
    pub const VACIO: u8 = 0;
    pub const CONOCIDO: u8 = 1;
    pub const MIME: u8 = 2;
    pub const URI: u8 = 3;
    pub const EXTERNO: u8 = 4;
    pub const DESCONOCIDO: u8 = 5;
}

const MB: u8 = 0x80;
const ME: u8 = 0x40;
const CF: u8 = 0x20;
const SR: u8 = 0x10;
const IL: u8 = 0x08;

/// Los prefijos de los registros «U», por su código.
const PREFIJOS: [&str; 36] = [
    "",
    "http://www.",
    "https://www.",
    "http://",
    "https://",
    "tel:",
    "mailto:",
    "ftp://anonymous:anonymous@",
    "ftp://ftp.",
    "ftps://",
    "sftp://",
    "smb://",
    "nfs://",
    "ftp://",
    "dav://",
    "news:",
    "telnet://",
    "imap:",
    "rstp://",
    "urn:",
    "pop:",
    "sip:",
    "sips:",
    "tftp:",
    "btspp://",
    "btl2cap://",
    "btgoep://",
    "tcpobex://",
    "irdaobex://",
    "file://",
    "urn:epc:id:",
    "urn:epc:tag:",
    "urn:epc:pat:",
    "urn:epc:raw:",
    "urn:epc:",
    "urn:nfc:",
];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Registro {
    pub tnf: u8,
    pub tipo: Vec<u8>,
    pub id: Vec<u8>,
    pub datos: Vec<u8>,
}

impl Registro {
    /// Un texto con su idioma (`es`), en UTF-8.
    pub fn texto(idioma: &str, texto: &str) -> Registro {
        let idioma = &idioma.as_bytes()[..idioma.len().min(63)];
        let mut datos = Vec::with_capacity(1 + idioma.len() + texto.len());
        datos.push(idioma.len() as u8);
        datos.extend_from_slice(idioma);
        datos.extend_from_slice(texto.as_bytes());
        Registro { tnf: tnf::CONOCIDO, tipo: alloc::vec![b'T'], id: Vec::new(), datos }
    }

    pub fn uri(uri: &str) -> Registro {
        // El prefijo más largo que encaje.
        let (codigo, prefijo) = PREFIJOS
            .iter()
            .enumerate()
            .skip(1)
            .filter(|(_, p)| uri.starts_with(*p))
            .max_by_key(|(_, p)| p.len())
            .map_or((0, ""), |(i, p)| (i, *p));
        let mut datos = alloc::vec![codigo as u8];
        datos.extend_from_slice(&uri.as_bytes()[prefijo.len()..]);
        Registro { tnf: tnf::CONOCIDO, tipo: alloc::vec![b'U'], id: Vec::new(), datos }
    }

    pub fn mime(tipo: &str, datos: Vec<u8>) -> Registro {
        Registro { tnf: tnf::MIME, tipo: tipo.as_bytes().to_vec(), id: Vec::new(), datos }
    }

    /// El idioma y el texto de un registro «T» en UTF-8.
    pub fn como_texto(&self) -> Option<(&str, &str)> {
        if self.tnf != tnf::CONOCIDO || self.tipo != b"T" {
            return None;
        }
        let (&estado, resto) = self.datos.split_first()?;
        // El bit 7 es UTF-16.
        if estado & 0x80 != 0 {
            return None;
        }
        let (idioma, texto) = resto.split_at_checked(usize::from(estado & 0x3f))?;
        Some((core::str::from_utf8(idioma).ok()?, core::str::from_utf8(texto).ok()?))
    }

    pub fn como_uri(&self) -> Option<String> {
        if self.tnf == tnf::URI {
            return core::str::from_utf8(&self.tipo).ok().map(String::from);
        }
        if self.tnf != tnf::CONOCIDO || self.tipo != b"U" {
            return None;
        }
        let (&codigo, resto) = self.datos.split_first()?;
        let mut s = String::from(PREFIJOS.get(usize::from(codigo)).copied().unwrap_or(""));
        s.push_str(core::str::from_utf8(resto).ok()?);
        Some(s)
    }
}

/// Lee un mensaje entero; los registros troceados (CF) se juntan.
pub fn leer(mensaje: &[u8]) -> Result<Vec<Registro>, Fallo> {
    let mal = || Fallo::protocolo("un mensaje NDEF mal formado");
    let mut registros: Vec<Registro> = Vec::new();
    let mut resto = mensaje;
    let mut troceado = false;
    while let Some((&cabecera, sigue)) = resto.split_first() {
        resto = sigue;
        let mut tomar = |n: usize| -> Result<&[u8], Fallo> {
            let (a, b) = resto.split_at_checked(n).ok_or_else(mal)?;
            resto = b;
            Ok(a)
        };
        let largo_tipo = usize::from(tomar(1)?[0]);
        let largo = if cabecera & SR != 0 {
            usize::from(tomar(1)?[0])
        } else {
            let b = tomar(4)?;
            u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize
        };
        let largo_id = if cabecera & IL != 0 { usize::from(tomar(1)?[0]) } else { 0 };
        let tipo = tomar(largo_tipo)?.to_vec();
        let id = tomar(largo_id)?.to_vec();
        let datos = tomar(largo)?;
        if troceado {
            registros.last_mut().ok_or_else(mal)?.datos.extend_from_slice(datos);
        } else {
            registros.push(Registro { tnf: cabecera & 7, tipo, id, datos: datos.to_vec() });
        }
        troceado = cabecera & CF != 0;
        if cabecera & ME != 0 && !troceado {
            break;
        }
    }
    if troceado {
        return Err(mal());
    }
    Ok(registros)
}

pub fn escribir(registros: &[Registro]) -> Vec<u8> {
    let mut m = Vec::new();
    if registros.is_empty() {
        // El mensaje vacío es un registro vacío.
        return alloc::vec![MB | ME | SR, 0, 0];
    }
    for (i, r) in registros.iter().enumerate() {
        let corto = r.datos.len() < 256;
        let mut cabecera = r.tnf & 7;
        if i == 0 {
            cabecera |= MB;
        }
        if i + 1 == registros.len() {
            cabecera |= ME;
        }
        if corto {
            cabecera |= SR;
        }
        if !r.id.is_empty() {
            cabecera |= IL;
        }
        let tipo = &r.tipo[..r.tipo.len().min(255)];
        let id = &r.id[..r.id.len().min(255)];
        m.extend_from_slice(&[cabecera, tipo.len() as u8]);
        if corto {
            m.push(r.datos.len() as u8);
        } else {
            m.extend_from_slice(&(r.datos.len() as u32).to_be_bytes());
        }
        if !id.is_empty() {
            m.push(id.len() as u8);
        }
        m.extend_from_slice(tipo);
        m.extend_from_slice(id);
        m.extend_from_slice(&r.datos);
    }
    m
}

/// Los bloques TLV de la memoria de las etiquetas de tipo 1, 2 y 5.
pub mod tlv {
    pub const NADA: u8 = 0x00;
    /// Dónde están los bytes de bloqueo.
    pub const BLOQUEO: u8 = 0x01;
    /// Memoria reservada.
    pub const RESERVADA: u8 = 0x02;
    pub const NDEF: u8 = 0x03;
    pub const FIN: u8 = 0xfe;

    use alloc::vec::Vec;

    /// El TLV del mensaje, con su terminador.
    pub fn envolver(mensaje: &[u8]) -> Vec<u8> {
        let mut t = alloc::vec![NDEF];
        if mensaje.len() < 0xff {
            t.push(mensaje.len() as u8);
        } else {
            t.push(0xff);
            t.extend_from_slice(&(mensaje.len().min(0xfffe) as u16).to_be_bytes());
        }
        t.extend_from_slice(mensaje);
        t.push(FIN);
        t
    }

    /// `(tipo, valor, dónde empieza)` del TLV en `pos`, y dónde sigue; `None`
    /// en el terminador o si no cabe.
    pub fn siguiente(area: &[u8], pos: usize) -> Option<((u8, &[u8], usize), usize)> {
        let mut p = pos;
        while area.get(p) == Some(&NADA) {
            p += 1;
        }
        let tipo = *area.get(p)?;
        if tipo == FIN {
            return None;
        }
        let (largo, desde) = match *area.get(p + 1)? {
            0xff => (usize::from(u16::from_be_bytes([*area.get(p + 2)?, *area.get(p + 3)?])), p + 4),
            n => (usize::from(n), p + 2),
        };
        let valor = area.get(desde..desde + largo)?;
        Some(((tipo, valor, p), desde + largo))
    }
}
