//! Autenticación de los datagramas de la depuración por red (I-030):
//! SHA-256 (FIPS 180-4), HMAC-SHA-256 (RFC 2104), comparación en tiempo
//! constante y ventana contra repeticiones.
//!
//! Escrito en el proyecto, sin bibliotecas de fuera. Lo comparten el programa
//! `depuracion-red` (`no_std`) y la herramienta `puente-depuracion` (con
//! `std`), que lo incluye tal cual junto con `protocolo.rs`: este archivo solo
//! usa `core`.

/// Bytes de un resumen SHA-256 (y de una etiqueta HMAC-SHA-256).
pub const RESUMEN: usize = 32;
/// Bytes de un bloque de SHA-256.
const BLOQUE: usize = 64;

/// Constantes de las rondas (FIPS 180-4, 4.2.2).
const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98,
    0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786,
    0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8,
    0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
    0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819,
    0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a,
    0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
    0xc67178f2,
];

/// Valor inicial (FIPS 180-4, 5.3.3).
const INICIAL: [u32; 8] = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];

/// SHA-256 incremental.
#[derive(Clone)]
pub struct Sha256 {
    estado: [u32; 8],
    bloque: [u8; BLOQUE],
    ocupado: usize,
    /// Bytes procesados en total.
    largo: u64,
}

impl Default for Sha256 {
    fn default() -> Self {
        Sha256::nuevo()
    }
}

impl Sha256 {
    pub const fn nuevo() -> Sha256 {
        Sha256 { estado: INICIAL, bloque: [0; BLOQUE], ocupado: 0, largo: 0 }
    }

    /// Agrega bytes.
    pub fn agregar(&mut self, mut datos: &[u8]) {
        self.largo = self.largo.wrapping_add(datos.len() as u64);
        while !datos.is_empty() {
            let cuantos = (BLOQUE - self.ocupado).min(datos.len());
            self.bloque[self.ocupado..self.ocupado + cuantos].copy_from_slice(&datos[..cuantos]);
            self.ocupado += cuantos;
            datos = &datos[cuantos..];
            if self.ocupado == BLOQUE {
                let bloque = self.bloque;
                comprimir(&mut self.estado, &bloque);
                self.ocupado = 0;
            }
        }
    }

    /// Termina y devuelve el resumen.
    pub fn terminar(mut self) -> [u8; RESUMEN] {
        let bits = self.largo.wrapping_mul(8);
        // Relleno: 0x80, ceros hasta 56 mod 64 y el largo en bits (big endian).
        let mut relleno = [0u8; BLOQUE + 8];
        relleno[0] = 0x80;
        let ceros = if self.ocupado < 56 { 56 - self.ocupado } else { 120 - self.ocupado };
        relleno[ceros..ceros + 8].copy_from_slice(&bits.to_be_bytes());
        let largo = self.largo;
        self.agregar(&relleno[..ceros + 8]);
        self.largo = largo;
        debug_assert_eq!(self.ocupado, 0);
        let mut resumen = [0u8; RESUMEN];
        for (i, palabra) in self.estado.iter().enumerate() {
            resumen[4 * i..4 * i + 4].copy_from_slice(&palabra.to_be_bytes());
        }
        resumen
    }

    /// Resumen de `datos` de una vez.
    pub fn de(datos: &[u8]) -> [u8; RESUMEN] {
        let mut h = Sha256::nuevo();
        h.agregar(datos);
        h.terminar()
    }
}

/// Procesa un bloque (FIPS 180-4, 6.2.2).
fn comprimir(estado: &mut [u32; 8], bloque: &[u8; BLOQUE]) {
    let mut w = [0u32; 64];
    for (i, palabra) in w.iter_mut().take(16).enumerate() {
        *palabra = u32::from_be_bytes([bloque[4 * i], bloque[4 * i + 1], bloque[4 * i + 2], bloque[4 * i + 3]]);
    }
    for i in 16..64 {
        let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
        let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
        w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
    }
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *estado;
    for i in 0..64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let ch = (e & f) ^ (!e & g);
        let t1 = h.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
        let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
        let maj = (a & b) ^ (a & c) ^ (b & c);
        let t2 = s0.wrapping_add(maj);
        h = g;
        g = f;
        f = e;
        e = d.wrapping_add(t1);
        d = c;
        c = b;
        b = a;
        a = t1.wrapping_add(t2);
    }
    for (x, y) in estado.iter_mut().zip([a, b, c, d, e, f, g, h]) {
        *x = x.wrapping_add(y);
    }
}

/// HMAC-SHA-256 incremental (RFC 2104): H((K ⊕ opad) ‖ H((K ⊕ ipad) ‖ m)).
#[derive(Clone)]
pub struct Hmac {
    interior: Sha256,
    /// Clave ⊕ opad.
    exterior: [u8; BLOQUE],
}

impl Hmac {
    /// Una clave más larga que un bloque se resume primero.
    pub fn nuevo(clave: &[u8]) -> Hmac {
        let mut k = [0u8; BLOQUE];
        if clave.len() > BLOQUE {
            k[..RESUMEN].copy_from_slice(&Sha256::de(clave));
        } else {
            k[..clave.len()].copy_from_slice(clave);
        }
        let mut interior = [0u8; BLOQUE];
        let mut exterior = [0u8; BLOQUE];
        for i in 0..BLOQUE {
            interior[i] = k[i] ^ 0x36;
            exterior[i] = k[i] ^ 0x5c;
        }
        let mut h = Sha256::nuevo();
        h.agregar(&interior);
        Hmac { interior: h, exterior }
    }

    pub fn agregar(&mut self, datos: &[u8]) {
        self.interior.agregar(datos);
    }

    pub fn terminar(self) -> [u8; RESUMEN] {
        let interior = self.interior.terminar();
        let mut h = Sha256::nuevo();
        h.agregar(&self.exterior);
        h.agregar(&interior);
        h.terminar()
    }

    /// Etiqueta de `datos` con `clave` de una vez.
    pub fn de(clave: &[u8], datos: &[u8]) -> [u8; RESUMEN] {
        let mut m = Hmac::nuevo(clave);
        m.agregar(datos);
        m.terminar()
    }
}

/// Compara sin que el tiempo dependa de dónde difieren (una etiqueta
/// comparada byte a byte con salida temprana se puede adivinar midiendo).
pub fn iguales(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diferencia = 0u8;
    for (x, y) in a.iter().zip(b) {
        diferencia |= x ^ y;
    }
    // Lectura volátil: el compilador no puede volver a cortar en el primer byte distinto.
    // SEGURIDAD: `diferencia` es una variable local viva.
    unsafe { core::ptr::read_volatile(&diferencia) == 0 }
}

/// Ventana contra repeticiones (como la de IPsec): acepta cada contador una
/// sola vez, aunque lleguen en desorden, mientras no quede más de
/// `ANCHO_VENTANA` atrás del mayor visto. El contador 0 no vale nunca.
/// Solo se le muestran contadores de datagramas cuya etiqueta ya se verificó.
#[derive(Clone, Copy, Debug, Default)]
pub struct VentanaRepeticion {
    /// Mayor contador aceptado (0: ninguno).
    mayor: u64,
    /// Bit `i`: se aceptó `mayor - i`.
    vistos: u64,
}

/// Contadores que se aceptan por detrás del mayor.
pub const ANCHO_VENTANA: u64 = 64;

impl VentanaRepeticion {
    pub const fn nueva() -> VentanaRepeticion {
        VentanaRepeticion { mayor: 0, vistos: 0 }
    }

    /// Si `contador` no se vio y no es demasiado viejo, lo marca visto y
    /// devuelve `true`.
    pub fn aceptar(&mut self, contador: u64) -> bool {
        if contador == 0 {
            return false;
        }
        if contador > self.mayor {
            let corrimiento = contador - self.mayor;
            self.vistos = if corrimiento >= ANCHO_VENTANA { 0 } else { self.vistos << corrimiento };
            self.vistos |= 1;
            self.mayor = contador;
            return true;
        }
        let atras = self.mayor - contador;
        if atras >= ANCHO_VENTANA {
            return false;
        }
        let bit = 1u64 << atras;
        if self.vistos & bit != 0 {
            return false;
        }
        self.vistos |= bit;
        true
    }
}
