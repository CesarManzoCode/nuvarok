//! La pantalla bloqueada: tapa todo y no deja atender nada. El bloqueo lo guarda
//! `sistema`, que es quien lee y comprueba la contraseña.

use alloc::format;
use alloc::string::String;

use crate::estilo::Estilo;
use dibujo::{Lienzo, Rect, alto_texto, ancho_texto};

/// Lo que `sistema` dice que se pinte.
pub struct Cerrojo {
    pub persona: String,
    /// Caracteres de la contraseña que van escritos.
    pub puntos: u32,
    pub mensaje: String,
}

impl Cerrojo {
    pub fn pintar(&self, l: &mut Lienzo<'_>, estilo: &Estilo, area: Rect) {
        // Toda la superficie: lo que quede fuera lo recorta el lienzo.
        l.poner(Rect::nuevo(0, 0, 32_767, 32_767), 0xff10_1418);
        let e = estilo.escala;
        let paso = alto_texto(e) + 8;
        let puntos = "•".repeat(self.puntos.min(256) as usize);
        let renglones = [
            format!("Bloqueado: {}", self.persona),
            format!("Contraseña: {}", puntos),
            self.mensaje.clone(),
        ];
        for (i, texto) in renglones.iter().enumerate() {
            let ancho = ancho_texto(texto, e).min(area.ancho);
            let caja = Rect::nuevo(
                area.x + (area.ancho - ancho) / 2,
                area.y + area.alto / 3 + i as i32 * paso,
                ancho,
                alto_texto(e),
            );
            l.renglon_de_texto(caja, texto, e, 0xffff_ffff);
        }
    }
}
