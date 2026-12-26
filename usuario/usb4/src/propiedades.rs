//! Las propiedades con las que un equipo se presenta a otro por el cable: un
//! árbol de directorios en un bloque de palabras.
//!
//! La raíz empieza con su marca y su largo; cada directorio de adentro, con su
//! identificador. Una entrada son cuatro palabras: ocho letras de nombre, el
//! tipo con el largo, y el valor o dónde está. Los textos van con la primera
//! letra en el byte alto de cada palabra.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use controlador::Fallo;

const MARCA: u32 = 0x5558_4401;
const DIRECTORIO: u32 = 0x44;
const DATOS: u32 = 0x64;
const TEXTO: u32 = 0x74;
const NUMERO: u32 = 0x76;

/// Lo más que se acepta de otro equipo. Sin esto, un directorio que se apunta a
/// sí mismo no terminaría nunca.
const MAX_NIVEL: u32 = 4;
const MAX_ENTRADAS: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Valor {
    Numero(u32),
    Texto(String),
    Datos(Vec<u8>),
    Directorio(Directorio),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Directorio {
    /// Qué clase de directorio es; la raíz no lleva.
    pub clase: Option<[u32; 4]>,
    pub entradas: Vec<(String, Valor)>,
}

fn a_bytes(palabras: &[u32]) -> Vec<u8> {
    palabras.iter().flat_map(|p| p.to_be_bytes()).collect()
}

fn a_palabras(bytes: &[u8]) -> Vec<u32> {
    bytes
        .chunks(4)
        .map(|b| b.iter().enumerate().fold(0, |v, (n, x)| v | u32::from(*x) << (24 - 8 * n)))
        .collect()
}

fn a_texto(bytes: &[u8]) -> String {
    let fin = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..fin]).chars().filter(|c| !c.is_control()).collect()
}

/// Un texto ocupa palabras enteras y siempre termina en cero.
fn de_texto(t: &str) -> Vec<u32> {
    let mut b = t.as_bytes().to_vec();
    b.push(0);
    a_palabras(&b)
}

impl Directorio {
    pub fn poner(&mut self, nombre: &str, valor: Valor) {
        self.entradas.push((nombre.to_string(), valor));
    }

    pub fn numero(&self, nombre: &str) -> Option<u32> {
        self.entradas.iter().find_map(|(n, v)| match v {
            Valor::Numero(x) if n == nombre => Some(*x),
            _ => None,
        })
    }

    pub fn texto(&self, nombre: &str) -> Option<&str> {
        self.entradas.iter().find_map(|(n, v)| match v {
            Valor::Texto(x) if n == nombre => Some(x.as_str()),
            _ => None,
        })
    }

    pub fn directorio(&self, nombre: &str) -> Option<&Directorio> {
        self.entradas.iter().find_map(|(n, v)| match v {
            Valor::Directorio(x) if n == nombre => Some(x),
            _ => None,
        })
    }

    // --- Leer ---

    pub fn leer(bloque: &[u32]) -> Result<Directorio, Fallo> {
        let largo = match bloque {
            [MARCA, largo, ..] => *largo as usize,
            _ => return Err(Fallo::protocolo("el bloque de propiedades no empieza con su marca")),
        };
        let mut quedan = MAX_ENTRADAS;
        Directorio::leer_en(bloque, 2, largo, None, 0, &mut quedan)
    }

    fn leer_en(
        bloque: &[u32],
        desde: usize,
        largo: usize,
        clase: Option<[u32; 4]>,
        nivel: u32,
        quedan: &mut usize,
    ) -> Result<Directorio, Fallo> {
        let entradas = trozo(bloque, desde, largo)?;
        let mut d = Directorio { clase, entradas: Vec::new() };
        for e in entradas.chunks_exact(4) {
            *quedan = quedan.checked_sub(1).ok_or_else(|| Fallo::protocolo("demasiadas propiedades"))?;
            let nombre = a_texto(&a_bytes(&e[..2]));
            let (largo, valor) = ((e[2] & 0xFFFF) as usize, e[3]);
            let v = match e[2] >> 24 {
                NUMERO => Valor::Numero(valor),
                TEXTO => Valor::Texto(a_texto(&a_bytes(trozo(bloque, valor as usize, largo)?))),
                DATOS => Valor::Datos(a_bytes(trozo(bloque, valor as usize, largo)?)),
                DIRECTORIO => {
                    if nivel >= MAX_NIVEL {
                        return Err(Fallo::protocolo("directorios de propiedades demasiado anidados"));
                    }
                    let [a, b, c, d, ..] = *trozo(bloque, valor as usize, largo)? else {
                        return Err(Fallo::protocolo(format!("el directorio {} no trae su identificador", nombre)));
                    };
                    let dentro = valor as usize + 4;
                    Valor::Directorio(Directorio::leer_en(bloque, dentro, largo - 4, Some([a, b, c, d]), nivel + 1, quedan)?)
                }
                // Un tipo que todavía no existe no estorba a los demás.
                _ => continue,
            };
            d.entradas.push((nombre, v));
        }
        Ok(d)
    }

    // --- Escribir ---

    pub fn escribir(&self) -> Vec<u32> {
        let mut b = Vec::new();
        self.escribir_en(&mut b);
        b
    }

    /// Lo que ocupan el encabezado y las entradas.
    fn largo(&self) -> usize {
        self.entradas.len() * 4 + if self.clase.is_some() { 4 } else { 2 }
    }

    fn escribir_en(&self, b: &mut Vec<u32>) {
        let cabeza = b.len();
        match self.clase {
            Some(c) => b.extend_from_slice(&c),
            None => b.extend_from_slice(&[MARCA, (self.entradas.len() * 4) as u32]),
        }
        let primera = b.len();
        b.resize(cabeza + self.largo(), 0);
        let mut puestas = Vec::with_capacity(self.entradas.len());
        // Primero los datos de este directorio y después los de adentro.
        for (_, v) in &self.entradas {
            let datos = match v {
                Valor::Texto(t) => de_texto(t),
                Valor::Datos(d) => a_palabras(d),
                _ => Vec::new(),
            };
            puestas.push((datos.len(), b.len()));
            b.extend_from_slice(&datos);
        }
        // Una palabra de separación por cada directorio de adentro.
        let dentro = self.entradas.iter().filter(|(_, v)| matches!(v, Valor::Directorio(_))).count();
        b.resize(b.len() + dentro, 0);
        for (n, ((nombre, v), (largo, donde))) in self.entradas.iter().zip(puestas).enumerate() {
            let (tipo, largo, valor) = match v {
                Valor::Numero(x) => (NUMERO, 1, *x),
                Valor::Texto(_) => (TEXTO, largo, donde as u32),
                Valor::Datos(_) => (DATOS, largo, donde as u32),
                Valor::Directorio(d) => {
                    let donde = b.len() as u32;
                    d.escribir_en(b);
                    (DIRECTORIO, d.largo(), donde)
                }
            };
            let mut letras = [0u8; 8];
            for (d, l) in letras.iter_mut().zip(nombre.bytes()) {
                *d = l;
            }
            let clave = a_palabras(&letras);
            let lugar = primera + n * 4;
            b[lugar..lugar + 2].copy_from_slice(&clave);
            b[lugar + 2] = tipo << 24 | largo as u32 & 0xFFFF;
            b[lugar + 3] = valor;
        }
    }
}

fn trozo(bloque: &[u32], desde: usize, largo: usize) -> Result<&[u32], Fallo> {
    desde
        .checked_add(largo)
        .and_then(|fin| bloque.get(desde..fin))
        .ok_or_else(|| Fallo::protocolo(format!("una propiedad se sale del bloque ({}+{} de {})", desde, largo, bloque.len())))
}
