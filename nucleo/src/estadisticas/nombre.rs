//! Nombres de nodos armados al vuelo, sin memoria dinámica.

use core::fmt;

use comun::estadisticas::MAX_NOMBRE;

/// Un nombre de nodo en un búfer propio (lo que cabe en `MAX_NOMBRE` bytes).
pub struct Nombre {
    bytes: [u8; MAX_NOMBRE],
    largo: usize,
}

impl Nombre {
    pub const fn nuevo() -> Nombre {
        Nombre { bytes: [0; MAX_NOMBRE], largo: 0 }
    }

    /// El nombre armado hasta ahora.
    pub fn como_str(&self) -> &str {
        // Solo se le escribe texto con `fmt::Write`, que es UTF-8 entero (una
        // escritura que no cabe se rechaza completa).
        core::str::from_utf8(&self.bytes[..self.largo]).unwrap_or("")
    }
}

impl fmt::Write for Nombre {
    fn write_str(&mut self, texto: &str) -> fmt::Result {
        let fin = self.largo.checked_add(texto.len()).filter(|&fin| fin <= MAX_NOMBRE).ok_or(fmt::Error)?;
        self.bytes[self.largo..fin].copy_from_slice(texto.as_bytes());
        self.largo = fin;
        Ok(())
    }
}

/// Un número en decimal como lo escribiría `Nombre`: sin signo, sin ceros a
/// la izquierda (salvo el propio 0) y sin nada más. Cualquier otra forma de
/// escribir el mismo número no es el nombre de ningún nodo.
pub fn decimal(texto: &str) -> Option<u64> {
    let bytes = texto.as_bytes();
    if bytes.is_empty() || bytes.len() > 20 || (bytes.len() > 1 && bytes[0] == b'0') {
        return None;
    }
    let mut valor: u64 = 0;
    for &b in bytes {
        if !b.is_ascii_digit() {
            return None;
        }
        valor = valor.checked_mul(10)?.checked_add(u64::from(b - b'0'))?;
    }
    Some(valor)
}
