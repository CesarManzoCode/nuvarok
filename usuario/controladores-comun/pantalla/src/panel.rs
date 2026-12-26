//! El brillo de un panel eDP que se maneja por AUX (registros 0x700 a 0x72f de
//! su DPCD). El que se maneja por una pata de la gráfica es de cada módulo.

use controlador::Fallo;

use crate::canal_aux::{self, Aux};

const CAPACIDADES: u32 = 0x701;
const AJUSTE_DE_BRILLO: u8 = 1 << 0;
const ENCENDIDO_POR_AUX: u8 = 1 << 2;
/// Segundo byte de capacidades.
const BRILLO_POR_AUX: u8 = 1 << 1;
const BRILLO_DE_16_BITS: u8 = 1 << 2;
const CONTROL: u32 = 0x720;
const ENCENDER: u8 = 1 << 0;
const MODO: u32 = 0x721;
const MODO_MASCARA: u8 = 3;
const MODO_POR_AUX: u8 = 2;
const BRILLO: u32 = 0x722;
/// Bits con que el panel genera su brillo, y entre cuáles puede ir.
const BITS: u32 = 0x724;
const BITS_MASCARA: u8 = 0x1f;

/// Un panel con brillo por AUX.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Brillo {
    dos_bytes: bool,
    /// Lo que se escribe para el brillo entero.
    maximo: u16,
    enciende: bool,
}

impl Brillo {
    /// `None` si el panel no lo acepta por AUX. `configuracion` es el byte 0x00d
    /// de su DPCD, que dice si tiene estos registros.
    pub fn tomar(aux: &mut dyn Aux, configuracion: u8) -> Result<Option<Brillo>, Fallo> {
        if configuracion & 1 << 3 == 0 {
            return Ok(None);
        }
        let mut c = [0u8; 2];
        canal_aux::leer(aux, CAPACIDADES, &mut c)?;
        if c[0] & AJUSTE_DE_BRILLO == 0 || c[1] & BRILLO_POR_AUX == 0 {
            return Ok(None);
        }
        let dos_bytes = c[1] & BRILLO_DE_16_BITS != 0;
        let mut b = [0u8; 3];
        canal_aux::leer(aux, BITS, &mut b)?;
        let [bits, minimo, tope] = b.map(|x| x & BITS_MASCARA);
        // Uno que dice menos que su mínimo usa el mínimo.
        let bits = if minimo <= tope { bits.max(minimo) } else { bits };
        let maximo = match (dos_bytes, bits) {
            (false, 1..=7) | (true, 1..=15) => (1 << bits) - 1,
            (false, _) => 0xff,
            (true, _) => 0xffff,
        };
        Ok(Some(Brillo { dos_bytes, maximo, enciende: c[0] & ENCENDIDO_POR_AUX != 0 }))
    }

    /// De 0 a 65535.
    pub fn leer(&self, aux: &mut dyn Aux) -> Result<u16, Fallo> {
        let mut b = [0u8; 2];
        if self.dos_bytes {
            canal_aux::leer(aux, BRILLO, &mut b)?;
        } else {
            canal_aux::leer(aux, BRILLO, &mut b[1..])?;
        }
        let v = u32::from(u16::from_be_bytes(b).min(self.maximo));
        Ok((v * 65_535 / u32::from(self.maximo)) as u16)
    }

    pub fn fijar(&self, aux: &mut dyn Aux, brillo: u16) -> Result<(), Fallo> {
        let v = (u32::from(brillo) * u32::from(self.maximo)).div_ceil(65_535) as u16;
        let b = v.to_be_bytes();
        canal_aux::escribir(aux, BRILLO, if self.dos_bytes { &b } else { &b[1..] })
    }

    /// Pasa el brillo a este camino y enciende la luz, si el panel la enciende por AUX.
    pub fn encender(&self, aux: &mut dyn Aux, brillo: u16) -> Result<(), Fallo> {
        canal_aux::cambiar(aux, MODO, MODO_MASCARA, MODO_POR_AUX)?;
        self.fijar(aux, brillo)?;
        if self.enciende { canal_aux::cambiar(aux, CONTROL, ENCENDER, ENCENDER) } else { Ok(()) }
    }

    pub fn apagar(&self, aux: &mut dyn Aux) -> Result<(), Fallo> {
        if self.enciende { canal_aux::cambiar(aux, CONTROL, ENCENDER, 0) } else { Ok(()) }
    }
}
