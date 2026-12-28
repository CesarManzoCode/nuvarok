//! Lo que distingue a cada chip de ath12k: carpeta del firmware, registros,
//! motores de copia, lo que se le dice al firmware y el formato de lo que
//! recibe.

use alloc::boxed::Box;

use controlador::Fallo;
use controlador::pci::Dma;
use qualcomm_wifi::ce_srng::RegistrosCe;
use qualcomm_wifi::pcie;
use qualcomm_wifi::radio_srng::{Calibracion, Datos, Equipo, Hardware};
use qualcomm_wifi::srng::{ENLACES_LIBRES_BE, Punteros, Ventana};
use qualcomm_wifi::wmi::{Generacion, Perfil};

use crate::dp::Dp;

pub const WCN7850: u16 = 0x1107;
pub const QCN9274: u16 = 0x1109;

/// Bases del MAC y los datos.
pub const UMAC_WBM: u32 = 0x00a3_4000;
pub const UMAC_REO: u32 = 0x00a3_8000;
pub const UMAC_TCL: u32 = 0x00a4_4000;

/// Registros de los anillos del camino de datos, desde la base de su bloque.
/// Las parejas son `(base, cabeza)`.
pub struct Anillos {
    pub tcl: (u32, u32),
    pub reo: (u32, u32),
    pub excepcion: (u32, u32),
    pub reinyectar: (u32, u32),
    pub reo_orden: (u32, u32),
    pub reo_estado: (u32, u32),
    pub enlaces: (u32, u32),
    pub devolver: (u32, u32),
    /// El primero de los que devuelven búferes al equipo, y lo que hay entre
    /// las bases de uno y el siguiente.
    pub hechos: (u32, u32),
    pub salto_hechos: u32,
    /// Umbrales de edad del reordenador y su registro de destinos varios.
    pub edad: u32,
    pub varios: u32,
}

/// Dónde está cada dato en el descriptor que el chip pone delante de cada trama.
/// El de los QCN9274 es el compacto: solo las palabras que se le piden.
pub struct Descriptor {
    pub largo: usize,
    /// Dónde se le pide la cabecera copiada y el principio de `mpdu_start`.
    pub cabecera: u16,
    pub inicio_mpdu: u16,
    /// Palabras pedidas de `mpdu_start` y `msdu_end`; 0 para todo.
    pub palabras_mpdu: u16,
    pub palabras_msdu: u32,
    /// Campos de `msdu_end`, desde el principio del descriptor.
    pub info5: usize,
    pub info10: usize,
    pub info11: usize,
    pub meta: usize,
    pub info13: usize,
    pub info14: usize,
    /// Dónde empieza `mpdu_start`, y sus campos desde ahí.
    pub mpdu: usize,
    pub info2: usize,
    pub info4: usize,
    pub pn: usize,
}

pub struct Chip {
    /// Lo que necesita la radio común.
    pub equipo: Equipo,
    pub anillos: Anillos,
    /// Quién devuelve los búferes de recepción.
    pub rbm_rx: u32,
    /// MAC con su propio anillo de recepción; 0 si el equipo llena el único.
    pub macs: u8,
    /// Las colas de reordenamiento van en una tabla que lee el chip.
    pub tabla_de_colas: bool,
    pub descriptor: Descriptor,
    /// El registro de reinicio en caliente del PCIe.
    pub reinicio_caliente: u32,
}

impl Hardware for Chip {
    fn equipo(&'static self) -> &'static Equipo {
        &self.equipo
    }

    fn reiniciar(&self, v: &mut Ventana, encender: bool) -> Result<(), Fallo> {
        pcie::reiniciar(v, self.reinicio_caliente, encender, &[])
    }

    fn datos(&'static self, dma: &Dma, v: &mut Ventana, p: &Punteros, msi: (u64, u32)) -> Result<Box<dyn Datos>, Fallo> {
        Ok(Box::new(Dp::nuevo(dma, v, p, self, msi)?))
    }
}

const fn ce(origen: u32, destino: u32) -> RegistrosCe {
    RegistrosCe { origen, destino }
}

const CE: [RegistrosCe; 6] = [
    ce(0x01b8_0000, 0x01b8_1000),
    ce(0x01b8_2000, 0x01b8_3000),
    ce(0x01b8_4000, 0x01b8_5000),
    ce(0x01b8_6000, 0x01b8_7000),
    ce(0x01b8_8000, 0x01b8_9000),
    ce(0x01b8_a000, 0x01b8_b000),
];

/// `(entradas de envío, entradas de llegada)` de los motores del equipo.
const MOTORES_7850: [(u32, u32); 6] = [(16, 0), (0, 512), (0, 64), (32, 0), (2048, 0), (0, 512)];
const MOTORES_9274: [(u32, u32); 6] = [(16, 0), (0, 512), (0, 128), (32, 0), (2048, 0), (0, 512)];

/// Lo que es igual en los dos.
const fn equipo(nombre: &'static str, carpeta: &'static str) -> Equipo {
    Equipo {
        nombre,
        carpeta,
        marca_firmware: "QCOM-ATH12K-FW",
        marca_placa: "QCA-ATH12K-BOARD",
        generacion: Generacion::Eht,
        perfil: Perfil::Portatil,
        ce: &CE,
        ids_ce: (64, 81, 100),
        primer_lmac: 160,
        anillo_enlaces: ENLACES_LIBRES_BE,
        motores: &MOTORES_7850,
        ce_llegadas: &[1, 2, 5],
        ce_wmi: 3,
        ce_htt: 4,
        ce_sin_aviso: &[4],
        instancia: 0x01,
        modo_memoria: 0,
        plataforma: 0x0e,
        funciones: 0x18,
        direccion_bdf: 0,
        presta_caldb: true,
        calibracion: Calibracion::Nunca,
        metadatos_v2: true,
        largo_placa: 256 * 1024,
        aviso_listo: &[0x38],
        ini: true,
        motores_fw: MOTORES_FW_7850,
        servicios: SERVICIOS_7850,
        preguntar_phy: true,
        pares_mlo: 32,
        monitor: true,
        mhi: (128, 64, 2000),
        ventanas_fijas: false,
        un_radio: true,
        dos_bandas: true,
        reposo: true,
        base_regulatoria: true,
        pais_actual: true,
        creditos: true,
    }
}

pub static CHIP_WCN7850: Chip = Chip {
    equipo: equipo("WCN7850 hw2.0", "ath12k/WCN7850/hw2.0"),
    anillos: Anillos {
        tcl: (0x900, 0x2000),
        reo: (0x4e4, 0x3048),
        excepcion: (0x8a4, 0x3088),
        reinyectar: (0x304, 0x3028),
        reo_orden: (0x28c, 0x3020),
        reo_estado: (0xa84, 0x30a8),
        enlaces: (0xd3c, 0x30b8),
        devolver: (0x37c, 0x3010),
        hechos: (0xe08, 0x30c8),
        salto_hechos: 0x78,
        edad: 0xb08,
        varios: 0xb7c,
    },
    // SW1.
    rbm_rx: 6,
    macs: 2,
    tabla_de_colas: false,
    descriptor: Descriptor {
        largo: 400,
        cabecera: 272,
        inicio_mpdu: 144,
        palabras_mpdu: 0,
        palabras_msdu: 0,
        info5: 50,
        info10: 80,
        info11: 84,
        meta: 108,
        info13: 128,
        info14: 132,
        mpdu: 152,
        info2: 28,
        info4: 44,
        pn: 12,
    },
    reinicio_caliente: 0x01e4_0304,
};

pub static CHIP_QCN9274: Chip = Chip {
    equipo: Equipo {
        perfil: Perfil::PuntoEht,
        motores: &MOTORES_9274,
        instancia: 0x07,
        plataforma: 0,
        funciones: 0x08,
        calibracion: Calibracion::Siempre,
        motores_fw: MOTORES_FW_9274,
        servicios: SERVICIOS_9274,
        mhi: (30, 32, 10000),
        ventanas_fijas: true,
        un_radio: false,
        dos_bandas: false,
        reposo: false,
        pais_actual: false,
        pares_mlo: 0,
        monitor: false,
        ..equipo("QCN9274 hw2.0", "ath12k/QCN9274/hw2.0")
    },
    anillos: Anillos {
        tcl: (0x900, 0x2000),
        reo: (0x500, 0x3048),
        excepcion: (0x8c0, 0x3088),
        reinyectar: (0x320, 0x3028),
        reo_orden: (0x2a8, 0x3020),
        reo_estado: (0xaa0, 0x30a8),
        enlaces: (0xd3c, 0x30b8),
        devolver: (0x37c, 0x3010),
        hechos: (0xe08, 0x30c8),
        salto_hechos: 0x78,
        edad: 0xb28,
        varios: 0xb9c,
    },
    // SW3.
    rbm_rx: 8,
    macs: 0,
    tabla_de_colas: true,
    descriptor: Descriptor {
        largo: 128,
        cabecera: 0,
        inicio_mpdu: 48,
        palabras_mpdu: 0x0ffc,
        palabras_msdu: 0x13441,
        info5: 10,
        info10: 16,
        info11: 20,
        meta: 36,
        info13: 40,
        info14: 44,
        mpdu: 48,
        info2: 20,
        info4: 36,
        pn: 4,
    },
    reinicio_caliente: 0x01e3_8338,
};

/// Lo que el firmware espera de sus motores de copia: `(motor, sentido,
/// entradas, bytes, banderas)`; sentido 1 entra al equipo, 2 sale, 3 ambos.
const MOTORES_FW_7850: &[[u32; 5]] = &[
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

const MOTORES_FW_9274: &[[u32; 5]] = &[
    [0, 2, 32, 2048, 0],
    [1, 1, 32, 2048, 0],
    [2, 1, 32, 2048, 0],
    [3, 2, 32, 2048, 0],
    [4, 2, 256, 256, 8],
    [5, 1, 32, 2048, 0],
    [6, 3, 32, 16384, 0],
    [7, 2, 32, 2048, 0],
    [8, 3, 32, 16384, 0],
    [12, 2, 32, 2048, 0],
    [13, 2, 32, 2048, 0],
    [14, 1, 32, 2048, 0],
];

/// `(servicio, sentido, motor)`.
const SERVICIOS_7850: &[[u32; 3]] = &[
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

const SERVICIOS_9274: &[[u32; 3]] = &[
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
    [0x105, 2, 7],
    [0x105, 1, 2],
];
