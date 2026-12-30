//! Lo que `sistema` dice de la pantalla bloqueada: de quién es, cuántas letras
//! van y el último mensaje. La contraseña la comprueba él; cómo se ve está en
//! `bloqueo`.

use alloc::string::String;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cerrojo {
    pub persona: String,
    pub puntos: u32,
    pub mensaje: String,
}
