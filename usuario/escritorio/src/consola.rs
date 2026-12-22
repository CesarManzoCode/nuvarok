//! Una terminal que muestra el escritorio en una ventana propia, para los
//! programas del sistema que se abren desde el lanzador y no dibujan la suya.

use alloc::string::String;

use biblioteca as nv;
use dibujo::rejilla::Rejilla;
use dibujo::{Lienzo, Rect};
use entorno::terminal::{Entrada, Tecla};
use nv::{Canal, Error};

use crate::gestor::Contenido;

pub struct Consola {
    pub canal: Canal,
    pub nombre: String,
    pub rejilla: Rejilla,
    /// Nace con lo primero que el programa escribe.
    pub ventana: Option<u32>,
}

impl Consola {
    pub fn nueva(canal: Canal, nombre: String) -> Consola {
        let c = Consola { canal, nombre, rejilla: Rejilla::nueva(80, 25), ventana: None };
        c.mandar(Entrada::Tamano(80, 25));
        c
    }

    fn mandar(&self, e: Entrada) {
        // Un programa que no lee pierde lo que se le manda.
        let _ = self.canal.escribir(&e.bytes());
    }

    /// Lee lo que escribió: (hay algo nuevo, el programa cerró el canal).
    pub fn leer(&mut self) -> (bool, bool) {
        let mut cambio = false;
        // Con tope, para que uno que no calla no pare el escritorio.
        for _ in 0..64 {
            match self.canal.leer() {
                Ok(m) => {
                    self.rejilla.escribir(&String::from_utf8_lossy(&m.datos));
                    cambio = true;
                }
                Err(Error::DebeEsperar) => return (cambio, false),
                Err(_) => return (cambio, true),
            }
        }
        (cambio, false)
    }

    pub fn tecla(&mut self, t: Tecla) {
        if t.presionada {
            let atras = self.rejilla.atras() as i32;
            self.rejilla.desplazar(-atras);
            self.mandar(Entrada::Tecla(t));
        }
    }

    /// Ajusta la rejilla a un contenido de `ancho`×`alto` píxeles.
    pub fn medir(&mut self, ancho: i32, alto: i32, escala: i32) {
        let columnas = (ancho / (8 * escala)).max(1) as u32;
        let filas = (alto / (16 * escala)).max(1) as u32;
        if self.rejilla.tamano() != (columnas, filas) {
            self.rejilla.cambiar_tamano(columnas, filas);
            self.mandar(Entrada::Tamano(columnas, filas));
        }
    }

    /// Dibuja la rejilla en `contenido`, de `ancho`×`alto`.
    pub fn pintar(&mut self, contenido: &mut Contenido, ancho: i32, alto: i32, escala: i32, texto: u32, fondo: u32) {
        let (ancho, alto) = (ancho.clamp(1, 8192), alto.clamp(1, 8192));
        let n = ancho as usize * alto as usize;
        if contenido.pixeles.len() != n {
            contenido.pixeles.clear();
            if contenido.pixeles.try_reserve_exact(n).is_err() {
                (contenido.ancho, contenido.alto) = (0, 0);
                return;
            }
            contenido.pixeles.resize(n, fondo);
        }
        (contenido.ancho, contenido.alto, contenido.translucido) = (ancho, alto, false);
        self.rejilla.colores(texto, fondo);
        let Some(mut l) = Lienzo::nuevo(&mut contenido.pixeles, ancho as u32, alto as u32, ancho as usize) else { return };
        l.poner(l.todo(), fondo);
        let (columnas, filas) = self.rejilla.tamano();
        let cursor = self.rejilla.cursor();
        let (w, h) = (8 * escala, 16 * escala);
        for f in 0..filas {
            for c in 0..columnas {
                let celda = self.rejilla.celda(c, f);
                let (x, y) = (c as i32 * w, f as i32 * h);
                let (mut frente, mut atras) = (celda.frente, celda.fondo);
                if cursor == Some((c, f)) {
                    core::mem::swap(&mut frente, &mut atras);
                }
                if atras != fondo {
                    l.poner(Rect::nuevo(x, y, w, h), atras);
                }
                l.caracter(x, y, celda.c, escala, frente);
            }
        }
    }
}
