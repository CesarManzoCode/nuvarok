//! Escribir, mover el cursor, borrar y desplazar.

use super::ordenes::Suceso;
use super::celdas::{Guardada, Pluma, VACIA, atributo, renglon};
use super::{Rejilla, modo};

/// El juego de líneas de DEC, desde `` ` `` hasta `~`.
const LINEAS: [char; 31] = [
    '◆', '▒', '␉', '␌', '␍', '␊', '°', '±', '␤', '␋', '┘', '┐', '┌', '└', '┼', '⎺', '⎻', '─', '⎼', '⎽', '├', '┤', '┴',
    '┬', '│', '≤', '≥', 'π', '≠', '£', '·',
];

impl Rejilla {
    /// Lo que queda al borrar: el fondo que se esté usando.
    fn hueco(&self) -> Guardada {
        Guardada { pluma: Pluma { fondo: self.pluma.fondo, ..Pluma::default() }, ..VACIA }
    }

    fn ultima(&self) -> u32 {
        self.columnas - 1
    }

    fn region_entera(&self) -> bool {
        self.arriba == 0 && self.abajo == self.filas - 1
    }

    /// Antes de cambiar columnas `[desde, hasta)` del renglón `fila`: un
    /// carácter ancho pisado a medias se va entero.
    fn partir_anchos(&mut self, fila: usize, desde: usize, hasta: usize) {
        let hueco = self.hueco();
        let Some(r) = self.pantalla.get_mut(fila) else { return };
        if desde > 0 && r.celdas.get(desde).is_some_and(|g| g.tiene(atributo::CONTINUACION)) {
            r.celdas[desde - 1] = hueco;
        }
        if r.celdas.get(hasta).is_some_and(|g| g.tiene(atributo::CONTINUACION)) {
            r.celdas[hasta] = hueco;
        }
    }

    fn rellenar(&mut self, fila: u32, desde: u32, hasta: u32) {
        let hueco = self.hueco();
        let (f, d, h) = (fila as usize, desde.min(self.columnas) as usize, hasta.min(self.columnas) as usize);
        if d >= h {
            return;
        }
        self.partir_anchos(f, d, h);
        if let Some(r) = self.pantalla.get_mut(f) {
            r.celdas[d..h].fill(hueco);
        }
    }

    /// Sube `n` renglones los de `desde` a `hasta`, con las dos incluidas.
    fn correr_arriba(&mut self, desde: u32, hasta: u32, n: u32, pasan: bool) {
        for _ in 0..n.min(hasta - desde + 1) {
            let Some(r) = self.pantalla.remove(desde as usize) else { return };
            if pasan {
                self.guardar(r);
                // Quien mira lo pasado sigue viendo lo mismo.
                if self.atras > 0 {
                    self.atras = (self.atras + 1).min(self.pasados.len());
                }
            } else if !self.graficos.colocadas.is_empty() {
                self.correr_fotos(desde, hasta, 1);
            }
            let nuevo = renglon(self.columnas, self.hueco());
            self.pantalla.insert(hasta as usize, nuevo);
        }
    }

    fn correr_abajo(&mut self, desde: u32, hasta: u32, n: u32) {
        for _ in 0..n.min(hasta - desde + 1) {
            if !self.graficos.colocadas.is_empty() {
                self.correr_fotos(desde, hasta, -1);
            }
            self.pantalla.remove(hasta as usize);
            let nuevo = renglon(self.columnas, self.hueco());
            self.pantalla.insert(desde as usize, nuevo);
        }
    }

    fn pasan(&self) -> bool {
        self.arriba == 0 && !self.hay(modo::ALTERNA)
    }

    /// Baja una fila, desplazando la región si está en su última.
    pub(super) fn avanzar(&mut self) {
        if self.fila == self.abajo {
            self.correr_arriba(self.arriba, self.abajo, 1, self.pasan());
        } else if self.fila + 1 < self.filas {
            self.fila += 1;
        }
    }

    /// `ESC D`, y el salto de renglón de xterm.
    pub(super) fn indice(&mut self) {
        let en_borde = self.fila == self.abajo && !self.region_entera();
        self.columna = self.columna.min(self.ultima());
        self.avanzar();
        if en_borde {
            self.inexacto();
        } else {
            self.eco("\n");
            let columna = self.columna;
            if columna > 0 {
                self.eco_mover(self.fila);
            }
        }
    }

    pub(super) fn indice_inverso(&mut self) {
        if self.fila == self.arriba {
            self.correr_abajo(self.arriba, self.abajo, 1);
            self.inexacto();
        } else {
            self.subir(1);
        }
    }

    pub(super) fn retorno(&mut self) {
        self.columna = 0;
        self.eco("\r");
    }

    pub(super) fn control(&mut self, c: char) {
        match c {
            '\n' | '\x0b' | '\x0c' => {
                if !self.hay(modo::SALTO_COMPLETO) {
                    return self.indice();
                }
                let en_borde = self.fila == self.abajo && !self.region_entera();
                self.columna = 0;
                self.avanzar();
                self.pantalla[self.fila as usize].seguido = false;
                if en_borde {
                    self.inexacto();
                } else {
                    self.eco("\n");
                }
            }
            '\r' => self.retorno(),
            '\t' => {
                let antes = self.columna.min(self.ultima());
                self.tabular();
                let fila = &self.pantalla[self.fila as usize].celdas;
                let vacio = fila[antes as usize..self.columna as usize].iter().all(|g| *g == VACIA);
                let de_siempre = self.columna == ((antes / 8 + 1) * 8).min(self.ultima());
                if vacio && de_siempre {
                    self.eco("\t");
                } else {
                    self.eco_mover(self.fila);
                }
            }
            '\x08' => self.atras_una(),
            '\x07' => self.avisar_de(Suceso::Campana),
            '\x0e' => self.juego = 1,
            '\x0f' => self.juego = 0,
            _ => {}
        }
    }

    fn atras_una(&mut self) {
        let completo = self.hay(modo::SALTO_COMPLETO);
        if self.columna >= self.columnas && !completo {
            // Con el salto de renglón pendiente, el cursor está en la última.
            self.columna = self.columnas.saturating_sub(2);
            self.eco("\x08\x08");
        } else if self.columna > 0 {
            self.columna -= 1;
            self.eco("\x08");
        } else if completo && self.fila > 0 && self.pantalla[self.fila as usize].seguido {
            // Quien edita un renglón largo vuelve al de arriba.
            let antes = self.fila;
            self.fila -= 1;
            self.columna = self.ultima();
            self.eco_mover(antes);
        }
    }

    pub(super) fn imprimir(&mut self, c: char) {
        let c = match c {
            '`'..='~' if self.graficos[self.juego.min(1)] => LINEAS[c as usize - '`' as usize],
            c => c,
        };
        self.ultimo = c;
        self.imprimir_tal_cual(c);
    }

    pub(super) fn imprimir_tal_cual(&mut self, c: char) {
        let n = self.ancho_de(c).min(self.columnas);
        if n == 0 {
            return self.combinar(c);
        }
        if self.columna + n > self.columnas {
            if !self.hay(modo::AUTOMARGEN) {
                if self.columna >= self.columnas {
                    self.eco("\x1b[1D");
                }
                self.columna = self.columnas - n;
            } else {
                // La consola baja sola al llegar al borde.
                if self.columna < self.columnas {
                    self.eco(" ");
                }
                let en_borde = self.fila == self.abajo && !self.region_entera();
                self.columna = 0;
                self.avanzar();
                self.pantalla[self.fila as usize].seguido = true;
                if en_borde {
                    self.inexacto();
                }
            }
        }
        let insertar = self.hay(modo::INSERTAR);
        if insertar {
            self.abrir_hueco(n);
        }
        let (f, col) = (self.fila as usize, self.columna as usize);
        self.partir_anchos(f, col, col + n as usize);
        let mut pluma = self.pluma;
        if n == 2 {
            pluma.atributos |= atributo::ANCHA;
        }
        let celdas = &mut self.pantalla[f].celdas;
        celdas[col] = Guardada { c, marca: '\0', pluma };
        if n == 2 {
            pluma.atributos = pluma.atributos & !atributo::ANCHA | atributo::CONTINUACION;
            celdas[col + 1] = Guardada { c: ' ', marca: '\0', pluma };
        }
        self.columna += n;
        if insertar {
            self.eco_renglon();
        } else {
            self.eco_celda(c, n);
        }
        if self.columna >= self.columnas && !self.hay(modo::AUTOMARGEN) {
            self.columna = self.ultima();
            self.eco("\x1b[1D");
        }
    }

    /// Un carácter sin ancho se queda con el anterior.
    fn combinar(&mut self, c: char) {
        let Some(mut col) = (self.columna as usize).checked_sub(1) else { return };
        let Some(r) = self.pantalla.get_mut(self.fila as usize) else { return };
        if r.celdas.get(col).is_some_and(|g| g.tiene(atributo::CONTINUACION)) {
            col = col.saturating_sub(1);
        }
        if let Some(g) = r.celdas.get_mut(col)
            && g.marca == '\0'
        {
            g.marca = c;
        }
    }

    pub(super) fn alinear(&mut self) {
        for r in &mut self.pantalla {
            r.celdas.fill(Guardada { c: 'E', ..VACIA });
        }
        (self.arriba, self.abajo) = (0, self.filas - 1);
        (self.fila, self.columna) = (0, 0);
        self.rehacer();
    }

    // ---- Cursor --------------------------------------------------------------

    pub(super) fn mover(&mut self, fila: u32, columna: u32) {
        let antes = self.fila;
        (self.fila, self.columna) = (fila, columna);
        self.eco_mover(antes);
    }

    pub(super) fn subir(&mut self, n: u32) {
        let tope = if self.fila >= self.arriba { self.arriba } else { 0 };
        self.mover(self.fila.saturating_sub(n).max(tope), self.columna.min(self.ultima()));
    }

    pub(super) fn bajar_cursor(&mut self, n: u32) {
        let tope = if self.fila <= self.abajo { self.abajo } else { self.filas - 1 };
        self.mover((self.fila + n).min(tope), self.columna.min(self.ultima()));
    }

    pub(super) fn derecha(&mut self, n: u32) {
        self.mover(self.fila, (self.columna + n).min(self.ultima()));
    }

    pub(super) fn izquierda(&mut self, n: u32) {
        self.mover(self.fila, self.columna.min(self.ultima()).saturating_sub(n));
    }

    pub(super) fn a_columna(&mut self, columna: u32) {
        self.mover(self.fila, columna.min(self.ultima()));
    }

    pub(super) fn a_fila(&mut self, fila: u32) {
        let fila = self.fila_pedida(fila);
        self.mover(fila, self.columna.min(self.ultima()));
    }

    fn fila_pedida(&self, fila: u32) -> u32 {
        if self.hay(modo::ORIGEN) { (self.arriba + fila).min(self.abajo) } else { fila.min(self.filas - 1) }
    }

    /// `ESC [ f ; c H`, desde 0.
    pub(super) fn ir(&mut self, fila: u32, columna: u32) {
        self.fila = self.fila_pedida(fila);
        self.columna = columna.min(self.ultima());
        self.eco_ir();
    }

    pub(super) fn tabular(&mut self) {
        let desde = self.columna.min(self.ultima()) + 1;
        self.columna = (desde..self.columnas).find(|&c| self.paradas[c as usize]).unwrap_or(self.ultima());
    }

    pub(super) fn tabular_atras(&mut self) {
        let hasta = self.columna.min(self.ultima());
        let columna = (0..hasta).rev().find(|&c| self.paradas[c as usize]).unwrap_or(0);
        self.mover(self.fila, columna);
    }

    pub(super) fn poner_parada(&mut self) {
        let c = self.columna.min(self.ultima()) as usize;
        self.paradas[c] = true;
    }

    pub(super) fn quitar_paradas(&mut self, que: u32) {
        match que {
            0 => {
                let c = self.columna.min(self.ultima()) as usize;
                self.paradas[c] = false;
            }
            3 => self.paradas.fill(false),
            _ => {}
        }
    }

    /// `ESC [ a ; b r`, con los números como llegan.
    pub(super) fn region(&mut self, arriba: u32, abajo: u32) {
        let a = arriba.max(1) - 1;
        let b = if abajo == 0 { self.filas } else { abajo.min(self.filas) } - 1;
        if a < b {
            (self.arriba, self.abajo) = (a, b);
            self.ir(0, 0);
        }
    }

    // ---- Borrar, insertar y desplazar ----------------------------------------

    /// Desde qué columna borra o inserta: con el salto pendiente, la última.
    fn desde_columna(&self) -> u32 {
        if self.hay(modo::SALTO_COMPLETO) { self.columna } else { self.columna.min(self.ultima()) }
    }

    pub(super) fn borrar_pantalla(&mut self, que: u32) {
        let desde = match que {
            0 => Some(if self.columna == 0 { self.fila } else { self.fila + 1 }),
            2 => Some(0),
            _ => None,
        };
        if let Some(f) = desde {
            self.pantalla.iter_mut().skip(f as usize).for_each(|r| r.marca = 0);
        }
        if que == 2 && !self.graficos.colocadas.is_empty() {
            let (arriba, alterna) = (self.pasaron, self.hay(modo::ALTERNA));
            self.quitar_fotos(|c| c.alterna == alterna && c.linea + u64::from(c.filas) > arriba);
        }
        match que {
            0 => {
                self.rellenar(self.fila, self.desde_columna(), self.columnas);
                (self.fila + 1..self.filas).for_each(|f| self.rellenar(f, 0, self.columnas));
                self.eco("\x1b[J");
            }
            1 => {
                (0..self.fila).for_each(|f| self.rellenar(f, 0, self.columnas));
                self.rellenar(self.fila, 0, self.columna.saturating_add(1));
                self.inexacto();
            }
            2 => {
                (0..self.filas).for_each(|f| self.rellenar(f, 0, self.columnas));
                if self.hay(modo::SALTO_COMPLETO) {
                    (self.fila, self.columna) = (0, 0);
                    self.eco("\x1b[2J");
                } else {
                    self.eco("\x1b[2J");
                    self.eco_ir();
                }
            }
            3 => self.olvidar_historial(),
            _ => {}
        }
    }

    pub(super) fn borrar_renglon(&mut self, que: u32) {
        match que {
            0 => {
                self.rellenar(self.fila, self.desde_columna(), self.columnas);
                self.eco("\x1b[K");
            }
            1 => {
                self.rellenar(self.fila, 0, self.columna.saturating_add(1));
                self.eco_renglon();
            }
            2 => {
                self.rellenar(self.fila, 0, self.columnas);
                self.eco_renglon();
            }
            _ => {}
        }
    }

    fn abrir_hueco(&mut self, n: u32) {
        let (f, col) = (self.fila as usize, self.desde_columna().min(self.ultima()) as usize);
        let n = (n as usize).min(self.columnas as usize - col);
        let hueco = self.hueco();
        self.partir_anchos(f, col, col);
        let columnas = self.columnas;
        if let Some(r) = self.pantalla.get_mut(f) {
            r.celdas.truncate(r.celdas.len() - n);
            for _ in 0..n {
                r.celdas.insert(col, hueco);
            }
            r.medir(columnas);
        }
    }

    pub(super) fn insertar_caracteres(&mut self, n: u32) {
        self.abrir_hueco(n);
        self.eco_renglon();
    }

    pub(super) fn borrar_caracteres(&mut self, n: u32) {
        let (f, col) = (self.fila as usize, self.desde_columna().min(self.ultima()) as usize);
        let n = (n as usize).min(self.columnas as usize - col);
        let hueco = self.hueco();
        self.partir_anchos(f, col, col + n);
        if let Some(r) = self.pantalla.get_mut(f) {
            r.celdas.drain(col..col + n);
            r.celdas.resize(self.columnas as usize, hueco);
        }
        self.eco_renglon();
    }

    pub(super) fn vaciar_caracteres(&mut self, n: u32) {
        let col = self.desde_columna().min(self.ultima());
        self.rellenar(self.fila, col, col.saturating_add(n));
        self.eco_renglon();
    }

    pub(super) fn insertar_renglones(&mut self, n: u32) {
        if (self.arriba..=self.abajo).contains(&self.fila) {
            self.correr_abajo(self.fila, self.abajo, n);
            self.columna = 0;
            self.inexacto();
        }
    }

    pub(super) fn borrar_renglones(&mut self, n: u32) {
        if (self.arriba..=self.abajo).contains(&self.fila) {
            self.correr_arriba(self.fila, self.abajo, n, false);
            self.columna = 0;
            self.inexacto();
        }
    }

    pub(super) fn desplazar_arriba(&mut self, n: u32) {
        self.correr_arriba(self.arriba, self.abajo, n, self.pasan());
        self.inexacto();
    }

    pub(super) fn desplazar_abajo(&mut self, n: u32) {
        self.correr_abajo(self.arriba, self.abajo, n);
        self.inexacto();
    }
}
