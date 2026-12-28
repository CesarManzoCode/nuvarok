//! La configuración de fábrica: 256 palabras de 16 bits, en eFuse o en una
//! EEPROM aparte (93Cx6 por las patas del chip en PCI, por el aparato en USB).
//! Los chips de tres cadenas (RT3593) la ordenan de otra forma.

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
pub const DELTA_POTENCIA: usize = 0x28;
const TSSI_BG1: usize = 0x37;
const TSSI_A1: usize = 0x6a;
pub const BBP_DE_FABRICA: usize = 0x78;

/// Dónde está cada cosa: cambia entre los de una y dos cadenas y los de tres.
struct Mapa {
    frecuencia: usize,
    leds: usize,
    lna: usize,
    rssi_bg: usize,
    rssi_bg2: usize,
    rssi_a: usize,
    rssi_a2: usize,
    eirp: usize,
    potencia_bg: [usize; 2],
    potencia_a: [usize; 2],
    potencia_por_tasa: usize,
}

const MAPA: Mapa = Mapa {
    frecuencia: 0x1d,
    leds: 0x1e,
    lna: 0x22,
    rssi_bg: 0x23,
    rssi_bg2: 0x24,
    rssi_a: 0x25,
    rssi_a2: 0x26,
    eirp: 0x27,
    potencia_bg: [0x29, 0x30],
    potencia_a: [0x3c, 0x53],
    potencia_por_tasa: 0x6f,
};

const MAPA_TRES: Mapa = Mapa {
    frecuencia: 0x22,
    leds: 0x23,
    lna: 0x26,
    rssi_bg: 0x28,
    rssi_bg2: 0x29,
    rssi_a: 0x2a,
    rssi_a2: 0x2b,
    eirp: 0x20,
    potencia_bg: [0x30, 0x37],
    potencia_a: [0x4b, 0x65],
    potencia_por_tasa: 0xa0,
};

/// Lo propio del mapa de tres cadenas: la tercera potencia y los LNA altos.
const TERCERA_BG: usize = 0x3e;
const TERCERA_A: usize = 0x7f;
const LNA_ALTOS: usize = 0x27;

/// Canales de 5 GHz en el orden en que la EEPROM da su potencia.
pub const CANALES_5G: [u16; 35] = [
    36, 38, 40, 44, 46, 48, 52, 54, 56, 60, 62, 64, 100, 102, 104, 108, 110, 112, 116, 118, 120, 124, 126, 128, 132, 134, 136, 140, 149, 151, 153, 157, 159, 161, 165,
];

pub struct Eeprom {
    p: [u16; PALABRAS],
    /// Está ordenada como la de los chips de tres cadenas.
    tres: bool,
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
    pub fn leer(m: &mut dyn Medio, es_3290: bool, tres: bool) -> Result<Eeprom, Fallo> {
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
        Ok(Eeprom { p, tres })
    }

    fn mapa(&self) -> &'static Mapa {
        if self.tres { &MAPA_TRES } else { &MAPA }
    }

    /// La primera palabra de la tabla de potencia por tasa.
    pub fn potencia_por_tasa(&self) -> usize {
        self.mapa().potencia_por_tasa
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
        match self.byte(self.mapa().frecuencia, 0) {
            0xff => 0,
            v => v,
        }
    }

    /// Las tres palabras de los LED para el MCU.
    pub fn leds(&self) -> (u16, u16, u16) {
        let m = self.mapa();
        if self.byte(m.frecuencia, 1) == 0xff {
            (0x5555, 0x2221, 0xa9f8)
        } else {
            (self.palabra(m.leds), self.palabra(m.leds + 1), self.palabra(m.leds + 2))
        }
    }

    /// La ganancia del LNA para el canal `numero`.
    pub fn lna(&self, numero: u16) -> u8 {
        let m = self.mapa();
        let a0 = self.byte(m.lna, 1);
        let o_a0 = |v: u8| if v == 0 || v == 0xff { a0 } else { v };
        // Los dos de arriba van aparte según el mapa.
        let (a1, a2) = if self.tres {
            (self.byte(LNA_ALTOS, 0), self.byte(LNA_ALTOS, 1))
        } else {
            (self.byte(m.rssi_bg2, 1), self.byte(m.rssi_a2, 1))
        };
        match numero {
            0..=14 => self.byte(m.lna, 0),
            15..=64 => a0,
            65..=128 => o_a0(a1),
            _ => o_a0(a2),
        }
    }

    /// La corrección del medidor de señal de cada cadena.
    pub fn correccion_rssi(&self, es_5g: bool) -> [i8; 3] {
        let m = self.mapa();
        let (a, b) = if es_5g { (m.rssi_a, m.rssi_a2) } else { (m.rssi_bg, m.rssi_bg2) };
        [self.byte(a, 0), self.byte(a, 1), self.byte(b, 0)].map(|v| {
            let v = v as i8;
            if v.unsigned_abs() > 10 { 0 } else { v }
        })
    }

    /// La ganancia del mezclador de envío.
    pub fn mezclador(&self, es_5g: bool) -> u8 {
        let v = self.palabra(if es_5g { self.mapa().rssi_a2 } else { self.mapa().rssi_bg2 });
        if v & 0xff == 0xff { 0 } else { (v & 7) as u8 }
    }

    /// El lugar del canal en las tablas de potencia.
    fn lugar_de_potencia(numero: u16) -> usize {
        if numero <= 14 {
            usize::from(numero.saturating_sub(1))
        } else {
            CANALES_5G.iter().position(|&c| c == numero).unwrap_or(0)
        }
    }

    /// Un valor de las tablas de potencia: en los de tres cadenas solo cuentan
    /// los cinco bits bajos.
    fn potencia_en(&self, base: usize, numero: u16) -> i8 {
        let v = self.byte(base, Self::lugar_de_potencia(numero));
        if self.tres {
            (v & 0x1f) as i8
        } else if numero <= 14 {
            (v as i8).clamp(0, 31)
        } else {
            (v as i8).clamp(-7, 15)
        }
    }

    /// Las potencias de fábrica de las dos primeras cadenas para el canal.
    pub fn potencia(&self, numero: u16) -> (i8, i8) {
        let m = self.mapa();
        let [a, b] = if numero <= 14 { m.potencia_bg } else { m.potencia_a };
        (self.potencia_en(a, numero), self.potencia_en(b, numero))
    }

    /// La de la tercera cadena (solo el mapa de tres).
    pub fn potencia_tercera(&self, numero: u16) -> i8 {
        self.potencia_en(if numero <= 14 { TERCERA_BG } else { TERCERA_A }, numero)
    }

    /// El máximo radiado de fábrica, si la EEPROM declara uno.
    pub fn eirp(&self, es_5g: bool) -> Option<u8> {
        let base = self.mapa().eirp;
        let v = self.byte(base, usize::from(es_5g));
        (self.byte(base, 0) < 0x50).then_some(v)
    }

    /// Las fronteras del medidor de temperatura (-4..+4) y su paso.
    pub fn fronteras_tssi(&self, es_5g: bool) -> ([u8; 9], u8) {
        let base = if es_5g { TSSI_A1 } else { TSSI_BG1 };
        (core::array::from_fn(|i| self.byte(base, i)), self.byte(base, 9))
    }
}
