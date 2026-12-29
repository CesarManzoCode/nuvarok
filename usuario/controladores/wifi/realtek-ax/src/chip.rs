//! Lo que distingue a cada chip 802.11ax y 802.11be: firmware, memoria de
//! fábrica y reparto de los búferes mientras se carga el firmware.

/// El dato de las reglas del 8922D de una palabra (PCI 0x892d y 0x882d).
pub const DATO_8922DS: u64 = 7;
/// El del 8922AE-VS (PCI 0x892b): un 8922A sin 4096-QAM.
pub const DATO_8922VS: u64 = 8;

/// Los chips que se reconocen; el número es el dato de sus reglas.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Chip {
    R8852a,
    R8852b,
    R8852bt,
    R8852c,
    R8851b,
    R8922a,
    R8922d,
}

impl Chip {
    pub fn de_dato(d: u64) -> Option<Chip> {
        Some(match d {
            0 => Chip::R8852a,
            1 => Chip::R8852b,
            2 => Chip::R8852bt,
            3 => Chip::R8852c,
            4 => Chip::R8851b,
            5 | DATO_8922VS => Chip::R8922a,
            // El 7 es la variante del 8922D con otro firmware.
            6 | DATO_8922DS => Chip::R8922d,
            _ => return None,
        })
    }

    /// Los de 802.11be tienen otro MAC y otra carga de firmware.
    pub fn es_be(self) -> bool {
        matches!(self, Chip::R8922a | Chip::R8922d)
    }

    /// El mayor ancho de canal que se sabe poner: 2 es 80 MHz y 3, 160.
    pub fn ancho_maximo(self) -> u8 {
        if matches!(self, Chip::R8852c | Chip::R8922a) { 3 } else { 2 }
    }

    pub fn parametros(self) -> &'static Parametros {
        match self {
            Chip::R8852a => &R8852A,
            Chip::R8852b => &R8852B,
            Chip::R8852bt => &R8852BT,
            Chip::R8852c => &R8852C,
            Chip::R8851b => &R8851B,
            Chip::R8922a => &R8922A,
            Chip::R8922d => &R8922D,
        }
    }
}

/// Páginas de los dos motores de búfer (WDE y PLE) y cuotas de la memoria de
/// paquetes mientras se carga el firmware.
pub struct RepartoCarga {
    /// (páginas enlazadas, sueltas) de 64 bytes.
    pub wde: (u16, u16),
    /// (enlazadas, sueltas) de 128 bytes.
    pub ple: (u16, u16),
    /// Mínimo y máximo de cada cuota PLE, en el orden de sus registros.
    pub ple_min: [u16; 12],
    pub ple_max: [u16; 12],
    /// Cuota del procesador en WDE, tomada del reparto de trabajo.
    pub wde_wcpu: u16,
}

pub struct Parametros {
    pub chip: Chip,
    pub nombre: &'static str,
    /// Archivos de firmware, del formato más nuevo al más viejo.
    pub firmware: &'static [&'static str],
    pub efuse_fisico: usize,
    pub efuse_logico: usize,
    pub efuse_seguro: usize,
    /// Bytes de la parte analógica de la memoria de fábrica (0 si no hay).
    pub dav_fisico: usize,
    pub dav_logico: usize,
    pub phycap_dir: usize,
    pub phycap_largo: usize,
    /// El descriptor de las órdenes es el corto de recepción (16 bytes) y no el
    /// de envío (24 bytes).
    pub orden_corta: bool,
    pub carga: Option<RepartoCarga>,
}

/// La cuota PLE de carga de casi todos: solo C2H y H2C.
const CUOTA_13: [u16; 12] = [0, 0, 16, 48, 0, 0, 0, 0, 0, 0, 0, 0];

static R8852A: Parametros = Parametros {
    chip: Chip::R8852a,
    nombre: "RTL8852A",
    firmware: &["rtw89/rtw8852a_fw-1.bin", "rtw89/rtw8852a_fw.bin"],
    efuse_fisico: 1216,
    efuse_logico: 1536,
    efuse_seguro: 4,
    dav_fisico: 0,
    dav_logico: 0,
    phycap_dir: 0x580,
    phycap_largo: 128,
    orden_corta: false,
    carga: Some(RepartoCarga { wde: (0, 4096), ple: (64, 1472), ple_min: CUOTA_13, ple_max: CUOTA_13, wde_wcpu: 196 }),
};

static R8852B: Parametros = Parametros {
    chip: Chip::R8852b,
    nombre: "RTL8852B",
    firmware: &["rtw89/rtw8852b_fw-2.bin", "rtw89/rtw8852b_fw-1.bin", "rtw89/rtw8852b_fw.bin"],
    efuse_fisico: 1216,
    efuse_logico: 2048,
    efuse_seguro: 4,
    dav_fisico: 96,
    dav_logico: 16,
    phycap_dir: 0x580,
    phycap_largo: 128,
    orden_corta: false,
    carga: Some(RepartoCarga { wde: (0, 1024), ple: (64, 960), ple_min: CUOTA_13, ple_max: CUOTA_13, wde_wcpu: 48 }),
};

static R8852BT: Parametros = Parametros {
    chip: Chip::R8852bt,
    nombre: "RTL8852BT",
    firmware: &["rtw89/rtw8852bt_fw-1.bin", "rtw89/rtw8852bt_fw.bin"],
    efuse_fisico: 1216,
    efuse_logico: 2048,
    efuse_seguro: 4,
    dav_fisico: 96,
    dav_logico: 16,
    phycap_dir: 0x580,
    phycap_largo: 128,
    orden_corta: false,
    carga: Some(RepartoCarga { wde: (0, 4096), ple: (64, 1472), ple_min: CUOTA_13, ple_max: CUOTA_13, wde_wcpu: 48 }),
};

static R8852C: Parametros = Parametros {
    chip: Chip::R8852c,
    nombre: "RTL8852C",
    firmware: &["rtw89/rtw8852c_fw-2.bin", "rtw89/rtw8852c_fw-1.bin", "rtw89/rtw8852c_fw.bin"],
    efuse_fisico: 1216,
    efuse_logico: 2048,
    efuse_seguro: 4,
    dav_fisico: 96,
    dav_logico: 16,
    phycap_dir: 0x590,
    phycap_largo: 0x60,
    orden_corta: true,
    carga: Some(RepartoCarga {
        wde: (0, 2048),
        ple: (2544, 16),
        ple_min: [0, 0, 16, 256, 0, 0, 0, 0, 0, 0, 0, 0],
        ple_max: [0, 0, 32, 256, 0, 0, 0, 0, 0, 0, 0, 0],
        wde_wcpu: 60,
    }),
};

static R8851B: Parametros = Parametros {
    chip: Chip::R8851b,
    nombre: "RTL8851B",
    firmware: &["rtw89/rtw8851b_fw-1.bin", "rtw89/rtw8851b_fw.bin"],
    efuse_fisico: 1216,
    efuse_logico: 2048,
    efuse_seguro: 4,
    dav_fisico: 0,
    dav_logico: 0,
    phycap_dir: 0x580,
    phycap_largo: 128,
    orden_corta: false,
    carga: Some(RepartoCarga { wde: (0, 1024), ple: (64, 960), ple_min: CUOTA_13, ple_max: CUOTA_13, wde_wcpu: 48 }),
};

static R8922A: Parametros = Parametros {
    chip: Chip::R8922a,
    nombre: "RTL8922A",
    firmware: &[
        "rtw89/rtw8922a_fw-4.bin",
        "rtw89/rtw8922a_fw-3.bin",
        "rtw89/rtw8922a_fw-2.bin",
        "rtw89/rtw8922a_fw-1.bin",
        "rtw89/rtw8922a_fw.bin",
    ],
    efuse_fisico: 0x1300,
    efuse_logico: 0x70000,
    efuse_seguro: 4,
    dav_fisico: 0,
    dav_logico: 0,
    phycap_dir: 0x1700,
    phycap_largo: 0x38,
    orden_corta: true,
    carga: None,
};

static R8922D: Parametros = Parametros {
    chip: Chip::R8922d,
    nombre: "RTL8922D",
    firmware: &["rtw89/rtw8922d_fw-1.bin", "rtw89/rtw8922d_fw.bin"],
    efuse_fisico: 0x1300,
    efuse_logico: 0x70000,
    efuse_seguro: 4,
    dav_fisico: 0,
    dav_logico: 0,
    phycap_dir: 0x1700,
    phycap_largo: 0x60,
    orden_corta: true,
    carga: None,
};
