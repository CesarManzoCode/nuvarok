//! Qué escribe cada posición HID en cada distribución, y las composiciones de
//! las teclas muertas, de las tres de siempre (las demás están en `datos`).

/// Lo que da una posición en un nivel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Valor {
    Nada,
    Letra(char),
    Muerta(Muerta),
}

impl Valor {
    pub fn caracter(self) -> Option<char> {
        match self {
            Valor::Nada => None,
            Valor::Letra(c) => Some(c),
            Valor::Muerta(d) => Some(d.suelta()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Muerta {
    Aguda,
    Grave,
    Circunfleja,
    Dieresis,
    Tilde,
}

impl Muerta {
    /// El signo por sí solo.
    pub fn suelta(self) -> char {
        match self {
            Muerta::Aguda => '´',
            Muerta::Grave => '`',
            Muerta::Circunfleja => '^',
            Muerta::Dieresis => '¨',
            Muerta::Tilde => '~',
        }
    }

    pub fn componer(self, c: char) -> Option<char> {
        let (de, a): (&str, &str) = match self {
            Muerta::Aguda => ("aeiouyAEIOUYcCnNsSzZlLrRgGmM", "áéíóúýÁÉÍÓÚÝćĆńŃśŚźŹĺĹŕŔǵǴḿḾ"),
            Muerta::Grave => ("aeiouAEIOUnNwWyY", "àèìòùÀÈÌÒÙǹǸẁẀỳỲ"),
            Muerta::Circunfleja => ("aeiouAEIOUcCgGhHjJsSwWyYzZ", "âêîôûÂÊÎÔÛĉĈĝĜĥĤĵĴŝŜŵŴŷŶẑẐ"),
            Muerta::Dieresis => ("aeiouyAEIOUYhwWxXt", "äëïöüÿÄËÏÖÜŸḧẅẄẍẌẗ"),
            Muerta::Tilde => ("anoeiuvyANOEIUVY", "ãñõẽĩũṽỹÃÑÕẼĨŨṼỸ"),
        };
        de.chars().position(|x| x == c).and_then(|i| a.chars().nth(i))
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Posicion {
    pub base: Valor,
    pub mayus: Valor,
    pub altgr: Valor,
}

const N: Valor = Valor::Nada;

const fn l(c: char) -> Valor {
    Valor::Letra(c)
}

fn p(base: char, mayus: char) -> Option<Posicion> {
    Some(Posicion { base: l(base), mayus: l(mayus), altgr: N })
}

fn a(base: char, mayus: char, altgr: char) -> Option<Posicion> {
    Some(Posicion { base: l(base), mayus: l(mayus), altgr: l(altgr) })
}

fn v(base: Valor, mayus: Valor, altgr: Valor) -> Option<Posicion> {
    Some(Posicion { base, mayus, altgr })
}

/// Las letras (0x04 a 0x1d) van en la misma posición en las tres.
fn letra(codigo: u16) -> Option<Posicion> {
    let c = char::from(b'a' + u8::try_from(codigo.checked_sub(0x04)?).ok()?);
    if !c.is_ascii_lowercase() {
        return None;
    }
    p(c, c.to_ascii_uppercase())
}

pub fn ingles(codigo: u16) -> Option<Posicion> {
    match codigo {
        0x04..=0x1d => letra(codigo),
        0x1e => p('1', '!'),
        0x1f => p('2', '@'),
        0x20 => p('3', '#'),
        0x21 => p('4', '$'),
        0x22 => p('5', '%'),
        0x23 => p('6', '^'),
        0x24 => p('7', '&'),
        0x25 => p('8', '*'),
        0x26 => p('9', '('),
        0x27 => p('0', ')'),
        0x2c => p(' ', ' '),
        0x2d => p('-', '_'),
        0x2e => p('=', '+'),
        0x2f => p('[', '{'),
        0x30 => p(']', '}'),
        0x31 | 0x32 | 0x64 => p('\\', '|'),
        0x33 => p(';', ':'),
        0x34 => p('\'', '"'),
        0x35 => p('`', '~'),
        0x36 => p(',', '<'),
        0x37 => p('.', '>'),
        0x38 => p('/', '?'),
        _ => None,
    }
}

pub fn latinoamericano(codigo: u16) -> Option<Posicion> {
    match codigo {
        0x08 => a('e', 'E', '€'),
        0x14 => a('q', 'Q', '@'),
        0x04..=0x1d => letra(codigo),
        0x1e => p('1', '!'),
        0x1f => p('2', '"'),
        0x20 => p('3', '#'),
        0x21 => p('4', '$'),
        0x22 => p('5', '%'),
        0x23 => p('6', '&'),
        0x24 => p('7', '/'),
        0x25 => p('8', '('),
        0x26 => p('9', ')'),
        0x27 => p('0', '='),
        0x2c => p(' ', ' '),
        0x2d => a('\'', '?', '\\'),
        0x2e => p('¿', '¡'),
        0x2f => v(Valor::Muerta(Muerta::Aguda), Valor::Muerta(Muerta::Dieresis), N),
        0x30 => a('+', '*', '~'),
        0x31 | 0x32 => a('}', ']', '`'),
        0x33 => p('ñ', 'Ñ'),
        0x34 => a('{', '[', '^'),
        0x35 => a('|', '°', '¬'),
        0x36 => p(',', ';'),
        0x37 => p('.', ':'),
        0x38 => p('-', '_'),
        0x64 => p('<', '>'),
        _ => None,
    }
}

pub fn espanol(codigo: u16) -> Option<Posicion> {
    match codigo {
        0x08 => a('e', 'E', '€'),
        0x04..=0x1d => letra(codigo),
        0x1e => a('1', '!', '|'),
        0x1f => a('2', '"', '@'),
        0x20 => a('3', '·', '#'),
        0x21 => v(l('4'), l('$'), Valor::Muerta(Muerta::Tilde)),
        0x22 => a('5', '%', '€'),
        0x23 => a('6', '&', '¬'),
        0x24 => p('7', '/'),
        0x25 => p('8', '('),
        0x26 => p('9', ')'),
        0x27 => p('0', '='),
        0x2c => p(' ', ' '),
        0x2d => p('\'', '?'),
        0x2e => p('¡', '¿'),
        0x2f => v(Valor::Muerta(Muerta::Grave), Valor::Muerta(Muerta::Circunfleja), l('[')),
        0x30 => a('+', '*', ']'),
        0x31 | 0x32 => a('ç', 'Ç', '}'),
        0x33 => a('ñ', 'Ñ', '~'),
        0x34 => v(Valor::Muerta(Muerta::Aguda), Valor::Muerta(Muerta::Dieresis), l('{')),
        0x35 => a('º', 'ª', '\\'),
        0x36 => p(',', ';'),
        0x37 => p('.', ':'),
        0x38 => p('-', '_'),
        0x64 => p('<', '>'),
        _ => None,
    }
}
