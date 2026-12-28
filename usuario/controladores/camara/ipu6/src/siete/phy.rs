//! El D-PHY de cada puerto CSI-2 del IPU7 y su controlador: cómo se ponen a la
//! velocidad del sensor. Los valores por velocidad son los que pide el PHY.

use alloc::format;

use controlador::pci::Registros;
use controlador::{Fallo, espera};

use super::tablas_phy as r;

const BASE: usize = 0x28_0000;
const COMUNES: usize = BASE + 0x4_9200;
const RELOJ_APB: usize = 0x1c;
const UNIR_PUERTOS: usize = 0x24;

fn cdphy(puerto: u8) -> usize {
    BASE + 0x1_0000 * usize::from(puerto)
}
fn anfitrion(puerto: u8) -> usize {
    BASE + 0x4_0000 + 0x2000 * usize::from(puerto)
}
fn adaptador(puerto: u8) -> usize {
    BASE + 0x4_0800 + 0x2000 * usize::from(puerto)
}
fn errores(puerto: u8) -> usize {
    BASE + 0x4_0c00 + 0x2000 * usize::from(puerto)
}
fn sincronia(puerto: u8) -> usize {
    BASE + 0x4_0d00 + 0x2000 * usize::from(puerto)
}

// Del controlador CSI-2.
const CARRILES: usize = 0x04;
const REINICIO_CSI: usize = 0x08;
const IDENTIFICADORES: usize = 0x10;
const MODO: usize = 0x1c;
const CANALES: usize = 0x30;
const APAGADO_PHY: usize = 0x40;
const REINICIO_DPHY: usize = 0x44;
const CANAL_EXTENDIDO: usize = 0xc8;
/// Máscaras de interrupción y lo que se pone en cada una.
const MASCARAS: [(usize, u32); 10] = [
    (0xe4, 0xff),
    (0xf4, 0x3),
    (0x114, 0),
    (0x134, 0),
    (0x284, 0),
    (0x294, 0),
    (0x2a4, 0),
    (0x2b4, 0),
    (0x2c4, 0),
    (0x2d4, 0),
];
// Registros generales del PHY.
const G_REINICIO: usize = 0x18;
const G_APAGADO: usize = 0x1c;
const G_MODO: usize = 0x20;
const G_LISTO: usize = 0x24;
const G_FORZAR_RELOJ: usize = 0x28;
const G_RELOJ: usize = 0x2c;
const G_FORZAR_CARRILES: usize = 0x44;
const G_CARRILES: usize = 0x48;

const IRQ_BORDE: usize = 0x00;
const IRQ_MASCARA: usize = 0x04;
pub const IRQ_ESTADO: usize = 0x08;
pub const IRQ_BORRAR: usize = 0x0c;
const IRQ_ENCENDER: usize = 0x10;
const ERRORES_CSI: u32 = 0xfff;
/// El controlador de interrupciones que junta las de todos los puertos.
pub const IRQ_PUERTOS: usize = BASE + 0x4_9000;
const PUERTOS_TODOS: u32 = 0x1ff;

pub const RAW10: u8 = 0x2b;

#[derive(Clone, Copy)]
pub struct Enlace {
    pub puerto: u8,
    pub carriles: u8,
    /// Frecuencia del reloj de enlace.
    pub hz: u64,
}

pub struct Phy {
    /// Panther Lake en adelante; si no, Lunar Lake.
    pub siete_cinco: bool,
    /// Nova Lake: los registros generales de cada puerto están en otro sitio.
    ocho: bool,
    /// La resistencia medida por el primer puerto, que copian los demás.
    resistencia: u16,
}

/// Una fila por velocidad: límites en Mbit/s, selector rápido, fase máxima,
/// cota de fase, realimentación, banco, salto y apertura mínima del ojo.
#[rustfmt::skip]
const RETARDOS: [[u16; 9]; 14] = [
    [1500, 1587, 0, 143, 167, 17, 3, 4, 29], [1588, 1687, 0, 135, 167, 15, 3, 4, 27],
    [1688, 1799, 0, 127, 135, 15, 2, 4, 26], [1800, 1928, 0, 119, 135, 13, 2, 3, 24],
    [1929, 2076, 0, 111, 135, 13, 2, 3, 23], [2077, 2249, 0, 103, 135, 11, 2, 3, 21],
    [2250, 2454, 0, 95, 103, 11, 1, 3, 19], [2455, 2699, 0, 87, 103, 9, 1, 3, 18],
    [2700, 2999, 0, 79, 103, 9, 1, 2, 16], [3000, 3229, 0, 71, 71, 7, 1, 2, 15],
    [3230, 3599, 1, 87, 103, 9, 1, 3, 18], [3600, 3999, 1, 79, 103, 9, 1, 2, 16],
    [4000, 4499, 1, 71, 103, 7, 1, 2, 15], [4500, 4500, 1, 63, 71, 7, 0, 2, 13],
];

fn por_velocidad(tabla: &[(u64, u64, u16)], mbps: u64) -> Option<u16> {
    tabla.iter().find(|f| (f.0..=f.1).contains(&mbps)).map(|f| f.2)
}

const CUENTA_REFERENCIA: [(u64, u64, u16); 5] =
    [(1500, 1999, 118), (2000, 2499, 157), (2500, 3499, 196), (3500, 4499, 274), (4500, 4500, 352)];
const ASENTAMIENTO: [(u64, u64, u16); 6] =
    [(80, 124, 24), (125, 249, 20), (250, 499, 16), (500, 749, 14), (750, 1499, 13), (1500, 4500, 12)];
const DIVISOR: [(u64, u64, u16); 6] =
    [(80, 159, 1), (160, 319, 2), (320, 639, 3), (640, 1279, 4), (1280, 2560, 5), (2561, 4500, 6)];

/// El bloque de 16 bits de un puerto.
struct Bloque<'a> {
    regs: &'a Registros,
    base: usize,
}

impl Bloque<'_> {
    /// Cambia los bits `bajo..=alto` del registro `d`.
    fn campo(&self, d: usize, valor: u16, bajo: u32, alto: u32) {
        let mascara = (u16::MAX << bajo) & (u16::MAX >> (15 - alto));
        self.regs.cambiar16(self.base + d, mascara, (valor << bajo) & mascara);
    }

    /// Lo mismo en el registro de cada uno de `n` carriles, separados 0x400.
    fn carriles(&self, n: u8, d: usize, valor: u16, bajo: u32, alto: u32) {
        for i in 0..usize::from(n) {
            self.campo(d + 0x400 * i, valor, bajo, alto);
        }
    }
}

impl Phy {
    pub fn nuevo(siete_cinco: bool, ocho: bool) -> Phy {
        Phy { siete_cinco, ocho, resistencia: 0 }
    }

    /// Los registros generales del PHY de un puerto.
    fn generales(&self, puerto: u8) -> usize {
        if self.ocho {
            BASE + 0x4_0e00 + 0x2000 * usize::from(puerto)
        } else {
            BASE + 0x5_3400 + 0x1000 * usize::from(puerto)
        }
    }

    /// El bit de cada puerto en el controlador que las junta.
    pub fn bits_puerto(&self, puerto: u8) -> u32 {
        if self.siete_cinco { 0x7 << (3 * u32::from(puerto)) } else { 0x3 << (2 * u32::from(puerto)) }
    }

    /// Prepara las interrupciones comunes tras encender la entrada.
    pub fn preparar(&self, regs: &Registros) {
        regs.escribir32(COMUNES + 0x14, 0);
        regs.escribir32(COMUNES + 0x18, 0);
        for (d, v) in [(IRQ_BORDE, PUERTOS_TODOS), (IRQ_BORRAR, PUERTOS_TODOS), (IRQ_MASCARA, PUERTOS_TODOS), (IRQ_ENCENDER, PUERTOS_TODOS)] {
            regs.escribir32(IRQ_PUERTOS + d, v);
        }
    }

    /// Las causas de error del puerto desde la vez anterior.
    pub fn causas(&self, regs: &Registros, puerto: u8) -> u32 {
        let v = regs.leer32(errores(puerto) + IRQ_ESTADO) & ERRORES_CSI;
        if v != 0 {
            regs.escribir32(errores(puerto) + IRQ_BORRAR, v);
        }
        v
    }

    fn reiniciar(&self, regs: &Registros, puerto: u8) {
        for d in [APAGADO_PHY, REINICIO_DPHY, REINICIO_CSI] {
            regs.escribir32(anfitrion(puerto) + d, 0);
        }
        regs.escribir32(self.generales(puerto) + G_REINICIO, 0);
        regs.escribir32(self.generales(puerto) + G_APAGADO, 0);
    }

    /// El primer puerto de Panther Lake con cuatro carriles usa el PHY del segundo.
    fn une(&self, e: Enlace) -> bool {
        self.siete_cinco && e.puerto == 0 && e.carriles > 2
    }

    pub fn encender(&mut self, regs: &Registros, e: Enlace) -> Result<(), Fallo> {
        let mbps = e.hz / 500_000;
        if !(80..=4500).contains(&mbps) {
            return Err(Fallo::no_soportado(&format!("un enlace CSI-2 de {mbps} Mbit/s por carril")));
        }
        let une = self.une(e);
        let carriles = if une { 2 } else { e.carriles };
        regs.escribir32(COMUNES + RELOJ_APB, 0x2);
        if une {
            regs.escribir32(COMUNES + UNIR_PUERTOS, 1);
        }
        // El sensor entra directo y los errores se borran solos.
        regs.escribir32(adaptador(e.puerto), 0);
        regs.escribir32(adaptador(e.puerto) + 4, 1);
        self.reiniciar(regs, e.puerto);
        let g = self.generales(e.puerto);
        regs.escribir32(g + G_RELOJ, 1);
        regs.escribir32(g + G_FORZAR_RELOJ, 2);
        regs.escribir32(g + G_CARRILES, (1 << carriles) - 1);
        regs.escribir32(g + G_FORZAR_CARRILES, 0xf);
        regs.escribir32(g + G_MODO, 0);
        if une {
            self.reiniciar(regs, 1);
            let g = self.generales(1);
            regs.escribir32(g + G_RELOJ, 0);
            regs.escribir32(g + G_CARRILES, 0x3);
            regs.escribir32(g + G_FORZAR_RELOJ, 2);
            regs.escribir32(g + G_FORZAR_CARRILES, 0xf);
            regs.escribir32(g + G_MODO, 0);
        }
        let host = anfitrion(e.puerto);
        regs.escribir32(host + CARRILES, u32::from(e.carriles) - 1);
        regs.escribir32(host + MODO, 0);
        regs.escribir32(host + CANAL_EXTENDIDO, 0);
        for (d, v) in MASCARAS {
            regs.escribir32(host + d, v);
        }
        // Un solo tipo de dato, en el canal virtual 0.
        regs.cambiar32(host + CANALES, 0x1f, 0);
        regs.cambiar32(host + IDENTIFICADORES, 0x3f, u32::from(RAW10));
        self.configurar(regs, e.puerto, carriles, une, mbps);
        self.soltar(regs, e.puerto)?;
        if une {
            self.configurar(regs, 1, 2, true, mbps);
            self.soltar(regs, 1)?;
        }
        let err = errores(e.puerto);
        for d in [IRQ_BORRAR, IRQ_MASCARA, IRQ_ENCENDER] {
            regs.escribir32(err + d, ERRORES_CSI);
        }
        // Las de comienzo y fin de cuadro las da el firmware.
        regs.escribir32(sincronia(e.puerto) + IRQ_MASCARA, 0);
        regs.escribir32(sincronia(e.puerto) + IRQ_ENCENDER, 0);
        Ok(())
    }

    /// Apaga el PHY de un puerto. `ultimo` si ningún otro puerto captura: solo
    /// entonces se toca el reloj que comparten.
    pub fn apagar(&self, regs: &Registros, e: Enlace, ultimo: bool) {
        self.reiniciar(regs, e.puerto);
        if self.une(e) {
            self.reiniciar(regs, 1);
        }
        if ultimo {
            regs.escribir32(COMUNES + RELOJ_APB, 0x4);
        }
        let err = errores(e.puerto);
        regs.escribir32(err + IRQ_BORRAR, ERRORES_CSI);
        regs.escribir32(err + IRQ_MASCARA, 0);
        regs.escribir32(err + IRQ_ENCENDER, 0);
    }

    /// Saca de reinicio el PHY ya configurado y espera a que esté listo.
    fn soltar(&mut self, regs: &Registros, puerto: u8) -> Result<(), Fallo> {
        let (g, host) = (self.generales(puerto), anfitrion(puerto));
        regs.escribir32(g + G_REINICIO, 1);
        regs.escribir32(g + G_APAGADO, 1);
        for d in [REINICIO_DPHY, APAGADO_PHY, REINICIO_CSI] {
            regs.escribir32(host + d, 1);
        }
        espera::exigir("el D-PHY del IPU7", 5_000_000, || {
            let v = regs.leer32(g + G_LISTO);
            v & 1 != 0 && v != u32::MAX
        })?;
        if puerto == 0 {
            let medida = regs.leer16(cdphy(0) + r::CORE_DIG_IOCTRL_R_AFE_CB_CTRL_2_15) & 0xf;
            self.resistencia = if medida == 0 { 5 } else { medida };
        }
        regs.escribir32(g + G_FORZAR_CARRILES, 0);
        regs.escribir32(g + G_FORZAR_RELOJ, 0);
        Ok(())
    }

    fn configurar(&self, regs: &Registros, puerto: u8, carriles: u8, une: bool, mbps: u64) {
        let b = Bloque { regs, base: cdphy(puerto) };
        let lunar = !self.siete_cinco;
        let rapido = mbps > 1500;
        b.campo(r::PPI_STARTUP_RW_COMMON_DPHY_10, 48, 0, 7);
        b.campo(r::CORE_DIG_ANACTRL_RW_COMMON_ANACTRL_2, 1, 12, 13);
        b.campo(r::CORE_DIG_ANACTRL_RW_COMMON_ANACTRL_0, 63, 2, 7);
        b.campo(r::PPI_STARTUP_RW_COMMON_STARTUP_1_1, 563, 0, 11);
        b.campo(r::PPI_STARTUP_RW_COMMON_DPHY_2, 5, 0, 7);
        if une && puerto != 0 {
            b.campo(r::PPI_STARTUP_RW_COMMON_DPHY_2, 0x45, 0, 7);
        }
        b.campo(r::PPI_STARTUP_RW_COMMON_DPHY_6, 39, 0, 7);
        b.campo(r::PPI_CALIBCTRL_RW_COMMON_BG_0, 500, 0, 8);
        b.campo(r::PPI_RW_TERMCAL_CFG_0, 38, 0, 6);
        b.campo(r::PPI_RW_OFFSETCAL_CFG_0, 7, 0, 4);
        b.campo(r::PPI_RW_LPDCOCAL_TIMEBASE, 153, 0, 9);
        b.campo(r::PPI_RW_LPDCOCAL_NREF, 800, 0, 10);
        b.campo(r::PPI_RW_LPDCOCAL_NREF_RANGE, 27, 0, 4);
        b.campo(r::PPI_RW_LPDCOCAL_TWAIT_CONFIG, 47, 0, 8);
        b.campo(r::PPI_RW_LPDCOCAL_TWAIT_CONFIG, 127, 9, 15);
        b.campo(r::PPI_RW_LPDCOCAL_VT_CONFIG, 47, 7, 15);
        b.campo(r::PPI_RW_LPDCOCAL_VT_CONFIG, 27, 2, 6);
        b.campo(r::PPI_RW_LPDCOCAL_VT_CONFIG, 3, 0, 1);
        b.campo(r::PPI_RW_LPDCOCAL_COARSE_CFG, 1, 0, 1);
        b.campo(r::PPI_RW_COMMON_CFG, 3, 0, 1);
        b.campo(r::CORE_DIG_IOCTRL_RW_AFE_CB_CTRL_2_0, 0, 10, 10);
        b.campo(r::CORE_DIG_IOCTRL_RW_AFE_CB_CTRL_2_1, 1, 10, 10);
        b.campo(r::CORE_DIG_IOCTRL_RW_AFE_CB_CTRL_2_1, 0, 15, 15);
        b.campo(r::CORE_DIG_IOCTRL_RW_AFE_CB_CTRL_2_3, 3, 8, 9);
        b.campo(r::CORE_DIG_IOCTRL_RW_AFE_CB_CTRL_2_0, 0, 15, 15);
        b.campo(r::CORE_DIG_IOCTRL_RW_AFE_CB_CTRL_2_6, 7, 12, 14);
        b.campo(r::CORE_DIG_IOCTRL_RW_AFE_CB_CTRL_2_7, 0, 8, 10);
        b.campo(r::CORE_DIG_IOCTRL_RW_AFE_CB_CTRL_2_5, 1, 8, 8);

        b.campo(r::CORE_DIG_RW_COMMON_7, 0, 0, 9);
        b.campo(r::PPI_STARTUP_RW_COMMON_DPHY_7, if rapido { 40 } else { 104 }, 0, 7);
        b.campo(r::PPI_STARTUP_RW_COMMON_DPHY_8, 80, 0, 7);
        b.campo(r::PPI_RW_DDLCAL_CFG_0, 191, 0, 9);
        b.campo(r::PPI_RW_DDLCAL_CFG_7, 34, 7, 12);
        b.campo(r::PPI_RW_DDLCAL_CFG_1, 38, 8, 15);
        b.campo(r::PPI_RW_DDLCAL_CFG_2, 4, 12, 15);
        b.campo(r::PPI_RW_DDLCAL_CFG_2, 2, 10, 11);
        b.campo(r::PPI_RW_DDLCAL_CFG_2, 1, 8, 8);
        b.campo(r::PPI_RW_DDLCAL_CFG_2, 38, 0, 7);
        b.campo(r::PPI_RW_DDLCAL_CFG_2, 1, 9, 9);
        b.campo(r::PPI_RW_DDLCAL_CFG_4, 10, 0, 9);
        b.campo(r::PPI_RW_DDLCAL_CFG_6, 20, 0, 9);
        b.campo(r::PPI_RW_DDLCAL_CFG_7, 19, 0, 6);
        if let Some(cuenta) = por_velocidad(&CUENTA_REFERENCIA, mbps) {
            b.campo(r::PPI_RW_DDLCAL_CFG_3, cuenta, 0, 9);
        }
        let fila = RETARDOS.iter().find(|f| (u64::from(f[0])..=u64::from(f[1])).contains(&mbps));
        if let Some(&[_, _, selector, _, cota, realimentacion, banco, _, _]) = fila {
            b.campo(r::PPI_RW_DDLCAL_CFG_1, cota, 0, 7);
            b.campo(r::PPI_RW_DDLCAL_CFG_5, realimentacion, 4, 9);
            b.campo(r::PPI_RW_DDLCAL_CFG_5, banco, 0, 3);
            b.carriles(carriles + 1, r::CORE_DIG_IOCTRL_RW_AFE_LANE0_CTRL_2_8, selector, 12, 12);
        }
        b.carriles(carriles, r::CORE_DIG_DLANE_0_RW_LP_0, 6, 8, 11);
        b.campo(r::CORE_DIG_IOCTRL_RW_AFE_LANE0_CTRL_2_2, 0, 0, 0);
        // El carril que lleva el reloj depende del puerto.
        let reloj_en_uno = !lunar || puerto == 1 || puerto == 2;
        b.campo(r::CORE_DIG_IOCTRL_RW_AFE_LANE1_CTRL_2_2, u16::from(reloj_en_uno), 0, 0);
        b.campo(r::CORE_DIG_IOCTRL_RW_AFE_LANE2_CTRL_2_2, u16::from(!reloj_en_uno), 0, 0);
        let cuatro = carriles == 4 && lunar;
        if cuatro {
            b.campo(r::CORE_DIG_IOCTRL_RW_AFE_LANE3_CTRL_2_2, 0, 0, 0);
            b.campo(r::CORE_DIG_IOCTRL_RW_AFE_LANE4_CTRL_2_2, 0, 0, 0);
        }
        b.campo(r::CORE_DIG_RW_COMMON_6, 1, 0, 2);
        b.campo(r::CORE_DIG_RW_COMMON_6, 1, 3, 5);
        let lento = u16::from(!rapido);
        b.carriles(carriles + 1, r::CORE_DIG_IOCTRL_RW_AFE_LANE0_CTRL_2_12, lento, 1, 1);
        b.carriles(carriles + 1, r::CORE_DIG_IOCTRL_RW_AFE_LANE0_CTRL_2_12, u16::from(rapido), 3, 3);
        b.carriles(carriles + 1, r::CORE_DIG_IOCTRL_RW_AFE_LANE0_CTRL_2_13, lento, 1, 1);
        b.carriles(carriles + 1, r::CORE_DIG_IOCTRL_RW_AFE_LANE0_CTRL_2_13, lento, 3, 3);
        if let Some(divisor) = por_velocidad(&DIVISOR, mbps) {
            let d = if reloj_en_uno { r::CORE_DIG_IOCTRL_RW_AFE_LANE1_CTRL_2_9 } else { r::CORE_DIG_IOCTRL_RW_AFE_LANE2_CTRL_2_9 };
            b.campo(d, divisor, 5, 7);
        }
        if une {
            b.campo(r::CORE_DIG_RW_COMMON_0, 1, 1, 1);
            b.campo(r::CORE_DIG_IOCTRL_RW_AFE_LANE0_CTRL_2_15, 3, 3, 4);
            b.campo(r::CORE_DIG_IOCTRL_RW_AFE_LANE1_CTRL_2_15, if puerto == 0 { 3 } else { 0 }, 3, 4);
            b.campo(r::CORE_DIG_IOCTRL_RW_AFE_LANE2_CTRL_2_15, 3, 3, 4);
        }
        b.campo(r::CORE_DIG_DLANE_CLK_RW_HS_RX_0, 28, 0, 7);
        b.campo(r::CORE_DIG_DLANE_CLK_RW_HS_RX_7, 6, 0, 7);
        if let Some(asentar) = por_velocidad(&ASENTAMIENTO, mbps) {
            b.carriles(carriles, r::CORE_DIG_DLANE_0_RW_HS_RX_0, asentar, 8, 15);
        }
        b.carriles(carriles, r::CORE_DIG_DLANE_0_RW_CFG_1, if rapido { 1 } else { 2 }, 2, 3);
        b.carriles(carriles, r::CORE_DIG_DLANE_0_RW_HS_RX_2, u16::from(mbps <= 2500), 15, 15);
        b.carriles(carriles, r::CORE_DIG_DLANE_0_RW_HS_RX_2, 1, 13, 13);
        b.carriles(carriles, r::CORE_DIG_DLANE_0_RW_HS_RX_2, 7, 9, 12);
        b.carriles(carriles, r::CORE_DIG_DLANE_0_RW_LP_0, 1, 12, 15);
        b.carriles(carriles, r::CORE_DIG_DLANE_0_RW_LP_2, 0, 0, 0);
        b.carriles(carriles, r::CORE_DIG_DLANE_0_RW_HS_RX_1, 16, 0, 7);
        b.carriles(carriles, r::CORE_DIG_DLANE_0_RW_HS_RX_3, 2, 0, 2);
        if let Some(f) = fila {
            b.carriles(carriles, r::CORE_DIG_DLANE_0_RW_HS_RX_3, f[7], 3, 8);
        }
        b.carriles(carriles, r::CORE_DIG_DLANE_0_RW_HS_RX_4, 150, 0, 15);
        b.carriles(carriles, r::CORE_DIG_DLANE_0_RW_HS_RX_5, 0, 0, 7);
        b.carriles(carriles, r::CORE_DIG_DLANE_0_RW_HS_RX_5, 1, 8, 15);
        b.carriles(carriles, r::CORE_DIG_DLANE_0_RW_HS_RX_6, 2, 0, 7);
        if let Some(f) = fila {
            b.carriles(carriles, r::CORE_DIG_DLANE_0_RW_HS_RX_6, f[8], 8, 15);
        }
        b.carriles(carriles, r::CORE_DIG_DLANE_0_RW_HS_RX_7, 0, 13, 13);
        b.carriles(carriles, r::CORE_DIG_DLANE_0_RW_HS_RX_7, 0, 15, 15);
        if let Some(f) = fila {
            b.carriles(carriles, r::CORE_DIG_DLANE_0_RW_HS_RX_9, f[3], 0, 7);
        }
        b.campo(r::CORE_DIG_DLANE_CLK_RW_LP_0, 1, 12, 15);
        b.campo(r::CORE_DIG_DLANE_CLK_RW_LP_2, 0, 0, 0);
        for v in r::DESFASE_FINO {
            b.campo(r::CORE_DIG_COMMON_RW_DESKEW_FINE_MEM, v, 0, 15);
        }
        let (baja, alta) = if rapido { (4, 3) } else { (0, 0) };
        let media = if mbps > 2500 { 2 } else { 0 };
        let mut frentes = alloc::vec![
            (r::CORE_DIG_IOCTRL_RW_AFE_LANE0_CTRL_2_9, r::CORE_DIG_IOCTRL_RW_AFE_LANE0_CTRL_2_15),
            (r::CORE_DIG_IOCTRL_RW_AFE_LANE1_CTRL_2_9, r::CORE_DIG_IOCTRL_RW_AFE_LANE1_CTRL_2_15),
            (r::CORE_DIG_IOCTRL_RW_AFE_LANE2_CTRL_2_9, r::CORE_DIG_IOCTRL_RW_AFE_LANE2_CTRL_2_15),
        ];
        if cuatro {
            frentes.push((r::CORE_DIG_IOCTRL_RW_AFE_LANE3_CTRL_2_9, r::CORE_DIG_IOCTRL_RW_AFE_LANE3_CTRL_2_15));
            frentes.push((r::CORE_DIG_IOCTRL_RW_AFE_LANE4_CTRL_2_9, r::CORE_DIG_IOCTRL_RW_AFE_LANE4_CTRL_2_15));
        }
        for (nueve, quince) in frentes {
            b.campo(nueve, baja, 0, 2);
            b.campo(nueve, media, 3, 4);
            b.campo(quince, alta, 0, 2);
        }
        if self.resistencia != 0 && puerto != 0 {
            b.campo(r::CORE_DIG_IOCTRL_RW_AFE_CB_CTRL_2_8, self.resistencia, 0, 3);
            b.campo(r::CORE_DIG_IOCTRL_RW_AFE_CB_CTRL_2_7, 1, 11, 11);
        }
    }
}
