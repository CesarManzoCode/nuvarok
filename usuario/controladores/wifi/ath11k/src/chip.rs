//! Lo que distingue a cada chip de ath11k: carpeta del firmware, registros,
//! motores de copia, lo que se le dice al firmware y el formato de lo que
//! recibe.

use alloc::boxed::Box;

use controlador::Fallo;
use controlador::pci::Dma;
use qualcomm_wifi::ce_srng::RegistrosCe;
use qualcomm_wifi::pcie;
use qualcomm_wifi::radio_srng::{Calibracion, Datos, Equipo, Hardware};
use qualcomm_wifi::srng::{ENLACES_LIBRES, Punteros, Ventana};
use qualcomm_wifi::wmi::{Generacion, Perfil};

use crate::dp::Dp;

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
    /// `mpdu_start`: el índice de la clave en sus dos bits bajos.
    pub clave: usize,
}

pub struct Chip {
    /// Lo que necesita la radio común.
    pub equipo: Equipo,
    pub anillos: Anillos,
    /// Quién devuelve los búferes de recepción.
    pub rbm_rx: u32,
    pub descriptor: Descriptor,
    /// Registros del PHY de PCIe que hay que ajustar al encender; 0 si ninguno.
    pub phy_reloj: u32,
    pub phy_deteccion: u32,
    /// Los anillos de la recepción del MAC que solo mira el firmware.
    pub mac_propios: bool,
    /// Una estación busca al punto por el índice que da el alta del par.
    pub busqueda_por_indice: bool,
}

impl Hardware for Chip {
    fn equipo(&'static self) -> &'static Equipo {
        &self.equipo
    }

    fn reiniciar(&self, v: &mut Ventana, encender: bool) -> Result<(), Fallo> {
        // Reinicio en caliente, igual en todos; los ajustes del PHY, por chip.
        let d = self.phy_deteccion;
        let ajustes = [(self.phy_reloj, 0x10, u32::MAX), (d, 0x02, 0xff), (d + 0x4, 0x52, 0xff), (d + 0xc, 0xff, 0xff)];
        let phy: &[(u32, u32, u32)] = if self.phy_reloj != 0 { &ajustes } else { &[] };
        pcie::reiniciar(v, 0x01e4_02bc, encender, phy)
    }

    fn datos(&'static self, dma: &Dma, v: &mut Ventana, p: &Punteros, msi: (u64, u32)) -> Result<Box<dyn Datos>, Fallo> {
        Ok(Box::new(Dp::nuevo(dma, v, p, self, msi)?))
    }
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

const CE_6390: [RegistrosCe; 6] = motores_desde(0x00a0_0000);
const CE_DEMAS: [RegistrosCe; 6] = motores_desde(0x01b8_0000);

const MOTORES: [(u32, u32); 6] = [(16, 0), (0, 512), (0, 512), (32, 0), (512, 0), (0, 512)];
const MOTORES_9074: [(u32, u32); 6] = [(16, 0), (0, 512), (0, 32), (32, 0), (512, 0), (0, 512)];

const DESCRIPTOR_8074: Descriptor = Descriptor {
    largo: 384,
    fin: 24,
    relleno: 0x0c00_0000,
    atencion: 80,
    inicio: 96,
    cifrado_vale: (140, 0x200),
    cifrado: (144, 0x3c),
    clave: 180,
};

/// Lo que es igual en todos los ath11k de este módulo.
const fn equipo(nombre: &'static str, carpeta: &'static str) -> Equipo {
    Equipo {
        nombre,
        carpeta,
        marca_firmware: "QCOM-ATH11K-FW",
        marca_placa: "QCA-ATH11K-BOARD",
        generacion: Generacion::He,
        perfil: Perfil::Portatil,
        ce: &CE_DEMAS,
        ids_ce: (32, 56, 80),
        primer_lmac: 128,
        anillo_enlaces: ENLACES_LIBRES,
        motores: &MOTORES,
        ce_llegadas: &[1, 2, 5],
        ce_wmi: 3,
        ce_htt: 4,
        ce_sin_aviso: &[4],
        instancia: 0x01,
        modo_memoria: 0,
        plataforma: 0x1e,
        funciones: 0,
        direccion_bdf: 0x4b0c_0000,
        presta_caldb: false,
        calibracion: Calibracion::ConPlacaBinaria,
        metadatos_v2: false,
        largo_placa: 256 * 1024,
        aviso_listo: &[0x21, 0x38],
        ini: true,
        motores_fw: MOTORES_FW,
        servicios: SERVICIOS_PORTATIL,
        preguntar_phy: false,
        pares_mlo: 0,
        monitor: false,
        mhi: (128, 64, 2000),
        ventanas_fijas: false,
        un_radio: true,
        dos_bandas: true,
        reposo: true,
        base_regulatoria: false,
        pais_actual: true,
        creditos: true,
    }
}

pub static CHIP_QCA6390: Chip = Chip {
    equipo: Equipo { ce: &CE_6390, ..equipo("QCA6390 hw2.0", "ath11k/QCA6390/hw2.0") },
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
    rbm_rx: 4,
    descriptor: DESCRIPTOR_8074,
    phy_reloj: 0x01e0_c0ac,
    phy_deteccion: 0x01e0_c628,
    mac_propios: true,
    busqueda_por_indice: false,
};

const fn wcn6855(nombre: &'static str, carpeta: &'static str) -> Chip {
    Chip {
        equipo: Equipo { base_regulatoria: true, ..equipo(nombre, carpeta) },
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
        rbm_rx: 4,
        descriptor: Descriptor {
            largo: 392,
            fin: 44,
            relleno: 0x0c00_0000,
            atencion: 88,
            inicio: 104,
            cifrado_vale: (188, 0x200),
            cifrado: (172, 0x3c),
            clave: 192,
        },
        phy_reloj: 0,
        phy_deteccion: 0,
        mac_propios: true,
        busqueda_por_indice: false,
    }
}

pub static CHIP_WCN6855_20: Chip = wcn6855("WCN6855 hw2.0", "ath11k/WCN6855/hw2.0");
pub static CHIP_WCN6855_21: Chip = wcn6855("WCN6855 hw2.1", "ath11k/WCN6855/hw2.1");
/// Los mismos WCN6855 hw2.1 con su propio firmware.
pub static CHIP_QCA2066: Chip = wcn6855("QCA2066 hw2.1", "ath11k/QCA2066/hw2.1");
pub static CHIP_QCA6698AQ: Chip = wcn6855("QCA6698AQ hw2.1", "ath11k/QCA6698AQ/hw2.1");

pub static CHIP_QCN9074: Chip = Chip {
    equipo: Equipo {
        perfil: Perfil::Punto,
        motores: &MOTORES_9074,
        instancia: 0x07,
        modo_memoria: 2,
        plataforma: 0x10,
        direccion_bdf: 0,
        ini: false,
        servicios: SERVICIOS_PUNTO,
        mhi: (30, 32, 10000),
        ventanas_fijas: true,
        un_radio: false,
        dos_bandas: false,
        reposo: false,
        pais_actual: false,
        creditos: false,
        monitor: true,
        ..equipo("QCN9074 hw1.0", "ath11k/QCN9074/hw1.0")
    },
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
        clave: 184,
    },
    phy_reloj: 0x01e0_e0a8,
    phy_deteccion: 0x01e0_f45c,
    mac_propios: false,
    busqueda_por_indice: true,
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
