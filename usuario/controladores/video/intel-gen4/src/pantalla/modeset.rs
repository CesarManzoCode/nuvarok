//! Encender y apagar una salida: el orden de tiempos, relojes, tubería y puerto
//! en cada una de las tres arquitecturas de pantalla.

use core::cell::Cell;

use controlador::familias::video::tipos::Modo;
use controlador::{Fallo, espera};
use pantalla::canal_aux::Aux;
use pantalla::enlace::{self, Capacidades, Enlace, Transmisor};

use crate::chip::{Arquitectura, Chip, Plataforma};
use crate::mmio::Mmio;
use crate::pantalla::dsi::PanelDsi;
use crate::pantalla::conectores::{ADPA, Clase, DP_A, LVDS, PCH_ADPA, PCH_LVDS, Salida};
use crate::pantalla::dp::{DdiDp, PuertoDp, preparar_ddi};
use crate::pantalla::dpio::{self, Divisores, Phy};
use crate::pantalla::panel::PanelFijo;
use crate::pantalla::pll::Dpll;
use crate::pantalla::sdvo::{self, Sdvo};
use crate::pantalla::{pch, planos, superpuesto, tiempos};

/// El transcodificador del eDP de Haswell y Broadwell.
pub const TRANSCODIFICADOR_EDP: usize = 3;
const BLOQUE_EDP: usize = 0x6_f000;
const CONF_EDP: usize = 0x7_f008;

const DPLL: [usize; 3] = [0x6014, 0x6018, 0x6030];
const DPLL_MD: usize = 0x601c;
const FP0: usize = 0x6040;
const VCO_ENCENDIDO: u32 = 1 << 31;
const SIN_VGA: u32 = 1 << 28;

const TRANS_DDI: usize = 0x400;
const TRANS_CLK_SEL: usize = 0x4_6140;
const PORT_CLK_SEL: usize = 0x4_6100;
const WRPLL: [usize; 2] = [0x4_6040, 0x4_6060];
const PIPE_MISC: usize = 0x7_0030;
const WM_LINETIME: usize = 0x4_5270;

const PUERTO_ENCENDIDO: u32 = 1 << 31;
const HDMI_CODIFICACION: u32 = 2 << 10;
const HDMI_CON_SONIDO: u32 = 1 << 9;
const SINCRONIA_V: u32 = 1 << 4;
const SINCRONIA_H: u32 = 1 << 3;
const ADPA_SONDEO: u32 = 0x00f4_0000;
const ADPA_APAGADA: u32 = 1 << 11 | 1 << 10;

/// Lo que hay que saber para encender una salida.
pub struct Encendido<'a> {
    pub salida: &'a Salida,
    pub tuberia: usize,
    /// Los tiempos que van por el cable.
    pub modo: Modo,
    /// 18 o 24.
    pub bpp: u32,
    /// El tamaño de la imagen de la tubería; si no es el del modo, el
    /// escalador la lleva a él.
    pub fuente: (u32, u32),
    pub lvds_doble: bool,
    /// El enlace DisplayPort a entrenar.
    pub enlace: Option<Enlace>,
    /// El PLL de gen 4 a 7.
    pub dpll: Option<Dpll>,
    /// El PLL del PHY en Valleyview y Cherryview.
    pub divisores: Option<Divisores>,
    /// El valor de WRPLL_CTL de un HDMI por DDI.
    pub wrpll: Option<u32>,
}

/// Con qué se maneja la salida.
pub struct Mando<'a> {
    pub chip: &'a Chip,
    pub regs: &'a Mmio,
    pub panel: Option<&'a PanelFijo>,
    pub dsi: Option<&'a PanelDsi>,
    /// La copia del registro de control del PHY de Cherryview.
    pub control_phy: &'a Cell<Option<u32>>,
}

pub fn transcodificador(chip: &Chip, s: &Salida, tuberia: usize) -> usize {
    if chip.arquitectura() == Arquitectura::Ddi && s.letra == 0 && s.dp { TRANSCODIFICADOR_EDP } else { tuberia }
}

/// El bloque de tiempos y M/N de un transcodificador.
pub fn bloque(chip: &Chip, trans: usize) -> usize {
    if trans == TRANSCODIFICADOR_EDP { BLOQUE_EDP } else { chip.transcodificador(trans) }
}

/// El registro PIPECONF (TRANSCONF) de un transcodificador.
pub fn conf(chip: &Chip, trans: usize) -> usize {
    if trans == TRANSCODIFICADOR_EDP { CONF_EDP } else { chip.tuberia(trans) + tiempos::PIPECONF }
}

/// M y N de un reparto, dentro de los 24 bits de sus registros.
fn mn(datos: u64, total: u64, fijo: u64) -> (u32, u32) {
    let mut m = datos.saturating_mul(fijo) / total.max(1);
    let mut n = fijo;
    while m > 0xff_ffff || n > 0xff_ffff {
        m >>= 1;
        n >>= 1;
    }
    (m as u32, n as u32)
}

/// Los dos pares: datos (píxeles sobre capacidad) y enlace (reloj sobre reloj).
pub fn repartos(pixel_khz: u32, bpp: u32, simbolo_khz: u32, carriles: u32) -> ((u32, u32), (u32, u32)) {
    let p = u64::from(pixel_khz);
    let s = u64::from(simbolo_khz);
    (mn(p * u64::from(bpp), s * u64::from(carriles) * 8, 0x80_0000), mn(p, s, 0x8_0000))
}

/// Lo que el monitor tiene que saber del flujo DisplayPort: reloj sincrónico
/// y bits por color (`TRANS_MSA_MISC`, `base` es la del transcodificador).
pub fn msa(regs: &Mmio, base: usize, bpp: u32) {
    let color = if bpp == 18 { 0 } else { 1 << 5 };
    regs.escribir(base + 0x410, color | 1);
}

fn escribir_mn(chip: &Chip, regs: &Mmio, trans: usize, datos: (u32, u32), enl: (u32, u32)) {
    // G4x los tiene junto a la tubería; desde Ironlake van con los tiempos.
    let (dm, dn, lm, ln) = if chip.arquitectura() == Arquitectura::Gmch {
        let b = chip.tuberia(trans) + 0x50;
        (b, b + 4, b + 0x10, b + 0x14)
    } else {
        let b = bloque(chip, trans);
        (b + 0x30, b + 0x34, b + 0x40, b + 0x44)
    };
    regs.escribir(dm, 63 << 25 | datos.0);
    regs.escribir(dn, datos.1);
    regs.escribir(lm, enl.0);
    regs.escribir(ln, enl.1);
}

/// El puerto de la salida está en el PCH, al que la imagen llega por FDI.
fn por_pch(chip: &Chip, s: &Salida) -> bool {
    chip.arquitectura() == Arquitectura::Pch && !(s.dp && s.registro_dp == DP_A)
}

/// El campo de color y tramado de PIPECONF antes de Haswell.
fn color_conf(chip: &Chip, bpp: u32) -> u32 {
    if chip.plataforma == Plataforma::I965 || bpp != 18 { 0 } else { 2 << 5 | 1 << 4 }
}

/// Los bits de entrelazado de PIPECONF: con campos buscados del mismo modo en
/// que se muestran (IF-ID) desde Ironlake; antes, con la sincronía corrida (o
/// marcando el campo, para un SDVO).
fn entrelazado_conf(chip: &Chip, s: &Salida, m: &Modo) -> u32 {
    if !m.entrelazado {
        0
    } else if chip.arquitectura() != Arquitectura::Gmch {
        3 << 21
    } else if s.clase == Clase::Sdvo {
        6 << 21
    } else {
        5 << 21
    }
}

fn bits_tuberia(chip: &Chip, t: usize, pch: bool) -> u32 {
    let t = t as u32;
    if pch && chip.plataforma != Plataforma::Ironlake {
        t << 29
    } else {
        t << 30
    }
}

/// El valor de un puerto HDMI o DVI de gen 4 a 7, sin encender.
fn valor_hdmi(chip: &Chip, s: &Salida, t: usize, m: &Modo) -> u32 {
    let mut v = HDMI_CODIFICACION;
    if s.hdmi {
        v |= HDMI_CON_SONIDO;
    }
    v |= if m.v_positivo { SINCRONIA_V } else { 0 } | if m.h_positivo { SINCRONIA_H } else { 0 };
    v | if chip.plataforma == Plataforma::Cherryview {
        (t as u32) << 24
    } else {
        bits_tuberia(chip, t, chip.arquitectura() == Arquitectura::Pch)
    }
}

fn encender_hdmi(chip: &Chip, regs: &Mmio, s: &Salida, t: usize, m: &Modo) {
    let v = valor_hdmi(chip, s, t, m) | regs.leer(s.registro) & 1 << 2;
    regs.escribir(s.registro, v);
    regs.asentar(s.registro);
    // En el PCH de Ironlake el encendido hay que escribirlo dos veces.
    for _ in 0..2 {
        regs.escribir(s.registro, v | PUERTO_ENCENDIDO);
        regs.asentar(s.registro);
    }
}

fn apagar_hdmi(chip: &Chip, regs: &Mmio, s: &Salida) {
    let mut v = regs.leer(s.registro) & !PUERTO_ENCENDIDO;
    regs.escribir(s.registro, v);
    regs.asentar(s.registro);
    // En Ironlake un puerto que quedó en la tubería B estorba a los demás: se
    // pasa un momento por la A.
    if chip.plataforma == Plataforma::Ironlake && v & 1 << 30 != 0 {
        v &= !(1 << 30);
        for bits in [PUERTO_ENCENDIDO, PUERTO_ENCENDIDO, 0] {
            regs.escribir(s.registro, v | bits);
            regs.asentar(s.registro);
        }
        espera::pausa_ms(20);
    }
}

fn registro_adpa(chip: &Chip) -> usize {
    if chip.arquitectura() == Arquitectura::Gmch || chip.atom() { ADPA } else { PCH_ADPA }
}

fn encender_vga(chip: &Chip, regs: &Mmio, t: usize, m: &Modo) {
    let mut v = PUERTO_ENCENDIDO;
    v |= if m.v_positivo { SINCRONIA_V } else { 0 } | if m.h_positivo { SINCRONIA_H } else { 0 };
    if chip.arquitectura() != Arquitectura::Gmch && !chip.atom() {
        v |= ADPA_SONDEO;
    }
    if chip.arquitectura() != Arquitectura::Ddi {
        v |= bits_tuberia(chip, t, chip.arquitectura() == Arquitectura::Pch);
    }
    regs.escribir(registro_adpa(chip), v);
}

fn registro_lvds(chip: &Chip) -> usize {
    if chip.arquitectura() == Arquitectura::Pch { PCH_LVDS } else { LVDS }
}

/// Configura y enciende el puerto LVDS. Va antes de arrancar el PLL.
fn encender_lvds(chip: &Chip, regs: &Mmio, e: &Encendido) {
    let reg = registro_lvds(chip);
    let m = &e.modo;
    let mut v = PUERTO_ENCENDIDO | 3 << 8 | bits_tuberia(chip, e.tuberia, chip.arquitectura() == Arquitectura::Pch);
    v |= regs.leer(reg) & 1 << 1;
    if !m.v_positivo {
        v |= 1 << 21;
    }
    if !m.h_positivo {
        v |= 1 << 20;
    }
    if e.lvds_doble {
        v |= 3 << 2 | 3 << 4;
    }
    if e.bpp != 18 {
        v |= 3 << 6;
    } else if chip.arquitectura() == Arquitectura::Gmch {
        v |= 1 << 25;
    }
    regs.escribir(reg, v);
    regs.asentar(reg);
}

fn encender_dpll(regs: &Mmio, t: usize, d: &Dpll) {
    let reg = DPLL[t.min(1)];
    regs.escribir(FP0 + 8 * t.min(1), d.fp);
    regs.escribir(FP0 + 8 * t.min(1) + 4, d.fp);
    regs.escribir(reg, (d.control | VCO_ENCENDIDO) & !SIN_VGA);
    regs.escribir(reg, d.control | VCO_ENCENDIDO);
    regs.asentar(reg);
    espera::pausa_us(150);
    regs.escribir(DPLL_MD + 4 * t.min(1), 0);
    for _ in 0..3 {
        regs.escribir(reg, d.control | VCO_ENCENDIDO);
        regs.asentar(reg);
        espera::pausa_us(150);
    }
}

fn esperar_tuberia(regs: &Mmio, reg: usize, encendida: bool) -> Result<(), Fallo> {
    let esperado = if encendida { tiempos::PIPECONF_ENCENDIDA } else { 0 };
    let que = if encendida { "que arranque la tubería" } else { "que se detenga la tubería" };
    regs.esperar(que, reg, tiempos::PIPECONF_ENCENDIDA, esperado, 100_000)
}

/// Las marcas de agua: con cuánta antelación pide datos la tubería. Se calculan
/// con holgura y sin los estados de reposo profundo de la memoria.
pub fn marcas(chip: &Chip, regs: &Mmio, t: usize, m: &Modo, cursor: u32) {
    // Los bytes que consume la tubería en `us` microsegundos, en trozos de 64.
    let consumo = |us: u64| (u64::from(m.reloj_khz) * 4 * us / 1000).div_ceil(64) + 2;
    let linea = (4 * u64::from(cursor)).div_ceil(64) + 2;
    match chip.arquitectura() {
        Arquitectura::Pch | Arquitectura::Ddi => {
            let (tope, tope_cursor): (u64, u64) = match chip.plataforma {
                Plataforma::Ironlake | Plataforma::SandyBridge => (127, 31),
                Plataforma::Broadwell => (255, 63),
                _ => (127, 63),
            };
            for r in [0x4_5108, 0x4_510c, 0x4_5110] {
                regs.cambiar(r, 1 << 31, 0);
            }
            let primario = consumo(4).min(tope) as u32;
            let puntero = (linea * 2).min(tope_cursor) as u32;
            let reg = [0x4_5100, 0x4_5104, 0x4_5200];
            regs.escribir(reg[t.min(2)], primario << 16 | (tope_cursor.min(31) as u32) << 8 | puntero);
        }
        Arquitectura::Gmch if !chip.atom() => {
            // Sin autorrefresco de la memoria.
            regs.escribir(0x20e0, 0);
            if chip.plataforma == Plataforma::G4x {
                let v = consumo(5).min(63) as u32;
                let campo = 8 * t.min(1) as u32;
                regs.cambiar(0x7_0034, 0x7f << campo, v << campo);
            } else {
                regs.escribir(0x7_0034, 1 << 23 | 8 << 16 | 8 << 8 | 8);
                regs.escribir(0x7_0038, 8 << 8);
            }
        }
        Arquitectura::Gmch => {
            // En Valleyview y Cherryview se deja el reparto del firmware.
            regs.escribir(0x6500, 0);
        }
    }
}

impl Encendido<'_> {
    fn escalado(&self) -> bool {
        self.fuente != (self.modo.ancho, self.modo.alto)
    }
}

impl<'a> Mando<'a> {
    fn panel_encender(&self, s: &Salida) -> Result<(), Fallo> {
        match self.panel {
            Some(p) if s.interna() => p.encender(self.regs),
            _ => Ok(()),
        }
    }

    fn luz(&self, s: &Salida, encender: bool) {
        if let Some(p) = self.panel.filter(|_| s.interna()) {
            if encender {
                p.encender_luz(self.chip, self.regs);
            } else {
                p.apagar_luz(self.chip, self.regs);
            }
        }
    }

    /// Enciende la salida. La tubería queda sin planos.
    pub fn encender(
        &self,
        e: &Encendido,
        aux: Option<(&mut dyn Aux, &Capacidades)>,
        codificador: Option<&mut Sdvo<'_>>,
    ) -> Result<(), Fallo> {
        if e.salida.clase == Clase::Dsi {
            return self.encender_dsi(e);
        }
        match self.chip.arquitectura() {
            Arquitectura::Gmch if e.salida.clase == Clase::Sdvo => self.encender_sdvo(e, codificador),
            Arquitectura::Gmch if self.chip.atom() => self.encender_atom(e, aux),
            Arquitectura::Gmch => self.encender_gmch(e, aux),
            Arquitectura::Pch => self.encender_pch(e, aux, codificador),
            Arquitectura::Ddi => self.encender_ddi(e, aux),
        }
    }

    /// Entrena el enlace con el transmisor `t`.
    fn entrenar(&self, e: &Encendido, t: &mut dyn Transmisor, aux: Option<(&mut dyn Aux, &Capacidades)>) -> Result<(), Fallo> {
        let (Some((aux, caps)), Some(enl)) = (aux, e.enlace.as_ref()) else {
            return Err(Fallo::protocolo("un puerto DisplayPort sin canal AUX o sin enlace elegido"));
        };
        enlace::despertar(aux)?;
        enlace::entrenar_uno(aux, t, caps, enl)
    }

    /// La tubería va al codificador SDVO, que saca la señal.
    fn encender_sdvo(&self, e: &Encendido, codificador: Option<&mut Sdvo<'_>>) -> Result<(), Fallo> {
        let (chip, regs, s, t) = (self.chip, self.regs, e.salida, e.tuberia);
        if chip.atom() {
            return Err(Fallo::protocolo("un SDVO en una gráfica que no tiene"));
        }
        let (Some(d), Some(salida), Some(dpll)) = (codificador, sdvo::elegir(s.sdvo_salidas), e.dpll.as_ref()) else {
            return Err(Fallo::protocolo("un SDVO sin codificador, sin salida o sin reloj"));
        };
        let base = chip.transcodificador(t);
        tiempos::escribir(regs, base, &e.modo);
        tiempos::corrimiento(regs, base, &e.modo, s.clase == Clase::Sdvo);
        tiempos::fijar_fuente(regs, chip, t, e.fuente.0, e.fuente.1);
        planos::ajustar(chip, regs, t, e.fuente, (e.modo.ancho, e.modo.alto));
        planos::apagar(chip, regs, t);
        let reg = conf(chip, t);
        let color = color_conf(chip, e.bpp) | entrelazado_conf(chip, s, &e.modo);
        regs.escribir(reg, color);
        encender_dpll(regs, t, dpll);
        // Los píxeles repetidos que el codificador descarta.
        regs.escribir(DPLL_MD + 4 * t.min(1), (sdvo::multiplicador(e.modo.reloj_khz) - 1) << 8);
        d.preparar(salida, &e.modo)?;
        // Las polaridades van en los tiempos del codificador: en el puerto, positivas.
        // Con el borde: en gen 4 el codificador lo pide.
        let v = SINCRONIA_V | SINCRONIA_H | bits_tuberia(chip, t, false) | 1 << 7;
        regs.escribir(s.registro, v);
        regs.asentar(s.registro);
        marcas(chip, regs, t, &e.modo, planos::lado_cursor(chip));
        regs.escribir(reg, color | tiempos::PIPECONF_ENCENDER);
        esperar_tuberia(regs, reg, true)?;
        regs.escribir(s.registro, v | PUERTO_ENCENDIDO);
        regs.asentar(s.registro);
        // Dos cuadros para que el codificador enganche.
        espera::pausa_ms(40);
        d.activar(salida)
    }

    /// Un panel DSI: el enlace entero se enciende antes que la tubería, que
    /// no usa su PLL, y la luz al final.
    fn encender_dsi(&self, e: &Encendido) -> Result<(), Fallo> {
        let (chip, regs, s, t) = (self.chip, self.regs, e.salida, e.tuberia);
        let Some(d) = self.dsi else {
            return Err(Fallo::protocolo("un puerto DSI sin panel descrito"));
        };
        let base = chip.transcodificador(t);
        tiempos::escribir(regs, base, &e.modo);
        tiempos::corrimiento(regs, base, &e.modo, false);
        tiempos::fijar_fuente(regs, chip, t, e.fuente.0, e.fuente.1);
        planos::ajustar(chip, regs, t, e.fuente, (e.modo.ancho, e.modo.alto));
        planos::apagar(chip, regs, t);
        let reg = conf(chip, t);
        let color = color_conf(chip, e.bpp);
        regs.escribir(reg, color);
        // La tubería necesita sus referencias, con el PLL parado.
        self.phy().apagar_pll(t)?;
        d.encender(chip, regs, t, &e.modo)?;
        marcas(chip, regs, t, &e.modo, planos::lado_cursor(chip));
        regs.escribir(reg, color | tiempos::PIPECONF_ENCENDER);
        esperar_tuberia(regs, reg, true)?;
        d.encender_luz(chip, regs)
    }

    pub fn phy(&self) -> Phy<'a> {
        Phy { chip: self.chip, regs: self.regs, control: self.control_phy }
    }

    /// Valleyview y Cherryview: el PLL es del PHY de la tubería y los
    /// carriles del puerto se preparan antes y después de arrancarlo. Los
    /// puertos digitales encienden antes que la tubería.
    fn encender_atom(&self, e: &Encendido, aux: Option<(&mut dyn Aux, &Capacidades)>) -> Result<(), Fallo> {
        let (chip, regs, s, t) = (self.chip, self.regs, e.salida, e.tuberia);
        let Some(d) = e.divisores.as_ref() else {
            return Err(Fallo::protocolo("un modo sin reloj calculado"));
        };
        let phy = self.phy();
        let base = chip.transcodificador(t);
        tiempos::escribir(regs, base, &e.modo);
        tiempos::corrimiento(regs, base, &e.modo, s.clase == Clase::Sdvo);
        tiempos::fijar_fuente(regs, chip, t, e.fuente.0, e.fuente.1);
        planos::ajustar(chip, regs, t, e.fuente, (e.modo.ancho, e.modo.alto));
        planos::apagar(chip, regs, t);
        let reg = conf(chip, t);
        let color = color_conf(chip, e.bpp) | entrelazado_conf(chip, s, &e.modo);
        regs.escribir(reg, color);
        if let (true, Some(enl)) = (s.dp, e.enlace.as_ref()) {
            let (datos, l) = repartos(e.modo.reloj_khz, e.bpp, enl.velocidad.simbolo_khz, u32::from(enl.carriles));
            escribir_mn(chip, regs, t, datos, l);
        }
        let digital = s.clase != Clase::Crt;
        let carriles = e.enlace.as_ref().filter(|_| s.dp).map_or(4, |enl| enl.carriles);
        let uso = match s.clase {
            Clase::Crt => dpio::Uso::Analogico,
            _ if s.dp => dpio::Uso::Dp,
            _ => dpio::Uso::Hdmi,
        };
        if digital {
            phy.antes_del_pll(s.letra, t, carriles)?;
        }
        phy.encender_pll(t, d, uso)?;
        if s.dp {
            self.panel_encender(s)?;
            let mut p = PuertoDp::nuevo(chip, regs, s, t, (e.modo.h_positivo, e.modo.v_positivo));
            p.phy = Some(&phy);
            if let Some(enl) = e.enlace.as_ref() {
                p.encender(enl)?;
            }
            phy.antes_del_puerto(s.letra, t, carriles, d.reloj_khz)?;
            self.entrenar(e, &mut p, aux)?;
        } else if digital {
            phy.antes_del_puerto(s.letra, t, carriles, d.reloj_khz)?;
            phy.niveles_hdmi(s.letra)?;
            encender_hdmi(chip, regs, s, t, &e.modo);
            phy.puerto_encendido(s.letra, t)?;
        }
        marcas(chip, regs, t, &e.modo, planos::lado_cursor(chip));
        regs.escribir(reg, color | tiempos::PIPECONF_ENCENDER);
        esperar_tuberia(regs, reg, true)?;
        if s.clase == Clase::Crt {
            encender_vga(chip, regs, t, &e.modo);
        }
        self.luz(s, true);
        Ok(())
    }

    fn encender_gmch(&self, e: &Encendido, aux: Option<(&mut dyn Aux, &Capacidades)>) -> Result<(), Fallo> {
        let (chip, regs, s, t) = (self.chip, self.regs, e.salida, e.tuberia);
        let base = chip.transcodificador(t);
        tiempos::escribir(regs, base, &e.modo);
        tiempos::corrimiento(regs, base, &e.modo, s.clase == Clase::Sdvo);
        tiempos::fijar_fuente(regs, chip, t, e.fuente.0, e.fuente.1);
        planos::ajustar(chip, regs, t, e.fuente, (e.modo.ancho, e.modo.alto));
        planos::apagar(chip, regs, t);
        let reg = conf(chip, t);
        let color = color_conf(chip, e.bpp) | entrelazado_conf(chip, s, &e.modo);
        regs.escribir(reg, color);
        if let (true, Some(enl)) = (s.dp, e.enlace.as_ref()) {
            let (datos, l) = repartos(e.modo.reloj_khz, e.bpp, enl.velocidad.simbolo_khz, u32::from(enl.carriles));
            escribir_mn(chip, regs, t, datos, l);
        }
        if s.clase == Clase::Lvds {
            encender_lvds(chip, regs, e);
        }
        let Some(d) = e.dpll.as_ref() else {
            return Err(Fallo::protocolo("un modo sin reloj calculado"));
        };
        encender_dpll(regs, t, d);
        marcas(chip, regs, t, &e.modo, planos::lado_cursor(chip));
        regs.escribir(reg, color | tiempos::PIPECONF_ENCENDER);
        esperar_tuberia(regs, reg, true)?;
        if s.dp {
            self.panel_encender(s)?;
            let mut p = PuertoDp::nuevo(chip, regs, s, t, (e.modo.h_positivo, e.modo.v_positivo));
            self.entrenar(e, &mut p, aux)?;
        } else {
            match s.clase {
                Clase::Crt => encender_vga(chip, regs, t, &e.modo),
                Clase::Lvds => self.panel_encender(s)?,
                _ => encender_hdmi(chip, regs, s, t, &e.modo),
            }
        }
        self.luz(s, true);
        Ok(())
    }

    fn encender_pch(
        &self,
        e: &Encendido,
        aux: Option<(&mut dyn Aux, &Capacidades)>,
        codificador: Option<&mut Sdvo<'_>>,
    ) -> Result<(), Fallo> {
        let (chip, regs, s, t) = (self.chip, self.regs, e.salida, e.tuberia);
        // Un SDVO detrás del PCH: el codificador se prepara con la tubería
        // apagada y el puerto, que no lleva todavía el encendido, después de él.
        let mut sdvo = None;
        if s.clase == Clase::Sdvo {
            let (Some(d), Some(salida)) = (codificador, sdvo::elegir(s.sdvo_salidas)) else {
                return Err(Fallo::protocolo("un SDVO sin codificador o sin salida"));
            };
            sdvo = Some((d, salida));
        }
        let remoto = por_pch(chip, s);
        let base = chip.transcodificador(t);
        tiempos::escribir(regs, base, &e.modo);
        tiempos::corrimiento(regs, base, &e.modo, s.clase == Clase::Sdvo);
        tiempos::fijar_fuente(regs, chip, t, e.fuente.0, e.fuente.1);
        planos::ajustar(chip, regs, t, e.fuente, (e.modo.ancho, e.modo.alto));
        planos::apagar(chip, regs, t);
        let reg = conf(chip, t);
        let color = color_conf(chip, e.bpp) | entrelazado_conf(chip, s, &e.modo);
        regs.escribir(reg, color);
        let carriles = pch::carriles_fdi(e.modo.reloj_khz, e.bpp);
        if remoto {
            // FDI: dos carriles físicos por tubería en Ironlake a Sandy Bridge
            // dan hasta cuatro; más que eso el enlace no lo tiene.
            if carriles > 4 {
                return Err(Fallo::no_soportado("un modo que no cabe en los cuatro carriles FDI"));
            }
            let (datos, l) = repartos(e.modo.reloj_khz, e.bpp, pch::FDI_KHZ, carriles);
            escribir_mn(chip, regs, t, datos, l);
        } else if let Some(enl) = e.enlace.as_ref() {
            let (datos, l) = repartos(e.modo.reloj_khz, e.bpp, enl.velocidad.simbolo_khz, u32::from(enl.carriles));
            escribir_mn(chip, regs, t, datos, l);
        }
        if s.clase == Clase::Lvds {
            encender_lvds(chip, regs, e);
        }
        // Las polaridades van en los tiempos del codificador: en el puerto, positivas.
        let puerto_sdvo = SINCRONIA_V | SINCRONIA_H | bits_tuberia(chip, t, true);
        if let Some((d, salida)) = sdvo.as_mut() {
            d.preparar(*salida, &e.modo)?;
            let conservar = regs.leer(s.registro) & (1 << 26 | 1 << 17 | 1 << 16 | 1 << 14);
            regs.escribir(s.registro, puerto_sdvo | conservar);
            regs.asentar(s.registro);
        }
        let mut puerto = PuertoDp::nuevo(chip, regs, s, t, (e.modo.h_positivo, e.modo.v_positivo));
        if s.dp && !remoto {
            let Some(enl) = e.enlace.as_ref() else {
                return Err(Fallo::protocolo("un eDP sin enlace elegido"));
            };
            puerto.encender(enl)?;
        }
        if remoto {
            pch::encender_plls(chip, regs, t, carriles);
        }
        marcas(chip, regs, t, &e.modo, planos::lado_cursor(chip));
        regs.escribir(reg, color | tiempos::PIPECONF_ENCENDER);
        esperar_tuberia(regs, reg, true)?;
        if remoto {
            pch::entrenar(chip, regs, t, carriles)?;
            let Some(d) = e.dpll.as_ref() else {
                return Err(Fallo::protocolo("un modo sin reloj calculado"));
            };
            pch::encender_pll(chip, regs, t, d)?;
            if let (true, Some(enl)) = (s.dp, e.enlace.as_ref()) {
                let (datos, l) = repartos(e.modo.reloj_khz, e.bpp, enl.velocidad.simbolo_khz, u32::from(enl.carriles));
                pch::fijar_mn(regs, t, datos, l);
                if chip.plataforma != Plataforma::Ironlake {
                    pch::puerto_dp(regs, t, u32::from(s.letra.saturating_sub(1)), e.bpp, &e.modo);
                }
            }
            pch::encender_transcodificador(chip, regs, t, s.clase == Clase::Digital && !s.dp, s.clase == Clase::Sdvo)?;
        }
        if s.dp {
            self.panel_encender(s)?;
            self.entrenar(e, &mut puerto, aux)?;
        } else if let Some((d, salida)) = sdvo {
            let v = puerto_sdvo | regs.leer(s.registro) & (1 << 26 | 1 << 17 | 1 << 16 | 1 << 14);
            // En el PCH de Ironlake el encendido hay que escribirlo dos veces.
            for _ in 0..2 {
                regs.escribir(s.registro, v | PUERTO_ENCENDIDO);
                regs.asentar(s.registro);
            }
            // Dos cuadros para que el codificador enganche.
            espera::pausa_ms(40);
            d.activar(salida)?;
        } else {
            match s.clase {
                Clase::Crt => encender_vga(chip, regs, t, &e.modo),
                Clase::Lvds => self.panel_encender(s)?,
                _ => encender_hdmi(chip, regs, s, t, &e.modo),
            }
        }
        self.luz(s, true);
        Ok(())
    }

    /// El WRPLL que puede dar ese reloj: uno libre o uno que ya lo dé.
    fn wrpll_para(&self, valor: u32) -> Result<usize, Fallo> {
        let regs = self.regs;
        let usado = |n: usize| {
            (0..5usize).any(|p| {
                regs.leer(PORT_CLK_SEL + 4 * p) >> 29 == 4 + n as u32 && regs.leer(0x6_4000 + 0x100 * p) & PUERTO_ENCENDIDO != 0
            })
        };
        (0..2)
            .find(|&n| regs.leer(WRPLL[n]) == valor)
            .or_else(|| (0..2).find(|&n| !usado(n)))
            .ok_or_else(|| Fallo::no_soportado("una tercera salida HDMI con un reloj distinto: hay dos PLL"))
    }

    fn encender_ddi(&self, e: &Encendido, aux: Option<(&mut dyn Aux, &Capacidades)>) -> Result<(), Fallo> {
        let (chip, regs, s, t) = (self.chip, self.regs, e.salida, e.tuberia);
        let trans = transcodificador(chip, s, t);
        let puerto = usize::from(s.letra);
        let vga = s.clase == Clase::Crt;
        let carriles = pch::carriles_fdi(e.modo.reloj_khz, e.bpp);
        // La VGA sale por el DDI E.
        let ddi = if vga { 4 } else { puerto };
        let clk_sel = TRANS_CLK_SEL + 4 * trans;
        if s.dp {
            self.panel_encender(s)?;
            preparar_ddi(chip, regs, s.letra, s.clase == Clase::Edp, false, s.nivel_hdmi);
            let mut p = DdiDp::nuevo(regs, s.letra, s.carriles_invertidos);
            self.entrenar(e, &mut p, aux)?;
        } else if vga {
            if carriles > 2 {
                return Err(Fallo::no_soportado("un modo de VGA que no cabe en los dos carriles del FDI"));
            }
            pch::entrenar_ddi(chip, regs, carriles)?;
        } else {
            let Some(v) = e.wrpll else {
                return Err(Fallo::protocolo("un HDMI sin reloj calculado"));
            };
            let n = self.wrpll_para(v)?;
            regs.escribir(WRPLL[n], v);
            regs.asentar(WRPLL[n]);
            espera::pausa_us(20);
            regs.escribir(PORT_CLK_SEL + 4 * puerto, (4 + n as u32) << 29);
            preparar_ddi(chip, regs, s.letra, false, false, s.nivel_hdmi);
        }
        if trans != TRANSCODIFICADOR_EDP {
            regs.escribir(clk_sel, (ddi as u32 + 1) << 29);
        }

        let base = bloque(chip, trans);
        tiempos::fijar_fuente(regs, chip, t, e.fuente.0, e.fuente.1);
        let tramado = e.bpp == 18;
        if chip.plataforma == Plataforma::Broadwell {
            let v = if tramado { 2 << 5 | 1 << 4 } else { 0 };
            regs.escribir(PIPE_MISC + 0x1000 * t, v);
        }
        if vga {
            let (datos, l) = repartos(e.modo.reloj_khz, e.bpp, pch::FDI_KHZ, carriles);
            escribir_mn(chip, regs, trans, datos, l);
        } else if let (true, Some(enl)) = (s.dp, e.enlace.as_ref()) {
            let (datos, l) = repartos(e.modo.reloj_khz, e.bpp, enl.velocidad.simbolo_khz, u32::from(enl.carriles));
            escribir_mn(chip, regs, trans, datos, l);
        }
        tiempos::escribir(regs, base, &e.modo);
        tiempos::corrimiento(regs, base, &e.modo, s.clase == Clase::Sdvo);
        planos::ajustar(chip, regs, t, e.fuente, (e.modo.ancho, e.modo.alto));
        planos::apagar(chip, regs, t);
        let reg = conf(chip, trans);
        let valor = if tramado && chip.plataforma == Plataforma::Haswell { 1 << 4 } else { 0 };
        regs.escribir(reg, valor);
        // El tiempo de una línea en octavos de microsegundo.
        let linea = (u64::from(e.modo.h_total) * 8000 / u64::from(e.modo.reloj_khz.max(1))).min(0x1ff);
        regs.escribir(WM_LINETIME + 4 * t, linea as u32);
        marcas(chip, regs, t, &e.modo, planos::lado_cursor(chip));

        let mut ctl = 1u32 << 31 | (ddi as u32) << 28 | if e.bpp == 18 { 2 << 20 } else { 0 };
        ctl |= if e.modo.v_positivo { 1 << 17 } else { 0 } | if e.modo.h_positivo { 1 << 16 } else { 0 };
        if trans == TRANSCODIFICADOR_EDP {
            ctl |= match t {
                // Por el escalador la tubería A tiene que pasar por su pozo.
                0 if e.escalado() => 4 << 12,
                0 => 0,
                1 => 5 << 12,
                _ => 6 << 12,
            };
        }
        if vga {
            ctl |= 4 << 24 | carriles.saturating_sub(1) << 1;
        } else if let (true, Some(enl)) = (s.dp, e.enlace.as_ref()) {
            ctl |= 2 << 24 | u32::from(enl.carriles.saturating_sub(1)) << 1;
        } else if !s.hdmi {
            ctl |= 1 << 24;
        }
        if s.dp {
            msa(regs, base, e.bpp);
        }
        regs.escribir(base + TRANS_DDI, ctl);
        regs.escribir(reg, valor | tiempos::PIPECONF_ENCENDER);
        esperar_tuberia(regs, reg, true)?;

        if vga {
            pch::encender_vga(chip, regs, t, e.modo.reloj_khz)?;
            encender_vga(chip, regs, t, &e.modo);
        } else if !s.dp {
            let buf = 0x6_4000 + 0x100 * puerto;
            let previo = regs.leer(buf) & (1 << 16 | 1 << 4);
            let invertido = if s.carriles_invertidos { 1 << 16 } else { 0 };
            regs.escribir(buf, PUERTO_ENCENDIDO | previo | invertido);
            regs.asentar(buf);
            espera::pausa_us(600);
        }
        self.luz(s, true);
        Ok(())
    }

    /// Apaga la salida y su tubería. `trans` es el transcodificador que la
    /// alimenta y `aux` el canal de un DisplayPort, para dormir el monitor.
    /// El enlace DSI se calla antes de parar la tubería y se apaga después.
    fn apagar_dsi(&self, t: usize) -> Result<(), Fallo> {
        let (chip, regs) = (self.chip, self.regs);
        let antes = match self.dsi {
            Some(d) => d.apagar_antes(chip, regs),
            None => Ok(()),
        };
        planos::apagar(chip, regs, t);
        planos::quitar_cursor(chip, regs, t);
        superpuesto::apagar(chip, regs, t);
        let reg = conf(chip, t);
        regs.cambiar(reg, tiempos::PIPECONF_ENCENDER, 0);
        let parada = esperar_tuberia(regs, reg, false);
        planos::ajustar(chip, regs, t, (0, 0), (0, 0));
        let despues = match self.dsi {
            Some(d) => d.apagar_despues(chip, regs),
            None => Ok(()),
        };
        antes.and(parada).and(despues)
    }

    pub fn apagar(&self, s: &Salida, t: usize, trans: usize, aux: Option<&mut dyn Aux>) -> Result<(), Fallo> {
        let (chip, regs) = (self.chip, self.regs);
        if s.clase == Clase::Dsi {
            return self.apagar_dsi(t);
        }
        self.luz(s, false);
        if s.dp
            && let Some(aux) = aux
        {
            // Si el monitor ya no está, no hay a quién dormir.
            let _ = enlace::dormir(aux);
        }
        let arq = chip.arquitectura();
        // El panel y los puertos TMDS y analógico se apagan antes que la tubería.
        if arq != Arquitectura::Ddi {
            match s.clase {
                _ if s.dp => {}
                Clase::Crt => regs.escribir(registro_adpa(chip), ADPA_APAGADA),
                Clase::Lvds => {
                    if let Some(p) = self.panel {
                        p.apagar(chip, regs)?;
                    }
                    regs.cambiar(registro_lvds(chip), PUERTO_ENCENDIDO, 0);
                }
                _ => apagar_hdmi(chip, regs, s),
            }
        } else if s.clase == Clase::Crt {
            regs.escribir(PCH_ADPA, ADPA_APAGADA);
        }
        planos::apagar(chip, regs, t);
        planos::quitar_cursor(chip, regs, t);
        superpuesto::apagar(chip, regs, t);
        let reg = conf(chip, trans);
        regs.cambiar(reg, tiempos::PIPECONF_ENCENDER, 0);
        let parada = esperar_tuberia(regs, reg, false);
        planos::ajustar(chip, regs, t, (0, 0), (0, 0));

        match arq {
            Arquitectura::Ddi => {
                regs.cambiar(bloque(chip, trans) + TRANS_DDI, 1 << 31 | 7 << 28 | 7 << 24, 0);
                if trans != TRANSCODIFICADOR_EDP {
                    regs.escribir(TRANS_CLK_SEL + 4 * trans, 0);
                }
                if s.clase == Clase::Crt {
                    pch::apagar_vga(chip, regs)?;
                } else if s.dp {
                    DdiDp::nuevo(regs, s.letra, s.carriles_invertidos).apagar()?;
                } else {
                    let buf = 0x6_4000 + 0x100 * usize::from(s.letra);
                    regs.cambiar(buf, PUERTO_ENCENDIDO, 0);
                    espera::hasta(1000, || regs.leer(buf) & 1 << 7 != 0);
                    let sel = PORT_CLK_SEL + 4 * usize::from(s.letra);
                    let fuente = regs.leer(sel) >> 29;
                    regs.escribir(sel, 7 << 29);
                    // El WRPLL se apaga si ningún otro puerto lo usa.
                    if (4..6).contains(&fuente) && (0..5).all(|p| regs.leer(PORT_CLK_SEL + 4 * p) >> 29 != fuente) {
                        regs.cambiar(WRPLL[(fuente - 4) as usize], 1 << 31, 0);
                    }
                }
                if s.dp
                    && let Some(p) = self.panel.filter(|_| s.interna())
                {
                    p.apagar(chip, regs)?;
                }
            }
            _ => {
                if s.dp {
                    PuertoDp::nuevo(chip, regs, s, t, (false, false)).apagar()?;
                    if let Some(p) = self.panel.filter(|_| s.interna()) {
                        p.apagar(chip, regs)?;
                    }
                }
                if arq == Arquitectura::Pch {
                    if por_pch(chip, s) {
                        pch::apagar(chip, regs, t)?;
                    }
                } else if chip.atom() {
                    let phy = self.phy();
                    if s.clase != Clase::Crt {
                        phy.apagar_carriles(s.letra)?;
                    }
                    phy.apagar_pll(t)?;
                    if s.clase != Clase::Crt {
                        phy.despues_del_pll(s.letra, t)?;
                    }
                } else {
                    let dpll = DPLL[t.min(1)];
                    regs.escribir(dpll, SIN_VGA);
                    regs.asentar(dpll);
                }
            }
        }
        parada
    }
}
