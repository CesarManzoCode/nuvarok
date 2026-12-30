//! El emulador de terminal que comparten quienes muestran una: entiende las
//! secuencias que describe `entorno::terminal` (las de xterm), guarda los
//! renglones pasados y dice qué mandarle al programa (respuestas, ratón, foco
//! y pegado). `espejo` lo repite en quien solo entiende las secuencias de la
//! consola del núcleo.

mod anchos;
mod apariencia;
mod celdas;
mod colores;
mod espejo;
mod graficos;
mod historia;
mod modos;
mod operaciones;
mod ordenes;
mod pintado;
mod secuencias;
mod teclado;
mod trato;

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;

pub use anchos::ancho as columnas_de;
pub use apariencia::{Apariencia, leer_rango};
pub use celdas::{Celda, FormaCursor, adorno, pintar_celda, trazo};
pub use colores::{contrastar, leer_color, mezcla_por_ciento, paleta_de_fabrica};
pub use graficos::{Ayudas, Colocada, Foto};
pub use historia::{Que, Reglas, Trozo};
pub use ordenes::Suceso;
pub use pintado::{Metrica, Trazador, linea as pintar_linea, pintar_renglon};
pub use teclado::SUCESOS as TECLADO_CON_SUCESOS;
use celdas::{Pluma, Renglon, VACIA, renglon};
use colores::Tintas;
use graficos::Graficos;
use espejo::Espejo;
use secuencias::Analizador;

/// Lo que la rejilla hace además de mostrar texto. Sin pedirlo no hace nada de
/// esto: la consola de `sistema` no puede con ello.
#[derive(Clone, Copy, Debug, Default)]
pub struct Capacidades {
    /// Imágenes del protocolo gráfico de kitty, con quien las sepa abrir.
    pub imagenes: Option<Ayudas>,
    pub sixel: bool,
    /// Lo más que ocupan las fotos, en bytes.
    pub memoria_de_fotos: usize,
    /// El protocolo de teclado de kitty.
    pub teclado: bool,
    /// Que un programa cambie los colores.
    pub colores: bool,
    pub portapapeles_escribir: bool,
    pub portapapeles_leer: bool,
    pub portapapeles_maximo: usize,
    /// `OSC 9`, `99` y `777`.
    pub avisos: bool,
    /// Que un programa ponga el título.
    pub titulo: bool,
}

/// Renglones pasados que se conservan de fábrica.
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
    /// La que pidió el programa; sin pedir, `forma_fabrica`.
    forma: Option<FormaCursor>,
    forma_fabrica: FormaCursor,
    parpadeo: Option<bool>,
    capacidades: Capacidades,
    tintas: Tintas,
    cambio_de_colores: bool,
    historial: usize,
    rellenar_al_agrandar: bool,
    /// (identificador, destino) de cada enlace de `OSC 8`.
    enlaces: Vec<(String, String)>,
    sucesos: Vec<Suceso>,
    directorio: String,
    /// El aviso que llega por partes: título y cuerpo.
    aviso: (String, String),
    /// Banderas de teclado, una pila por pantalla.
    teclado: [Vec<u8>; 2],
    graficos: Graficos,
    celda_px: (u32, u32),
    /// Rangos que ocupan las columnas que se diga.
    estrechos: Vec<(u32, u32, u32)>,
    titulos: Vec<String>,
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
            forma: None,
            forma_fabrica: FormaCursor::Bloque,
            parpadeo: None,
            capacidades: Capacidades { titulo: true, ..Capacidades::default() },
            tintas: Tintas::default(),
            cambio_de_colores: false,
            historial: RENGLONES_PASADOS,
            rellenar_al_agrandar: true,
            enlaces: Vec::new(),
            sucesos: Vec::new(),
            directorio: String::new(),
            aviso: (String::new(), String::new()),
            teclado: [Vec::new(), Vec::new()],
            graficos: Graficos::default(),
            celda_px: (8, 16),
            estrechos: Vec::new(),
            titulos: Vec::new(),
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

    pub fn habilitar(&mut self, c: Capacidades) {
        self.capacidades = c;
    }

    /// Cuántos renglones pasados se conservan.
    pub fn poner_historial(&mut self, renglones: usize, rellenar_al_agrandar: bool) {
        self.historial = renglones;
        self.rellenar_al_agrandar = rellenar_al_agrandar;
        while self.pasados.len() > self.historial {
            self.pasados.pop_front();
        }
        self.atras = self.atras.min(self.pasados.len());
    }

    /// La forma del cursor mientras el programa no pida otra.
    pub fn poner_forma(&mut self, forma: FormaCursor) {
        self.forma_fabrica = forma;
    }

    /// Lo que pidió el programa del parpadeo, si pidió algo.
    pub fn parpadeo(&self) -> Option<bool> {
        self.parpadeo
    }

    /// Los rangos de caracteres que ocupan las columnas dadas (1 o 2).
    pub fn poner_estrechos(&mut self, v: &[(u32, u32, u32)]) {
        self.estrechos.clear();
        self.estrechos.extend_from_slice(v);
    }

    fn ancho_de(&self, c: char) -> u32 {
        let n = u32::from(c);
        let suyo = self.estrechos.iter().find(|r| n >= r.0 && n <= r.1);
        suyo.map_or_else(|| anchos::ancho(c), |r| r.2.clamp(1, 2))
    }

    pub fn en_alterna(&self) -> bool {
        self.hay(modo::ALTERNA)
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
            match self.rellenar_al_agrandar.then(|| self.pasados.pop_back()).flatten() {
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
        let (frente, fondo) = self.frente_y_fondo();
        g.a_la_vista(&self.tintas, frente, fondo, self.hay(modo::INVERSA))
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
        self.forma.unwrap_or(self.forma_fabrica)
    }

    fn hay(&self, m: u32) -> bool {
        self.modos & m != 0
    }

    fn guardar(&mut self, r: Renglon) {
        self.pasados.push_back(r);
        self.pasaron += 1;
        if self.pasados.len() > self.historial {
            self.pasados.pop_front();
            if !self.graficos.colocadas.is_empty() {
                let primera = self.primera_linea();
                self.quitar_fotos(|c| !c.alterna && c.linea + u64::from(c.filas) <= primera);
            }
        }
    }
}

fn paradas(columnas: u32) -> Vec<bool> {
    (0..columnas).map(|c| c != 0 && c % TABULADOR == 0).collect()
}
