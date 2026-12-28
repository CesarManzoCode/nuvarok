//! Qué programa puede usar qué. Lo decide el dueño de la máquina; mientras no
//! decida, se permite, como en un Linux normal. Con los programas que hacen lo
//! que se les pide (el intérprete y las aplicaciones) se le pregunta la primera
//! vez, para que lanzarlos no sea un permiso (E-420).

use alloc::string::String;
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clase {
    Camara,
    Television,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Permitir,
    Negar,
    /// Se le pregunta al dueño cada vez que un programa la quiera abrir por
    /// primera vez.
    Preguntar,
}

impl Clase {
    pub fn numero(self) -> u32 {
        match self {
            Clase::Camara => 0,
            Clase::Television => 1,
        }
    }

    pub fn de_numero(n: u32) -> Option<Clase> {
        match n {
            0 => Some(Clase::Camara),
            1 => Some(Clase::Television),
            _ => None,
        }
    }

    pub fn nombre(self) -> &'static str {
        match self {
            Clase::Camara => "las cámaras",
            Clase::Television => "la televisión",
        }
    }

    /// Como se escribe en la configuración, en las órdenes y en lo guardado.
    pub fn palabra(self) -> &'static str {
        match self {
            Clase::Camara => "camara",
            Clase::Television => "tv",
        }
    }

    pub fn de_palabra(p: &str) -> Option<Clase> {
        [Clase::Camara, Clase::Television].into_iter().find(|c| c.palabra() == p)
    }
}

impl Decision {
    pub fn numero(self) -> u32 {
        match self {
            Decision::Permitir => 0,
            Decision::Negar => 1,
            Decision::Preguntar => 2,
        }
    }

    pub fn de_numero(n: u32) -> Option<Decision> {
        match n {
            0 => Some(Decision::Permitir),
            1 => Some(Decision::Negar),
            2 => Some(Decision::Preguntar),
            _ => None,
        }
    }

    pub fn palabra(self) -> &'static str {
        match self {
            Decision::Permitir => "permitir",
            Decision::Negar => "negar",
            Decision::Preguntar => "preguntar",
        }
    }

    pub fn de_palabra(p: &str) -> Option<Decision> {
        [Decision::Permitir, Decision::Negar, Decision::Preguntar].into_iter().find(|d| d.palabra() == p)
    }
}

/// Los que, sin regla, esperan a que el dueño diga.
const PREGUNTAN: [&str; 2] = ["interprete", "aplicaciones"];

/// Con esto empieza lo que contesta el servicio cuando falta que el dueño decida.
pub const PREGUNTA: &str = "el dueño aún no decidió si «";

/// El programa por el que hay que preguntar, si `texto` es esa respuesta.
pub fn quien_pregunta(texto: &str) -> Option<&str> {
    texto.strip_prefix(PREGUNTA)?.split_once('»').map(|x| x.0)
}

/// Programas con regla propia como mucho.
const MAX_REGLAS: usize = 1024;
/// Lo que mide como mucho el nombre de un programa.
pub const MAX_NOMBRE: usize = 64;

/// Una regla: programa (vacío: los que no tienen otra), clase y decisión.
pub type Regla = (String, Clase, Decision);

/// Las reglas guardadas (las que el dueño fue decidiendo) y las de la
/// configuración, que mandan sobre ellas y no se guardan aquí.
#[derive(Default)]
pub struct Permisos {
    guardadas: Vec<Regla>,
    configuradas: Vec<Regla>,
}

/// Un nombre que se puede guardar: sin saltos ni tabuladores.
pub fn nombre_valido(programa: &str) -> bool {
    programa.len() <= MAX_NOMBRE && !programa.bytes().any(|b| b < 0x20)
}

impl Permisos {
    /// Lo que toca a `programa`. El nombre vacío es el del dueño.
    pub fn decidir(&self, programa: &str, clase: Clase) -> Decision {
        if programa.is_empty() {
            return Decision::Permitir;
        }
        let en = |reglas: &[Regla], quien: &str| reglas.iter().find(|(p, c, _)| p == quien && *c == clase).map(|(_, _, d)| *d);
        // Lo dicho de ese programa vale más que lo dicho de todos.
        en(&self.configuradas, programa)
            .or_else(|| en(&self.guardadas, programa))
            .or_else(|| en(&self.configuradas, ""))
            .or_else(|| en(&self.guardadas, ""))
            .unwrap_or(if PREGUNTAN.contains(&programa) { Decision::Preguntar } else { Decision::Permitir })
    }

    /// Con `programa` vacío cambia lo que toca a los que no tienen regla. Sin
    /// decisión, quita la regla. `false` si ya no caben más o el nombre no vale.
    pub fn fijar(&mut self, programa: &str, clase: Clase, decision: Option<Decision>) -> bool {
        if !nombre_valido(programa) {
            return false;
        }
        self.guardadas.retain(|(p, c, _)| !(p == programa && *c == clase));
        let Some(d) = decision else { return true };
        if self.guardadas.len() >= MAX_REGLAS {
            return false;
        }
        self.guardadas.push((String::from(programa), clase, d));
        true
    }

    /// Cambia las reglas de la configuración enteras.
    pub fn configurar(&mut self, reglas: Vec<Regla>) {
        self.configuradas = reglas;
        self.configuradas.retain(|r| nombre_valido(&r.0));
        self.configuradas.truncate(MAX_REGLAS);
    }

    /// Las reglas que valen: las de la configuración y las guardadas que ninguna
    /// de aquellas tapa.
    pub fn lista(&self) -> Vec<Regla> {
        let mut l = self.configuradas.clone();
        for r in &self.guardadas {
            if !l.iter().any(|x| x.0 == r.0 && x.1 == r.1) {
                l.push(r.clone());
            }
        }
        l
    }

    /// Lo guardado como texto, una regla por línea.
    pub fn escribir(&self) -> String {
        let mut t = String::new();
        for (programa, clase, decision) in &self.guardadas {
            for trozo in [clase.palabra(), "\t", decision.palabra(), "\t", programa.as_str(), "\n"] {
                t.push_str(trozo);
            }
        }
        t
    }

    /// Junta lo leído con lo que ya se hubiera decidido en este arranque, que
    /// manda. Contesta cuántas líneas no se entendieron.
    pub fn leer(&mut self, texto: &str) -> usize {
        let mut malas = 0;
        for linea in texto.lines().filter(|l| !l.is_empty()) {
            let mut partes = linea.splitn(3, '\t');
            let regla = (partes.next().and_then(Clase::de_palabra), partes.next().and_then(Decision::de_palabra), partes.next());
            let (Some(c), Some(d), Some(p)) = regla else {
                malas += 1;
                continue;
            };
            if !self.guardadas.iter().any(|x| x.0 == p && x.1 == c) && !self.fijar(p, c, Some(d)) {
                malas += 1;
            }
        }
        malas
    }
}
