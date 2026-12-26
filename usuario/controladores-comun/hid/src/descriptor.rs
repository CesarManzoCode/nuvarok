//! El descriptor de informes (HID 1.11, capítulos 5 y 6): de sus bytes a la
//! lista de campos, cada uno con su informe, su posición, su rango y sus usos.

use alloc::vec::Vec;

use controlador::Fallo;

// Topes: un descriptor viene del aparato.
const MAX_CAMPOS: usize = 4096;
const MAX_COLECCIONES: usize = 1024;
const MAX_PILA: usize = 16;
const MAX_ANIDADAS: usize = 32;
const MAX_USOS: usize = 1024;
/// Bits de un informe (8 KiB).
const MAX_BITS: u32 = 8192 * 8;

/// Sin colección (un campo fuera de toda, o la de arriba de todo).
pub const SIN_COLECCION: u16 = u16::MAX;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum TipoInforme {
    #[default]
    Entrada = 1,
    Salida = 2,
    Caracteristica = 3,
}

/// Bits del dato de un elemento principal (6.2.2.5).
pub mod banderas {
    pub const CONSTANTE: u32 = 1 << 0;
    pub const VARIABLE: u32 = 1 << 1;
    pub const RELATIVO: u32 = 1 << 2;
    pub const NULO: u32 = 1 << 6;
}

/// Tipo de la colección de aplicación (6.2.2.6).
pub const APLICACION: u8 = 0x01;

#[derive(Clone, Debug)]
pub struct Coleccion {
    pub tipo: u8,
    /// Uso completo: página en los 16 bits altos.
    pub uso: u32,
    pub padre: u16,
}

/// Uno o varios elementos iguales de un informe.
#[derive(Clone, Debug)]
pub struct Campo {
    pub tipo: TipoInforme,
    /// Número del informe; 0 si no se numeran.
    pub id: u8,
    /// Bit donde empieza, sin contar el byte del número.
    pub inicio: u32,
    /// Bits de cada elemento.
    pub bits: u32,
    pub cuenta: u32,
    /// `banderas::*`.
    pub banderas: u32,
    pub minimo: i32,
    pub maximo: i32,
    pub fisico_minimo: i32,
    pub fisico_maximo: i32,
    pub unidad: u32,
    /// Potencia de diez de la unidad física.
    pub exponente: i8,
    /// Rangos de usos completos, en el orden declarado.
    pub usos: Vec<(u32, u32)>,
    pub coleccion: u16,
}

impl Campo {
    pub fn es_constante(&self) -> bool {
        self.banderas & banderas::CONSTANTE != 0
    }

    pub fn es_variable(&self) -> bool {
        self.banderas & banderas::VARIABLE != 0
    }

    pub fn es_relativo(&self) -> bool {
        self.banderas & banderas::RELATIVO != 0
    }

    /// El uso declarado en el lugar `i` de la lista.
    pub fn uso_numero(&self, mut i: u32) -> Option<u32> {
        for &(desde, hasta) in &self.usos {
            let n = hasta.saturating_sub(desde).saturating_add(1);
            if i < n {
                return desde.checked_add(i);
            }
            i -= n;
        }
        None
    }

    /// El uso del elemento `i` de uno variable: el último se repite (6.2.2.8).
    pub fn uso(&self, i: u32) -> Option<u32> {
        self.uso_numero(i).or_else(|| self.usos.last().map(|&(_, hasta)| hasta))
    }

    /// El primer elemento variable con ese uso.
    pub fn elemento(&self, uso: u32) -> Option<u32> {
        let mut base = 0u32;
        for &(desde, hasta) in &self.usos {
            if (desde..=hasta).contains(&uso) {
                return base.checked_add(uso - desde).filter(|i| *i < self.cuenta);
            }
            base = base.saturating_add(hasta.saturating_sub(desde).saturating_add(1));
        }
        None
    }

    /// En uno de lista (*array*), el lugar que hay que escribir para elegir `uso`.
    pub fn valor_de(&self, uso: u32) -> Option<i32> {
        let mut base = 0u32;
        for &(desde, hasta) in &self.usos {
            if (desde..=hasta).contains(&uso) {
                let lugar = base.checked_add(uso - desde)?;
                return self.minimo.checked_add(i32::try_from(lugar).ok()?);
            }
            base = base.saturating_add(hasta.saturating_sub(desde).saturating_add(1));
        }
        None
    }
}

#[derive(Debug, Default)]
pub struct Descriptor {
    pub campos: Vec<Campo>,
    pub colecciones: Vec<Coleccion>,
    /// Los informes empiezan con un byte con su número.
    pub numerados: bool,
    /// Bits de cada informe.
    largos: Vec<(TipoInforme, u8, u32)>,
}

impl Descriptor {
    /// Bytes del informe, sin contar el del número.
    pub fn largo(&self, tipo: TipoInforme, id: u8) -> Option<usize> {
        self.largos.iter().find(|l| l.0 == tipo && l.1 == id).map(|l| l.2.div_ceil(8) as usize)
    }

    /// Bytes del informe más largo de ese tipo, con el del número.
    pub fn mayor(&self, tipo: TipoInforme) -> usize {
        let cuerpo = self.largos.iter().filter(|l| l.0 == tipo).map(|l| l.2.div_ceil(8) as usize).max().unwrap_or(0);
        if cuerpo == 0 { 0 } else { cuerpo + usize::from(self.numerados) }
    }

    /// La colección de más afuera que contiene a `coleccion`.
    pub fn aplicacion(&self, mut coleccion: u16) -> Option<u16> {
        loop {
            let c = self.colecciones.get(usize::from(coleccion))?;
            if c.padre == SIN_COLECCION {
                return Some(coleccion);
            }
            coleccion = c.padre;
        }
    }

    /// La colección con ese uso que contiene a `coleccion` (o es ella).
    pub fn ancestro(&self, mut coleccion: u16, uso: u32) -> Option<u16> {
        loop {
            let c = self.colecciones.get(usize::from(coleccion))?;
            if c.uso == uso {
                return Some(coleccion);
            }
            coleccion = c.padre;
        }
    }

    pub fn uso_de(&self, coleccion: u16) -> u32 {
        self.colecciones.get(usize::from(coleccion)).map_or(0, |c| c.uso)
    }

    pub fn analizar(bytes: &[u8]) -> Result<Descriptor, Fallo> {
        Analisis::default().correr(bytes)
    }
}

/// Lo que se hereda de un elemento a otro (globales).
#[derive(Clone, Copy, Default)]
struct Globales {
    pagina: u32,
    minimo: i32,
    maximo: i32,
    /// El máximo sin signo, para los que escriben 0xFF queriendo decir 255.
    maximo_crudo: u32,
    fisico_minimo: i32,
    fisico_maximo: i32,
    exponente: i8,
    unidad: u32,
    bits: u32,
    cuenta: u32,
    id: u8,
}

/// Un uso local: con `corto` le falta la página, que es la que haya al llegar el
/// elemento principal.
#[derive(Clone, Copy)]
struct Rango {
    desde: u32,
    hasta: u32,
    corto: bool,
}

#[derive(Default)]
struct Analisis {
    d: Descriptor,
    g: Globales,
    pila: Vec<Globales>,
    abiertas: Vec<u16>,
    usos: Vec<Rango>,
    minimo_uso: Option<(u32, bool)>,
    delimitado: Option<bool>,
}

fn malo(que: &str, donde: usize) -> Fallo {
    Fallo::protocolo(alloc::format!("descriptor de informes HID: {} (byte {})", que, donde))
}

impl Analisis {
    fn correr(mut self, bytes: &[u8]) -> Result<Descriptor, Fallo> {
        let mut i = 0usize;
        while let Some(&prefijo) = bytes.get(i) {
            // Elemento largo: ninguno está definido; se salta.
            if prefijo == 0xfe {
                let largo = usize::from(*bytes.get(i + 1).ok_or_else(|| malo("un elemento largo cortado", i))?);
                i = i.saturating_add(3 + largo);
                continue;
            }
            let n = [0usize, 1, 2, 4][usize::from(prefijo & 3)];
            let dato = bytes.get(i + 1..i + 1 + n).ok_or_else(|| malo("un elemento cortado", i))?;
            let sin_signo = dato.iter().rev().fold(0u32, |a, &b| a << 8 | u32::from(b));
            let con_signo = match n {
                1 => i32::from(sin_signo as u8 as i8),
                2 => i32::from(sin_signo as u16 as i16),
                _ => sin_signo as i32,
            };
            let etiqueta = prefijo >> 4;
            match (prefijo >> 2) & 3 {
                0 => self.principal(etiqueta, sin_signo, i)?,
                1 => self.global(etiqueta, sin_signo, con_signo, i)?,
                2 => self.local(etiqueta, sin_signo, n == 4),
                _ => {}
            }
            i += 1 + n;
        }
        if self.d.campos.is_empty() {
            return Err(Fallo::protocolo("descriptor de informes HID: no declara ningún campo"));
        }
        Ok(self.d)
    }

    fn global(&mut self, etiqueta: u8, sin: u32, con: i32, i: usize) -> Result<(), Fallo> {
        match etiqueta {
            0x0 => self.g.pagina = sin & 0xffff,
            0x1 => self.g.minimo = con,
            0x2 => {
                self.g.maximo = con;
                self.g.maximo_crudo = sin;
            }
            0x3 => self.g.fisico_minimo = con,
            0x4 => self.g.fisico_maximo = con,
            // Un medio byte con signo (6.2.2.7); algunos escriben el byte entero.
            0x5 => self.g.exponente = if sin <= 0xf { if sin > 7 { sin as i8 - 16 } else { sin as i8 } } else { con.clamp(-128, 127) as i8 },
            0x6 => self.g.unidad = sin,
            0x7 => self.g.bits = sin,
            0x8 => {
                let id = u8::try_from(sin).map_err(|_| malo("un número de informe mayor que 255", i))?;
                if id != 0 {
                    self.g.id = id;
                    self.d.numerados = true;
                }
            }
            0x9 => self.g.cuenta = sin,
            0xa => {
                if self.pila.len() >= MAX_PILA {
                    return Err(malo("demasiados Push", i));
                }
                self.pila.push(self.g);
            }
            0xb => self.g = self.pila.pop().ok_or_else(|| malo("un Pop sin Push", i))?,
            _ => {}
        }
        Ok(())
    }

    fn local(&mut self, etiqueta: u8, sin: u32, largo: bool) {
        // De un grupo delimitado (usos alternativos) solo vale el primero.
        if etiqueta == 0xa {
            self.delimitado = (sin != 0).then_some(false);
            return;
        }
        if self.delimitado == Some(true) {
            return;
        }
        match etiqueta {
            0x0 => {
                if self.usos.len() < MAX_USOS {
                    self.usos.push(Rango { desde: sin, hasta: sin, corto: !largo });
                }
                if self.delimitado.is_some() {
                    self.delimitado = Some(true);
                }
            }
            0x1 => self.minimo_uso = Some((sin, !largo)),
            0x2 => {
                if let Some((desde, corto)) = self.minimo_uso.take()
                    && desde <= sin
                    && self.usos.len() < MAX_USOS
                {
                    self.usos.push(Rango { desde, hasta: sin, corto });
                }
            }
            _ => {}
        }
    }

    fn completo(&self, uso: u32, corto: bool) -> u32 {
        if corto { self.g.pagina << 16 | (uso & 0xffff) } else { uso }
    }

    fn principal(&mut self, etiqueta: u8, sin: u32, i: usize) -> Result<(), Fallo> {
        match etiqueta {
            0x8 => self.campo(TipoInforme::Entrada, sin, i)?,
            0x9 => self.campo(TipoInforme::Salida, sin, i)?,
            0xb => self.campo(TipoInforme::Caracteristica, sin, i)?,
            0xa => {
                if self.d.colecciones.len() >= MAX_COLECCIONES || self.abiertas.len() >= MAX_ANIDADAS {
                    return Err(malo("demasiadas colecciones", i));
                }
                let uso = self.usos.first().map_or(0, |r| self.completo(r.desde, r.corto));
                let padre = self.abiertas.last().copied().unwrap_or(SIN_COLECCION);
                self.abiertas.push(self.d.colecciones.len() as u16);
                self.d.colecciones.push(Coleccion { tipo: sin as u8, uso, padre });
            }
            0xc => {
                self.abiertas.pop().ok_or_else(|| malo("un End Collection de más", i))?;
            }
            _ => {}
        }
        // Los locales valen hasta el primer elemento principal.
        self.usos.clear();
        self.minimo_uso = None;
        self.delimitado = None;
        Ok(())
    }

    fn campo(&mut self, tipo: TipoInforme, dato: u32, i: usize) -> Result<(), Fallo> {
        let g = self.g;
        let total = g.bits.checked_mul(g.cuenta).filter(|t| *t <= MAX_BITS).ok_or_else(|| malo("un campo enorme", i))?;
        if total == 0 {
            return Ok(());
        }
        let posicion = match self.d.largos.iter().position(|l| l.0 == tipo && l.1 == g.id) {
            Some(p) => p,
            None => {
                self.d.largos.push((tipo, g.id, 0));
                self.d.largos.len() - 1
            }
        };
        let inicio = self.d.largos[posicion].2;
        self.d.largos[posicion].2 =
            inicio.checked_add(total).filter(|t| *t <= MAX_BITS).ok_or_else(|| malo("un informe enorme", i))?;
        // Sin usos es relleno; más de 32 bits por elemento no es un número.
        if self.usos.is_empty() || g.bits > 32 {
            return Ok(());
        }
        if self.d.campos.len() >= MAX_CAMPOS {
            return Err(malo("demasiados campos", i));
        }
        let usos = self.usos.iter().map(|r| (self.completo(r.desde, r.corto), self.completo(r.hasta, r.corto))).collect();
        let maximo = if g.minimo >= 0 && g.maximo < g.minimo { g.maximo_crudo.min(i32::MAX as u32) as i32 } else { g.maximo };
        // Físicos en cero: los mismos que los lógicos (6.2.2.7).
        let (fisico_minimo, fisico_maximo) =
            if g.fisico_minimo == 0 && g.fisico_maximo == 0 { (g.minimo, maximo) } else { (g.fisico_minimo, g.fisico_maximo) };
        self.d.campos.push(Campo {
            tipo,
            id: g.id,
            inicio,
            bits: g.bits,
            cuenta: g.cuenta,
            banderas: dato,
            minimo: g.minimo,
            maximo,
            fisico_minimo,
            fisico_maximo,
            unidad: g.unidad,
            exponente: g.exponente,
            usos,
            coleccion: self.abiertas.last().copied().unwrap_or(SIN_COLECCION),
        });
        Ok(())
    }
}
