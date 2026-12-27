//! Los chips 802.11ac de Realtek que se conocen y lo que distingue a cada uno:
//! memorias, descriptores, colas y datos de fábrica.

use realtek_wifi::Contenedor;

/// Qué chip es.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Chip {
    R8822b,
    R8822c,
    R8821c,
    R8723d,
    R8703b,
    R8812a,
    R8821a,
    R8814a,
}

/// El microcontrolador que corre el firmware.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cpu {
    /// 8051: carga por páginas.
    I8051,
    /// 3081: carga por DMA desde la cola de balizas, H2C por paquete.
    R3081,
}

/// A dónde va cada cola: voz, video, mejor esfuerzo, fondo, gestión y altas.
/// 0 extra, 1 baja, 2 normal, 3 alta.
pub type Reparto = [u8; 6];

pub struct Parametros {
    pub chip: Chip,
    pub nombre: &'static str,
    pub cpu: Cpu,
    pub firmware: &'static str,
    pub datos: &'static [u8],
    pub desc_tx: usize,
    pub desc_rx: usize,
    pub efuse_fisico: usize,
    pub efuse_logico: usize,
    pub efuse_protegido: usize,
    pub txff: u32,
    pub rxff: u32,
    pub pagina: u32,
    pub paginas_reservadas: u16,
    pub paginas_csi: u16,
    pub funciones_sys: u8,
    pub factor_potencia: u8,
    pub potencia_maxima: u8,
    pub por_tasa_en_decimal: bool,
    pub rfe_por_bits: bool,
    pub bandas_5: bool,
    pub cadenas: u8,
    /// Base de lectura directa de cada RF.
    pub rf_base: [u32; 4],
    /// Registro de escritura serie de cada RF.
    pub rf_serie: [u32; 4],
    pub limite_reintentos_datos: bool,
    /// Descriptores que el chip puede juntar en un envío USB.
    pub agregados_usb: u8,
    /// Índice de `reparto` según la vía: SDIO, PCIe, USB con 2, 3 y 4 salidas.
    pub reparto: [Reparto; 5],
    /// Páginas de cada cola (alta, normal, baja, extra, reserva), igual.
    pub paginas: [[u16; 5]; 5],
}

const REPARTO_3081: [Reparto; 5] =
    [[2, 2, 1, 1, 0, 3], [2, 2, 1, 1, 0, 3], [2, 2, 2, 3, 3, 3], [2, 2, 1, 1, 3, 3], [2, 2, 1, 1, 0, 3]];

const PAGINAS_8822: [[u16; 5]; 5] =
    [[64, 64, 64, 64, 1], [64, 64, 64, 64, 1], [64, 64, 0, 0, 1], [64, 64, 64, 0, 1], [64, 64, 64, 64, 1]];

const PAGINAS_8723: [[u16; 5]; 5] = [[12, 2, 2, 0, 1]; 5];

const BASE: Parametros = Parametros {
    chip: Chip::R8822b,
    nombre: "RTL8822B",
    cpu: Cpu::R3081,
    firmware: "rtw88/rtw8822b_fw.bin",
    datos: include_bytes!("../datos/rtw8822b.bin"),
    desc_tx: 48,
    desc_rx: 24,
    efuse_fisico: 1024,
    efuse_logico: 768,
    efuse_protegido: 96,
    txff: 262_144,
    rxff: 24_576,
    pagina: 128,
    paginas_reservadas: 8,
    paginas_csi: 0,
    funciones_sys: 0xdc,
    factor_potencia: 1,
    potencia_maxima: 0x3f,
    por_tasa_en_decimal: true,
    rfe_por_bits: false,
    bandas_5: true,
    cadenas: 2,
    rf_base: [0x2800, 0x2c00, 0, 0],
    rf_serie: [0xc90, 0xe90, 0, 0],
    limite_reintentos_datos: false,
    agregados_usb: 3,
    reparto: REPARTO_3081,
    paginas: PAGINAS_8822,
};

pub static TABLA: [Parametros; 8] = [
    BASE,
    Parametros {
        chip: Chip::R8822c,
        nombre: "RTL8822C",
        firmware: "rtw88/rtw8822c_fw.bin",
        datos: include_bytes!("../datos/rtw8822c.bin"),
        efuse_fisico: 512,
        efuse_protegido: 124,
        paginas_reservadas: 16,
        paginas_csi: 50,
        funciones_sys: 0xd8,
        factor_potencia: 2,
        potencia_maxima: 0x7f,
        por_tasa_en_decimal: false,
        rf_base: [0x3c00, 0x4c00, 0, 0],
        rf_serie: [0x1808, 0x4108, 0, 0],
        ..BASE
    },
    Parametros {
        chip: Chip::R8821c,
        nombre: "RTL8821C",
        firmware: "rtw88/rtw8821c_fw.bin",
        datos: include_bytes!("../datos/rtw8821c.bin"),
        efuse_fisico: 512,
        efuse_logico: 512,
        txff: 65_536,
        rxff: 16_384,
        funciones_sys: 0xd8,
        cadenas: 1,
        paginas: [[16, 16, 16, 14, 1], [16, 16, 16, 14, 1], [16, 16, 0, 0, 1], [16, 16, 16, 0, 1], [16, 16, 16, 14, 1]],
        ..BASE
    },
    Parametros {
        chip: Chip::R8723d,
        nombre: "RTL8723D",
        cpu: Cpu::I8051,
        firmware: "rtw88/rtw8723d_fw.bin",
        datos: include_bytes!("../datos/rtw8723d.bin"),
        desc_tx: 40,
        efuse_fisico: 512,
        efuse_logico: 512,
        efuse_protegido: 97,
        txff: 32_768,
        rxff: 16_384,
        funciones_sys: 0xfd,
        bandas_5: false,
        cadenas: 1,
        rf_base: [0; 4],
        rf_serie: [0x840, 0x844, 0, 0],
        limite_reintentos_datos: true,
        agregados_usb: 1,
        paginas: PAGINAS_8723,
        ..BASE
    },
    Parametros {
        chip: Chip::R8703b,
        nombre: "RTL8703B (8723CS)",
        cpu: Cpu::I8051,
        firmware: "rtw88/rtw8703b_fw.bin",
        datos: include_bytes!("../datos/rtw8703b.bin"),
        desc_tx: 40,
        efuse_fisico: 256,
        efuse_logico: 512,
        efuse_protegido: 15,
        txff: 32_768,
        rxff: 16_384,
        funciones_sys: 0xfd,
        bandas_5: false,
        cadenas: 1,
        rf_base: [0; 4],
        rf_serie: [0x840, 0x844, 0, 0],
        limite_reintentos_datos: true,
        agregados_usb: 1,
        paginas: PAGINAS_8723,
        ..BASE
    },
    Parametros {
        chip: Chip::R8812a,
        nombre: "RTL8812A",
        cpu: Cpu::I8051,
        firmware: "rtw88/rtw8812a_fw.bin",
        datos: include_bytes!("../datos/rtw8812a.bin"),
        desc_tx: 40,
        efuse_fisico: 512,
        efuse_logico: 512,
        efuse_protegido: 0,
        txff: 131_072,
        rxff: 16_128,
        pagina: 512,
        paginas_reservadas: 9,
        funciones_sys: 0xfd,
        rfe_por_bits: true,
        rf_base: [0; 4],
        rf_serie: [0xc90, 0xe90, 0, 0],
        limite_reintentos_datos: true,
        agregados_usb: 1,
        reparto: [[2, 2, 1, 1, 0, 3], [2, 2, 1, 1, 0, 3], [3, 3, 2, 2, 3, 3], [3, 2, 1, 1, 3, 3], [2, 2, 1, 1, 0, 3]],
        paginas: [[0; 5], [0; 5], [16, 0, 0, 0, 1], [16, 0, 16, 0, 1], [16, 0, 16, 0, 1]],
        ..BASE
    },
    Parametros {
        chip: Chip::R8821a,
        nombre: "RTL8821A/8811A",
        cpu: Cpu::I8051,
        firmware: "rtw88/rtw8821a_fw.bin",
        datos: include_bytes!("../datos/rtw8821a.bin"),
        desc_tx: 40,
        efuse_fisico: 512,
        efuse_logico: 512,
        efuse_protegido: 0,
        txff: 65_536,
        rxff: 16_128,
        pagina: 256,
        funciones_sys: 0xfd,
        rfe_por_bits: true,
        cadenas: 1,
        rf_base: [0; 4],
        rf_serie: [0xc90, 0xe90, 0, 0],
        limite_reintentos_datos: true,
        agregados_usb: 6,
        reparto: [[2, 2, 1, 1, 0, 3], [2, 2, 1, 1, 0, 3], [3, 3, 2, 2, 3, 3], [3, 2, 1, 1, 3, 3], [2, 2, 1, 1, 0, 3]],
        paginas: [[0; 5], [0; 5], [8, 0, 0, 0, 1], [8, 0, 8, 0, 1], [8, 0, 8, 4, 1]],
        ..BASE
    },
    Parametros {
        chip: Chip::R8814a,
        nombre: "RTL8814A",
        firmware: "rtw88/rtw8814a_fw.bin",
        datos: include_bytes!("../datos/rtw8814a.bin"),
        desc_tx: 40,
        efuse_logico: 512,
        efuse_protegido: 0,
        txff: (2048 - 10) * 128,
        rxff: 23_552,
        cadenas: 4,
        rf_base: [0x2800, 0x2c00, 0x3800, 0x3c00],
        rf_serie: [0xc90, 0xe90, 0x1890, 0x1a90],
        reparto: [[2, 2, 1, 1, 0, 3], [3, 2, 1, 1, 3, 3], [3, 3, 2, 2, 3, 3], [3, 2, 1, 1, 3, 3], [3, 2, 1, 1, 3, 3]],
        paginas: [[0; 5], [32, 32, 32, 32, 0], [32, 32, 32, 32, 0], [32, 32, 32, 32, 0], [32, 32, 32, 32, 0]],
        ..BASE
    },
];

impl Chip {
    pub fn parametros(self) -> &'static Parametros {
        TABLA.iter().find(|p| p.chip == self).unwrap_or(&TABLA[0])
    }

    /// Los chips de los que este controlador sabe programar la radio. De los
    /// demás solo se reconoce el aparato.
    pub fn radio_escrita(self) -> bool {
        matches!(self, Chip::R8822b | Chip::R8822c | Chip::R8821c | Chip::R8723d | Chip::R8703b)
    }
}

impl Parametros {
    pub fn contenedor(&self) -> Option<Contenedor<'static>> {
        Contenedor::nuevo(self.datos)
    }
}

/// Lo que va en `Regla::dato`.
pub fn de_dato(dato: u64) -> Option<Chip> {
    TABLA.get(usize::try_from(dato).ok()?).map(|p| p.chip)
}
