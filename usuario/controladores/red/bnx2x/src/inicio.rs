//! La puesta a punto de los bloques del chip, por fases: lo común a todo el
//! chip, lo de un puerto y lo de una función. Las órdenes de cada bloque salen
//! del microcódigo; aquí va lo que depende de esta máquina: el reparto del bus
//! PCI, las páginas de la memoria del controlador (ILT) y las colas del QM.

use alloc::format;
use alloc::vec::Vec;

use controlador::pci::dma::{self, Coherente};
use controlador::pci::{self, Capacidades, Dma};
use controlador::{Fallo, espera};

use crate::chip::{Chip, Generacion};
use crate::estado::{self, Bloques};
use crate::microcodigo::Microcodigo;
use crate::regs as r;

/// Una página de contextos: 32 conexiones de 1024 bytes.
const PAGINA_CDU: usize = 8192 << r::CDU_ILT_PAGE_SZ_HW;
const CONTEXTO: usize = 1024;
/// Conexiones que se reservan en el gestor de colas; mínimo de su redondeo.
const CONEXIONES_QM: u32 = r::QM_CID_ROUND;
const COLAS_QM: u32 = 16;
const PAGINA: usize = 4096;
const LINEAS_QM: usize = (CONEXIONES_QM as usize * COLAS_QM as usize * 4).div_ceil(PAGINA);

/// La memoria de la máquina que el chip usa como suya: el contexto de cada
/// conexión y las colas del QM.
pub struct Paginas {
    contextos: Coherente,
    /// Comienzo alineado a su medida, como la pide el chip.
    margen: usize,
    colas: Coherente,
}

impl Paginas {
    pub fn nuevas(dma: &Dma) -> Result<Paginas, Fallo> {
        let contextos = dma.coherente(PAGINA_CDU * 2)?;
        let margen = (PAGINA_CDU - contextos.bus() as usize % PAGINA_CDU) % PAGINA_CDU;
        Ok(Paginas { contextos, margen, colas: dma.coherente(LINEAS_QM * PAGINA)? })
    }

    pub fn limpiar(&self) {
        self.contextos.poner_cero(0, self.contextos.largo());
        self.colas.poner_cero(0, self.colas.largo());
    }

    /// Dónde ve el chip el contexto de la conexión `cid`.
    pub fn bus_contexto(&self, cid: u32) -> u64 {
        self.contextos.bus_en(self.margen + (cid as usize & 31) * CONTEXTO)
    }

    pub fn escribir_contexto8(&self, cid: u32, en: usize, valor: u8) {
        self.contextos.escribir(self.margen + (cid as usize & 31) * CONTEXTO + en, valor);
        dma::publicar();
    }
}

/// Lo que hay que saber para poner a punto el chip.
pub struct Inicio<'a> {
    pub mc: &'a Microcodigo,
    pub paginas: &'a Paginas,
    pub bloques: &'a Bloques,
    /// El camino lleva una etiqueta exterior puesta por el conmutador.
    pub etiqueta_exterior: bool,
    pub mtu: usize,
    /// Los avisos llegan por MSI-X.
    pub msix: bool,
    /// Un PHY de esta tarjeta pide vigilar el ventilador.
    pub ventilador: bool,
}

const FASE_COMUN: usize = r::PHASE_COMMON as usize;

/// Cada cola del reparto del bus: la carga, lo que suma y el tope, por orden de
/// medida de petición (128, 256, 512 y 1024 bytes).
type Fila = [(u32, u32, u32); 4];
const LECTURA_CHICA: Fila = [(4, 8, 4); 4];
const LECTURA_TRES: Fila = [(4, 3, 3); 4];
const LECTURA_CUATRO: Fila = [(8, 3, 6), (16, 3, 11), (16, 3, 11), (16, 3, 11)];
const LECTURA_GRANDE: Fila = [(8, 64, 25), (16, 64, 25), (32, 64, 25), (64, 64, 41)];
const LECTURA_64: Fila = [(8, 3, 6), (16, 3, 11), (32, 3, 21), (64, 3, 41)];
const LECTURA_32: Fila = [(8, 3, 6), (16, 3, 11), (32, 3, 21), (32, 3, 21)];
const LECTURA_17: Fila = [(8, 64, 6), (16, 64, 11), (32, 64, 21), (32, 64, 21)];
const LECTURA_ULTIMA: (u32, u32, u32) = (0, 0, 0);
/// La última cola de lectura, que va en un registro empaquetado.
const LECTURA_FINAL: Fila = [(8, 64, 25), (16, 64, 41), (32, 64, 81), (64, 64, 120)];

/// Registros de las colas de lectura, con sus valores.
const LECTURA: [(u32, u32, u32, Fila); 28] = [
    (r::PXP2_REG_RQ_BW_RD_L0, r::PXP2_REG_RQ_BW_RD_ADD0, r::PXP2_REG_RQ_BW_RD_UBOUND0, LECTURA_GRANDE),
    (r::PXP2_REG_PSWRQ_BW_L1, r::PXP2_REG_PSWRQ_BW_ADD1, r::PXP2_REG_PSWRQ_BW_UB1, LECTURA_CHICA),
    (r::PXP2_REG_PSWRQ_BW_L2, r::PXP2_REG_PSWRQ_BW_ADD2, r::PXP2_REG_PSWRQ_BW_UB2, LECTURA_TRES),
    (r::PXP2_REG_PSWRQ_BW_L3, r::PXP2_REG_PSWRQ_BW_ADD3, r::PXP2_REG_PSWRQ_BW_UB3, LECTURA_CUATRO),
    (r::PXP2_REG_RQ_BW_RD_L4, r::PXP2_REG_RQ_BW_RD_ADD4, r::PXP2_REG_RQ_BW_RD_UBOUND4, LECTURA_GRANDE),
    (r::PXP2_REG_RQ_BW_RD_L5, r::PXP2_REG_RQ_BW_RD_ADD5, r::PXP2_REG_RQ_BW_RD_UBOUND5, LECTURA_64),
    (r::PXP2_REG_PSWRQ_BW_L6, r::PXP2_REG_PSWRQ_BW_ADD6, r::PXP2_REG_PSWRQ_BW_UB6, LECTURA_64),
    (r::PXP2_REG_PSWRQ_BW_L7, r::PXP2_REG_PSWRQ_BW_ADD7, r::PXP2_REG_PSWRQ_BW_UB7, LECTURA_64),
    (r::PXP2_REG_PSWRQ_BW_L8, r::PXP2_REG_PSWRQ_BW_ADD8, r::PXP2_REG_PSWRQ_BW_UB8, LECTURA_64),
    (r::PXP2_REG_PSWRQ_BW_L9, r::PXP2_REG_PSWRQ_BW_ADD9, r::PXP2_REG_PSWRQ_BW_UB9, LECTURA_32),
    (r::PXP2_REG_PSWRQ_BW_L10, r::PXP2_REG_PSWRQ_BW_ADD10, r::PXP2_REG_PSWRQ_BW_UB10, LECTURA_32),
    (r::PXP2_REG_PSWRQ_BW_L11, r::PXP2_REG_PSWRQ_BW_ADD11, r::PXP2_REG_PSWRQ_BW_UB11, LECTURA_32),
    (r::PXP2_REG_RQ_BW_RD_L12, r::PXP2_REG_RQ_BW_RD_ADD12, r::PXP2_REG_RQ_BW_RD_UBOUND12, LECTURA_32),
    (r::PXP2_REG_RQ_BW_RD_L13, r::PXP2_REG_RQ_BW_RD_ADD13, r::PXP2_REG_RQ_BW_RD_UBOUND13, LECTURA_32),
    (r::PXP2_REG_RQ_BW_RD_L14, r::PXP2_REG_RQ_BW_RD_ADD14, r::PXP2_REG_RQ_BW_RD_UBOUND14, LECTURA_32),
    (r::PXP2_REG_RQ_BW_RD_L15, r::PXP2_REG_RQ_BW_RD_ADD15, r::PXP2_REG_RQ_BW_RD_UBOUND15, LECTURA_32),
    (r::PXP2_REG_RQ_BW_RD_L16, r::PXP2_REG_RQ_BW_RD_ADD16, r::PXP2_REG_RQ_BW_RD_UBOUND16, LECTURA_17),
    (r::PXP2_REG_RQ_BW_RD_L17, r::PXP2_REG_RQ_BW_RD_ADD17, r::PXP2_REG_RQ_BW_RD_UBOUND17, LECTURA_32),
    (r::PXP2_REG_RQ_BW_RD_L18, r::PXP2_REG_RQ_BW_RD_ADD18, r::PXP2_REG_RQ_BW_RD_UBOUND18, LECTURA_32),
    (r::PXP2_REG_RQ_BW_RD_L19, r::PXP2_REG_RQ_BW_RD_ADD19, r::PXP2_REG_RQ_BW_RD_UBOUND19, LECTURA_32),
    (r::PXP2_REG_RQ_BW_RD_L20, r::PXP2_REG_RQ_BW_RD_ADD20, r::PXP2_REG_RQ_BW_RD_UBOUND20, LECTURA_32),
    (r::PXP2_REG_RQ_BW_RD_L22, r::PXP2_REG_RQ_BW_RD_ADD22, r::PXP2_REG_RQ_BW_RD_UBOUND22, LECTURA_32),
    (r::PXP2_REG_RQ_BW_RD_L23, r::PXP2_REG_RQ_BW_RD_ADD23, r::PXP2_REG_RQ_BW_RD_UBOUND23, LECTURA_32),
    (r::PXP2_REG_RQ_BW_RD_L24, r::PXP2_REG_RQ_BW_RD_ADD24, r::PXP2_REG_RQ_BW_RD_UBOUND24, LECTURA_32),
    (r::PXP2_REG_RQ_BW_RD_L25, r::PXP2_REG_RQ_BW_RD_ADD25, r::PXP2_REG_RQ_BW_RD_UBOUND25, LECTURA_32),
    (r::PXP2_REG_RQ_BW_RD_L26, r::PXP2_REG_RQ_BW_RD_ADD26, r::PXP2_REG_RQ_BW_RD_UBOUND26, LECTURA_32),
    (r::PXP2_REG_RQ_BW_RD_L27, r::PXP2_REG_RQ_BW_RD_ADD27, r::PXP2_REG_RQ_BW_RD_UBOUND27, LECTURA_32),
    (r::PXP2_REG_PSWRQ_BW_L28, r::PXP2_REG_PSWRQ_BW_ADD28, r::PXP2_REG_PSWRQ_BW_UB28, LECTURA_32),
];

/// Lo mismo para las de escritura, por orden de carga máxima (128, 256 y 512).
type FilaEscritura = [(u32, u32, u32); 3];
const ESCRITURA_SEIS: FilaEscritura = [(8, 2, 6), (16, 2, 11), (32, 2, 21)];
const ESCRITURA_OCHO: FilaEscritura = [(8, 2, 6), (16, 2, 11), (16, 2, 11)];
/// La cola de escritura que va empaquetada.
const ESCRITURA_FINAL: FilaEscritura = [(8, 64, 25), (16, 64, 41), (32, 64, 81)];

/// Las que comparten registro con una de lectura: van en su mitad alta.
const ESCRITURA_JUNTAS: [(u32, u32, u32, FilaEscritura); 10] = [
    (r::PXP2_REG_PSWRQ_BW_L1, r::PXP2_REG_PSWRQ_BW_ADD1, r::PXP2_REG_PSWRQ_BW_UB1, [(4, 6, 3); 3]),
    (r::PXP2_REG_PSWRQ_BW_L2, r::PXP2_REG_PSWRQ_BW_ADD2, r::PXP2_REG_PSWRQ_BW_UB2, [(4, 2, 3); 3]),
    (r::PXP2_REG_PSWRQ_BW_L3, r::PXP2_REG_PSWRQ_BW_ADD3, r::PXP2_REG_PSWRQ_BW_UB3, ESCRITURA_OCHO),
    (r::PXP2_REG_PSWRQ_BW_L6, r::PXP2_REG_PSWRQ_BW_ADD6, r::PXP2_REG_PSWRQ_BW_UB6, ESCRITURA_SEIS),
    (r::PXP2_REG_PSWRQ_BW_L7, r::PXP2_REG_PSWRQ_BW_ADD7, r::PXP2_REG_PSWRQ_BW_UB7, ESCRITURA_SEIS),
    (r::PXP2_REG_PSWRQ_BW_L8, r::PXP2_REG_PSWRQ_BW_ADD8, r::PXP2_REG_PSWRQ_BW_UB8, ESCRITURA_SEIS),
    (r::PXP2_REG_PSWRQ_BW_L9, r::PXP2_REG_PSWRQ_BW_ADD9, r::PXP2_REG_PSWRQ_BW_UB9, [(8, 64, 25), (16, 64, 25), (32, 64, 25)]),
    (r::PXP2_REG_PSWRQ_BW_L10, r::PXP2_REG_PSWRQ_BW_ADD10, r::PXP2_REG_PSWRQ_BW_UB10, ESCRITURA_OCHO),
    (r::PXP2_REG_PSWRQ_BW_L11, r::PXP2_REG_PSWRQ_BW_ADD11, r::PXP2_REG_PSWRQ_BW_UB11, ESCRITURA_OCHO),
    (r::PXP2_REG_PSWRQ_BW_L28, r::PXP2_REG_PSWRQ_BW_ADD28, r::PXP2_REG_PSWRQ_BW_UB28, [(8, 9, 6), (16, 9, 11), (32, 9, 21)]),
];
const ESCRITURA_SOLAS: [(u32, u32, u32, FilaEscritura); 2] = [
    (r::PXP2_REG_RQ_BW_WR_L29, r::PXP2_REG_RQ_BW_WR_ADD29, r::PXP2_REG_RQ_BW_WR_UBOUND29, [(8, 47, 19), (16, 47, 19), (32, 47, 21)]),
    (r::PXP2_REG_RQ_BW_WR_L30, r::PXP2_REG_RQ_BW_WR_ADD30, r::PXP2_REG_RQ_BW_WR_UBOUND30, [(8, 9, 6), (16, 9, 11), (16, 9, 11)]),
];

/// Las vigilancias de paridad: máscara, estado que se borra al leer, qué bits
/// se dejan callados y cuáles existen en 57710, 57711, 57712 y 578xx.
struct Paridad {
    mascara: u32,
    estado: u32,
    callados: u32,
    existen: [u32; 4],
}

const fn paridad(mascara: u32, estado: u32, callados: u32, existen: [u32; 4]) -> Paridad {
    Paridad { mascara, estado, callados, existen }
}

const TODOS: u32 = u32::MAX;
const PARIDADES: [Paridad; 38] = [
    paridad(r::PXP_REG_PXP_PRTY_MASK, r::PXP_REG_PXP_PRTY_STS_CLR, 0x7ff_ffff, [0x3ff_ffff, 0x3ff_ffff, 0x7ff_ffff, 0x7ff_ffff]),
    paridad(r::PXP2_REG_PXP2_PRTY_MASK_0, r::PXP2_REG_PXP2_PRTY_STS_CLR_0, TODOS, [TODOS; 4]),
    paridad(r::PXP2_REG_PXP2_PRTY_MASK_1, r::PXP2_REG_PXP2_PRTY_STS_CLR_1, 0x1ff_ffff, [0x7f, 0x7f, 0x7ff, 0x1ff_ffff]),
    paridad(r::HC_REG_HC_PRTY_MASK, r::HC_REG_HC_PRTY_STS_CLR, 0x7, [0x7, 0x7, 0, 0]),
    paridad(r::NIG_REG_NIG_PRTY_MASK, r::NIG_REG_NIG_PRTY_STS_CLR, TODOS, [0x3fff_ffff, TODOS, 0, 0]),
    paridad(r::NIG_REG_NIG_PRTY_MASK_0, r::NIG_REG_NIG_PRTY_STS_CLR_0, TODOS, [0, 0, TODOS, TODOS]),
    paridad(r::NIG_REG_NIG_PRTY_MASK_1, r::NIG_REG_NIG_PRTY_STS_CLR_1, 0xffff, [0, 0, 0xff, 0xffff]),
    paridad(r::IGU_REG_IGU_PRTY_MASK, r::IGU_REG_IGU_PRTY_STS_CLR, 0x7ff, [0, 0, 0x7ff, 0x7ff]),
    paridad(r::MISC_REG_MISC_PRTY_MASK, r::MISC_REG_MISC_PRTY_STS_CLR, 0x1, [1; 4]),
    paridad(r::QM_REG_QM_PRTY_MASK, r::QM_REG_QM_PRTY_STS_CLR, 0, [0x1ff, 0xfff, 0xfff, 0xfff]),
    paridad(r::ATC_REG_ATC_PRTY_MASK, r::ATC_REG_ATC_PRTY_STS_CLR, 0x1f, [0, 0, 0x1f, 0x1f]),
    paridad(r::PGLUE_B_REG_PGLUE_B_PRTY_MASK, r::PGLUE_B_REG_PGLUE_B_PRTY_STS_CLR, 0x3, [0, 0, 0x3, 0x3]),
    paridad(r::DORQ_REG_DORQ_PRTY_MASK, r::DORQ_REG_DORQ_PRTY_STS_CLR, 0, [0x3; 4]),
    paridad(r::GRCBASE_UPB + r::PB_REG_PB_PRTY_MASK, r::GRCBASE_UPB + r::PB_REG_PB_PRTY_STS_CLR, 0xf, [0xf; 4]),
    paridad(r::GRCBASE_XPB + r::PB_REG_PB_PRTY_MASK, r::GRCBASE_XPB + r::PB_REG_PB_PRTY_STS_CLR, 0, [0xf; 4]),
    paridad(r::SRC_REG_SRC_PRTY_MASK, r::SRC_REG_SRC_PRTY_STS_CLR, 0x4, [0x7; 4]),
    paridad(r::CDU_REG_CDU_PRTY_MASK, r::CDU_REG_CDU_PRTY_STS_CLR, 0, [0x1f; 4]),
    paridad(r::CFC_REG_CFC_PRTY_MASK, r::CFC_REG_CFC_PRTY_STS_CLR, 0, [0xf, 0xf, 0xf, 0x3f]),
    paridad(r::DBG_REG_DBG_PRTY_MASK, r::DBG_REG_DBG_PRTY_STS_CLR, 0, [1; 4]),
    paridad(r::DMAE_REG_DMAE_PRTY_MASK, r::DMAE_REG_DMAE_PRTY_STS_CLR, 0, [0xf; 4]),
    paridad(r::BRB1_REG_BRB1_PRTY_MASK, r::BRB1_REG_BRB1_PRTY_STS_CLR, 0, [0xf; 4]),
    paridad(r::PRS_REG_PRS_PRTY_MASK, r::PRS_REG_PRS_PRTY_STS_CLR, 1 << 6, [0xff; 4]),
    paridad(r::PBF_REG_PBF_PRTY_MASK, r::PBF_REG_PBF_PRTY_STS_CLR, 0, [0, 0x3_ffff, 0xf_ffff, 0xfff_ffff]),
    paridad(r::TM_REG_TM_PRTY_MASK, r::TM_REG_TM_PRTY_STS_CLR, 0, [0, 0x7f, 0x7f, 0x7f]),
    paridad(r::TSDM_REG_TSDM_PRTY_MASK, r::TSDM_REG_TSDM_PRTY_STS_CLR, 0x18, [0x7ff; 4]),
    paridad(r::CSDM_REG_CSDM_PRTY_MASK, r::CSDM_REG_CSDM_PRTY_STS_CLR, 0x8, [0x7ff; 4]),
    paridad(r::USDM_REG_USDM_PRTY_MASK, r::USDM_REG_USDM_PRTY_STS_CLR, 0x38, [0x7ff; 4]),
    paridad(r::XSDM_REG_XSDM_PRTY_MASK, r::XSDM_REG_XSDM_PRTY_STS_CLR, 0x8, [0x7ff; 4]),
    paridad(r::TCM_REG_TCM_PRTY_MASK, r::TCM_REG_TCM_PRTY_STS_CLR, 0, [0, 0x7ff_ffff, 0x7ff_ffff, 0x7ff_ffff]),
    paridad(r::CCM_REG_CCM_PRTY_MASK, r::CCM_REG_CCM_PRTY_STS_CLR, 0, [0, 0x7ff_ffff, 0x7ff_ffff, 0x7ff_ffff]),
    paridad(r::UCM_REG_UCM_PRTY_MASK, r::UCM_REG_UCM_PRTY_STS_CLR, 0, [0, 0x7ff_ffff, 0x7ff_ffff, 0x7ff_ffff]),
    paridad(r::XCM_REG_XCM_PRTY_MASK, r::XCM_REG_XCM_PRTY_STS_CLR, 0, [0, 0x3fff_ffff, 0x3fff_ffff, 0x3fff_ffff]),
    paridad(r::TSEM_REG_TSEM_PRTY_MASK_0, r::TSEM_REG_TSEM_PRTY_STS_CLR_0, 0, [TODOS; 4]),
    paridad(r::TSEM_REG_TSEM_PRTY_MASK_1, r::TSEM_REG_TSEM_PRTY_STS_CLR_1, 0, [0x3, 0x1f, 0x3f, 0x3f]),
    paridad(r::USEM_REG_USEM_PRTY_MASK_0, r::USEM_REG_USEM_PRTY_STS_CLR_0, 0, [TODOS; 4]),
    paridad(r::USEM_REG_USEM_PRTY_MASK_1, r::USEM_REG_USEM_PRTY_STS_CLR_1, 0, [0x3, 0x1f, 0x1f, 0x1f]),
    paridad(r::CSEM_REG_CSEM_PRTY_MASK_0, r::CSEM_REG_CSEM_PRTY_STS_CLR_0, 0, [TODOS; 4]),
    paridad(r::CSEM_REG_CSEM_PRTY_MASK_1, r::CSEM_REG_CSEM_PRTY_STS_CLR_1, 0, [0x3, 0x1f, 0x1f, 0x1f]),
];
/// Las del cuarto procesador, aparte solo por medida de la tabla.
const PARIDADES_X: [Paridad; 2] = [
    paridad(r::XSEM_REG_XSEM_PRTY_MASK_0, r::XSEM_REG_XSEM_PRTY_STS_CLR_0, 0, [TODOS; 4]),
    paridad(r::XSEM_REG_XSEM_PRTY_MASK_1, r::XSEM_REG_XSEM_PRTY_STS_CLR_1, 0, [0x3, 0x1f, 0x3f, 0x3f]),
];

const PARIDAD_MCP: u32 = r::AEU_INPUTS_ATTN_BITS_MCP_LATCHED_ROM_PARITY
    | r::AEU_INPUTS_ATTN_BITS_MCP_LATCHED_UMP_RX_PARITY
    | r::AEU_INPUTS_ATTN_BITS_MCP_LATCHED_UMP_TX_PARITY;
const PARIDAD_MCP_TODA: u32 = PARIDAD_MCP | r::AEU_INPUTS_ATTN_BITS_MCP_LATCHED_SCPAD_PARITY;
const SALIDAS_MCP: [(u32, u32); 6] = [
    (r::MISC_REG_AEU_ENABLE4_FUNC_0_OUT_0, PARIDAD_MCP_TODA),
    (r::MISC_REG_AEU_ENABLE4_NIG_0, PARIDAD_MCP),
    (r::MISC_REG_AEU_ENABLE4_PXP_0, PARIDAD_MCP),
    (r::MISC_REG_AEU_ENABLE4_FUNC_1_OUT_0, PARIDAD_MCP_TODA),
    (r::MISC_REG_AEU_ENABLE4_NIG_1, PARIDAD_MCP),
    (r::MISC_REG_AEU_ENABLE4_PXP_1, PARIDAD_MCP),
];

fn indice(g: Generacion) -> usize {
    match g {
        Generacion::E1 => 0,
        Generacion::E1h => 1,
        Generacion::E2 => 2,
        Generacion::E3 => 3,
    }
}

fn paridad_mcp(c: &Chip, vigilar: bool) {
    for (registro, bits) in SALIDAS_MCP {
        if vigilar {
            c.poner(registro, bits);
        } else {
            c.quitar(registro, bits);
        }
    }
}

/// Enciende las vigilancias de paridad de los bloques que las aguantan.
fn vigilar_paridad(c: &Chip) {
    let g = indice(c.generacion);
    for p in PARIDADES.iter().chain(&PARIDADES_X) {
        if p.existen[g] != 0 {
            c.escribir(p.mascara, p.callados & p.existen[g]);
        }
    }
    paridad_mcp(c, true);
}

/// Las calla todas; se hace antes de un reinicio.
pub fn callar_paridad(c: &Chip) {
    let g = indice(c.generacion);
    for p in PARIDADES.iter().chain(&PARIDADES_X) {
        if p.existen[g] != 0 {
            c.escribir(p.mascara, p.existen[g]);
        }
    }
    paridad_mcp(c, false);
}

/// Borra las paridades ya anotadas y devuelve cuántos bloques tenían alguna.
pub fn limpiar_paridad(c: &Chip) -> usize {
    let g = indice(c.generacion);
    for memoria in [r::XSEM_REG_FAST_MEMORY, r::TSEM_REG_FAST_MEMORY, r::USEM_REG_FAST_MEMORY, r::CSEM_REG_FAST_MEMORY] {
        c.escribir(memoria + r::SEM_FAST_REG_PARITY_RST, 1);
    }
    let con_error = PARIDADES
        .iter()
        .chain(&PARIDADES_X)
        .filter(|p| p.existen[g] != 0 && c.leer(p.estado) & p.existen[g] != 0)
        .count();
    c.leer(r::MISC_REG_AEU_AFTER_INVERT_4_MCP);
    c.escribir(r::MISC_REG_AEU_CLR_LATCH_SIGNAL, 0x780);
    con_error
}

/// Devuelve a reposo los bloques comunes del chip.
pub fn reponer_comun(c: &Chip) {
    let mut segundo = 0x1400;
    if c.e3() {
        segundo |= r::MISC_REGISTERS_RESET_REG_2_MSTAT0 | r::MISC_REGISTERS_RESET_REG_2_MSTAT1;
    }
    c.escribir(r::GRCBASE_MISC + r::MISC_REGISTERS_RESET_REG_1_CLEAR, 0xd3ff_ff7f);
    c.escribir(r::GRCBASE_MISC + r::MISC_REGISTERS_RESET_REG_2_CLEAR, segundo);
}

/// La función que se ve ahora deja de poder usar el chip.
pub fn apagar_funcion(c: &Chip) {
    c.quitar(r::IGU_REG_PF_CONFIGURATION, r::IGU_PF_CONF_FUNC_EN);
    c.escribir(r::PGLUE_B_REG_INTERNAL_PFID_ENABLE_MASTER, 0);
    c.escribir(r::CFC_REG_WEAK_ENABLE_PF, 0);
}

/// Borra los errores de bus anotados contra esta función.
pub fn limpiar_errores_pglue(c: &Chip) {
    if !c.e1x() {
        c.escribir(r::PGLUE_B_REG_WAS_ERROR_PF_7_0_CLR, 1 << c.pf);
    }
}

const LINEAS_ILT: u32 = r::ILT_NUM_PAGE_ENTRIES;

fn linea_ilt(c: &mut Chip, linea: u32, bus: u64) -> Result<(), Fallo> {
    let base = if c.e1() { r::PXP2_REG_RQ_ONCHIP_AT } else { r::PXP2_REG_RQ_ONCHIP_AT_B0 };
    c.escribir64(base + linea * 8, (bus >> 12) as u32, 1 << 20 | (bus >> 44) as u32)
}

/// Deja sin destino las líneas de la tabla de páginas de esta función.
pub fn limpiar_ilt(c: &mut Chip) -> Result<(), Fallo> {
    let cuantas = LINEAS_ILT / 8;
    for i in 0..cuantas {
        linea_ilt(c, c.pfid * cuantas + i, 0)?;
    }
    Ok(())
}

/// El cliente de temporizadores, que aquí no se usa, queda abarcando toda la
/// tabla: así lo pide el chip desde el 57712.
pub fn limites_temporizador(c: &Chip) {
    c.escribir(r::PXP2_REG_RQ_TM_FIRST_ILT, 0);
    c.escribir(r::PXP2_REG_RQ_TM_LAST_ILT, LINEAS_ILT - 1);
}

impl Inicio<'_> {
    fn modos(&self, c: &Chip) -> u32 {
        let mut m = r::MODE_ASIC | r::MODE_SF | r::MODE_LITTLE_ENDIAN;
        m |= if c.cuatro_puertos { r::MODE_PORT4 } else { r::MODE_PORT2 };
        match c.generacion {
            Generacion::E2 => m |= r::MODE_E2,
            Generacion::E3 => {
                m |= r::MODE_E3;
                m |= if c.e3a0() { r::MODE_E3_A0 } else { r::MODE_E3_B0 | r::MODE_COS3 };
            }
            _ => {}
        }
        m
    }

    fn bloque(&self, c: &mut Chip, bloque: u32, fase: usize) -> Result<(), Fallo> {
        let modos = self.modos(c);
        self.mc.iniciar_bloque(c, bloque as usize, fase, modos).map_err(|f| f.en(&format!("bloque {} fase {}", bloque, fase)))
    }

    fn varios(&self, c: &mut Chip, bloques: &[u32], fase: usize) -> Result<(), Fallo> {
        bloques.iter().try_for_each(|b| self.bloque(c, *b, fase))
    }

    /// Reparte el bus PCI entre las colas internas, según la medida de carga y
    /// de petición que la máquina le puso a la tarjeta.
    fn repartir_bus(&self, c: &Chip) -> Result<(), Fallo> {
        let capacidades = Capacidades::de(&c.aparato);
        let control = capacidades
            .buscar(pci::capacidades::id::PCIE)
            .and_then(|en| capacidades.leer16(en + 8).ok())
            .unwrap_or(0);
        let lectura = usize::from(control >> 12 & 7).min(3);
        let escritura = usize::from(control >> 5 & 7).min(2);
        for (l, suma, tope, fila) in &LECTURA {
            let (a, b, d) = fila.get(lectura).copied().unwrap_or(LECTURA_ULTIMA);
            c.escribir(*l, a);
            c.escribir(*suma, b);
            c.escribir(*tope, d);
        }
        for (l, suma, tope, fila) in &ESCRITURA_JUNTAS {
            let (a, b, d) = fila[escritura];
            c.poner(*l, a << 10);
            c.poner(*suma, b << 10);
            c.poner(*tope, d << 7);
        }
        for (l, suma, tope, fila) in &ESCRITURA_SOLAS {
            let (a, b, d) = fila[escritura];
            c.escribir(*l, a);
            c.escribir(*suma, b);
            c.escribir(*tope, d);
        }
        // Los dos registros empaquetados llevan el nombre cambiado en el chip.
        let (a, b, d) = ESCRITURA_FINAL[escritura];
        c.escribir(r::PXP2_REG_PSWRQ_BW_RD, b + (d << 10) + (a << 17));
        let (a, b, d) = LECTURA_FINAL[lectura];
        c.escribir(r::PXP2_REG_PSWRQ_BW_WR, b + (d << 10) + (a << 17));

        let (e, l) = (escritura as u32, lectura as u32);
        c.escribir(r::PXP2_REG_RQ_WR_MBS0, e);
        c.escribir(r::PXP2_REG_RQ_WR_MBS1, e);
        c.escribir(r::PXP2_REG_RQ_RD_MBS0, l);
        c.escribir(r::PXP2_REG_RQ_RD_MBS1, l);
        if c.e1x() && l == 3 {
            c.escribir(r::PXP2_REG_RQ_PDR_LIMIT, 0xe00);
        }
        let umbral = match c.generacion {
            Generacion::E3 => 0x4,
            Generacion::E2 => 0x8,
            _ => 0x18,
        };
        c.escribir(r::PXP2_REG_WR_USDMDP_TH, umbral << e);
        if !c.e1() {
            let (motor, resto) = if c.e1x() { (2, if e == 0 { 2 } else { 3 }) } else { (e, e) };
            c.escribir(r::PXP2_REG_WR_DMAE_MPS, motor);
            for registro in [
                r::PXP2_REG_WR_HC_MPS,
                r::PXP2_REG_WR_USDM_MPS,
                r::PXP2_REG_WR_CSDM_MPS,
                r::PXP2_REG_WR_TSDM_MPS,
                r::PXP2_REG_WR_XSDM_MPS,
                r::PXP2_REG_WR_QM_MPS,
                r::PXP2_REG_WR_TM_MPS,
                r::PXP2_REG_WR_SRC_MPS,
                r::PXP2_REG_WR_DBG_MPS,
                r::PXP2_REG_WR_CDU_MPS,
            ] {
                c.escribir(registro, resto);
            }
        }
        if c.leer(0x2980) & 0xff <= 0x20 {
            c.escribir(r::PXP2_REG_PGL_TAGS_LIMIT, 0x20);
        }
        Ok(())
    }

    /// Lo común a todo el chip; lo hace la primera función que se carga.
    pub fn comun(&self, c: &mut Chip) -> Result<(), Fallo> {
        c.tomar(r::HW_LOCK_RESOURCE_RESET)?;
        reponer_comun(c);
        c.escribir(r::GRCBASE_MISC + r::MISC_REGISTERS_RESET_REG_1_SET, u32::MAX);
        let mut segundo = 0xfffc;
        if c.e3() {
            segundo |= r::MISC_REGISTERS_RESET_REG_2_MSTAT0 | r::MISC_REGISTERS_RESET_REG_2_MSTAT1;
        }
        c.escribir(r::GRCBASE_MISC + r::MISC_REGISTERS_RESET_REG_2_SET, segundo);
        c.soltar(r::HW_LOCK_RESOURCE_RESET);

        self.bloque(c, r::BLOCK_MISC, FASE_COMUN)?;
        if !c.e1x() {
            // Tras el reinicio el chip cree a todas las funciones encendidas.
            for f in (c.camino()..r::E2_FUNC_MAX * 2).step_by(2) {
                if f == c.pf {
                    c.escribir(r::PGLUE_B_REG_INTERNAL_PFID_ENABLE_MASTER, 1);
                    continue;
                }
                c.fingir(f);
                apagar_funcion(c);
                c.fingir(c.pf);
            }
        }
        self.bloque(c, r::BLOCK_PXP, FASE_COMUN)?;
        if c.e1() {
            c.escribir(r::PXP_REG_PXP_INT_MASK_0, 0);
        }
        self.bloque(c, r::BLOCK_PXP2, FASE_COMUN)?;
        self.repartir_bus(c)?;
        for registro in [
            r::PXP2_REG_RQ_QM_ENDIAN_M,
            r::PXP2_REG_RQ_TM_ENDIAN_M,
            r::PXP2_REG_RQ_SRC_ENDIAN_M,
            r::PXP2_REG_RQ_CDU_ENDIAN_M,
            r::PXP2_REG_RQ_DBG_ENDIAN_M,
            r::PXP2_REG_RQ_HC_ENDIAN_M,
            r::PXP2_REG_RD_QM_SWAP_MODE,
            r::PXP2_REG_RD_TM_SWAP_MODE,
            r::PXP2_REG_RD_SRC_SWAP_MODE,
            r::PXP2_REG_RD_CDURD_SWAP_MODE,
        ] {
            c.escribir(registro, 0);
        }
        c.escribir(r::PXP2_REG_RQ_CDU_P_SIZE, (PAGINA_CDU / PAGINA).ilog2());
        c.escribir(r::PXP2_REG_RQ_QM_P_SIZE, 0);
        espera::pausa_ms(100);
        c.esperar(r::PXP2_REG_RQ_CFG_DONE, u32::MAX, 1, 1000)?;
        c.esperar(r::PXP2_REG_RD_INIT_DONE, u32::MAX, 1, 1000)?;

        if !c.e1x() {
            // La función 3 de cada camino da servicio al temporizador; su tabla
            // tiene que ser válida aunque no apunte a nada.
            c.fingir(c.camino() + 6);
            let hecho = (|| -> Result<(), Fallo> {
                for i in 0..LINEAS_ILT {
                    linea_ilt(c, i, 0)?;
                }
                limites_temporizador(c);
                Ok(())
            })();
            c.fingir(c.pf);
            hecho?;
            c.escribir(r::PXP2_REG_RQ_DRAM_ALIGN, estado::ALINEADO_PXP);
            c.escribir(r::PXP2_REG_RQ_DRAM_ALIGN_RD, estado::ALINEADO_PXP);
            c.escribir(r::PXP2_REG_RQ_DRAM_ALIGN_SEL, 1);
        }
        c.escribir(r::PXP2_REG_RQ_DISABLE_INPUTS, 0);
        c.escribir(r::PXP2_REG_RD_DISABLE_INPUTS, 0);
        if !c.e1x() {
            self.varios(c, &[r::BLOCK_PGLUE_B, r::BLOCK_ATC], FASE_COMUN)?;
            c.esperar(r::ATC_REG_ATC_INIT_DONE, u32::MAX, 1, 400_000)?;
        }

        self.bloque(c, r::BLOCK_DMAE, FASE_COMUN)?;
        c.dmae_lista = true;
        c.escribir_ancho(r::TSEM_REG_PRAM, &[0; 8])?;
        self.varios(c, &[r::BLOCK_TCM, r::BLOCK_UCM, r::BLOCK_CCM, r::BLOCK_XCM], FASE_COMUN)?;
        let mut vaciado = [0u32; 3];
        for memoria in [
            r::XSEM_REG_PASSIVE_BUFFER,
            r::CSEM_REG_PASSIVE_BUFFER,
            r::TSEM_REG_PASSIVE_BUFFER,
            r::USEM_REG_PASSIVE_BUFFER,
        ] {
            c.leer_ancho(memoria, &mut vaciado)?;
        }

        self.bloque(c, r::BLOCK_QM, FASE_COMUN)?;
        self.tabla_qm(c, r::QM_REG_BASEADDR, r::QM_REG_PTRTBL)?;
        if c.generacion == Generacion::E1h {
            self.tabla_qm(c, r::QM_REG_BASEADDR_EXT_A, r::QM_REG_PTRTBL_EXT_A)?;
        }
        c.escribir(r::QM_REG_SOFT_RESET, 1);
        c.escribir(r::QM_REG_SOFT_RESET, 0);
        self.bloque(c, r::BLOCK_DORQ, FASE_COMUN)?;
        c.escribir(r::DORQ_REG_DORQ_INT_MASK, 0);
        self.varios(c, &[r::BLOCK_BRB1, r::BLOCK_PRS], FASE_COMUN)?;
        c.escribir(r::PRS_REG_A_PRSU_20, 0xf);
        let cabeceras = if self.etiqueta_exterior { 7 } else { 6 };
        if !c.e1() {
            c.escribir(r::PRS_REG_E1HOV_MODE, u32::from(self.etiqueta_exterior));
        }
        if !c.e1x() && !c.e3b0() {
            c.escribir(r::PRS_REG_HDRS_AFTER_BASIC, cabeceras);
        }
        self.varios(c, &[r::BLOCK_TSDM, r::BLOCK_CSDM, r::BLOCK_USDM, r::BLOCK_XSDM], FASE_COMUN)?;
        if !c.e1x() {
            for memoria in [r::TSEM_REG_FAST_MEMORY, r::XSEM_REG_FAST_MEMORY] {
                c.escribir(
                    memoria + r::VFC_REG_MEMORIES_RST,
                    r::VFC_MEMORIES_RST_REG_CAM_RST | r::VFC_MEMORIES_RST_REG_RAM_RST,
                );
            }
            espera::pausa_ms(20);
        }
        self.varios(c, &[r::BLOCK_TSEM, r::BLOCK_USEM, r::BLOCK_CSEM, r::BLOCK_XSEM], FASE_COMUN)?;
        // Sincroniza los relojes de los cuatro procesadores.
        c.escribir(r::GRCBASE_MISC + r::MISC_REGISTERS_RESET_REG_1_CLEAR, 0x8000_0000);
        c.escribir(r::GRCBASE_MISC + r::MISC_REGISTERS_RESET_REG_1_SET, 0x8000_0000);
        self.varios(c, &[r::BLOCK_UPB, r::BLOCK_XPB, r::BLOCK_PBF], FASE_COMUN)?;
        if !c.e1x() {
            c.escribir(r::PBF_REG_HDRS_AFTER_BASIC, cabeceras);
        }
        c.escribir(r::SRC_REG_SOFT_RST, 1);
        self.bloque(c, r::BLOCK_SRC, FASE_COMUN)?;
        c.escribir(r::SRC_REG_SOFT_RST, 0);
        self.bloque(c, r::BLOCK_CDU, FASE_COMUN)?;
        c.escribir(r::CDU_REG_CDU_GLOBAL_PARAMS, 4 << 24 | CONTEXTO as u32);
        self.bloque(c, r::BLOCK_CFC, FASE_COMUN)?;
        c.escribir(r::CFC_REG_INIT_REG, 0x7ff);
        c.escribir(r::CFC_REG_CFC_INT_MASK, 0);
        c.escribir(r::CFC_REG_DEBUG0, 0x2002_0000);
        self.varios(c, &[r::BLOCK_HC, r::BLOCK_IGU, r::BLOCK_MISC_AEU], FASE_COMUN)?;
        // Errores de PCI Express que quedaron anotados al arrancar.
        c.escribir(0x2814, u32::MAX);
        c.escribir(0x3820, u32::MAX);
        if !c.e1x() {
            c.escribir(
                r::PCICFG_OFFSET + r::PXPCS_TL_CONTROL_5,
                r::PXPCS_TL_CONTROL_5_ERR_UNSPPORT1 | r::PXPCS_TL_CONTROL_5_ERR_UNSPPORT,
            );
            c.escribir(
                r::PCICFG_OFFSET + r::PXPCS_TL_FUNC345_STAT,
                r::PXPCS_TL_FUNC345_STAT_ERR_UNSPPORT4
                    | r::PXPCS_TL_FUNC345_STAT_ERR_UNSPPORT3
                    | r::PXPCS_TL_FUNC345_STAT_ERR_UNSPPORT2,
            );
            c.escribir(
                r::PCICFG_OFFSET + r::PXPCS_TL_FUNC678_STAT,
                r::PXPCS_TL_FUNC678_STAT_ERR_UNSPPORT7
                    | r::PXPCS_TL_FUNC678_STAT_ERR_UNSPPORT6
                    | r::PXPCS_TL_FUNC678_STAT_ERR_UNSPPORT5,
            );
        }
        self.bloque(c, r::BLOCK_NIG, FASE_COMUN)?;
        if !c.e1() && !c.e3() {
            c.escribir(r::NIG_REG_LLH_MF_MODE, 0);
        }
        if c.generacion == Generacion::E1h {
            c.escribir(r::NIG_REG_LLH_E1HOV_MODE, 0);
        }
        for registro in [r::CFC_REG_LL_INIT_DONE, r::CFC_REG_AC_INIT_DONE, r::CFC_REG_CAM_INIT_DONE] {
            c.esperar(registro, u32::MAX, 1, 100_000)?;
        }
        c.escribir(r::CFC_REG_DEBUG0, 0);

        if self.ventilador {
            // La patilla 5 avisa que falló el ventilador.
            crate::patillas::spio(c, r::MISC_SPIO_SPIO5, r::MISC_SPIO_INPUT_HI_Z)?;
            c.poner(r::MISC_REG_SPIO_INT, r::MISC_SPIO_SPIO5 << r::MISC_SPIO_INT_OLD_SET_POS);
            c.poner(r::MISC_REG_SPIO_EVENT_EN, r::MISC_SPIO_SPIO5);
        }
        c.leer(r::PXP2_REG_PXP2_INT_STS_CLR_0);
        self.vigilar_bloques(c);
        vigilar_paridad(c);
        Ok(())
    }

    fn tabla_qm(&self, c: &mut Chip, bases: u32, punteros: u32) -> Result<(), Fallo> {
        for i in 0..4 * COLAS_QM {
            c.escribir(bases + i * 4, CONEXIONES_QM * 4 * (i % COLAS_QM));
            c.escribir64(punteros + i * 8, 0, 0)?;
        }
        Ok(())
    }

    /// Deja pasar las atenciones de los bloques, menos las que son normales.
    fn vigilar_bloques(&self, c: &Chip) {
        c.escribir(r::PXP_REG_PXP_INT_MASK_0, 0);
        c.escribir(r::PXP_REG_PXP_INT_MASK_1, if c.e1x() { 0 } else { 0x40 });
        c.escribir(r::BRB1_REG_BRB1_INT_MASK, 0xfc00);
        for registro in [
            r::DORQ_REG_DORQ_INT_MASK,
            r::CFC_REG_CFC_INT_MASK,
            r::QM_REG_QM_INT_MASK,
            r::TM_REG_TM_INT_MASK,
            r::XSDM_REG_XSDM_INT_MASK_0,
            r::XSDM_REG_XSDM_INT_MASK_1,
            r::XCM_REG_XCM_INT_MASK,
            r::USDM_REG_USDM_INT_MASK_0,
            r::USDM_REG_USDM_INT_MASK_1,
            r::UCM_REG_UCM_INT_MASK,
            r::GRCBASE_UPB + r::PB_REG_PB_INT_MASK,
            r::CSDM_REG_CSDM_INT_MASK_0,
            r::CSDM_REG_CSDM_INT_MASK_1,
            r::CCM_REG_CCM_INT_MASK,
            r::TSDM_REG_TSDM_INT_MASK_0,
            r::TSDM_REG_TSDM_INT_MASK_1,
            r::TCM_REG_TCM_INT_MASK,
            r::CDU_REG_CDU_INT_MASK,
            r::DMAE_REG_DMAE_INT_MASK,
        ] {
            c.escribir(registro, 0);
        }
        let mut bus = r::PXP2_PXP2_INT_MASK_0_REG_PGL_CPL_AFT
            | r::PXP2_PXP2_INT_MASK_0_REG_PGL_CPL_OF
            | r::PXP2_PXP2_INT_MASK_0_REG_PGL_PCIE_ATTN;
        if !c.e1x() {
            bus |= r::PXP2_PXP2_INT_MASK_0_REG_PGL_READ_BLOCKED | r::PXP2_PXP2_INT_MASK_0_REG_PGL_WRITE_BLOCKED;
            c.escribir(r::TSEM_REG_TSEM_INT_MASK_1, 0x07ff);
        }
        c.escribir(r::PXP2_REG_PXP2_INT_MASK_0, bus);
        c.escribir(r::PBF_REG_PBF_INT_MASK, 0x18);
    }

    /// Lo de este puerto; lo hace su primera función.
    pub fn puerto(&self, c: &mut Chip) -> Result<(), Fallo> {
        let p = c.puerto();
        let fase = (r::PHASE_PORT0 + p) as usize;
        c.escribir(r::NIG_REG_MASK_INTERRUPT_PORT0 + p * 4, 0);
        self.varios(c, &[r::BLOCK_MISC, r::BLOCK_PXP, r::BLOCK_PXP2], fase)?;
        if !c.e1x() {
            c.escribir(r::PGLUE_B_REG_INTERNAL_PFID_ENABLE_MASTER, 1);
        }
        self.varios(
            c,
            &[
                r::BLOCK_ATC,
                r::BLOCK_DMAE,
                r::BLOCK_PGLUE_B,
                r::BLOCK_QM,
                r::BLOCK_TCM,
                r::BLOCK_UCM,
                r::BLOCK_CCM,
                r::BLOCK_XCM,
            ],
            fase,
        )?;
        c.escribir(r::QM_REG_CONNNUM_0 + p * 4, CONEXIONES_QM / 16 - 1);
        self.varios(c, &[r::BLOCK_DORQ, r::BLOCK_BRB1], fase)?;
        if c.e1x() {
            let bajo = if self.mtu > 4096 {
                if c.un_puerto() { 160 } else { 96 + (self.mtu as u32).div_ceil(64) }
            } else if c.un_puerto() {
                80
            } else {
                160
            };
            c.escribir(r::BRB1_REG_PAUSE_LOW_THRESHOLD_0 + p * 4, bajo);
            c.escribir(r::BRB1_REG_PAUSE_HIGH_THRESHOLD_0 + p * 4, bajo + 56);
        }
        if c.cuatro_puertos {
            c.escribir(if p != 0 { r::BRB1_REG_MAC_GUARANTIED_1 } else { r::BRB1_REG_MAC_GUARANTIED_0 }, 40);
        }
        self.bloque(c, r::BLOCK_PRS, fase)?;
        if c.e3b0() {
            let registro =
                if p != 0 { r::PRS_REG_HDRS_AFTER_BASIC_PORT_1 } else { r::PRS_REG_HDRS_AFTER_BASIC_PORT_0 };
            c.escribir(registro, if self.etiqueta_exterior { 7 } else { 6 });
        }
        self.varios(
            c,
            &[
                r::BLOCK_TSDM,
                r::BLOCK_CSDM,
                r::BLOCK_USDM,
                r::BLOCK_XSDM,
                r::BLOCK_TSEM,
                r::BLOCK_USEM,
                r::BLOCK_CSEM,
                r::BLOCK_XSEM,
                r::BLOCK_UPB,
                r::BLOCK_XPB,
                r::BLOCK_PBF,
            ],
            fase,
        )?;
        if c.e1x() {
            // Sin pausa y con sitio para una trama gigante.
            c.escribir(r::PBF_REG_P0_PAUSE_ENABLE + p * 4, 0);
            c.escribir(r::PBF_REG_P0_ARB_THRSH + p * 4, 9040 / 16);
            c.escribir(r::PBF_REG_P0_INIT_CRD + p * 4, 9040 / 16 + 553 - 22);
            c.escribir(r::PBF_REG_INIT_P0 + p * 4, 1);
            espera::pausa_us(50);
            c.escribir(r::PBF_REG_INIT_P0 + p * 4, 0);
        }
        self.varios(c, &[r::BLOCK_CDU, r::BLOCK_CFC], fase)?;
        if c.e1() {
            c.escribir(r::HC_REG_LEADING_EDGE_0 + p * 8, 0);
            c.escribir(r::HC_REG_TRAILING_EDGE_0 + p * 8, 0);
        }
        self.varios(c, &[r::BLOCK_HC, r::BLOCK_IGU, r::BLOCK_MISC_AEU], fase)?;
        c.escribir(r::MISC_REG_AEU_MASK_ATTN_FUNC_0 + p * 4, if c.e1() { 0x7 } else { 0x17 });
        // La paridad de la memoria del MCP no cierra el paso al puerto.
        let (nig, pxp) = if p != 0 {
            (r::MISC_REG_AEU_ENABLE4_NIG_1, r::MISC_REG_AEU_ENABLE4_PXP_1)
        } else {
            (r::MISC_REG_AEU_ENABLE4_NIG_0, r::MISC_REG_AEU_ENABLE4_PXP_0)
        };
        c.quitar(nig, r::AEU_INPUTS_ATTN_BITS_MCP_LATCHED_SCPAD_PARITY);
        c.quitar(pxp, r::AEU_INPUTS_ATTN_BITS_MCP_LATCHED_SCPAD_PARITY);

        self.bloque(c, r::BLOCK_NIG, fase)?;
        if !c.e1x() {
            c.escribir(if p != 0 { r::NIG_REG_P1_HDRS_AFTER_BASIC } else { r::NIG_REG_P0_HDRS_AFTER_BASIC }, 6);
        }
        if c.e3() {
            c.escribir(if p != 0 { r::NIG_REG_LLH1_MF_MODE } else { r::NIG_REG_LLH_MF_MODE }, 0);
        } else {
            c.escribir(r::NIG_REG_XGXS_SERDES0_MODE_SEL + p * 4, 1);
        }
        if !c.e1() {
            c.escribir(r::NIG_REG_LLH0_BRB1_DRV_MASK_MF + p * 4, 0x2);
            if !c.e1x() {
                c.escribir(if p != 0 { r::NIG_REG_LLH1_CLS_TYPE } else { r::NIG_REG_LLH0_CLS_TYPE }, 0);
            }
            c.escribir(r::NIG_REG_LLFC_ENABLE_0 + p * 4, 0);
            c.escribir(r::NIG_REG_LLFC_OUT_EN_0 + p * 4, 0);
            c.escribir(r::NIG_REG_PAUSE_ENABLE_0 + p * 4, 1);
        }
        if c.leer(r::MISC_REG_SPIO_EVENT_EN) & r::MISC_SPIO_SPIO5 != 0 {
            let registro =
                if p != 0 { r::MISC_REG_AEU_ENABLE1_FUNC_1_OUT_0 } else { r::MISC_REG_AEU_ENABLE1_FUNC_0_OUT_0 };
            c.poner(registro, r::AEU_INPUTS_ATTN_BITS_SPIO5);
        }
        Ok(())
    }

    /// Lo que quedó a medias de una vida anterior de esta función.
    fn vaciar_funcion(&self, c: &Chip) -> Result<(), Fallo> {
        const PLAZO: u64 = 400_000;
        c.escribir(r::PGLUE_B_REG_INTERNAL_PFID_ENABLE_TARGET_READ, 1);
        let p = c.puerto();
        for (registro, que) in [
            (r::CFC_REG_NUM_LCIDS_INSIDE_PF, "contextos en uso"),
            (r::DORQ_REG_PF_USAGE_CNT, "timbres en uso"),
            (r::QM_REG_PF_USG_CNT_0 + 4 * c.pfid, "colas del QM en uso"),
            (r::TM_REG_LIN0_VNIC_UC + 4 * p, "temporizadores en uso"),
            (r::TM_REG_LIN0_NUM_SCANS + 4 * p, "recorridos de temporizadores"),
            (r::DMAE_REG_GO_C0 + 4 * (p * r::MAX_DMAE_C_PER_PORT + c.vn()), "una copia DMAE sin terminar"),
        ] {
            c.esperar(registro, u32::MAX, 0, PLAZO).map_err(|f| f.en(que))?;
        }
        // La limpieza final la hacen los procesadores y la anuncian aquí.
        let hecho = r::BAR_CSTRORM_INTMEM + self.mc.iro(163).en(c.pfid, 0);
        if c.leer(hecho) != 0 {
            return Err(Fallo::protocolo("la limpieza final de la función ya estaba anunciada"));
        }
        let orden = (self.mc.iro(66).base << r::SDM_OP_GEN_COMP_PARAM_SHIFT) & r::SDM_OP_GEN_COMP_PARAM
            | (self.mc.iro(67).base << r::SDM_OP_GEN_COMP_TYPE_SHIFT) & r::SDM_OP_GEN_COMP_TYPE
            | (c.pfid << r::SDM_OP_GEN_AGG_VECT_IDX_SHIFT) & r::SDM_OP_GEN_AGG_VECT_IDX
            | 1 << r::SDM_OP_GEN_AGG_VECT_IDX_VALID_SHIFT;
        c.escribir(r::XSDM_REG_OPERATION_GEN, orden);
        c.esperar(hecho, u32::MAX, 1, PLAZO).map_err(|f| f.en("la limpieza final de la función"))?;
        c.escribir(hecho, 0);
        self.vaciar_envio(c, PLAZO);
        espera::pausa_ms(100);
        c.escribir(r::PGLUE_B_REG_INTERNAL_PFID_ENABLE_MASTER, 1);
        Ok(())
    }

    /// Espera a que salga lo que el bloque de envío tenía: líneas y créditos.
    fn vaciar_envio(&self, c: &Chip, plazo: u64) {
        let b0 = c.e3b0();
        let lineas = if b0 {
            [
                (r::PBF_REG_TQ_OCCUPANCY_Q0, r::PBF_REG_TQ_LINES_FREED_CNT_Q0),
                (r::PBF_REG_TQ_OCCUPANCY_Q1, r::PBF_REG_TQ_LINES_FREED_CNT_Q1),
                (r::PBF_REG_TQ_OCCUPANCY_LB_Q, r::PBF_REG_TQ_LINES_FREED_CNT_LB_Q),
            ]
        } else {
            [
                (r::PBF_REG_P0_TQ_OCCUPANCY, r::PBF_REG_P0_TQ_LINES_FREED_CNT),
                (r::PBF_REG_P1_TQ_OCCUPANCY, r::PBF_REG_P1_TQ_LINES_FREED_CNT),
                (r::PBF_REG_P4_TQ_OCCUPANCY, r::PBF_REG_P4_TQ_LINES_FREED_CNT),
            ]
        };
        for (ocupadas, libres) in lineas {
            let faltan = c.leer(ocupadas);
            let antes = c.leer(libres);
            espera::hasta(plazo, || c.leer(ocupadas) == 0 || c.leer(libres).wrapping_sub(antes) >= faltan);
        }
        let creditos = if b0 {
            [
                (r::PBF_REG_INIT_CRD_Q0, r::PBF_REG_CREDIT_Q0, r::PBF_REG_INTERNAL_CRD_FREED_CNT_Q0),
                (r::PBF_REG_INIT_CRD_Q1, r::PBF_REG_CREDIT_Q1, r::PBF_REG_INTERNAL_CRD_FREED_CNT_Q1),
                (r::PBF_REG_INIT_CRD_LB_Q, r::PBF_REG_CREDIT_LB_Q, r::PBF_REG_INTERNAL_CRD_FREED_CNT_LB_Q),
            ]
        } else {
            [
                (r::PBF_REG_P0_INIT_CRD, r::PBF_REG_P0_CREDIT, r::PBF_REG_P0_INTERNAL_CRD_FREED_CNT),
                (r::PBF_REG_P1_INIT_CRD, r::PBF_REG_P1_CREDIT, r::PBF_REG_P1_INTERNAL_CRD_FREED_CNT),
                (r::PBF_REG_P4_INIT_CRD, r::PBF_REG_P4_CREDIT, r::PBF_REG_P4_INTERNAL_CRD_FREED_CNT),
            ]
        };
        for (total, credito, libres) in creditos {
            let entero = c.leer(total);
            let faltan = entero.wrapping_sub(c.leer(credito));
            let antes = c.leer(libres);
            espera::hasta(plazo, || c.leer(credito) == entero || c.leer(libres).wrapping_sub(antes) >= faltan);
        }
    }

    /// Lo de esta función.
    pub fn funcion(&self, c: &mut Chip) -> Result<(), Fallo> {
        let p = c.puerto();
        let f = c.pfid;
        let fase = (r::PHASE_PF0 + f) as usize;
        if c.e1x() {
            c.poner(if p != 0 { r::HC_REG_CONFIG_1 } else { r::HC_REG_CONFIG_0 }, r::HC_CONFIG_0_REG_MSI_ATTN_EN_0);
        } else {
            self.vaciar_funcion(c)?;
        }
        self.varios(c, &[r::BLOCK_PXP, r::BLOCK_PXP2], fase)?;

        // La tabla de páginas: primero los contextos y luego las colas.
        let base = f * (LINEAS_ILT / 8);
        linea_ilt(c, base, self.paginas.bus_contexto(0))?;
        for i in 0..LINEAS_QM {
            linea_ilt(c, base + 1 + i as u32, self.paginas.colas.bus_en(i * PAGINA))?;
        }
        let (cdu, qm) = ((base, base), (base + 1, base + LINEAS_QM as u32));
        if c.e1() {
            c.escribir(r::PXP2_REG_PSWRQ_CDU0_L2P + f * 4, cdu.1 << 10 | cdu.0);
            c.escribir(r::PXP2_REG_PSWRQ_QM0_L2P + f * 4, qm.1 << 10 | qm.0);
        } else {
            c.escribir(r::PXP2_REG_RQ_CDU_FIRST_ILT, cdu.0);
            c.escribir(r::PXP2_REG_RQ_CDU_LAST_ILT, cdu.1);
            c.escribir(r::PXP2_REG_RQ_QM_FIRST_ILT, qm.0);
            c.escribir(r::PXP2_REG_RQ_QM_LAST_ILT, qm.1);
        }
        // Solo red: el buscador de conexiones no hace falta.
        c.escribir(r::PRS_REG_NIC_MODE, 1);

        if !c.e1x() {
            espera::pausa_ms(20);
            c.escribir(r::PGLUE_B_REG_INTERNAL_PFID_ENABLE_MASTER, 1);
            let uno = if self.msix { 0 } else { r::IGU_PF_CONF_SINGLE_ISR_EN };
            c.escribir(r::IGU_REG_PF_CONFIGURATION, r::IGU_PF_CONF_FUNC_EN | uno);
        }
        c.dmae_lista = true;
        self.bloque(c, r::BLOCK_PGLUE_B, fase)?;
        limpiar_errores_pglue(c);
        self.varios(
            c,
            &[
                r::BLOCK_ATC,
                r::BLOCK_DMAE,
                r::BLOCK_NIG,
                r::BLOCK_SRC,
                r::BLOCK_MISC,
                r::BLOCK_TCM,
                r::BLOCK_UCM,
                r::BLOCK_CCM,
                r::BLOCK_XCM,
                r::BLOCK_TSEM,
                r::BLOCK_USEM,
                r::BLOCK_CSEM,
                r::BLOCK_XSEM,
            ],
            fase,
        )?;
        if !c.e1x() {
            c.escribir(r::QM_REG_PF_EN, 1);
            for registro in [
                r::TSEM_REG_VFPF_ERR_NUM,
                r::USEM_REG_VFPF_ERR_NUM,
                r::CSEM_REG_VFPF_ERR_NUM,
                r::XSEM_REG_VFPF_ERR_NUM,
            ] {
                c.escribir(registro, r::BNX2X_MAX_NUM_OF_VFS + f);
            }
        }
        self.varios(c, &[r::BLOCK_QM, r::BLOCK_TM, r::BLOCK_DORQ], fase)?;
        c.escribir(r::DORQ_REG_MODE_ACT, 1);
        self.varios(
            c,
            &[
                r::BLOCK_BRB1,
                r::BLOCK_PRS,
                r::BLOCK_TSDM,
                r::BLOCK_CSDM,
                r::BLOCK_USDM,
                r::BLOCK_XSDM,
                r::BLOCK_UPB,
                r::BLOCK_XPB,
                r::BLOCK_PBF,
            ],
            fase,
        )?;
        if !c.e1x() {
            c.escribir(r::PBF_REG_DISABLE_PF, 0);
        }
        self.varios(c, &[r::BLOCK_CDU, r::BLOCK_CFC], fase)?;
        if !c.e1x() {
            c.escribir(r::CFC_REG_WEAK_ENABLE_PF, 1);
        }
        self.bloque(c, r::BLOCK_MISC_AEU, fase)?;
        if c.e1x() {
            if !c.e1() {
                c.escribir(r::MISC_REG_AEU_GENERAL_ATTN_12 + f * 4, 0);
                c.escribir(r::HC_REG_LEADING_EDGE_0 + p * 8, 0);
                c.escribir(r::HC_REG_TRAILING_EDGE_0 + p * 8, 0);
            }
            self.bloque(c, r::BLOCK_HC, fase)?;
        } else {
            c.escribir(r::MISC_REG_AEU_GENERAL_ATTN_12 + f * 4, 0);
            c.escribir(r::IGU_REG_LEADING_EDGE_LATCH, 0);
            c.escribir(r::IGU_REG_TRAILING_EDGE_LATCH, 0);
            self.bloque(c, r::BLOCK_IGU, fase)?;
            self.bloques.vaciar(c);
        }
        c.escribir(0x2114, u32::MAX);
        c.escribir(0x2120, u32::MAX);

        if c.e1x() {
            // Leer y volver a escribir la memoria del HC le pone la paridad.
            let medida = r::HC_REG_MAIN_MEMORY_SIZE / 2 * 4;
            let base = r::HC_REG_MAIN_MEMORY + p * medida;
            c.leer(r::HC_REG_HC_PRTY_STS_CLR);
            let mut par = [0u32; 2];
            for en in (base..base + medida).step_by(8) {
                c.leer_ancho(en, &mut par)?;
                c.escribir_ancho(en, &par)?;
            }
            c.leer(r::HC_REG_HC_PRTY_STS_CLR);
        }
        Ok(())
    }
}

/// La versión del programa que ya corre en el procesador X, si hay alguno.
pub fn version_cargada(c: &Chip) -> u32 {
    c.leer(r::XSEM_REG_PRAM)
}

/// La que carga este controlador, tal como la enseña el chip.
pub const VERSION_PROPIA: u32 = 7 | 13 << 8 | 21 << 16;

/// Los bloques con error de paridad, para el informe.
pub fn paridades(c: &Chip) -> Vec<u32> {
    let g = indice(c.generacion);
    PARIDADES.iter().chain(&PARIDADES_X).filter(|p| p.existen[g] != 0).map(|p| c.leer(p.mascara)).collect()
}
