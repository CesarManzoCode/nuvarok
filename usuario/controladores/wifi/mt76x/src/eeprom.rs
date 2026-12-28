//! La EEPROM (o eFuse) de 512 bytes: MAC, placa, LNA, RSSI y potencias.

use alloc::vec::Vec;

use controlador::Fallo;
use mediatek_wifi::registros::{Bus, esperar};

use crate::medio::{Llave, Medio, Tarjeta};
use crate::regs as r;

pub const LARGO: usize = 512;

// Posiciones.
const MAC: usize = 0x004;
const NIC_CONF_0: usize = 0x034;
const NIC_CONF_1: usize = 0x036;
const XTAL_TRIM_1: usize = 0x03a;
const NIC_CONF_2: usize = 0x042;
const LNA_GAIN: usize = 0x044;
const RSSI_2G_0: usize = 0x046;
const RSSI_2G_1: usize = 0x048;
const RSSI_5G_0: usize = 0x04a;
const RSSI_5G_1: usize = 0x04c;
const DELTA_BW40: usize = 0x050;
const DELTA_BW80: usize = 0x052;
const POTENCIA_0_2G: usize = 0x056;
const POTENCIA_1_2G: usize = 0x05c;
const POTENCIA_0_5G: usize = 0x062;
const POTENCIA_1_5G: usize = 0x080;
const XTAL_TRIM_2: usize = 0x09e;
const P_CCK: usize = 0x0a0;
const P_OFDM_2G_6: usize = 0x0a2;
const P_OFDM_2G_24: usize = 0x0a4;
const P_HT_0: usize = 0x0a6;
const P_OFDM_5G_6: usize = 0x0b2;
const P_OFDM_5G_24: usize = 0x0b4;
const P_VHT_8: usize = 0x0be;
const TSSI_OFF_2G: usize = 0x0f6;
const RX_GAIN_2G: usize = 0x0f8;
const RX_GAIN_5G: usize = 0x0fa;
const BT_RCAL: usize = 0x138;

/// Saca los 512 bytes del eFuse, de a 16.
pub trait LeerEeprom: Medio {
    fn leer_eeprom_entera(&mut self) -> Result<Vec<u8>, Fallo>;
}

/// El eFuse leído por sus registros.
pub fn leer_efuse<B: Bus>(bus: &mut B) -> Result<Vec<u8>, Fallo> {
    let mut d = Vec::with_capacity(LARGO);
    for bloque in (0..LARGO as u32).step_by(16) {
        let mut v = bus.leer(r::EFUSE_CTRL);
        v &= !(r::EFUSE_CTRL_AIN | r::EFUSE_CTRL_MODE);
        v |= bloque << 16 & r::EFUSE_CTRL_AIN | r::EFUSE_CTRL_KICK;
        bus.escribir(r::EFUSE_CTRL, v);
        esperar(bus, "la lectura del eFuse", 1_000_000, r::EFUSE_CTRL, r::EFUSE_CTRL_KICK, 0)?;
        controlador::espera::pausa_us(2);
        let v = bus.leer(r::EFUSE_CTRL);
        for i in 0..4u32 {
            // Un bloque sin programar.
            let palabra = if v & r::EFUSE_CTRL_AOUT == r::EFUSE_CTRL_AOUT { u32::MAX } else { bus.leer(r::EFUSE_DATA_BASE + i * 4) };
            d.extend_from_slice(&palabra.to_le_bytes());
        }
    }
    if bus.ausente() {
        return Err(Fallo::ausente("leer la EEPROM"));
    }
    Ok(d)
}

impl LeerEeprom for Tarjeta {
    fn leer_eeprom_entera(&mut self) -> Result<Vec<u8>, Fallo> {
        leer_efuse(self)
    }
}

impl LeerEeprom for Llave {
    fn leer_eeprom_entera(&mut self) -> Result<Vec<u8>, Fallo> {
        let mut d = Vec::with_capacity(LARGO);
        for i in (0..LARGO as u32).step_by(4) {
            d.extend_from_slice(&self.leer_eeprom(i).to_le_bytes());
        }
        if Bus::ausente(self) {
            return Err(Fallo::ausente("leer la EEPROM"));
        }
        Ok(d)
    }
}

fn valido(v: u8) -> bool {
    v != 0 && v != 0xff
}

/// Signo y magnitud: el bit `bits-1` dice que es positivo.
fn con_signo(v: u32, bits: u32) -> i8 {
    let signo = v >> (bits - 1) & 1 != 0;
    let m = (v & ((1 << (bits - 1)) - 1)) as i8;
    if signo { m } else { -m }
}

/// Igual, con un bit más que dice si vale.
fn con_signo_opcional(v: u32, bits: u32) -> i8 {
    if v >> bits & 1 != 0 { con_signo(v, bits) } else { 0 }
}

fn potencia(v: u8) -> i8 {
    if valido(v) { con_signo_opcional(u32::from(v), 7) } else { 0 }
}

/// Las potencias por grupo de tasas, en medios dBm: CCK (4), OFDM (8), HT (16)
/// y VHT 8 y 9 (2).
pub type Tasas = [i8; 30];

/// Lo de una cadena para un canal.
#[derive(Clone, Copy, Default)]
pub struct Cadena {
    pub pendiente: u8,
    pub desplazamiento: u8,
    pub objetivo: u8,
    pub delta: i8,
}

#[derive(Default)]
pub struct Potencias {
    pub cadena: [Cadena; 2],
    pub objetivo: u8,
    pub delta_40: i8,
    pub delta_80: i8,
}

/// La recepción de un canal.
#[derive(Clone, Copy, Default)]
pub struct Recepcion {
    pub ganancia_alta: [i8; 2],
    pub correccion_rssi: [i8; 2],
    pub lna: i8,
    /// Lo que se le pasa al MCU: las cuatro ganancias de LNA.
    pub para_mcu: u32,
}

pub struct Eeprom(pub Vec<u8>);

impl Eeprom {
    fn byte(&self, o: usize) -> u8 {
        self.0.get(o).copied().unwrap_or(0xff)
    }

    pub fn palabra(&self, o: usize) -> u16 {
        u16::from_le_bytes([self.byte(o), self.byte(o + 1)])
    }

    pub fn mac(&self) -> [u8; 6] {
        core::array::from_fn(|i| self.byte(MAC + i))
    }

    /// (2,4 GHz, 5 GHz).
    pub fn bandas(&self) -> (bool, bool) {
        match self.palabra(NIC_CONF_0) >> 12 & 3 {
            1 => (true, false),
            2 => (false, true),
            _ => (true, true),
        }
    }

    pub fn pa_externo(&self, cinco: bool) -> bool {
        self.palabra(NIC_CONF_0) & if cinco { 1 << 9 } else { 1 << 8 } == 0
    }

    pub fn lna_externo(&self, cinco: bool) -> bool {
        self.palabra(NIC_CONF_1) & if cinco { 1 << 3 } else { 1 << 2 } != 0
    }

    pub fn tssi(&self) -> bool {
        self.palabra(NIC_CONF_1) & 1 << 13 != 0
    }

    pub fn opcion_cristal(&self) -> u16 {
        self.palabra(NIC_CONF_2) >> 9 & 3
    }

    /// Lo que se le pasa al MCU con los registros de RF y BBP.
    pub fn configuracion_cr(&self) -> u32 {
        1 << 31 | u32::from(self.palabra(NIC_CONF_0) >> 8) | u32::from(self.palabra(NIC_CONF_1) << 8)
    }

    pub fn calibrar_bt(&self) -> bool {
        self.byte(BT_RCAL) != 0xff
    }

    /// El ajuste del cristal.
    pub fn ajuste_cristal(&self) -> u32 {
        let v = self.palabra(XTAL_TRIM_2);
        let baja = i32::from(v & 0x7f);
        let desplazamiento = if v & 0xff == 0xff {
            0
        } else if v & 0x80 != 0 {
            -baja
        } else {
            baja
        };
        let mut base = v >> 8;
        if base == 0 || base == 0xff {
            base = self.palabra(XTAL_TRIM_1) & 0xff;
            if base == 0 || base == 0xff {
                base = 0x14;
            }
        }
        (i32::from(base & 0x7f) + desplazamiento) as u32 & 0x7f
    }

    fn grupo_5g(canal: u8) -> usize {
        match canal {
            184..=196 => 0,
            0..=48 => 1,
            49..=64 => 2,
            65..=114 => 3,
            115..=144 => 4,
            _ => 5,
        }
    }

    pub fn recepcion(&self, cinco: bool, canal: u8) -> Recepcion {
        let ganancia = if !cinco {
            (self.palabra(RX_GAIN_2G) >> 8) as u8
        } else {
            self.byte(RX_GAIN_5G + Self::grupo_5g(canal))
        };
        let mut rx = Recepcion::default();
        if valido(ganancia) {
            rx.ganancia_alta = [con_signo(u32::from(ganancia), 4), con_signo(u32::from(ganancia >> 4), 4)];
        }
        let v = self.palabra(LNA_GAIN);
        let lna_2g = v as u8;
        let mut lna_5g = [(v >> 8) as u8, (self.palabra(RSSI_2G_1) >> 8) as u8, (self.palabra(RSSI_5G_1) >> 8) as u8];
        for i in 1..3 {
            if !valido(lna_5g[i]) {
                lna_5g[i] = lna_5g[0];
            }
        }
        let rssi = self.palabra(if cinco { RSSI_5G_0 } else { RSSI_2G_0 });
        for (i, v) in [rssi as u8, (rssi >> 8) as u8].into_iter().enumerate() {
            rx.correccion_rssi[i] = if valido(v) { con_signo_opcional(u32::from(v), 7) } else { 0 };
        }
        rx.para_mcu = u32::from_le_bytes([lna_2g, lna_5g[0], lna_5g[1], lna_5g[2]]);
        if !self.lna_externo(cinco) {
            let l = match (cinco, canal) {
                (false, _) => lna_2g,
                (true, 0..=64) => lna_5g[0],
                (true, 65..=128) => lna_5g[1],
                _ => lna_5g[2],
            };
            rx.lna = if l == 0xff { 0 } else { l as i8 };
        }
        rx
    }

    /// Las potencias de cada tasa en la banda, relativas a la del canal.
    pub fn tasas(&self, cinco: bool) -> Tasas {
        let mut t = [0i8; 30];
        let pares = |t: &mut Tasas, desde: usize, o: usize| {
            let v = self.palabra(o);
            let (a, b) = (potencia(v as u8), potencia((v >> 8) as u8));
            t[desde] = a;
            t[desde + 1] = a;
            t[desde + 2] = b;
            t[desde + 3] = b;
        };
        pares(&mut t, 0, P_CCK);
        pares(&mut t, 4, if cinco { P_OFDM_5G_6 } else { P_OFDM_2G_6 });
        pares(&mut t, 8, if cinco { P_OFDM_5G_24 } else { P_OFDM_2G_24 });
        for i in 0..4 {
            pares(&mut t, 12 + i * 4, P_HT_0 + i * 2);
        }
        let v = self.palabra(P_VHT_8);
        let v = if cinco { v } else { v >> 8 };
        let p = potencia((v >> 8) as u8);
        t[28] = p;
        t[29] = p;
        t
    }

    pub fn potencias(&self, cinco: bool, canal: u8) -> Potencias {
        let mut p = Potencias::default();
        let cadena = |base: usize, delta: usize| Cadena {
            pendiente: self.byte(base),
            desplazamiento: self.byte(base + 1),
            objetivo: self.byte(base + 2),
            delta: con_signo_opcional(u32::from(self.byte(base + delta)), 7),
        };
        if cinco {
            // Dentro de cada grupo de 5 bytes, qué posición lleva el ajuste.
            let delta = match canal {
                192.. => 4,
                184..=191 => 3,
                0..=43 => 3,
                44..=51 => 4,
                52..=57 => 3,
                58..=97 => 4,
                98..=105 => 3,
                106..=115 => 4,
                116..=129 => 3,
                130..=148 => 4,
                149..=156 => 3,
                _ => 4,
            };
            let g = Self::grupo_5g(canal) * 5;
            p.cadena = [cadena(POTENCIA_0_5G + g, delta), cadena(POTENCIA_1_5G + g, delta)];
            p.objetivo = self.palabra(RX_GAIN_2G) as u8;
        } else {
            let delta = if canal < 6 { 3 } else if canal < 11 { 4 } else { 5 };
            p.cadena = [cadena(POTENCIA_0_2G, delta), cadena(POTENCIA_1_2G, delta)];
            p.objetivo = (self.palabra(TSSI_OFF_2G) >> 8) as u8;
        }
        if self.tssi() || !valido(p.objetivo) {
            p.objetivo = p.cadena[0].objetivo;
        }
        let (mut b40, b80) = (self.palabra(DELTA_BW40), self.palabra(DELTA_BW80));
        if cinco {
            b40 >>= 8;
        }
        p.delta_40 = potencia(b40 as u8);
        p.delta_80 = potencia(b80 as u8);
        p
    }
}
