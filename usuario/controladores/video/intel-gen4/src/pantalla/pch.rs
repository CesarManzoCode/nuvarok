//! La mitad de la pantalla que vive en el chip de la placa (PCH): el enlace FDI
//! que le lleva la imagen desde la tubería del procesador, su transcodificador y
//! sus relojes. Ironlake, Sandy Bridge e Ivy Bridge la usan para casi todo;
//! Haswell y Broadwell, solo para la salida VGA.

use alloc::format;

use controlador::familias::video::tipos::Modo;
use controlador::{Fallo, espera};

use crate::chip::{Arquitectura, Chip, Plataforma};
use crate::mmio::Mmio;
use crate::pantalla::dp::{BDW_FDI, HSW_FDI};
use crate::pantalla::pll::Dpll;
use crate::pantalla::tiempos;

const FDI_TX_CTL: usize = 0x6_0100;
const FDI_RX_CTL: usize = 0xf_000c;
const FDI_RX_IIR: usize = 0xf_0014;
const FDI_RX_IMR: usize = 0xf_0018;
const FDI_RX_MISC: usize = 0xf_0010;
const FDI_RX_TUSIZE1: usize = 0xf_0030;
const FDI_RX_CHICKEN: usize = 0xc_200c;
const SOUTH_CHICKEN1: usize = 0xc_2000;

const TX_ENCENDER: u32 = 1 << 31;
const TX_PLL: u32 = 1 << 14;
const TX_ENTRAMADO: u32 = 1 << 18;
const TX_SINCRONIA_COMPUESTA: u32 = 1 << 11;
const TX_AUTOMATICO: u32 = 1 << 10;
const RX_ENCENDER: u32 = 1 << 31;
const RX_PLL: u32 = 1 << 13;
const RX_PCDCLK: u32 = 1 << 4;
const RX_ENTRAMADO: u32 = 1 << 6;
const RX_CORREGIR: u32 = 1 << 27 | 1 << 26;
const RX_AUTOMATICO: u32 = 1 << 10;
const BIT_TRABADO: u32 = 1 << 8;
const SIMBOLO_TRABADO: u32 = 1 << 9;

/// Los niveles de voltaje y preénfasis del FDI en Sandy e Ivy Bridge.
const NIVELES: [u32; 4] = [0x0, 0x3a << 22, 0x39 << 22, 0x38 << 22];
const NIVEL_MASCARA: u32 = 0x3f << 22;

const PCH_DPLL: usize = 0xc_6014;
const PCH_FP0: usize = 0xc_6040;
const PCH_DREF: usize = 0xc_6200;
const PCH_DPLL_SEL: usize = 0xc_7000;
const PCH_TIEMPOS: usize = 0xe_0000;
const PCH_DATOS_M: usize = 0xe_0030;
const TRANS_DP_CTL: usize = 0xe_0300;
const PCH_TRANSCONF: usize = 0xf_0008;
const TRANS_CHICKEN2: usize = 0xf_0064;
const VCO_ENCENDIDO: u32 = 1 << 31;
const TRANS_ENCENDER: u32 = 1 << 31;
const TRANS_ENCENDIDO: u32 = 1 << 30;

const SBI_DIRECCION: usize = 0xc_6000;
const SBI_DATO: usize = 0xc_6004;
const SBI_ESTADO: usize = 0xc_6008;
const PIXCLK: usize = 0xc_6020;

/// El reloj del enlace FDI, en kHz por carril.
pub const FDI_KHZ: u32 = 270_000;

fn tx(t: usize) -> usize {
    FDI_TX_CTL + 0x1000 * t
}

fn rx(reg: usize, t: usize) -> usize {
    reg + 0x1000 * t
}

/// Cuántos carriles FDI hacen falta para ese píxel.
pub fn carriles_fdi(pixel_khz: u32, bpp: u32) -> u32 {
    // Se deja un 5 % de holgura por el ensanchado del reloj.
    let bits = u64::from(pixel_khz) * u64::from(bpp) * 21 / 20;
    let c = bits.div_ceil(u64::from(FDI_KHZ) * 8);
    u32::try_from(c).unwrap_or(u32::MAX).max(1)
}

fn es_cpt(chip: &Chip) -> bool {
    matches!(chip.plataforma, Plataforma::SandyBridge | Plataforma::IvyBridge)
}

/// El color por píxel de la tubería, en el campo del FDI (bits 18:16).
fn color_fdi(chip: &Chip, regs: &Mmio, t: usize) -> u32 {
    (regs.leer(chip.tuberia(t) + tiempos::PIPECONF) & 7 << 5) << 11
}

/// Arranca los dos PLL del enlace.
pub fn encender_plls(chip: &Chip, regs: &Mmio, t: usize, carriles: u32) {
    let rxc = rx(FDI_RX_CTL, t);
    let mut v = regs.leer(rxc) & !(7 << 19 | 7 << 16);
    v |= carriles.saturating_sub(1) << 19 | color_fdi(chip, regs, t);
    regs.escribir(rxc, v | RX_PLL);
    regs.asentar(rxc);
    espera::pausa_us(200);
    regs.cambiar(rxc, 0, RX_PCDCLK);
    regs.asentar(rxc);
    espera::pausa_us(200);
    let v = regs.leer(tx(t));
    if v & TX_PLL == 0 {
        regs.escribir(tx(t), v | TX_PLL);
        regs.asentar(tx(t));
        espera::pausa_us(100);
    }
}

fn apagar_plls(regs: &Mmio, t: usize) {
    regs.cambiar(rx(FDI_RX_CTL, t), RX_PCDCLK, 0);
    regs.cambiar(tx(t), TX_PLL, 0);
    regs.asentar(tx(t));
    espera::pausa_us(100);
    regs.cambiar(rx(FDI_RX_CTL, t), RX_PLL, 0);
    regs.asentar(rx(FDI_RX_CTL, t));
    espera::pausa_us(100);
}

/// En Ivy Bridge las tuberías B y C comparten los carriles FDI.
fn repartir_fdi(chip: &Chip, regs: &Mmio, t: usize, carriles: u32) -> Result<(), Fallo> {
    if chip.plataforma != Plataforma::IvyBridge || t == 0 {
        return Ok(());
    }
    let partido = if t == 2 { true } else { carriles <= 2 };
    let v = regs.leer(SOUTH_CHICKEN1);
    if (v & 1 << 12 != 0) == partido {
        return Ok(());
    }
    if regs.leer(rx(FDI_RX_CTL, 1)) & RX_ENCENDER != 0 || regs.leer(rx(FDI_RX_CTL, 2)) & RX_ENCENDER != 0 {
        return Err(Fallo::no_soportado("cambiar el reparto de carriles FDI con las tuberías B o C encendidas"));
    }
    regs.cambiar(SOUTH_CHICKEN1, 1 << 12, u32::from(partido) << 12);
    Ok(())
}

/// Espera un bit de enganche en el receptor y lo borra.
fn enganchado(regs: &Mmio, t: usize, bit: u32, veces: u32, pausa_us: u64) -> bool {
    let iir = rx(FDI_RX_IIR, t);
    for _ in 0..veces {
        let v = regs.leer(iir);
        if v & bit != 0 {
            regs.escribir(iir, v | bit);
            return true;
        }
        espera::pausa_us(pausa_us);
    }
    false
}

/// Los bits del patrón en transmisor y receptor: 1, 2, reposo, normal.
fn patron(chip: &Chip, t: usize, regs: &Mmio, n: u32) {
    let (mt, vt) = if chip.plataforma == Plataforma::IvyBridge { (3 << 8, n << 8) } else { (3 << 28, n << 28) };
    regs.cambiar(tx(t), mt, vt);
    let (mr, vr) = if es_cpt(chip) { (3 << 8, n << 8) } else { (3 << 28, n << 28) };
    regs.cambiar(rx(FDI_RX_CTL, t), mr, vr);
}

/// Entrena el enlace FDI de Ironlake a Ivy Bridge, con la tubería ya encendida.
pub fn entrenar(chip: &Chip, regs: &Mmio, t: usize, carriles: u32) -> Result<(), Fallo> {
    repartir_fdi(chip, regs, t, carriles)?;
    let tu = regs.leer(chip.transcodificador(t) + 0x30) & 0x3f << 25;
    regs.escribir(rx(FDI_RX_TUSIZE1, t), tu);
    regs.cambiar(rx(FDI_RX_IMR, t), BIT_TRABADO | SIMBOLO_TRABADO, 0);
    regs.asentar(rx(FDI_RX_IMR, t));
    espera::pausa_us(150);
    let ancho = carriles.saturating_sub(1) << 19;
    let rxc = rx(FDI_RX_CTL, t);
    let fallo = |que: &str| {
        Fallo::protocolo(format!(
            "el enlace FDI de la tubería {} no engancha {} (TX {:#010x}, RX {:#010x}, IIR {:#010x})",
            t,
            que,
            regs.leer(tx(t)),
            regs.leer(rxc),
            regs.leer(rx(FDI_RX_IIR, t))
        ))
    };
    match chip.plataforma {
        Plataforma::Ironlake => {
            regs.cambiar(tx(t), 7 << 19 | 3 << 28, ancho | TX_ENCENDER);
            regs.cambiar(rxc, 3 << 28, RX_ENCENDER);
            regs.asentar(rxc);
            espera::pausa_us(150);
            regs.escribir(rx(FDI_RX_CHICKEN, 0) + 4 * t, 1 << 1);
            regs.escribir(rx(FDI_RX_CHICKEN, 0) + 4 * t, 1 << 1 | 1);
            if !enganchado(regs, t, BIT_TRABADO, 5, 50) {
                return Err(fallo("el bit"));
            }
            patron(chip, t, regs, 1);
            regs.asentar(rxc);
            espera::pausa_us(150);
            if !enganchado(regs, t, SIMBOLO_TRABADO, 5, 50) {
                return Err(fallo("el símbolo"));
            }
        }
        Plataforma::SandyBridge => {
            regs.cambiar(tx(t), 7 << 19 | 3 << 28 | NIVEL_MASCARA, ancho | TX_ENCENDER);
            regs.escribir(rx(FDI_RX_MISC, t), 2 << 20 | 0x90);
            regs.cambiar(rxc, 3 << 8, RX_ENCENDER);
            regs.asentar(rxc);
            espera::pausa_us(150);
            let probar = |bit: u32| {
                NIVELES.iter().any(|&n| {
                    regs.cambiar(tx(t), NIVEL_MASCARA, n);
                    regs.asentar(tx(t));
                    espera::pausa_us(500);
                    enganchado(regs, t, bit, 5, 50)
                })
            };
            if !probar(BIT_TRABADO) {
                return Err(fallo("el bit"));
            }
            patron(chip, t, regs, 1);
            regs.cambiar(tx(t), NIVEL_MASCARA, 0);
            regs.asentar(rxc);
            espera::pausa_us(150);
            if !probar(SIMBOLO_TRABADO) {
                return Err(fallo("el símbolo"));
            }
        }
        Plataforma::IvyBridge => {
            // Cada nivel se prueba dos veces, apagando entre una y otra.
            let trabado = NIVELES.iter().flat_map(|&n| [n, n]).any(|n| {
                regs.cambiar(tx(t), TX_AUTOMATICO | 3 << 8 | TX_ENCENDER, 0);
                regs.cambiar(rxc, RX_AUTOMATICO | 3 << 8 | RX_ENCENDER, 0);
                regs.cambiar(tx(t), 7 << 19 | NIVEL_MASCARA, ancho | n | TX_SINCRONIA_COMPUESTA | TX_ENCENDER);
                regs.escribir(rx(FDI_RX_MISC, t), 2 << 20 | 0x90);
                regs.cambiar(rxc, 0, TX_SINCRONIA_COMPUESTA | RX_ENCENDER);
                regs.asentar(rxc);
                espera::pausa_us(1);
                if !enganchado(regs, t, BIT_TRABADO, 4, 1) {
                    return false;
                }
                patron(chip, t, regs, 1);
                regs.asentar(rxc);
                espera::pausa_us(2);
                enganchado(regs, t, SIMBOLO_TRABADO, 4, 2)
            });
            if !trabado {
                return Err(fallo("ni el bit ni el símbolo"));
            }
        }
        otra => return Err(Fallo::no_soportado(&format!("el FDI de {:?}", otra))),
    }
    Ok(())
}

/// Pasa el enlace de los patrones a la imagen.
pub fn normal(chip: &Chip, regs: &Mmio, t: usize) {
    patron(chip, t, regs, 3);
    regs.cambiar(tx(t), 0, TX_ENTRAMADO);
    let rxc = rx(FDI_RX_CTL, t);
    regs.cambiar(rxc, 0, RX_ENTRAMADO);
    regs.asentar(rxc);
    espera::pausa_ms(1);
    if chip.plataforma == Plataforma::IvyBridge {
        regs.cambiar(rxc, 0, RX_CORREGIR);
    }
}

/// Apaga el enlace (no sus PLL).
pub fn apagar_fdi(chip: &Chip, regs: &Mmio, t: usize) {
    regs.cambiar(tx(t), TX_ENCENDER, 0);
    regs.asentar(tx(t));
    let rxc = rx(FDI_RX_CTL, t);
    let color = color_fdi(chip, regs, t);
    regs.cambiar(rxc, 7 << 16 | RX_ENCENDER, color);
    regs.asentar(rxc);
    espera::pausa_us(100);
    if chip.plataforma == Plataforma::Ironlake {
        regs.escribir(FDI_RX_CHICKEN + 4 * t, 1 << 1);
    }
    patron(chip, t, regs, 0);
    regs.asentar(rxc);
    espera::pausa_us(100);
}

/// Enciende el reloj de referencia sin ensanchado del PCH si el firmware no lo
/// dejó puesto.
fn referencia(regs: &Mmio) {
    if regs.leer(PCH_DREF) & 3 << 9 == 0 {
        regs.cambiar(PCH_DREF, 3 << 9, 2 << 9);
        regs.asentar(PCH_DREF);
        espera::pausa_us(200);
    }
}

/// El PLL del PCH que va a usar la tubería, ya programado con `d`.
pub fn encender_pll(chip: &Chip, regs: &Mmio, t: usize, d: &Dpll) -> Result<(), Fallo> {
    referencia(regs);
    let pll = if es_cpt(chip) && t == 2 {
        // La tercera tubería toma el PLL que quede libre, o uno que ya lleve
        // exactamente su reloj.
        let sel = regs.leer(PCH_DPLL_SEL);
        let usado = |p: u32| (0..2).any(|otra| sel & 1 << (otra * 4 + 3) != 0 && (sel >> (otra * 4)) & 1 == p);
        let igual = |p: usize| regs.leer(PCH_DPLL + 4 * p) == d.control && regs.leer(PCH_FP0 + 8 * p) == d.fp;
        match (0..2u32).find(|&p| !usado(p) || igual(p as usize)) {
            Some(p) => p as usize,
            None => return Err(Fallo::no_soportado("una tercera pantalla con un reloj distinto: el PCH solo tiene dos PLL")),
        }
    } else {
        t.min(1)
    };
    if es_cpt(chip) {
        let poner = 1 << (t * 4 + 3) | (pll as u32) << (t * 4);
        regs.cambiar(PCH_DPLL_SEL, 0xf << (t * 4), poner);
    }
    let reg = PCH_DPLL + 4 * pll;
    regs.escribir(PCH_FP0 + 8 * pll, d.fp);
    regs.escribir(PCH_FP0 + 8 * pll + 4, d.fp);
    regs.escribir(reg, d.control | VCO_ENCENDIDO);
    regs.asentar(reg);
    espera::pausa_us(150);
    regs.escribir(reg, d.control | VCO_ENCENDIDO);
    regs.asentar(reg);
    espera::pausa_us(200);
    Ok(())
}

/// M y N del enlace entre el transcodificador del PCH y un puerto DisplayPort.
pub fn fijar_mn(regs: &Mmio, t: usize, datos: (u32, u32), enlace: (u32, u32)) {
    let base = PCH_DATOS_M + 0x1000 * t;
    regs.escribir(base, 63 << 25 | datos.0);
    regs.escribir(base + 4, datos.1);
    regs.escribir(base + 0x10, enlace.0);
    regs.escribir(base + 0x14, enlace.1);
}

/// El puerto DisplayPort (0 = B) que recibe de un transcodificador de CPT.
pub fn puerto_dp(regs: &Mmio, t: usize, puerto: u32, bpp: u32, modo: &Modo) {
    let color = if bpp == 18 { 2 << 9 } else { 0 };
    let mut v = regs.leer(TRANS_DP_CTL + 0x1000 * t) & !(3 << 29 | 7 << 9 | 1 << 4 | 1 << 3);
    v |= 1 << 31 | puerto.min(2) << 29 | color;
    v |= if modo.h_positivo { 1 << 3 } else { 0 } | if modo.v_positivo { 1 << 4 } else { 0 };
    regs.escribir(TRANS_DP_CTL + 0x1000 * t, v);
}

fn tiempos_pch(chip: &Chip, regs: &Mmio, pch: usize, cpu: usize) {
    let origen = chip.transcodificador(cpu);
    let destino = PCH_TIEMPOS + 0x1000 * pch;
    for r in [0x00, 0x04, 0x08, 0x0c, 0x10, 0x14, 0x28] {
        regs.escribir(destino + r, regs.leer(origen + r));
    }
}

/// Enciende el transcodificador del PCH de la tubería.
pub fn encender_transcodificador(chip: &Chip, regs: &Mmio, t: usize, hdmi: bool, sdvo: bool) -> Result<(), Fallo> {
    tiempos_pch(chip, regs, t, t);
    normal(chip, regs, t);
    if es_cpt(chip) {
        regs.cambiar(TRANS_CHICKEN2 + 0x1000 * t, 3 << 29, 1 << 31);
    }
    let reg = PCH_TRANSCONF + 0x1000 * t;
    let mut v = regs.leer(reg) & !(7 << 21);
    // Entrelazado como la tubería; Ibex Peak con un SDVO usa la sincronía de
    // antes.
    if regs.leer(chip.tuberia(t) + tiempos::PIPECONF) & 7 << 21 == 3 << 21 {
        v |= if sdvo && !es_cpt(chip) { 2 << 21 } else { 3 << 21 };
    }
    if !es_cpt(chip) {
        let color = if hdmi { 0 } else { regs.leer(chip.tuberia(t) + tiempos::PIPECONF) & 7 << 5 };
        v = v & !(7 << 5) | color;
    }
    regs.escribir(reg, v | TRANS_ENCENDER);
    regs.esperar("el transcodificador del PCH", reg, TRANS_ENCENDIDO, TRANS_ENCENDIDO, 100_000)
}

/// Apaga el transcodificador, el enlace y el PLL de la tubería en el PCH, en su
/// orden. El puerto ya debe estar apagado.
pub fn apagar(chip: &Chip, regs: &Mmio, t: usize) -> Result<(), Fallo> {
    apagar_fdi(chip, regs, t);
    let reg = PCH_TRANSCONF + 0x1000 * t;
    regs.cambiar(reg, TRANS_ENCENDER, 0);
    let r = regs.esperar("que se apague el transcodificador del PCH", reg, TRANS_ENCENDIDO, 0, 50_000);
    if es_cpt(chip) {
        regs.cambiar(TRANS_CHICKEN2 + 0x1000 * t, 1 << 31, 0);
        regs.cambiar(TRANS_DP_CTL + 0x1000 * t, 1 << 31 | 3 << 29, 3 << 29);
    }
    // El PLL se apaga si ninguna otra tubería lo usa.
    let sel = regs.leer(PCH_DPLL_SEL);
    let pll = if es_cpt(chip) { (sel >> (t * 4)) & 1 } else { t.min(1) as u32 };
    let compartido = es_cpt(chip)
        && (0..chip.tuberias()).any(|o| o != t && sel & 1 << (o * 4 + 3) != 0 && (sel >> (o * 4)) & 1 == pll);
    if es_cpt(chip) {
        regs.cambiar(PCH_DPLL_SEL, 0xf << (t * 4), 0);
    }
    apagar_plls(regs, t);
    if !compartido {
        regs.cambiar(PCH_DPLL + 4 * pll as usize, VCO_ENCENDIDO, 0);
        regs.asentar(PCH_DPLL + 4 * pll as usize);
        espera::pausa_us(200);
    }
    r
}

// --- La salida VGA de Haswell y Broadwell ---

/// Una lectura o escritura del bus lateral del PCH (el generador iCLK).
fn sbi(regs: &Mmio, reg: u32, escribir: Option<u32>) -> Result<u32, Fallo> {
    regs.esperar("que el bus lateral quede libre", SBI_ESTADO, 1, 0, 100_000)?;
    regs.escribir(SBI_DIRECCION, reg << 16);
    regs.escribir(SBI_DATO, escribir.unwrap_or(0));
    // Leer (6) o escribir (7) un registro de configuración del iCLK.
    let orden = if escribir.is_some() { 7u32 << 8 } else { 6 << 8 };
    regs.escribir(SBI_ESTADO, orden | 1);
    regs.esperar("que el bus lateral conteste", SBI_ESTADO, 1, 0, 100_000)?;
    if regs.leer(SBI_ESTADO) & 1 << 1 != 0 {
        return Err(Fallo::protocolo(format!("el bus lateral rechazó el registro {:#x}", reg)));
    }
    Ok(regs.leer(SBI_DATO))
}

fn sbi_cambiar(regs: &Mmio, reg: u32, quitar: u32, poner: u32) -> Result<(), Fallo> {
    let v = sbi(regs, reg, None)?;
    sbi(regs, reg, Some(v & !quitar | poner)).map(|_| ())
}

fn apagar_iclk(regs: &Mmio) -> Result<(), Fallo> {
    regs.escribir(PIXCLK, 0);
    sbi_cambiar(regs, 0x060c, 0, 1)
}

/// El reloj de píxel de la VGA, que sale del iCLK: 172,8 GHz divididos.
fn programar_iclk(regs: &Mmio, pixel_khz: u32) -> Result<(), Fallo> {
    apagar_iclk(regs)?;
    const RAIZ: u32 = 172_800_000;
    let mut elegido = None;
    for aux in 0..2u32 {
        let pedido = pixel_khz.max(1) << aux;
        let divisor = (RAIZ + pedido / 2) / pedido;
        let entero = (divisor / 64).saturating_sub(2);
        elegido = Some((aux, entero, divisor % 64));
        if entero <= 0x7f {
            break;
        }
    }
    let Some((aux, entero, fraccion)) = elegido.filter(|&(_, e, _)| e <= 0x7f) else {
        return Err(Fallo::no_soportado(&format!("un píxel de VGA de {} kHz", pixel_khz)));
    };
    sbi_cambiar(regs, 0x0600, 0x7f << 1 | 0x7f << 8, entero << 1 | fraccion << 8 | 1)?;
    sbi_cambiar(regs, 0x0610, 1 << 4, aux << 4)?;
    sbi_cambiar(regs, 0x060c, 1, 0)?;
    espera::pausa_us(24);
    regs.escribir(PIXCLK, 1);
    Ok(())
}

const DDI_E_BUF: usize = 0x6_4400;
const DDI_E_TP: usize = 0x6_4440;
const DDI_E_TP_ESTADO: usize = 0x6_4444;
const DDI_E_TABLA: usize = 0x6_4e00 + 4 * 0x60;
const PORT_CLK_SEL_E: usize = 0x4_6110;
const SPLL_CTL: usize = 0x4_6020;

/// Entrena el FDI de Haswell y Broadwell, que sale por el DDI E.
pub fn entrenar_ddi(chip: &Chip, regs: &Mmio, carriles: u32) -> Result<(), Fallo> {
    let tabla = if chip.plataforma == Plataforma::Broadwell { &BDW_FDI } else { &HSW_FDI };
    for (i, &(a, b)) in tabla.iter().enumerate() {
        regs.escribir(DDI_E_TABLA + 8 * i, a);
        regs.escribir(DDI_E_TABLA + 8 * i + 4, b);
    }
    let rxc = FDI_RX_CTL;
    regs.escribir(FDI_RX_MISC, 2 << 26 | 2 << 24 | 2 << 20 | 0x90);
    let mut ctl = regs.leer(rxc) & (1 << 14 | 1 << 15);
    ctl |= RX_ENTRAMADO | RX_PLL | carriles.saturating_sub(1) << 19;
    regs.escribir(rxc, ctl);
    regs.asentar(rxc);
    espera::pausa_us(220);
    ctl |= RX_PCDCLK;
    regs.escribir(rxc, ctl);
    // El SPLL a 1 350 MHz con referencia ensanchada, y el DDI E sobre él.
    regs.escribir(SPLL_CTL, 1 << 31 | 1 << 26 | 1 << 28);
    regs.asentar(SPLL_CTL);
    espera::pausa_us(20);
    regs.escribir(PORT_CLK_SEL_E, 3 << 29);
    let tp = 1 << 15 | 1 << 18 | 1 << 31;
    for i in 0..tabla.len() * 2 {
        regs.escribir(DDI_E_TP, tp);
        regs.escribir(DDI_E_BUF, 1 << 31 | carriles.saturating_sub(1) << 1 | ((i / 2) as u32) << 24);
        regs.asentar(DDI_E_BUF);
        espera::pausa_us(600);
        regs.escribir(FDI_RX_TUSIZE1, 63 << 25);
        ctl |= RX_ENCENDER | RX_AUTOMATICO;
        regs.escribir(rxc, ctl);
        regs.asentar(rxc);
        espera::pausa_us(30);
        regs.cambiar(FDI_RX_MISC, 0xf << 24, 0);
        regs.asentar(FDI_RX_MISC);
        espera::pausa_us(5);
        if regs.leer(DDI_E_TP_ESTADO) & 1 << 12 != 0 {
            regs.escribir(DDI_E_TP, tp | 3 << 8);
            return Ok(());
        }
        ctl &= !RX_ENCENDER;
        regs.escribir(rxc, ctl);
        regs.asentar(rxc);
        regs.cambiar(DDI_E_BUF, 1 << 31, 0);
        regs.cambiar(DDI_E_TP, 1 << 31, 0);
        regs.asentar(DDI_E_TP);
        espera::hasta(1000, || regs.leer(DDI_E_BUF) & 1 << 7 != 0);
        regs.cambiar(FDI_RX_MISC, 0xf << 24, 2 << 26 | 2 << 24);
        regs.asentar(FDI_RX_MISC);
    }
    Err(Fallo::protocolo(format!(
        "el enlace FDI a la salida VGA no entrenó (DP_TP_STATUS {:#010x}, FDI_RX {:#010x})",
        regs.leer(DDI_E_TP_ESTADO),
        regs.leer(rxc)
    )))
}

/// El reloj y el transcodificador del PCH para la VGA, con la tubería `t` del
/// procesador ya encendida.
pub fn encender_vga(chip: &Chip, regs: &Mmio, t: usize, pixel_khz: u32) -> Result<(), Fallo> {
    programar_iclk(regs, pixel_khz)?;
    tiempos_pch(chip, regs, 0, t);
    regs.cambiar(TRANS_CHICKEN2, 3 << 29, 1 << 31);
    regs.escribir(PCH_TRANSCONF, TRANS_ENCENDER);
    regs.esperar("el transcodificador del PCH", PCH_TRANSCONF, TRANS_ENCENDIDO, TRANS_ENCENDIDO, 100_000)
}

/// Apaga el camino de la VGA por el PCH de Haswell y Broadwell.
pub fn apagar_vga(chip: &Chip, regs: &Mmio) -> Result<(), Fallo> {
    if chip.arquitectura() != Arquitectura::Ddi {
        return Ok(());
    }
    regs.cambiar(PCH_TRANSCONF, TRANS_ENCENDER, 0);
    let r = regs.esperar("que se apague el transcodificador del PCH", PCH_TRANSCONF, TRANS_ENCENDIDO, 0, 50_000);
    regs.cambiar(TRANS_CHICKEN2, 1 << 31, 0);
    let iclk = apagar_iclk(regs);
    regs.cambiar(FDI_RX_CTL, RX_ENCENDER, 0);
    regs.cambiar(DDI_E_BUF, 1 << 31, 0);
    espera::hasta(1000, || regs.leer(DDI_E_BUF) & 1 << 7 != 0);
    regs.cambiar(DDI_E_TP, 1 << 31, 0);
    regs.escribir(PORT_CLK_SEL_E, 7 << 29);
    regs.cambiar(SPLL_CTL, 1 << 31, 0);
    regs.cambiar(FDI_RX_MISC, 0xf << 24, 2 << 26 | 2 << 24);
    regs.cambiar(FDI_RX_CTL, RX_PCDCLK, 0);
    regs.cambiar(FDI_RX_CTL, RX_PLL, 0);
    r.and(iclk)
}
