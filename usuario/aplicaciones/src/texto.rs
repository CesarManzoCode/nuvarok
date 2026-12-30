//! El texto del editor: renglones, cambios con deshacer y rehacer, y búsqueda.
//! Las columnas se cuentan en caracteres.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

/// Columnas que avanza un tabulador.
pub const TABULADOR: usize = 4;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Pos {
    pub linea: usize,
    pub columna: usize,
}

#[derive(Debug)]
struct Cambio {
    inicio: Pos,
    quitado: String,
    puesto: String,
    antes: Pos,
    version: u64,
    tecleado: bool,
}

#[derive(Debug)]
pub struct Buffer {
    lineas: Vec<String>,
    crlf: bool,
    hechos: Vec<Cambio>,
    deshechos: Vec<Cambio>,
    contador: u64,
    guardada: u64,
    /// Columnas que avanza un tabulador.
    tabulador: usize,
}

fn byte(s: &str, columna: usize) -> usize {
    s.char_indices().nth(columna).map_or(s.len(), |(i, _)| i)
}

/// Dónde termina `texto` si empieza en `p`.
fn fin_de(p: Pos, texto: &str) -> Pos {
    match texto.rsplit_once('\n') {
        Some((antes, ultimo)) => Pos { linea: p.linea + antes.split('\n').count(), columna: ultimo.chars().count() },
        None => Pos { linea: p.linea, columna: p.columna + texto.chars().count() },
    }
}

fn minuscula(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

impl Buffer {
    pub fn nuevo(texto: &str) -> Buffer {
        let crlf = texto.contains("\r\n");
        let lineas = texto.split('\n').map(|l| if crlf { l.strip_suffix('\r').unwrap_or(l) } else { l }.to_string()).collect();
        Buffer { lineas, crlf, hechos: Vec::new(), deshechos: Vec::new(), contador: 0, guardada: 0, tabulador: TABULADOR }
    }

    pub fn texto(&self) -> String {
        self.texto_con(None)
    }

    /// Con los finales que se pidan; `None` = los que traía.
    pub fn texto_con(&self, crlf: Option<bool>) -> String {
        self.lineas.join(if crlf.unwrap_or(self.crlf) { "\r\n" } else { "\n" })
    }

    pub fn tabular(&mut self, columnas: usize) {
        self.tabulador = columnas.clamp(1, 16);
    }

    pub fn lineas(&self) -> usize {
        self.lineas.len()
    }

    pub fn linea(&self, i: usize) -> &str {
        self.lineas.get(i).map_or("", String::as_str)
    }

    pub fn largo(&self, i: usize) -> usize {
        self.linea(i).chars().count()
    }

    pub fn fin(&self) -> Pos {
        let linea = self.lineas.len() - 1;
        Pos { linea, columna: self.largo(linea) }
    }

    pub fn ajustar(&self, p: Pos) -> Pos {
        let linea = p.linea.min(self.lineas.len() - 1);
        Pos { linea, columna: p.columna.min(self.largo(linea)) }
    }

    pub fn izquierda(&self, p: Pos) -> Pos {
        if p.columna > 0 {
            Pos { columna: p.columna - 1, ..p }
        } else if p.linea > 0 {
            Pos { linea: p.linea - 1, columna: self.largo(p.linea - 1) }
        } else {
            p
        }
    }

    pub fn derecha(&self, p: Pos) -> Pos {
        if p.columna < self.largo(p.linea) {
            Pos { columna: p.columna + 1, ..p }
        } else if p.linea + 1 < self.lineas.len() {
            Pos { linea: p.linea + 1, columna: 0 }
        } else {
            p
        }
    }

    /// El principio de la palabra anterior (o el renglón de arriba).
    pub fn palabra_izquierda(&self, p: Pos) -> Pos {
        if p.columna == 0 {
            return self.izquierda(p);
        }
        let c: Vec<char> = self.linea(p.linea).chars().collect();
        let mut i = p.columna.min(c.len());
        while i > 0 && !c[i - 1].is_alphanumeric() {
            i -= 1;
        }
        while i > 0 && c[i - 1].is_alphanumeric() {
            i -= 1;
        }
        Pos { columna: i, ..p }
    }

    pub fn palabra_derecha(&self, p: Pos) -> Pos {
        let c: Vec<char> = self.linea(p.linea).chars().collect();
        if p.columna >= c.len() {
            return self.derecha(p);
        }
        let mut i = p.columna;
        while i < c.len() && !c[i].is_alphanumeric() {
            i += 1;
        }
        while i < c.len() && c[i].is_alphanumeric() {
            i += 1;
        }
        Pos { columna: i, ..p }
    }

    /// El texto entre `a` y `b` (`a` antes que `b`).
    pub fn tramo(&self, a: Pos, b: Pos) -> String {
        let (a, b) = (self.ajustar(a), self.ajustar(b));
        if a.linea == b.linea {
            let l = self.linea(a.linea);
            return l[byte(l, a.columna)..byte(l, b.columna)].to_string();
        }
        let mut s = String::from(&self.linea(a.linea)[byte(self.linea(a.linea), a.columna)..]);
        for i in a.linea + 1..b.linea {
            s.push('\n');
            s.push_str(self.linea(i));
        }
        s.push('\n');
        s.push_str(&self.linea(b.linea)[..byte(self.linea(b.linea), b.columna)]);
        s
    }

    fn cambiar_en_crudo(&mut self, a: Pos, b: Pos, nuevo: &str) -> Pos {
        let antes = &self.linea(a.linea)[..byte(self.linea(a.linea), a.columna)];
        let despues = &self.linea(b.linea)[byte(self.linea(b.linea), b.columna)..];
        let mut entero = String::with_capacity(antes.len() + nuevo.len() + despues.len());
        entero.push_str(antes);
        entero.push_str(nuevo);
        entero.push_str(despues);
        let fin = fin_de(a, nuevo);
        let partes: Vec<String> = entero.split('\n').map(String::from).collect();
        self.lineas.splice(a.linea..=b.linea, partes);
        fin
    }

    /// Cambia el tramo `a..b` por `nuevo` y devuelve dónde termina. Lo
    /// `tecleado` de corrido se junta en un solo paso de deshacer.
    pub fn reemplazar(&mut self, a: Pos, b: Pos, nuevo: &str, cursor: Pos, tecleado: bool) -> Pos {
        let (a, b) = (self.ajustar(a.min(b)), self.ajustar(a.max(b)));
        let limpio = nuevo.replace("\r\n", "\n");
        if a == b && limpio.is_empty() {
            return a;
        }
        let quitado = self.tramo(a, b);
        let fin = self.cambiar_en_crudo(a, b, &limpio);
        self.deshechos.clear();
        self.contador += 1;
        if tecleado
            && quitado.is_empty()
            && let Some(u) = self.hechos.last_mut()
            && u.tecleado
            && u.quitado.is_empty()
            && u.version != self.guardada
            && fin_de(u.inicio, &u.puesto) == a
            && !(limpio == " " && !u.puesto.ends_with(' '))
        {
            u.puesto.push_str(&limpio);
            u.version = self.contador;
            return fin;
        }
        self.hechos.push(Cambio { inicio: a, quitado, puesto: limpio, antes: cursor, version: self.contador, tecleado });
        fin
    }

    /// Deshace el último paso y devuelve dónde queda el cursor.
    pub fn deshacer(&mut self) -> Option<Pos> {
        let c = self.hechos.pop()?;
        let fin = fin_de(c.inicio, &c.puesto);
        self.cambiar_en_crudo(c.inicio, fin, &c.quitado);
        let cursor = c.antes;
        self.deshechos.push(c);
        Some(cursor)
    }

    pub fn rehacer(&mut self) -> Option<Pos> {
        let c = self.deshechos.pop()?;
        let fin = fin_de(c.inicio, &c.quitado);
        let cursor = self.cambiar_en_crudo(c.inicio, fin, &c.puesto);
        self.hechos.push(c);
        Some(cursor)
    }

    pub fn modificado(&self) -> bool {
        self.hechos.last().map_or(0, |c| c.version) != self.guardada
    }

    pub fn marcar_guardado(&mut self) {
        self.guardada = self.hechos.last().map_or(0, |c| c.version);
    }

    /// La siguiente aparición desde `desde` (o la anterior antes de `desde`),
    /// sin distinguir mayúsculas y dando la vuelta.
    pub fn buscar(&self, que: &str, desde: Pos, atras: bool) -> Option<(Pos, Pos)> {
        let q: Vec<char> = que.chars().map(minuscula).collect();
        if q.is_empty() {
            return None;
        }
        let total = self.lineas.len();
        let desde = self.ajustar(desde);
        for paso in 0..=total {
            let linea = (desde.linea + if atras { total - paso % total } else { paso }) % total;
            let l: Vec<char> = self.linea(linea).chars().map(minuscula).collect();
            if l.len() < q.len() {
                continue;
            }
            let mut columnas = (0..=l.len() - q.len()).filter(|&i| l[i..i + q.len()] == q[..]);
            let hallada = if atras {
                columnas.rfind(|&i| paso > 0 || i < desde.columna)
            } else {
                columnas.find(|&i| paso > 0 || i >= desde.columna)
            };
            if let Some(columna) = hallada {
                return Some((Pos { linea, columna }, Pos { linea, columna: columna + q.len() }));
            }
        }
        None
    }

    /// La columna a la vista (con tabuladores) del carácter `columna`.
    pub fn visual(&self, linea: usize, columna: usize) -> usize {
        self.linea(linea).chars().take(columna).fold(0, |v, c| v + ancho(c, v, self.tabulador))
    }

    /// El carácter que cae en la columna a la vista `visual`.
    pub fn columna(&self, linea: usize, visual: usize) -> usize {
        let mut v = 0;
        for (i, c) in self.linea(linea).chars().enumerate() {
            let a = ancho(c, v, self.tabulador);
            if visual < v + a {
                return i;
            }
            v += a;
        }
        self.largo(linea)
    }

    /// Como `a_la_vista`, con el carácter de cada columna: cuál es, su número en
    /// el renglón y si es la primera que ocupa.
    pub fn columnas(&self, linea: usize, desde: usize, cantidad: usize) -> Vec<(char, usize, bool)> {
        let mut s = Vec::new();
        let mut v = 0;
        for (n, c) in self.linea(linea).chars().enumerate() {
            if v >= desde + cantidad {
                break;
            }
            let a = ancho(c, v, self.tabulador);
            for i in v..v + a {
                if i >= desde && i < desde + cantidad {
                    s.push((c, n, i == v));
                }
            }
            v += a;
        }
        s
    }

    /// `cantidad` columnas a la vista desde `desde`, con los tabuladores abiertos.
    pub fn a_la_vista(&self, linea: usize, desde: usize, cantidad: usize) -> String {
        let mut s = String::new();
        let mut v = 0;
        for c in self.linea(linea).chars() {
            if v >= desde + cantidad {
                break;
            }
            let a = ancho(c, v, self.tabulador);
            for i in v..v + a {
                if i >= desde && i < desde + cantidad {
                    s.push(if c == '\t' || c.is_control() { ' ' } else { c });
                }
            }
            v += a;
        }
        s
    }
}

fn ancho(c: char, v: usize, tabulador: usize) -> usize {
    if c == '\t' { tabulador - v % tabulador } else { 1 }
}
