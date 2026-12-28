//! Lectura y escritura de bits, y el empaquetado Annex B de H.264 y H.265.

use alloc::vec::Vec;

use crate::Res;

/// Lee bits de mayor a menor. Pasarse del final da ceros y lo deja anotado:
/// quien lee comprueba `fin` al terminar.
pub struct Lector<'a> {
    datos: &'a [u8],
    pos: usize,
    agotado: bool,
}

impl<'a> Lector<'a> {
    pub fn nuevo(datos: &'a [u8]) -> Lector<'a> {
        Lector { datos, pos: 0, agotado: false }
    }

    pub fn bit(&mut self) -> u32 {
        let Some(b) = self.datos.get(self.pos / 8) else {
            self.agotado = true;
            return 0;
        };
        let v = u32::from(b >> (7 - self.pos % 8)) & 1;
        self.pos += 1;
        v
    }

    pub fn si(&mut self) -> bool {
        self.bit() != 0
    }

    pub fn bits(&mut self, n: u32) -> u32 {
        (0..n.min(32)).fold(0u32, |v, _| (v << 1) | self.bit())
    }

    /// Exp-Golomb sin signo.
    pub fn ue(&mut self) -> u32 {
        let mut ceros = 0;
        while self.bit() == 0 {
            ceros += 1;
            if ceros > 31 || self.agotado {
                self.agotado = true;
                return 0;
            }
        }
        ((1u64 << ceros) - 1).saturating_add(u64::from(self.bits(ceros))).min(u64::from(u32::MAX)) as u32
    }

    /// Exp-Golomb sin signo que no puede pasar de `tope`.
    pub fn ue_hasta(&mut self, tope: u32) -> Res<u32> {
        let v = self.ue();
        if v > tope { Err("un valor del flujo está fuera de su rango") } else { Ok(v) }
    }

    pub fn se(&mut self) -> i32 {
        let v = self.ue();
        let mitad = (v / 2 + v % 2).min(i32::MAX as u32) as i32;
        if v % 2 == 1 { mitad } else { -mitad }
    }

    /// Entero con signo de `n` bits en complemento a dos.
    pub fn con_signo(&mut self, n: u32) -> i32 {
        let n = n.clamp(1, 32);
        let v = self.bits(n);
        ((v << (32 - n)) as i32) >> (32 - n)
    }

    pub fn saltar(&mut self, n: u32) {
        for _ in 0..n {
            self.bit();
            if self.agotado {
                break;
            }
        }
    }

    pub fn alinear(&mut self) {
        self.pos = self.pos.div_ceil(8) * 8;
    }

    /// Bits ya leídos.
    pub fn posicion(&self) -> usize {
        self.pos
    }

    /// Si antes del bit de parada de un RBSP queda algo por leer.
    pub fn mas_rbsp(&self) -> bool {
        let Some(ultimo) = self.datos.iter().rposition(|b| *b != 0) else { return false };
        let parada = ultimo * 8 + 7 - self.datos[ultimo].trailing_zeros() as usize;
        self.pos < parada
    }

    pub fn fin(&self) -> Res<()> {
        if self.agotado { Err("el flujo se acaba antes de terminar una cabecera") } else { Ok(()) }
    }
}

/// Escribe bits de mayor a menor.
#[derive(Default)]
pub struct Escritor {
    bytes: Vec<u8>,
    /// Bits usados del último byte.
    usados: u32,
}

impl Escritor {
    pub fn nuevo() -> Escritor {
        Escritor::default()
    }

    pub fn bit(&mut self, b: u32) {
        if self.usados == 0 {
            self.bytes.push(0);
        }
        if let Some(u) = self.bytes.last_mut() {
            *u |= ((b & 1) as u8) << (7 - self.usados);
        }
        self.usados = (self.usados + 1) % 8;
    }

    pub fn bits(&mut self, n: u32, valor: u32) {
        for i in (0..n.min(32)).rev() {
            self.bit(valor >> i);
        }
    }

    pub fn si(&mut self, b: bool) {
        self.bit(u32::from(b));
    }

    pub fn ue(&mut self, valor: u32) {
        let v = u64::from(valor) + 1;
        let n = 64 - v.leading_zeros();
        for _ in 1..n {
            self.bit(0);
        }
        for i in (0..n).rev() {
            self.bit((v >> i) as u32);
        }
    }

    pub fn se(&mut self, valor: i32) {
        let v = if valor > 0 { (valor as u32).saturating_mul(2) - 1 } else { valor.unsigned_abs().saturating_mul(2) };
        self.ue(v);
    }

    /// El bit de parada y ceros hasta completar el byte.
    pub fn cerrar(&mut self) {
        self.bit(1);
        while self.usados != 0 {
            self.bit(0);
        }
    }

    /// Bits escritos.
    pub fn largo(&self) -> usize {
        self.bytes.len() * 8 - ((8 - self.usados) % 8) as usize
    }

    pub fn bytes(self) -> Vec<u8> {
        self.bytes
    }

    /// Como unidad Annex B: inicio, cabecera y el cuerpo con sus bytes de escape.
    pub fn como_nal(self, cabecera: &[u8]) -> Vec<u8> {
        let mut salida = Vec::with_capacity(self.bytes.len() + cabecera.len() + 8);
        salida.extend_from_slice(&[0, 0, 0, 1]);
        salida.extend_from_slice(cabecera);
        let mut ceros = 0;
        for b in self.bytes {
            if ceros >= 2 && b <= 3 {
                salida.push(3);
                ceros = 0;
            }
            ceros = if b == 0 { ceros + 1 } else { 0 };
            salida.push(b);
        }
        salida
    }
}

/// Las unidades NAL de un flujo Annex B, sin sus códigos de inicio.
pub fn unidades(datos: &[u8]) -> Vec<&[u8]> {
    let mut inicios = Vec::new();
    let mut i = 0;
    while i + 3 <= datos.len() {
        if datos[i] == 0 && datos[i + 1] == 0 && datos[i + 2] == 1 {
            inicios.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut salida = Vec::with_capacity(inicios.len());
    for (n, &desde) in inicios.iter().enumerate() {
        let hasta = inicios.get(n + 1).map_or(datos.len(), |s| s - 3);
        let mut u = &datos[desde..hasta];
        while let [resto @ .., 0] = u {
            u = resto;
        }
        if !u.is_empty() {
            salida.push(u);
        }
    }
    salida
}

/// El cuerpo de una unidad sin los bytes de escape (00 00 03), hasta `tope`
/// bytes: de una rebanada solo hace falta su cabecera.
pub fn sin_escapes(datos: &[u8], tope: usize) -> Vec<u8> {
    let mut salida = Vec::with_capacity(datos.len().min(tope));
    let mut ceros = 0;
    for &b in datos {
        if salida.len() >= tope {
            break;
        }
        if ceros >= 2 && b == 3 {
            ceros = 0;
            continue;
        }
        ceros = if b == 0 { ceros + 1 } else { 0 };
        salida.push(b);
    }
    salida
}
