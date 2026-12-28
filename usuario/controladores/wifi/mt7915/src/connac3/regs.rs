//! Registros de los MT7996, MT7992 y MT7990 y cómo se llega a ellos desde el
//! BAR: ventanas fijas y tres ventanas móviles.

use controlador::pci::Registros;

/// Cuál de los tres es.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Variante {
    Mt7996,
    Mt7992,
    Mt7990,
}

impl Variante {
    /// El BAR tiene que llegar al registro de ventana móvil más lejano.
    pub fn bar_minimo(self) -> usize {
        match self {
            Variante::Mt7996 | Variante::Mt7992 => 0x15_6000,
            Variante::Mt7990 => 0x1f_9000,
        }
    }

    /// El número que la calibración grabada lleva al principio.
    pub fn id(self) -> u16 {
        match self {
            Variante::Mt7996 => 0x7990,
            Variante::Mt7992 => 0x7992,
            Variante::Mt7990 => 0x7993,
        }
    }

    /// Las bandas de MAC que tiene.
    pub fn bandas(self) -> usize {
        match self {
            Variante::Mt7996 => 3,
            Variante::Mt7992 | Variante::Mt7990 => 2,
        }
    }

    pub fn traductor(self) -> mediatek_wifi::pcie::Traductor {
        match self {
            Variante::Mt7996 => traducir_7996,
            Variante::Mt7992 => traducir_7992,
            Variante::Mt7990 => traducir_7990,
        }
    }
}

/// Dirección del chip, desplazamiento en el BAR y tamaño; las de los tres.
const VENTANAS: [(u32, u32, u32); 44] = [
    (0x0040_0000, 0x80000, 0x10000),
    (0x5400_0000, 0x02000, 0x1000),
    (0x5500_0000, 0x03000, 0x1000),
    (0x5600_0000, 0x04000, 0x1000),
    (0x5700_0000, 0x05000, 0x1000),
    (0x5800_0000, 0x06000, 0x1000),
    (0x5900_0000, 0x07000, 0x1000),
    (0x8002_0000, 0xb0000, 0x10000),
    (0x8102_0000, 0xc0000, 0x10000),
    (0x820c_0000, 0x08000, 0x4000),
    (0x820c_4000, 0xa8000, 0x4000),
    (0x820c_8000, 0x0c000, 0x2000),
    (0x820c_a000, 0x26000, 0x2000),
    (0x820c_e000, 0x21c00, 0x0200),
    (0x820c_f000, 0x22000, 0x1000),
    (0x820d_0000, 0x30000, 0x10000),
    (0x820e_0000, 0x20000, 0x0400),
    (0x820e_1000, 0x20400, 0x0200),
    (0x820e_2000, 0x20800, 0x0400),
    (0x820e_3000, 0x20c00, 0x0400),
    (0x820e_4000, 0x21000, 0x0400),
    (0x820e_5000, 0x21400, 0x0800),
    (0x820e_7000, 0x21e00, 0x0200),
    (0x820e_9000, 0x23400, 0x0200),
    (0x820e_a000, 0x24000, 0x0200),
    (0x820e_b000, 0x24200, 0x0400),
    (0x820e_c000, 0x24600, 0x0200),
    (0x820e_d000, 0x24800, 0x0800),
    (0x820f_0000, 0xa0000, 0x0400),
    (0x820f_1000, 0xa0600, 0x0200),
    (0x820f_2000, 0xa0800, 0x0400),
    (0x820f_3000, 0xa0c00, 0x0400),
    (0x820f_4000, 0xa1000, 0x0400),
    (0x820f_5000, 0xa1400, 0x0800),
    (0x820f_7000, 0xa1e00, 0x0200),
    (0x820f_9000, 0xa3400, 0x0200),
    (0x820f_a000, 0xa4000, 0x0200),
    (0x820f_b000, 0xa4200, 0x0400),
    (0x820f_c000, 0xa4600, 0x0200),
    (0x820f_d000, 0xa4800, 0x0800),
    (0x7c02_0000, 0xd0000, 0x10000),
    (0x7c06_0000, 0xe0000, 0x10000),
    (0x7c00_0000, 0xf0000, 0x10000),
    (0x820c_c000, 0x0e000, 0x1000),
];

/// Las de los MT7996 y MT7992 que el MT7990 pone en otro sitio o no tiene.
const SOLO_7996: [(u32, u32, u32); 4] = [
    (0x0041_0000, 0x90000, 0x10000),
    (0x4000_0000, 0x70000, 0x10000),
    (0x820b_0000, 0xae000, 0x1000),
    (0x7403_0000, 0x10000, 0x1000),
];

const SOLO_7990: [(u32, u32, u32); 14] = [
    (0x8103_0000, 0xae000, 0x100),
    (0x8103_1000, 0xae100, 0x100),
    (0x8103_2000, 0xae200, 0x100),
    (0x8103_3000, 0xae300, 0x100),
    (0x8103_4000, 0xae400, 0x100),
    (0x8104_0000, 0x12_0000, 0x1000),
    (0x8105_0000, 0x12_1000, 0x1000),
    (0x8106_0000, 0x12_2000, 0x1000),
    (0x8107_0000, 0x12_3000, 0x1000),
    (0x8001_0000, 0x12_4000, 0x1000),
    (0x2002_0000, 0xd0000, 0x10000),
    (0x2006_0000, 0xe0000, 0x10000),
    (0x7002_0000, 0x1f_0000, 0x9000),
    (0x820c_c000, 0x0e000, 0x2000),
];

/// La base de los registros de ventana móvil.
const CONN_BUS: usize = 0x15_5000;
/// La ventana de la zona CBTOP del MT7990 y el registro que la coloca.
const REMAPEO_CBTOP: usize = 0x1f_6554;
const BASE_CBTOP: usize = 0x1c_0000;

fn en_ventanas(ventanas: &[(u32, u32, u32)], direccion: u32) -> Option<usize> {
    ventanas.iter().find_map(|&(chip, bar, tam)| {
        let o = direccion.checked_sub(chip)?;
        (o < tam).then(|| bar.saturating_add(o) as usize)
    })
}

/// Pone `valor` en los bits `mascara` del registro que coloca una ventana.
fn colocar(r: &Registros, registro: usize, mascara: u32, valor: u32) -> Option<()> {
    if r.largo() < registro + 4 {
        return None;
    }
    let v = (r.leer32(registro) & !mascara) | ((valor << mascara.trailing_zeros()) & mascara);
    r.escribir32(registro, v);
    // La lectura asienta la escritura antes de usar la ventana.
    let _ = r.leer32(registro);
    Some(())
}

fn traducir(r: &Registros, direccion: u32, v: Variante) -> Option<usize> {
    if direccion < 0x10_0000 {
        return Some(direccion as usize);
    }
    let propias: &[(u32, u32, u32)] = if v == Variante::Mt7990 { &SOLO_7990 } else { &SOLO_7996 };
    if let Some(o) = en_ventanas(propias, direccion).or_else(|| en_ventanas(&VENTANAS, direccion)) {
        return Some(o);
    }
    // La dirección «conn infra» del procesador, pasada a la suya.
    let fin_infra = if v == Variante::Mt7990 { 0x7cff_ffff } else { 0x7c3f_ffff };
    let fin_cbtop = if v == Variante::Mt7990 { 0x7fff_ffff } else { 0x77ff_ffff };
    let (direccion, infra) = if (0x7c00_0000..=fin_infra).contains(&direccion) {
        (direccion - 0x7c00_0000 + 0x1800_0000, true)
    } else {
        (direccion, false)
    };
    let cbtop = (0x7000_0000..=fin_cbtop).contains(&direccion) || direccion >= 0xf000_0000;
    let l1 = infra || (0x1800_0000..=0x18bf_ffff).contains(&direccion) || (cbtop && v != Variante::Mt7990);
    let bajo = (direccion & 0xffff) as usize;
    if l1 {
        let (desplazamiento, mascara, base) = match v {
            Variante::Mt7996 => (0x24, 0xffff_0000, 0x13_0000),
            _ => (0x8, 0x0000_ffff, 0x4_0000),
        };
        colocar(r, CONN_BUS + desplazamiento, mascara, direccion >> 16)?;
        return Some(base + bajo);
    }
    if cbtop {
        colocar(r, REMAPEO_CBTOP, 0xffff, direccion >> 16)?;
        return Some(BASE_CBTOP + bajo);
    }
    if v == Variante::Mt7990 {
        colocar(r, 0x1b8, 0xffff, direccion >> 16)?;
        Some(0x11_0000 + bajo)
    } else {
        colocar(r, 0x1b4, 0x000f_ffff, direccion >> 12)?;
        Some(0x1000 + (direccion & 0xfff) as usize)
    }
}

fn traducir_7996(r: &Registros, direccion: u32) -> Option<usize> {
    traducir(r, direccion, Variante::Mt7996)
}

fn traducir_7992(r: &Registros, direccion: u32) -> Option<usize> {
    traducir(r, direccion, Variante::Mt7992)
}

fn traducir_7990(r: &Registros, direccion: u32) -> Option<usize> {
    traducir(r, direccion, Variante::Mt7990)
}

// --- Propiedad, estado y reinicio ---

/// Propiedad del chip entre el controlador y el firmware.
pub const LPCR_HOST: u32 = 0xe0010;
pub const LPCR_FW_OWN: u32 = 1 << 0;
pub const LPCR_DRV_OWN: u32 = 1 << 1;
pub const LPCR_FW_OWN_STAT: u32 = 1 << 2;
pub const LPCR_HOST_IRQ_STAT: u32 = 0xe0014;
pub const TOP_MISC: u32 = 0xe00f0;
pub const FW_STATE: u32 = 0x7;
pub const FW_STATE_DESCARGA: u32 = 1;
pub const FW_STATE_TRANSMITE: u32 = 3;
pub const FW_STATE_LISTO: u32 = 7;
pub const SUBSYS_RST: u32 = 0x7002_8600;
pub const L05_RST: u32 = 0x7002_8550;
pub const L05_RST_WF: u32 = 0x1f;
pub const PAD_GPIO: u32 = 0x7000_56f0;
/// El PLL de cada banda, que el MT7992 trae con un bit de más.
pub const AFE_PLL03: u32 = 0x1804_302c;
pub const AFE_PLL03_MSB_EN: u32 = 1 << 1;
pub const SWDEF_MODE: u32 = 0x0040_1400 + 0x3c;
pub const HW_REV: u32 = 0x7001_0204;

// --- Interrupciones ---

pub const PCIE_MAC_INT_ENABLE: u32 = 0x7403_0188;
pub const INT_FUENTE: u32 = 0xd4200;
pub const INT_MASCARA: u32 = 0xd4204;
pub const INT_MCU_CMD: u32 = 1 << 29;
pub const INT_RX_WM: u32 = 1 << 0;
pub const INT_RX_WA: u32 = 1 << 1;
pub const INT_RX_WA_PRINCIPAL: u32 = 1 << 2;
pub const INT_RX_WA_EXTRA: u32 = 1 << 3;
pub const INT_RX_BANDA0: u32 = 1 << 12;
pub const INT_RX_BANDA_ALTA: u32 = 1 << 13;
pub const INT_RX_LIBRES_7990: u32 = 1 << 14;
pub const INT_TX_WA: u32 = 1 << 22;
pub const INT_TX_DESCARGA: u32 = 1 << 26;
pub const INT_TX_WM: u32 = 1 << 27;
/// Lo que el firmware avisa por registro: errores y perro guardián.
pub const MCU_CMD: u32 = 0xd41f0;
pub const MCU_CMD_GRAVE: u32 = (3 << 30) | 0x3e;

// --- WFDMA ---

pub const WFDMA0: u32 = 0xd4000;
pub const RST: u32 = 0x100;
pub const RST_LOGICA: u32 = 1 << 4;
pub const RST_DMASHDL: u32 = 1 << 5;
pub const BUSY_ENA: u32 = 0x13c;
pub const BUSY_ENA_TODO: u32 = 0x7;
pub const GLO_CFG: u32 = 0x208;
pub const GLO_TX_DMA_EN: u32 = 1 << 0;
pub const GLO_RX_DMA_EN: u32 = 1 << 2;
pub const GLO_OMIT_RX_INFO_PFET2: u32 = 1 << 21;
pub const GLO_EXT_EN: u32 = 1 << 26;
pub const GLO_OMIT_RX_INFO: u32 = 1 << 27;
pub const GLO_OMIT_TX_INFO: u32 = 1 << 28;
pub const RST_DTX_PTR: u32 = 0x20c;
pub const PRI_DLY_INT_CFG0: u32 = 0x2f0;
pub const PRI_DLY_INT_CFG1: u32 = 0x2f4;
pub const PRI_DLY_INT_CFG2: u32 = 0x2f8;
pub const PAUSA_RX_45: u32 = 0x268;
pub const PAUSA_RX_67: u32 = 0x26c;
pub const PAUSA_RX_89: u32 = 0x270;
pub const PAUSA_RX_RRO: u32 = 0x27c;
pub const GLO_CFG_EXT0: u32 = 0x2b0;
pub const EXT0_RX_WB_RXD: u32 = 1 << 18;
pub const EXT0_WED_MERGE: u32 = 1 << 14;
pub const GLO_CFG_EXT1: u32 = 0x2b4;
pub const EXT1_CALC_MODE: u32 = 1 << 31;
pub const EXT1_TX_FCTRL: u32 = 1 << 28;
pub const HIF_MISC: u32 = 0xd7044;
pub const HIF_MISC_OCUPADO: u32 = 1 << 0;
/// Primer anillo de envío y primero de recepción, 0x10 cada uno.
pub const ANILLOS_TX: u32 = 0x300;
pub const ANILLOS_RX: u32 = 0x500;
/// Precarga de cada anillo, 4 bytes cada una.
pub const PRECARGA_TX: u32 = 0x600;
pub const PRECARGA_RX: u32 = 0x680;

pub const COLA_DESCARGA: u32 = 16;
pub const COLA_WM: u32 = 17;
pub const COLA_DATOS0: u32 = 18;
pub const COLA_DATOS1: u32 = 19;
pub const COLA_WA: u32 = 20;

// --- MAC, por banda ---

const BASES_AGG: [u32; 3] = [0x820e_2000, 0x820f_2000, 0x830e_2000];
const BASES_RMAC: [u32; 3] = [0x820e_5000, 0x820f_5000, 0x830e_5000];
const BASES_WTBLOFF: [u32; 3] = [0x820e_9000, 0x820f_9000, 0x830e_9000];

pub fn agg(banda: u8) -> u32 {
    BASES_AGG[usize::from(banda) % 3]
}

pub fn rmac(banda: u8) -> u32 {
    BASES_RMAC[usize::from(banda) % 3]
}

pub fn wtbloff(banda: u8) -> u32 {
    BASES_WTBLOFF[usize::from(banda) % 3]
}

pub const AGG_ACR4: u32 = 0x3c;
pub const AGG_PPDU_TXS2H: u32 = 1 << 1;

/// Qué tramas descarta la radio.
pub const RFCR: u32 = 0x000;
pub const RF_FCS: u32 = 1 << 1;
pub const RF_A3_MAC: u32 = 1 << 8;
pub const RF_A3_BSSID: u32 = 1 << 9;
pub const RF_CTL_RSV: u32 = 1 << 13;
pub const RF_CTS: u32 = 1 << 14;
pub const RF_RTS: u32 = 1 << 15;
pub const RF_OTRA_UNIDIFUSION: u32 = 1 << 18;
pub const RF_OTRO_TIM: u32 = 1 << 19;
pub const RFCR1: u32 = 0x004;
/// Los de control que se descartan con `RF_CTL_RSV`.
pub const RF1_CONTROL: u32 = 0x1f0;
pub const RF1_TF_AJENAS: u32 = 1 << 22;
pub const MIB_AIRTIME0: u32 = 0x380;
pub const MIB_AIRTIME0_CAMPOS: u32 = 0x001f_ffff;
pub const MIB_ED_DESPLAZAMIENTO: u32 = 4 << 16;
pub const MIB_AIRTIME1: u32 = 0x384;
pub const MIB_AIRTIME3: u32 = 0x38c;
pub const MIB_AIRTIME4: u32 = 0x390;
pub const RSVD0: u32 = 0x3e0;
pub const EIFS_CLR: u32 = 1 << 21;
pub const WTBLOFF_RSCR: u32 = 0x008;
pub const RSCR_RCPI_CAMPOS: u32 = (3 << 30) | (3 << 24);
pub const RSCR_RCPI_PARAM: u32 = 3 << 24;
pub const WTBLOFF_ACR: u32 = 0x010;
pub const ADM_BACKOFFTIME: u32 = 1 << 29;

pub const MDP_DCR2: u32 = 0x820c_c8e8;
pub const MDP_TRANS_SHORT: u32 = 1 << 2;

/// Vaciado de una fila de la tabla de estaciones.
pub const WTBL_UPDATE: u32 = 0x820d_4000 + 0x380;
pub const WTBL_UPDATE_7990: u32 = 0x820d_4000 + 0x410;
pub const WTBL_IDX: u32 = 0xfff;
pub const WTBL_LIMPIAR_ADM: u32 = 1 << 14;
pub const WTBL_OCUPADO: u32 = 1 << 31;
