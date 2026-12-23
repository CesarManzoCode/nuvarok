//! ChaCha20-Poly1305 (RFC 8439). Sin tablas ni saltos que dependan de la clave
//! o de los datos.

/// Bytes de la etiqueta.
pub const ETIQUETA: usize = 16;

fn cuarto(x: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    x[a] = x[a].wrapping_add(x[b]);
    x[d] = (x[d] ^ x[a]).rotate_left(16);
    x[c] = x[c].wrapping_add(x[d]);
    x[b] = (x[b] ^ x[c]).rotate_left(12);
    x[a] = x[a].wrapping_add(x[b]);
    x[d] = (x[d] ^ x[a]).rotate_left(8);
    x[c] = x[c].wrapping_add(x[d]);
    x[b] = (x[b] ^ x[c]).rotate_left(7);
}

fn palabra(b: &[u8]) -> u32 {
    let mut p = [0u8; 4];
    p.copy_from_slice(&b[..4]);
    u32::from_le_bytes(p)
}

fn bloque(clave: &[u8; 32], contador: u32, nonce: &[u8; 12]) -> [u8; 64] {
    let mut e = [0u32; 16];
    e[..4].copy_from_slice(&[0x61707865, 0x3320646e, 0x79622d32, 0x6b206574]);
    for i in 0..8 {
        e[4 + i] = palabra(&clave[4 * i..]);
    }
    e[12] = contador;
    for i in 0..3 {
        e[13 + i] = palabra(&nonce[4 * i..]);
    }
    let mut x = e;
    for _ in 0..10 {
        cuarto(&mut x, 0, 4, 8, 12);
        cuarto(&mut x, 1, 5, 9, 13);
        cuarto(&mut x, 2, 6, 10, 14);
        cuarto(&mut x, 3, 7, 11, 15);
        cuarto(&mut x, 0, 5, 10, 15);
        cuarto(&mut x, 1, 6, 11, 12);
        cuarto(&mut x, 2, 7, 8, 13);
        cuarto(&mut x, 3, 4, 9, 14);
    }
    let mut salida = [0u8; 64];
    for i in 0..16 {
        salida[4 * i..4 * i + 4].copy_from_slice(&x[i].wrapping_add(e[i]).to_le_bytes());
    }
    salida
}

fn cifrar_flujo(clave: &[u8; 32], nonce: &[u8; 12], datos: &mut [u8]) {
    let mut contador = 1u32;
    for parte in datos.chunks_mut(64) {
        let k = bloque(clave, contador, nonce);
        for (d, k) in parte.iter_mut().zip(k) {
            *d ^= k;
        }
        contador = contador.wrapping_add(1);
    }
}

/// Poly1305 en limbos de 26 bits.
struct Poly {
    r: [u64; 5],
    h: [u64; 5],
    s: u128,
}

const M26: u64 = 0x3ff_ffff;

impl Poly {
    fn nuevo(clave: &[u8; 64]) -> Poly {
        let mut k = [0u8; 16];
        k.copy_from_slice(&clave[..16]);
        let r = u128::from_le_bytes(k) & 0x0ffffffc_0ffffffc_0ffffffc_0fffffff;
        k.copy_from_slice(&clave[16..32]);
        let mut limbos = [0u64; 5];
        for (i, l) in limbos.iter_mut().enumerate() {
            *l = (r >> (26 * i)) as u64 & M26;
        }
        Poly { r: limbos, h: [0; 5], s: u128::from_le_bytes(k) }
    }

    /// Absorbe `datos` rellenando con ceros el último bloque, que es lo que
    /// pide el modo autenticado.
    fn agregar(&mut self, datos: &[u8]) {
        for parte in datos.chunks(16) {
            let mut b = [0u8; 16];
            b[..parte.len()].copy_from_slice(parte);
            let m = u128::from_le_bytes(b);
            for (i, h) in self.h.iter_mut().enumerate() {
                *h += (m >> (26 * i)) as u64 & M26;
            }
            self.h[4] += 1 << 24;
            self.multiplicar();
        }
    }

    fn multiplicar(&mut self) {
        let mut d = [0u64; 5];
        for (i, d) in d.iter_mut().enumerate() {
            for j in 0..5 {
                // Lo que pasa de 2^130 vuelve multiplicado por 5.
                let r = if j <= i { self.r[i - j] } else { 5 * self.r[i + 5 - j] };
                *d += self.h[j] * r;
            }
        }
        let mut c = 0;
        for (h, d) in self.h.iter_mut().zip(d) {
            let v = d + c;
            *h = v & M26;
            c = v >> 26;
        }
        self.h[0] += c * 5;
        self.h[1] += self.h[0] >> 26;
        self.h[0] &= M26;
    }

    fn terminar(mut self) -> [u8; 16] {
        let mut c = 0;
        for h in &mut self.h {
            *h += c;
            c = *h >> 26;
            *h &= M26;
        }
        self.h[0] += c * 5;
        self.h[1] += self.h[0] >> 26;
        self.h[0] &= M26;
        // g = h - p; si no queda negativo, es el resultado.
        let mut g = [0u64; 5];
        let mut c = 5;
        for (g, h) in g.iter_mut().zip(self.h) {
            let v = h + c;
            *g = v & M26;
            c = v >> 26;
        }
        let usar_g = 0u64.wrapping_sub(c & 1);
        let mut n = 0u128;
        for i in 0..5 {
            let l = (g[i] & usar_g) | (self.h[i] & !usar_g);
            n = n.wrapping_add((l as u128) << (26 * i));
        }
        n.wrapping_add(self.s).to_le_bytes()
    }
}

fn etiqueta(clave: &[u8; 32], nonce: &[u8; 12], aad: &[u8], cifrado: &[u8]) -> [u8; 16] {
    let mut p = Poly::nuevo(&bloque(clave, 0, nonce));
    p.agregar(aad);
    p.agregar(cifrado);
    let mut largos = [0u8; 16];
    largos[..8].copy_from_slice(&(aad.len() as u64).to_le_bytes());
    largos[8..].copy_from_slice(&(cifrado.len() as u64).to_le_bytes());
    p.agregar(&largos);
    p.terminar()
}

/// Cifra `datos` en su sitio y devuelve la etiqueta.
pub fn cifrar(clave: &[u8; 32], nonce: &[u8; 12], aad: &[u8], datos: &mut [u8]) -> [u8; ETIQUETA] {
    cifrar_flujo(clave, nonce, datos);
    etiqueta(clave, nonce, aad, datos)
}

/// Descifra en su sitio si la etiqueta es la que corresponde; si no, no toca
/// nada y devuelve `false`.
pub fn descifrar(clave: &[u8; 32], nonce: &[u8; 12], aad: &[u8], datos: &mut [u8], marca: &[u8]) -> bool {
    if !crate::igual_constante(&etiqueta(clave, nonce, aad, datos), marca) {
        return false;
    }
    cifrar_flujo(clave, nonce, datos);
    true
}
