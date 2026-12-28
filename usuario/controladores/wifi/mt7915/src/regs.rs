//! Registros del MT7915 (DBDC PCIe) y del MT7916, y cómo se llega a ellos
//! desde el BAR.

use controlador::pci::Registros;

// --- Direcciones que cambian entre los dos ---

/// Lo que el controlador elige al abrir según el chip.
#[derive(Clone, Copy)]
pub struct Mapa {
    pub int_fuente: u32,
    pub int_mascara: u32,
    /// Eventos que el firmware manda por registro (errores y perro guardián).
    pub mcu_cmd: u32,
    pub swdef_modo: u32,
    pub wtbl_update: u32,
    pub tmac_ctcr0: u32,
    pub mdp_bnrcfr0: u32,
    pub mdp_bnrcfr1: u32,
    /// Largo máximo de recepción del repartidor (MDP).
    pub mdp_largo: u32,
    /// Filas de la tabla de estaciones.
    pub filas: u16,
}

pub const MAPA_7915: Mapa = Mapa {
    int_fuente: 0xd7010,
    int_mascara: 0xd7014,
    mcu_cmd: 0xd51f0,
    swdef_modo: 0x41f200 + 0x3c,
    wtbl_update: 0x820d_4000 + 0x030,
    tmac_ctcr0: 0x0f4,
    mdp_bnrcfr0: 0x070,
    mdp_bnrcfr1: 0x074,
    mdp_largo: 0x400,
    filas: 288,
};

pub const MAPA_7916: Mapa = Mapa {
    int_fuente: 0xd4200,
    int_mascara: 0xd4204,
    mcu_cmd: 0xd41f0,
    swdef_modo: 0x41_1400 + 0x3c,
    wtbl_update: 0x820d_4000 + 0x230,
    tmac_ctcr0: 0x114,
    mdp_bnrcfr0: 0x090,
    mdp_bnrcfr1: 0x094,
    mdp_largo: 0x680,
    filas: 544,
};

// --- Ventanas del BAR ---

/// Dirección del chip, desplazamiento en el BAR y tamaño; las comunes.
const VENTANAS: [(u32, u32, u32); 38] = [
    (0x0040_0000, 0x80000, 0x10000),
    (0x0041_0000, 0x90000, 0x10000),
    (0x5400_0000, 0x02000, 0x1000),
    (0x5500_0000, 0x03000, 0x1000),
    (0x5800_0000, 0x06000, 0x1000),
    (0x5900_0000, 0x07000, 0x1000),
    (0x8002_0000, 0xb0000, 0x10000),
    (0x8102_0000, 0xc0000, 0x10000),
    (0x820c_0000, 0x08000, 0x4000),
    (0x820c_8000, 0x0c000, 0x2000),
    (0x820c_c000, 0x0e000, 0x2000),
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
];

const SOLO_7915: [(u32, u32, u32); 3] = [(0x4000_0000, 0x70000, 0x10000), (0x7c00_0000, 0xf0000, 0x10000), (0x7c02_0000, 0xd0000, 0x10000)];

const SOLO_7916: [(u32, u32, u32); 5] = [
    (0x5600_0000, 0x04000, 0x1000),
    (0x5700_0000, 0x05000, 0x1000),
    (0x820b_0000, 0xae000, 0x1000),
    (0x820c_4000, 0xa8000, 0x1000),
    (0x820c_a000, 0x26000, 0x2000),
];

/// La ventana móvil (L1): el registro que la coloca y dónde se ve.
const REMAP_L1_7915: usize = 0xf11ac;
const REMAP_L1_7916: usize = 0xfe260;
const REMAP_BASE_L1: usize = 0xe0000;

/// El tamaño mínimo del BAR: cubre el registro de la ventana móvil.
pub const BAR_MINIMO: usize = 0x10_0000;

fn en_ventanas(ventanas: &[(u32, u32, u32)], direccion: u32) -> Option<usize> {
    ventanas.iter().find_map(|&(chip, bar, tam)| {
        let o = direccion.checked_sub(chip)?;
        (o < tam).then(|| bar.saturating_add(o) as usize)
    })
}

fn movil(r: &Registros, registro: usize, direccion: u32) -> Option<usize> {
    if r.largo() < registro + 4 {
        return None;
    }
    let v = (r.leer32(registro) & 0xffff_0000) | (direccion >> 16);
    r.escribir32(registro, v);
    // La lectura asienta la escritura antes de usar la ventana.
    let _ = r.leer32(registro);
    Some(REMAP_BASE_L1 + (direccion & 0xffff) as usize)
}

/// La dirección «conn infra» que ve el procesador del chip, pasada a la suya.
fn infra(direccion: u32, fin: u32) -> Option<u32> {
    (0x7c00_0000..=fin).contains(&direccion).then(|| direccion - 0x7c00_0000 + 0x1800_0000)
}

/// ¿Se llega por la ventana móvil?
fn es_movil(direccion: u32, fin_cbtop: u32) -> bool {
    (0x1800_0000..=0x18bf_ffff).contains(&direccion) || (0x7000_0000..=fin_cbtop).contains(&direccion) || direccion >= 0xf000_0000
}

pub fn traducir_7915(r: &Registros, direccion: u32) -> Option<usize> {
    if direccion < 0x10_0000 {
        return Some(direccion as usize);
    }
    if let Some(o) = en_ventanas(&VENTANAS, direccion).or_else(|| en_ventanas(&SOLO_7915, direccion)) {
        return Some(o);
    }
    let direccion = infra(direccion, 0x7c3f_ffff).unwrap_or(direccion);
    if es_movil(direccion, 0x77ff_ffff) { movil(r, REMAP_L1_7915, direccion) } else { None }
}

pub fn traducir_7916(r: &Registros, direccion: u32) -> Option<usize> {
    if direccion < 0x10_0000 {
        return Some(direccion as usize);
    }
    if let Some(o) = en_ventanas(&VENTANAS, direccion).or_else(|| en_ventanas(&SOLO_7916, direccion)) {
        return Some(o);
    }
    let direccion = infra(direccion, 0x7c08_5fff).unwrap_or(direccion);
    if es_movil(direccion, 0x7fff_ffff) { movil(r, REMAP_L1_7916, direccion) } else { None }
}

// --- WFDMA ---

/// El motor 0 (los dos chips) y el 1 (solo el 7915: por él van sus órdenes).
pub const WFDMA0: u32 = 0xd4000;
pub const WFDMA1: u32 = 0xd5000;
pub const RST: u32 = 0x100;
pub const RST_LOGICA: u32 = 1 << 4;
pub const RST_DMASHDL: u32 = 1 << 5;
pub const BUSY_ENA: u32 = 0x13c;
pub const BUSY_ENA_TODO: u32 = 0x7;
pub const GLO_CFG: u32 = 0x208;
pub const GLO_TX_DMA_EN: u32 = 1 << 0;
pub const GLO_RX_DMA_EN: u32 = 1 << 2;
pub const GLO_OMIT_RX_INFO_PFET2: u32 = 1 << 21;
pub const GLO_OMIT_RX_INFO: u32 = 1 << 27;
pub const GLO_OMIT_TX_INFO: u32 = 1 << 28;
pub const RST_DTX_PTR: u32 = 0x20c;
pub const PRI_DLY_INT_CFG0: u32 = 0x2f0;
pub const PRI_DLY_INT_CFG1: u32 = 0x2f4;
pub const PRI_DLY_INT_CFG2: u32 = 0x2f8;
/// Primer anillo de envío y primero de recepción, 0x10 cada uno.
pub const ANILLOS_TX: u32 = 0x300;
pub const ANILLOS_RX: u32 = 0x500;
/// Precarga de cada anillo, 4 bytes cada una.
pub const PRECARGA_TX: u32 = 0x600;
pub const PRECARGA_RX: u32 = 0x680;

pub const COLA_DESCARGA: u32 = 16;
pub const COLA_WM: u32 = 17;
pub const COLA_BANDA0: u32 = 18;
pub const COLA_BANDA1: u32 = 19;
pub const COLA_WA: u32 = 20;

pub const HIF_MISC: u32 = 0x1802_7044;
pub const HIF_MISC_OCUPADO: u32 = 1 << 0;
pub const HOST_CONFIG: u32 = 0x1802_7030;
pub const HOST_CONFIG_WED: u32 = 1 << 1;
pub const PCIE_MAC_INT_ENABLE: u32 = 0x7403_0188;

// --- Interrupciones ---

pub const INT_MCU_CMD: u32 = 1 << 29;
/// Las causas que se piden: recepción de datos y del MCU, envíos terminados y
/// eventos por registro.
pub const INT_7915: u32 = 1 << 16 | 1 << 17 | 1 << 0 | 1 << 1 | 1 << 2 | 1 << 15 | 1 << 26 | 1 << 27 | 1 << 30 | 1 << 31 | INT_MCU_CMD;
pub const INT_7916: u32 = 1 << 22 | 1 << 23 | 1 << 0 | 1 << 1 | 1 << 2 | 1 << 3 | 1 << 25 | 1 << 26 | 1 << 27 | 1 << 30 | 1 << 31 | INT_MCU_CMD;
/// Error del MCU o su perro guardián.
pub const MCU_CMD_GRAVE: u32 = 0x3e | 0xc000_0000;

// --- Propiedad del chip, arranque y reinicio ---

pub const LPCR_HOST: u32 = 0x1806_0010;
pub const LPCR_FW_OWN: u32 = 1 << 0;
pub const LPCR_DRV_OWN: u32 = 1 << 1;
pub const LPCR_FW_OWN_STAT: u32 = 1 << 2;
pub const LPCR_HOST_IRQ_STAT: u32 = 0x1806_0014;
pub const TOP_MISC: u32 = 0x1806_00f0;
pub const FW_STATE: u32 = 0x7;
pub const FW_STATE_DESCARGA: u32 = 1;
pub const FW_STATE_LISTO: u32 = 7;
pub const HW_BOUND: u32 = 0x7001_0020;
/// El 7915 de dos bandas a la vez (DBDC).
pub const HW_BOUND_DBDC: u32 = 1 << 5;
pub const HW_REV: u32 = 0x7001_0204;

/// Palabra del MCU que el reinicio del 7915 devuelve a su valor inicial.
pub const DUMMY_CR: u32 = 0x2000 + 0x120;
pub const DUMMY_MARCA: u32 = 0x0000_ffff;
pub const DUMMY_INICIAL: u32 = 0xffff_0000;
pub const PWR_CTRL: u32 = 0x1800_0000;
pub const PWR_LLAVE: u32 = 0x5746 << 16;
pub const PWR_SW_RST: u32 = 1 << 0;
pub const PWR_SW_PWR_ON: u32 = 0x3 << 2;
pub const PWR_HW_CTRL: u32 = 1 << 4;
pub const PWR_PWR_ON: u32 = 1 << 7;
pub const SUBSYS_RST_7916: u32 = 0x7000_2600;

// --- MAC ---

pub const PLE_HOST_RPT0: u32 = 0x820c_0030;
pub const PLE_TX_LATENCY: u32 = 1 << 3;
pub const MDP_DCR0: u32 = 0x820c_d000;
pub const MDP_DAMSDU_EN: u32 = 1 << 15;
pub const MDP_DCR1: u32 = 0x820c_d004;
/// Largo máximo de recepción, bits 15:3.
pub const MDP_LARGO: u32 = 0xfff8;
pub const MDP_DCR2: u32 = 0x820c_d0e8;
pub const MDP_TRANS_SHORT: u32 = 1 << 2;
pub const MDP_BASE: u32 = 0x820c_d000;
/// Bits de BNRCFR0 y BNRCFR1 que deciden qué va al MCU; en 0 va al anfitrión.
pub const BNRCFR0_AL_MCU: u32 = 0x3f0;
pub const BNRCFR1_AL_MCU: u32 = 0x78c0_0000;
pub const WTBL_IDX: u32 = 0x3ff;
pub const WTBL_LIMPIAR_ADM: u32 = 1 << 12;
pub const WTBL_OCUPADO: u32 = 1 << 31;

/// Bloques de cada banda (0 o 1).
pub const fn tmac(banda: u8) -> u32 {
    if banda == 0 { 0x820e_4000 } else { 0x820f_4000 }
}

pub const fn dma_mac(banda: u8) -> u32 {
    if banda == 0 { 0x820e_7000 } else { 0x820f_7000 }
}

pub const fn rmac(banda: u8) -> u32 {
    if banda == 0 { 0x820e_5000 } else { 0x820f_5000 }
}

pub const CTCR0_REFTIME: u32 = 0x3f;
pub const CTCR0_DDLMT: u32 = 1 << 17 | 1 << 18;
pub const DMA_DCR0_LARGO: u32 = 0xfff8;
pub const DMA_DCR0_G5: u32 = 1 << 23;
pub const RMAC_RSVD0: u32 = 0x2e0;
pub const RMAC_EIFS_CLR: u32 = 1 << 21;
/// Filtro de recepción y su segunda parte (tramas de control).
pub const RFCR: u32 = 0x000;
pub const RFCR1: u32 = 0x004;

/// Bits de `RFCR` que nunca se descartan: otras redes y balizas, sondas,
/// grupo, difusión, repetidas y lo que el chip llama control no deseado.
pub const RF_SIEMPRE: u32 = 1 << 17 | 1 << 11 | 1 << 12 | 1 << 4 | 1 << 7 | 1 << 5 | 1 << 6 | 1 << 16 | 1 << 10 | 1 << 21 | 1;
/// Lo de otras redes: TIM ajeno y las direcciones de la tercera posición.
pub const RF_AJENAS: u32 = 1 << 19 | 1 << 8 | 1 << 9;
pub const RF_FCS: u32 = 1 << 1;
/// CTS, RTS y los tipos de control reservados.
pub const RF_CONTROL: u32 = 1 << 14 | 1 << 15 | 1 << 13;
pub const RF_OTRA_UNIDIFUSION: u32 = 1 << 18;
/// En `RFCR1`: ACK, BF_POLL, BA, CF-End y CF-Ack.
pub const RF1_CONTROL: u32 = 1 << 4 | 1 << 5 | 1 << 6 | 1 << 7 | 1 << 8;
