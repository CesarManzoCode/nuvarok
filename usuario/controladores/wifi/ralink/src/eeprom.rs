//! La configuración de fábrica: 256 palabras de 16 bits, en eFuse o en una
//! EEPROM aparte (93Cx6 por las patas del chip en PCI, por el aparato en USB).

use controlador::{Fallo, espera};
use mediatek_wifi::registros::{campo, en, hubo};

use crate::medio::Medio;
use crate::regs as r;

pub const PALABRAS: usize = 256;

// Índices de palabra.
const CHIP_ID: usize = 0x00;
const MAC: usize = 0x02;
const NIC_CONF0: usize = 0x1a;
const NIC_CONF1: usize = 0x1b;
const FRECUENCIA: usize = 0x1d;
const LED_AG: usize = 0x1e;
const LED_ACT: usize = 0x1f;
const LED_POLARIDAD: usize = 0x20;
const LNA: usize = 0x22;
const RSSI_BG: usize = 0x23;
const RSSI_BG2: usize = 0x24;
const RSSI_A: usize = 0x25;
const RSSI_A2: usize = 0x26;
const EIRP: usize = 0x27;
pub const DELTA_POTENCIA: usize = 0x28;
const POTENCIA_BG1: usize = 0x29;
const POTENCIA_BG2: usize = 0x30;
const TSSI_BG1: usize = 0x37;
const POTENCIA_A1: usize = 0x3c;
const POTENCIA_A2: usize = 0x53;
const TSSI_A1: usize = 0x6a;
pub const POTENCIA_POR_TASA: usize = 0x6f;
pub const BBP_DE_FABRICA: usize = 0x78;

// Bytes de las calibraciones IQ del 5592, desde el comienzo.
pub const IQ_GANANCIA_TX0_2G: usize = 0x130;

/// Canales de 5 GHz en el orden en que la EEPROM da su potencia.
pub const CANALES_5G: [u16; 35] = [
    36, 38, 40, 44, 46, 48, 52, 54, 56, 60, 62, 64, 100, 102, 104, 108, 110, 112, 116, 118, 120, 124, 126, 128, 132, 134, 136, 140, 149, 151, 153, 157, 159, 161, 165,
];

pub struct Eeprom {
    p: [u16; PALABRAS],
}

/// Lee la memoria de un 93Cx6 moviendo sus patas por `E2PROM_CSR`.
struct Patas<'a> {
    m: &'a mut dyn Medio,
}

impl Patas<'_> {
    fn poner(&mut self, v: u32) {
        self.m.escribir(r::E2PROM_CSR, v);
        espera::pausa_us(1);
    }

    /// Un pulso de reloj; devuelve lo que la memoria puso en DO.
    fn pulso(&mut self, v: u32) -> u32 {
        self.poner(v | r::E2PROM_CLOCK);
        let visto = self.m.leer(r::E2PROM_CSR) & r::E2PROM_DO;
        self.poner(v);
        visto
    }

    fn palabra(&mut self, ancho: u32, n: u32) -> u16 {
        self.poner(r::E2PROM_CS);
        self.pulso(r::E2PROM_CS);
        // Orden de lectura (110) y dirección.
        let orden = 0x06 << ancho | n;
        for i in (0..3 + ancho).rev() {
            let di = if orden >> i & 1 != 0 { r::E2PROM_DI } else { 0 };
            self.poner(r::E2PROM_CS | di);
            self.pulso(r::E2PROM_CS | di);
        }
        self.poner(r::E2PROM_CS);
        let mut v = 0u16;
        for _ in 0..16 {
            v = v << 1 | u16::from(self.pulso(r::E2PROM_CS) != 0);
        }
        self.poner(0);
        self.pulso(0);
        v
    }
}

impl Eeprom {
    /// Lee la memoria de fábrica por donde la tenga el chip.
    pub fn leer(m: &mut dyn Medio, es_3290: bool) -> Result<Eeprom, Fallo> {
        let mut p = [0xffffu16; PALABRAS];
        let control = if es_3290 { r::EFUSE_CTRL_3290 } else { r::EFUSE_CTRL };
        if m.leer(control) & r::EFUSE_CTRL_PRESENT != 0 {
            for i in (0..PALABRAS).step_by(8) {
                let v = m.leer(control);
                let v = v & !(r::EFUSE_CTRL_ADDRESS | r::EFUSE_CTRL_MODE) | en(i as u32, r::EFUSE_CTRL_ADDRESS) | r::EFUSE_CTRL_KICK;
                m.escribir(control, v);
                if !hubo(m, 10_000, control, r::EFUSE_CTRL_KICK, 0) {
                    return Err(Fallo::plazo("la lectura de la eFuse"));
                }
                // Cuatro registros, del final al principio (DATA3 primero).
                for k in 0..4 {
                    let dir = if es_3290 { r::EFUSE_DATA_3290 + 4 * k as u32 } else { r::EFUSE_DATA0 + 12 - 4 * k as u32 };
                    let v = m.leer(dir);
                    p[i + 2 * k] = v as u16;
                    p[i + 2 * k + 1] = (v >> 16) as u16;
                }
            }
        } else if m.es_usb() {
            let mut b = [0u8; PALABRAS * 2];
            m.leer_eeprom_usb(&mut b)?;
            for (v, c) in p.iter_mut().zip(b.chunks_exact(2)) {
                *v = u16::from_le_bytes([c[0], c[1]]);
            }
        } else {
            // El tipo de memoria dice cuántos bits de dirección tiene.
            let ancho = if campo(m.leer(r::E2PROM_CSR), r::E2PROM_TYPE) == 0 { 6 } else { 8 };
            let mut patas = Patas { m };
            for (n, v) in p.iter_mut().enumerate().take(1 << ancho) {
                *v = patas.palabra(ancho, n as u32);
            }
        }
        if p.iter().all(|&v| v == 0 || v == 0xffff) {
            return Err(Fallo::protocolo("la memoria de fábrica del adaptador está vacía"));
        }
        Ok(Eeprom { p })
    }

    pub fn palabra(&self, i: usize) -> u16 {
        self.p.get(i).copied().unwrap_or(0xffff)
    }

    /// El byte `n` a partir de la palabra `i`.
    pub fn byte(&self, i: usize, n: usize) -> u8 {
        let v = self.palabra(i + n / 2);
        if n % 2 == 0 { v as u8 } else { (v >> 8) as u8 }
    }

    /// El byte `n` contado desde el comienzo.
    pub fn en_byte(&self, n: usize) -> u8 {
        self.byte(0, n)
    }

    pub fn identificador(&self) -> u16 {
        self.palabra(CHIP_ID)
    }

    pub fn mac(&self) -> [u8; 6] {
        core::array::from_fn(|i| self.byte(MAC, i))
    }

    /// (cadenas de recepción, de envío, tipo de radio).
    pub fn antenas(&self) -> (u8, u8, u16) {
        match self.palabra(NIC_CONF0) {
            0xffff => (2, 1, 1),
            v => (((v & 0xf) as u8).clamp(1, 3), ((v >> 4 & 0xf) as u8).clamp(1, 3), v >> 8 & 0xf),
        }
    }

    pub fn conf1(&self) -> u16 {
        match self.palabra(NIC_CONF1) {
            0xffff => 0,
            v => v,
        }
    }

    pub fn lna_externo_2g(&self) -> bool {
        self.conf1() & 1 << 2 != 0
    }

    pub fn lna_externo_5g(&self) -> bool {
        self.conf1() & 1 << 3 != 0
    }

    pub fn alc_externo(&self) -> bool {
        self.conf1() & 1 << 1 != 0
    }

    pub fn convive_con_bluetooth(&self) -> bool {
        self.conf1() & 1 << 14 != 0
    }

    pub fn dac_de_prueba(&self) -> bool {
        self.conf1() & 1 << 15 != 0
    }

    pub fn diversidad(&self) -> u16 {
        self.conf1() >> 11 & 3
    }

    /// El ajuste de frecuencia del cristal.
    pub fn frecuencia(&self) -> u8 {
        match self.byte(FRECUENCIA, 0) {
            0xff => 0,
            v => v,
        }
    }

    /// Las tres palabras de los LED para el MCU.
    pub fn leds(&self) -> (u16, u16, u16) {
        if self.byte(FRECUENCIA, 1) == 0xff {
            (0x5555, 0x2221, 0xa9f8)
        } else {
            (self.palabra(LED_AG), self.palabra(LED_ACT), self.palabra(LED_POLARIDAD))
        }
    }

    /// La ganancia del LNA para el canal `numero`.
    pub fn lna(&self, numero: u16) -> u8 {
        let a0 = self.byte(LNA, 1);
        let o_a0 = |v: u8| if v == 0 || v == 0xff { a0 } else { v };
        match numero {
            0..=14 => self.byte(LNA, 0),
            15..=64 => a0,
            65..=128 => o_a0(self.byte(RSSI_BG2, 1)),
            _ => o_a0(self.byte(RSSI_A2, 1)),
        }
    }

    /// La corrección del medidor de señal de cada cadena.
    pub fn correccion_rssi(&self, es_5g: bool) -> [i8; 3] {
        let (a, b) = if es_5g { (RSSI_A, RSSI_A2) } else { (RSSI_BG, RSSI_BG2) };
        [self.byte(a, 0), self.byte(a, 1), self.byte(b, 0)].map(|v| {
            let v = v as i8;
            if v.unsigned_abs() > 10 { 0 } else { v }
        })
    }

    /// La ganancia del mezclador de envío.
    pub fn mezclador(&self, es_5g: bool) -> u8 {
        let v = self.palabra(if es_5g { RSSI_A2 } else { RSSI_BG2 });
        if v & 0xff == 0xff { 0 } else { (v & 7) as u8 }
    }

    /// Las potencias de fábrica de las dos cadenas para el canal.
    pub fn potencia(&self, numero: u16) -> (i8, i8) {
        let (b1, b2, i) = if numero <= 14 {
            (POTENCIA_BG1, POTENCIA_BG2, usize::from(numero.saturating_sub(1)))
        } else {
            (POTENCIA_A1, POTENCIA_A2, CANALES_5G.iter().position(|&c| c == numero).unwrap_or(0))
        };
        let (min, max) = if numero <= 14 { (0, 31) } else { (-7, 15) };
        ((self.byte(b1, i) as i8).clamp(min, max), (self.byte(b2, i) as i8).clamp(min, max))
    }

    /// El máximo radiado de fábrica, si la EEPROM declara uno.
    pub fn eirp(&self, es_5g: bool) -> Option<u8> {
        let v = self.byte(EIRP, usize::from(es_5g));
        (self.byte(EIRP, 0) < 0x50).then_some(v)
    }

    /// Las fronteras del medidor de temperatura (-4..+4) y su paso.
    pub fn fronteras_tssi(&self, es_5g: bool) -> ([u8; 9], u8) {
        let base = if es_5g { TSSI_A1 } else { TSSI_BG1 };
        (core::array::from_fn(|i| self.byte(base, i)), self.byte(base, 9))
    }
}

/// Espera a que el MCU termine con el buzón (su byte de dueño en cero).
pub fn buzon_libre(m: &mut dyn Medio) -> bool {
    hubo(m, 100_000, r::H2M_MAILBOX_CSR, 0xff00_0000, 0)
}
