//! El PHY DPIO de Valleyview y Cherryview: el bus lateral por el que se
//! programa, el PLL de cada tubería y los carriles de cada puerto. Las
//! direcciones, los valores y el orden de las secuencias son datos del chip
//! tomados de i915 (I-089).
//!
//! El PHY 0 tiene dos canales (puertos B y C, tuberías A y B) y en Cherryview
//! hay además un PHY 1 de un canal (puerto D, tubería C). El PLL va con la
//! tubería y los carriles con el puerto.

use alloc::format;
use core::cell::Cell;

use controlador::{Fallo, espera};

use crate::chip::{Chip, Plataforma};
use crate::mmio::Mmio;

// El bus lateral (IOSF), en direcciones de pantalla.
const TIMBRE: usize = 0x2100;
const DATO: usize = 0x2104;
const DIRECCION: usize = 0x2108;
const OCUPADO: u32 = 1;
const PUERTO_PUNIT: u32 = 0x04;
const PUERTO_DPIO: u32 = 0x12;
const PUERTO_DPIO_2: u32 = 0x1a;
const LEER_MMIO: u32 = 0x00;
const ESCRIBIR_MMIO: u32 = 0x01;
const LEER_CR: u32 = 0x06;
const ESCRIBIR_CR: u32 = 0x07;

const DPIO_CTL: usize = 0x2110;
const CMNRST: u32 = 1;

const DPLL: [usize; 3] = [0x6014, 0x6018, 0x6030];
const DPLL_MD: [usize; 2] = [0x601c, 0x6020];
const PHY_ESTADO: usize = 0x6240;
const PHY_CONTROL: usize = 0x6_0100;
const PHY_ENCENDIDO: usize = 0x6_0104;
const CBR4: usize = 0x7_0450;

const VCO: u32 = 1 << 31;
const BUFER_EXTERNO: u32 = 1 << 30;
const REFERENCIA: u32 = 1 << 29;
const SIN_VGA: u32 = 1 << 28;
const ENGANCHADO: u32 = 1 << 15;
const CRI: u32 = 1 << 14;
/// En Valleyview es el reloj de referencia integrado; en Cherryview, el
/// ensanchado.
const REFERENCIA_INTERNA: u32 = 1 << 13;

// Los pozos de energía del PUNIT.
const PWRGT_CTRL: u32 = 0x60;
const PWRGT_ESTADO: u32 = 0x61;
const POZO_PANTALLA: u32 = 3;
const POZO_DPIO_BC: u32 = 5;
const POZO_DPIO_D: u32 = 12;

/// El reloj de referencia de los PLL, en kHz.
const REF_KHZ: u64 = 100_000;

/// Los divisores de un PLL. En Cherryview `m2` lleva 22 bits de fracción.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Divisores {
    pub n: u32,
    pub m1: u32,
    pub m2: u32,
    pub p1: u32,
    pub p2: u32,
    pub reloj_khz: u32,
}

/// Qué sale por el PLL: cambia el filtro y los ajustes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Uso {
    Dp,
    Hdmi,
    Analogico,
}

fn dividir(a: u64, b: u64) -> u64 {
    a.saturating_add(b / 2) / b.max(1)
}

/// Los divisores para un reloj cualquiera (HDMI, DVI y analógico).
pub fn buscar(chip: &Chip, khz: u32) -> Result<Divisores, Fallo> {
    let chv = chip.plataforma == Plataforma::Cherryview;
    let fuera = || Fallo::no_soportado(&format!("un reloj de píxel de {} kHz en este PHY", khz));
    let tope = if chv { 540_000 } else { 270_000 };
    if khz < 25_000 || khz > tope {
        return Err(fuera());
    }
    let objetivo = u64::from(khz);
    let mut mejor: Option<(Divisores, u32, u64)> = None;
    let (p1_min, p1_max) = if chv { (2u32, 4u32) } else { (2, 3) };
    let (p2_min, p2_max) = if chv { (1u32, 14u32) } else { (2, 20) };
    let n_max = if chv { 1u32 } else { 5 };
    for n in 1..=n_max {
        for p1 in (p1_min..=p1_max).rev() {
            let mut p2 = p2_max;
            while p2 >= p2_min {
                let p = u64::from(p1) * u64::from(p2) * 5;
                let m1s: &[u32] = if chv { &[2] } else { &[2, 3] };
                for &m1 in m1s {
                    let desplazado = objetivo * p * u64::from(n) * if chv { 1 << 22 } else { 1 };
                    let m2 = dividir(desplazado, REF_KHZ * u64::from(m1));
                    let (m2_min, m2_max) = if chv { (24u64 << 22, 175u64 << 22) } else { (11, 156) };
                    if m2 < m2_min || m2 > m2_max {
                        continue;
                    }
                    let divisor = u64::from(n) * if chv { 1 << 22 } else { 1 };
                    let vco = dividir(REF_KHZ * u64::from(m1) * m2, divisor);
                    let (vco_min, vco_max) = if chv { (4_800_000, 6_480_000) } else { (4_000_000, 6_000_000) };
                    if vco < vco_min || vco > vco_max {
                        continue;
                    }
                    let punto = dividir(vco, p);
                    if punto < 25_000 || punto > u64::from(tope) {
                        continue;
                    }
                    let error = punto.abs_diff(objetivo) * 1_000_000 / objetivo;
                    let d = Divisores { n, m1, m2: m2 as u32, p1, p2, reloj_khz: punto as u32 };
                    let p = p as u32;
                    let sirve = match mejor {
                        None => true,
                        // En Cherryview solo cuenta el P más grande.
                        Some((_, mp, _)) if chv => p > mp,
                        Some((_, mp, me)) => (error < 100 && p > mp) || error + 10 < me,
                    };
                    if sirve {
                        let guardado = if !chv && mejor.is_some_and(|(_, mp, _)| error < 100 && p > mp) { 0 } else { error };
                        mejor = Some((d, p, guardado));
                    }
                }
                p2 -= if p2 > 10 { 2 } else { 1 };
                if p2 == 0 {
                    break;
                }
            }
        }
    }
    mejor.map(|(d, _, _)| d).ok_or_else(fuera)
}

/// Los divisores fijos de un enlace DisplayPort.
pub fn dp(chip: &Chip, simbolo_khz: u32) -> Result<Divisores, Fallo> {
    let chv = chip.plataforma == Plataforma::Cherryview;
    let (p1, p2, n, m1, m2) = match (chv, simbolo_khz) {
        (false, 162_000) => (3, 2, 5, 3, 81),
        (false, 270_000) => (2, 2, 1, 2, 27),
        (true, 162_000) => (4, 2, 1, 2, 0x819_999a),
        (true, 270_000) => (4, 1, 1, 2, 0x6c0_0000),
        _ => return Err(Fallo::no_soportado(&format!("un enlace DisplayPort a {} kHz", simbolo_khz))),
    };
    Ok(Divisores { n, m1, m2, p1, p2, reloj_khz: simbolo_khz })
}

/// El canal del PHY de un puerto (1 = B, 2 = C, 3 = D).
fn canal_de_puerto(letra: u8) -> Result<(usize, usize), Fallo> {
    match letra {
        1 => Ok((0, 0)),
        2 => Ok((0, 1)),
        3 => Ok((1, 0)),
        _ => Err(Fallo::protocolo("un puerto sin canal en el PHY")),
    }
}

/// El canal del PHY cuyo PLL usa una tubería.
fn canal_de_tuberia(t: usize) -> (usize, usize) {
    match t {
        0 => (0, 0),
        1 => (0, 1),
        _ => (1, 0),
    }
}

// Las direcciones dentro del PHY. `ch`: el canal.
fn cmn_vlv(dw: usize) -> usize {
    0x8100 + dw * 4
}
fn cmn(canal_comun: usize, dw: usize) -> usize {
    0x8100 - canal_comun * 0x80 + dw * 4
}
fn pll_vlv(ch: usize, dw: usize) -> usize {
    0x8000 + ch * 0x20 + dw * 4
}
fn pll_chv(ch: usize, dw: usize) -> usize {
    0x8000 + ch * 0x180 + dw * 4
}
const REF_DW11: usize = 0x80ac;
fn pcs(ch: usize, mitad: usize, dw: usize) -> usize {
    0x200 + ch * 0x2400 + mitad * 0x200 + dw * 4
}
fn pcs_grupo(ch: usize, dw: usize) -> usize {
    0x8200 + ch * 0x200 + dw * 4
}
const PCS_DW17_TODOS: usize = 0xc000 + 17 * 4;
fn tx(ch: usize, carril: usize, dw: usize) -> usize {
    0x80 + ch * 0x2400 + carril * 0x200 + dw * 4
}
fn tx_grupo(ch: usize, dw: usize) -> usize {
    0x8280 + ch * 0x200 + dw * 4
}
/// Los registros comunes que en Cherryview dependen del canal.
fn cmn_13(ch: usize) -> usize {
    if ch == 0 { cmn(0, 13) } else { cmn(1, 0) }
}
fn cmn_14(ch: usize) -> usize {
    if ch == 0 { cmn(0, 14) } else { cmn(1, 1) }
}
fn cmn_19(ch: usize) -> usize {
    if ch == 0 { cmn(0, 19) } else { cmn(1, 6) }
}

/// Una operación en el bus lateral.
pub(crate) fn lateral(regs: &Mmio, puerto: u32, codigo: u32, direccion: u32, dato: u32) -> Result<u32, Fallo> {
    regs.esperar("que el bus lateral quede libre", TIMBRE, OCUPADO, 0, 5_000)?;
    regs.escribir(DIRECCION, direccion);
    regs.escribir(DATO, dato);
    regs.escribir(TIMBRE, codigo << 16 | puerto << 8 | 0xf << 4 | OCUPADO);
    regs.esperar("que el bus lateral conteste", TIMBRE, OCUPADO, 0, 10_000)?;
    Ok(regs.leer(DATO))
}

/// El PHY de una gráfica Valleyview o Cherryview. `control` es la copia en
/// memoria de su registro de control, que el chip no deja leer con seguridad.
pub struct Phy<'a> {
    pub chip: &'a Chip,
    pub regs: &'a Mmio,
    pub control: &'a Cell<Option<u32>>,
}

impl Phy<'_> {
    fn chv(&self) -> bool {
        self.chip.plataforma == Plataforma::Cherryview
    }

    fn puerto(&self, phy: usize) -> u32 {
        if self.chv() && phy == 0 { PUERTO_DPIO_2 } else { PUERTO_DPIO }
    }

    fn leer(&self, phy: usize, reg: usize) -> Result<u32, Fallo> {
        let v = lateral(self.regs, self.puerto(phy), LEER_MMIO, reg as u32, 0)?;
        if v == u32::MAX {
            return Err(Fallo::protocolo(&format!("el PHY {} no responde en {:#x}: está sin energía", phy, reg)));
        }
        Ok(v)
    }

    fn escribir(&self, phy: usize, reg: usize, valor: u32) -> Result<(), Fallo> {
        lateral(self.regs, self.puerto(phy), ESCRIBIR_MMIO, reg as u32, valor).map(|_| ())
    }

    fn cambiar(&self, phy: usize, reg: usize, quitar: u32, poner: u32) -> Result<(), Fallo> {
        let v = self.leer(phy, reg)?;
        self.escribir(phy, reg, v & !quitar | poner)
    }

    // --- Energía --------------------------------------------------------------------------

    fn punit_leer(&self, reg: u32) -> Result<u32, Fallo> {
        lateral(self.regs, PUERTO_PUNIT, LEER_CR, reg, 0)
    }

    /// Enciende un pozo de energía por el PUNIT.
    fn encender_pozo(&self, indice: u32) -> Result<(), Fallo> {
        let mascara = 3u32 << (indice * 2);
        let control = self.punit_leer(PWRGT_CTRL)?;
        if control & mascara != 0 {
            lateral(self.regs, PUERTO_PUNIT, ESCRIBIR_CR, PWRGT_CTRL, control & !mascara)?;
        }
        let mut ultimo = Ok(0);
        let listo = espera::hasta(100_000, || {
            ultimo = self.punit_leer(PWRGT_ESTADO);
            matches!(ultimo, Ok(v) if v & mascara == 0)
        });
        if !listo {
            return Err(match ultimo {
                Err(f) => f,
                Ok(v) => Fallo::protocolo(&format!("el pozo de energía {} no se enciende (estado {:#010x})", indice, v)),
            });
        }
        Ok(())
    }

    /// Lo que hay que rehacer tras un reposo, cuando la energía del PHY se
    /// perdió: los pozos, las referencias de los PLL y el fin del reinicio común.
    pub fn reanudar(&self) -> Result<(), Fallo> {
        self.encender_pozo(POZO_PANTALLA)?;
        for (t, &reg) in DPLL.iter().enumerate().take(self.chip.tuberias()) {
            let v = self.regs.leer(reg) | REFERENCIA | SIN_VGA | if t > 0 { CRI } else { 0 };
            self.regs.escribir(reg, v);
        }
        espera::pausa_us(1);
        self.encender_pozo(POZO_DPIO_BC)?;
        if self.chv() {
            self.encender_pozo(POZO_DPIO_D)?;
            // Sin copia anterior: los dos PHY con los carriles apagados.
            let mut control = self.control_inicial();
            for phy in 0..2 {
                self.regs.esperar("que el PHY tenga energía", PHY_ENCENDIDO, 1 << (31 - phy), 1 << (31 - phy), 10_000)?;
                // Apagado dinámico de lo que no se usa.
                self.cambiar(phy, cmn(0, 28), 0, 1 << 23 | 1 << 22 | 3)?;
                if phy == 0 {
                    self.cambiar(phy, cmn(1, 6), 0, 1 << 28)?;
                } else {
                    self.cambiar(phy, cmn(0, 30), 0, 1 << 6)?;
                }
                control |= 1 << phy;
                self.control.set(Some(control));
                self.regs.escribir(PHY_CONTROL, control);
            }
        } else {
            self.regs.cambiar(DPIO_CTL, 0, CMNRST);
        }
        Ok(())
    }

    /// El valor de control que corresponde a lo que ya está encendido.
    fn control_inicial(&self) -> u32 {
        // Espera de 600 ns entre reguladores y reposo profundo en cada canal.
        let mut v = 2 << 23 | 2 << 25 | 7 << 2 | 7 << 5 | 7 << 8;
        let estado = self.regs.leer(DPLL[0]);
        let de_d = self.regs.leer(PHY_ESTADO) & 0xf;
        let puertos = [(0u32, 0u32, estado & 0xf), (0, 1, estado >> 4 & 0xf), (1, 0, de_d)];
        for (phy, ch, listos) in puertos {
            let mascara = if listos == 0xf { 0 } else { listos };
            if listos != 0xf {
                v |= 1 << (2 * phy + ch + 27);
            }
            v |= mascara << (8 * phy + 4 * ch + 11);
        }
        v
    }

    /// La copia del registro de control; la primera vez se reconstruye de lo
    /// que dejó el firmware, con los dos PHY fuera del reinicio común.
    fn copia(&self) -> u32 {
        self.control.get().unwrap_or_else(|| self.control_inicial() | 3)
    }

    fn controlar(&self, quitar: u32, poner: u32) {
        let v = self.copia() & !quitar | poner;
        self.control.set(Some(v));
        self.regs.escribir(PHY_CONTROL, v);
    }

    /// Fuerza (o suelta) la energía de un canal.
    fn forzar_canal(&self, phy: usize, ch: usize, forzar: bool) -> bool {
        let bit = 1u32 << (2 * phy + ch + 27);
        let estaba = self.copia() & bit != 0;
        if estaba != forzar {
            self.controlar(if forzar { 0 } else { bit }, if forzar { bit } else { 0 });
        }
        estaba
    }

    /// Qué carriles de un canal quedan sin energía.
    fn carriles_apagados(&self, phy: usize, ch: usize, forzar: bool, mascara: u32) {
        let sitio = 8 * phy + 4 * ch + 11;
        let bit = 1u32 << (2 * phy + ch + 27);
        self.controlar(0xf << sitio | bit, mascara << sitio | if forzar { bit } else { 0 });
    }

    // --- PLL ------------------------------------------------------------------------------

    fn preparar_vlv(&self, t: usize, d: &Divisores, uso: Uso) -> Result<(), Fallo> {
        let (phy, ch) = canal_de_tuberia(t);
        if t == 1 {
            // La calibración del amplificador del PLL B se fuerza a un valor razonable.
            self.cambiar(phy, pll_vlv(ch, 17), 0xff, 0x30)?;
            self.cambiar(phy, REF_DW11, 0xff00_0000, 0x8c00_0000)?;
            self.cambiar(phy, pll_vlv(ch, 17), 0xff, 0)?;
            self.cambiar(phy, REF_DW11, 0xff00_0000, 0xb000_0000)?;
        }
        self.escribir(phy, PCS_DW17_TODOS, 0x0100_000f)?;
        self.cambiar(phy, pll_vlv(ch, 16), 0xff00_0000, 0)?;
        self.escribir(phy, cmn_vlv(0), 0x610)?;
        let mut div = 1 << 28 | 1 << 24 | d.p1 << 21 | d.p2 << 16 | d.n << 12 | d.m1 << 8 | (d.m2 & 0xff);
        self.escribir(phy, pll_vlv(ch, 3), div)?;
        div |= 1 << 11;
        self.escribir(phy, pll_vlv(ch, 3), div)?;
        let filtro = if d.reloj_khz == 162_000 || uso != Uso::Dp { 0x009f_0003 } else { 0x00d0_000f };
        self.escribir(phy, pll_vlv(ch, 18), filtro)?;
        let corriente = if (uso == Uso::Dp) == (t == 0) { 0x0df4_0000 } else { 0x0df7_0000 };
        self.escribir(phy, pll_vlv(ch, 5), corriente)?;
        let v = self.leer(phy, pll_vlv(ch, 7))? & 0x0000_ff00 | 0x01c0_0000;
        self.escribir(phy, pll_vlv(ch, 7), v | if uso == Uso::Dp { 0x0100_0000 } else { 0 })?;
        self.escribir(phy, pll_vlv(ch, 19), 0x8787_1000)
    }

    fn preparar_chv(&self, t: usize, d: &Divisores) -> Result<(), Fallo> {
        let (phy, ch) = canal_de_tuberia(t);
        // S1 = 5 y K = 1.
        self.escribir(phy, cmn_13(ch), 5 << 21 | d.p1 << 13 | d.p2 << 8 | 1 << 4)?;
        self.escribir(phy, pll_chv(ch, 0), d.m2 >> 22)?;
        // M1 se programa «entre dos» (0).
        self.escribir(phy, pll_chv(ch, 1), d.n << 8)?;
        let fraccion = d.m2 & 0x3f_ffff;
        self.escribir(phy, pll_chv(ch, 2), fraccion)?;
        let con = if fraccion != 0 { 1 << 16 } else { 0 };
        self.cambiar(phy, pll_chv(ch, 3), 1 << 16 | 0xf, con | 2)?;
        self.cambiar(phy, pll_chv(ch, 9), 7 << 1 | 1, 5 << 1 | u32::from(fraccion == 0))?;
        let vco = dividir(REF_KHZ * u64::from(d.m1) * u64::from(d.m2), u64::from(d.n) << 22);
        let (prop, integral, ganancia, tdc) = if vco == 5_400_000 {
            (3, 8, 1, 9)
        } else if vco <= 6_200_000 {
            (5, 0xb, 3, 9)
        } else if vco <= 6_480_000 {
            (4, 9, 3, 8)
        } else {
            (4, 9, 3, 0)
        };
        self.escribir(phy, pll_chv(ch, 6), ganancia << 16 | integral << 8 | prop)?;
        self.cambiar(phy, pll_chv(ch, 8), 0x3ff, tdc)?;
        self.cambiar(phy, cmn_14(ch), 0, 1 << 14)
    }

    fn esperar_enganche(&self, t: usize) -> Result<(), Fallo> {
        self.regs.esperar("que el PLL enganche", DPLL[t.min(2)], ENGANCHADO, ENGANCHADO, 10_000)
    }

    /// Arranca el PLL de la tubería `t` con los divisores `d`.
    pub fn encender_pll(&self, t: usize, d: &Divisores, uso: Uso) -> Result<(), Fallo> {
        let t = t.min(2);
        let reg = DPLL[t];
        let comun = REFERENCIA | SIN_VGA | if t > 0 { CRI } else { 0 };
        if !self.chv() {
            let dpll = REFERENCIA_INTERNA | comun | VCO | BUFER_EXTERNO;
            self.regs.escribir(reg, dpll & !(VCO | BUFER_EXTERNO));
            self.preparar_vlv(t, d, uso)?;
            self.regs.escribir(reg, dpll);
            self.regs.asentar(reg);
            espera::pausa_us(150);
            self.esperar_enganche(t)?;
            self.regs.escribir(DPLL_MD[t.min(1)], 0);
        } else {
            let dpll = REFERENCIA_INTERNA | comun | VCO;
            self.regs.escribir(reg, dpll & !VCO);
            let (phy, ch) = canal_de_tuberia(t);
            self.preparar_chv(t, d)?;
            self.cambiar(phy, cmn_14(ch), 0, 1 << 13)?;
            espera::pausa_us(1);
            self.regs.escribir(reg, dpll);
            self.esperar_enganche(t)?;
            if t == 0 {
                self.regs.escribir(DPLL_MD[0], 0);
            } else {
                // El multiplicador de las tuberías B y C se escribe por el de B.
                self.regs.escribir(CBR4, 1 << (7 + 11 * (t - 1)));
                self.regs.escribir(DPLL_MD[1], 0);
                self.regs.escribir(CBR4, 0);
            }
        }
        self.regs.asentar(reg);
        Ok(())
    }

    /// Apaga el PLL de una tubería, dejando las referencias.
    pub fn apagar_pll(&self, t: usize) -> Result<(), Fallo> {
        let t = t.min(2);
        let v = REFERENCIA_INTERNA | REFERENCIA | SIN_VGA | if t > 0 { CRI } else { 0 };
        self.regs.escribir(DPLL[t], v);
        self.regs.asentar(DPLL[t]);
        if self.chv() {
            let (phy, ch) = canal_de_tuberia(t);
            self.cambiar(phy, cmn_14(ch), 1 << 13, 0)?;
        }
        Ok(())
    }

    // --- Carriles -------------------------------------------------------------------------

    /// Cherryview: mete (o saca) en reinicio los carriles de datos.
    fn reinicio_de_datos(&self, phy: usize, ch: usize, carriles: u8, reiniciar: bool) -> Result<(), Fallo> {
        let mitades = if carriles > 2 { 2 } else { 1 };
        let lineas = 1u32 << 16 | 1 << 7;
        for m in 0..mitades {
            self.cambiar(phy, pcs(ch, m, 0), lineas, if reiniciar { 0 } else { lineas })?;
        }
        for m in 0..mitades {
            self.cambiar(phy, pcs(ch, m, 1), 1 << 5, 1 << 23 | if reiniciar { 0 } else { 1 << 5 })?;
        }
        Ok(())
    }

    /// Antes de arrancar el PLL: deja los carriles del puerto en reinicio y
    /// les lleva el reloj de la tubería.
    pub fn antes_del_pll(&self, letra: u8, t: usize, carriles: u8) -> Result<(), Fallo> {
        let (phy, ch) = canal_de_puerto(letra)?;
        if !self.chv() {
            if self.regs.leer(DPIO_CTL) & CMNRST == 0 {
                return Err(Fallo::protocolo("el PHY sigue en reinicio común"));
            }
            self.escribir(phy, pcs_grupo(ch, 0), 1 << 16 | 1 << 7)?;
            self.escribir(phy, pcs_grupo(ch, 1), 1 << 22 | 1 << 21 | 1 << 6 | 1 << 5)?;
            self.escribir(phy, pcs_grupo(ch, 12), 0x0075_0f00)?;
            self.escribir(phy, tx_grupo(ch, 11), 0x1500)?;
            return self.escribir(phy, tx_grupo(ch, 14), 0x4040_0000);
        }
        // El PLL B está en el segundo canal: con el puerto en el primero hay
        // que darle energía a la fuerza.
        if ch == 0 && t == 1 {
            self.forzar_canal(0, 1, true);
        }
        let sin_usar = !((1u32 << carriles.min(4)) - 1) & 0xf;
        self.carriles_apagados(phy, ch, true, sin_usar);
        self.reinicio_de_datos(phy, ch, carriles, true)?;
        // El reloj de la tubería hacia los carriles de la izquierda o la derecha.
        if t != 1 {
            let lado = if ch == 0 { 3 << 22 } else { 3 << 20 };
            self.cambiar(phy, cmn(0, 5), 0xf << 20, lado)?;
        } else {
            let lado = if ch == 0 { 3 << 17 } else { 3 << 19 };
            self.cambiar(phy, cmn(1, 1), 0xf << 17, lado)?;
        }
        let canal = 1 << 20 | if t == 1 { 1 << 21 } else { 0 };
        for m in 0..if carriles > 2 { 2 } else { 1 } {
            self.cambiar(phy, pcs(ch, m, 8), 3 << 20, canal)?;
        }
        self.cambiar(phy, cmn_19(ch), 1 << 13, if t == 1 { 1 << 13 } else { 0 })
    }

    /// Con el PLL andando y antes de encender el puerto.
    pub fn antes_del_puerto(&self, letra: u8, t: usize, carriles: u8, reloj_khz: u32) -> Result<(), Fallo> {
        let (phy, ch) = canal_de_puerto(letra)?;
        if !self.chv() {
            let tuberia = if t == 1 { 1 << 21 } else { 0 };
            self.escribir(phy, pcs_grupo(ch, 8), 1 << 20 | tuberia | 0xc4)?;
            self.escribir(phy, pcs_grupo(ch, 14), 0x0076_0018)?;
            return self.escribir(phy, pcs_grupo(ch, 23), 0x0040_0888);
        }
        let mitades = if carriles > 2 { 2 } else { 1 };
        for m in 0..mitades {
            self.cambiar(phy, pcs(ch, m, 11), 1 << 3, 0)?;
        }
        for i in 0..usize::from(carriles.min(4)) {
            let upar = if carriles == 1 || i == 1 { 0 } else { 1 << 30 };
            self.escribir(phy, tx(ch, i, 14), upar)?;
        }
        let desfase: u32 = if reloj_khz > 270_000 {
            0x18
        } else if reloj_khz > 135_000 {
            0xd
        } else if reloj_khz > 67_500 {
            0x7
        } else if reloj_khz > 33_750 {
            0x4
        } else {
            0x2
        };
        for m in 0..mitades {
            self.cambiar(phy, pcs(ch, m, 11), 0, 0x1f << 24)?;
        }
        self.escribir(phy, pcs(ch, 0, 12), desfase | 1 << 6 | 0x1f << 8 | 6 << 16)?;
        if carriles > 2 {
            self.escribir(phy, pcs(ch, 1, 12), desfase | 1 << 6 | 0x1f << 8 | 7 << 16 | 5 << 20)?;
        }
        self.reinicio_de_datos(phy, ch, carriles, false)
    }

    /// El puerto ya encendió: el segundo canal vuelve a gobernarse solo.
    pub fn puerto_encendido(&self, letra: u8, t: usize) -> Result<(), Fallo> {
        let (_, ch) = canal_de_puerto(letra)?;
        let (registro, mascara) = match letra {
            1 => (DPLL[0], 0xf),
            2 => (DPLL[0], 0xf0),
            _ => (PHY_ESTADO, 0xf),
        };
        self.regs.esperar("que el puerto quede listo", registro, mascara, 0, 1_000_000)?;
        if self.chv() && ch == 0 && t == 1 {
            self.forzar_canal(0, 1, false);
        }
        Ok(())
    }

    /// Con el puerto ya apagado.
    pub fn apagar_carriles(&self, letra: u8) -> Result<(), Fallo> {
        let (phy, ch) = canal_de_puerto(letra)?;
        if self.chv() {
            self.reinicio_de_datos(phy, ch, 4, true)
        } else {
            self.escribir(phy, pcs_grupo(ch, 0), 0)?;
            self.escribir(phy, pcs_grupo(ch, 1), 0x00e0_0060)
        }
    }

    /// Con el PLL ya apagado: Cherryview suelta el reparto del reloj.
    pub fn despues_del_pll(&self, letra: u8, t: usize) -> Result<(), Fallo> {
        if !self.chv() {
            return Ok(());
        }
        let (phy, ch) = canal_de_puerto(letra)?;
        if t != 1 {
            self.cambiar(phy, cmn(0, 5), 0xf << 20, 0)?;
        } else {
            self.cambiar(phy, cmn(1, 1), 0xf << 17, 0)?;
        }
        self.carriles_apagados(phy, ch, false, 0);
        Ok(())
    }

    // --- Niveles de señal -----------------------------------------------------------------

    fn niveles_vlv(&self, letra: u8, deenfasis: u32, preenfasis: u32, escala: u32, tx3: u32) -> Result<(), Fallo> {
        let (phy, ch) = canal_de_puerto(letra)?;
        self.escribir(phy, tx_grupo(ch, 5), 0)?;
        self.escribir(phy, tx_grupo(ch, 4), deenfasis)?;
        self.escribir(phy, tx_grupo(ch, 2), escala)?;
        self.escribir(phy, tx_grupo(ch, 3), 0x0c78_2040)?;
        if tx3 != 0 {
            self.escribir(phy, tx(ch, 3, 4), tx3)?;
        }
        self.escribir(phy, pcs_grupo(ch, 11), 0x0003_0000)?;
        self.escribir(phy, pcs_grupo(ch, 9), preenfasis)?;
        self.escribir(phy, tx_grupo(ch, 5), 0x8000_0000)
    }

    /// Cherryview. `deenfasis` y `margen`, los valores de las tablas; `plena`,
    /// la escala de transición única del voltaje más alto.
    fn niveles_chv(&self, letra: u8, deenfasis: u32, margen: u32, plena: bool, carriles: u8) -> Result<(), Fallo> {
        let (phy, ch) = canal_de_puerto(letra)?;
        let mitades = if carriles > 2 { 2 } else { 1 };
        let lineas = usize::from(carriles.clamp(1, 4));
        let calculo = 3u32 << 30;
        for m in 0..mitades {
            // Fuera el cálculo y el énfasis a 9,5 dB (0).
            self.cambiar(phy, pcs(ch, m, 10), calculo | 0xf << 24 | 0xf << 16, 0)?;
        }
        for m in 0..mitades {
            self.cambiar(phy, pcs(ch, m, 9), 7 << 13 | 7 << 10, 0)?;
        }
        for i in 0..lineas {
            self.cambiar(phy, tx(ch, i, 4), 0xff << 24, deenfasis << 24)?;
        }
        for i in 0..lineas {
            self.cambiar(phy, tx(ch, i, 2), 0xff << 16 | 0xff << 8, margen << 16 | 0x9a << 8)?;
        }
        for i in 0..lineas {
            self.cambiar(phy, tx(ch, i, 3), 1 << 27, if plena { 1 << 27 } else { 0 })?;
        }
        for m in 0..mitades {
            self.cambiar(phy, pcs(ch, m, 10), 0, calculo)?;
        }
        Ok(())
    }

    /// El voltaje y el preénfasis de un enlace DisplayPort.
    pub fn niveles_dp(&self, letra: u8, voltaje: u8, preenfasis: u8, carriles: u8) -> Result<(), Fallo> {
        let p = preenfasis.min(3);
        let v = voltaje.min(3 - p);
        if self.chv() {
            let (d, m, plena) = match (p, v) {
                (0, 0) => (128, 52, false),
                (0, 1) => (128, 77, false),
                (0, 2) => (128, 102, false),
                (0, _) => (128, 154, true),
                (1, 0) => (85, 78, false),
                (1, 1) => (85, 116, false),
                (1, _) => (85, 154, false),
                (2, 0) => (64, 104, false),
                (2, _) => (64, 154, false),
                _ => (43, 154, false),
            };
            return self.niveles_chv(letra, d, m, plena, carriles);
        }
        let (de, pre, escala) = match (p, v) {
            (0, 0) => (0x2b40_5555, 0x4000, 0x552a_b83a),
            (0, 1) => (0x2b40_4040, 0x4000, 0x5548_b83a),
            (0, 2) => (0x2b24_5555, 0x4000, 0x5560_b83a),
            (0, _) => (0x2b40_5555, 0x4000, 0x5598_da3a),
            (1, 0) => (0x2b40_4040, 0x2000, 0x5552_b83a),
            (1, 1) => (0x2b40_4848, 0x2000, 0x5580_b83a),
            (1, _) => (0x2b40_4040, 0x2000, 0x55ad_da3a),
            (2, 0) => (0x2b30_5555, 0, 0x5570_b83a),
            (2, _) => (0x2b2b_4040, 0, 0x55ad_da3a),
            _ => (0x1b40_5555, 0x6000, 0x55ad_da3a),
        };
        self.niveles_vlv(letra, de, pre, escala, 0)
    }

    /// El nivel fijo de una salida HDMI o DVI.
    pub fn niveles_hdmi(&self, letra: u8) -> Result<(), Fallo> {
        if self.chv() {
            self.niveles_chv(letra, 128, 102, false, 4)
        } else {
            self.niveles_vlv(letra, 0x2b24_5f5f, 0x2000, 0x5578_b83a, 0x2b24_7878)
        }
    }
}
