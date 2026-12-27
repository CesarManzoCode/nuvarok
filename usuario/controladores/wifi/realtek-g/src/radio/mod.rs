//! Las radios que acompañan a estos chips y cómo se les habla.
//!
//! La RTL8225 (y la z2) se maneja por tres hilos que se mueven a mano desde los
//! registros de patas, o por el 8051 en los USB que lo tienen; las SA2400,
//! MAX2820 y GRF5101 de las 8180 reciben palabras de 32 bits por el registro de
//! salida de patas.

mod otras;
mod pci;
mod usb;

use controlador::espera::pausa_us;
use controlador::modulo::Diario;

use crate::bus::Tarjeta;
use crate::regs as r;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Radio {
    R8225Usb,
    R8225z2Usb,
    /// La z2 de los 8187B.
    R8225z2B,
    R8225Pci,
    R8225z2Pci,
    Sa2400,
    Max2820,
    Grf5101,
}

/// Lo que dice la memoria de fábrica de cada placa.
pub struct Fabrica {
    /// Potencia por canal: en PCI, CCK en el byte bajo y OFDM en el alto; en USB,
    /// CCK en los cuatro bits bajos y OFDM en los altos.
    pub potencia: [u16; 14],
    pub potencia_base: u16,
    pub anaparam: u32,
    pub parametros_rf: u16,
    pub umbral_portadora: u8,
    /// Revisión del integrado USB: distinta de 0 si la radio va por el 8051.
    pub revision_asic: u8,
    /// En los 8187B, si es la revisión B.
    pub rev_b: bool,
}

impl Fabrica {
    pub fn nueva() -> Fabrica {
        Fabrica {
            potencia: [0; 14],
            potencia_base: 0,
            anaparam: 0,
            parametros_rf: 0,
            umbral_portadora: 0,
            revision_asic: 0,
            rev_b: false,
        }
    }

    fn potencia_de(&self, canal: u8) -> u16 {
        self.potencia.get(usize::from(canal.saturating_sub(1))).copied().unwrap_or(0)
    }
}

pub fn ms(n: u32) {
    for _ in 0..n {
        pausa_us(1000);
    }
}

/// Escribe en un registro de configuración que solo se abre en modo
/// configuración.
pub fn configurando(t: &dyn Tarjeta, que: impl FnOnce()) {
    t.escribir8(r::EEPROM_CMD, r::EEPROM_CONFIGURAR);
    que();
    t.escribir8(r::EEPROM_CMD, r::EEPROM_NORMAL);
}

/// Los parámetros analógicos, que además piden habilitarse en CONFIG3.
pub fn anaparam(t: &dyn Tarjeta, uno: Option<u32>, dos: Option<u32>, tres: Option<u8>) {
    configurando(t, || {
        let c = t.leer8(r::CONFIG3);
        t.escribir8(r::CONFIG3, c | r::CONFIG3_ANAPARAM);
        if let Some(v) = uno {
            t.escribir32(r::ANAPARAM, v);
        }
        if let Some(v) = dos {
            t.escribir32(r::ANAPARAM2, v);
        }
        if let Some(v) = tres {
            t.escribir8(r::ANAPARAM3A, v);
        }
        t.escribir8(r::CONFIG3, c & !r::CONFIG3_ANAPARAM);
    });
}

pub fn ofdm(t: &dyn Tarjeta, registro: u8, dato: u32) {
    t.escribir_phy(registro, dato);
}

pub fn cck(t: &dyn Tarjeta, registro: u8, dato: u32) {
    t.escribir_phy(registro, dato | 0x10000);
}

/// En PCI cada cambio de patas se asienta leyendo un registro.
fn asentar(t: &dyn Tarjeta) {
    if t.es_pci() {
        let _ = t.leer8(r::EEPROM_CMD);
    }
}

fn salida(t: &dyn Tarjeta, v: u16) {
    t.escribir16(r::RF_PINS_OUTPUT, v);
    asentar(t);
}

/// Un registro de 12 bits de la RTL8225.
pub fn escribir_8225(t: &dyn Tarjeta, fabrica: &Fabrica, registro: u8, dato: u16) {
    let pci = t.es_pci();
    let base = t.leer16(r::RF_PINS_OUTPUT) & 0xfff3;
    let habilitadas = t.leer16(r::RF_PINS_ENABLE);
    t.escribir16(r::RF_PINS_ENABLE, habilitadas | 0x7);
    let elegidas = t.leer16(r::RF_PINS_SELECT);
    t.escribir16(r::RF_PINS_SELECT, elegidas | 0x7 | if pci { 0x400 } else { 0 });
    asentar(t);
    pausa_us(10);
    salida(t, base | (1 << 2));
    pausa_us(2);
    salida(t, base);
    pausa_us(10);
    if !pci && fabrica.revision_asic != 0 {
        t.radio_8051(registro, dato);
    } else {
        let palabra = (u32::from(dato) << 4) | u32::from(registro & 0xf);
        for i in (0..16).rev() {
            let v = base | ((palabra >> i) & 1) as u16;
            if i & 1 != 0 {
                t.escribir16(r::RF_PINS_OUTPUT, v);
            }
            t.escribir16(r::RF_PINS_OUTPUT, v | (1 << 1));
            t.escribir16(r::RF_PINS_OUTPUT, v | (1 << 1));
            if i & 1 == 0 {
                t.escribir16(r::RF_PINS_OUTPUT, v);
            }
        }
    }
    salida(t, base | (1 << 2));
    pausa_us(10);
    t.escribir16(r::RF_PINS_OUTPUT, base | (1 << 2));
    if pci {
        t.escribir16(r::RF_PINS_SELECT, elegidas | 0x400);
        t.escribir16(r::RF_PINS_ENABLE, 0x1fff);
    } else {
        t.escribir16(r::RF_PINS_SELECT, elegidas);
    }
}

pub fn leer_8225(t: &dyn Tarjeta, registro: u8) -> u16 {
    let pci = t.es_pci();
    let base = t.leer16(r::RF_PINS_OUTPUT) & !0xf;
    let habilitadas = t.leer16(r::RF_PINS_ENABLE);
    let mut elegidas = t.leer16(r::RF_PINS_SELECT);
    if pci {
        elegidas |= 0x400;
    }
    t.escribir16(r::RF_PINS_ENABLE, habilitadas | 0xf);
    t.escribir16(r::RF_PINS_SELECT, elegidas | 0xf);
    salida(t, base | (1 << 2));
    pausa_us(4);
    salida(t, base);
    pausa_us(5);
    for i in (0..5).rev() {
        let v = base | u16::from((registro >> i) & 1);
        if i & 1 == 0 {
            salida(t, v);
            pausa_us(1);
        }
        salida(t, v | (1 << 1));
        pausa_us(2);
        salida(t, v | (1 << 1));
        pausa_us(2);
        if i & 1 != 0 {
            salida(t, v);
            pausa_us(1);
        }
    }
    if pci {
        t.escribir16(r::RF_PINS_ENABLE, 0x000e);
        t.escribir16(r::RF_PINS_SELECT, 0x040e);
        asentar(t);
    }
    for v in [base | (1 << 3) | (1 << 1), base | (1 << 3), base | (1 << 3)] {
        salida(t, v);
        pausa_us(2);
    }
    let mut dato = 0u16;
    let bajo = base | (1 << 3);
    for i in (0..12).rev() {
        salida(t, bajo);
        pausa_us(1);
        for _ in 0..3 {
            salida(t, bajo | (1 << 1));
            pausa_us(2);
        }
        if t.leer16(r::RF_PINS_INPUT) & (1 << 1) != 0 {
            dato |= 1 << i;
        }
        salida(t, bajo);
        pausa_us(2);
    }
    salida(t, base | (1 << 3) | (1 << 2));
    pausa_us(2);
    t.escribir16(r::RF_PINS_ENABLE, habilitadas);
    t.escribir16(r::RF_PINS_SELECT, elegidas);
    t.escribir16(r::RF_PINS_OUTPUT, 0x03a0);
    dato
}

/// La z2 se reconoce por dos registros de fábrica.
pub fn es_z2(t: &dyn Tarjeta, fabrica: &Fabrica) -> bool {
    if t.es_pci() {
        t.escribir16(r::RF_PINS_OUTPUT, 0x0480);
        t.escribir16(r::RF_PINS_SELECT, 0x0488);
        t.escribir16(r::RF_PINS_ENABLE, 0x1fff);
        asentar(t);
        ms(100);
    }
    escribir_8225(t, fabrica, 0, 0x1b7);
    let ocho = leer_8225(t, 8);
    let nueve = leer_8225(t, 9);
    escribir_8225(t, fabrica, 0, 0x0b7);
    ocho == 0x588 && nueve == 0x700
}

impl Radio {
    pub fn nombre(self) -> &'static str {
        match self {
            Radio::R8225Usb | Radio::R8225Pci => "RTL8225",
            Radio::R8225z2Usb | Radio::R8225z2B | Radio::R8225z2Pci => "RTL8225z2",
            Radio::Sa2400 => "Philips SA2400",
            Radio::Max2820 => "Maxim MAX2820",
            Radio::Grf5101 => "GCT GRF5101",
        }
    }

    pub fn iniciar(self, t: &dyn Tarjeta, f: &Fabrica, diario: &mut Diario) {
        match self {
            Radio::R8225Usb => usb::iniciar_8225(t, f, diario),
            Radio::R8225z2Usb => usb::iniciar_z2(t, f, diario),
            Radio::R8225z2B => usb::iniciar_z2_b(t, f),
            Radio::R8225Pci => pci::iniciar_8225(t, f),
            Radio::R8225z2Pci => pci::iniciar_z2(t, f),
            Radio::Sa2400 => otras::iniciar_sa2400(t, f),
            Radio::Max2820 => otras::iniciar_max2820(t, f),
            Radio::Grf5101 => otras::iniciar_grf5101(t, f),
        }
    }

    /// Pone la potencia y sintoniza el canal (1 a 14).
    pub fn canal(self, t: &dyn Tarjeta, f: &Fabrica, canal: u8) {
        let canal = canal.clamp(1, 14);
        match self {
            Radio::R8225Usb => usb::canal(t, f, canal, usb::potencia_8225),
            Radio::R8225z2Usb => usb::canal(t, f, canal, usb::potencia_z2),
            Radio::R8225z2B => usb::canal(t, f, canal, usb::potencia_z2_b),
            Radio::R8225Pci => pci::canal(t, f, canal, pci::potencia_8225),
            Radio::R8225z2Pci => pci::canal(t, f, canal, pci::potencia_z2),
            Radio::Sa2400 => otras::canal_sa2400(t, f, canal),
            Radio::Max2820 => otras::canal_max2820(t, f, canal),
            Radio::Grf5101 => otras::canal_grf5101(t, f, canal),
        }
    }

    pub fn parar(self, t: &dyn Tarjeta, f: &Fabrica) {
        match self {
            Radio::R8225Usb | Radio::R8225z2Usb | Radio::R8225z2B => escribir_8225(t, f, 4, 0x1f),
            Radio::R8225Pci | Radio::R8225z2Pci => pci::parar(t, f),
            Radio::Sa2400 => otras::parar_sa2400(t),
            Radio::Max2820 => otras::parar_max2820(t),
            Radio::Grf5101 => otras::parar_grf5101(t, f),
        }
    }

    /// Señal en dBm a partir del AGC y la calidad que da el chip 8180.
    pub fn senal_8180(self, agc: u8, sq: u8) -> i8 {
        otras::senal(self, agc, sq)
    }
}
