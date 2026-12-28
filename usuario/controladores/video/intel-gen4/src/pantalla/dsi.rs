//! Los paneles MIPI DSI de Valleyview y Cherryview, en modo de video: el PLL
//! propio del DSI (por el bus lateral, puerto CCK), el PHY, el controlador, las
//! órdenes al panel que trae el VBT y los pines que encienden su energía.
//!
//! El puerto A va con la tubería A y el C con la B. Con dos enlaces, los dos
//! puertos cuelgan de la tubería A.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;

use controlador::{Fallo, espera};
use intel_pantalla::mipi::{Elemento, Mipi, formato, secuencia, video};
use controlador::familias::video::tipos::Modo;

use crate::chip::{Chip, Plataforma};
use crate::mmio::Mmio;
use crate::pantalla::dpio::lateral;

const PUERTO_CCK: u32 = 0x14;
const PUERTO_FLIS: u32 = 0x1b;
const PUERTO_GPIO_N: u32 = 0x13;
const PUERTO_GPIO_E: u32 = 0xa8;
const PUERTO_GPIO_SW: u32 = 0xb2;
const PUERTO_GPIO_SE: u32 = 0x48;
const LEER_CR: u32 = 0x06;
const ESCRIBIR_CR: u32 = 0x07;

const PLL_CONTROL: u32 = 0x48;
const PLL_DIVISOR: u32 = 0x4c;
const PLL_VCO: u32 = 1 << 31;
const PLL_REGULADOR_CERRADO: u32 = 1 << 30;
const PLL_RELOJ_A: u32 = 1 << 8;
const PLL_RELOJ_C: u32 = 1 << 7;
const PLL_ENGANCHADO: u32 = 1;

/// El registro del puerto, en el bloque de la pantalla, por puerto (A, C).
const PUERTO_CTL: [usize; 2] = [0x6_1190, 0x6_1700];
const PUERTO_ENCENDIDO: u32 = 1 << 31;
const DOS_ENLACES_ALTERNOS: u32 = 1 << 26;
const TRAMADO: u32 = 1 << 25;
const LATCH_DE_SALIDA: u32 = 1 << 17;
const RETENER_LP: u32 = 1 << 16;

// Los registros de cada puerto, desde su base.
const BASE: [usize; 2] = [0xb000, 0xb800];
const DEVICE_READY: usize = 0x00;
const INTR_STAT: usize = 0x04;
const INTR_EN: usize = 0x08;
const DSI_FUNC_PRG: usize = 0x0c;
const HS_TX_TIMEOUT: usize = 0x10;
const LP_RX_TIMEOUT: usize = 0x14;
const TURN_AROUND: usize = 0x18;
const DEVICE_RESET: usize = 0x1c;
const DPI_RESOLUCION: usize = 0x20;
const HSYNC: usize = 0x28;
const HBP: usize = 0x2c;
const HFP: usize = 0x30;
const HACTIVE: usize = 0x34;
const VSYNC: usize = 0x38;
const VBP: usize = 0x3c;
const VFP: usize = 0x40;
const HIGH_LOW_SWITCH: usize = 0x44;
const DPI_CONTROL: usize = 0x48;
const INIT_COUNT: usize = 0x50;
const FORMATO_DE_VIDEO: usize = 0x58;
const EOT_DISABLE: usize = 0x5c;
const LP_BYTECLK: usize = 0x60;
const LP_DATOS: usize = 0x64;
const HS_DATOS: usize = 0x68;
const LP_CTRL: usize = 0x6c;
const HS_CTRL: usize = 0x70;
const ESTADO_COLAS: usize = 0x74;
const DPHY_PARAM: usize = 0x80;
const DBI_BW: usize = 0x84;
const CAMBIO_DE_RELOJ: usize = 0x88;
const MIPI_CTRL: usize = 0x104;

const LISTO: u32 = 1;
const ULPS_ENTRAR: u32 = 2 << 1;
const ULPS_SALIR: u32 = 1 << 1;
const PAQUETE_ESPECIAL_ENVIADO: u32 = 1 << 30;
const COLAS_VACIAS: u32 = 1 << 26 | 1 << 18 | 1 << 10 | 1 << 2;
const ENCENDER_VIDEO: u32 = 1 << 1;
const APAGAR_VIDEO: u32 = 1;
const EN_LP: u32 = 1 << 6;

const DSPCLK_GATE_D: usize = 0x6200;
const SIN_APAGAR_DPO: u32 = 1 << 11;
const CHICKEN_3: usize = 0x7_040c;

/// La semilla que pide el registro para cada multiplicador M del PLL, desde 62.
const SEMILLAS: [u32; 39] = [
    426, 469, 234, 373, 442, 221, 110, 311, 411, 461, 486, 243, 377, 188, 350, 175, 343, 427, 213, 106, 53, 282, 397,
    454, 227, 113, 56, 284, 142, 71, 35, 273, 136, 324, 418, 465, 488, 500, 506,
];

/// Los doce pines que las secuencias de un Valleyview pueden mover.
const PINES_VLV: [u32; 12] =
    [0x4130, 0x4120, 0x4110, 0x4140, 0x4150, 0x4160, 0x4180, 0x4190, 0x4170, 0x4100, 0x40e0, 0x40f0];
/// El de la luz y el de la energía del panel cuando van por el procesador.
const PIN_LUZ: u8 = 10;
const PIN_ENERGIA: u8 = 11;

/// Pasos de las secuencias que no se dan, como bits de `PanelDsi::omitidos`.
const OMITIDO_BUS: u8 = 1;
const OMITIDO_PIN: u8 = 2;
const OMITIDO_PMIC: u8 = 4;

/// El registro del puerto DSI de una letra (0 = A, 2 = C).
pub fn puerto(letra: u8) -> usize {
    PUERTO_CTL[usize::from(letra == 2)]
}

/// Todo lo que depende del modo.
struct Calculo {
    pll_control: u32,
    pll_divisor: u32,
    /// Cien veces cuánto más rápido que la imagen va el enlace en ráfagas.
    proporcion: u32,
    dphy: u32,
    lp_byteclk: u32,
    hs_lp: u32,
    reloj_lp_hs: u32,
    reloj_hs_lp: u32,
}

pub struct PanelDsi {
    mipi: Mipi,
    /// 0 el puerto A, 1 el C.
    principal: usize,
    omitidos: Cell<u8>,
    /// Lo último que un paquete o un comando dejó sin hacer.
    aviso: Cell<Option<&'static str>>,
    brillo: Cell<u16>,
}

fn arriba(a: u64, b: u64) -> u64 {
    a.div_ceil(b.max(1))
}

impl PanelDsi {
    /// `letra`: 0 el puerto A, 2 el C.
    pub fn nuevo(mipi: Mipi, letra: u8) -> PanelDsi {
        PanelDsi {
            mipi,
            principal: usize::from(letra == 2),
            omitidos: Cell::new(0),
            aviso: Cell::new(None),
            brillo: Cell::new(u16::MAX),
        }
    }

    fn doble(&self) -> bool {
        self.mipi.configuracion.doble_enlace != 0
    }

    fn puertos(&self) -> &'static [usize] {
        match (self.doble(), self.principal) {
            (true, _) => &[0, 1],
            (false, 0) => &[0],
            _ => &[1],
        }
    }

    pub fn tuberia(&self) -> usize {
        if self.doble() { 0 } else { self.principal }
    }

    /// Los bits por píxel que salen de la tubería.
    pub fn bpp(&self) -> u32 {
        if self.mipi.configuracion.formato == formato::RGB888 { 24 } else { 18 }
    }

    /// Los que ocupa cada píxel en el enlace.
    fn bits_en_enlace(&self) -> u32 {
        match self.mipi.configuracion.formato {
            formato::RGB565 => 16,
            formato::RGB666_APRETADO => 18,
            _ => 24,
        }
    }

    pub fn brillo_por_dcs(&self) -> bool {
        self.mipi.luz_dcs
    }

    pub fn informe(&self) -> String {
        let c = &self.mipi.configuracion;
        let mut s = format!(
            "DSI: {} carriles, formato {}, modo de video {}{}, secuencias v{}",
            c.carriles,
            c.formato,
            c.modo_video,
            if self.doble() { ", dos enlaces" } else { "" },
            self.mipi.version
        );
        let o = self.omitidos.get();
        for (bit, que) in [(OMITIDO_BUS, "I²C o SPI"), (OMITIDO_PIN, "un pin desconocido"), (OMITIDO_PMIC, "el PMIC")] {
            if o & bit != 0 {
                s.push_str(&format!("; hay pasos por {} que no se dan", que));
            }
        }
        if let Some(a) = self.aviso.get() {
            s.push_str(&format!("; {}", a));
        }
        s
    }

    /// Los divisores del PLL y los tiempos del PHY para un modo. Falla si el
    /// panel o el modo piden algo que este controlador no hace.
    fn calcular(&self, chip: &Chip, modo: &Modo) -> Result<Calculo, Fallo> {
        let c = &self.mipi.configuracion;
        if c.de_ordenes {
            return Err(Fallo::no_soportado("un panel DSI en modo de órdenes (solo modo de video)"));
        }
        if !(formato::RGB565..=formato::RGB888).contains(&c.formato)
            || !matches!(c.modo_video, video::RAFAGA_NO_CON_PULSOS | video::RAFAGA_NO_CON_EVENTOS | video::RAFAGA)
            || c.doble_enlace > 2
        {
            return Err(Fallo::protocolo(&format!(
                "panel DSI con formato {}, modo de video {} y enlace {} en el VBT",
                c.formato, c.modo_video, c.doble_enlace
            )));
        }
        let bpp = u64::from(self.bits_en_enlace());
        let carriles = u64::from(c.carriles);
        let mut pixel = u64::from(modo.reloj_khz);
        if self.doble() {
            pixel /= 2;
            // Por mitades, los píxeles repetidos de la costura también viajan.
            if c.doble_enlace == 1 {
                pixel += arriba(u64::from(modo.v_total) * u64::from(c.solape) * 60, 1000);
            }
        }
        let mut proporcion = 100;
        if c.modo_video == video::RAFAGA {
            let justo = pixel * bpp / carriles;
            let mut destino = u64::from(c.rafaga_khz);
            // El VBT a veces redondea hacia abajo.
            if destino < justo && (justo - destino + justo + destino) * 100 / (justo + destino).max(1) < 105 {
                destino = justo;
            }
            if destino < justo || destino == 0 || justo == 0 {
                return Err(Fallo::protocolo(&format!(
                    "el VBT pide ráfagas a {} kHz y el modo necesita {}",
                    c.rafaga_khz, justo
                )));
            }
            proporcion = arriba(destino * 100, justo);
            pixel = arriba(pixel * proporcion, 100);
        }

        // El PLL: dsi = m * referencia / (p * n).
        let objetivo = (pixel * bpp + carriles / 2) / carriles;
        if !(300_000..=1_150_000).contains(&objetivo) {
            return Err(Fallo::no_soportado(&format!("un enlace DSI a {} kHz (de 300 a 1150 MHz)", objetivo)));
        }
        let chv = chip.plataforma == Plataforma::Cherryview;
        let (referencia, n, m_min, m_max) = if chv { (100_000u64, 4u64, 70u64, 96u64) } else { (25_000, 1, 62, 92) };
        let (mut m, mut p, mut error) = (m_min, 2u64, u64::MAX);
        for x in m_min..=m_max {
            for y in 2..=6u64 {
                let d = (x * referencia / (y * n)).abs_diff(objetivo);
                if d < error {
                    (m, p, error) = (x, y, d);
                }
            }
        }
        let mut pll_control = PLL_VCO | 1 << (17 + p - 2);
        for &puerto in self.puertos() {
            pll_control |= if puerto == 0 { PLL_RELOJ_A } else { PLL_RELOJ_C };
        }
        let semilla = SEMILLAS
            .get((m - 62) as usize)
            .copied()
            .ok_or_else(|| Fallo::protocolo("multiplicador del PLL DSI fuera de la tabla"))?;
        // El registro lleva el logaritmo en base 2 de N.
        let pll_divisor = u32::from(n == 4) * 2 << 16 | semilla;

        // Los tiempos del PHY, en periodos de reloj DDR (2 UI).
        let bitrate = (pixel * bpp / carriles).max(1);
        const NS_KHZ: u64 = 1_000_000;
        let tlpx: u64 = match c.divisor_escape {
            1 => 100,
            2 => 200,
            _ => 50,
        };
        let cuentas = |ns: u64| arriba(ns * bitrate, NS_KHZ * 2);
        let ths_prepare = u64::from(c.ths_prepare.max(c.tclk_prepare));
        let prepare = cuentas(ths_prepare).min(0x3f);
        let mut salida_cero = cuentas(u64::from(c.ths_prepare_hszero).saturating_sub(ths_prepare));
        if salida_cero < 55 * bitrate / NS_KHZ && (55 * bitrate) % NS_KHZ != 0 {
            salida_cero += 1;
        }
        let salida_cero = salida_cero.min(0x3f);
        let reloj_cero = cuentas(u64::from(c.tclk_prepare_clkzero).saturating_sub(ths_prepare)).min(0xff);
        let cola = cuentas(u64::from(c.tclk_trail.max(c.ths_trail))).min(0x1f);
        let sobrante = match c.carriles {
            1 | 2 => 2,
            3 => 4,
            _ => 3,
        };
        let tlpx_ui = arriba(tlpx * bitrate, NS_KHZ);
        let lp_hs = arriba(4 * tlpx_ui + prepare * 2 + salida_cero * 2 + 10, 8);
        let hs_lp = arriba(u64::from(c.ths_trail) + 2 * tlpx_ui, 8);
        Ok(Calculo {
            pll_control,
            pll_divisor,
            proporcion: proporcion as u32,
            dphy: (salida_cero << 24 | cola << 16 | reloj_cero << 8 | prepare) as u32,
            lp_byteclk: arriba(tlpx * bitrate, 8 * NS_KHZ) as u32,
            hs_lp: (lp_hs.max(hs_lp) + sobrante) as u32,
            reloj_lp_hs: (arriba(4 * tlpx_ui + prepare * 2 + reloj_cero * 2, 8) + sobrante) as u32,
            reloj_hs_lp: (arriba(2 * tlpx_ui + cola * 2 + 8, 8) + sobrante) as u32,
        })
    }

    pub fn comprobar(&self, chip: &Chip, modo: &Modo) -> Result<(), Fallo> {
        self.calcular(chip, modo).map(|_| ())
    }

    // --- Bus lateral ------------------------------------------------------------------------

    fn cck(&self, regs: &Mmio, reg: u32) -> Result<u32, Fallo> {
        lateral(regs, PUERTO_CCK, LEER_CR, reg, 0)
    }

    fn fijar_cck(&self, regs: &Mmio, reg: u32, v: u32) -> Result<(), Fallo> {
        lateral(regs, PUERTO_CCK, ESCRIBIR_CR, reg, v).map(|_| ())
    }

    fn encender_pll(&self, regs: &Mmio, c: &Calculo) -> Result<(), Fallo> {
        self.fijar_cck(regs, PLL_CONTROL, 0)?;
        self.fijar_cck(regs, PLL_DIVISOR, c.pll_divisor)?;
        self.fijar_cck(regs, PLL_CONTROL, c.pll_control & !PLL_VCO)?;
        espera::pausa_us(10);
        self.fijar_cck(regs, PLL_CONTROL, c.pll_control)?;
        let listo = espera::hasta(20_000, || self.cck(regs, PLL_CONTROL).is_ok_and(|v| v & PLL_ENGANCHADO != 0));
        if !listo {
            return Err(Fallo::protocolo(&format!(
                "el PLL del DSI no engancha (control {:#010x}, divisor {:#010x})",
                c.pll_control, c.pll_divisor
            )));
        }
        Ok(())
    }

    fn apagar_pll(&self, regs: &Mmio) -> Result<(), Fallo> {
        let v = self.cck(regs, PLL_CONTROL)?;
        self.fijar_cck(regs, PLL_CONTROL, v & !PLL_VCO | PLL_REGULADOR_CERRADO)
    }

    /// La tubería que alimenta el panel, si está encendido. Los registros del
    /// controlador no contestan con el PLL apagado: se mira primero.
    pub fn encendido(&self, regs: &Mmio) -> Option<usize> {
        if !self.cck(regs, PLL_CONTROL).is_ok_and(|v| v & PLL_VCO != 0) {
            return None;
        }
        let v = regs.leer(PUERTO_CTL[self.principal]);
        if v & PUERTO_ENCENDIDO == 0 {
            return None;
        }
        // Con dos enlaces, 2 en la configuración de carriles es la tubería B.
        Some(if self.doble() { usize::from(regs.leer(PUERTO_CTL[0]) & 3 == 2) } else { self.principal })
    }

    // --- Pines y secuencias ------------------------------------------------------------------

    fn pin(&self, chip: &Chip, regs: &Mmio, fuente: u8, numero: u8, alto: bool) -> Result<(), Fallo> {
        let alto = u32::from(alto);
        if chip.plataforma != Plataforma::Cherryview {
            // Desde la versión 3 todos son del norte; antes la fuente lo dice.
            let Some(&base) = PINES_VLV.get(usize::from(numero)).filter(|_| self.mipi.version >= 3 || fuente == 0) else {
                self.omitidos.set(self.omitidos.get() | OMITIDO_PIN);
                return Ok(());
            };
            lateral(regs, PUERTO_GPIO_N, ESCRIBIR_CR, base, 0x2000_cc00)?;
            return lateral(regs, PUERTO_GPIO_N, ESCRIBIR_CR, base + 8, 4 | alto).map(|_| ());
        }
        let (puerto, i) = match numero {
            _ if self.mipi.version < 3 => {
                if fuente != 0 || numero >= 73 {
                    self.omitidos.set(self.omitidos.get() | OMITIDO_PIN);
                    return Ok(());
                }
                (PUERTO_GPIO_N, numero)
            }
            198.. => (PUERTO_GPIO_SE, numero - 198),
            100.. => (PUERTO_GPIO_SW, numero - 100),
            73.. => (PUERTO_GPIO_E, numero - 73),
            _ => (PUERTO_GPIO_N, numero),
        };
        let (familia, pin) = (u32::from(i / 15), u32::from(i % 15));
        let cfg0 = 0x4400 + familia * 0x400 + pin * 8;
        lateral(regs, puerto, ESCRIBIR_CR, cfg0 + 4, 0)?;
        lateral(regs, puerto, ESCRIBIR_CR, cfg0, 1 << 8 | alto << 1).map(|_| ())
    }

    fn secuencia(&self, chip: &Chip, regs: &Mmio, n: usize) -> Result<(), Fallo> {
        let pines = chip.plataforma != Plataforma::Cherryview && self.mipi.configuracion.pines_del_procesador;
        // Las placas que no lo ponen en sus secuencias: la energía y la luz
        // del panel van por dos pines fijos.
        if pines && n == secuencia::ENCENDER {
            self.pin(chip, regs, 0, PIN_ENERGIA, true)?;
        }
        if pines && n == secuencia::LUZ_SI {
            self.pin(chip, regs, 0, PIN_LUZ, true)?;
        }
        for paso in self.mipi.pasos(n) {
            match paso {
                Elemento::Paquete { segundo_puerto, canal, rapido, tipo, datos } => {
                    let puerto = if self.doble() { usize::from(*segundo_puerto) } else { self.principal };
                    self.orden(regs, puerto, *canal, *rapido, *tipo, datos)?;
                }
                Elemento::Espera(us) => espera::pausa_us(u64::from((*us).min(2_000_000))),
                Elemento::Gpio { fuente, numero, alto } => self.pin(chip, regs, *fuente, *numero, *alto)?,
                Elemento::Otro(op) => {
                    let bit = if *op == 6 { OMITIDO_PMIC } else { OMITIDO_BUS };
                    self.omitidos.set(self.omitidos.get() | bit);
                }
            }
        }
        if pines && n == secuencia::APAGAR {
            self.pin(chip, regs, 0, PIN_ENERGIA, false)?;
        }
        if pines && n == secuencia::LUZ_NO {
            self.pin(chip, regs, 0, PIN_LUZ, false)?;
        }
        Ok(())
    }

    /// Un paquete como lo dice el VBT: el tipo decide cuántos bytes son.
    fn orden(&self, regs: &Mmio, puerto: usize, canal: u8, rapido: bool, tipo: u8, datos: &[u8]) -> Result<(), Fallo> {
        let largo = datos.len();
        // Las escrituras genéricas y las DCS cambian de tipo según el largo.
        let (tipo, cuantos) = match tipo {
            0x03 => (0x03, 0),
            0x13 => (0x13, 1),
            0x23 => (0x23, 2),
            0x29 => match largo {
                0 => (0x03, 0),
                1 => (0x13, 1),
                2 => (0x23, 2),
                n => (0x29, n),
            },
            0x05 => (0x05, 1),
            0x15 => (0x15, 2),
            0x39 => match largo {
                1 => (0x05, 1),
                2 => (0x15, 2),
                n => (0x39, n),
            },
            // Las lecturas de las secuencias no cambian nada.
            _ => return Ok(()),
        };
        let Some(cuerpo) = datos.get(..cuantos) else {
            return Err(Fallo::protocolo("VBT: un paquete DSI más corto que su tipo"));
        };
        self.paquete(regs, puerto, canal, rapido, tipo, cuerpo)
    }

    fn paquete(&self, regs: &Mmio, puerto: usize, canal: u8, rapido: bool, tipo: u8, cuerpo: &[u8]) -> Result<(), Fallo> {
        let base = BASE[puerto.min(1)];
        let (reg_datos, reg_ctrl, datos_llena, ctrl_llena) = if rapido {
            (base + HS_DATOS, base + HS_CTRL, 1u32, 1u32 << 16)
        } else {
            (base + LP_DATOS, base + LP_CTRL, 1 << 8, 1 << 24)
        };
        let largo = matches!(tipo, 0x29 | 0x39);
        let [b1, b2] = if largo {
            (cuerpo.len().min(usize::from(u16::MAX)) as u16).to_le_bytes()
        } else {
            [cuerpo.first().copied().unwrap_or(0), cuerpo.get(1).copied().unwrap_or(0)]
        };
        if largo {
            regs.esperar("sitio en la cola de datos del DSI", base + ESTADO_COLAS, datos_llena, 0, 50_000)?;
            for trozo in cuerpo.chunks(4) {
                let mut v = [0u8; 4];
                v[..trozo.len()].copy_from_slice(trozo);
                regs.escribir(reg_datos, u32::from_le_bytes(v));
            }
        }
        regs.esperar("sitio en la cola de órdenes del DSI", base + ESTADO_COLAS, ctrl_llena, 0, 50_000)?;
        let cabecera = u32::from((canal & 3) << 6 | (tipo & 0x3f));
        regs.escribir(reg_ctrl, u32::from(b2) << 16 | u32::from(b1) << 8 | cabecera);
        self.vaciar_colas(regs, puerto)
    }

    fn vaciar_colas(&self, regs: &Mmio, puerto: usize) -> Result<(), Fallo> {
        let reg = BASE[puerto.min(1)] + ESTADO_COLAS;
        regs.esperar("que salgan las órdenes del DSI", reg, COLAS_VACIAS, COLAS_VACIAS, 100_000)
    }

    /// Un comando especial del modo de video, en baja velocidad.
    fn especial(&self, regs: &Mmio, comando: u32) {
        for &p in self.puertos() {
            let base = BASE[p];
            regs.escribir(base + INTR_STAT, PAQUETE_ESPECIAL_ENVIADO);
            regs.escribir(base + DPI_CONTROL, comando | EN_LP);
            let enviado = PAQUETE_ESPECIAL_ENVIADO;
            if regs.esperar("el comando de video del DSI", base + INTR_STAT, enviado, enviado, 100_000).is_err() {
                self.aviso.set(Some("un comando de video no salió"));
            }
        }
    }

    // --- Encender ------------------------------------------------------------------------------

    fn preparar(&self, regs: &Mmio, modo: &Modo, c: &Calculo) {
        let cfg = &self.mipi.configuracion;
        let bpp = u64::from(self.bits_en_enlace());
        let carriles = u64::from(cfg.carriles);
        let en_bytes = |px: u64| arriba(arriba(px * bpp * u64::from(c.proporcion), 800), carriles) as u32;
        let mut activo = u64::from(modo.ancho);
        let mut frente = u64::from(modo.h_sinc_inicio.saturating_sub(modo.ancho));
        let mut pulso = u64::from(modo.h_sinc_fin.saturating_sub(modo.h_sinc_inicio));
        let mut atras = u64::from(modo.h_total.saturating_sub(modo.h_sinc_fin));
        if self.doble() {
            activo /= 2;
            if cfg.doble_enlace == 1 {
                activo += u64::from(cfg.solape);
            }
            (frente, pulso, atras) = (frente / 2, pulso / 2, atras / 2);
        }
        let color = match cfg.formato {
            formato::RGB565 => 1u32,
            formato::RGB666_APRETADO => 2,
            formato::RGB666 => 3,
            _ => 4,
        };
        let cuadro = u64::from(modo.h_total) * if cfg.modo_video == video::RAFAGA { 1 } else { u64::from(modo.v_total) };
        for &p in self.puertos() {
            let base = BASE[p];
            let reg = |r: usize, v: u32| regs.escribir(base + r, v);
            // El divisor del reloj lento es del puerto A y lo comparten; las
            // lecturas van con prioridad alta.
            regs.cambiar(BASE[0] + MIPI_CTRL, 3 << 5, 0);
            regs.cambiar(base + MIPI_CTRL, 3 << 3, 3 << 3);
            reg(INTR_STAT, u32::MAX);
            reg(INTR_EN, u32::MAX);
            reg(DPHY_PARAM, c.dphy);
            reg(DPI_RESOLUCION, modo.alto << 16 | activo as u32);
            reg(HACTIVE, en_bytes(activo));
            reg(HFP, en_bytes(frente));
            reg(HSYNC, en_bytes(pulso));
            reg(HBP, en_bytes(atras));
            reg(VFP, modo.v_sinc_inicio.saturating_sub(modo.alto));
            reg(VSYNC, modo.v_sinc_fin.saturating_sub(modo.v_sinc_inicio));
            reg(VBP, modo.v_total.saturating_sub(modo.v_sinc_fin));
            reg(DSI_FUNC_PRG, u32::from(cfg.carriles) | color << 7);
            reg(HS_TX_TIMEOUT, en_bytes(cuadro).saturating_add(1));
            reg(LP_RX_TIMEOUT, cfg.tope_recepcion);
            reg(TURN_AROUND, cfg.tope_vuelta);
            reg(DEVICE_RESET, cfg.tiempo_reinicio);
            reg(EOT_DISABLE, u32::from(cfg.sin_eot) | u32::from(cfg.parar_reloj) << 1);
            reg(INIT_COUNT, cfg.cuenta_inicial);
            reg(HIGH_LOW_SWITCH, c.hs_lp);
            reg(LP_BYTECLK, c.lp_byteclk);
            reg(DBI_BW, cfg.ancho_dbi);
            reg(CAMBIO_DE_RELOJ, c.reloj_lp_hs << 16 | c.reloj_hs_lp);
            // Sin BTA si el panel lo pide, con el generador de tiempos y con
            // resoluciones que no sean múltiplo de 64.
            let bta = u32::from(cfg.bta) << 3;
            reg(FORMATO_DE_VIDEO, bta | 1 << 2 | 1 << 4 | u32::from(cfg.modo_video));
        }
    }

    /// Lleva las líneas a LP-11.
    fn dejar_listo(&self, regs: &Mmio) -> Result<(), Fallo> {
        let flis = |r: u32, v: u32| lateral(regs, PUERTO_FLIS, ESCRIBIR_CR, r, v).map(|_| ());
        // Impedancia de salida y reinicio de la referencia, tras cortar energía.
        flis(0x04, 0x0004)?;
        flis(0x08, 0x0001)?;
        flis(0x0f, 0x0005)?;
        flis(0x0f, 0x0025)?;
        espera::pausa_us(150);
        flis(0x0f, 0)?;
        flis(0x08, 0)?;
        for &p in self.puertos() {
            let reg = BASE[p] + DEVICE_READY;
            regs.escribir(reg, ULPS_ENTRAR);
            espera::pausa_us(2500);
            // El bit de retención está en el puerto A para los dos.
            regs.cambiar(PUERTO_CTL[0], 0, RETENER_LP);
            espera::pausa_us(1000);
            regs.escribir(reg, ULPS_SALIR);
            espera::pausa_us(2500);
            regs.escribir(reg, LISTO);
            espera::pausa_us(2500);
        }
        Ok(())
    }

    fn encender_puertos(&self, regs: &Mmio, t: usize) {
        let cfg = &self.mipi.configuracion;
        if cfg.doble_enlace == 1 {
            regs.cambiar(CHICKEN_3, 3 << 30, u32::from(cfg.solape.min(3)) << 30);
        }
        for &p in self.puertos() {
            let mut v = regs.leer(PUERTO_CTL[p]) & !(3 | DOS_ENLACES_ALTERNOS);
            if self.doble() {
                v |= if cfg.doble_enlace == 2 { DOS_ENLACES_ALTERNOS } else { 0 };
                v |= if t == 1 { 2 } else { 1 };
            }
            if self.bpp() != 24 {
                v |= TRAMADO;
            }
            regs.escribir(PUERTO_CTL[p], v | PUERTO_ENCENDIDO);
            regs.asentar(PUERTO_CTL[p]);
        }
    }

    /// Todo lo que va antes de encender la tubería `t`.
    pub fn encender(&self, chip: &Chip, regs: &Mmio, t: usize, modo: &Modo) -> Result<(), Fallo> {
        let c = self.calcular(chip, modo)?;
        self.apagar_pll(regs)?;
        self.encender_pll(regs, &c)?;
        // Sin esto la tubería puede quedarse parada.
        regs.cambiar(DSPCLK_GATE_D, 0, SIN_APAGAR_DPO);
        self.preparar(regs, modo, &c);
        self.secuencia(chip, regs, secuencia::ENCENDER)?;
        espera::pausa_ms(u64::from(self.mipi.retardos.encendido));
        self.secuencia(chip, regs, secuencia::QUITAR_REINICIO)?;
        self.dejar_listo(regs)?;
        self.secuencia(chip, regs, secuencia::INICIAL)?;
        espera::pausa_ms(20);
        self.especial(regs, ENCENDER_VIDEO);
        espera::pausa_ms(100);
        self.secuencia(chip, regs, secuencia::MOSTRAR)?;
        self.encender_puertos(regs, t);
        Ok(())
    }

    // --- Luz -----------------------------------------------------------------------------------

    fn dcs(&self, regs: &Mmio, comando: u8, valor: u8) -> Result<(), Fallo> {
        let puertos = self.mipi.configuracion.puertos_luz;
        for &p in self.puertos() {
            if puertos & (1 << (p * 2)) != 0 {
                self.paquete(regs, p, 0, true, 0x15, &[comando, valor])?;
            }
        }
        Ok(())
    }

    fn nivel(brillo: u16) -> u8 {
        (brillo >> 8) as u8
    }

    pub fn encender_luz(&self, chip: &Chip, regs: &Mmio) -> Result<(), Fallo> {
        espera::pausa_ms(u64::from(self.mipi.retardos.luz_encender));
        if self.mipi.luz_dcs {
            // Control de la pantalla: luz encendida, con atenuación y ajuste.
            self.dcs(regs, 0x53, 1 << 5 | 1 << 3 | 1 << 2)?;
            self.dcs(regs, 0x51, Self::nivel(self.brillo.get()))?;
        }
        self.secuencia(chip, regs, secuencia::LUZ_SI)
    }

    /// Solo con el panel encendido.
    pub fn fijar_brillo(&self, regs: &Mmio, brillo: u16) -> Result<(), Fallo> {
        if !self.mipi.luz_dcs {
            return Err(Fallo::no_soportado("el brillo de un panel DSI con la luz fuera de la gráfica (PMIC o PWM aparte)"));
        }
        self.brillo.set(brillo);
        self.dcs(regs, 0x51, Self::nivel(brillo))
    }

    pub fn leer_brillo(&self) -> Result<u16, Fallo> {
        if !self.mipi.luz_dcs {
            return Err(Fallo::no_soportado("el brillo de un panel DSI con la luz fuera de la gráfica (PMIC o PWM aparte)"));
        }
        Ok(self.brillo.get())
    }

    // --- Apagar --------------------------------------------------------------------------------

    /// Lo que va antes de parar la tubería.
    pub fn apagar_antes(&self, chip: &Chip, regs: &Mmio) -> Result<(), Fallo> {
        if self.encendido(regs).is_none() {
            return Ok(());
        }
        self.secuencia(chip, regs, secuencia::LUZ_NO)?;
        if self.mipi.luz_dcs {
            self.dcs(regs, 0x51, 0)?;
            self.dcs(regs, 0x53, 0)?;
        }
        espera::pausa_ms(u64::from(self.mipi.retardos.luz_apagar));
        self.especial(regs, APAGAR_VIDEO);
        espera::pausa_ms(10);
        Ok(())
    }

    /// Lo que va con la tubería ya parada.
    pub fn apagar_despues(&self, chip: &Chip, regs: &Mmio) -> Result<(), Fallo> {
        // Sin PLL no hay nada encendido y sus registros no contestan.
        if !self.cck(regs, PLL_CONTROL).is_ok_and(|v| v & PLL_VCO != 0) {
            return Ok(());
        }
        let mut fallos: Vec<String> = Vec::new();
        for &p in self.puertos() {
            if let Err(f) = self.vaciar_colas(regs, p) {
                fallos.push(f.texto);
            }
            regs.cambiar(PUERTO_CTL[p], PUERTO_ENCENDIDO, 0);
            regs.asentar(PUERTO_CTL[p]);
        }
        espera::pausa_us(2000);
        for &p in self.puertos() {
            let base = BASE[p];
            regs.escribir(base + DEVICE_READY, 0);
            let divisor = u32::from(self.mipi.configuracion.divisor_escape);
            regs.cambiar(base + MIPI_CTRL, 3 << 5, divisor << 5);
            regs.escribir(base + EOT_DISABLE, 1 << 1);
            regs.cambiar(base + DSI_FUNC_PRG, 0xf << 7, 0);
            regs.escribir(base + DEVICE_READY, LISTO);
        }
        if let Err(f) = self.secuencia(chip, regs, secuencia::OCULTAR) {
            fallos.push(f.texto);
        }
        for &p in self.puertos() {
            let reg = BASE[p] + DEVICE_READY;
            for estado in [ULPS_ENTRAR, ULPS_SALIR, ULPS_ENTRAR] {
                regs.escribir(reg, LISTO | estado);
                espera::pausa_us(2000);
            }
            // Solo el puerto A dice cuándo las líneas bajaron.
            if p == 0 && regs.esperar("que el DSI baje sus líneas", PUERTO_CTL[0], LATCH_DE_SALIDA, 0, 30_000).is_err() {
                self.aviso.set(Some("las líneas del DSI no bajaron al apagar"));
            }
            regs.cambiar(PUERTO_CTL[0], RETENER_LP, 0);
            espera::pausa_us(1000);
            regs.escribir(reg, 0);
            espera::pausa_us(2000);
        }
        self.apagar_pll(regs)?;
        regs.cambiar(DSPCLK_GATE_D, SIN_APAGAR_DPO, 0);
        self.secuencia(chip, regs, secuencia::PONER_REINICIO)?;
        espera::pausa_ms(u64::from(self.mipi.retardos.apagado));
        self.secuencia(chip, regs, secuencia::APAGAR)?;
        // El panel pide un rato sin energía antes de volver a encenderse.
        espera::pausa_ms(u64::from(self.mipi.retardos.ciclo));
        if fallos.is_empty() { Ok(()) } else { Err(Fallo::protocolo(&format!("apagar el DSI: {}", fallos.join("; ")))) }
    }
}
