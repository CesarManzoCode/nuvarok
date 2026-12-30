//! El analizador: caracteres de control y secuencias de escape. Lo que no se
//! entiende se consume entero.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::celdas::{Color, atributo};
use super::{Rejilla, modo};

const PARAMETROS: usize = 32;
const ORDEN_MAXIMA: usize = 8192;
const TITULOS: usize = 16;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Estado {
    #[default]
    Normal,
    Escape,
    /// Tras `ESC` y un intermedio (`(`, `)`, `#`…).
    Intermedio(char),
    Secuencia,
    /// `ESC ]`: se junta.
    Orden,
    /// `ESC P`, `ESC _`, `ESC ^` y `ESC X`: se juntan las de imágenes y las
    /// demás se tragan.
    Cadena,
}

#[derive(Debug, Default)]
pub(super) struct Analizador {
    estado: Estado,
    parametros: [u32; PARAMETROS],
    /// El parámetro va unido al anterior con `:`.
    unido: u32,
    cuantos: usize,
    /// `?`, `<`, `=` o `>` al empezar.
    prefijo: char,
    intermedio: char,
    mala: bool,
    pub(super) orden: String,
    /// Lo de una cadena de imágenes, y con qué empezó.
    cadena: Vec<u8>,
    introductor: char,
    /// Dentro de una cadena llegó `ESC`: falta la `\`.
    cierre: bool,
}

impl Rejilla {
    pub(super) fn caracter(&mut self, c: char) {
        // Los controles actúan también en medio de una secuencia.
        let en_cadena = matches!(self.analizador.estado, Estado::Orden | Estado::Cadena);
        if !en_cadena && (c < ' ' || c == '\x7f') {
            match c {
                '\x1b' => self.analizador.estado = Estado::Escape,
                '\x18' | '\x1a' => self.analizador.estado = Estado::Normal,
                _ => self.control(c),
            }
            return;
        }
        match self.analizador.estado {
            Estado::Normal => {
                // Los controles de 8 bits no se usan en UTF-8.
                if !('\u{80}'..'\u{a0}').contains(&c) {
                    self.imprimir(c);
                }
            }
            Estado::Escape => self.escape(c),
            Estado::Intermedio(i) => {
                if (' '..='/').contains(&c) {
                    return;
                }
                self.analizador.estado = Estado::Normal;
                match (i, c) {
                    ('(', _) => self.graficos[0] = c == '0',
                    (')', _) => self.graficos[1] = c == '0',
                    ('#', '8') => self.alinear(),
                    _ => {}
                }
            }
            Estado::Secuencia => self.parte(c),
            Estado::Orden | Estado::Cadena => self.de_cadena(c),
        }
    }

    fn escape(&mut self, c: char) {
        self.analizador.estado = Estado::Normal;
        match c {
            '[' => {
                let a = &mut self.analizador;
                a.estado = Estado::Secuencia;
                a.parametros = [0; PARAMETROS];
                (a.unido, a.cuantos, a.prefijo, a.intermedio, a.mala) = (0, 0, '\0', '\0', false);
            }
            ']' => {
                self.analizador.estado = Estado::Orden;
                self.analizador.orden.clear();
                self.analizador.cierre = false;
            }
            'P' | '_' | '^' | 'X' => {
                self.analizador.estado = Estado::Cadena;
                self.analizador.cierre = false;
                self.analizador.introductor = c;
                self.analizador.cadena.clear();
            }
            ' '..='/' => self.analizador.estado = Estado::Intermedio(c),
            '7' => self.salvar(),
            '8' => self.restaurar(),
            'D' => self.indice(),
            'E' => {
                self.retorno();
                self.indice();
            }
            'M' => self.indice_inverso(),
            'H' => self.poner_parada(),
            'c' => self.reiniciar(),
            '=' => self.fijar(modo::TECLADO_APLICACION, true),
            '>' => self.fijar(modo::TECLADO_APLICACION, false),
            _ => {}
        }
    }

    fn parte(&mut self, c: char) {
        let a = &mut self.analizador;
        match c {
            '0'..='9' => {
                a.cuantos = a.cuantos.max(1);
                if let Some(p) = a.parametros.get_mut(a.cuantos - 1) {
                    *p = p.saturating_mul(10).saturating_add(c as u32 - '0' as u32).min(65535);
                }
                a.mala |= a.intermedio != '\0';
            }
            ';' | ':' => {
                a.cuantos = a.cuantos.max(1).saturating_add(1).min(PARAMETROS + 1);
                if c == ':' && a.cuantos <= PARAMETROS {
                    a.unido |= 1 << (a.cuantos - 1);
                }
            }
            '<'..='?' => {
                if a.cuantos == 0 && a.prefijo == '\0' {
                    a.prefijo = c;
                } else {
                    a.mala = true;
                }
            }
            ' '..='/' => {
                a.mala |= a.intermedio != '\0';
                a.intermedio = c;
            }
            '@'..='~' => {
                a.estado = Estado::Normal;
                if !a.mala {
                    let (prefijo, intermedio) = (a.prefijo, a.intermedio);
                    self.secuencia(prefijo, intermedio, c);
                }
            }
            // Quedó cortada: lo que sigue es texto.
            _ => {
                a.estado = Estado::Normal;
                self.imprimir(c);
            }
        }
    }

    fn de_cadena(&mut self, c: char) {
        let a = &mut self.analizador;
        if a.cierre {
            a.cierre = false;
            let era = core::mem::take(&mut a.estado);
            if c == '\\' {
                if era == Estado::Orden {
                    self.orden_del_sistema();
                } else {
                    self.fin_de_cadena();
                }
            } else {
                // La cadena quedó cortada por otra secuencia.
                self.analizador.estado = Estado::Escape;
                self.caracter(c);
            }
            return;
        }
        match c {
            '\x1b' => a.cierre = true,
            '\x18' | '\x1a' => a.estado = Estado::Normal,
            '\x07' if a.estado == Estado::Orden => {
                a.estado = Estado::Normal;
                self.orden_del_sistema();
            }
            c if a.estado == Estado::Orden => {
                // Solo lo del portapapeles puede ser largo.
                let tope = if a.orden.starts_with("52;") { self.capacidades.portapapeles_maximo.saturating_mul(2) } else { 0 };
                if a.orden.len() < tope.max(ORDEN_MAXIMA) {
                    a.orden.push(c);
                }
            }
            c if c.is_ascii() => {
                let sirve = match a.introductor {
                    '_' => self.capacidades.imagenes.is_some(),
                    'P' => self.capacidades.sixel,
                    _ => false,
                };
                if sirve && a.cadena.len() < self.capacidades.memoria_de_fotos.saturating_mul(2) {
                    a.cadena.push(c as u8);
                }
            }
            _ => {}
        }
    }

    fn fin_de_cadena(&mut self) {
        let datos = core::mem::take(&mut self.analizador.cadena);
        match self.analizador.introductor {
            '_' => self.orden_de_grafico(&datos),
            'P' => self.orden_de_sixel(&datos),
            _ => {}
        }
    }

    fn secuencia(&mut self, prefijo: char, intermedio: char, orden: char) {
        let cuantos = self.analizador.cuantos.min(PARAMETROS);
        let p = self.analizador.parametros;
        let primero = p[0];
        let veces = primero.max(1);
        match (prefijo, intermedio, orden) {
            ('\0', '\0', _) => {}
            ('>' | '<' | '=' | '?', '\0', 'u') => return self.orden_de_teclado(prefijo, primero, p[1]),
            ('?', '\0', 'h' | 'l') => {
                for &m in &p[..cuantos] {
                    self.modo_privado(m, orden == 'h');
                }
                return;
            }
            // Borrado selectivo: nada está protegido, borra como el otro.
            ('?', '\0', 'J') => return self.borrar_pantalla(primero),
            ('?', '\0', 'K') => return self.borrar_renglon(primero),
            ('?', '\0', 'n') => return self.informar(primero, true),
            // De esta terminal: que se repita el mensaje del tamaño.
            ('?', '\0', 't') => {
                self.pide_tamano |= primero == 18;
                return;
            }
            ('?', '$', 'p') => return self.informar_modo(primero, true),
            ('\0', '$', 'p') => return self.informar_modo(primero, false),
            ('\0', '!', 'p') => return self.reinicio_suave(),
            ('\0', ' ', 'q') => return self.fijar_forma(primero),
            ('>', '\0', 'c') => return self.responder("\x1b[>1;10;0c"),
            ('>', '\0', 'q') => return self.responder("\x1bP>|Nuvarok\x1b\\"),
            _ => return,
        }
        match orden {
            '@' => self.insertar_caracteres(veces),
            'A' => self.subir(veces),
            'B' | 'e' => self.bajar_cursor(veces),
            'C' | 'a' => self.derecha(veces),
            'D' => self.izquierda(veces),
            'E' => {
                self.bajar_cursor(veces);
                self.retorno();
            }
            'F' => {
                self.subir(veces);
                self.retorno();
            }
            'G' | '`' => self.a_columna(veces - 1),
            'H' | 'f' => self.ir(veces - 1, p[1].max(1) - 1),
            'I' => {
                (0..veces.min(self.columnas)).for_each(|_| self.tabular());
                self.eco_mover(self.fila);
            }
            'J' => self.borrar_pantalla(primero),
            'K' => self.borrar_renglon(primero),
            'L' => self.insertar_renglones(veces),
            'M' => self.borrar_renglones(veces),
            'P' => self.borrar_caracteres(veces),
            'S' => self.desplazar_arriba(veces),
            'T' if cuantos <= 1 => self.desplazar_abajo(veces),
            'X' => self.vaciar_caracteres(veces),
            'Z' => (0..veces.min(self.columnas)).for_each(|_| self.tabular_atras()),
            'b' => (0..veces.min(65535)).for_each(|_| self.imprimir_tal_cual(self.ultimo)),
            'c' if primero == 0 => {
                self.responder(if self.capacidades.sixel { "\x1b[?62;4;22c" } else { "\x1b[?62;22c" });
            }
            'd' => self.a_fila(veces - 1),
            'g' => self.quitar_paradas(primero),
            'h' | 'l' => {
                for &m in &p[..cuantos] {
                    self.modo_ansi(m, orden == 'h');
                }
            }
            'm' => self.colores_pedidos(cuantos),
            'n' => self.informar(primero, false),
            'r' => self.region(primero, p[1]),
            's' => self.salvar(),
            'u' => self.restaurar(),
            't' => self.de_ventana(primero),
            _ => {}
        }
    }

    pub(super) fn responder(&mut self, s: &str) {
        // Con tope: quien pregunta sin leer no hace crecer esto sin fin.
        if self.respuestas.len() < 4096 {
            self.respuestas.push_str(s);
        }
    }

    fn informar(&mut self, que: u32, privada: bool) {
        match que {
            5 if !privada => self.responder("\x1b[0n"),
            6 => {
                let fila = self.fila - if self.hay(modo::ORIGEN) { self.arriba.min(self.fila) } else { 0 };
                let columna = self.columna.min(self.columnas - 1);
                let s = format!("\x1b[{}{};{}R", if privada { "?" } else { "" }, fila + 1, columna + 1);
                self.responder(&s);
            }
            _ => {}
        }
    }

    fn de_ventana(&mut self, que: u32) {
        let (cw, ch) = self.celda_px;
        match que {
            14 => {
                let s = format!("\x1b[4;{};{}t", self.filas * ch, self.columnas * cw);
                self.responder(&s);
            }
            16 => {
                let s = format!("\x1b[6;{};{}t", ch, cw);
                self.responder(&s);
            }
            18 => {
                let s = format!("\x1b[8;{};{}t", self.filas, self.columnas);
                self.responder(&s);
            }
            22 => {
                if self.titulos.len() >= TITULOS {
                    self.titulos.remove(0);
                }
                self.titulos.push(self.titulo.clone());
            }
            23 => {
                if let Some(t) = self.titulos.pop() {
                    self.titulo = t;
                    self.titulo_nuevo = true;
                }
            }
            _ => {}
        }
    }

    /// `m`: colores y atributos.
    fn colores_pedidos(&mut self, cuantos: usize) {
        let p = self.analizador.parametros;
        let unido = self.analizador.unido;
        let va_unido = |i: usize| i < cuantos && unido & 1 << i != 0;
        let mut i = 0;
        while i < cuantos.max(1) {
            let n = p[i];
            // Cuántos vienen unidos a este con `:`.
            let subs = (i + 1..cuantos).take_while(|&j| va_unido(j)).count();
            let mut usados = 1 + subs;
            if matches!(n, 38 | 48 | 58) {
                let (color, gastados) = color_largo(&p[i + 1..cuantos], subs);
                if subs == 0 {
                    usados += gastados;
                }
                if let Some(c) = color {
                    match n {
                        38 => self.pluma.frente = c,
                        48 => self.pluma.fondo = c,
                        58 => self.pluma.color_subrayado = c,
                        _ => {}
                    }
                }
            } else {
                self.color(n, (subs > 0).then(|| p[i + 1]));
            }
            i += usados;
        }
    }

    fn color(&mut self, n: u32, sub: Option<u32>) {
        let p = &mut self.pluma;
        let poner = |a: &mut u16, bits: u16, si: bool| if si { *a |= bits } else { *a &= !bits };
        match n {
            // El enlace no es un atributo: lo cierra su propia orden.
            0 => *p = super::celdas::Pluma { enlace: p.enlace, ..Default::default() },
            1 => p.atributos |= atributo::NEGRITA,
            2 => p.atributos |= atributo::TENUE,
            3 => p.atributos |= atributo::CURSIVA,
            4 => {
                poner(&mut p.atributos, atributo::SUBRAYADO, sub != Some(0));
                p.trazo = sub.map_or(1, |s| s.min(5) as u8);
            }
            7 => p.atributos |= atributo::INVERTIDA,
            8 => p.atributos |= atributo::OCULTA,
            9 => p.atributos |= atributo::TACHADO,
            21 => {
                p.atributos |= atributo::SUBRAYADO;
                p.trazo = super::celdas::trazo::DOBLE;
            }
            22 => p.atributos &= !(atributo::NEGRITA | atributo::TENUE),
            23 => p.atributos &= !atributo::CURSIVA,
            24 => p.atributos &= !atributo::SUBRAYADO,
            27 => p.atributos &= !atributo::INVERTIDA,
            28 => p.atributos &= !atributo::OCULTA,
            29 => p.atributos &= !atributo::TACHADO,
            30..=37 => p.frente = Color::Indice((n - 30) as u8),
            39 => p.frente = Color::Propio,
            40..=47 => p.fondo = Color::Indice((n - 40) as u8),
            49 => p.fondo = Color::Propio,
            59 => p.color_subrayado = Color::Propio,
            90..=97 => p.frente = Color::Indice((n - 90) as u8 + 8),
            100..=107 => p.fondo = Color::Indice((n - 100) as u8 + 8),
            _ => {}
        }
    }
}

/// Lo que sigue a `38`, `48` y `58`: `5;n` o `2;r;g;b` (con `:` puede traer
/// antes el espacio de color). Devuelve también cuántos parámetros gastó.
fn color_largo(p: &[u32], unidos: usize) -> (Option<Color>, usize) {
    let byte = |n: u32| n.min(255) as u8;
    match p.first() {
        Some(5) => (p.get(1).map(|&n| Color::Indice(byte(n))), 2.min(p.len())),
        Some(2) => {
            let desde = if unidos >= 5 { 2 } else { 1 };
            let c = p.get(desde..desde + 3).map(|v| Color::Directo(byte(v[0]), byte(v[1]), byte(v[2])));
            (c, 4.min(p.len()))
        }
        _ => (None, p.len().min(1)),
    }
}
