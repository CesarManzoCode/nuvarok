//! Los registros de la familia y sus bits (desplazamientos en BAR0).

use alloc::format;

use biblioteca::Aparato;
use controlador::pci::Registros;
use controlador::{Fallo, espera};

pub const CTRL: usize = 0x0000;
pub const STATUS: usize = 0x0008;
pub const EECD: usize = 0x0010;
pub const EERD: usize = 0x0014;
pub const CTRL_EXT: usize = 0x0018;
pub const MDIC: usize = 0x0020;
pub const FCAL: usize = 0x0028;
pub const FCAH: usize = 0x002c;
pub const FCT: usize = 0x0030;
pub const CONNSW: usize = 0x0034;
pub const VET: usize = 0x0038;
/// Kumeran (ICH/PCH): el enlace interno entre MAC y PHY.
pub const KMRNCTRLSTA: usize = 0x0034;
pub const FEXTNVM3: usize = 0x003c;
pub const ICR: usize = 0x00c0;
pub const ITR: usize = 0x00c4;
pub const IMS: usize = 0x00d0;
pub const IMC: usize = 0x00d8;
/// 82574: limpieza automática de causas con MSI-X.
pub const EIAC_82574: usize = 0x00dc;
/// 82574: qué vector lleva cada cola.
pub const IVAR_82574: usize = 0x00e4;
pub const RCTL: usize = 0x0100;
pub const TXCW: usize = 0x0178;
pub const TCTL: usize = 0x0400;
pub const TIPG: usize = 0x0410;
pub const MDICNFG: usize = 0x0e04;
pub const EEER: usize = 0x0e30;
pub const IPCNFG: usize = 0x0e38;
pub const EXTCNF_CTRL: usize = 0x0f00;
pub const I2CCMD: usize = 0x1028;
pub const GPIE: usize = 0x1514;
pub const EIMS: usize = 0x1524;
pub const EIMC: usize = 0x1528;
pub const EIAC: usize = 0x152c;
pub const EIAM: usize = 0x1530;
/// 82575: qué causas lleva cada vector.
pub const MSIXBM: usize = 0x1600;
pub const EITR: usize = 0x1680;
pub const IVAR0: usize = 0x1700;
pub const IVAR_MISC: usize = 0x1740;
pub const RXCSUM: usize = 0x5000;
pub const RLPML: usize = 0x5004;
pub const RFCTL: usize = 0x5008;
pub const MTA: usize = 0x5200;
pub const RAL0: usize = 0x5400;
pub const RAH0: usize = 0x5404;
pub const VFTA: usize = 0x5600;
pub const WUC: usize = 0x5800;
pub const WUFC: usize = 0x5808;
pub const WUS: usize = 0x5810;
pub const MRQC: usize = 0x5818;
pub const RETA: usize = 0x5c00;
pub const RSSRK: usize = 0x5c80;
pub const PCS_CFG0: usize = 0x4200;
pub const PCS_LCTL: usize = 0x4208;
pub const PCS_LSTAT: usize = 0x420c;
pub const SWSM: usize = 0x5b50;
/// El mismo lugar que `SWSM`, en los PCH: pedidos al Management Engine.
pub const H2ME: usize = 0x5b50;
pub const FWSM: usize = 0x5b54;
pub const SW_FW_SYNC: usize = 0x5b5c;
pub const FEXTNVM11: usize = 0x5bbc;

pub const CTRL_FD: u32 = 1 << 0;
pub const CTRL_GIO_MAESTRO_APAGAR: u32 = 1 << 2;
pub const CTRL_ASDE: u32 = 1 << 5;
pub const CTRL_SLU: u32 = 1 << 6;
pub const CTRL_ILOS: u32 = 1 << 7;
pub const CTRL_VELOCIDAD: u32 = 3 << 8;
pub const CTRL_FRCSPD: u32 = 1 << 11;
pub const CTRL_FRCDPLX: u32 = 1 << 12;
pub const CTRL_LANPHYPC_MANDAR: u32 = 1 << 16;
pub const CTRL_LANPHYPC_VALOR: u32 = 1 << 17;
pub const CTRL_RST: u32 = 1 << 26;
pub const CTRL_RFCE: u32 = 1 << 27;
pub const CTRL_TFCE: u32 = 1 << 28;
pub const CTRL_VME: u32 = 1 << 30;

pub const STATUS_FD: u32 = 1 << 0;
pub const STATUS_LU: u32 = 1 << 1;
pub const STATUS_TBIMODE: u32 = 1 << 5;
pub const STATUS_VELOCIDAD: u32 = 3 << 6;
pub const STATUS_PHYRA: u32 = 1 << 10;
pub const STATUS_GIO_MAESTRO: u32 = 1 << 19;
/// I225/I226: con `STATUS_VELOCIDAD` en 1000, el enlace es de 2500.
pub const STATUS_2500: u32 = 1 << 22;

pub const EECD_AUTO_RD: u32 = 1 << 9;

pub const CTRL_EXT_LPCD: u32 = 1 << 2;
pub const CTRL_EXT_FORZAR_SMBUS: u32 = 1 << 11;
pub const CTRL_EXT_MODO_ENLACE: u32 = 3 << 22;
pub const CTRL_EXT_MODO_SGMII: u32 = 2 << 22;
pub const CTRL_EXT_EIAME: u32 = 1 << 24;
pub const CTRL_EXT_DRV_LOAD: u32 = 1 << 28;
pub const CTRL_EXT_PBA_CLR: u32 = 1 << 31;

pub const ICR_TXDW: u32 = 1 << 0;
pub const ICR_LSC: u32 = 1 << 2;
pub const ICR_RXSEQ: u32 = 1 << 3;
pub const ICR_RXDMT0: u32 = 1 << 4;
pub const ICR_RXO: u32 = 1 << 6;
pub const ICR_RXT0: u32 = 1 << 7;

pub const RCTL_EN: u32 = 1 << 1;
pub const RCTL_UPE: u32 = 1 << 3;
pub const RCTL_MPE: u32 = 1 << 4;
pub const RCTL_LPE: u32 = 1 << 5;
pub const RCTL_BAM: u32 = 1 << 15;
pub const RCTL_VFE: u32 = 1 << 18;
pub const RCTL_SECRC: u32 = 1 << 26;

pub const TCTL_EN: u32 = 1 << 1;
pub const TCTL_PSP: u32 = 1 << 3;
pub const TCTL_CT: u32 = 0x0f << 4;
pub const TCTL_COLD: u32 = 0x40 << 12;
pub const TCTL_RTLC: u32 = 1 << 24;

pub const RXCSUM_IPOFL: u32 = 1 << 8;
pub const RXCSUM_TUOFL: u32 = 1 << 9;
pub const RXCSUM_PCSD: u32 = 1 << 13;
pub const RFCTL_EXTEN: u32 = 1 << 15;

pub const RAH_AV: u32 = 1 << 31;

pub const WUC_APME: u32 = 1 << 0;
pub const WUC_PME_EN: u32 = 1 << 1;
pub const WUFC_LNKC: u32 = 1 << 0;
pub const WUFC_MAG: u32 = 1 << 1;

/// Los registros de BAR0. El 82542 los tiene en otros lugares: `viejo`
/// traduce, y así lo demás usa los nombres de siempre.
pub struct Regs {
    r: Registros,
    viejo: bool,
}

/// Dónde tiene el 82542 el registro `d` (8254x SDM, anexo de diferencias).
fn en_82542(d: usize) -> usize {
    match d {
        0x2820 => 0x0108,
        0x2800 => 0x0110,
        0x2804 => 0x0114,
        0x2808 => 0x0118,
        0x2810 => 0x0120,
        0x2818 => 0x0128,
        0x3800 => 0x0420,
        0x3804 => 0x0424,
        0x3808 => 0x0428,
        0x3810 => 0x0430,
        0x3818 => 0x0438,
        0x3820 => 0x0440,
        0x2168 => 0x0160,
        0x2160 => 0x0168,
        RAL0..=0x547c => d - RAL0 + 0x40,
        MTA..=0x53fc => d - MTA + 0x200,
        VFTA..=0x57fc => d - VFTA + 0x600,
        _ => d,
    }
}

impl Regs {
    /// Mapea BAR0, que en toda la familia mide 128 KiB o más.
    pub fn mapear(aparato: &Aparato, viejo: bool) -> Result<Regs, Fallo> {
        let r = Registros::bar(aparato, 0, 0x6000)?;
        let estado = r.leer32(STATUS);
        if estado == u32::MAX {
            return Err(Fallo::ausente(&format!("leer STATUS al tomar el chip (dio {:#010x})", estado)));
        }
        Ok(Regs { r, viejo })
    }

    fn lugar(&self, d: usize) -> usize {
        if self.viejo { en_82542(d) } else { d }
    }

    /// Un registro que no está en este chip (fuera de BAR0) se lee como 0.
    pub fn leer(&self, d: usize) -> u32 {
        let d = self.lugar(d);
        if d.saturating_add(4) > self.r.largo() {
            return 0;
        }
        self.r.leer32(d)
    }

    pub fn escribir(&self, d: usize, v: u32) {
        let d = self.lugar(d);
        if d.saturating_add(4) <= self.r.largo() {
            self.r.escribir32(d, v);
        }
    }

    pub fn cambiar(&self, d: usize, quitar: u32, poner: u32) {
        self.escribir(d, self.leer(d) & !quitar | poner);
    }

    pub fn largo(&self) -> usize {
        self.r.largo()
    }

    /// Hace llegar al chip las escrituras anteriores.
    pub fn asentar(&self) {
        let _ = self.r.leer32(STATUS);
    }

    pub fn ausente(&self) -> bool {
        self.r.ausente(STATUS)
    }

    /// Espera a que `leer(d) & mascara == esperado`.
    pub fn esperar(&self, que: &str, plazo_us: u64, d: usize, mascara: u32, esperado: u32) -> Result<u32, Fallo> {
        espera::bits(que, plazo_us, mascara, esperado, || self.leer(d))
    }
}

// Control de flujo y búfer de paquetes.
pub const FCTTV: usize = 0x0170;
pub const FCRTL: usize = 0x2160;
pub const FCRTH: usize = 0x2168;
pub const PBA: usize = 0x1000;
pub const RXPBS: usize = 0x2404;
pub const FCRTL_XON: u32 = 1 << 31;
