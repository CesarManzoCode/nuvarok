//! Registro del servicio: las últimas líneas de lo que pasó (cada orden al
//! controlador que falló, cada aparato que se enumeró, cada descriptor). No
//! sale por la consola salvo los errores (`error!`); los clientes lo leen con
//! la operación `REGISTRO` y `inicio` lo muestra en sus pruebas.

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;
use core::fmt::Write;

use biblioteca::sinc::Mutex;

/// Líneas que se guardan.
const MAX_LINEAS: usize = 600;
/// Largo máximo de una línea.
const MAX_LARGO_LINEA: usize = 300;

struct Registro {
    lineas: VecDeque<String>,
    /// Número de la primera línea guardada.
    primera: u32,
}

static REGISTRO: Mutex<Registro> = Mutex::new(Registro { lineas: VecDeque::new(), primera: 0 });

/// Anota una línea.
pub fn anotar(argumentos: fmt::Arguments<'_>) {
    let mut linea = String::new();
    let _ = linea.write_fmt(argumentos);
    if linea.len() > MAX_LARGO_LINEA {
        let mut corte = MAX_LARGO_LINEA;
        while !linea.is_char_boundary(corte) {
            corte -= 1;
        }
        linea.truncate(corte);
    }
    let mut r = REGISTRO.tomar();
    if r.lineas.len() >= MAX_LINEAS {
        r.lineas.pop_front();
        r.primera = r.primera.wrapping_add(1);
    }
    r.lineas.push_back(linea);
}

/// Las líneas desde la número `desde` hasta llenar `maximo_bytes`: el texto
/// (una línea por renglón), cuántas líneas son, el número de la siguiente y
/// cuántas quedan sin entregar.
pub fn leer(desde: u32, maximo_bytes: usize) -> (Vec<u8>, u32, u32, u32) {
    let r = REGISTRO.tomar();
    let inicio = desde.max(r.primera);
    let mut texto = Vec::new();
    let mut cantidad = 0u32;
    let mut numero = inicio;
    let mut indice = (inicio - r.primera) as usize;
    while let Some(linea) = r.lineas.get(indice) {
        if !texto.is_empty() && texto.len() + linea.len() + 1 > maximo_bytes {
            break;
        }
        texto.extend_from_slice(linea.as_bytes());
        texto.push(b'\n');
        cantidad += 1;
        numero += 1;
        indice += 1;
    }
    let restantes = (r.lineas.len().saturating_sub(indice)) as u32;
    (texto, cantidad, numero, restantes)
}

/// Anota una línea del registro.
#[macro_export]
macro_rules! nota {
    ($($argumentos:tt)*) => {
        $crate::registro::anotar(::core::format_args!($($argumentos)*))
    };
}

/// Anota una línea que empieza con `ERROR ` y la muestra en la consola (un
/// fallo, completo).
#[macro_export]
macro_rules! error {
    ($($argumentos:tt)*) => {{
        $crate::registro::anotar(::core::format_args!("ERROR {}", ::core::format_args!($($argumentos)*)));
        biblioteca::eprintln!("usb: {}", ::core::format_args!($($argumentos)*));
    }};
}
