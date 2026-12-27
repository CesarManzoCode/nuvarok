//! RC4. Roto: solo está para las redes WEP y WPA-TKIP y los datos de clave que
//! viajan cifrados con él en WPA y MSCHAPv2.

/// Un flujo RC4 a medio usar.
#[derive(Clone)]
pub struct Rc4 {
    s: [u8; 256],
    i: u8,
    j: u8,
}

impl Rc4 {
    /// Con una clave de 1 a 256 bytes; con una vacía no hay flujo que valga y
    /// se trata como un solo byte en cero.
    pub fn nuevo(clave: &[u8]) -> Rc4 {
        const NULA: &[u8] = &[0];
        let clave = if clave.is_empty() { NULA } else { clave };
        let mut s = [0u8; 256];
        for (i, b) in s.iter_mut().enumerate() {
            *b = i as u8;
        }
        let mut j = 0u8;
        for i in 0..256 {
            j = j.wrapping_add(s[i]).wrapping_add(clave[i % clave.len()]);
            s.swap(i, usize::from(j));
        }
        Rc4 { s, i: 0, j: 0 }
    }

    fn siguiente(&mut self) -> u8 {
        self.i = self.i.wrapping_add(1);
        let a = self.s[usize::from(self.i)];
        self.j = self.j.wrapping_add(a);
        let b = self.s[usize::from(self.j)];
        self.s[usize::from(self.i)] = b;
        self.s[usize::from(self.j)] = a;
        self.s[usize::from(a.wrapping_add(b))]
    }

    /// Tira los primeros `n` bytes del flujo.
    pub fn saltar(&mut self, n: usize) {
        for _ in 0..n {
            self.siguiente();
        }
    }

    /// Cifra o descifra en su sitio (es lo mismo).
    pub fn aplicar(&mut self, datos: &mut [u8]) {
        for b in datos {
            *b ^= self.siguiente();
        }
    }
}

impl Drop for Rc4 {
    fn drop(&mut self) {
        crate::borrar(&mut self.s);
    }
}
