//! La pantalla bloqueada: tapa todo y no atiende más que el teclado hasta que se
//! escribe la contraseña de quien tiene la sesión.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::Canal;

use crate::estilo::Estilo;
use dibujo::{Lienzo, Rect, alto_texto, ancho_texto};

/// Caracteres de contraseña como mucho.
const MAXIMO: usize = 256;

pub struct Cerrojo {
    nombre: String,
    clave: Vec<char>,
    mensaje: String,
}

fn usuarios(canal: &Canal) -> Result<usuarios::Cliente, String> {
    let m = canal.duplicar_igual().map_err(|e| format!("duplicar la conexión con usuarios: {}", e.nombre()))?;
    Ok(usuarios::Cliente::nuevo(Canal::desde_manija(m)))
}

impl Cerrojo {
    /// Sin saber quién es no se bloquea: no habría cómo abrir.
    pub fn nuevo(canal: &Canal) -> Result<Cerrojo, String> {
        let yo = usuarios(canal)?.yo().map_err(|f| format!("saber quién tiene la sesión: {}", f))?;
        Ok(Cerrojo { nombre: yo.nombre, clave: Vec::new(), mensaje: String::new() })
    }

    pub fn escribir(&mut self, c: char) {
        if self.clave.len() < MAXIMO {
            self.clave.push(c);
        }
    }

    pub fn borrar(&mut self) {
        self.clave.pop();
    }

    pub fn vaciar(&mut self) {
        self.clave.clear();
        self.mensaje.clear();
    }

    /// `true` si la contraseña es la de la sesión; si no, deja dicho por qué.
    pub fn abrir(&mut self, canal: &Canal) -> bool {
        let clave: String = core::mem::take(&mut self.clave).into_iter().collect();
        let hecho = usuarios(canal).and_then(|u| {
            let otra = u.abrir_conexion().map_err(|f| format!("{}", f))?;
            otra.entrar(&self.nombre, clave.as_bytes()).map_err(|f| format!("{}", f))?;
            // Esa sesión solo sirvió para comprobar.
            let _ = otra.salir();
            Ok(())
        });
        match hecho {
            Ok(()) => true,
            Err(t) => {
                self.mensaje = t;
                false
            }
        }
    }

    pub fn pintar(&self, l: &mut Lienzo<'_>, estilo: &Estilo, area: Rect) {
        // Toda la superficie: lo que quede fuera lo recorta el lienzo.
        l.poner(Rect::nuevo(0, 0, 32_767, 32_767), 0xff10_1418);
        let e = estilo.escala;
        let paso = alto_texto(e) + 8;
        let puntos: String = self.clave.iter().map(|_| '•').collect();
        let renglones = [
            format!("Bloqueado: {}", self.nombre),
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
