//! El emulador de terminal que comparten quienes muestran una: entiende las
//! secuencias que describe `entorno::terminal` (las de xterm), guarda los
//! renglones pasados y dice qué mandarle al programa (respuestas, ratón, foco
//! y pegado). `espejo` lo repite en quien solo entiende las secuencias de la
//! consola del núcleo.

mod anchos;
mod celdas;
mod espejo;
mod modos;
mod operaciones;
mod secuencias;
mod trato;

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;

pub use celdas::{Celda, FormaCursor, adorno, pintar_celda};
use celdas::{Pluma, Renglon, VACIA, renglon};
use espejo::Espejo;
use secuencias::Analizador;

/// Renglones pasados que se conservan.
pub const RENGLONES_PASADOS: usize = 2000;
/// Lado máximo de la rejilla.
const LADO_MAXIMO: u32 = 1000;
const TABULADOR: u32 = 8;

/// Modos que un programa enciende y apaga (bits de `Rejilla::modos`).
mod modo {
    pub const AUTOMARGEN: u32 = 1 << 0;
    pub const ORIGEN: u32 = 1 << 1;
    pub const INSERTAR: u32 = 1 << 2;
    /// `\n` vuelve al inicio, `\x08` sube al renglón seguido y `2J` lleva al
    /// inicio: lo que promete `entorno::terminal`. Sin él, como xterm.
    pub const SALTO_COMPLETO: u32 = 1 << 3;
    pub const CURSOR_OCULTO: u32 = 1 << 4;
    pub const INVERSA: u32 = 1 << 5;
    pub const CURSOR_APLICACION: u32 = 1 << 6;
    pub const TECLADO_APLICACION: u32 = 1 << 7;
    pub const PEGADO: u32 = 1 << 8;
    pub const FOCO: u32 = 1 << 9;
    pub const RATON_PULSAR: u32 = 1 << 10;
    pub const RATON_ARRASTRE: u32 = 1 << 11;
    pub const RATON_TODO: u32 = 1 << 12;
    pub const RATON_X10: u32 = 1 << 13;
    pub const RATON_SGR: u32 = 1 << 14;
    pub const SINCRONIZADO: u32 = 1 << 15;
    pub const ALTERNA: u32 = 1 << 16;
    pub const RUEDA_ALTERNA: u32 = 1 << 17;
    pub const RATON: u32 = RATON_PULSAR | RATON_ARRASTRE | RATON_TODO | RATON_X10;
    pub const DE_FABRICA: u32 = AUTOMARGEN | SALTO_COMPLETO | RUEDA_ALTERNA;
}

/// Lo que guarda `ESC 7`.
#[derive(Clone, Copy, Debug, Default)]
struct Guardado {
    fila: u32,
    columna: u32,
    pluma: Pluma,
    origen: bool,
    graficos: [bool; 2],
    juego: usize,
}

#[derive(Debug)]
pub struct Rejilla {
    columnas: u32,
    filas: u32,
    pantalla: VecDeque<Renglon>,
    /// La pantalla principal mientras está la alterna.
    principal: Option<VecDeque<Renglon>>,
    pasados: VecDeque<Renglon>,
    /// Cuántos han pasado en total, también los que ya no se conservan.
    pasaron: u64,
    fila: u32,
    /// Vale `columnas` cuando el siguiente carácter baja de renglón.
    columna: u32,
    pluma: Pluma,
    modos: u32,
    /// Región que se desplaza, con las dos incluidas.
    arriba: u32,
    abajo: u32,
    paradas: Vec<bool>,
    /// Los juegos G0 y G1 son el de líneas, y cuál está puesto.
    graficos: [bool; 2],
    juego: usize,
    /// Uno por pantalla.
    guardado: [Guardado; 2],
    ultimo: char,
    forma: FormaCursor,
    analizador: Analizador,
    /// Lo que la terminal le contesta al programa, por mandar.
    respuestas: String,
    /// Pidieron que se repita el tamaño.
    pide_tamano: bool,
    titulo: String,
    titulo_nuevo: bool,
    /// Cuántos renglones hacia atrás se está mirando.
    atras: usize,
    propio_frente: u32,
    propio_fondo: u32,
    /// Botón apretado y última celda informada al programa.
    boton: Option<u8>,
    senalada: (u32, u32),
    espejo: Option<Espejo>,
}

impl Rejilla {
    pub fn nueva(columnas: u32, filas: u32) -> Rejilla {
        let (columnas, filas) = (columnas.clamp(1, LADO_MAXIMO), filas.clamp(1, LADO_MAXIMO));
        Rejilla {
            columnas,
            filas,
            pantalla: (0..filas).map(|_| renglon(columnas, VACIA)).collect(),
            principal: None,
            pasados: VecDeque::new(),
            pasaron: 0,
            fila: 0,
            columna: 0,
            pluma: Pluma::default(),
            modos: modo::DE_FABRICA,
            arriba: 0,
            abajo: filas - 1,
            paradas: paradas(columnas),
            graficos: [false; 2],
            juego: 0,
            guardado: [Guardado::default(); 2],
            ultimo: ' ',
            forma: FormaCursor::Bloque,
            analizador: Analizador::default(),
            respuestas: String::new(),
            pide_tamano: false,
            titulo: String::new(),
            titulo_nuevo: false,
            atras: 0,
            propio_frente: 0xffc0_caf5,
            propio_fondo: 0xff1a_1b26,
            boton: None,
            senalada: (0, 0),
            espejo: None,
        }
    }

    /// Los colores de lo que no pide ninguno (los del tema).
    pub fn colores(&mut self, frente: u32, fondo: u32) {
        self.propio_frente = frente;
        self.propio_fondo = fondo;
    }

    pub fn tamano(&self) -> (u32, u32) {
        (self.columnas, self.filas)
    }

    /// Cuántos renglones hacia atrás se está mirando.
    pub fn atras(&self) -> usize {
        self.atras
    }

    pub fn escribir(&mut self, texto: &str) {
        for c in texto.chars() {
            self.caracter(c);
        }
        self.terminar_espejo();
    }

    /// El título que puso el programa, si cambió desde la última vez.
    pub fn titulo_nuevo(&mut self) -> Option<&str> {
        core::mem::take(&mut self.titulo_nuevo).then_some(self.titulo.as_str())
    }

    pub fn cambiar_tamano(&mut self, columnas: u32, filas: u32) {
        let (columnas, filas) = (columnas.clamp(1, LADO_MAXIMO), filas.clamp(1, LADO_MAXIMO));
        // La pantalla principal conserva lo que ya no cabe; la alterna se corta.
        let mut fila = self.fila;
        let alterna = self.principal.is_some();
        let mut principal = match self.principal.take() {
            Some(p) => {
                fila = self.guardado[0].fila;
                p
            }
            None => core::mem::take(&mut self.pantalla),
        };
        for r in &mut principal {
            r.medir(columnas);
        }
        // Lo que ya no cabe arriba pasa a los renglones pasados; si sobra
        // lugar, vuelven de ellos.
        while principal.len() > filas as usize {
            if fila + 1 < principal.len() as u32 {
                principal.pop_back();
            } else if let Some(r) = principal.pop_front() {
                self.guardar(r);
                fila = fila.saturating_sub(1);
            }
        }
        while principal.len() < filas as usize {
            match self.pasados.pop_back() {
                Some(mut r) => {
                    self.pasaron = self.pasaron.saturating_sub(1);
                    r.medir(columnas);
                    principal.push_front(r);
                    fila += 1;
                }
                None => principal.push_back(renglon(columnas, VACIA)),
            }
        }
        if alterna {
            for r in &mut self.pantalla {
                r.medir(columnas);
            }
            self.pantalla.resize(filas as usize, renglon(columnas, VACIA));
            self.principal = Some(principal);
            self.guardado[0].fila = fila.min(filas - 1);
        } else {
            self.pantalla = principal;
            self.fila = fila;
        }
        self.columnas = columnas;
        self.filas = filas;
        self.fila = self.fila.min(filas - 1);
        self.columna = self.columna.min(columnas);
        (self.arriba, self.abajo) = (0, filas - 1);
        self.paradas = paradas(columnas);
        self.atras = self.atras.min(self.pasados.len());
        self.senalada = (0, 0);
        self.olvidar_sombra();
    }

    /// Mira `renglones` más atrás en lo ya pasado (negativo, hacia lo nuevo).
    pub fn desplazar(&mut self, renglones: i32) {
        if self.hay(modo::ALTERNA) {
            self.atras = 0;
            return;
        }
        let atras = self.atras as i64 + i64::from(renglones);
        self.atras = atras.clamp(0, self.pasados.len() as i64) as usize;
    }

    /// El número de un renglón a la vista: sigue siendo el suyo cuando la
    /// pantalla sube o se mira hacia atrás. `cambiar_tamano` los vuelve a repartir.
    pub fn linea(&self, fila: u32) -> u64 {
        (self.pasaron + u64::from(fila)).saturating_sub(self.atras as u64)
    }

    /// Como `texto`, por número de renglón (`linea`), esté o no a la vista;
    /// vacío si ya no se conserva.
    pub fn texto_en(&self, linea: u64, desde: u32, hasta: u32) -> String {
        let primera = self.pasaron.saturating_sub(self.pasados.len() as u64);
        let r = match linea.checked_sub(self.pasaron) {
            Some(n) => self.pantalla.get(n as usize),
            None => linea.checked_sub(primera).and_then(|n| self.pasados.get(n as usize)),
        };
        r.map(|r| r.texto(desde, hasta)).unwrap_or_default()
    }

    fn visto(&self, fila: u32) -> Option<&Renglon> {
        let n = fila as usize;
        let antes = self.atras;
        if n < antes { self.pasados.get(self.pasados.len() - antes + n) } else { self.pantalla.get(n - antes) }
    }

    pub fn celda(&self, columna: u32, fila: u32) -> Celda {
        let g = self.visto(fila).and_then(|r| r.celdas.get(columna as usize)).copied().unwrap_or(VACIA);
        g.a_la_vista(self.propio_frente, self.propio_fondo, self.hay(modo::INVERSA))
    }

    /// El texto de las columnas `[desde, hasta)` de un renglón a la vista.
    pub fn texto(&self, fila: u32, desde: u32, hasta: u32) -> String {
        self.visto(fila).map(|r| r.texto(desde, hasta)).unwrap_or_default()
    }

    /// Columna y fila del cursor a la vista.
    pub fn cursor(&self) -> Option<(u32, u32)> {
        let fila = self.fila as usize + self.atras;
        if self.hay(modo::CURSOR_OCULTO) || fila >= self.filas as usize {
            return None;
        }
        Some((self.columna.min(self.columnas - 1), fila as u32))
    }

    pub fn forma_cursor(&self) -> FormaCursor {
        self.forma
    }

    fn hay(&self, m: u32) -> bool {
        self.modos & m != 0
    }

    fn guardar(&mut self, r: Renglon) {
        self.pasados.push_back(r);
        self.pasaron += 1;
        if self.pasados.len() > RENGLONES_PASADOS {
            self.pasados.pop_front();
        }
    }
}

fn paradas(columnas: u32) -> Vec<bool> {
    (0..columnas).map(|c| c != 0 && c % TABULADOR == 0).collect()
}
