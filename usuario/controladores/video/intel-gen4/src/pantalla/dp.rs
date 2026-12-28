//! El lado de la gráfica de un enlace DisplayPort (`pantalla::enlace`): por el
//! registro del puerto (G4x a Ivy Bridge, Valleyview) o por un DDI (Haswell y
//! Broadwell).

use alloc::format;

use controlador::{Fallo, espera};
use pantalla::enlace::{Ajuste, Enlace, Limites, Patron, Transmisor};

use crate::chip::{Arquitectura, Chip, Plataforma};
use crate::mmio::Mmio;
use crate::pantalla::conectores::{DP_A, Salida};
use crate::pantalla::dpio::Phy;

const PUERTO_ENCENDIDO: u32 = 1 << 31;
const ENTRAMADO_MEJORADO: u32 = 1 << 18;
const PLL_EDP_162: u32 = 1 << 16;
const PLL_EDP_ENCENDER: u32 = 1 << 14;
const SINCRONIA_V: u32 = 1 << 4;
const SINCRONIA_H: u32 = 1 << 3;

const DDI_BUF_TRANS: usize = 0x6_4e00;
const DP_TP_CTL: usize = 0x6_4040;
const DP_TP_STATUS: usize = 0x6_4044;
const PORT_CLK_SEL: usize = 0x4_6100;
const BUF_ENCENDIDO: u32 = 1 << 31;
const BUF_QUIETO: u32 = 1 << 7;
const BUF_INVERTIDO: u32 = 1 << 16;
const BUF_A_CUATRO: u32 = 1 << 4;
const TP_ENCENDIDO: u32 = 1 << 31;
const TP_MST: u32 = 1 << 27;
const TP_MEJORADO: u32 = 1 << 18;
const TP_PATRON: u32 = 7 << 8;
const TP_QUIETO_HECHO: u32 = 1 << 25;

/// El puerto DisplayPort de gen 4 a 7 sin DDI.
pub struct PuertoDp<'a> {
    pub regs: &'a Mmio,
    pub chip: &'a Chip,
    pub registro: usize,
    pub tuberia: usize,
    pub sincronia: (bool, bool),
    /// El PHY, en Valleyview y Cherryview: allí van los niveles de señal.
    pub phy: Option<&'a Phy<'a>>,
    letra: u8,
    /// El valor que se está armando.
    valor: u32,
}

impl<'a> PuertoDp<'a> {
    pub fn nuevo(chip: &'a Chip, regs: &'a Mmio, s: &Salida, tuberia: usize, sincronia: (bool, bool)) -> PuertoDp<'a> {
        PuertoDp { regs, chip, registro: s.registro_dp, tuberia, sincronia, phy: None, letra: s.letra, valor: 0 }
    }

    /// El patrón va en los bits 10:8 en CPT y en el eDP de Ivy Bridge; si no, en 29:28.
    fn como_cpt(&self) -> bool {
        let cpt = matches!(self.chip.plataforma, Plataforma::SandyBridge | Plataforma::IvyBridge);
        if self.registro == DP_A { self.chip.plataforma == Plataforma::IvyBridge } else { cpt }
    }

    fn con_patron(&self, p: u32) -> u32 {
        if self.como_cpt() { self.valor & !(7 << 8) | p << 8 } else { self.valor & !(3 << 28) | p << 28 }
    }

    fn escribir(&mut self) {
        self.regs.escribir(self.registro, self.valor);
        self.regs.asentar(self.registro);
    }

    /// El voltaje y el preénfasis, en los bits de cada puerto.
    fn niveles(&self, a: Ajuste) -> (u32, u32) {
        let (v, p) = (u32::from(a.voltaje.min(3)), u32::from(a.preenfasis.min(3)));
        if self.registro == DP_A && self.chip.plataforma == Plataforma::SandyBridge {
            let n = match (v, p) {
                (0 | 1, 0) => 0x00,
                (0, 1) => 0x01,
                (0 | 1, 2) => 0x3a,
                (1 | 2, 1) => 0x39,
                (2 | 3, 0) => 0x38,
                _ => 0x00,
            };
            return (0x3f << 22, n << 22);
        }
        if self.registro == DP_A && self.chip.plataforma == Plataforma::IvyBridge {
            let n = match (v, p) {
                (0, 0) => 0x24,
                (0, 1) => 0x2a,
                (0 | 1, 2) => 0x2f,
                (1, 0) => 0x30,
                (1, 1) => 0x36,
                (2, 0) => 0x38,
                (2, 1) => 0x3e,
                _ => 0x00,
            };
            return (0x3f << 22, n << 22);
        }
        (7 << 25 | 7 << 22, v << 25 | p << 22)
    }
}

impl Transmisor for PuertoDp<'_> {
    fn limites(&self) -> Limites {
        // El PHY de los Atom tiene los cuatro niveles.
        let n = if self.chip.atom() { 3 } else { 2 };
        Limites { carriles: 4, simbolo_khz: 270_000, voltaje: n, preenfasis: n, patron3: false, patron4: false }
    }

    fn encender(&mut self, enlace: &Enlace) -> Result<(), Fallo> {
        let detectado = self.regs.leer(self.registro) & 1 << 2;
        let mut v = detectado | u32::from(enlace.carriles.saturating_sub(1)) << 19;
        let (h, vs) = self.sincronia;
        v |= if h { SINCRONIA_H } else { 0 } | if vs { SINCRONIA_V } else { 0 };
        let cpt_en_pch = self.como_cpt() && self.registro != DP_A;
        if !cpt_en_pch {
            let bit = if self.chip.plataforma == Plataforma::IvyBridge { 29 } else { 30 };
            if self.chip.plataforma == Plataforma::Cherryview {
                v |= (self.tuberia as u32) << 16;
            } else {
                v |= (self.tuberia as u32) << bit;
            }
        }
        v |= ENTRAMADO_MEJORADO;
        self.valor = v;
        // El eDP del procesador tiene su propio PLL, que va antes que el puerto.
        if self.registro == DP_A {
            if enlace.velocidad.simbolo_khz == 162_000 {
                self.valor |= PLL_EDP_162;
            }
            // Si ya corre a esa frecuencia, no se toca.
            let puesto = self.regs.leer(DP_A);
            if puesto & PLL_EDP_ENCENDER != 0 && puesto & 3 << 16 == self.valor & 3 << 16 {
                self.valor |= PLL_EDP_ENCENDER;
                return Ok(());
            }
            self.escribir();
            espera::pausa_us(500);
            self.valor |= PLL_EDP_ENCENDER;
            self.escribir();
            espera::pausa_us(200);
        }
        Ok(())
    }

    fn patron(&mut self, enlace: &Enlace, patron: Patron) -> Result<(), Fallo> {
        let p = match patron {
            Patron::Entrenar(1) => 0,
            Patron::Entrenar(2) => 1,
            Patron::Entrenar(n) => return Err(Fallo::no_soportado(&format!("el patrón {} en este puerto", n))),
            Patron::Normal { mejorado } => {
                if !mejorado {
                    self.valor &= !ENTRAMADO_MEJORADO;
                }
                3
            }
        };
        let _ = enlace;
        self.valor = self.con_patron(p);
        let primera = self.valor & PUERTO_ENCENDIDO == 0;
        if primera {
            // La primera escritura con el patrón 1 y luego el encendido.
            self.escribir();
            self.valor |= PUERTO_ENCENDIDO;
        }
        self.escribir();
        if primera && let Some(phy) = self.phy {
            phy.puerto_encendido(self.letra, self.tuberia)?;
        }
        Ok(())
    }

    fn ajustar(&mut self, enlace: &Enlace, ajustes: &[Ajuste]) -> Result<(), Fallo> {
        // Todos los carriles llevan el mismo nivel: el del primero.
        if let Some(&a) = ajustes.first()
            && let Some(phy) = self.phy
        {
            return phy.niveles_dp(self.letra, a.voltaje, a.preenfasis, enlace.carriles);
        }
        if let Some(&a) = ajustes.first() {
            let (mascara, bits) = self.niveles(a);
            self.valor = self.valor & !mascara | bits;
            self.escribir();
        }
        Ok(())
    }

    fn apagar(&mut self) -> Result<(), Fallo> {
        let mut v = self.regs.leer(self.registro);
        if v & PUERTO_ENCENDIDO == 0 {
            return Ok(());
        }
        self.valor = v;
        v = self.con_patron(2);
        self.regs.escribir(self.registro, v);
        self.regs.asentar(self.registro);
        espera::pausa_us(100);
        v &= !PUERTO_ENCENDIDO;
        self.regs.escribir(self.registro, v);
        self.regs.asentar(self.registro);
        // En Ironlake un puerto que quedó en la tubería B estorba a los demás:
        // se pasa un momento por la A.
        if self.chip.plataforma == Plataforma::Ironlake && self.registro != DP_A && v & 1 << 30 != 0 {
            v &= !(1 << 30 | 3 << 28);
            for bits in [PUERTO_ENCENDIDO, PUERTO_ENCENDIDO, 0] {
                self.regs.escribir(self.registro, v | bits);
                self.regs.asentar(self.registro);
            }
        }
        if self.registro == DP_A {
            self.regs.escribir(self.registro, v & !PLL_EDP_ENCENDER);
            self.regs.asentar(self.registro);
            espera::pausa_us(200);
        }
        espera::pausa_ms(20);
        self.valor = 0;
        Ok(())
    }
}

/// Un puerto DDI en DisplayPort.
pub struct DdiDp<'a> {
    pub regs: &'a Mmio,
    pub letra: u8,
    pub invertido: bool,
    pub mst: bool,
    /// El nivel de la tabla de ajustes que hay puesto.
    nivel: u32,
    buf: u32,
}

impl<'a> DdiDp<'a> {
    pub fn nuevo(regs: &'a Mmio, letra: u8, invertido: bool) -> DdiDp<'a> {
        DdiDp { regs, letra, invertido, mst: false, nivel: 0, buf: 0 }
    }

    fn en(&self, base: usize) -> usize {
        base + 0x100 * usize::from(self.letra)
    }

    fn buf_ctl(&self) -> usize {
        0x6_4000 + 0x100 * usize::from(self.letra)
    }

    fn esperar_quieto(&self) {
        espera::hasta(1000, || self.regs.gt_leer(self.buf_ctl()) & BUF_QUIETO != 0);
    }
}

impl Transmisor for DdiDp<'_> {
    fn limites(&self) -> Limites {
        Limites { carriles: 4, simbolo_khz: 540_000, voltaje: 2, preenfasis: 3, patron3: true, patron4: false }
    }

    fn encender(&mut self, enlace: &Enlace) -> Result<(), Fallo> {
        let reloj = match enlace.velocidad.simbolo_khz {
            540_000 => 0u32,
            270_000 => 1,
            162_000 => 2,
            otro => return Err(Fallo::no_soportado(&format!("un enlace DisplayPort a {} kHz por DDI", otro))),
        };
        self.regs.gt_escribir(PORT_CLK_SEL + 4 * usize::from(self.letra), reloj << 29);
        espera::pausa_us(20);
        let mut tp = TP_ENCENDIDO | TP_MEJORADO;
        if self.mst {
            tp = TP_ENCENDIDO | TP_MST;
        }
        self.regs.gt_escribir(self.en(DP_TP_CTL), tp);
        let mut buf = BUF_ENCENDIDO | u32::from(enlace.carriles.saturating_sub(1)) << 1;
        if self.invertido {
            buf |= BUF_INVERTIDO;
        }
        if self.letra == 0 {
            // El puerto A con cuatro carriles se los quita al E.
            buf |= self.regs.gt_leer(self.buf_ctl()) & BUF_A_CUATRO;
        }
        self.buf = buf;
        self.regs.gt_escribir(self.buf_ctl(), buf | self.nivel << 24);
        espera::pausa_us(600);
        Ok(())
    }

    fn patron(&mut self, _enlace: &Enlace, patron: Patron) -> Result<(), Fallo> {
        let ctl = self.en(DP_TP_CTL);
        let poner = |p: u32| {
            let v = self.regs.gt_leer(ctl) & !TP_PATRON;
            self.regs.gt_escribir(ctl, v | p << 8);
        };
        match patron {
            Patron::Entrenar(1) => poner(0),
            Patron::Entrenar(2) => poner(1),
            Patron::Entrenar(3) => poner(4),
            Patron::Entrenar(n) => return Err(Fallo::no_soportado(&format!("el patrón {} por DDI", n))),
            Patron::Normal { mejorado } => {
                poner(2);
                // El puerto A no avisa que mandó los símbolos de reposo.
                if self.letra != 0 {
                    espera::hasta(2000, || self.regs.gt_leer(self.en(DP_TP_STATUS)) & TP_QUIETO_HECHO != 0);
                } else {
                    espera::pausa_ms(1);
                }
                if !mejorado {
                    self.regs.gt_escribir(ctl, self.regs.gt_leer(ctl) & !TP_MEJORADO);
                }
                poner(3);
            }
        }
        Ok(())
    }

    fn ajustar(&mut self, _enlace: &Enlace, ajustes: &[Ajuste]) -> Result<(), Fallo> {
        if let Some(&a) = ajustes.first() {
            // El orden de la tabla: por voltaje y dentro por preénfasis.
            self.nivel = match a.voltaje {
                0 => u32::from(a.preenfasis.min(3)),
                1 => 4 + u32::from(a.preenfasis.min(2)),
                _ => 7 + u32::from(a.preenfasis.min(1)),
            };
            self.regs.gt_escribir(self.buf_ctl(), self.buf | self.nivel << 24);
            espera::pausa_us(100);
        }
        Ok(())
    }

    fn apagar(&mut self) -> Result<(), Fallo> {
        let buf = self.regs.gt_leer(self.buf_ctl());
        if buf & BUF_ENCENDIDO != 0 {
            self.regs.gt_escribir(self.buf_ctl(), buf & !BUF_ENCENDIDO);
            self.esperar_quieto();
        }
        self.regs.gt_escribir(self.en(DP_TP_CTL), 0);
        self.regs.gt_escribir(PORT_CLK_SEL + 4 * usize::from(self.letra), 7 << 29);
        Ok(())
    }
}

/// Los niveles eléctricos de DisplayPort que van en la tabla de cada DDI.
const HSW_DP: [(u32, u32); 9] = [
    (0x00ff_ffff, 0x0006_000e),
    (0x00d7_5fff, 0x0005_000a),
    (0x00c3_0fff, 0x0004_0006),
    (0x80aa_afff, 0x000b_0000),
    (0x00ff_ffff, 0x0005_000a),
    (0x00d7_5fff, 0x000c_0004),
    (0x80c3_0fff, 0x000b_0000),
    (0x00ff_ffff, 0x0004_0006),
    (0x80d7_5fff, 0x000b_0000),
];
const BDW_DP: [(u32, u32); 9] = [
    (0x00ff_ffff, 0x0007_000e),
    (0x00d7_5fff, 0x000e_000a),
    (0x00be_ffff, 0x0014_0006),
    (0x80b2_cfff, 0x001b_0002),
    (0x00ff_ffff, 0x000e_000a),
    (0x00db_6fff, 0x0016_0005),
    (0x80c7_1fff, 0x001a_0002),
    (0x00f7_dfff, 0x0018_0004),
    (0x80d7_5fff, 0x001b_0002),
];
const BDW_EDP: [(u32, u32); 9] = [
    (0x00ff_ffff, 0x0000_0012),
    (0x00eb_afff, 0x0002_0011),
    (0x00c7_1fff, 0x0006_000f),
    (0x00aa_afff, 0x000e_000a),
    (0x00ff_ffff, 0x0002_0011),
    (0x00db_6fff, 0x0005_000f),
    (0x00be_efff, 0x000a_000c),
    (0x00ff_ffff, 0x0005_000f),
    (0x00db_6fff, 0x000a_000c),
];
pub const HSW_FDI: [(u32, u32); 9] = [
    (0x00ff_ffff, 0x0007_000e),
    (0x00d7_5fff, 0x000f_000a),
    (0x00c3_0fff, 0x0006_0006),
    (0x00aa_afff, 0x001e_0000),
    (0x00ff_ffff, 0x000f_000a),
    (0x00d7_5fff, 0x0016_0004),
    (0x00c3_0fff, 0x001e_0000),
    (0x00ff_ffff, 0x0006_0006),
    (0x00d7_5fff, 0x001e_0000),
];
pub const BDW_FDI: [(u32, u32); 9] = [
    (0x00ff_ffff, 0x0001_000e),
    (0x00d7_5fff, 0x0004_000a),
    (0x00c3_0fff, 0x0007_0006),
    (0x00aa_afff, 0x000c_0000),
    (0x00ff_ffff, 0x0004_000a),
    (0x00d7_5fff, 0x0009_0004),
    (0x00c3_0fff, 0x000c_0000),
    (0x00ff_ffff, 0x0007_0006),
    (0x00d7_5fff, 0x000c_0000),
];
const HSW_HDMI: [(u32, u32); 12] = [
    (0x00ff_ffff, 0x0006_000e),
    (0x00e7_9fff, 0x000e_000c),
    (0x00d7_5fff, 0x0005_000a),
    (0x00ff_ffff, 0x0005_000a),
    (0x00e7_9fff, 0x001d_0007),
    (0x00d7_5fff, 0x000c_0004),
    (0x00ff_ffff, 0x0004_0006),
    (0x80e7_9fff, 0x0003_0002),
    (0x00ff_ffff, 0x0014_0005),
    (0x00ff_ffff, 0x000c_0004),
    (0x00ff_ffff, 0x001c_0003),
    (0x80ff_ffff, 0x0003_0002),
];
const BDW_HDMI: [(u32, u32); 10] = [
    (0x00ff_ffff, 0x0007_000e),
    (0x00d7_5fff, 0x000e_000a),
    (0x00be_ffff, 0x0014_0006),
    (0x00ff_ffff, 0x0009_000d),
    (0x00ff_ffff, 0x000e_000a),
    (0x00d7_ffff, 0x0014_0006),
    (0x80cb_2fff, 0x001b_0002),
    (0x00ff_ffff, 0x0014_0006),
    (0x80e7_9fff, 0x001b_0002),
    (0x80ff_ffff, 0x001b_0002),
];

/// Escribe la tabla de ajustes de un DDI: las 9 de DisplayPort (o FDI) y la de HDMI.
pub fn preparar_ddi(chip: &Chip, regs: &Mmio, letra: u8, edp: bool, fdi: bool, nivel_hdmi: u8) {
    if chip.arquitectura() != Arquitectura::Ddi {
        return;
    }
    let bdw = chip.plataforma == Plataforma::Broadwell;
    let dp: &[(u32, u32); 9] = match (bdw, edp, fdi) {
        (true, _, true) => &BDW_FDI,
        (false, _, true) => &HSW_FDI,
        (true, true, _) => &BDW_EDP,
        (true, ..) => &BDW_DP,
        _ => &HSW_DP,
    };
    let base = DDI_BUF_TRANS + 0x60 * usize::from(letra);
    for (i, &(a, b)) in dp.iter().enumerate() {
        regs.gt_escribir(base + 8 * i, a);
        regs.gt_escribir(base + 8 * i + 4, b);
    }
    let hdmi: &[(u32, u32)] = if bdw { &BDW_HDMI } else { &HSW_HDMI };
    // El VBT dice el nivel; si no vale, el habitual.
    let habitual = if bdw { 7 } else { 6 };
    let n = usize::from(nivel_hdmi);
    let &(a, b) = hdmi.get(if n < hdmi.len() { n } else { habitual }).unwrap_or(&hdmi[0]);
    regs.gt_escribir(base + 8 * 9, a);
    regs.gt_escribir(base + 8 * 9 + 4, b);
}
