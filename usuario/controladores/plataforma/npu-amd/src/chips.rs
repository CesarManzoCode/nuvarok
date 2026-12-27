//! Lo que cambia entre NPU: dónde está cada registro (BAR y desplazamiento),
//! relojes, ajustes de arranque y versiones de protocolo admitidas.

/// Un registro: BAR y desplazamiento dentro de él.
#[derive(Clone, Copy)]
pub struct Reg {
    pub bar: u32,
    pub en: usize,
}

const fn reg(bar: u32, direccion: u32, base: u32) -> Reg {
    Reg { bar, en: (direccion - base) as usize }
}

pub struct RegistrosPsp {
    /// Orden y tres argumentos.
    pub entradas: [Reg; 4],
    pub timbre: Reg,
    pub estado: Reg,
    pub respuesta: Reg,
    pub modo_espera: Reg,
}

pub struct RegistrosSmu {
    pub orden: Reg,
    pub argumento: Reg,
    pub timbre: Reg,
    pub respuesta: Reg,
    pub salida: Reg,
    /// Antes de pedir hay que esperar a que el timbre quede libre.
    pub espera_timbre: bool,
}

/// Un ajuste de arranque del firmware.
#[derive(Clone, Copy)]
pub struct Ajuste {
    pub tipo: u32,
    pub valor: u64,
    /// Solo si el firmware no trae interrupción de trabajos (`INTERRUMPIR`).
    pub sin_interrupcion: bool,
}

const fn ajuste(tipo: u32, valor: u64) -> Ajuste {
    Ajuste { tipo, valor, sin_interrupcion: false }
}

/// Protocolo mayor y menor mínimo, con lo que trae.
pub type Protocolo = (u32, u32, u32);

pub const ORDEN_NPU: u32 = 1 << 0;
pub const INTERRUMPIR: u32 = 1 << 1;
pub const SOLO_TEMPORAL: u32 = 1 << 2;
pub const PROPIEDADES: u32 = 1 << 3;
const TODO: u32 = ORDEN_NPU | INTERRUMPIR | SOLO_TEMPORAL | PROPIEDADES;

pub struct Chip {
    pub nombre: &'static str,
    pub arquitectura: &'static str,
    pub firmware: [&'static str; 2],
    /// Primera columna que puede llevar un contexto.
    pub primera_columna: u32,
    /// El comienzo de una partición es múltiplo de su ancho.
    pub alinea_columnas: bool,
    pub contextos: u32,
    /// (reloj del MPNPU, reloj de las columnas) en MHz, por nivel.
    pub relojes: &'static [(u32, u32)],
    /// Los relojes se piden por nivel y no en MHz.
    pub por_niveles: bool,
    pub bar_buzon: u32,
    pub bar_sram: u32,
    /// Direcciones que el firmware usa para lo que está en esos BAR.
    pub base_buzon: u32,
    pub base_sram: u32,
    /// En el SRAM: la palabra que el firmware pone al estar vivo.
    pub vivo: usize,
    pub psp: RegistrosPsp,
    pub smu: RegistrosSmu,
    pub arranque: &'static [Ajuste],
    pub ahorro_reloj: &'static [u32],
    pub protocolos: &'static [Protocolo],
}

const RELOJES_NPU1: &[(u32, u32)] =
    &[(400, 800), (600, 1024), (600, 1024), (600, 1024), (600, 1024), (720, 1309), (720, 1309), (847, 1600)];
const RELOJES_NPU4: &[(u32, u32)] =
    &[(396, 792), (600, 1056), (792, 1152), (975, 1267), (975, 1267), (1056, 1408), (1152, 1584), (1267, 1800)];

const ARRANQUE_NPU4: &[Ajuste] =
    &[ajuste(5, 1), ajuste(10, 1), Ajuste { tipo: 14, valor: 0, sin_interrupcion: true }];
const PROTOCOLOS_NPU4: &[Protocolo] = &[
    (6, 12, INTERRUMPIR | SOLO_TEMPORAL),
    (6, 15, ORDEN_NPU | INTERRUMPIR | SOLO_TEMPORAL | PROPIEDADES),
    (7, 0, TODO),
];

/// Phoenix y Hawk Point (1022:1502).
pub static NPU1: Chip = {
    const APERTURA0: u32 = 0x300_0000;
    const APERTURA1: u32 = 0x308_0000;
    const APERTURA2: u32 = 0x30C_0000;
    Chip {
        nombre: "Phoenix",
        arquitectura: "aie2",
        firmware: ["amdnpu/1502_00/npu_7.sbin", "amdnpu/1502_00/npu.sbin"],
        primera_columna: 1,
        alinea_columnas: false,
        contextos: 6,
        relojes: RELOJES_NPU1,
        por_niveles: false,
        bar_buzon: 4,
        bar_sram: 2,
        base_buzon: APERTURA2,
        base_sram: APERTURA1,
        vivo: (0x30B_F000 - APERTURA1) as usize,
        psp: RegistrosPsp {
            entradas: [
                reg(0, 0x301_00A0, APERTURA0),
                reg(0, 0x301_00A4, APERTURA0),
                reg(0, 0x301_00A8, APERTURA0),
                reg(0, 0x301_00BC, APERTURA0),
            ],
            timbre: reg(0, 0x301_0090, APERTURA0),
            estado: reg(0, 0x301_00A0, APERTURA0),
            respuesta: reg(0, 0x301_00A4, APERTURA0),
            modo_espera: reg(0, 0x301_0034, APERTURA0),
        },
        smu: RegistrosSmu {
            orden: reg(0, 0x301_00AC, APERTURA0),
            argumento: reg(0, 0x301_00B4, APERTURA0),
            timbre: reg(0, 0x301_0094, APERTURA0),
            respuesta: reg(0, 0x301_00B0, APERTURA0),
            salida: reg(0, 0x301_00B4, APERTURA0),
            espera_timbre: true,
        },
        arranque: &[ajuste(2, 1), ajuste(4, 1)],
        ahorro_reloj: &[1],
        protocolos: &[(5, 7, 0), (5, 8, ORDEN_NPU)],
    }
};

const fn de_la_familia_4(
    nombre: &'static str,
    firmware: [&'static str; 2],
    vivo: u32,
) -> Chip {
    const APERTURA0: u32 = 0x300_0000;
    const APERTURA1: u32 = 0x360_0000;
    const APERTURA3: u32 = 0x381_0000;
    const APERTURA4: u32 = 0x3B1_0000;
    Chip {
        nombre,
        arquitectura: "aie2p",
        firmware,
        primera_columna: 0,
        alinea_columnas: true,
        contextos: 16,
        relojes: RELOJES_NPU4,
        por_niveles: true,
        bar_buzon: 0,
        bar_sram: 2,
        base_buzon: APERTURA0,
        base_sram: APERTURA1,
        vivo: (vivo - APERTURA1) as usize,
        psp: RegistrosPsp {
            entradas: [
                reg(4, 0x381_0AEC, APERTURA3),
                reg(0, 0x301_0078, APERTURA0),
                reg(0, 0x301_007C, APERTURA0),
                reg(0, 0x301_0090, APERTURA0),
            ],
            timbre: reg(4, 0x381_0A24, APERTURA3),
            estado: reg(4, 0x381_0AEC, APERTURA3),
            respuesta: reg(0, 0x301_0078, APERTURA0),
            modo_espera: reg(0, 0x301_003C, APERTURA0),
        },
        smu: RegistrosSmu {
            orden: reg(5, 0x3B1_0900, APERTURA4),
            argumento: reg(5, 0x3B1_09F0, APERTURA4),
            timbre: reg(5, APERTURA4, APERTURA4),
            respuesta: reg(5, 0x3B1_09F4, APERTURA4),
            salida: reg(5, 0x3B1_09F0, APERTURA4),
            espera_timbre: false,
        },
        arranque: ARRANQUE_NPU4,
        ahorro_reloj: &[1, 2, 3, 4],
        protocolos: PROTOCOLOS_NPU4,
    }
}

/// Strix (1022:17f0, revisión 0x10).
pub static NPU4: Chip =
    de_la_familia_4("Strix", ["amdnpu/17f0_10/npu_7.sbin", "amdnpu/17f0_10/npu.sbin"], 0x361_E000);
/// Strix Halo (revisión 0x11).
pub static NPU5: Chip =
    de_la_familia_4("Strix Halo", ["amdnpu/17f0_11/npu_7.sbin", "amdnpu/17f0_11/npu.sbin"], 0x361_E000);
/// Krackan (revisión 0x20): usa el firmware de Strix.
pub static NPU6: Chip =
    de_la_familia_4("Krackan", ["amdnpu/17f0_10/npu_7.sbin", "amdnpu/17f0_10/npu.sbin"], 0x361_E000);
