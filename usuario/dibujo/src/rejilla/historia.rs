//! Leer lo escrito por número de renglón, esté o no a la vista: marcas de
//! órdenes, palabras, enlaces, búsqueda y texto para copiar.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

use super::celdas::{Celda, Color, Renglon, VACIA, atributo};
use super::ordenes::marca;
use super::{Rejilla, modo};

/// Renglones seguidos que se juntan como uno solo.
const SEGUIDOS: u64 = 64;

/// Un carácter y dónde está: renglón y columna.
type Letra = (char, u64, u32);

/// Qué se reconoce como enlace.
pub struct Reglas<'a> {
    pub prefijos: &'a [String],
    /// Además de los que ya cortan, estos no van en un enlace.
    pub excluidos: &'a str,
}

/// Un trozo señalado: su texto y de dónde a dónde (las dos celdas incluidas).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trozo {
    pub texto: String,
    pub desde: (u64, u32),
    pub hasta: (u64, u32),
}

/// Qué busca la elección con el teclado.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Que {
    Enlace,
    Ruta,
    Renglon,
    Palabra,
    Suma,
    /// `archivo:renglón`.
    Lugar,
}

impl Rejilla {
    pub fn primera_linea(&self) -> u64 {
        self.pasaron.saturating_sub(self.pasados.len() as u64)
    }

    /// Uno después del último.
    pub fn fin_de_lineas(&self) -> u64 {
        self.pasaron + self.pantalla.len() as u64
    }

    /// Cuántos renglones pasados se conservan.
    pub fn pasados(&self) -> usize {
        if self.hay(modo::ALTERNA) { 0 } else { self.pasados.len() }
    }

    pub(super) fn renglon_en(&self, linea: u64) -> Option<&Renglon> {
        match linea.checked_sub(self.pasaron) {
            Some(n) => self.pantalla.get(n as usize),
            None => linea.checked_sub(self.primera_linea()).and_then(|n| self.pasados.get(n as usize)),
        }
    }

    /// La celda de cualquier renglón, con los colores que rigen.
    pub fn celda_en(&self, linea: u64, columna: u32) -> Celda {
        let g = self.renglon_en(linea).and_then(|r| r.celdas.get(columna as usize)).copied().unwrap_or(VACIA);
        let (frente, fondo) = self.frente_y_fondo();
        g.a_la_vista(&self.tintas, frente, fondo, self.hay(modo::INVERSA))
    }

    /// Si sigue al de arriba porque el texto no cupo.
    pub fn seguido(&self, linea: u64) -> bool {
        self.renglon_en(linea).is_some_and(|r| r.seguido)
    }

    /// Mira de modo que `linea` quede arriba.
    pub fn ir_a(&mut self, linea: u64) {
        let atras = self.pasaron.saturating_sub(linea);
        self.atras = (atras as usize).min(self.pasados());
    }

    /// El renglón de orden anterior (`hacia` negativo) o siguiente a `linea`.
    pub fn orden_desde(&self, linea: u64, hacia: i32) -> Option<u64> {
        let es = |l: &u64| self.renglon_en(*l).is_some_and(|r| r.marca & marca::ORDEN != 0);
        if hacia < 0 {
            (self.primera_linea()..linea).rev().find(es)
        } else {
            (linea + 1..self.fin_de_lineas()).find(es)
        }
    }

    /// Lo que escribió la orden que contiene `linea`: `[desde, hasta)`.
    pub fn salida_en(&self, linea: u64) -> Option<(u64, u64)> {
        let con = |l: u64, m: u8| self.renglon_en(l).is_some_and(|r| r.marca & m != 0);
        let desde = (self.primera_linea()..=linea.min(self.fin_de_lineas())).rev().find(|&l| con(l, marca::SALIDA))?;
        let hasta = (desde + 1..self.fin_de_lineas()).find(|&l| con(l, marca::ORDEN | marca::SALIDA)).unwrap_or(self.fin_de_lineas());
        Some((desde, hasta))
    }

    /// La salida de la última orden; con `con_algo`, la última que escribió.
    pub fn ultima_salida(&self, con_algo: bool) -> Option<(u64, u64)> {
        let mut hasta = self.fin_de_lineas();
        loop {
            let (a, b) = self.salida_en(hasta.checked_sub(1)?)?;
            if !con_algo || !self.texto_de(a, b).trim().is_empty() {
                return Some((a, b));
            }
            hasta = a;
        }
    }

    /// La primera salida que se ve.
    pub fn primera_salida_a_la_vista(&self) -> Option<(u64, u64)> {
        let arriba = self.linea(0);
        (arriba..arriba + u64::from(self.filas))
            .find(|&l| self.renglon_en(l).is_some_and(|r| r.marca & marca::SALIDA != 0))
            .and_then(|l| self.salida_en(l))
    }

    /// El texto de `[desde, hasta)`, juntando lo que se partió por no caber.
    pub fn texto_de(&self, desde: u64, hasta: u64) -> String {
        let mut s = String::new();
        for l in desde.max(self.primera_linea())..hasta.min(self.fin_de_lineas()) {
            if l > desde && !self.seguido(l) {
                s.push('\n');
            }
            let t = self.texto_en(l, 0, self.columnas);
            if self.seguido(l + 1) {
                s.push_str(&t);
            } else {
                s.push_str(t.trim_end());
            }
        }
        s
    }

    /// Las columnas `[desde, hasta)` de un renglón con sus colores en secuencias.
    pub fn texto_ansi(&self, linea: u64, desde: u32, hasta: u32) -> String {
        let mut s = String::new();
        let Some(r) = self.renglon_en(linea) else { return s };
        let mut antes = VACIA.pluma;
        for g in r.celdas.iter().take(hasta as usize).skip(desde as usize) {
            if g.pluma != antes {
                antes = g.pluma;
                s.push_str("\x1b[0");
                for (a, n) in [
                    (atributo::NEGRITA, 1),
                    (atributo::TENUE, 2),
                    (atributo::CURSIVA, 3),
                    (atributo::SUBRAYADO, 4),
                    (atributo::INVERTIDA, 7),
                    (atributo::OCULTA, 8),
                    (atributo::TACHADO, 9),
                ] {
                    if antes.atributos & a != 0 {
                        let _ = write!(s, ";{}", n);
                    }
                }
                for (color, base) in [(antes.frente, 38), (antes.fondo, 48)] {
                    match color {
                        Color::Propio => {}
                        Color::Indice(i) => drop(write!(s, ";{};5;{}", base, i)),
                        Color::Directo(r, g, b) => drop(write!(s, ";{};2;{};{};{}", base, r, g, b)),
                    }
                }
                s.push('m');
            }
            g.agregar(&mut s);
        }
        s.push_str("\x1b[0m");
        s
    }

    /// El renglón entero (con los que le siguen) que contiene `linea`.
    fn entero(&self, linea: u64) -> Vec<Letra> {
        let mut a = linea;
        while a > self.primera_linea() && self.seguido(a) && linea - a < SEGUIDOS {
            a -= 1;
        }
        let mut b = linea + 1;
        while self.seguido(b) && b - linea < SEGUIDOS {
            b += 1;
        }
        let mut v = Vec::new();
        for l in a..b {
            let Some(r) = self.renglon_en(l) else { continue };
            for (c, g) in r.celdas.iter().enumerate() {
                if !g.tiene(atributo::CONTINUACION) {
                    v.push((g.c, l, c as u32));
                }
            }
        }
        v
    }

    /// Dónde cae esa celda dentro de `v`.
    fn lugar(v: &[Letra], linea: u64, columna: u32) -> Option<usize> {
        v.iter().rposition(|x| x.1 == linea && x.2 <= columna)
    }

    fn trozo(v: &[Letra], a: usize, b: usize) -> Trozo {
        Trozo { texto: v[a..b].iter().map(|x| x.0).collect(), desde: (v[a].1, v[a].2), hasta: (v[b - 1].1, v[b - 1].2) }
    }

    /// La palabra de una celda: letras, dígitos y los `caracteres` dados.
    pub fn palabra_en(&self, linea: u64, columna: u32, caracteres: &str) -> Option<Trozo> {
        let v = self.entero(linea);
        let i = Self::lugar(&v, linea, columna)?;
        let es = |c: char| c.is_alphanumeric() || caracteres.contains(c);
        if !es(v[i].0) {
            return Some(Self::trozo(&v, i, i + 1));
        }
        let mut a = i;
        while a > 0 && es(v[a - 1].0) {
            a -= 1;
        }
        let mut b = i + 1;
        while b < v.len() && es(v[b].0) {
            b += 1;
        }
        Some(Self::trozo(&v, a, b))
    }

    /// El renglón entero de una celda, sin los espacios del final.
    pub fn renglon_de(&self, linea: u64) -> Option<Trozo> {
        let v = self.entero(linea);
        let b = v.iter().rposition(|x| x.0 != ' ').map_or(0, |i| i + 1).max(1);
        (!v.is_empty()).then(|| Self::trozo(&v, 0, b.min(v.len())))
    }

    /// Los enlaces escritos en `v`, como `[a, b)`.
    fn enlaces_de(v: &[Letra], reglas: &Reglas<'_>) -> Vec<(usize, usize)> {
        let corta = |c: char| c.is_whitespace() || c.is_control() || "<>\"`{}|\\^".contains(c) || reglas.excluidos.contains(c);
        let mut salida = Vec::new();
        let mut i = 0;
        while i < v.len() {
            let empieza = reglas.prefijos.iter().any(|p| {
                !p.is_empty() && {
                    let mut resto = v[i..].iter().map(|x| x.0.to_ascii_lowercase());
                    p.chars().all(|c| resto.next() == Some(c.to_ascii_lowercase()))
                }
            });
            if !empieza {
                i += 1;
                continue;
            }
            let mut b = i;
            while b < v.len() && !corta(v[b].0) {
                b += 1;
            }
            // La puntuación del final es de la frase, salvo el paréntesis que se abrió.
            while b > i + 1 {
                let c = v[b - 1].0;
                let abiertos = v[i..b - 1].iter().filter(|x| x.0 == '(').count() > v[i..b - 1].iter().filter(|x| x.0 == ')').count();
                if ".,;:!?'".contains(c) || c == ']' || (c == ')' && !abiertos) {
                    b -= 1;
                } else {
                    break;
                }
            }
            salida.push((i, b));
            i = b.max(i + 1);
        }
        salida
    }

    /// El enlace de una celda: el de `OSC 8` si lo trae y, con reglas, el escrito.
    pub fn enlace_en(&self, linea: u64, columna: u32, reglas: Option<&Reglas<'_>>, osc8: bool) -> Option<Trozo> {
        let v = self.entero(linea);
        let i = Self::lugar(&v, linea, columna)?;
        let numero = self.celda_en(linea, columna).enlace;
        if osc8 && let Some(destino) = self.enlace(numero) {
            let mismo = |k: usize| self.celda_en(v[k].1, v[k].2).enlace == numero;
            let (mut a, mut b) = (i, i + 1);
            while a > 0 && mismo(a - 1) {
                a -= 1;
            }
            while b < v.len() && mismo(b) {
                b += 1;
            }
            return Some(Trozo { texto: String::from(destino), ..Self::trozo(&v, a, b) });
        }
        let (a, b) = Self::enlaces_de(&v, reglas?).into_iter().find(|&(a, b)| i >= a && i < b)?;
        Some(Self::trozo(&v, a, b))
    }

    /// Lo de cierta clase que hay a la vista, para elegirlo con el teclado.
    pub fn a_la_vista_de(&self, que: Que, reglas: &Reglas<'_>, caracteres: &str) -> Vec<Trozo> {
        let mut salida: Vec<Trozo> = Vec::new();
        let arriba = self.linea(0);
        let mut l = arriba;
        while l < arriba + u64::from(self.filas) {
            let v = self.entero(l);
            let ultimo = v.last().map_or(l, |x| x.1);
            let mut tramos: Vec<(usize, usize)> = Vec::new();
            match que {
                Que::Enlace => tramos = Self::enlaces_de(&v, reglas),
                Que::Renglon => {
                    let b = v.iter().rposition(|x| x.0 != ' ').map_or(0, |i| i + 1);
                    let a = v.iter().position(|x| x.0 != ' ').unwrap_or(0);
                    if a < b {
                        tramos.push((a, b));
                    }
                }
                _ => {
                    let mut i = 0;
                    while i < v.len() {
                        let es = |c: char| !c.is_whitespace() && !"\"'`()[]{}<>|;,".contains(c);
                        let es_palabra = |c: char| c.is_alphanumeric() || caracteres.contains(c);
                        let sirve: &dyn Fn(char) -> bool = if que == Que::Palabra { &es_palabra } else { &es };
                        if !sirve(v[i].0) {
                            i += 1;
                            continue;
                        }
                        let mut b = i;
                        while b < v.len() && sirve(v[b].0) {
                            b += 1;
                        }
                        let t = &v[i..b];
                        let vale = match que {
                            Que::Ruta => t.iter().any(|x| x.0 == '/'),
                            Que::Suma => t.len() >= 7 && t.iter().all(|x| x.0.is_ascii_hexdigit()),
                            Que::Lugar => {
                                let s: String = t.iter().map(|x| x.0).collect();
                                let s = s.trim_end_matches(':');
                                s.rsplit_once(':').is_some_and(|(a, n)| !a.is_empty() && !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
                            }
                            _ => true,
                        };
                        if vale {
                            tramos.push((i, b));
                        }
                        i = b;
                    }
                }
            }
            salida.extend(tramos.into_iter().map(|(a, b)| Self::trozo(&v, a, b)));
            l = ultimo.max(l) + 1;
            if salida.len() >= 512 {
                break;
            }
        }
        salida
    }

    /// La coincidencia siguiente a `desde`, o la anterior con `atras`.
    pub fn buscar(&self, texto: &str, desde: (u64, u32), atras: bool, sin_mayusculas: bool) -> Option<Trozo> {
        let igual = |a: char, b: char| if sin_mayusculas { a.to_lowercase().eq(b.to_lowercase()) } else { a == b };
        let buscado: Vec<char> = texto.chars().collect();
        if buscado.is_empty() {
            return None;
        }
        let mut l = desde.0.clamp(self.primera_linea(), self.fin_de_lineas().saturating_sub(1));
        loop {
            let v = self.entero(l);
            let (primero, ultimo) = (v.first().map_or(l, |x| x.1), v.last().map_or(l, |x| x.1));
            let en = |i: &usize| {
                let pasa = if atras { (v[*i].1, v[*i].2) < desde } else { (v[*i].1, v[*i].2) > desde };
                pasa && v[*i..].iter().zip(&buscado).filter(|(a, b)| igual(a.0, **b)).count() == buscado.len()
            };
            let mut todos = 0..v.len().saturating_sub(buscado.len() - 1);
            let hallado = if atras { todos.rev().find(en) } else { todos.find(en) };
            if let Some(i) = hallado {
                return Some(Self::trozo(&v, i, i + buscado.len()));
            }
            if atras {
                l = primero.min(l).checked_sub(1).filter(|&x| x >= self.primera_linea())?;
            } else {
                l = ultimo.max(l) + 1;
                if l >= self.fin_de_lineas() {
                    return None;
                }
            }
        }
    }

    /// Las celdas `[a, b]` de `linea` donde aparece `texto`, para las marcas.
    pub fn donde_dice(&self, linea: u64, texto: &str, sin_mayusculas: bool) -> Vec<(u32, u32)> {
        let Some(r) = self.renglon_en(linea) else { return Vec::new() };
        let igual = |a: char, b: char| if sin_mayusculas { a.to_lowercase().eq(b.to_lowercase()) } else { a == b };
        let v: Vec<(char, u32)> =
            r.celdas.iter().enumerate().filter(|(_, g)| !g.tiene(atributo::CONTINUACION)).map(|(i, g)| (g.c, i as u32)).collect();
        let buscado: Vec<char> = texto.chars().collect();
        let mut salida = Vec::new();
        let mut i = 0;
        while !buscado.is_empty() && i + buscado.len() <= v.len() {
            if v[i..].iter().zip(&buscado).all(|(a, b)| igual(a.0, *b)) {
                salida.push((v[i].1, v[i + buscado.len() - 1].1));
                i += buscado.len();
            } else {
                i += 1;
            }
        }
        salida
    }

    pub fn olvidar_historial(&mut self) {
        self.pasados.clear();
        self.atras = 0;
        let primera = self.pasaron;
        self.quitar_fotos(|c| c.linea < primera);
    }

    /// Deja arriba el renglón del cursor, mandando lo demás al historial.
    pub fn limpiar_hasta_el_cursor(&mut self, guardando: bool) {
        for _ in 0..self.fila {
            let Some(r) = self.pantalla.pop_front() else { break };
            if guardando && !self.hay(modo::ALTERNA) {
                self.guardar(r);
            } else {
                self.correr_fotos(0, self.filas - 1, 1);
            }
            self.pantalla.push_back(super::celdas::renglon(self.columnas, VACIA));
        }
        self.fila = 0;
        self.rehacer();
        self.terminar_espejo();
    }

    /// El texto de todo, hasta `tope` renglones desde el final (0 = todo).
    pub fn todo_el_texto(&self, tope: usize) -> String {
        let fin = self.fin_de_lineas();
        let desde = if tope == 0 { self.primera_linea() } else { fin.saturating_sub(tope as u64).max(self.primera_linea()) };
        format!("{}\n", self.texto_de(desde, fin).trim_end())
    }
}
