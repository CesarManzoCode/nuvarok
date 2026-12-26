//! Qué programa puede usar qué. Lo decide el dueño de la máquina; mientras no
//! decida, se permite, como en un Linux normal.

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
}

/// Programas con regla propia como mucho.
const MAX_REGLAS: usize = 1024;

pub struct Permisos {
    por_defecto: [Decision; 2],
    reglas: Vec<(String, Clase, Decision)>,
}

impl Default for Permisos {
    fn default() -> Permisos {
        Permisos { por_defecto: [Decision::Permitir; 2], reglas: Vec::new() }
    }
}

impl Permisos {
    /// Lo que toca a `programa`. El nombre vacío es el del dueño.
    pub fn decidir(&self, programa: &str, clase: Clase) -> Decision {
        if programa.is_empty() {
            return Decision::Permitir;
        }
        self.reglas
            .iter()
            .find(|(p, c, _)| p == programa && *c == clase)
            .map_or(self.por_defecto[clase.numero() as usize], |(_, _, d)| *d)
    }

    /// Con `programa` vacío cambia lo que toca a los que no tienen regla. Sin
    /// decisión, quita la regla. `false` si ya no caben más.
    pub fn fijar(&mut self, programa: &str, clase: Clase, decision: Option<Decision>) -> bool {
        if programa.is_empty() {
            self.por_defecto[clase.numero() as usize] = decision.unwrap_or(Decision::Permitir);
            return true;
        }
        self.reglas.retain(|(p, c, _)| !(p == programa && *c == clase));
        let Some(d) = decision else { return true };
        if self.reglas.len() >= MAX_REGLAS {
            return false;
        }
        self.reglas.push((String::from(programa), clase, d));
        true
    }

    /// Las reglas; las de nombre vacío son las de los demás programas.
    pub fn lista(&self) -> Vec<(String, Clase, Decision)> {
        let mut l = alloc::vec![
            (String::new(), Clase::Camara, self.por_defecto[0]),
            (String::new(), Clase::Television, self.por_defecto[1]),
        ];
        l.extend(self.reglas.iter().cloned());
        l
    }
}
