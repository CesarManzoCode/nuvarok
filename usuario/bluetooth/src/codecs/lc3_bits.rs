//! El flujo de una trama LC3: desde el principio, el codificador aritmético;
//! desde el final y hacia atrás, los bits sueltos (el menos significativo
//! primero).

use alloc::vec;
use alloc::vec::Vec;

/// Un modelo de 17 símbolos: `(inicio, ancho)` sobre 1024.
pub type Modelo = [(u16, u16); 17];

fn bits_de(rango: u32) -> i32 {
    32 - rango.leading_zeros() as i32
}

pub struct Escritor {
    adelante: Vec<u8>,
    atras: Vec<u8>,
    usados_atras: usize,
    pos: usize,
    bajo: u32,
    rango: u32,
    pendiente: Option<u32>,
    acarreo: u32,
    repetidos: u32,
}

impl Escritor {
    pub fn nuevo(largo: usize) -> Escritor {
        Escritor {
            adelante: vec![0; largo],
            atras: vec![0; largo],
            usados_atras: 0,
            pos: 0,
            bajo: 0,
            rango: 0xff_ffff,
            pendiente: None,
            acarreo: 0,
            repetidos: 0,
        }
    }

    pub fn bit(&mut self, v: u32) {
        let n = self.adelante.len();
        let byte = self.usados_atras / 8;
        if byte < n {
            self.atras[n - 1 - byte] |= ((v & 1) as u8) << (self.usados_atras % 8);
        }
        self.usados_atras += 1;
    }

    pub fn bits(&mut self, v: u32, n: u32) {
        for i in 0..n {
            self.bit(v >> i);
        }
    }

    fn poner(&mut self, byte: u32) {
        if let Some(b) = self.adelante.get_mut(self.pos) {
            *b = byte as u8;
            self.pos += 1;
        }
    }

    fn correr(&mut self) {
        if self.bajo < 0xff_0000 || self.acarreo != 0 {
            if let Some(p) = self.pendiente {
                self.poner(p.wrapping_add(self.acarreo));
            }
            while self.repetidos > 0 {
                self.poner(if self.acarreo != 0 { 0 } else { 0xff });
                self.repetidos -= 1;
            }
            self.pendiente = Some(self.bajo >> 16);
            self.acarreo = 0;
        } else {
            self.repetidos += 1;
        }
        self.bajo = (self.bajo << 8) & 0xff_ffff;
    }

    pub fn simbolo(&mut self, m: &Modelo, s: usize) {
        let (inicio, ancho) = m[s.min(16)];
        let r = self.rango >> 10;
        self.bajo += r * u32::from(inicio);
        self.rango = r * u32::from(ancho);
        self.acarreo |= self.bajo >> 24;
        self.bajo &= 0xff_ffff;
        // Un ancho cero solo sale de un símbolo que no existe.
        while self.rango < 0x1_0000 && self.rango != 0 {
            self.rango <<= 8;
            self.correr();
        }
    }

    /// Bits que quedan libres entre las dos mitades.
    pub fn quedan(&self) -> i32 {
        let pendientes = 26 - bits_de(self.rango) + 8 * (i32::from(self.pendiente.is_some()) + self.repetidos as i32);
        8 * (self.adelante.len() as i32 - self.pos as i32) - self.usados_atras as i32 - pendientes
    }

    /// Cierra el codificador aritmético y junta las dos mitades.
    pub fn terminar(mut self, salida: &mut [u8]) {
        let mut n = 25 - bits_de(self.rango);
        let mut mascara = 0xff_ffffu32 >> n.clamp(0, 31);
        let mut valor = self.bajo + mascara;
        let mut alto = self.bajo + self.rango;
        let pasa_valor = valor >> 24;
        let pasa_alto = alto >> 24;
        valor = (valor & 0xff_ffff) & !mascara;
        alto &= 0xff_ffff;
        if pasa_valor == pasa_alto {
            if valor + mascara >= alto {
                n += 1;
                mascara >>= 1;
                valor = ((self.bajo + mascara) & 0xff_ffff) & !mascara;
            }
            self.acarreo |= u32::from(valor < self.bajo);
        }
        self.bajo = valor;
        while n > 8 {
            self.correr();
            n -= 8;
        }
        self.correr();
        let n = n.clamp(1, 8) as u32;
        let pendiente = self.pendiente.unwrap_or(0);
        let mut final_ = pendiente >> (8 - n);
        if self.repetidos > 0 {
            self.poner(pendiente);
            while self.repetidos > 1 {
                self.poner(0xff);
                self.repetidos -= 1;
            }
            final_ = if n < 8 { 0 } else { 0xff };
        }
        if let Some(b) = self.adelante.get_mut(self.pos) {
            *b = (u32::from(*b) & (0xff >> n)) as u8 | (final_ << (8 - n)) as u8;
        }
        for (s, (a, b)) in salida.iter_mut().zip(self.adelante.iter().zip(&self.atras)) {
            *s = a | b;
        }
    }
}

pub struct Lector<'a> {
    datos: &'a [u8],
    usados_atras: usize,
    pos: usize,
    bajo: u32,
    rango: u32,
    pub mal: bool,
}

impl<'a> Lector<'a> {
    pub fn nuevo(datos: &'a [u8]) -> Lector<'a> {
        let mut l = Lector { datos, usados_atras: 0, pos: 0, bajo: 0, rango: 0xff_ffff, mal: false };
        for _ in 0..3 {
            l.bajo = (l.bajo << 8) | l.byte();
        }
        l
    }

    fn byte(&mut self) -> u32 {
        match self.datos.get(self.pos) {
            Some(&b) => {
                self.pos += 1;
                b.into()
            }
            None => 0,
        }
    }

    pub fn bit(&mut self) -> u32 {
        let n = self.datos.len();
        let byte = self.usados_atras / 8;
        let v = if byte < n { u32::from(self.datos[n - 1 - byte] >> (self.usados_atras % 8)) & 1 } else { 0 };
        self.usados_atras += 1;
        v
    }

    pub fn bits(&mut self, n: u32) -> u32 {
        (0..n).fold(0, |v, i| v | self.bit() << i)
    }

    pub fn simbolo(&mut self, m: &Modelo) -> usize {
        let r = (self.rango >> 10) & 0xffff;
        self.mal |= self.bajo >= r << 10;
        if self.mal {
            self.bajo = 0;
        }
        // El último cuyo inicio no pasa de lo leído.
        let mut s = 16;
        while s > 0 && self.bajo < r * u32::from(m[s].0) {
            s -= 1;
        }
        self.bajo -= r * u32::from(m[s].0);
        self.rango = r * u32::from(m[s].1);
        if self.rango == 0 {
            self.mal = true;
            self.rango = 0xff_ffff;
        }
        while self.rango < 0x1_0000 {
            self.bajo = ((self.bajo << 8) | self.byte()) & 0xff_ffff;
            self.rango <<= 8;
        }
        s
    }

    /// Bits sin leer entre las dos mitades; negativo si se pisaron.
    pub fn quedan(&self) -> i32 {
        8 * self.datos.len() as i32 - self.usados_atras as i32 - 8 * (self.pos as i32 - 3) - (26 - bits_de(self.rango))
    }
}
