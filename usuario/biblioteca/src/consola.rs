//! Salida de texto por la consola del núcleo.
//!
//! `escribir` manda texto con `ConsolaEscribir`; las macros `print!`,
//! `println!`, `eprint!` y `eprintln!` (exportadas en la raíz de la biblioteca)
//! dan formato sin reservar memoria: arman cada llamada en un búfer de pila y
//! lo entregan al núcleo de una vez, de modo que las líneas de hilos distintos
//! no se mezclan salvo que superen el búfer.
//!
//! Los errores (`eprint!`, `eprintln!`) salen en rojo. Los colores son
//! secuencias ANSI (`\x1b[31m` …), que la consola del núcleo interpreta.

use core::fmt::{self, Display, Write};

use crate::llamada::{self, Error};

/// Bytes máximos que se entregan al núcleo en una sola llamada.
const MAXIMO_POR_LLAMADA: usize = 4096;

/// Secuencias ANSI de color y estilo.
pub mod color {
    pub const REINICIAR: &str = "\x1b[0m";
    pub const NEGRITA: &str = "\x1b[1m";
    pub const TENUE: &str = "\x1b[2m";
    pub const SUBRAYADO: &str = "\x1b[4m";

    pub const NEGRO: &str = "\x1b[30m";
    pub const ROJO: &str = "\x1b[31m";
    pub const VERDE: &str = "\x1b[32m";
    pub const AMARILLO: &str = "\x1b[33m";
    pub const AZUL: &str = "\x1b[34m";
    pub const MAGENTA: &str = "\x1b[35m";
    pub const CIAN: &str = "\x1b[36m";
    pub const BLANCO: &str = "\x1b[37m";

    pub const GRIS: &str = "\x1b[90m";
    pub const ROJO_VIVO: &str = "\x1b[91m";
    pub const VERDE_VIVO: &str = "\x1b[92m";
    pub const AMARILLO_VIVO: &str = "\x1b[93m";
    pub const AZUL_VIVO: &str = "\x1b[94m";
    pub const MAGENTA_VIVO: &str = "\x1b[95m";
    pub const CIAN_VIVO: &str = "\x1b[96m";
    pub const BLANCO_VIVO: &str = "\x1b[97m";
}

/// Un valor que se escribe con un color y vuelve al color normal al terminar.
pub struct Coloreado<T: Display> {
    color: &'static str,
    valor: T,
}

/// Envuelve un valor para escribirlo con el color dado (ver `color`).
pub fn colorear<T: Display>(color: &'static str, valor: T) -> Coloreado<T> {
    Coloreado { color, valor }
}

impl<T: Display> Display for Coloreado<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}{}", self.color, self.valor, color::REINICIAR)
    }
}

/// Escribe texto en la consola del núcleo (y en su registro).
pub fn escribir(texto: &str) -> Result<(), Error> {
    let mut resto = texto;
    while !resto.is_empty() {
        let mut corte = resto.len().min(MAXIMO_POR_LLAMADA);
        // Nunca se parte un carácter: el índice 0 siempre es frontera, y como
        // un carácter mide a lo más 4 bytes el corte retrocede a lo más 3.
        while !resto.is_char_boundary(corte) {
            corte -= 1;
        }
        let (parte, sobrante) = resto.split_at(corte);
        llamada::consola_escribir(parte)?;
        resto = sobrante;
    }
    Ok(())
}

/// Columnas y filas de la consola del núcleo. `NoEncontrado` si la máquina no
/// tiene pantalla. Pueden cambiar si un programa cambia la pantalla.
pub fn tamano() -> Result<(u32, u32), Error> {
    llamada::consola_info()
}

/// Búfer de pila que junta el texto con formato y lo entrega de una vez.
pub struct Linea {
    datos: [u8; 512],
    largo: usize,
}

impl Linea {
    pub const fn nueva() -> Linea {
        Linea {
            datos: [0; 512],
            largo: 0,
        }
    }

    /// Entrega al núcleo lo acumulado.
    pub fn vaciar(&mut self) {
        if self.largo == 0 {
            return;
        }
        // Solo se copian `&str` completos, así que lo acumulado es UTF-8 válido.
        let texto = core::str::from_utf8(&self.datos[..self.largo]).unwrap_or("[texto inválido]");
        // Un error de la consola no se puede mostrar en la consola.
        let _ = escribir(texto);
        self.largo = 0;
    }
}

impl Default for Linea {
    fn default() -> Linea {
        Linea::nueva()
    }
}

impl Write for Linea {
    fn write_str(&mut self, texto: &str) -> fmt::Result {
        if texto.len() > self.datos.len() - self.largo {
            self.vaciar();
        }
        if texto.len() > self.datos.len() {
            // No cabe ni en un búfer vacío: se entrega directo.
            let _ = escribir(texto);
            return Ok(());
        }
        self.datos[self.largo..self.largo + texto.len()].copy_from_slice(texto.as_bytes());
        self.largo += texto.len();
        Ok(())
    }
}

impl Drop for Linea {
    fn drop(&mut self) {
        self.vaciar();
    }
}

/// Escribe texto con formato (lo usan `print!` y `println!`).
pub fn imprimir(argumentos: fmt::Arguments<'_>) {
    let mut linea = Linea::nueva();
    // `Linea` no falla; un `Display` que devuelva error solo corta su texto.
    let _ = linea.write_fmt(argumentos);
}

/// Escribe texto con formato en rojo (lo usan `eprint!` y `eprintln!`).
pub fn imprimir_error(argumentos: fmt::Arguments<'_>) {
    let mut linea = Linea::nueva();
    let _ = linea.write_str(color::ROJO);
    let _ = linea.write_fmt(argumentos);
    let _ = linea.write_str(color::REINICIAR);
}

/// Escribe texto con formato sin salto de línea.
#[macro_export]
macro_rules! print {
    ($($argumentos:tt)*) => {
        $crate::consola::imprimir(::core::format_args!($($argumentos)*))
    };
}

/// Escribe texto con formato y un salto de línea.
#[macro_export]
macro_rules! println {
    () => {
        $crate::consola::imprimir(::core::format_args!("\n"))
    };
    ($($argumentos:tt)*) => {
        $crate::consola::imprimir(::core::format_args!(
            "{}\n",
            ::core::format_args!($($argumentos)*)
        ))
    };
}

/// Escribe en rojo texto con formato, sin salto de línea.
#[macro_export]
macro_rules! eprint {
    ($($argumentos:tt)*) => {
        $crate::consola::imprimir_error(::core::format_args!($($argumentos)*))
    };
}

/// Escribe en rojo texto con formato y un salto de línea.
#[macro_export]
macro_rules! eprintln {
    () => {
        $crate::consola::imprimir_error(::core::format_args!("\n"))
    };
    ($($argumentos:tt)*) => {
        $crate::consola::imprimir_error(::core::format_args!(
            "{}\n",
            ::core::format_args!($($argumentos)*)
        ))
    };
}
