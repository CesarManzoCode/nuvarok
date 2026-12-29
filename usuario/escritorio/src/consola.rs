//! Una terminal que muestra el escritorio en una ventana propia, para los
//! programas del sistema que se abren desde el lanzador y no dibujan la suya.

use alloc::collections::VecDeque;
use alloc::string::String;

use biblioteca as nv;
use dibujo::rejilla::{FormaCursor, Rejilla, pintar_celda};
use dibujo::{Lienzo, Rect};
use entorno::terminal::{Entrada, Tecla};
use nv::{Canal, Error};

use crate::gestor::Contenido;

pub struct Consola {
    pub canal: Canal,
    pub nombre: String,
    pub rejilla: Rejilla,
    /// Nace con lo primero que el programa escribe; la de uno que abre su propia
    /// ventana, solo si se pide (`escritorio.mostrar_terminal`) o si falla.
    pub ventana: Option<u32>,
    /// El programa abre su propia ventana: esta solo lleva sus mensajes.
    pub aparte: bool,
    /// Falló sin abrir nada: lo que dijo se pone a la vista.
    pub por_mostrar: bool,
    /// Ya escribió algo.
    pub escrita: bool,
    /// El programa cerró el canal.
    pub cerrada: bool,
    /// La escala con que se dibujó, para saber en qué celda está el ratón.
    escala: i32,
    /// Lo que no cupo en el canal, en el orden en que se produjo.
    pendientes: VecDeque<Entrada>,
}

impl Consola {
    pub fn nueva(canal: Canal, nombre: String, aparte: bool) -> Consola {
        let mut c = Consola { canal, nombre, rejilla: Rejilla::nueva(80, 25), ventana: None, aparte, por_mostrar: false, escrita: false, cerrada: false, escala: 1, pendientes: VecDeque::new() };
        c.mandar(Entrada::Tamano(80, 25));
        c
    }

    fn mandar(&mut self, e: Entrada) {
        // De dos tamaños seguidos solo importa el último.
        if matches!(e, Entrada::Tamano(..))
            && let Some(ultima @ Entrada::Tamano(..)) = self.pendientes.back_mut()
        {
            *ultima = e;
        } else {
            self.pendientes.push_back(e);
        }
        self.vaciar();
    }

    /// Manda en orden lo que quepa, sin esperar; `true` si algo aguarda lugar.
    pub fn vaciar(&mut self) -> bool {
        while let Some(e) = self.pendientes.front() {
            match self.canal.escribir(&e.bytes()) {
                Err(Error::DebeEsperar) => return true,
                // Sin nadie al otro lado no hay a quién mandarlo.
                Err(Error::ParCerrado) => self.pendientes.clear(),
                // Entregado, o un mensaje que nunca se podrá mandar.
                _ => drop(self.pendientes.pop_front()),
            }
        }
        false
    }

    fn mandar_todas(&mut self, v: impl IntoIterator<Item = Entrada>) {
        for e in v {
            self.mandar(e);
        }
    }

    fn celda_en(&self, x: i32, y: i32) -> (u32, u32) {
        let (columnas, filas) = self.rejilla.tamano();
        let e = self.escala.max(1);
        (((x / (8 * e)).max(0) as u32).min(columnas - 1), ((y / (16 * e)).max(0) as u32).min(filas - 1))
    }

    pub fn raton(&mut self, x: i32, y: i32, botones: u32, cambiados: u32) {
        let (c, f) = self.celda_en(x, y);
        let v = self.rejilla.raton_de_bits(botones, cambiados, c, f);
        self.mandar_todas(v);
    }

    pub fn rueda(&mut self, x: i32, y: i32, pasos: i32) {
        let (c, f) = self.celda_en(x, y);
        let v = self.rejilla.rueda(pasos, c, f);
        self.mandar_todas(v);
    }

    pub fn foco(&mut self, tiene: bool) {
        let v = self.rejilla.foco(tiene);
        self.mandar_todas(v);
    }

    /// Lee lo que escribió: (hay algo nuevo, el programa acaba de cerrar el canal).
    pub fn leer(&mut self) -> (bool, bool) {
        if self.cerrada {
            return (false, false);
        }
        let mut cambio = false;
        // Con tope, para que uno que no calla no pare el escritorio.
        for _ in 0..64 {
            match self.canal.leer() {
                Ok(m) => {
                    self.rejilla.escribir(&String::from_utf8_lossy(&m.datos));
                    let respuestas = self.rejilla.respuestas();
                    // Uno que pregunta sin leer no hace crecer la cola sin fin.
                    if self.pendientes.len() < 4096 {
                        self.mandar_todas(respuestas);
                    }
                    self.escrita = true;
                    cambio = true;
                }
                Err(Error::DebeEsperar) => return (cambio, false),
                Err(_) => {
                    self.cerrada = true;
                    return (cambio, true);
                }
            }
        }
        (cambio, false)
    }

    pub fn tecla(&mut self, t: Tecla) {
        if t.presionada && !t.es_modificador() {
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
        self.escala = escala;
        self.rejilla.colores(texto, fondo);
        let Some(mut l) = Lienzo::nuevo(&mut contenido.pixeles, ancho as u32, alto as u32, ancho as usize) else { return };
        l.poner(l.todo(), fondo);
        let (columnas, filas) = self.rejilla.tamano();
        let cursor = self.rejilla.cursor();
        let forma = self.rejilla.forma_cursor();
        let (w, h) = (8 * escala, 16 * escala);
        // Primero los fondos: un carácter ancho invade la celda siguiente.
        for pasada in 0..2 {
            for f in 0..filas {
                for c in 0..columnas {
                    let mut celda = self.rejilla.celda(c, f);
                    let (x, y) = (c as i32 * w, f as i32 * h);
                    if cursor == Some((c, f)) && forma == FormaCursor::Bloque {
                        core::mem::swap(&mut celda.frente, &mut celda.fondo);
                    }
                    if pasada == 1 {
                        pintar_celda(&mut l, x, y, &celda, escala);
                    } else if celda.fondo != fondo {
                        l.poner(Rect::nuevo(x, y, w, h), celda.fondo);
                    }
                }
            }
        }
        if let Some((c, f)) = cursor {
            let (x, y) = (c as i32 * w, f as i32 * h);
            match forma {
                FormaCursor::Bloque => {}
                FormaCursor::Subrayado => l.poner(Rect::nuevo(x, y + h - 2 * escala, w, 2 * escala), texto),
                FormaCursor::Barra => l.poner(Rect::nuevo(x, y, 2 * escala, h), texto),
            }
        }
    }
}
