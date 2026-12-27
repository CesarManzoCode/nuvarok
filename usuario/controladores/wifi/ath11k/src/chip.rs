//! Lo que distingue a cada chip de ath11k: carpeta del firmware, registros,
//! motores de copia, lo que se le dice al firmware y el formato de lo que
//! recibe.

use qualcomm_wifi::ce_srng::RegistrosCe;
use qualcomm_wifi::wmi::Perfil;

pub const VENDEDOR: u16 = 0x17cb;
pub const QCA6390: u16 = 0x1101;
pub const WCN6855: u16 = 0x1103;
pub const QCN9074: u16 = 0x1104;

/// Bases del MAC y los datos.
pub const UMAC_WBM: u32 = 0x00a3_4000;
pub const UMAC_REO: u32 = 0x00a3_8000;
pub const UMAC_TCL: u32 = 0x00a4_4000;

/// Registros de los anillos del camino de datos, desde la base de su bloque.
/// Las parejas son `(base, cabeza)`.
pub struct Anillos {
    pub tcl: (u32, u32),
    pub tcl_orden: (u32, u32),
    pub tcl_estado: (u32, u32),
    pub reo: (u32, u32),
    pub excepcion: (u32, u32),
    pub reinyectar: (u32, u32),
    pub reo_orden: (u32, u32),
    pub reo_estado: (u32, u32),
    pub enlaces: (u32, u32),
    pub devolver: (u32, u32),
    pub hechos: (u32, u32),
    pub liberados: (u32, u32),
    /// Umbrales de edad del reordenador.
    pub edad: u32,
    /// Registro general del reordenador con el anillo de fragmentos; 0 si va en
    /// el primero.
    pub fragmentos: u32,
}

/// Dónde está cada dato en el descriptor que el chip pone delante de cada trama.
pub struct Descriptor {
    pub largo: usize,
    /// Palabra de `msdu_end` y los bits del relleno que sigue al descriptor.
    pub fin: usize,
    pub relleno: u32,
    /// `attention`: errores y estado del descifrado.
    pub atencion: usize,
    /// `msdu_start`: largo, decapsulado y frecuencia.
    pub inicio: usize,
    /// `mpdu_start`: si el tipo de cifrado vale y cuál es.
    pub cifrado_vale: (usize, u32),
    pub cifrado: (usize, u32),
}

pub struct Chip {
    pub nombre: &'static str,
    pub carpeta: &'static str,
    pub anillos: Anillos,
    pub ce: [RegistrosCe; 6],
    /// Entradas de `(salida, entrada)` de cada motor.
    pub motores: [(u32, u32); 6],
    pub perfil: Perfil,
    /// Quién devuelve los búferes de recepción.
    pub rbm_rx: u32,
    pub descriptor: Descriptor,
    /// Lo que se le dice al firmware por QMI.
    pub instancia: u32,
    pub modo_memoria: u8,
    pub plataforma: u8,
    pub direccion_bdf: u64,
    pub largo_placa: usize,
    /// Canales, elementos y plazo del MHI.
    pub mhi: (u32, usize, u32),
    /// Registros del PHY de PCIe que hay que ajustar al encender; 0 si ninguno.
    pub phy_reloj: u32,
    pub phy_deteccion: u32,
    pub ventanas_fijas: bool,
    /// Los anillos de la recepción del MAC que solo mira el firmware.
    pub mac_propios: bool,
    /// Radios que anuncia el equipo al firmware a la vez.
    pub un_radio: bool,
    /// El firmware lleva el ahorro completo del chip en reposo.
    pub reposo: bool,
    /// El firmware busca la base regulatoria en `regdb.bin`.
    pub base_regulatoria: bool,
    /// Una estación busca al punto por el índice que da el alta del par.
    pub busqueda_por_indice: bool,
    /// El firmware usa créditos en el extremo de WMI.
    pub creditos: bool,
}

const fn ce(origen: u32, destino: u32) -> RegistrosCe {
    RegistrosCe { origen, destino }
}

const fn motores_desde(base: u32) -> [RegistrosCe; 6] {
    [
        ce(base, base + 0x1000),
        ce(base + 0x2000, base + 0x3000),
        ce(base + 0x4000, base + 0x5000),
        ce(base + 0x6000, base + 0x7000),
        ce(base + 0x8000, base + 0x9000),
        ce(base + 0xa000, base + 0xb000),
    ]
}

const MOTORES: [(u32, u32); 6] = [(16, 0), (0, 512), (0, 512), (32, 0), (512, 0), (0, 512)];

const DESCRIPTOR_8074: Descriptor = Descriptor {
    largo: 384,
    fin: 24,
    relleno: 0x0c00_0000,
    atencion: 80,
    inicio: 96,
    cifrado_vale: (140, 0x200),
    cifrado: (144, 0x3c),
};

pub static CHIP_QCA6390: Chip = Chip {
    nombre: "QCA6390 hw2.0",
    carpeta: "ath11k/QCA6390/hw2.0",
    anillos: Anillos {
        tcl: (0x684, 0x2000),
        tcl_orden: (0x78c, 0x2018),
        tcl_estado: (0x894, 0x2030),
        reo: (0x244, 0x3030),
        excepcion: (0x3a4, 0x3050),
        reinyectar: (0x1ec, 0x3028),
        reo_orden: (0x194, 0x3020),
        reo_estado: (0x4ac, 0x3068),
        enlaces: (0x860, 0x30b0),
        devolver: (0x1d8, 0x3018),
        hechos: (0x910, 0x30c0),
        liberados: (0x910 + 3 * (0x968 - 0x910), 0x30c0 + 3 * 8),
        edad: 0x50c,
        fragmentos: 0,
    },
    ce: motores_desde(0x00a0_0000),
    motores: MOTORES,
    perfil: Perfil::Portatil,
    rbm_rx: 4,
    descriptor: DESCRIPTOR_8074,
    instancia: 0x01,
    modo_memoria: 0,
    plataforma: 0x1e,
    direccion_bdf: 0x4b0c_0000,
    largo_placa: 256 * 1024,
    mhi: (128, 64, 2000),
    phy_reloj: 0x01e0_c0ac,
    phy_deteccion: 0x01e0_c628,
    ventanas_fijas: false,
    mac_propios: true,
    un_radio: true,
    reposo: true,
    base_regulatoria: false,
    busqueda_por_indice: false,
    creditos: true,
};

pub static CHIP_WCN6855_20: Chip = Chip { carpeta: "ath11k/WCN6855/hw2.0", ..wcn6855("WCN6855 hw2.0") };
pub static CHIP_WCN6855_21: Chip = Chip { carpeta: "ath11k/WCN6855/hw2.1", ..wcn6855("WCN6855 hw2.1") };
/// Los mismos WCN6855 hw2.1 con su propio firmware.
pub static CHIP_QCA2066: Chip = Chip { carpeta: "ath11k/QCA2066/hw2.1", ..wcn6855("QCA2066 hw2.1") };
pub static CHIP_QCA6698AQ: Chip = Chip { carpeta: "ath11k/QCA6698AQ/hw2.1", ..wcn6855("QCA6698AQ hw2.1") };

const fn wcn6855(nombre: &'static str) -> Chip {
    Chip {
        nombre,
        carpeta: "",
        anillos: Anillos {
            tcl: (0x690, 0x2000),
            tcl_orden: (0x798, 0x2018),
            tcl_estado: (0x8a0, 0x2030),
            reo: (0x244, 0x3030),
            excepcion: (0x454, 0x3060),
            reinyectar: (0x1ec, 0x3028),
            reo_orden: (0x194, 0x3020),
            reo_estado: (0x55c, 0x3078),
            enlaces: (0x870, 0x30b0),
            devolver: (0x1e8, 0x3018),
            hechos: (0x920, 0x30c0),
            liberados: (0x920 + 3 * (0x978 - 0x920), 0x30c0 + 3 * 8),
            edad: 0x5bc,
            fragmentos: 0x630,
        },
        ce: motores_desde(0x01b8_0000),
        motores: MOTORES,
        perfil: Perfil::Portatil,
        rbm_rx: 4,
        descriptor: Descriptor {
            largo: 392,
            fin: 44,
            relleno: 0x0c00_0000,
            atencion: 88,
            inicio: 104,
            cifrado_vale: (188, 0x200),
            cifrado: (172, 0x3c),
        },
        instancia: 0x01,
        modo_memoria: 0,
        plataforma: 0x1e,
        direccion_bdf: 0x4b0c_0000,
        largo_placa: 256 * 1024,
        mhi: (128, 64, 2000),
        phy_reloj: 0,
        phy_deteccion: 0,
        ventanas_fijas: false,
        mac_propios: true,
        un_radio: true,
        reposo: true,
        base_regulatoria: true,
        busqueda_por_indice: false,
        creditos: true,
    }
}

pub static CHIP_QCN9074: Chip = Chip {
    nombre: "QCN9074 hw1.0",
    carpeta: "ath11k/QCN9074/hw1.0",
    anillos: Anillos {
        tcl: (0x4f0, 0x2000),
        tcl_orden: (0x5f8, 0x2018),
        tcl_estado: (0x700, 0x2030),
        reo: (0x29c, 0x3038),
        excepcion: (0x3fc, 0x3058),
        reinyectar: (0x1ec, 0x3028),
        reo_orden: (0x194, 0x3020),
        reo_estado: (0x504, 0x3070),
        enlaces: (0x874, 0x30b0),
        devolver: (0x1ec, 0x3018),
        hechos: (0x924, 0x30c0),
        liberados: (0x924 + 3 * (0x97c - 0x924), 0x30c0 + 3 * 8),
        edad: 0x564,
        fragmentos: 0,
    },
    ce: motores_desde(0x01b8_0000),
    motores: [(16, 0), (0, 512), (0, 32), (32, 0), (512, 0), (0, 512)],
    perfil: Perfil::Punto,
    rbm_rx: 6,
    descriptor: Descriptor {
        largo: 384,
        // La palabra útil es de 16 bits en el byte 46.
        fin: 44,
        relleno: 0x0c00 << 16,
        atencion: 80,
        inicio: 96,
        cifrado_vale: (180, 0x200),
        cifrado: (164, 0x3c),
    },
    instancia: 0x07,
    modo_memoria: 2,
    plataforma: 0x10,
    direccion_bdf: 0,
    largo_placa: 256 * 1024,
    mhi: (30, 32, 10000),
    phy_reloj: 0x01e0_e0a8,
    phy_deteccion: 0x01e0_f45c,
    ventanas_fijas: true,
    mac_propios: false,
    un_radio: false,
    reposo: false,
    base_regulatoria: false,
    busqueda_por_indice: true,
    creditos: false,
};

/// Lo que el firmware espera de sus motores de copia: `(motor, sentido,
/// entradas, bytes, banderas)`; sentido 1 entra al equipo, 2 sale, 3 ambos.
pub const MOTORES_FW: &[[u32; 5]] = &[
    [0, 2, 32, 2048, 0],
    [1, 1, 32, 2048, 0],
    [2, 1, 32, 2048, 0],
    [3, 2, 32, 2048, 0],
    [4, 2, 256, 256, 8],
    [5, 1, 32, 2048, 0],
    [6, 3, 32, 16384, 0],
    [7, 4, 0, 0, 8],
    [8, 3, 32, 16384, 0],
];

/// `(servicio, sentido, motor)` de los QCA6390 y WCN6855.
pub const SERVICIOS_PORTATIL: &[[u32; 3]] = &[
    [0x104, 2, 3],
    [0x104, 1, 2],
    [0x102, 2, 3],
    [0x102, 1, 2],
    [0x101, 2, 3],
    [0x101, 1, 2],
    [0x103, 2, 3],
    [0x103, 1, 2],
    [0x100, 2, 3],
    [0x100, 1, 2],
    [0x001, 2, 0],
    [0x001, 1, 2],
    [0x300, 2, 4],
    [0x300, 1, 1],
];

/// Los del QCN9074.
pub const SERVICIOS_PUNTO: &[[u32; 3]] = &[
    [0x104, 2, 3],
    [0x104, 1, 2],
    [0x102, 2, 3],
    [0x102, 1, 2],
    [0x101, 2, 3],
    [0x101, 1, 2],
    [0x103, 2, 3],
    [0x103, 1, 2],
    [0x100, 2, 3],
    [0x100, 1, 2],
    [0x001, 2, 0],
    [0x001, 1, 1],
    [0xfe00, 2, 0],
    [0xfe00, 1, 1],
    [0x300, 2, 4],
    [0x300, 1, 1],
    [0x600, 1, 5],
];
