//! Lo que el ancla levantó y negó. Va en memoria; lo levantado y lo negado se
//! guardan aparte para que un programa que insiste no borre lo levantado.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::tiempo::FechaHora;

const MAXIMO: usize = 100;
const MAXIMO_LINEA: usize = 240;
/// Lo que cabe holgado en una respuesta.
const MAXIMO_BYTES: usize = 48 * 1024;

struct Linea {
    numero: u64,
    persona: String,
    texto: String,
}

#[derive(Default)]
pub struct Registro {
    hechas: VecDeque<Linea>,
    negadas: VecDeque<Linea>,
    numero: u64,
}

impl Registro {
    fn poner(&mut self, negada: bool, persona: &str, que: &str) {
        let mut texto = format!("{} · {}: {}", FechaHora::ahora(), persona, que);
        let mut largo = texto.len().min(MAXIMO_LINEA);
        while !texto.is_char_boundary(largo) {
            largo -= 1;
        }
        texto.truncate(largo);
        self.numero += 1;
        let cola = if negada { &mut self.negadas } else { &mut self.hechas };
        if cola.len() == MAXIMO {
            cola.pop_front();
        }
        cola.push_back(Linea { numero: self.numero, persona: String::from(persona), texto });
    }

    pub fn hecho(&mut self, persona: &str, que: &str) {
        self.poner(false, persona, que);
    }

    pub fn negado(&mut self, persona: &str, que: &str) {
        self.poner(true, persona, &format!("negado: {}", que));
    }

    /// En orden; con `de`, solo las de esa persona.
    pub fn lineas(&self, de: Option<&str>) -> Vec<String> {
        let mut todas: Vec<&Linea> =
            self.hechas.iter().chain(&self.negadas).filter(|l| de.is_none_or(|p| l.persona == p)).collect();
        todas.sort_by_key(|l| l.numero);
        let (mut desde, mut bytes) = (todas.len(), 0);
        while desde > 0 && bytes + todas[desde - 1].texto.len() + 4 <= MAXIMO_BYTES {
            desde -= 1;
            bytes += todas[desde].texto.len() + 4;
        }
        todas[desde..].iter().map(|l| l.texto.clone()).collect()
    }
}
