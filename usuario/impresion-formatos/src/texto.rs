//! Texto plano: en los lenguajes que tienen letras propias, un documento en letra de
//! paso fijo (Courier de 10 por pulgada, 6 líneas por pulgada) con media pulgada de
//! margen. PWG, Apple Raster, PCL XL y EPL no lo tienen aquí: hay que mandarles una
//! imagen.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::etiquetas::EtiquetaZpl;
use crate::escpos::Tique;
use crate::pdf::Escritor;
use crate::{Duplex, ErrorFormato, Lenguaje, Opciones};

/// Los caracteres de 128 a 255 de la página de códigos 437.
const CP437: [u16; 128] = [
    0x00C7, 0x00FC, 0x00E9, 0x00E2, 0x00E4, 0x00E0, 0x00E5, 0x00E7, 0x00EA, 0x00EB, 0x00E8, 0x00EF, 0x00EE, 0x00EC, 0x00C4, 0x00C5,
    0x00C9, 0x00E6, 0x00C6, 0x00F4, 0x00F6, 0x00F2, 0x00FB, 0x00F9, 0x00FF, 0x00D6, 0x00DC, 0x00A2, 0x00A3, 0x00A5, 0x20A7, 0x0192,
    0x00E1, 0x00ED, 0x00F3, 0x00FA, 0x00F1, 0x00D1, 0x00AA, 0x00BA, 0x00BF, 0x2310, 0x00AC, 0x00BD, 0x00BC, 0x00A1, 0x00AB, 0x00BB,
    0x2591, 0x2592, 0x2593, 0x2502, 0x2524, 0x2561, 0x2562, 0x2556, 0x2555, 0x2563, 0x2551, 0x2557, 0x255D, 0x255C, 0x255B, 0x2510,
    0x2514, 0x2534, 0x252C, 0x251C, 0x2500, 0x253C, 0x255E, 0x255F, 0x255A, 0x2554, 0x2569, 0x2566, 0x2560, 0x2550, 0x256C, 0x2567,
    0x2568, 0x2564, 0x2565, 0x2559, 0x2558, 0x2552, 0x2553, 0x256B, 0x256A, 0x2518, 0x250C, 0x2588, 0x2584, 0x258C, 0x2590, 0x2580,
    0x03B1, 0x00DF, 0x0393, 0x03C0, 0x03A3, 0x03C3, 0x00B5, 0x03C4, 0x03A6, 0x0398, 0x03A9, 0x03B4, 0x221E, 0x03C6, 0x03B5, 0x2229,
    0x2261, 0x00B1, 0x2265, 0x2264, 0x2320, 0x2321, 0x00F7, 0x2248, 0x00B0, 0x2219, 0x00B7, 0x221A, 0x207F, 0x00B2, 0x25A0, 0x00A0,
];

/// La letra sin acento, para las tablas que no la tienen.
fn sin_acento(c: char) -> char {
    match c {
        'á' | 'à' | 'â' | 'ä' | 'ã' => 'a',
        'é' | 'è' | 'ê' | 'ë' => 'e',
        'í' | 'ì' | 'î' | 'ï' => 'i',
        'ó' | 'ò' | 'ô' | 'ö' | 'õ' => 'o',
        'ú' | 'ù' | 'û' | 'ü' => 'u',
        'Á' | 'À' | 'Â' | 'Ä' | 'Ã' => 'A',
        'É' | 'È' | 'Ê' | 'Ë' => 'E',
        'Í' | 'Ì' | 'Î' | 'Ï' => 'I',
        'Ó' | 'Ò' | 'Ô' | 'Ö' | 'Õ' => 'O',
        'Ú' | 'Ù' | 'Û' | 'Ü' => 'U',
        'ñ' => 'n',
        'Ñ' => 'N',
        '¿' | '¡' => ' ',
        _ => '?',
    }
}

/// Agrega `t` en la página de códigos 437; los controles que no sean salto de línea
/// ni tabulador se quitan.
pub(crate) fn cp437(t: &str, salida: &mut Vec<u8>) {
    for c in t.chars() {
        if c == '\n' || c == '\t' || (' '..='~').contains(&c) {
            salida.push(c as u8);
        } else if !c.is_control() {
            let buscar = |c: char| CP437.iter().position(|&u| u32::from(u) == u32::from(c)).map(|i| 128 + i as u8);
            match buscar(c) {
                Some(b) => salida.push(b),
                None => salida.push(sin_acento(c) as u8),
            }
        }
    }
}

/// ISO 8859-1; lo que no esté va como `?`.
fn latin1(t: &str) -> impl Iterator<Item = u8> {
    t.chars().filter(|c| !c.is_control()).map(|c| u8::try_from(u32::from(c)).unwrap_or(b'?'))
}

/// Parte el texto en páginas de `filas` líneas de hasta `columnas` caracteres. El
/// salto de página (`\f`) abre una página nueva; los tabuladores van cada 8.
pub fn paginar(texto: &str, columnas: usize, filas: usize) -> Vec<Vec<String>> {
    let (columnas, filas) = (columnas.max(1), filas.max(1));
    let mut paginas: Vec<Vec<String>> = Vec::new();
    let mut pagina: Vec<String> = Vec::new();
    for (n, hoja) in texto.split('\x0c').enumerate() {
        if n > 0 {
            paginas.push(core::mem::take(&mut pagina));
        }
        for linea in hoja.lines() {
            let mut actual = String::new();
            let mut largo = 0;
            let mut poner = |c: char, actual: &mut String, largo: &mut usize, pagina: &mut Vec<String>, paginas: &mut Vec<Vec<String>>| {
                if *largo >= columnas {
                    pagina.push(core::mem::take(actual));
                    *largo = 0;
                    if pagina.len() >= filas {
                        paginas.push(core::mem::take(pagina));
                    }
                }
                actual.push(c);
                *largo += 1;
            };
            for c in linea.chars() {
                if c == '\t' {
                    let espacios = 8 - largo % 8;
                    for _ in 0..espacios {
                        poner(' ', &mut actual, &mut largo, &mut pagina, &mut paginas);
                    }
                } else if !c.is_control() {
                    poner(c, &mut actual, &mut largo, &mut pagina, &mut paginas);
                }
            }
            pagina.push(actual);
            if pagina.len() >= filas {
                paginas.push(core::mem::take(&mut pagina));
            }
        }
    }
    if !pagina.is_empty() || paginas.is_empty() {
        paginas.push(pagina);
    }
    paginas
}

/// Columnas y líneas que entran en el papel elegido; en los rollos, sin fin.
fn medidas(opciones: &Opciones) -> (usize, usize) {
    let (ancho, alto) = opciones.papel.puntos();
    let columnas = (ancho.saturating_sub(72) / 6).max(20) as usize;
    let filas = if alto == 0 { usize::MAX } else { (alto.saturating_sub(72) / 12).max(1) as usize };
    (columnas, filas)
}

/// El trabajo entero de un texto en un lenguaje.
pub fn documento(lenguaje: Lenguaje, texto: &str, opciones: &Opciones) -> Result<Vec<u8>, ErrorFormato> {
    let (columnas, filas) = medidas(opciones);
    let paginas = paginar(texto, columnas, filas);
    let mut s = Vec::new();
    match lenguaje {
        Lenguaje::Pcl5e | Lenguaje::Pcl5c => pcl(&paginas, opciones, &mut s),
        Lenguaje::Ps2 => postscript(&paginas, 2, opciones, &mut s),
        Lenguaje::Ps3 => postscript(&paginas, 3, opciones, &mut s),
        Lenguaje::Pdf => pdf(&paginas, opciones, &mut s),
        Lenguaje::EscP => {
            s.extend_from_slice(b"\x1b@");
            for _ in 0..opciones.copias() {
                for p in &paginas {
                    for l in p {
                        // La tabla de caracteres varía con el modelo: solo ASCII.
                        s.extend(l.chars().map(|c| if (' '..='~').contains(&c) { c as u8 } else { sin_acento(c) as u8 }));
                        s.extend_from_slice(b"\r\n");
                    }
                    s.push(0x0C);
                }
            }
            s.extend_from_slice(b"\x1b@");
        }
        Lenguaje::EscPos => {
            let mut t = Tique::nuevo();
            for _ in 0..opciones.copias() {
                t.texto(texto);
                t.texto("\n");
                t.cortar();
            }
            s = t.bytes();
        }
        Lenguaje::Zpl => {
            // Líneas de 30 puntos cada 36: una etiqueta por página.
            for p in &paginas {
                let mut e = EtiquetaZpl::nuevo();
                for (i, l) in p.iter().enumerate() {
                    e.texto(20, 20 + 36 * i as u32, 30, l);
                }
                s.extend_from_slice(&e.terminar(opciones.copias()));
            }
        }
        Lenguaje::Pwg | Lenguaje::Urf | Lenguaje::PclXl | Lenguaje::Epl => {
            return Err(ErrorFormato(format!("en {} no se sabe escribir texto: hay que mandar una imagen", lenguaje.nombre())));
        }
    }
    Ok(s)
}

fn pcl(paginas: &[Vec<String>], o: &Opciones, s: &mut Vec<u8>) {
    s.extend_from_slice(b"\x1bE");
    if let Some(c) = o.papel.pcl5() {
        s.extend_from_slice(format!("\x1b&l{}A", c).as_bytes());
    }
    let duplex = match o.duplex {
        Duplex::Una => 0,
        Duplex::BordeLargo => 1,
        Duplex::BordeCorto => 2,
    };
    // Vertical, caras, copias, y el juego ISO 8859-1.
    s.extend_from_slice(format!("\x1b&l0O\x1b&l{}S\x1b&l{}X\x1b(0N", duplex, o.copias()).as_bytes());
    for p in paginas {
        for l in p {
            s.extend(latin1(l));
            s.extend_from_slice(b"\r\n");
        }
        s.push(0x0C);
    }
    s.extend_from_slice(b"\x1bE");
}

/// Entre paréntesis de PostScript o PDF, con lo que rompería escapado.
fn cadena(l: &str, s: &mut Vec<u8>) {
    s.push(b'(');
    for b in latin1(l) {
        match b {
            b'(' | b')' | b'\\' => {
                s.push(b'\\');
                s.push(b);
            }
            b if b < 0x80 => s.push(b),
            b => s.extend_from_slice(format!("\\{:03o}", b).as_bytes()),
        }
    }
    s.push(b')');
}

fn postscript(paginas: &[Vec<String>], nivel: u8, o: &Opciones, s: &mut Vec<u8>) {
    let (ancho, alto) = match o.papel.puntos() {
        (a, 0) => (a, 792),
        x => x,
    };
    let duplex = o.duplex != Duplex::Una;
    let corto = o.duplex == Duplex::BordeCorto;
    s.extend_from_slice(
        format!("%!PS-Adobe-3.0\n%%LanguageLevel: {}\n%%Pages: {}\n%%EndComments\n", nivel, paginas.len()).as_bytes(),
    );
    s.extend_from_slice(
        format!(
            "<< /PageSize [{} {}] /Duplex {} /Tumble {} /NumCopies {} >> setpagedevice\n",
            ancho,
            alto,
            duplex,
            corto,
            o.copias()
        )
        .as_bytes(),
    );
    // Courier con la codificación ISO 8859-1.
    s.extend_from_slice(b"/Courier findfont dup length dict begin {1 index /FID ne {def} {pop pop} ifelse} forall\n/Encoding ISOLatin1Encoding def currentdict end /CourierL1 exch definefont pop\n");
    for (n, p) in paginas.iter().enumerate() {
        s.extend_from_slice(format!("%%Page: {} {}\n/CourierL1 findfont 10 scalefont setfont\n", n + 1, n + 1).as_bytes());
        for (i, l) in p.iter().enumerate() {
            let y = i64::from(alto) - 46 - 12 * i as i64;
            s.extend_from_slice(format!("36 {} moveto ", y).as_bytes());
            cadena(l, s);
            s.extend_from_slice(b" show\n");
        }
        s.extend_from_slice(b"showpage\n");
    }
    s.extend_from_slice(b"%%EOF\n");
}

fn pdf(paginas: &[Vec<String>], o: &Opciones, s: &mut Vec<u8>) {
    let (ancho, alto) = match o.papel.puntos() {
        (a, 0) => (a, 792),
        x => x,
    };
    let mut e = Escritor::nuevo();
    e.cabecera(s);
    let fuente = e.reservar();
    e.abrir(s, fuente);
    e.texto(s, "<< /Type /Font /Subtype /Type1 /BaseFont /Courier /Encoding /WinAnsiEncoding >>\n");
    e.cerrar(s);
    for p in paginas {
        let mut c = Vec::new();
        c.extend_from_slice(format!("BT /F1 10 Tf 12 TL 36 {} Td\n", i64::from(alto) - 46).as_bytes());
        for l in p {
            cadena(l, &mut c);
            c.extend_from_slice(b" Tj T*\n");
        }
        c.extend_from_slice(b"ET");
        let contenido = e.flujo(s, &c);
        let recursos = format!("/Font << /F1 {} 0 R >>", fuente);
        e.pagina(s, ancho, alto, &recursos, contenido);
    }
    e.terminar(s);
}
