//! Las PDU de SMS (3GPP TS 23.040) con el alfabeto de 23.038. La PDU es la de
//! TS 27.005: el centro de servicio (largo y número) y luego la TPDU.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::bytes::a_utf16_le;
use crate::tipos::*;

/// El alfabeto por defecto; el 0x1B escapa a la tabla de extensión.
const GSM: [char; 128] = [
    '@', '£', '$', '¥', 'è', 'é', 'ù', 'ì',
    'ò', 'Ç', '\n', 'Ø', 'ø', '\r', 'Å', 'å',
    'Δ', '_', 'Φ', 'Γ', 'Λ', 'Ω', 'Π', 'Ψ',
    'Σ', 'Θ', 'Ξ', '\u{a0}', 'Æ', 'æ', 'ß', 'É',
    ' ', '!', '"', '#', '¤', '%', '&', '\'',
    '(', ')', '*', '+', ',', '-', '.', '/',
    '0', '1', '2', '3', '4', '5', '6', '7',
    '8', '9', ':', ';', '<', '=', '>', '?',
    '¡', 'A', 'B', 'C', 'D', 'E', 'F', 'G',
    'H', 'I', 'J', 'K', 'L', 'M', 'N', 'O',
    'P', 'Q', 'R', 'S', 'T', 'U', 'V', 'W',
    'X', 'Y', 'Z', 'Ä', 'Ö', 'Ñ', 'Ü', '§',
    '¿', 'a', 'b', 'c', 'd', 'e', 'f', 'g',
    'h', 'i', 'j', 'k', 'l', 'm', 'n', 'o',
    'p', 'q', 'r', 's', 't', 'u', 'v', 'w',
    'x', 'y', 'z', 'ä', 'ö', 'ñ', 'ü', 'à',
];

const EXTENSION: [(u8, char); 10] = [
    (0x0a, '\u{c}'),
    (0x14, '^'),
    (0x28, '{'),
    (0x29, '}'),
    (0x2f, '\\'),
    (0x3c, '['),
    (0x3d, '~'),
    (0x3e, ']'),
    (0x40, '|'),
    (0x65, '€'),
];

const ESCAPE: u8 = 0x1b;

/// Los septetos de un carácter, si está en el alfabeto.
fn septetos(c: char) -> Option<([u8; 2], usize)> {
    if let Some(i) = GSM.iter().position(|x| *x == c)
        && i != usize::from(ESCAPE)
    {
        return Some(([i as u8, 0], 1));
    }
    EXTENSION.iter().find(|(_, x)| *x == c).map(|(n, _)| ([ESCAPE, *n], 2))
}

fn de_septetos(s: &[u8]) -> String {
    let mut t = String::new();
    let mut it = s.iter();
    while let Some(&n) = it.next() {
        if n == ESCAPE {
            let Some(&m) = it.next() else { break };
            // Lo que no esté en la extensión se lee como en la tabla base.
            let c = EXTENSION.iter().find(|(x, _)| *x == m).map(|(_, c)| *c).or_else(|| GSM.get(usize::from(m)).copied());
            t.extend(c);
        } else {
            t.extend(GSM.get(usize::from(n)));
        }
    }
    t
}

/// Empaqueta septetos a partir del bit `desde`.
fn empaquetar(s: &[u8], desde: usize) -> Vec<u8> {
    let mut v = alloc::vec![0u8; (desde + s.len() * 7).div_ceil(8)];
    for (i, &n) in s.iter().enumerate() {
        for b in 0..7 {
            if n & (1 << b) != 0 {
                let k = desde + i * 7 + b;
                v[k / 8] |= 1 << (k % 8);
            }
        }
    }
    v
}

/// `n` septetos a partir del septeto `salta`.
fn desempaquetar(d: &[u8], salta: usize, n: usize) -> Vec<u8> {
    (salta..n)
        .map_while(|i| {
            let k = i * 7;
            let bajo = u16::from(*d.get(k / 8)?);
            let alto = d.get(k / 8 + 1).map_or(0, |x| u16::from(*x));
            Some((((bajo | alto << 8) >> (k % 8)) & 0x7f) as u8)
        })
        .collect()
}

/// A qué parte de un mensaje largo corresponde.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Parte {
    pub referencia: u16,
    pub total: u8,
    pub numero: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mensaje {
    /// Quién lo mandó, o a quién iba.
    pub numero: String,
    pub texto: String,
    /// «AAAA-MM-DD HH:MM:SS±hh:mm», solo en los recibidos.
    pub fecha: String,
    pub parte: Option<Parte>,
    /// Es un informe de entrega.
    pub informe: bool,
}

/// Lee con un cursor sin pasarse.
struct Cursor<'a> {
    d: &'a [u8],
    en: usize,
}

impl<'a> Cursor<'a> {
    fn uno(&mut self) -> R<u8> {
        Ok(self.varios(1)?[0])
    }

    fn varios(&mut self, n: usize) -> R<&'a [u8]> {
        let v = crate::bytes::trozo(self.d, self.en, n)
            .ok_or_else(|| ErrorModem::formato(format!("PDU de SMS truncada en el byte {}", self.en)))?;
        self.en += n;
        Ok(v)
    }

    fn resto(&self) -> &'a [u8] {
        self.d.get(self.en..).unwrap_or_default()
    }
}

/// Dígitos BCD con el nibble bajo primero.
fn digitos(d: &[u8], n: usize) -> String {
    const CIFRAS: &[u8; 15] = b"0123456789*#abc";
    d.iter()
        .flat_map(|b| [b & 15, b >> 4])
        .take(n)
        .filter_map(|x| CIFRAS.get(usize::from(x)).map(|c| *c as char))
        .collect()
}

/// Una dirección de la TPDU: largo en dígitos, tipo y dígitos.
fn direccion(c: &mut Cursor<'_>) -> R<String> {
    let n = usize::from(c.uno()?);
    let tipo = c.uno()?;
    let d = c.varios(n.div_ceil(2))?;
    Ok(match tipo & 0x70 {
        // Alfanumérica: un nombre en septetos.
        0x50 => de_septetos(&desempaquetar(d, 0, n * 4 / 7)),
        // Internacional.
        0x10 => format!("+{}", digitos(d, n)),
        _ => digitos(d, n),
    })
}

fn fecha(d: &[u8]) -> String {
    let n = |b: u8| (b & 15) * 10 + (b >> 4);
    if d.len() < 7 {
        return String::new();
    }
    // La zona viene en cuartos de hora; el signo es el bit 3.
    let cuartos = u32::from(d[6] & 7) * 10 + u32::from(d[6] >> 4);
    let signo = if d[6] & 8 != 0 { '-' } else { '+' };
    format!(
        "20{:02}-{:02}-{:02} {:02}:{:02}:{:02}{}{:02}:{:02}",
        n(d[0]),
        n(d[1]),
        n(d[2]),
        n(d[3]),
        n(d[4]),
        n(d[5]),
        signo,
        cuartos / 4,
        cuartos % 4 * 15
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Alfabeto {
    Gsm,
    Octetos,
    Ucs2,
}

fn alfabeto(dcs: u8) -> Alfabeto {
    let general = match dcs >> 2 & 3 {
        1 => Alfabeto::Octetos,
        2 => Alfabeto::Ucs2,
        _ => Alfabeto::Gsm,
    };
    match dcs >> 4 {
        0..=7 => general,
        0xe => Alfabeto::Ucs2,
        0xf if dcs & 4 != 0 => Alfabeto::Octetos,
        _ => Alfabeto::Gsm,
    }
}

fn parte_de(cabecera: &[u8]) -> Option<Parte> {
    let mut en = 0;
    while let (Some(&tipo), Some(&l)) = (cabecera.get(en), cabecera.get(en + 1)) {
        let v = cabecera.get(en + 2..en + 2 + usize::from(l))?;
        match (tipo, v) {
            (0x00, [r, total, numero]) => return Some(Parte { referencia: u16::from(*r), total: *total, numero: *numero }),
            (0x08, [a, b, total, numero]) => {
                return Some(Parte { referencia: u16::from_be_bytes([*a, *b]), total: *total, numero: *numero });
            }
            _ => en += 2 + usize::from(l),
        }
    }
    None
}

/// Lee una PDU guardada o recibida.
pub fn leer(pdu: &[u8]) -> R<Mensaje> {
    let mut c = Cursor { d: pdu, en: 0 };
    let smsc = usize::from(c.uno()?);
    c.varios(smsc)?;
    let primero = c.uno()?;
    let mut m = Mensaje { numero: String::new(), texto: String::new(), fecha: String::new(), parte: None, informe: false };
    let dcs;
    match primero & 3 {
        // SMS-DELIVER.
        0 => {
            m.numero = direccion(&mut c)?;
            c.uno()?;
            dcs = c.uno()?;
            m.fecha = fecha(c.varios(7)?);
        }
        // SMS-SUBMIT (los enviados que el módem guarda).
        1 => {
            c.uno()?;
            m.numero = direccion(&mut c)?;
            c.uno()?;
            dcs = c.uno()?;
            match primero >> 3 & 3 {
                0 => {}
                2 => {
                    c.uno()?;
                }
                _ => {
                    c.varios(7)?;
                }
            }
        }
        // SMS-STATUS-REPORT.
        2 => {
            let referencia = c.uno()?;
            m.numero = direccion(&mut c)?;
            c.varios(7)?;
            m.fecha = fecha(c.varios(7)?);
            let estado = c.uno()?;
            m.texto = if estado < 0x20 {
                format!("mensaje {} entregado", referencia)
            } else {
                format!("mensaje {} sin entregar (estado {:#04x})", referencia, estado)
            };
            m.informe = true;
            return Ok(m);
        }
        _ => return Err(ErrorModem::formato("tipo de PDU de SMS reservado")),
    }
    let largo = usize::from(c.uno()?);
    let datos = c.resto();
    let (cabecera, octetos_cabecera) = if primero & 0x40 != 0 {
        let n = usize::from(*datos.first().unwrap_or(&0));
        (datos.get(1..1 + n).ok_or_else(|| ErrorModem::formato("cabecera del SMS truncada"))?, n + 1)
    } else {
        (&datos[..0], 0)
    };
    m.parte = parte_de(cabecera);
    m.texto = match alfabeto(dcs) {
        // El largo cuenta septetos, cabecera incluida.
        Alfabeto::Gsm => de_septetos(&desempaquetar(datos, (octetos_cabecera * 8).div_ceil(7), largo)),
        otro => {
            let cuerpo = datos.get(octetos_cabecera..largo.min(datos.len())).unwrap_or_default();
            if otro == Alfabeto::Ucs2 {
                char::decode_utf16(cuerpo.chunks_exact(2).map(|p| u16::from_be_bytes([p[0], p[1]])))
                    .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
                    .collect()
            } else {
                crate::bytes::a_hex(cuerpo)
            }
        }
    };
    Ok(m)
}

fn numero_a_tpdu(numero: &str) -> R<Vec<u8>> {
    let (tipo, d) = match numero.strip_prefix('+') {
        Some(d) => (0x91, d),
        None => (0x81, numero),
    };
    let valores: Option<Vec<u8>> = d
        .chars()
        .map(|c| match c {
            '0'..='9' => Some(c as u8 - b'0'),
            '*' => Some(10),
            '#' => Some(11),
            _ => None,
        })
        .collect();
    let v = valores
        .filter(|v| !v.is_empty() && v.len() <= 20)
        .ok_or_else(|| ErrorModem::nuevo(Clase::Argumento, format!("«{}» no es un número de teléfono", numero)))?;
    let mut r = alloc::vec![v.len() as u8, tipo];
    r.extend(v.chunks(2).map(|p| p[0] | p.get(1).copied().unwrap_or(0xf) << 4));
    Ok(r)
}

/// Las PDU para mandar `texto`: una, o varias concatenadas si no cabe. El
/// centro de servicio es el que la tarjeta tenga (largo cero).
pub fn armar(numero: &str, texto: &str, referencia: u8) -> R<Vec<Vec<u8>>> {
    let destino = numero_a_tpdu(numero)?;
    let gsm: Option<Vec<([u8; 2], usize)>> = texto.chars().map(septetos).collect();
    // Cada unidad es un carácter entero: ni escapes ni parejas UTF-16 se parten.
    let (unidades, entero, por_parte, dcs): (Vec<Vec<u8>>, usize, usize, u8) = match gsm {
        Some(v) => (v.iter().map(|(s, n)| s[..*n].to_vec()).collect(), 160, 153, 0),
        None => {
            let u = texto
                .chars()
                .map(|c| {
                    let mut b = [0u8; 4];
                    // En el aire va de mayor a menor.
                    a_utf16_le(c.encode_utf8(&mut b)).chunks_exact(2).flat_map(|p| [p[1], p[0]]).collect()
                })
                .collect();
            (u, 140, 134, 0x08)
        }
    };
    let total: usize = unidades.iter().map(Vec::len).sum();
    let tope = if total <= entero { entero } else { por_parte };
    let mut partes: Vec<Vec<u8>> = alloc::vec![Vec::new()];
    for u in unidades {
        if partes.last().is_some_and(|p| p.len() + u.len() > tope) {
            partes.push(Vec::new());
        }
        if let Some(p) = partes.last_mut() {
            p.extend(u);
        }
    }
    if partes.len() > 255 {
        return Err(ErrorModem::nuevo(Clase::Argumento, "el texto no cabe en 255 mensajes"));
    }
    let n = partes.len() as u8;
    Ok(partes
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let cabecera: &[u8] = if n > 1 { &[5, 0x00, 3, referencia, n, i as u8 + 1] } else { &[] };
            // SMS-SUBMIT sin plazo de validez; UDHI si lleva cabecera.
            let mut pdu = alloc::vec![0, if n > 1 { 0x41 } else { 0x01 }, 0];
            pdu.extend_from_slice(&destino);
            pdu.extend_from_slice(&[0, dcs]);
            if dcs == 0 {
                let salta = (cabecera.len() * 8).div_ceil(7);
                pdu.push((salta + p.len()) as u8);
                let mut datos = empaquetar(p, salta * 7);
                if let Some(d) = datos.get_mut(..cabecera.len()) {
                    d.copy_from_slice(cabecera);
                }
                pdu.extend(datos);
            } else {
                pdu.push((cabecera.len() + p.len()) as u8);
                pdu.extend_from_slice(cabecera);
                pdu.extend_from_slice(p);
            }
            pdu
        })
        .collect())
}

/// Junta las partes de los mensajes largos. Los incompletos salen con lo que
/// hay, marcando los huecos.
pub fn unir(sueltos: Vec<(u32, Mensaje)>) -> Vec<(Vec<u32>, Mensaje)> {
    let mut r: Vec<(Vec<u32>, Mensaje)> = Vec::new();
    let mut largos: Vec<(Mensaje, Vec<(u8, u32, String)>)> = Vec::new();
    for (indice, m) in sueltos {
        let Some(p) = m.parte else {
            r.push((alloc::vec![indice], m));
            continue;
        };
        let trozo = (p.numero, indice, m.texto.clone());
        match largos.iter_mut().find(|(x, _)| {
            x.numero == m.numero && x.parte.is_some_and(|q| q.referencia == p.referencia && q.total == p.total)
        }) {
            Some((_, v)) => v.push(trozo),
            None => largos.push((m, alloc::vec![trozo])),
        }
    }
    for (mut m, mut v) in largos {
        v.sort_by_key(|(n, ..)| *n);
        v.dedup_by_key(|(n, ..)| *n);
        let total = m.parte.map_or(0, |p| p.total);
        m.texto = (1..=total)
            .map(|k| v.iter().find(|(n, ..)| *n == k).map_or("[…]", |(.., t)| t.as_str()))
            .collect();
        m.parte = None;
        r.push((v.iter().map(|(_, i, _)| *i).collect(), m));
    }
    r
}
