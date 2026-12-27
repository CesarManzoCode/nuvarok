//! Hangul: compone sílabas jamo a jamo. Con dos juegos la consonante pasa de
//! final a inicial de la siguiente si le sigue una vocal; con tres, cada tecla
//! ya dice si es inicial, vocal o final.

use alloc::string::String;
use alloc::vec::Vec;

use super::coreano_tablas::{DOS, DOS_MAYUS, TRES};

const INICIALES: &str = "ㄱㄲㄴㄷㄸㄹㅁㅂㅃㅅㅆㅇㅈㅉㅊㅋㅌㅍㅎ";
const VOCALES: &str = "ㅏㅐㅑㅒㅓㅔㅕㅖㅗㅘㅙㅚㅛㅜㅝㅞㅟㅠㅡㅢㅣ";
const FINALES: &str = "ㄱㄲㄳㄴㄵㄶㄷㄹㄺㄻㄼㄽㄾㄿㅀㅁㅂㅄㅅㅆㅇㅈㅊㅋㅌㅍㅎ";

/// Inicial → la misma consonante como final (0: no puede serlo). Las finales van
/// de 1 a 27.
const A_FINAL: [u8; 19] = [1, 2, 4, 7, 0, 8, 16, 17, 0, 19, 20, 21, 22, 0, 23, 24, 25, 26, 27];

/// Vocales y finales compuestas: (lo que hay, lo que llega, lo que queda).
const VOCALES_DOBLES: [(u8, u8, u8); 7] = [(8, 0, 9), (8, 1, 10), (8, 20, 11), (13, 4, 14), (13, 5, 15), (13, 20, 16), (18, 20, 19)];
const FINALES_DOBLES: [(u8, u8, u8); 11] =
    [(1, 19, 3), (4, 22, 5), (4, 27, 6), (8, 1, 9), (8, 16, 10), (8, 17, 11), (8, 19, 12), (8, 25, 13), (8, 26, 14), (8, 27, 15), (17, 19, 18)];

fn unir(tabla: &[(u8, u8, u8)], a: u8, b: u8) -> Option<u8> {
    tabla.iter().find(|t| t.0 == a && t.1 == b).map(|t| t.2)
}

/// Una sílaba a medio hacer: inicial y vocal desde 0, final desde 1.
#[derive(Clone, Copy, Default, Debug)]
struct Silaba {
    inicial: Option<u8>,
    vocal: Option<u8>,
    fin: u8,
}

impl Silaba {
    fn vacia(&self) -> bool {
        self.inicial.is_none() && self.vocal.is_none() && self.fin == 0
    }

    fn caracter(&self) -> Option<char> {
        let letra = |s: &str, i: u8| s.chars().nth(usize::from(i));
        match (self.inicial, self.vocal) {
            (Some(i), Some(v)) => char::from_u32(0xac00 + (u32::from(i) * 21 + u32::from(v)) * 28 + u32::from(self.fin)),
            (Some(i), None) => letra(INICIALES, i),
            (None, Some(v)) => letra(VOCALES, v),
            (None, None) => self.fin.checked_sub(1).and_then(|f| letra(FINALES, f)),
        }
    }
}

#[derive(Default, Debug)]
pub struct Coreano {
    tres: bool,
    silaba: Silaba,
    /// Los estados anteriores de la sílaba, para que retroceso quite un jamo.
    antes: Vec<Silaba>,
}

impl Coreano {
    pub fn nuevo(tres: bool) -> Coreano {
        Coreano { tres, ..Coreano::default() }
    }

    pub fn preedicion(&self) -> String {
        self.silaba.caracter().into_iter().collect()
    }

    /// Da la sílaba a medias y empieza otra.
    pub fn cerrar(&mut self) -> String {
        let t = self.preedicion();
        self.silaba = Silaba::default();
        self.antes.clear();
        t
    }

    /// `false` si no había nada que borrar.
    pub fn borrar(&mut self) -> bool {
        if self.silaba.vacia() {
            return false;
        }
        self.silaba = self.antes.pop().unwrap_or_default();
        true
    }

    /// Cierra la sílaba hacia `salida` y empieza otra con `nueva`.
    fn pasar(&mut self, nueva: Silaba, salida: &mut String) {
        salida.push_str(&self.cerrar());
        self.antes.push(Silaba::default());
        self.silaba = nueva;
    }

    fn poner(&mut self, nueva: Silaba) {
        self.antes.push(self.silaba);
        self.silaba = nueva;
    }

    fn inicial(&mut self, i: u8, salida: &mut String) {
        let s = self.silaba;
        let fin = A_FINAL.get(usize::from(i)).copied().unwrap_or(0);
        if self.tres {
            // ㄱ ㄷ ㅂ ㅅ ㅈ repetidas dan la tensa.
            match s.inicial {
                Some(a) if a == i && s.vocal.is_none() && matches!(i, 0 | 3 | 7 | 9 | 12) => {
                    self.poner(Silaba { inicial: Some(i + 1), ..s });
                }
                _ => self.pasar(Silaba { inicial: Some(i), ..Silaba::default() }, salida),
            }
            return;
        }
        let nueva = Silaba { inicial: Some(i), ..Silaba::default() };
        if s.inicial.is_none() || s.vocal.is_none() || fin == 0 {
            self.pasar(nueva, salida);
        } else if s.fin == 0 {
            self.poner(Silaba { fin, ..s });
        } else if let Some(doble) = unir(&FINALES_DOBLES, s.fin, fin) {
            self.poner(Silaba { fin: doble, ..s });
        } else {
            self.pasar(nueva, salida);
        }
    }

    fn vocal(&mut self, v: u8, salida: &mut String) {
        let s = self.silaba;
        let sola = Silaba { vocal: Some(v), ..Silaba::default() };
        if s.fin != 0 && !self.tres {
            // La última consonante de la final es la inicial de esta.
            let (queda, se_va) = FINALES_DOBLES.iter().find(|t| t.2 == s.fin).map_or((0, s.fin), |t| (t.0, t.1));
            let inicial = A_FINAL.iter().position(|f| *f == se_va).map(|i| i as u8);
            self.silaba.fin = queda;
            self.pasar(Silaba { inicial, ..Silaba::default() }, salida);
            self.poner(Silaba { inicial, vocal: Some(v), fin: 0 });
        } else if let Some(a) = s.vocal {
            match unir(&VOCALES_DOBLES, a, v) {
                Some(d) if s.fin == 0 => self.poner(Silaba { vocal: Some(d), ..s }),
                _ => self.pasar(sola, salida),
            }
        } else if s.inicial.is_some() {
            self.poner(Silaba { vocal: Some(v), ..s });
        } else {
            self.pasar(sola, salida);
        }
    }

    fn fin(&mut self, f: u8, salida: &mut String) {
        let s = self.silaba;
        let completa = s.inicial.is_some() && s.vocal.is_some();
        if completa && s.fin == 0 {
            self.poner(Silaba { fin: f, ..s });
        } else if let Some(doble) = (completa).then(|| unir(&FINALES_DOBLES, s.fin, f)).flatten() {
            self.poner(Silaba { fin: doble, ..s });
        } else {
            self.pasar(Silaba { fin: f, ..Silaba::default() }, salida);
        }
    }

    /// `c` es lo que la tecla escribiría en el teclado de EE. UU. `None` si
    /// esta disposición no la usa.
    pub fn tecla(&mut self, c: char) -> Option<String> {
        let jamo = if self.tres {
            TRES.get((c as usize).checked_sub(0x21)?).copied()?
        } else if c.is_ascii_lowercase() {
            DOS.get(usize::from(c as u8 - b'a')).copied()?
        } else if c.is_ascii_uppercase() {
            DOS_MAYUS.get(usize::from(c as u8 - b'A')).copied()?
        } else {
            return None;
        };
        let mut salida = String::new();
        match jamo {
            0x1100..=0x1112 => self.inicial((jamo - 0x1100) as u8, &mut salida),
            0x1161..=0x1175 => self.vocal((jamo - 0x1161) as u8, &mut salida),
            0x11a8..=0x11c2 => self.fin((jamo - 0x11a7) as u8, &mut salida),
            signo => {
                salida.push_str(&self.cerrar());
                salida.extend(char::from_u32(u32::from(signo)));
            }
        }
        Some(salida)
    }
}
