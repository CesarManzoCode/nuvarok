//! Las tuberías (CRTC) y las salidas: leer cómo quedaron, apagarlas y
//! encenderlas. Las secuencias son las de la época: el BIOS pone relojes,
//! tiempos, codificadores y transmisores; los registros ponen el ancho de banda,
//! el formato y la imagen.

use alloc::format;
use alloc::string::String;
use core::cell::RefCell;

use controlador::fallo::{Con, Fallo};
use controlador::familias::video::{Modo, TipoConector};
use controlador::{Causa, espera};
use pantalla::canal_aux;
use pantalla::enlace::{self, Capacidades as CapacidadesDp, Enlace, Transmisor as LadoGrafica};

use crate::ancho::{self, Memoria};
use crate::chip::{Chip, Dce};
use crate::color::{self, Color};
use crate::mmio::Mmio;
use crate::ordenes::{Codificador, Ordenes, RelojPixel, Transmisor, accion_dig, accion_tx, modo_senal};
use crate::pll::{self, Divisores, Exigido};
use crate::reg;
use crate::salidas::{self, EnlaceDp, Enlazado};
use crate::tablas::{Camino, Relojes, codificador};

const DIG_FE_CNTL_DCE8: u32 = 0x1c00;
const DIG_FE_CNTL_DCE10: u32 = 0x4a00;
const DIG_BE_CNTL_DCE8: u32 = 0x1c50;
const DIG_BE_CNTL_DCE10: u32 = 0x4a47;
const CRTC_H_TOTAL: u32 = 0x1b80;
const CRTC_H_BLANK_START_END: u32 = 0x1b81;
const CRTC_H_SYNC_A: u32 = 0x1b82;
const CRTC_H_SYNC_A_CNTL: u32 = 0x1b83;
const CRTC_V_BLANK_START_END: u32 = 0x1b8d;
const CRTC_V_SYNC_A: u32 = 0x1b8e;
const CRTC_V_SYNC_A_CNTL: u32 = 0x1b8f;
/// Reparto del buffer de líneas y de las colas de memoria.
const LB_MEMORY_CTRL: u32 = 0x1ac1;
const DC_LB_MEMORY_SPLIT: u32 = 0x1ac3;
const DMIF_DCE8: u32 = 0x0328;
const DMIF_DCE10: u32 = 0x0321;
const DMIF_COMPLETO: u32 = 0x10;
/// Las marcas de urgencia: qué juego se escribe y el valor.
const DPG_SELECCION: u32 = 0x1b32;
const DPG_URGENCIA: u32 = 0x1b33;
const PRIORITY_A_CNT: u32 = 0x1ac6;
const PRIORITY_B_CNT: u32 = 0x1ac7;
const PRIORIDAD_SIEMPRE: u32 = 1 << 20;
const VGA_CONTROL: [u32; 6] = [0xcc, 0xce, 0xf8, 0xf9, 0xfa, 0xfb];
/// Donde el BIOS lee el nivel de la luz del panel.
const BIOS_SCRATCH_2: u32 = 0x05cb;
/// Un registro por PLL de transmisor: vuelve a sincronizar el divisor del color
/// profundo (solo DCE 11.2).
const PHYPLL_PIXCLK_RESYNC_CNTL: [u32; 6] = [0x100, 0x101, 0x102, 0x103, 0x10c, 0x13e];

/// Lo que hay que sumar a un registro de la tubería `n`.
pub fn base_crtc(dce: Dce, n: u8) -> u32 {
    let lista: &[u32] = if dce < Dce::V10 {
        &[0, 0x300, 0x2600, 0x2900, 0x2c00, 0x2f00]
    } else {
        &[0, 0x200, 0x400, 0x2600, 0x2800, 0x2a00, 0x2c00]
    };
    lista.get(usize::from(n)).copied().unwrap_or(0)
}

/// Lo que hay que sumar a un registro del codificador digital `n`.
pub fn base_dig(dce: Dce, n: u8) -> u32 {
    let lista: &[u32] = if dce < Dce::V10 {
        &[0, 0x300, 0x2600, 0x2900, 0x2c00, 0x2f00, 0x3200]
    } else {
        &[0, 0x100, 0x200, 0x300, 0x400, 0x500, 0xa00]
    };
    lista.get(usize::from(n)).copied().unwrap_or(0)
}

/// Cuántos codificadores digitales tiene el chip.
pub fn digs(chip: Chip) -> u8 {
    match chip {
        Chip::Oland => 2,
        Chip::Hainan | Chip::Topaz => 0,
        Chip::Kaveri | Chip::Tonga | Chip::Fiji => 7,
        Chip::Polaris11 | Chip::Polaris12 => 5,
        _ => 6,
    }
}

/// Un panel en 8 bits RGB: el formato que dejó el BIOS no se toca.
fn como_el_bios(camino: &Camino, color: &Color) -> bool {
    matches!(camino.tipo, TipoConector::Edp | TipoConector::Lvds) && *color == Color::default()
}

/// El codificador digital que va con un transmisor.
pub fn dig_de(camino: &Camino) -> Option<u8> {
    let b = u8::from(camino.enlace_b);
    match camino.codificador {
        codificador::UNIPHY => Some(b),
        codificador::UNIPHY1 => Some(2 + b),
        codificador::UNIPHY2 => Some(4 + b),
        codificador::UNIPHY3 => Some(6),
        _ => None,
    }
}

pub fn analogica(camino: &Camino) -> bool {
    matches!(camino.codificador, codificador::DAC1 | codificador::DAC2)
}

// --- Leer cómo está ---------------------------------------------------------------------

pub fn encendida(mmio: &Mmio, dce: Dce, crtc: u8) -> bool {
    mmio.leer(base_crtc(dce, crtc) + reg::CRTC_CONTROL) & reg::CRTC_MASTER_EN != 0
}

/// Los tiempos con los que anda una tubería, sin el reloj de píxel.
pub fn leer_tiempos(mmio: &Mmio, dce: Dce, crtc: u8) -> Option<Modo> {
    let b = base_crtc(dce, crtc);
    // Mitad baja el primero de cada par; mitad alta el segundo.
    let par = |r: u32| {
        let v = mmio.leer(b + r);
        (v & 0x3fff, v >> 16 & 0x3fff)
    };
    let h_total = (mmio.leer(b + CRTC_H_TOTAL) & 0x3fff) + 1;
    let v_total = (mmio.leer(b + reg::CRTC_V_TOTAL) & 0x3fff) + 1;
    let (h_blank_inicio, h_blank_fin) = par(CRTC_H_BLANK_START_END);
    let (v_blank_inicio, v_blank_fin) = par(CRTC_V_BLANK_START_END);
    let ancho = h_blank_inicio.checked_sub(h_blank_fin)?;
    let alto = v_blank_inicio.checked_sub(v_blank_fin)?;
    let h_sinc = ancho.checked_add(h_total.checked_sub(h_blank_inicio)?)?;
    let v_sinc = alto.checked_add(v_total.checked_sub(v_blank_inicio)?)?;
    if ancho == 0 || alto == 0 || ancho > h_total || alto > v_total {
        return None;
    }
    Some(Modo {
        ancho,
        alto,
        reloj_khz: 0,
        h_total,
        h_sinc_inicio: h_sinc,
        h_sinc_fin: h_sinc + par(CRTC_H_SYNC_A).1,
        v_total,
        v_sinc_inicio: v_sinc,
        v_sinc_fin: v_sinc + par(CRTC_V_SYNC_A).1,
        h_positivo: mmio.leer(b + CRTC_H_SYNC_A_CNTL) & 1 == 0,
        v_positivo: mmio.leer(b + CRTC_V_SYNC_A_CNTL) & 1 == 0,
        entrelazado: false,
        vic: 0,
        preferido: false,
    })
}

/// El reloj de píxel medido por el paso de las imágenes, en kHz.
pub fn medir_reloj(mmio: &Mmio, dce: Dce, crtc: u8, m: &Modo) -> Option<u32> {
    let registro = base_crtc(dce, crtc) + reg::CRTC_STATUS_FRAME_COUNT;
    let esperar_cambio = |anterior: u32| espera::hasta(100_000, || mmio.leer(registro) != anterior);
    let cuenta = mmio.leer(registro);
    if !esperar_cambio(cuenta) {
        return None;
    }
    let inicio = biblioteca::tiempo::monotonico();
    let primera = mmio.leer(registro);
    let mut ultima = primera;
    for _ in 0..4 {
        if !esperar_cambio(ultima) {
            return None;
        }
        ultima = mmio.leer(registro);
    }
    let ns = u64::try_from(biblioteca::tiempo::monotonico().saturating_sub(inicio)).unwrap_or(0);
    let imagenes = u64::from(ultima.wrapping_sub(primera) & 0x00ff_ffff);
    let pixeles = u64::from(m.h_total) * u64::from(m.v_total) * imagenes;
    pixeles.checked_mul(1_000_000)?.checked_div(ns).and_then(|k| u32::try_from(k).ok())
}

/// El codificador digital y el transmisor que sacan la imagen de una tubería.
pub fn salida_de(mmio: &Mmio, chip: Chip, dce: Dce, crtc: u8) -> Option<(u8, u8)> {
    let (fe, be) = if dce < Dce::V10 { (DIG_FE_CNTL_DCE8, DIG_BE_CNTL_DCE8) } else { (DIG_FE_CNTL_DCE10, DIG_BE_CNTL_DCE10) };
    for transmisor in 0..digs(chip) {
        let b = base_dig(dce, transmisor);
        // Transmisor encendido (`DIG_BE_EN_CNTL`) y de quién toma la señal.
        if mmio.leer(be + 1 + b) & 1 == 0 {
            continue;
        }
        let fuentes = mmio.leer(be + b) >> 8 & 0x7f;
        for dig in 0..digs(chip) {
            if fuentes >> dig & 1 != 0 && mmio.leer(fe + base_dig(dce, dig)) & 7 == u32::from(crtc) {
                return Some((dig, transmisor));
            }
        }
    }
    None
}

// --- Las tuberías -----------------------------------------------------------------------

/// Con quién se habla para mover las tuberías y las salidas.
#[derive(Clone, Copy)]
pub struct Consola<'a> {
    pub mmio: &'a Mmio,
    pub ordenes: &'a RefCell<Ordenes>,
    pub relojes: &'a Relojes,
    pub chip: Chip,
    pub dce: Dce,
}

impl Consola<'_> {
    /// En DCE 6 y 8 el blanqueo solo entra con el modo VGA de la tubería puesto
    /// un momento.
    fn blanquear(&self, crtc: u8, si: bool) -> Result<(), Fallo> {
        let vga = VGA_CONTROL.get(usize::from(crtc)).copied().filter(|_| self.dce < Dce::V10);
        if let Some(r) = vga {
            self.mmio.cambiar(r, 0, 1);
        }
        let resultado = self.ordenes.borrow_mut().blanquear_crtc(self.mmio, crtc, si);
        if let Some(r) = vga {
            self.mmio.cambiar(r, 1, 0);
        }
        resultado
    }

    /// Blanquea y detiene una tubería.
    pub fn apagar_tuberia(&self, crtc: u8) -> Result<(), Fallo> {
        self.ordenes.borrow_mut().retener_crtc(self.mmio, crtc, true)?;
        if encendida(self.mmio, self.dce, crtc) {
            self.blanquear(crtc, true)?;
        }
        self.ordenes.borrow_mut().encender_crtc(self.mmio, crtc, false)?;
        self.ordenes.borrow_mut().retener_crtc(self.mmio, crtc, false)
    }

    /// Le da energía y la retiene para programarla.
    pub fn preparar_tuberia(&self, crtc: u8) -> Result<(), Fallo> {
        let mut o = self.ordenes.borrow_mut();
        o.apagado_de_tuberia(self.mmio, crtc, false)?;
        o.retener_crtc(self.mmio, crtc, true)
    }

    pub fn programar_tiempos(&self, crtc: u8, m: &Modo) -> Result<(), Fallo> {
        let mut m = *m;
        // El CRTC no acepta en entrelazado una sincronía pegada a la imagen.
        if m.entrelazado {
            m.v_sinc_inicio = m.v_sinc_inicio.max(m.alto.saturating_add(2));
            m.v_sinc_fin = m.v_sinc_fin.max(m.v_sinc_inicio.saturating_add(1));
        }
        let mut o = self.ordenes.borrow_mut();
        o.tiempos(self.mmio, crtc, &m)?;
        o.sin_escalado(self.mmio, crtc)?;
        color::entrelazado(self.mmio, self.dce, crtc, m.entrelazado);
        Ok(())
    }

    /// Echa a andar la tubería ya programada.
    pub fn arrancar_tuberia(&self, crtc: u8) -> Result<(), Fallo> {
        self.ordenes.borrow_mut().encender_crtc(self.mmio, crtc, true)?;
        self.blanquear(crtc, false)?;
        self.ordenes.borrow_mut().retener_crtc(self.mmio, crtc, false)
    }

    pub fn suspender_tuberia(&self, crtc: u8) -> Result<(), Fallo> {
        self.apagar_tuberia(crtc)?;
        self.ordenes.borrow_mut().apagado_de_tuberia(self.mmio, crtc, true)
    }

    /// Formato de salida de una tubería. Los paneles en el color de siempre se
    /// quedan con lo que puso el BIOS.
    pub fn formato(&self, crtc: u8, camino: &Camino, color: &Color) {
        if !analogica(camino) && !como_el_bios(camino, color) {
            color::formateador(self.mmio, self.dce, crtc, color);
        }
    }

    /// Reparte el buffer de líneas y las colas entre las tuberías encendidas y
    /// les pone sus marcas de urgencia. La que no cabe holgada pide con
    /// urgencia desde una línea antes: nunca se queda sin datos.
    pub fn ancho_de_banda(&self, activas: &[(u8, Modo)]) -> Result<(), Fallo> {
        let memoria = Memoria::leer(self.mmio, self.relojes);
        for &(crtc, modo) in activas {
            let b = base_crtc(self.dce, crtc);
            let ancha = modo.ancho >= 2560;
            let integrada = self.chip.integrada();
            let cola = match self.dce {
                Dce::V6 => {
                    // Las tuberías van de a pares con un buffer para las dos.
                    let sola = !activas.iter().any(|a| a.0 == crtc ^ 1);
                    self.mmio.escribir(b + DC_LB_MEMORY_SPLIT, if sola { 2 } else { 0 } << 20);
                    if sola { 2 } else { 1 }
                }
                _ => {
                    let reparto = if modo.ancho < 1920 { 1 } else if ancha { 0 } else { 2 };
                    if self.dce == Dce::V8 {
                        self.mmio.escribir(b + LB_MEMORY_CTRL, reparto << 20 | 0x6b0);
                    } else {
                        self.mmio.cambiar(b + LB_MEMORY_CTRL, 3 << 20, reparto << 20);
                    }
                    if ancha && !integrada { 4 } else { 2 }
                }
            };
            let dmif = match self.dce {
                Dce::V6 | Dce::V8 => DMIF_DCE8 + 8 * u32::from(crtc),
                _ => DMIF_DCE10 + u32::from(crtc),
            };
            self.mmio.cambiar(dmif, 7, cola);
            self.mmio.esperar("las colas de la tubería", dmif, DMIF_COMPLETO, DMIF_COMPLETO, 100_000)?;

            let marcas = ancho::marcas(&memoria, &modo, activas.len());
            let baja = if marcas.holgada { marcas.urgencia } else { marcas.linea };
            let urgencia = baja | marcas.linea << 16;
            let desplazamiento = if self.dce == Dce::V6 { 16 } else { 8 };
            let antes = self.mmio.leer(b + DPG_SELECCION);
            for juego in [1u32, 2] {
                self.mmio.escribir(b + DPG_SELECCION, antes & !(3 << desplazamiento) | juego << desplazamiento);
                self.mmio.escribir(b + DPG_URGENCIA, urgencia);
            }
            self.mmio.escribir(b + DPG_SELECCION, antes);
            if self.dce == Dce::V6 {
                self.mmio.escribir(b + PRIORITY_A_CNT, PRIORIDAD_SIEMPRE);
                self.mmio.escribir(b + PRIORITY_B_CNT, PRIORIDAD_SIEMPRE);
            }
        }
        Ok(())
    }
}

// --- Las salidas ------------------------------------------------------------------------

/// Lo que se necesita para encender una salida.
pub struct Encendido<'a> {
    pub camino: &'a Camino,
    pub crtc: u8,
    pub modo: Modo,
    /// Uno de `ordenes::modo_senal`.
    pub senal: u8,
    pub pll: u8,
    pub color: Color,
    /// El monitor HDMI tiene canal SCDC.
    pub scdc: bool,
    /// Es un flujo de un concentrador DisplayPort.
    pub varios: bool,
}

/// Lo que quedó encendido.
#[derive(Clone, Copy, Debug)]
pub struct Encendida {
    pub dig: u8,
    pub enlace: Option<Enlace>,
    pub phy: Transmisor,
}

impl Consola<'_> {
    /// Lo que dejó encendido el firmware, para poder apagarlo como lo propio.
    /// `reloj_khz` es el de píxel, o el de símbolo en DisplayPort.
    pub fn heredada(&self, camino: &Camino, dig: u8, senal: u8, reloj_khz: u32, carriles: u8) -> Encendida {
        let mut phy = self.phy(camino, dig_de(camino).unwrap_or(dig), senal, reloj_khz, pll::NINGUNO);
        if carriles != 0 {
            phy.carriles = carriles;
        }
        Encendida { dig, enlace: None, phy }
    }

    /// Prepara un transmisor que todavía no arrancó nadie.
    pub fn iniciar_transmisor(&self, camino: &Camino) -> Result<(), Fallo> {
        let Some(dig) = dig_de(camino) else { return Ok(()) };
        let phy = self.phy(camino, dig, modo_senal::DP, 0, pll::NINGUNO);
        self.ordenes.borrow_mut().transmisor(self.mmio, &phy, accion_tx::INICIAR, 0)
    }

    /// Frecuencia variable: la tubería alarga cada imagen hasta `maximo` líneas
    /// esperando el volteo que viene; sin él, vuelve a las de su modo.
    pub fn frecuencia_variable(&self, crtc: u8, lineas: Option<(u32, u32)>) {
        let b = base_crtc(self.dce, crtc);
        let (minimo, maximo, control) = match lineas {
            // Los dos límites salen de sus registros.
            Some((minimo, maximo)) => (minimo.saturating_sub(1), maximo.saturating_sub(1), 1 | 1 << 4),
            None => (0, 0, 0),
        };
        self.mmio.escribir(b + reg::CRTC_V_TOTAL_MIN, minimo);
        self.mmio.escribir(b + reg::CRTC_V_TOTAL_MAX, maximo);
        self.mmio.escribir(b + reg::CRTC_V_TOTAL_CONTROL, control);
    }

    /// El modo de codificación con que anda un transmisor (`ordenes::modo_senal`).
    pub fn modo_de_transmisor(&self, transmisor: u8) -> u8 {
        let be = if self.dce < Dce::V10 { DIG_BE_CNTL_DCE8 } else { DIG_BE_CNTL_DCE10 };
        (self.mmio.leer(be + base_dig(self.dce, transmisor)) >> 16 & 7) as u8
    }

    pub fn phy(&self, camino: &Camino, dig: u8, senal: u8, pixel_khz: u32, pll: u8) -> Transmisor {
        // El doble enlace es cosa de DVI: HDMI sube el reloj por uno solo.
        let doble = senal == modo_senal::DVI && camino.tipo == TipoConector::Dvi && camino.doble_enlace && pixel_khz > 165_000;
        let dp = matches!(senal, modo_senal::DP | modo_senal::DP_MST);
        Transmisor {
            modo: senal,
            dig,
            codificador: camino.codificador,
            enlace_b: camino.enlace_b,
            carriles: if doble { 8 } else { 4 },
            reloj_khz: pixel_khz,
            pll,
            dp_externo: dp && self.relojes.dp_externo_khz != 0,
            hpd: camino.hpd,
            conector: camino.objeto as u8,
            doble_enlace: doble,
        }
    }

    fn capacidades_dp(&self, enlazado: &Enlazado<'_>, edp: bool) -> Result<CapacidadesDp, Fallo> {
        let mut aux = enlazado.aux().ok_or_else(|| Fallo::protocolo("el conector no tiene canal AUX"))?;
        CapacidadesDp::leer(&mut aux, edp).con("lectura del DPCD")
    }

    /// Enciende o apaga la alimentación de un panel eDP y espera que conteste.
    pub fn energia_del_panel(&self, camino: &Camino, encender: bool) -> Result<(), Fallo> {
        let dig = dig_de(camino).unwrap_or(0);
        let phy = self.phy(camino, dig, modo_senal::DP, 0, 0xff);
        let accion = if encender { accion_tx::PANEL_ENERGIA } else { accion_tx::PANEL_SIN_ENERGIA };
        self.ordenes.borrow_mut().transmisor(self.mmio, &phy, accion, 0)?;
        if encender {
            let Some(n) = camino.hpd else { return Ok(()) };
            salidas::preparar_hpd(self.mmio, self.dce, n);
            if !espera::hasta(300_000, || salidas::presente(self.mmio, self.dce, n)) {
                return Err(Fallo::plazo("el panel no avisó que tiene energía"));
            }
        }
        Ok(())
    }

    /// Divisores y reloj de píxel de una tubería. `enlace_khz` es el reloj de
    /// símbolo cuando la salida es DisplayPort.
    pub fn reloj(&self, e: &Encendido<'_>, enlace_khz: u32, doble: bool) -> Result<(), Fallo> {
        let mut o = self.ordenes.borrow_mut();
        let dp = e.senal == modo_senal::DP;
        let hdmi = e.senal == modo_senal::HDMI;
        // Al BIOS se le dice que la salida es de varios flujos.
        let senal = if e.varios { modo_senal::DP_MST } else { e.senal };
        // Con 4:2:0 la tubería pide la mitad de reloj y el PLL la dobla.
        let pixel = if e.color.es_420() { e.modo.reloj_khz / 2 } else { e.modo.reloj_khz };
        let mut divisores = Divisores { referencia: 0, multiplicador: 0, fraccion: 0, posterior: 0, reloj_khz: pixel };
        // En Polaris y Vega M la orden calcula los divisores ella sola.
        if self.dce < Dce::V112 {
            let pedido = if dp { enlace_khz } else { e.color.cable_khz(e.modo.reloj_khz, hdmi) };
            let (ajustado, exigido): (u32, Exigido) =
                o.ajustar_pll(self.mmio, e.camino.codificador, senal, pedido, doble)?;
            // Con reloj externo para DisplayPort no hay PLL que programar.
            if e.pll != pll::NINGUNO {
                divisores = pll::calcular(ajustado, self.relojes, self.chip.familia(), exigido).ok_or_else(|| {
                    Fallo::nuevo(Causa::NoSoportado, format!("el PLL no puede dar {ajustado} kHz"))
                })?;
            }
        }
        o.reloj_pixel(
            self.mmio,
            &RelojPixel {
                crtc: e.crtc,
                pll: e.pll,
                codificador: e.camino.codificador,
                modo: senal,
                reloj_khz: pixel,
                divisores,
                bits: e.color.bits,
                y420: e.color.es_420(),
            },
        )?;
        if self.dce == Dce::V112 && !dp {
            let registro = e
                .pll
                .checked_sub(pll::COMBOPHY0)
                .and_then(|n| PHYPLL_PIXCLK_RESYNC_CNTL.get(usize::from(n)));
            if let Some(&r) = registro {
                let profundo = u32::from(hdmi && e.color.profundo());
                self.mmio.cambiar(r, 3 << 4 | 1 << 9, profundo << 4 | u32::from(e.color.es_420()) << 9);
            }
        }
        Ok(())
    }

    /// Para un PLL que ya nadie usa.
    pub fn parar_pll(&self, crtc: u8, camino: &Camino, senal: u8, pll: u8) -> Result<(), Fallo> {
        if pll > pll::PPLL0 && !(pll::COMBOPHY0..pll::COMBOPHY0 + 6).contains(&pll) {
            return Ok(());
        }
        let nada = Divisores { referencia: 0, multiplicador: 0, fraccion: 0, posterior: 0, reloj_khz: 0 };
        self.ordenes.borrow_mut().reloj_pixel(
            self.mmio,
            &RelojPixel {
                crtc,
                pll,
                codificador: camino.codificador,
                modo: senal,
                reloj_khz: 0,
                divisores: nada,
                bits: 8,
                y420: false,
            },
        )
    }

    /// Enciende la salida de un camino para la tubería ya programada: reloj,
    /// tubería, codificador, transmisor y, en DisplayPort, el entrenamiento.
    pub fn encender(&self, e: &Encendido<'_>, enlazado: &Enlazado<'_>) -> Result<Encendida, Fallo> {
        if analogica(e.camino) {
            return self.encender_analogica(e);
        }
        let camino = e.camino;
        let dig = dig_de(camino)
            .ok_or_else(|| Fallo::nuevo(Causa::NoSoportado, format!("la salida usa el codificador {:#04x}", camino.codificador)))?;
        let dp = e.senal == modo_senal::DP;
        let edp = camino.tipo == TipoConector::Edp;
        if edp {
            self.energia_del_panel(camino, true)?;
        }
        let hdmi = e.senal == modo_senal::HDMI;
        let cable_khz = e.color.cable_khz(e.modo.reloj_khz, hdmi);
        let bpp_16 = e.color.bpp_16();
        let mut phy = self.phy(camino, dig, e.senal, cable_khz, e.pll);
        let mut codificador = Codificador {
            dig,
            modo: e.senal,
            carriles: phy.carriles,
            pixel_khz: e.modo.reloj_khz,
            enlace_khz: 0,
            hpd: camino.hpd,
            bits: e.color.bits,
        };
        let capacidades = if dp { Some(self.capacidades_dp(enlazado, edp)?) } else { None };
        let mut modo_panel = 0;
        let mut enlace_khz = 0;
        if let Some(c) = &capacidades {
            // Un panel eDP que lo anuncia usa su propio modo de codificación.
            modo_panel = u8::from(edp && c.edp & 1 != 0);
            let limites = self.enlace_dp(&phy, &codificador, camino, modo_panel).limites();
            let primero = enlace::candidatos(c, &limites, e.modo.reloj_khz, bpp_16, false).into_iter().next();
            let primero = primero.ok_or_else(|| {
                Fallo::nuevo(Causa::NoSoportado, format!("ningún enlace alcanza para {} kHz: {}", e.modo.reloj_khz, c.describir()))
            })?;
            enlace_khz = primero.velocidad.simbolo_khz;
        }
        self.ordenes.borrow_mut().fuente(self.mmio, e.crtc, dig, e.senal, e.color.bits)?;
        self.formato(e.crtc, camino, &e.color);
        self.reloj(e, enlace_khz, phy.doble_enlace)?;
        self.programar_tiempos(e.crtc, &e.modo)?;
        self.arrancar_tuberia(e.crtc)?;

        let mut enlace_hecho = None;
        if let Some(c) = &capacidades {
            let mut lado = self.enlace_dp(&phy, &codificador, camino, modo_panel);
            let mut aux = enlazado.aux().ok_or_else(|| Fallo::protocolo("el conector no tiene canal AUX"))?;
            let hecho = enlace::entrenar(&mut aux, &mut lado, c, e.modo.reloj_khz, bpp_16, false)?;
            phy = lado.phy;
            codificador = lado.codificador;
            if !como_el_bios(camino, &e.color) {
                color::atributos_dp(self.mmio, self.dce, dig, &e.color);
            }
            self.ordenes.borrow_mut().codificador(self.mmio, &codificador, accion_dig::VIDEO_ENCENDER, modo_panel)?;
            enlace_hecho = Some(hecho);
        } else {
            self.ordenes.borrow_mut().codificador(self.mmio, &codificador, accion_dig::PREPARAR, 0)?;
            let aleatorio = cable_khz > color::HDMI_SIN_ALEATORIZAR_KHZ;
            if hdmi {
                color::atributos_tmds(self.mmio, self.dce, dig, &e.color);
                color::hdmi(self.mmio, self.dce, dig, &e.color, cable_khz);
                // El monitor se entera antes de que cambie la señal; también de
                // que vuelve a ir sin aleatorizar.
                if aleatorio || e.scdc {
                    let avisar = enlazado.con_ddc(|d| pantalla::ddc::aleatorizar(d, aleatorio, aleatorio));
                    if aleatorio {
                        avisar?;
                    }
                }
            }
            self.ordenes.borrow_mut().transmisor(self.mmio, &phy, accion_tx::ENCENDER, 0)?;
            if hdmi && aleatorio {
                enlazado.con_ddc(|d| pantalla::ddc::esperar_aleatorio(d))?;
            }
        }
        if edp || camino.tipo == TipoConector::Lvds {
            self.luz_del_panel(camino, true)?;
        }
        Ok(Encendida { dig, enlace: enlace_hecho, phy })
    }

    pub fn enlace_dp<'a>(&'a self, phy: &Transmisor, codificador: &Codificador, camino: &Camino, modo_panel: u8) -> EnlaceDp<'a> {
        EnlaceDp {
            mmio: self.mmio,
            ordenes: self.ordenes,
            phy: *phy,
            codificador: *codificador,
            hbr2: camino.hbr2,
            modo_panel,
            entrenando: false,
        }
    }

    fn encender_analogica(&self, e: &Encendido<'_>) -> Result<Encendida, Fallo> {
        self.ordenes.borrow_mut().fuente(self.mmio, e.crtc, 0, modo_senal::CRT, 8)?;
        self.reloj(e, 0, false)?;
        self.programar_tiempos(e.crtc, &e.modo)?;
        self.arrancar_tuberia(e.crtc)?;
        self.ordenes.borrow_mut().dac(self.mmio, e.modo.reloj_khz, true)?;
        let phy = Transmisor { modo: modo_senal::CRT, reloj_khz: e.modo.reloj_khz, pll: e.pll, ..Transmisor::default() };
        Ok(Encendida { dig: 0, enlace: None, phy })
    }

    /// Apaga la salida de un camino. La tubería la apaga `apagar_tuberia`.
    pub fn apagar(&self, camino: &Camino, hecha: &Encendida, enlazado: &Enlazado<'_>) -> Result<(), Fallo> {
        if analogica(camino) {
            return self.ordenes.borrow_mut().dac(self.mmio, hecha.phy.reloj_khz, false);
        }
        let panel = matches!(camino.tipo, TipoConector::Edp | TipoConector::Lvds);
        if panel {
            self.luz_del_panel(camino, false)?;
        }
        let dp = hecha.phy.modo == modo_senal::DP;
        if dp {
            let codificador = Codificador {
                dig: hecha.dig,
                modo: modo_senal::DP,
                carriles: hecha.phy.carriles,
                pixel_khz: 0,
                enlace_khz: hecha.phy.reloj_khz,
                hpd: camino.hpd,
                bits: 8,
            };
            self.ordenes.borrow_mut().codificador(self.mmio, &codificador, accion_dig::VIDEO_APAGAR, 0)?;
            // El monitor puede no estar ya: que no conteste no detiene el apagado.
            if let Some(mut aux) = enlazado.aux() {
                let _ = enlace::dormir(&mut aux);
                let _ = canal_aux::escribir(&mut aux, 0x102, &[0]);
            }
        }
        self.ordenes.borrow_mut().transmisor(self.mmio, &hecha.phy, accion_tx::APAGAR, 0)?;
        if camino.tipo == TipoConector::Edp {
            self.energia_del_panel(camino, false)?;
        }
        Ok(())
    }

    pub fn luz_del_panel(&self, camino: &Camino, encender: bool) -> Result<(), Fallo> {
        let dig = dig_de(camino).unwrap_or(0);
        let phy = self.phy(camino, dig, modo_senal::DP, 0, 0xff);
        let accion = if encender { accion_tx::LUZ_ENCENDER } else { accion_tx::LUZ_APAGAR };
        self.ordenes.borrow_mut().transmisor(self.mmio, &phy, accion, 0)
    }

    /// El nivel de la luz del panel por la gráfica, de 0 a 255.
    pub fn nivel_de_luz(&self) -> u8 {
        (self.mmio.leer(BIOS_SCRATCH_2) >> 8) as u8
    }

    pub fn fijar_nivel_de_luz(&self, camino: &Camino, nivel: u8) -> Result<(), Fallo> {
        if !self.relojes.brillo_por_grafica {
            return Err(Fallo::no_soportado("el brillo de este panel lo gobierna el BIOS"));
        }
        self.mmio.cambiar(BIOS_SCRATCH_2, 0xff00, u32::from(nivel) << 8);
        if nivel == 0 {
            return self.luz_del_panel(camino, false);
        }
        let dig = dig_de(camino).unwrap_or(0);
        let phy = self.phy(camino, dig, modo_senal::DP, 0, 0xff);
        self.ordenes.borrow_mut().transmisor(self.mmio, &phy, accion_tx::LUZ_NIVEL, nivel)?;
        self.luz_del_panel(camino, true)
    }

    /// Qué señal le toca a un conector con lo que hay del otro lado.
    pub fn senal(&self, camino: &Camino, displayport: bool, monitor_hdmi: bool) -> u8 {
        match camino.tipo {
            _ if analogica(camino) => modo_senal::CRT,
            TipoConector::Edp => modo_senal::DP,
            TipoConector::Lvds => modo_senal::LVDS,
            _ if displayport => modo_senal::DP,
            _ if monitor_hdmi => modo_senal::HDMI,
            _ => modo_senal::DVI,
        }
    }

    pub fn nombre_senal(senal: u8) -> String {
        String::from(match senal {
            modo_senal::DP => "DisplayPort",
            modo_senal::LVDS => "LVDS",
            modo_senal::DVI => "DVI",
            modo_senal::HDMI => "HDMI",
            modo_senal::CRT => "VGA",
            _ => "desconocida",
        })
    }
}
