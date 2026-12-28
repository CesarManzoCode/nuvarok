//! Lo que las interfaces muestran de los aparatos, en un solo sitio: qué es
//! cada uno, su renglón en una lista y cómo se le nombra en una orden.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use bluetooth_pila::datos::{Direccion, TipoDireccion};
use bluetooth_pila::seguridad::Pregunta;

use crate::protocolo::{Aparato, SIN_BATERIA};

/// Qué es, por la clase (BR/EDR) o la apariencia (LE); "" si no se sabe.
/// Valores de Assigned Numbers (Class of Device y Appearance Values).
pub fn tipo(a: &Aparato) -> &'static str {
    let (mayor, menor) = ((a.clase >> 8) & 0x1f, (a.clase >> 2) & 0x3f);
    match mayor {
        1 => return "computadora",
        2 => return "teléfono",
        3 => return "punto de red",
        4 => {
            return match menor {
                1 | 2 => "auriculares con micrófono",
                4 => "micrófono",
                5 => "altavoz",
                6 => "auriculares",
                _ => "audio o video",
            };
        }
        5 => {
            return match menor >> 4 {
                1 => "teclado",
                2 => "ratón",
                3 => "teclado y ratón",
                _ => "periférico",
            };
        }
        6 => return "impresora o cámara",
        7 => return "vestible",
        _ => {}
    }
    match a.apariencia >> 6 {
        0x001 => "teléfono",
        0x002 => "computadora",
        0x00f => match a.apariencia & 0x3f {
            1 => "teclado",
            2 => "ratón",
            3 | 4 => "mando",
            9 => "panel táctil",
            _ => "aparato de entrada",
        },
        0x021 => "altavoz",
        0x025 => "auriculares",
        _ => "",
    }
}

/// `85%`, o "" si no se sabe.
pub fn bateria(a: &Aparato) -> String {
    if a.bateria == SIN_BATERIA { String::new() } else { format!("{}%", a.bateria) }
}

pub fn nombre(a: &Aparato) -> String {
    if a.nombre.is_empty() { format!("{}", a.direccion) } else { a.nombre.clone() }
}

/// `conectado, emparejado, batería 80%`.
pub fn situacion(a: &Aparato) -> String {
    let mut v: Vec<String> = Vec::new();
    if a.conectado {
        v.push(String::from("conectado"));
    }
    if a.emparejado {
        v.push(String::from(if a.confiado { "emparejado y de confianza" } else { "emparejado" }));
    }
    let b = bateria(a);
    if !b.is_empty() {
        v.push(format!("batería {b}"));
    }
    let t = tipo(a);
    if !t.is_empty() {
        v.push(String::from(t));
    }
    v.join(", ")
}

/// El aparato que se nombra: por su número en la lista (desde 1), su dirección
/// o el comienzo de su nombre.
pub fn elegir<'a>(lista: &'a [Aparato], que: &str) -> Result<&'a Aparato, String> {
    if let Ok(n) = que.parse::<usize>() {
        return n.checked_sub(1).and_then(|i| lista.get(i)).ok_or_else(|| format!("no hay un aparato número {n}"));
    }
    if let Some(d) = Direccion::leer(que, TipoDireccion::Bredr) {
        return lista.iter().find(|a| a.direccion.bytes == d.bytes).ok_or_else(|| format!("no se conoce {d} (búsquelo primero)"));
    }
    let buscado = que.to_lowercase();
    let mut hallados = lista.iter().filter(|a| a.nombre.to_lowercase().starts_with(&buscado));
    match (hallados.next(), hallados.next()) {
        (Some(a), None) => Ok(a),
        (Some(a), Some(_)) => lista
            .iter()
            .find(|x| x.nombre.to_lowercase() == buscado)
            .ok_or_else(|| format!("hay varios aparatos que empiezan por «{que}» (p. ej. «{}»): use su número", nombre(a))),
        (None, _) => Err(format!("no hay un aparato «{que}» (búsquelo primero)")),
    }
}

/// Lo que se le dice o pregunta al usuario al emparejar, y si espera respuesta.
pub fn pregunta(p: &Pregunta) -> (String, bool) {
    match p {
        Pregunta::Confirmar(n) => (format!("¿El aparato muestra el código {n:06}?"), true),
        Pregunta::Mostrar(n) => (format!("Escriba {n:06} en el aparato y pulse Enter allí"), false),
        Pregunta::PedirClave => (String::from("Escriba el código que muestra el aparato"), true),
        Pregunta::PedirPin => (String::from("Escriba el PIN del aparato (suele ser 0000 o 1234)"), true),
        Pregunta::Autorizar => (String::from("¿Permitir que se empareje?"), true),
    }
}
