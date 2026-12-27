//! Los chips de ath10k y lo que cambia entre ellos: el mapa de
//! registros, el motor de copia, la placa y el firmware.

use crate::ce::Formato;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Familia {
    /// QCA988x y QCA9887.
    Ar988x,
    /// QCA6174, QCA6164 y QCA9377.
    Ar6174,
    /// QCA99x0, QCA9984 y QCA9888.
    Ar99x0,
}

/// El mapa de registros de una familia, en el BAR 0.
#[derive(Clone, Copy)]
pub struct Regs {
    pub rtc_soc: usize,
    pub soc_core: usize,
    pub id_chip: usize,
    pub indicador_fw: usize,
    pub pcie_local: usize,
    pub reinicio_si0: u32,
    pub reinicio_ce: u32,
    pub int_fw: u32,
    pub int_ce: u32,
    pub int_limpiar: usize,
}

const REGS_988X: Regs = Regs {
    rtc_soc: 0x4000,
    soc_core: 0x9000,
    id_chip: 0xec,
    indicador_fw: 0x9030,
    pcie_local: 0x8_0000,
    reinicio_si0: 0x1,
    reinicio_ce: 0x4_0000,
    int_fw: 0x400,
    int_ce: 0x7_f800,
    int_limpiar: 0x14,
};

const REGS_6174: Regs = Regs {
    rtc_soc: 0x800,
    soc_core: 0x3_a000,
    id_chip: 0xf0,
    indicador_fw: 0x3_a028,
    pcie_local: 0x8_0000,
    reinicio_si0: 0,
    reinicio_ce: 0x1,
    int_fw: 0x400,
    int_ce: 0x7_f800,
    int_limpiar: 0x14,
};

const REGS_99X0: Regs = Regs {
    rtc_soc: 0x8_0000,
    soc_core: 0x8_2000,
    id_chip: 0xec,
    indicador_fw: 0x4_0050,
    pcie_local: 0,
    reinicio_si0: 0x1,
    reinicio_ce: 0x100,
    int_fw: 0x10_0000,
    int_ce: 0xf_ff00,
    int_limpiar: 0x10,
};

impl Familia {
    pub fn regs(self) -> Regs {
        match self {
            Familia::Ar988x => REGS_988X,
            Familia::Ar6174 => REGS_6174,
            Familia::Ar99x0 => REGS_99X0,
        }
    }

    /// La base de los registros del motor de copia `n`.
    pub fn motor(self, n: usize) -> usize {
        let base = match self {
            Familia::Ar988x => 0x5_7400,
            Familia::Ar6174 => 0x3_4400,
            Familia::Ar99x0 if n >= 8 => return 0x4_c000 + 0x400 * (n - 8),
            Familia::Ar99x0 => 0x4_a000,
        };
        base + 0x400 * n
    }

    pub fn formato_motor(self) -> Formato {
        match self {
            Familia::Ar99x0 => Formato { meta_mascara: 0xfff0, meta_bits: 4 },
            _ => Formato { meta_mascara: 0xfffc, meta_bits: 2 },
        }
    }

    /// Entradas de la tabla de tubos que se le escribe al firmware.
    pub fn tubos(self) -> usize {
        match self {
            Familia::Ar99x0 => 10,
            _ => 7,
        }
    }
}

#[derive(Clone, Copy)]
pub struct Hw {
    pub nombre: &'static str,
    pub familia: Familia,
    pub carpeta: &'static str,
    /// Valor de `RTC_STATE` cuando el chip está despierto.
    pub rtc_encendido: u32,
    /// Dónde se suben el firmware y el OTP.
    pub carga: u32,
    pub pata_uart: u32,
    pub parametro_otp: u32,
    pub largo_cal: usize,
    pub largo_placa: usize,
    pub largo_placa_ext: usize,
    /// Bancos de IRAM que se le anuncian al firmware.
    pub bancos: u32,
    pub cifrados: u8,
    pub cadenas: u8,
    pub flujos: u8,
}

const fn base(nombre: &'static str, familia: Familia, carpeta: &'static str) -> Hw {
    let (rtc, uart, otp, cal, placa, cifrados) = match familia {
        Familia::Ar988x => (3, 7, 0, 2116, 7168, 8),
        Familia::Ar6174 => (3, 6, 0, 8124, 8192, 8),
        Familia::Ar99x0 => (7, 7, 0x700, 12064, 12288, 11),
    };
    Hw {
        nombre,
        familia,
        carpeta,
        rtc_encendido: rtc,
        carga: 0x1234,
        pata_uart: uart,
        parametro_otp: otp,
        largo_cal: cal,
        largo_placa: placa,
        largo_placa_ext: 0,
        bancos: 1,
        cifrados,
        cadenas: 3,
        flujos: 3,
    }
}

/// El chip según su identificador PCI, la revisión de `SOC_CHIP_ID` (bits 8 a
/// 11) y la versión que dice la ROM.
pub fn elegir(dispositivo: u16, revision: u32, version: u32) -> Option<Hw> {
    let ar6174 = |carpeta, nombre, bancos| Hw { bancos, flujos: 2, cadenas: 3, ..base(nombre, Familia::Ar6174, carpeta) };
    Some(match (dispositivo, version) {
        (0x003c | 0x11ac, 0x4100_016c) => base("QCA988x 2.0", Familia::Ar988x, "ath10k/QCA988X/hw2.0"),
        (0x0050, 0x4100_016d) => Hw { flujos: 1, ..base("QCA9887 1.0", Familia::Ar988x, "ath10k/QCA9887/hw1.0") },
        (0x003e | 0x0041, 0x0501_0000) => ar6174("ath10k/QCA6174/hw2.1", "QCA6174 2.1", 3),
        (0x003e | 0x0041, 0x0502_0000 | 0x0503_0000) => ar6174("ath10k/QCA6174/hw3.0", "QCA6174 3.x", 9),
        (0x0042, 0x0502_0000 | 0x0502_0001) => Hw { flujos: 1, ..ar6174("ath10k/QCA9377/hw1.0", "QCA9377 1.x", 9) },
        (0x0040, 0x0100_0000) if revision == 1 => {
            Hw { cadenas: 4, flujos: 4, ..base("QCA99X0 2.0", Familia::Ar99x0, "ath10k/QCA99X0/hw2.0") }
        }
        (0x0046, 0x0100_0000) => Hw {
            cadenas: 4,
            flujos: 4,
            largo_placa_ext: 2048,
            ..base("QCA9984 1.0", Familia::Ar99x0, "ath10k/QCA9984/hw1.0")
        },
        (0x0056, 0x0100_0000) => Hw { flujos: 2, rtc_encendido: 3, ..base("QCA9888 2.0", Familia::Ar99x0, "ath10k/QCA9888/hw2.0") },
        _ => return None,
    })
}

/// El QCA9377 por USB o SDIO: una sola antena y la pata de la UART de cada bus.
pub fn mensajes_9377(pata_uart: u32) -> Hw {
    Hw { pata_uart, flujos: 1, cadenas: 1, ..base("QCA9377 1.1", Familia::Ar6174, "ath10k/QCA9377/hw1.0") }
}

/// La familia por el identificador PCI, para poder tocar el chip antes de
/// preguntarle la versión.
pub fn familia_de(dispositivo: u16) -> Option<Familia> {
    Some(match dispositivo {
        0x003c | 0x11ac | 0x0050 => Familia::Ar988x,
        0x003e | 0x0041 | 0x0042 => Familia::Ar6174,
        0x0040 | 0x0046 | 0x0056 => Familia::Ar99x0,
        _ => return None,
    })
}
