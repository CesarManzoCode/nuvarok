//! AES-128, 192 y 256 (FIPS-197).
//!
//! Hay dos caminos con el mismo resultado. Con AES-NI (o VAES) las rondas las
//! hace el procesador (`aes_x86`). Sin ellas, por software **en tiempo
//! constante**: nada de tablas indexadas por datos secretos, que delatan la
//! clave por la caché. El estado de 4 bloques (64 bytes) se guarda en 8
//! planos de 64 bits (el plano `b` tiene el bit `b` de cada byte) y la caja S
//! se calcula como lo que es: el inverso en GF(2^8) (elevar a 254) seguido de
//! la transformación afín, con puras operaciones de bits sobre los planos.
//! La expansión de la clave usa esa misma caja en los dos caminos.

use crate::{ErrorCripto, aes_x86};

/// Bytes de un bloque.
pub const BLOQUE: usize = 16;
/// Bytes que ocupan las claves de ronda de AES-256 (15 de 16).
const EXPANDIDA: usize = 240;

/// Quién hace las rondas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motor {
    Software,
    AesNi,
    /// AES-NI sobre registros de 256 bits (dos bloques por instrucción).
    Vaes,
}

impl Motor {
    pub fn disponible(self) -> bool {
        match self {
            Motor::Software => true,
            Motor::AesNi => aes_x86::hay_aesni(),
            Motor::Vaes => aes_x86::hay_vaes(),
        }
    }

    /// El más rápido de los que tiene este procesador.
    pub fn mejor() -> Motor {
        [Motor::Vaes, Motor::AesNi].into_iter().find(|m| m.disponible()).unwrap_or(Motor::Software)
    }
}

type Planos = [u64; 8];

/// Trasposición de una matriz de 8×8 bits (su propia inversa): el byte `b` del
/// resultado reúne el bit `b` de los 8 bytes de `x`.
fn trasponer(mut x: u64) -> u64 {
    let t = (x ^ (x >> 7)) & 0x00aa_00aa_00aa_00aa;
    x ^= t ^ (t << 7);
    let t = (x ^ (x >> 14)) & 0x0000_cccc_0000_cccc;
    x ^= t ^ (t << 14);
    let t = (x ^ (x >> 28)) & 0x0000_0000_f0f0_f0f0;
    x ^ t ^ (t << 28)
}

fn a_planos(bytes: &[u8; 64]) -> Planos {
    let mut p = [0u64; 8];
    for (j, grupo) in bytes.as_chunks::<8>().0.iter().enumerate() {
        let t = trasponer(u64::from_le_bytes(*grupo));
        for (b, plano) in p.iter_mut().enumerate() {
            *plano |= ((t >> (8 * b)) & 0xff) << (8 * j);
        }
    }
    p
}

fn de_planos(p: &Planos, bytes: &mut [u8; 64]) {
    for (j, grupo) in bytes.as_chunks_mut::<8>().0.iter_mut().enumerate() {
        let mut t = 0u64;
        for (b, plano) in p.iter().enumerate() {
            t |= ((plano >> (8 * j)) & 0xff) << (8 * b);
        }
        *grupo = trasponer(t).to_le_bytes();
    }
}

/// Reduce un polinomio de grado hasta 14 con x^8 = x^4 + x^3 + x + 1.
fn reducir(mut c: [u64; 15]) -> Planos {
    for k in (8..15).rev() {
        let v = c[k];
        c[k - 4] ^= v;
        c[k - 5] ^= v;
        c[k - 7] ^= v;
        c[k - 8] ^= v;
    }
    let mut r = [0u64; 8];
    r.copy_from_slice(&c[..8]);
    r
}

fn multiplicar(a: &Planos, b: &Planos) -> Planos {
    let mut c = [0u64; 15];
    for i in 0..8 {
        for j in 0..8 {
            c[i + j] ^= a[i] & b[j];
        }
    }
    reducir(c)
}

fn cuadrado(a: &Planos) -> Planos {
    let mut c = [0u64; 15];
    for i in 0..8 {
        c[2 * i] = a[i];
    }
    reducir(c)
}

/// El inverso de cada byte en GF(2^8), con 0 para el 0: `x^254`.
fn inverso(x: &Planos) -> Planos {
    let x2 = cuadrado(x);
    let x3 = multiplicar(&x2, x);
    let x12 = cuadrado(&cuadrado(&x3));
    let x15 = multiplicar(&x12, &x3);
    let x240 = cuadrado(&cuadrado(&cuadrado(&cuadrado(&x15))));
    let x252 = multiplicar(&x240, &x12);
    multiplicar(&x252, &x2)
}

fn caja_s(x: &Planos) -> Planos {
    let b = inverso(x);
    let mut s = [0u64; 8];
    for i in 0..8 {
        s[i] = b[i] ^ b[(i + 4) % 8] ^ b[(i + 5) % 8] ^ b[(i + 6) % 8] ^ b[(i + 7) % 8];
        if (0x63 >> i) & 1 == 1 {
            s[i] = !s[i];
        }
    }
    s
}

fn caja_s_inversa(x: &Planos) -> Planos {
    let mut b = [0u64; 8];
    for i in 0..8 {
        b[i] = x[(i + 2) % 8] ^ x[(i + 5) % 8] ^ x[(i + 7) % 8];
        if (0x05 >> i) & 1 == 1 {
            b[i] = !b[i];
        }
    }
    inverso(&b)
}

/// ShiftRows: la fila `r` (bits `r`, `r+4`, `r+8`, `r+12` de cada bloque de 16)
/// gira `4·r` posiciones dentro de su bloque; con `inverso`, al revés.
fn girar_filas(p: &mut Planos, inverso: bool) {
    for plano in p.iter_mut() {
        let v = *plano;
        let mut r = v & 0x1111_1111_1111_1111;
        for fila in 1..4 {
            let n = if inverso { 16 - 4 * fila } else { 4 * fila };
            let m = v & (0x1111_1111_1111_1111u64 << fila);
            let bajo = u64::from(0xffffu16 >> n) * 0x0001_0001_0001_0001;
            r |= ((m >> n) & bajo) | ((m << (16 - n)) & !bajo);
        }
        *plano = r;
    }
}

/// Cada byte toma el que está `n` filas más abajo en su columna (un nibble de
/// bits).
fn filas(v: u64, n: u32) -> u64 {
    let bajo = u64::from(0xfu16 >> n) * 0x1111_1111_1111_1111;
    ((v >> n) & bajo) | ((v << (4 - n)) & !bajo)
}

/// Multiplica cada byte por x en GF(2^8).
fn por_x(p: &Planos) -> Planos {
    [p[7], p[0] ^ p[7], p[1], p[2] ^ p[7], p[3] ^ p[7], p[4], p[5], p[6]]
}

/// MixColumns: `s'_r = 2(a_r + a_{r+1}) + a_{r+1} + a_{r+2} + a_{r+3}`.
fn mezclar_columnas(p: &mut Planos) {
    let mut suma = [0u64; 8];
    for i in 0..8 {
        suma[i] = p[i] ^ filas(p[i], 1);
    }
    let doble = por_x(&suma);
    for i in 0..8 {
        p[i] = doble[i] ^ filas(p[i], 1) ^ filas(p[i], 2) ^ filas(p[i], 3);
    }
}

/// InvMixColumns: sumar `4(a_r + a_{r+2})` a cada byte y después MixColumns.
fn mezclar_columnas_inversa(p: &mut Planos) {
    let mut suma = [0u64; 8];
    for i in 0..8 {
        suma[i] = p[i] ^ filas(p[i], 2);
    }
    let cuadruple = por_x(&por_x(&suma));
    for i in 0..8 {
        p[i] ^= cuadruple[i];
    }
    mezclar_columnas(p);
}

fn sumar(p: &mut Planos, k: &Planos) {
    for i in 0..8 {
        p[i] ^= k[i];
    }
}

fn sustituir_palabra(w: [u8; 4]) -> [u8; 4] {
    let mut b = [0u8; 64];
    b[..4].copy_from_slice(&w);
    let s = caja_s(&a_planos(&b));
    de_planos(&s, &mut b);
    [b[0], b[1], b[2], b[3]]
}

/// La clave de ronda repetida en los cuatro bloques, en planos.
fn clave_en_planos(k: &[u8]) -> Planos {
    let mut b = [0u8; 64];
    for bloque in b.as_chunks_mut::<16>().0 {
        bloque.copy_from_slice(k);
    }
    a_planos(&b)
}

/// Una clave AES ya expandida. Se borra de la memoria al soltarla.
#[derive(Clone)]
pub struct Aes {
    motor: Motor,
    rondas: usize,
    /// Claves de ronda para cifrar.
    directa: [u8; EXPANDIDA],
    /// Claves de ronda de la «cifra inversa equivalente», que piden AES-NI.
    inversa: [u8; EXPANDIDA],
    /// Las de cifrar en planos, solo con el motor de software.
    planos: [Planos; 15],
}

impl Aes {
    /// Con una clave de 16, 24 o 32 bytes y el mejor motor que haya.
    pub fn nuevo(clave: &[u8]) -> Result<Aes, ErrorCripto> {
        Aes::con_motor(clave, Motor::mejor())
    }

    pub fn con_motor(clave: &[u8], motor: Motor) -> Result<Aes, ErrorCripto> {
        if !matches!(clave.len(), 16 | 24 | 32) {
            return Err(ErrorCripto::LargoDeClave(clave.len()));
        }
        if !motor.disponible() {
            return Err(ErrorCripto::SinMotor(motor));
        }
        let nk = clave.len() / 4;
        let rondas = nk + 6;
        let mut a = Aes { motor, rondas, directa: [0; EXPANDIDA], inversa: [0; EXPANDIDA], planos: [[0; 8]; 15] };
        a.directa[..clave.len()].copy_from_slice(clave);
        let mut rcon = 1u8;
        for i in nk..4 * (rondas + 1) {
            let mut t = [0u8; 4];
            t.copy_from_slice(&a.directa[4 * (i - 1)..4 * i]);
            if i % nk == 0 {
                t = sustituir_palabra([t[1], t[2], t[3], t[0]]);
                t[0] ^= rcon;
                rcon = (rcon << 1) ^ (0x1b * (rcon >> 7));
            } else if nk == 8 && i % nk == 4 {
                t = sustituir_palabra(t);
            }
            for j in 0..4 {
                a.directa[4 * i + j] = a.directa[4 * (i - nk) + j] ^ t[j];
            }
        }
        for r in 0..=rondas {
            let origen = 16 * (rondas - r);
            let mut k = [0u8; 64];
            k[..16].copy_from_slice(&a.directa[origen..origen + 16]);
            if r != 0 && r != rondas {
                let mut p = a_planos(&k);
                mezclar_columnas_inversa(&mut p);
                de_planos(&p, &mut k);
            }
            a.inversa[16 * r..16 * r + 16].copy_from_slice(&k[..16]);
            a.planos[r] = clave_en_planos(&a.directa[16 * r..16 * r + 16]);
        }
        Ok(a)
    }

    pub fn motor(&self) -> Motor {
        self.motor
    }

    fn cuatro(&self, b: &mut [u8; 64], cifrar: bool) {
        let mut p = a_planos(b);
        let n = self.rondas;
        if cifrar {
            sumar(&mut p, &self.planos[0]);
            for r in 1..=n {
                p = caja_s(&p);
                girar_filas(&mut p, false);
                if r != n {
                    mezclar_columnas(&mut p);
                }
                sumar(&mut p, &self.planos[r]);
            }
        } else {
            sumar(&mut p, &self.planos[n]);
            for r in (0..n).rev() {
                girar_filas(&mut p, true);
                p = caja_s_inversa(&p);
                sumar(&mut p, &self.planos[r]);
                if r != 0 {
                    mezclar_columnas_inversa(&mut p);
                }
            }
        }
        de_planos(&p, b);
    }

    fn procesar(&self, datos: &mut [u8], cifrar: bool) {
        assert!(datos.len() % BLOQUE == 0, "AES: los datos no son un número entero de bloques");
        let claves = if cifrar { &self.directa } else { &self.inversa };
        match self.motor {
            Motor::Software => {
                for parte in datos.chunks_mut(64) {
                    let mut b = [0u8; 64];
                    b[..parte.len()].copy_from_slice(parte);
                    self.cuatro(&mut b, cifrar);
                    parte.copy_from_slice(&b[..parte.len()]);
                }
            }
            Motor::AesNi => aes_x86::aesni(claves, self.rondas, datos, cifrar),
            Motor::Vaes => aes_x86::vaes(claves, self.rondas, datos, cifrar),
        }
    }

    /// Cifra en su sitio bloques sueltos (ECB): la pieza con que se arman los
    /// modos. `datos` mide un múltiplo de 16.
    pub fn cifrar_bloques(&self, datos: &mut [u8]) {
        self.procesar(datos, true);
    }

    pub fn descifrar_bloques(&self, datos: &mut [u8]) {
        self.procesar(datos, false);
    }

    pub fn cifrar_bloque(&self, bloque: &mut [u8; BLOQUE]) {
        self.procesar(bloque, true);
    }

    pub fn descifrar_bloque(&self, bloque: &mut [u8; BLOQUE]) {
        self.procesar(bloque, false);
    }
}

impl Drop for Aes {
    fn drop(&mut self) {
        crate::borrar(&mut self.directa);
        crate::borrar(&mut self.inversa);
        crate::borrar_todo(self.planos.as_flattened_mut());
    }
}
