//! Métodos de entrada: toman teclas y dan texto. `Panel` es lo que la ventana de
//! candidatas enseña mientras tanto.

mod chino;
mod coreano;
mod coreano_tablas;
mod diccionario;
mod japones;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use entorno::Tecla;
use entorno::terminal::tecla;

/// Los que hay: (nombre en la configuración, cómo se muestra).
pub const METODOS: [(&str, &str); 5] = [
    ("coreano_2", "한 2"),
    ("coreano_3", "한 3"),
    ("japones", "あ"),
    ("pinyin", "拼"),
    ("zhuyin", "注"),
];

/// Candidatas que se muestran a la vez (se eligen con 1 a 9).
const PAGINA: usize = 9;

/// Lo que muestra la ventana de candidatas.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Panel {
    pub metodo: &'static str,
    /// Lo que se está componiendo.
    pub preedicion: String,
    /// Las de la página en la que se está.
    pub candidatas: Vec<String>,
    pub elegida: usize,
}

impl Panel {
    /// En un renglón, para la consola.
    pub fn renglon(&self) -> String {
        let mut t = format!("{}  {}", self.metodo, self.preedicion);
        for (i, c) in self.candidatas.iter().enumerate() {
            let marca = if i == self.elegida { "▸" } else { " " };
            t.push_str(&format!(" {}{}.{}", marca, i + 1, c));
        }
        t
    }
}

#[derive(Debug)]
enum Motor {
    Coreano(coreano::Coreano),
    Japones(japones::Japones),
    Chino(chino::Chino),
}

#[derive(Debug)]
pub struct Metodo {
    motor: Motor,
    etiqueta: &'static str,
}

/// Qué pasó con una tecla.
pub struct Hecho {
    /// El método se la quedó.
    pub usada: bool,
    /// Lo que hay que escribir.
    pub texto: String,
}

impl Metodo {
    pub fn nuevo(nombre: &str) -> Option<Metodo> {
        let etiqueta = METODOS.iter().find(|m| m.0 == nombre)?.1;
        // Sin su diccionario no hay método.
        let hay = match nombre {
            "japones" => japones::DICCIONARIO.hay(),
            "pinyin" => chino::PINYIN.hay(),
            "zhuyin" => chino::ZHUYIN.hay(),
            _ => true,
        };
        if !hay {
            return None;
        }
        let motor = match nombre {
            "coreano_2" => Motor::Coreano(coreano::Coreano::nuevo(false)),
            "coreano_3" => Motor::Coreano(coreano::Coreano::nuevo(true)),
            "japones" => Motor::Japones(japones::Japones::default()),
            "pinyin" => Motor::Chino(chino::Chino::nuevo(false)),
            "zhuyin" => Motor::Chino(chino::Chino::nuevo(true)),
            _ => return None,
        };
        Some(Metodo { motor, etiqueta })
    }

    fn vacio(&self) -> bool {
        match &self.motor {
            Motor::Coreano(c) => c.preedicion().is_empty(),
            Motor::Japones(j) => j.vacio(),
            Motor::Chino(c) => c.vacio(),
        }
    }

    /// Escribe lo que esté a medias.
    pub fn cerrar(&mut self) -> String {
        match &mut self.motor {
            Motor::Coreano(c) => c.cerrar(),
            Motor::Japones(j) => j.cerrar(),
            Motor::Chino(c) => c.cerrar(),
        }
    }

    pub fn panel(&self) -> Option<Panel> {
        if self.vacio() {
            return None;
        }
        let (preedicion, todas, elegida): (String, Vec<&String>, usize) = match &self.motor {
            Motor::Coreano(c) => (c.preedicion(), Vec::new(), 0),
            Motor::Japones(j) => match j.segmentos.get(j.actual) {
                Some(s) => (j.preedicion(), s.candidatas.iter().collect(), s.elegida),
                None => (j.preedicion(), Vec::new(), 0),
            },
            Motor::Chino(c) => (c.preedicion(), c.candidatas.iter().map(|x| &x.1).collect(), c.elegida),
        };
        let desde = elegida - elegida % PAGINA;
        let candidatas = todas.iter().skip(desde).take(PAGINA).map(|s| String::from(s.as_str())).collect();
        Some(Panel { metodo: self.etiqueta, preedicion, candidatas, elegida: elegida - desde })
    }

    /// `t` es la tecla con la distribución puesta; `fisica`, lo que daría en el
    /// teclado de EE. UU. (con mayúsculas), que es de lo que parten coreano y
    /// zhuyin.
    pub fn tecla(&mut self, t: &Tecla, fisica: Option<char>) -> Hecho {
        let usada = |texto: String| Hecho { usada: true, texto };
        // Los atajos cierran lo pendiente y siguen su camino.
        if t.ctrl || t.alt || t.superior {
            return Hecho { usada: false, texto: self.cerrar() };
        }
        let latina = t.caracter.filter(char::is_ascii_graphic).or(fisica.filter(char::is_ascii_graphic));
        let vacio = self.vacio();
        let entrar = t.es_entrar();
        let espacio = t.caracter == Some(' ');
        match &mut self.motor {
            Motor::Coreano(c) => {
                if t.codigo == tecla::RETROCESO && c.borrar() {
                    return usada(String::new());
                }
                if let Some(salida) = fisica.and_then(|f| c.tecla(f)) {
                    return usada(salida);
                }
            }
            Motor::Japones(j) => match t.codigo {
                _ if vacio => {
                    if let Some(c) = latina {
                        j.tecla(c);
                        return usada(String::new());
                    }
                }
                tecla::ESCAPE => {
                    j.deshacer();
                    return usada(String::new());
                }
                tecla::RETROCESO => {
                    j.borrar();
                    return usada(String::new());
                }
                tecla::IZQUIERDA if j.convirtiendo() => {
                    j.mover(-1);
                    return usada(String::new());
                }
                tecla::DERECHA if j.convirtiendo() => {
                    j.mover(1);
                    return usada(String::new());
                }
                tecla::ARRIBA if j.convirtiendo() => {
                    j.otra(-1);
                    return usada(String::new());
                }
                tecla::ABAJO if j.convirtiendo() => {
                    j.otra(1);
                    return usada(String::new());
                }
                _ if entrar => return usada(j.cerrar()),
                _ if espacio => {
                    j.convertir();
                    return usada(String::new());
                }
                _ => {
                    if let Some(c) = latina {
                        if j.convirtiendo()
                            && let Some(n) = c.to_digit(10).filter(|n| *n >= 1)
                        {
                            if let Some(s) = j.segmentos.get_mut(j.actual) {
                                let i = s.elegida - s.elegida % PAGINA + n as usize - 1;
                                if i < s.candidatas.len() {
                                    s.elegida = i;
                                }
                            }
                            return usada(String::new());
                        }
                        // Escribir de nuevo da por buena la conversión.
                        let antes = if j.convirtiendo() { j.cerrar() } else { String::new() };
                        j.tecla(c);
                        return usada(antes);
                    }
                }
            },
            Motor::Chino(ch) => match t.codigo {
                tecla::ESCAPE if !vacio => {
                    ch.cerrar();
                    return usada(String::new());
                }
                tecla::RETROCESO if !vacio => {
                    ch.borrar();
                    return usada(String::new());
                }
                tecla::ARRIBA | tecla::IZQUIERDA if !vacio => {
                    ch.otra(-1);
                    return usada(String::new());
                }
                tecla::ABAJO | tecla::DERECHA if !vacio => {
                    ch.otra(1);
                    return usada(String::new());
                }
                tecla::RE_PAG if !vacio => {
                    ch.otra(-(PAGINA as isize));
                    return usada(String::new());
                }
                tecla::AV_PAG if !vacio => {
                    ch.otra(PAGINA as isize);
                    return usada(String::new());
                }
                _ if entrar && !vacio => return usada(ch.cerrar()),
                _ if espacio && !vacio => {
                    let texto = if ch.espacio() { ch.elegir(ch.elegida) } else { String::new() };
                    return usada(texto);
                }
                _ => {
                    // En zhuyin los dígitos son símbolos; se elige con ellos
                    // solo cuando la sílaba ya acabó.
                    let numero = latina.and_then(|c| c.to_digit(10)).filter(|n| *n >= 1);
                    if let Some(n) = numero
                        && !vacio
                        && !ch.candidatas.is_empty()
                        && !(ch.es_zhuyin() && !ch.cerrada())
                    {
                        let i = ch.elegida - ch.elegida % PAGINA + n as usize - 1;
                        return usada(ch.elegir(i));
                    }
                    let c = if ch.es_zhuyin() { fisica } else { latina };
                    if c.is_some_and(|c| ch.tecla(c)) {
                        return usada(String::new());
                    }
                }
            },
        }
        Hecho { usada: false, texto: self.cerrar() }
    }
}
