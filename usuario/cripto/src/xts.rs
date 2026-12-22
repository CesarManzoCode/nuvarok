//! AES-XTS (IEEE 1619): el modo de cifrar discos. Cada unidad de datos (un
//! sector) se cifra por separado; el número de la unidad, cifrado con la
//! segunda mitad de la clave, da el «ajuste» que se suma a cada bloque antes y
//! después de cifrarlo y que se multiplica por α de un bloque al siguiente.

use crate::ErrorCripto;
use crate::aes::{Aes, BLOQUE, Motor};

/// Bloques cuyos ajustes se preparan juntos (512 bytes).
const TANDA: usize = 32;

/// Una clave XTS: la de los datos y la del ajuste.
#[derive(Clone)]
pub struct Xts {
    datos: Aes,
    ajuste: Aes,
}

fn por_alfa(t: u128) -> u128 {
    (t << 1) ^ (0x87 & 0u128.wrapping_sub(t >> 127))
}

fn sumar(bloque: &mut [u8], t: u128) {
    for (a, b) in bloque.iter_mut().zip(t.to_le_bytes()) {
        *a ^= b;
    }
}

impl Xts {
    /// Con 32, 48 o 64 bytes: dos claves AES de la mitad.
    pub fn nuevo(clave: &[u8]) -> Result<Xts, ErrorCripto> {
        Xts::con_motor(clave, Motor::mejor())
    }

    pub fn con_motor(clave: &[u8], motor: Motor) -> Result<Xts, ErrorCripto> {
        if !matches!(clave.len(), 32 | 48 | 64) {
            return Err(ErrorCripto::LargoDeClave(clave.len()));
        }
        let (a, b) = clave.split_at(clave.len() / 2);
        Ok(Xts { datos: Aes::con_motor(a, motor)?, ajuste: Aes::con_motor(b, motor)? })
    }

    pub fn motor(&self) -> Motor {
        self.datos.motor()
    }

    /// Cifra en su sitio la unidad de datos número `sector` (16 bytes o más).
    pub fn cifrar(&self, sector: u64, datos: &mut [u8]) {
        self.unidad(sector, datos, true);
    }

    pub fn descifrar(&self, sector: u64, datos: &mut [u8]) {
        self.unidad(sector, datos, false);
    }

    fn bloques(&self, datos: &mut [u8], mut t: u128, cifrar: bool) -> u128 {
        for tanda in datos.chunks_mut(TANDA * BLOQUE) {
            let mut ajustes = [0u128; TANDA];
            for (bloque, a) in tanda.as_chunks_mut::<BLOQUE>().0.iter_mut().zip(ajustes.iter_mut()) {
                *a = t;
                *bloque = (u128::from_le_bytes(*bloque) ^ t).to_le_bytes();
                t = por_alfa(t);
            }
            if cifrar {
                self.datos.cifrar_bloques(tanda);
            } else {
                self.datos.descifrar_bloques(tanda);
            }
            for (bloque, a) in tanda.as_chunks_mut::<BLOQUE>().0.iter_mut().zip(ajustes) {
                *bloque = (u128::from_le_bytes(*bloque) ^ a).to_le_bytes();
            }
        }
        t
    }

    fn uno(&self, bloque: &mut [u8; BLOQUE], t: u128, cifrar: bool) {
        sumar(bloque, t);
        if cifrar {
            self.datos.cifrar_bloque(bloque);
        } else {
            self.datos.descifrar_bloque(bloque);
        }
        sumar(bloque, t);
    }

    fn unidad(&self, sector: u64, datos: &mut [u8], cifrar: bool) {
        assert!(datos.len() >= BLOQUE, "XTS: una unidad de datos tiene al menos 16 bytes");
        let mut t = u128::from(sector).to_le_bytes();
        self.ajuste.cifrar_bloque(&mut t);
        let t = u128::from_le_bytes(t);
        let cola = datos.len() % BLOQUE;
        if cola == 0 {
            self.bloques(datos, t, cifrar);
            return;
        }
        // Robo de texto cifrado (IEEE 1619, 5.3.2): el último bloque entero y
        // el pedazo que sobra se procesan juntos.
        let enteros = datos.len() - cola - BLOQUE;
        let (inicio, final_) = datos.split_at_mut(enteros);
        let t = self.bloques(inicio, t, cifrar);
        let (primero, ultimo) = if cifrar { (t, por_alfa(t)) } else { (por_alfa(t), t) };
        let mut a = [0u8; BLOQUE];
        a.copy_from_slice(&final_[..BLOQUE]);
        self.uno(&mut a, primero, cifrar);
        let mut b = a;
        b[..cola].copy_from_slice(&final_[BLOQUE..]);
        final_[BLOQUE..].copy_from_slice(&a[..cola]);
        self.uno(&mut b, ultimo, cifrar);
        final_[..BLOQUE].copy_from_slice(&b);
    }
}
