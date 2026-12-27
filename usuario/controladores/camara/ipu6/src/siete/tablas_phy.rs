//! Direcciones de los registros del D-PHY del IPU7, dentro del bloque de cada puerto.

pub const PPI_STARTUP_RW_COMMON_DPHY_10: usize = 0x1820;
pub const CORE_DIG_ANACTRL_RW_COMMON_ANACTRL_2: usize = 0x39e4;
pub const CORE_DIG_ANACTRL_RW_COMMON_ANACTRL_0: usize = 0x39e0;
pub const PPI_STARTUP_RW_COMMON_STARTUP_1_1: usize = 0x1822;
pub const PPI_STARTUP_RW_COMMON_DPHY_2: usize = 0x1804;
pub const PPI_STARTUP_RW_COMMON_DPHY_6: usize = 0x180c;
pub const PPI_CALIBCTRL_RW_COMMON_BG_0: usize = 0x184c;
pub const PPI_RW_TERMCAL_CFG_0: usize = 0x1c80;
pub const PPI_RW_OFFSETCAL_CFG_0: usize = 0x1ca0;
pub const PPI_RW_LPDCOCAL_TIMEBASE: usize = 0x1c02;
pub const PPI_RW_LPDCOCAL_NREF: usize = 0x1c04;
pub const PPI_RW_LPDCOCAL_NREF_RANGE: usize = 0x1c06;
pub const PPI_RW_LPDCOCAL_TWAIT_CONFIG: usize = 0x1c0a;
pub const PPI_RW_LPDCOCAL_VT_CONFIG: usize = 0x1c0c;
pub const PPI_RW_LPDCOCAL_COARSE_CFG: usize = 0x1c10;
pub const PPI_RW_COMMON_CFG: usize = 0x1c6c;
pub const CORE_DIG_IOCTRL_RW_AFE_CB_CTRL_2_0: usize = 0x3840;
pub const CORE_DIG_IOCTRL_RW_AFE_CB_CTRL_2_1: usize = 0x3842;
pub const CORE_DIG_IOCTRL_RW_AFE_CB_CTRL_2_3: usize = 0x3846;
pub const CORE_DIG_IOCTRL_RW_AFE_CB_CTRL_2_6: usize = 0x384c;
pub const CORE_DIG_IOCTRL_RW_AFE_CB_CTRL_2_7: usize = 0x384e;
pub const CORE_DIG_IOCTRL_RW_AFE_CB_CTRL_2_5: usize = 0x384a;
pub const CORE_DIG_RW_COMMON_7: usize = 0x388e;
pub const PPI_STARTUP_RW_COMMON_DPHY_7: usize = 0x180e;
pub const PPI_STARTUP_RW_COMMON_DPHY_8: usize = 0x1810;
pub const PPI_RW_DDLCAL_CFG_0: usize = 0x1c40;
pub const PPI_RW_DDLCAL_CFG_7: usize = 0x1c4e;
pub const PPI_RW_DDLCAL_CFG_1: usize = 0x1c42;
pub const PPI_RW_DDLCAL_CFG_2: usize = 0x1c44;
pub const PPI_RW_DDLCAL_CFG_4: usize = 0x1c48;
pub const PPI_RW_DDLCAL_CFG_6: usize = 0x1c4c;
pub const PPI_RW_DDLCAL_CFG_3: usize = 0x1c46;
pub const PPI_RW_DDLCAL_CFG_5: usize = 0x1c4a;
pub const CORE_DIG_IOCTRL_RW_AFE_LANE0_CTRL_2_8: usize = 0x2050;
pub const CORE_DIG_DLANE_0_RW_LP_0: usize = 0x6080;
pub const CORE_DIG_IOCTRL_RW_AFE_LANE0_CTRL_2_2: usize = 0x2044;
pub const CORE_DIG_IOCTRL_RW_AFE_LANE1_CTRL_2_2: usize = 0x2444;
pub const CORE_DIG_IOCTRL_RW_AFE_LANE2_CTRL_2_2: usize = 0x2844;
pub const CORE_DIG_IOCTRL_RW_AFE_LANE3_CTRL_2_2: usize = 0x2c44;
pub const CORE_DIG_IOCTRL_RW_AFE_LANE4_CTRL_2_2: usize = 0x3044;
pub const CORE_DIG_RW_COMMON_6: usize = 0x388c;
pub const CORE_DIG_IOCTRL_RW_AFE_LANE0_CTRL_2_12: usize = 0x2058;
pub const CORE_DIG_IOCTRL_RW_AFE_LANE0_CTRL_2_13: usize = 0x205a;
pub const CORE_DIG_IOCTRL_RW_AFE_LANE1_CTRL_2_9: usize = 0x2452;
pub const CORE_DIG_IOCTRL_RW_AFE_LANE2_CTRL_2_9: usize = 0x2852;
pub const CORE_DIG_RW_COMMON_0: usize = 0x3880;
pub const CORE_DIG_IOCTRL_RW_AFE_LANE0_CTRL_2_15: usize = 0x205e;
pub const CORE_DIG_IOCTRL_RW_AFE_LANE1_CTRL_2_15: usize = 0x245e;
pub const CORE_DIG_IOCTRL_RW_AFE_LANE2_CTRL_2_15: usize = 0x285e;
pub const CORE_DIG_DLANE_CLK_RW_HS_RX_0: usize = 0x7100;
pub const CORE_DIG_DLANE_CLK_RW_HS_RX_7: usize = 0x710e;
pub const CORE_DIG_DLANE_0_RW_HS_RX_0: usize = 0x6100;
pub const CORE_DIG_DLANE_0_RW_CFG_1: usize = 0x6002;
pub const CORE_DIG_DLANE_0_RW_HS_RX_2: usize = 0x6104;
pub const CORE_DIG_DLANE_0_RW_LP_2: usize = 0x6084;
pub const CORE_DIG_DLANE_0_RW_HS_RX_1: usize = 0x6102;
pub const CORE_DIG_DLANE_0_RW_HS_RX_3: usize = 0x6106;
pub const CORE_DIG_DLANE_0_RW_HS_RX_4: usize = 0x6108;
pub const CORE_DIG_DLANE_0_RW_HS_RX_5: usize = 0x610a;
pub const CORE_DIG_DLANE_0_RW_HS_RX_6: usize = 0x610c;
pub const CORE_DIG_DLANE_0_RW_HS_RX_7: usize = 0x610e;
pub const CORE_DIG_DLANE_0_RW_HS_RX_9: usize = 0x6112;
pub const CORE_DIG_DLANE_CLK_RW_LP_0: usize = 0x7080;
pub const CORE_DIG_DLANE_CLK_RW_LP_2: usize = 0x7084;
pub const CORE_DIG_COMMON_RW_DESKEW_FINE_MEM: usize = 0x3fe0;
pub const CORE_DIG_IOCTRL_RW_AFE_LANE0_CTRL_2_9: usize = 0x2052;
pub const CORE_DIG_IOCTRL_RW_AFE_LANE3_CTRL_2_9: usize = 0x2c52;
pub const CORE_DIG_IOCTRL_RW_AFE_LANE4_CTRL_2_9: usize = 0x3052;
pub const CORE_DIG_IOCTRL_RW_AFE_LANE3_CTRL_2_15: usize = 0x2c5e;
pub const CORE_DIG_IOCTRL_RW_AFE_LANE4_CTRL_2_15: usize = 0x305e;
pub const CORE_DIG_IOCTRL_RW_AFE_CB_CTRL_2_8: usize = 0x3850;
pub const CORE_DIG_DLANE_0_R_HS_RX_0: usize = 0x6120;
pub const PPI_CALIBCTRL_R_COMMON_CALIBCTRL_2_5: usize = 0x184a;
pub const PPI_R_TERMCAL_DEBUG_0: usize = 0x1c82;
pub const PPI_R_LPDCOCAL_DEBUG_RB: usize = 0x1c0e;
pub const PPI_R_HSDCOCAL_DEBUG_RB: usize = 0x1d12;
pub const PPI_R_LPDCOCAL_DEBUG_VT: usize = 0x1c1e;
pub const CORE_DIG_IOCTRL_R_AFE_CB_CTRL_2_15: usize = 0x385e;

/// Valores de la corrección fina de desfase entre carriles.
pub static DESFASE_FINO: [u16; 128] = [
    0x0404, 0x040c, 0x0414, 0x041c, 0x0423, 0x0429, 0x0430, 0x043a,
    0x0445, 0x044a, 0x0450, 0x045a, 0x0465, 0x0469, 0x0472, 0x047a,
    0x0485, 0x0489, 0x0490, 0x049a, 0x04a4, 0x04ac, 0x04b4, 0x04bc,
    0x04c4, 0x04cc, 0x04d4, 0x04dc, 0x04e4, 0x04ec, 0x04f4, 0x04fc,
    0x0504, 0x050c, 0x0514, 0x051c, 0x0523, 0x0529, 0x0530, 0x053a,
    0x0545, 0x054a, 0x0550, 0x055a, 0x0565, 0x0569, 0x0572, 0x057a,
    0x0585, 0x0589, 0x0590, 0x059a, 0x05a4, 0x05ac, 0x05b4, 0x05bc,
    0x05c4, 0x05cc, 0x05d4, 0x05dc, 0x05e4, 0x05ec, 0x05f4, 0x05fc,
    0x0604, 0x060c, 0x0614, 0x061c, 0x0623, 0x0629, 0x0632, 0x063a,
    0x0645, 0x064a, 0x0650, 0x065a, 0x0665, 0x0669, 0x0672, 0x067a,
    0x0685, 0x0689, 0x0690, 0x069a, 0x06a4, 0x06ac, 0x06b4, 0x06bc,
    0x06c4, 0x06cc, 0x06d4, 0x06dc, 0x06e4, 0x06ec, 0x06f4, 0x06fc,
    0x0704, 0x070c, 0x0714, 0x071c, 0x0723, 0x072a, 0x0730, 0x073a,
    0x0745, 0x074a, 0x0750, 0x075a, 0x0765, 0x0769, 0x0772, 0x077a,
    0x0785, 0x0789, 0x0790, 0x079a, 0x07a4, 0x07ac, 0x07b4, 0x07bc,
    0x07c4, 0x07cc, 0x07d4, 0x07dc, 0x07e4, 0x07ec, 0x07f4, 0x07fc,
];
