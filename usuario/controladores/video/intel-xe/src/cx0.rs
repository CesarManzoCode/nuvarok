//! Meteor Lake, Arrow Lake, Lunar Lake, Battlemage y Panther Lake: los PHY C10
//! y C20 (I-090). Se hablan por un bus de mensajes que tiene cada puerto, con el
//! PLL dentro del PHY y la elección del reloj en `PORT_CLOCK_CTL`. Los puertos
//! USB-C se entregan según lo enchufado.

use alloc::format;

use controlador::espera;
use controlador::fallo::Fallo;
use intel_graficas::plataforma::UsbC;
use intel_graficas::salida::{puerto_buf_ctl1, registro_de_puerto};
use intel_graficas::{Chip, Mmio, Plataforma, indice_nivel, pozos};
use pantalla::enlace::{Ajuste, Limites};

use crate::pll_hdmi;
use crate::tablas_cx0::{C10, C10_DP, C10_EDP, C10_HDMI, C20, C20_DP, C20_HDMI, C20_HPD_DP, C20_HPD_EDP, C20_XE3};

const DDI_BUF_CTL: u32 = 0x6_4000;
const VALFREQ: u32 = 0x6_4030;
const PICA_ISR: u32 = 0x16_fe50;
const SDE_ISR: u32 = 0xc_4000;
const TCSS_ESTADO: u32 = 0x16_1500;
const TCSS_BUZON: u32 = 0x16_1300;
const TCSS_BUZON_DATO: u32 = 0x16_1304;
const FIA: [u32; 3] = [0x16_3000, 0x16_e000, 0x16_f000];

// PORT_BUF_CTL1.
const BUF_D2D: u32 = 1 << 29;
const BUF_D2D_ACTIVO: u32 = 1 << 28;
const BUF_SOC_LISTO: u32 = 1 << 24;
const BUF_ANCHO_DATOS: u32 = 3 << 18;
const BUF_DATOS_40: u32 = 2 << 18;
const BUF_GIRADO: u32 = 1 << 16;
const BUF_TBT: u32 = 1 << 11;
const BUF_PHY_TOMADO: u32 = 1 << 6;
const BUF_PEDIR_ENERGIA: u32 = 1 << 5;
const BUF_CON_ENERGIA: u32 = 1 << 4;
const BUF_ANCHO: u32 = 7 << 1;

// PORT_CLOCK_CTL.
const RELOJ_TBT_PEDIDO: u32 = 1 << 19;
const RELOJ_TBT_DADO: u32 = 1 << 18;
const RELOJ_DESTAPAR: u32 = 1 << 10;
const RELOJ_CARRIL1: u32 = 1 << 8;
const RELOJ_SSC: u32 = 3;
const RELOJ_MAXPCLK: u32 = 8;

// El bus de mensajes.
const PENDIENTE: u32 = 1 << 31;
const ESCRIBIR_SIN_CONFIRMAR: u32 = 1 << 27;
const ESCRIBIR: u32 = 2 << 27;
const LEER: u32 = 3 << 27;
const REINICIAR: u32 = 1 << 15;
const RESPUESTA_LISTA: u32 = 1 << 31;
const RESPUESTA_ERROR: u32 = 1 << 15;

/// Máscaras de carril del PHY.
const CARRIL0: u8 = 1;
const CARRIL1: u8 = 2;
const AMBOS: u8 = 3;

/// Estados de energía de un carril.
const P0: u32 = 0;
const P2: u32 = 2;
const P2PG: u32 = 9;
const P4PG: u32 = 0xc;

/// Niveles (amplitud, cursor anterior, cursor posterior) de 8b/10b.
const C10_NIVELES: [[u8; 3]; 10] = [
    [26, 0, 0], [33, 0, 6], [38, 0, 11], [43, 0, 19], [39, 0, 0], [45, 0, 7], [46, 0, 13], [46, 0, 0], [55, 0, 7], [62, 0, 0],
];
const C20_NIVELES: [[u8; 3]; 10] = [
    [20, 0, 0], [24, 0, 4], [30, 0, 9], [34, 0, 14], [29, 0, 0], [34, 0, 5], [38, 0, 10], [36, 0, 0], [40, 0, 6], [48, 0, 0],
];
/// Los preajustes del emisor de 128b/132b en los C20 (0 a 15).
const C20_UHBR: [[u8; 3]; 16] = [
    [48, 0, 0], [43, 0, 5], [40, 0, 8], [37, 0, 11], [33, 0, 15], [46, 2, 0], [42, 2, 4], [38, 2, 8], [35, 2, 11], [33, 2, 13],
    [44, 4, 0], [40, 4, 4], [37, 4, 7], [33, 4, 11], [40, 8, 0], [30, 2, 2],
];
const C10_HDMI_NIVEL: [u8; 3] = [62, 0, 0];
const C20_HDMI_NIVEL: [u8; 3] = [48, 0, 0];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Modo {
    #[default]
    Nada,
    Tbt,
    Alterno,
    /// Un conector soldado a un puerto USB-C.
    Fijo,
}

#[derive(Clone, Copy, Default)]
struct PuertoTc {
    modo: Modo,
    carriles: u8,
    tomado: bool,
}

/// Lo que se le carga al PLL de un PHY.
enum Pll {
    C10 { tx: u8, cmn: u8, pll: [u8; 20] },
    C20 { tx: [u16; 3], cmn: [u16; 4], mpll: [u16; 11], n: usize },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Uso {
    Dp,
    Hdmi,
}

pub struct Cx0 {
    chip: Chip,
    /// Los puertos por debajo de este llevan PHY C10; los demás, C20.
    c10: u8,
    /// El ajuste de transmisión de los C20 en HDMI, que cambia con el chip.
    hdmi_tx: u16,
    paneles: u16,
    /// Los puertos con un enlace 128b/132b, que manda 40 bits al PHY.
    rapidos: u16,
    usb: [PuertoTc; 4],
}

/// El bus de mensajes de un puerto.
struct Bus<'a> {
    m: &'a Mmio,
    mensaje: u32,
    reloj: u32,
    /// Desde la pantalla 30 no hay que reiniciar el bus tras cada orden.
    reiniciar_siempre: bool,
}

impl Bus<'_> {
    fn orden(&self, carril: u8) -> u32 {
        self.mensaje + u32::from(carril >> 1) * 4
    }

    fn limpiar(&self, carril: u8) {
        self.m.cambiar(self.orden(carril) + 8, 0, RESPUESTA_LISTA | RESPUESTA_ERROR);
    }

    fn reiniciar(&self, carril: u8) {
        let r = self.orden(carril);
        self.m.escribir(r, REINICIAR);
        if espera::hasta(1_000, || self.m.leer(r) & REINICIAR == 0) {
            self.limpiar(carril);
        }
    }

    /// La contestación del PHY, del tipo `tipo` (4 lectura, 5 escritura).
    fn contestacion(&self, carril: u8, tipo: u32) -> Option<u32> {
        let r = self.orden(carril) + 8;
        let llego = espera::hasta(1_000, || self.m.leer(r) & RESPUESTA_LISTA != 0);
        let v = self.m.leer(r);
        if !llego || v & RESPUESTA_ERROR != 0 || (v >> 27) & 0xf != tipo {
            self.reiniciar(carril);
            return None;
        }
        Some(v)
    }

    fn libre(&self, carril: u8) -> bool {
        let r = self.orden(carril);
        let libre = espera::hasta(1_000, || self.m.leer(r) & PENDIENTE == 0);
        if !libre {
            self.reiniciar(carril);
        }
        libre
    }

    fn terminar(&self, carril: u8) {
        self.limpiar(carril);
        if self.reiniciar_siempre {
            self.reiniciar(carril);
        }
    }

    fn intentar_escribir(&self, carril: u8, direccion: u16, dato: u8, confirmada: bool) -> bool {
        if !self.libre(carril) {
            return false;
        }
        self.limpiar(carril);
        let tipo = if confirmada { ESCRIBIR } else { ESCRIBIR_SIN_CONFIRMAR };
        self.m.escribir(self.orden(carril), PENDIENTE | tipo | u32::from(dato) << 16 | u32::from(direccion & 0xfff));
        if !self.libre(carril) {
            return false;
        }
        if confirmada {
            if self.contestacion(carril, 5).is_none() {
                return false;
            }
        } else if self.m.leer(self.orden(carril) + 8) & RESPUESTA_ERROR != 0 {
            self.reiniciar(carril);
            return false;
        }
        self.terminar(carril);
        true
    }

    /// Escribe un registro del PHY en un carril (máscara de un solo bit).
    fn escribir(&self, carril: u8, direccion: u16, dato: u8, confirmada: bool) -> Result<(), Fallo> {
        if (0..3).any(|_| self.intentar_escribir(carril, direccion, dato, confirmada)) {
            return Ok(());
        }
        Err(Fallo::protocolo(format!("el PHY no aceptó escribir {direccion:#05x} (carril {})", carril >> 1)))
    }

    fn intentar_leer(&self, carril: u8, direccion: u16) -> Option<u8> {
        if !self.libre(carril) {
            return None;
        }
        self.limpiar(carril);
        self.m.escribir(self.orden(carril), PENDIENTE | LEER | u32::from(direccion & 0xfff));
        let v = self.contestacion(carril, 4)?;
        self.terminar(carril);
        Some((v >> 16) as u8)
    }

    fn leer(&self, carril: u8, direccion: u16) -> Result<u8, Fallo> {
        (0..3)
            .find_map(|_| self.intentar_leer(carril, direccion))
            .ok_or_else(|| Fallo::protocolo(format!("el PHY no contestó al leer {direccion:#05x} (carril {})", carril >> 1)))
    }

    /// Cambia unos bits en cada carril de `mascara`.
    fn cambiar(&self, mascara: u8, direccion: u16, quitar: u8, poner: u8, confirmada: bool) -> Result<(), Fallo> {
        for carril in [CARRIL0, CARRIL1] {
            if mascara & carril != 0 {
                let antes = self.leer(carril, direccion)?;
                let ahora = antes & !quitar | poner;
                if ahora != antes {
                    self.escribir(carril, direccion, ahora, confirmada)?;
                }
            }
        }
        Ok(())
    }

    /// Una palabra de la memoria de un C20, por sus registros de paso.
    fn sram(&self, direccion: u16, dato: u16) -> Result<(), Fallo> {
        let [a1, a0] = direccion.to_be_bytes();
        let [d1, d0] = dato.to_be_bytes();
        self.escribir(CARRIL0, 0xc03, a1, false)?;
        self.escribir(CARRIL0, 0xc02, a0, false)?;
        self.escribir(CARRIL0, 0xc05, d1, false)?;
        self.escribir(CARRIL0, 0xc04, d0, true)
    }

    /// Cambia el estado de energía: `estado` en los carriles de `mascara`.
    fn energia(&self, buf1: u32, mascara: u8, estado: u32) -> Result<(), Fallo> {
        let buf2 = buf1 + 4;
        let nuevo = |carriles: u8, valor: u32| {
            (if carriles & CARRIL0 != 0 { valor << 20 } else { 0 }) | (if carriles & CARRIL1 != 0 { valor << 16 } else { 0 })
        };
        let pedir = |carriles: u8| {
            (if carriles & CARRIL0 != 0 { 1u32 << 25 } else { 0 }) | (if carriles & CARRIL1 != 0 { 1u32 << 24 } else { 0 })
        };
        self.m.cambiar(buf2, nuevo(AMBOS, 0xf), nuevo(mascara, estado));
        for carril in [CARRIL0, CARRIL1] {
            if mascara & carril != 0 {
                self.libre(carril);
            }
        }
        self.m.cambiar(buf2, pedir(AMBOS), pedir(mascara));
        self.m.esperar("el PHY no cambió de estado de energía", buf2, pedir(mascara), 0, 2_000).map(|_| ())
    }

    /// Los C10 toman los cambios entre una llamada y otra.
    fn abrir_c10(&self, mascara: u8) -> Result<(), Fallo> {
        self.cambiar(mascara, 0xc70, 0, 1 << 2, true)
    }

    fn cerrar_c10(&self, mascara: u8, maestro: bool) -> Result<(), Fallo> {
        self.cambiar(mascara, 0xc70, 0, 1 | if maestro { 2 } else { 0 }, true)
    }

    /// Los transmisores de los carriles que no se usan quedan apagados.
    fn transmisores(&self, propios: u8, carriles: u8, girados: bool, alterno: bool, c10: bool) -> Result<(), Fallo> {
        let carriles = carriles.clamp(1, 4);
        let mut apagados = if girados { 0xfu8 >> carriles } else { 0xfu8 << carriles & 0xf };
        if alterno && carriles == 1 {
            apagados = apagados & !3 | 1;
        }
        if c10 {
            self.abrir_c10(propios)?;
        }
        for i in 0..4u8 {
            let carril = if i < 2 { CARRIL0 } else { CARRIL1 };
            if propios & carril == 0 {
                continue;
            }
            let direccion = 0x400 + u16::from(i % 2) * 0x200 + 2;
            let apagar = if apagados & 1 << i != 0 { 1 << 6 } else { 0 };
            self.cambiar(carril, direccion, 1 << 6, apagar, true)?;
        }
        if c10 {
            self.cerrar_c10(propios, false)?;
        }
        Ok(())
    }
}

fn simbolo_khz(khz: u32) -> u32 {
    // En 128b/132b el reloj de símbolo lleva 32 bits, no 10.
    if khz >= 1_000_000 { (khz.saturating_mul(10) + 16) / 32 } else { khz }
}

impl Cx0 {
    pub fn nuevo(chip: Chip, aparato: u16) -> Cx0 {
        use intel_graficas::Familia::*;
        // Wildcat Lake (0xfd8x) lleva dos PHY C10; el resto de Panther Lake, uno.
        let c10 = match chip.familia {
            MeteorLake | ArrowLake | LunarLake => 2,
            PantherLake if aparato & 0xff00 == 0xfd00 => 2,
            PantherLake => 1,
            _ => 0,
        };
        let (mezcla, terminacion) = match (chip.familia, aparato) {
            _ if chip.pantalla >= 20 => (5u16, 4u16),
            (Battlemage, _) => (0, 2),
            // Meteor Lake U y Arrow Lake S.
            (_, 0x7d40 | 0x7d45 | 0x7d67 | 0xb640) => (3, 2),
            _ => (7, 2),
        };
        // Con la calibración del DAC (rango 8) y su derivación.
        let hdmi_tx = mezcla | 8 << 8 | 1 << 12 | terminacion << 13;
        Cx0 { chip, c10, hdmi_tx, paneles: 0, rapidos: 0, usb: [PuertoTc::default(); 4] }
    }

    fn bus<'a>(&self, m: &'a Mmio, puerto: u8) -> Bus<'a> {
        Bus {
            m,
            mensaje: registro_de_puerto(&self.chip, puerto, 0x6_4040, 0x6_4140, 0x16_f240, 0x16_f440),
            reloj: registro_de_puerto(&self.chip, puerto, 0x6_40e0, 0x6_41e0, 0x16_f260, 0x16_f460),
            reiniciar_siempre: self.chip.pantalla < 30,
        }
    }

    /// El tiempo que el bus espera antes de darse por perdido.
    fn preparar_bus(&self, m: &Mmio, puerto: u8) {
        let base = registro_de_puerto(&self.chip, puerto, 0x6_40d8, 0x6_41d8, 0x16_f258, 0x16_f458);
        for carril in 0..2 {
            m.cambiar(base + carril * 4, 0x00ff_ffff, 0xa000);
        }
    }

    fn indice_tc(&self, puerto: u8) -> Option<usize> {
        (!self.chip.discreta && (3..=6).contains(&puerto)).then(|| usize::from(puerto - 3))
    }

    fn tc(&self, puerto: u8) -> PuertoTc {
        self.indice_tc(puerto).and_then(|i| self.usb.get(i).copied()).unwrap_or_default()
    }

    /// Los carriles del PHY que son de la pantalla: con USB-C a medias, el otro
    /// lleva el USB.
    fn propios(&self, puerto: u8) -> u8 {
        let t = self.tc(puerto);
        if t.modo == Modo::Alterno && t.carriles <= 2 { CARRIL0 } else { AMBOS }
    }

    fn es_panel(&self, puerto: u8) -> bool {
        self.paneles & 1 << puerto.min(15) != 0
    }

    fn valores(&self, puerto: u8, khz: u32, uso: Uso) -> Result<Pll, Fallo> {
        let sin_tabla = || Fallo::no_soportado(&format!("un enlace a {khz} kHz en este PHY"));
        let es_c10 = puerto < self.c10;
        match uso {
            Uso::Dp if es_c10 => {
                let tabla = if self.es_panel(puerto) { C10_EDP } else { C10_DP };
                let t = tabla.iter().find(|t| t.0 == khz).ok_or_else(sin_tabla)?;
                Ok(c10(t))
            }
            Uso::Dp => {
                let tabla = match self.chip.pantalla {
                    30.. => C20_XE3,
                    14 if self.chip.discreta && self.es_panel(puerto) => C20_HPD_EDP,
                    14 if self.chip.discreta => C20_HPD_DP,
                    _ => C20_DP,
                };
                tabla.iter().find(|t| t.0 == khz).map(c20).ok_or_else(sin_tabla)
            }
            Uso::Hdmi if es_c10 => {
                if let Some(t) = C10_HDMI.iter().find(|t| t.0.abs_diff(khz) <= 1) {
                    return Ok(c10(t));
                }
                c10_calculado(khz)
            }
            // En las tablas de C20, las de 3 a 12 Gbit/s son de FRL.
            Uso::Hdmi => match C20_HDMI.iter().find(|t| t.0 == khz && matches!(t.0, 27_000 | 74_250 | 148_500 | 594_000)) {
                Some(t) => Ok(c20(t)),
                None => self.c20_calculado(khz),
            },
        }
    }

    fn c20_calculado(&self, khz: u32) -> Result<Pll, Fallo> {
        if !(25_175..=600_000).contains(&khz) {
            return Err(Fallo::no_soportado(&format!("{khz} kHz por HDMI")));
        }
        let datos = u64::from(khz) * 10_000;
        let tx_div = (9_999_999_999 / datos).max(1).ilog2();
        let corrimiento = (4_999_999_999u64 * 256 / datos).max(1).ilog2();
        let vco = (datos << corrimiento) >> 8;
        let multiplicador = (vco << 28) / (38_400_000 >> 4);
        let entero = 2 * (multiplicador >> 32);
        let cociente = (multiplicador >> 16) as u16;
        let resto = multiplicador as u16;
        // Como la referencia: el valor se recorta a 8 bits antes del tope.
        let divisor = u16::from(((vco * 16 + (datos >> 1)) / datos) as u8);
        let banda: u16 = match vco {
            0..=3_000_000_000 => 3,
            3_000_000_001..=3_500_000_000 => 2,
            3_500_000_001..=4_000_000_000 => 1,
            _ => 0,
        };
        let mpll = [
            (tx_div as u16) << 13 | (entero as u16 & 0xfff),
            31 << 10 | 1 << 8 | divisor,
            banda << 14 | 20 << 7 | 6,
            2 << 14 | 30 << 7 | 28,
            0,
            0,
            1 << 13 | 1 << 9,
            0xffff,
            cociente,
            resto,
            1,
        ];
        Ok(Pll::C20 { tx: [0xbe88, self.hdmi_tx, 0], cmn: [0x0500, 0x0005, 0, 0], mpll, n: 11 })
    }

    fn programar_c10(&self, b: &Bus, tx: u8, cmn: u8, pll: &[u8; 20]) -> Result<(), Fallo> {
        b.abrir_c10(AMBOS)?;
        for (i, &v) in pll.iter().enumerate() {
            b.escribir(CARRIL0, 0xc00 + i as u16, v, i % 4 == 0)?;
        }
        b.escribir(CARRIL0, 0xc20, cmn, true)?;
        b.escribir(CARRIL0, 0xc30, tx, true)?;
        b.cambiar(AMBOS, 0xd02, 3, 0, true)?;
        b.cerrar_c10(CARRIL0, true)
    }

    /// El PHY tiene dos juegos (A y B): se carga el que no está en uso y se
    /// cambia a él.
    #[allow(clippy::too_many_arguments)]
    fn programar_c20(&self, b: &Bus, puerto: u8, khz: u32, uso: Uso, tx: &[u16; 3], cmn: &[u16; 4], mpll: &[u16]) -> Result<(), Fallo> {
        let en_uso_a = b.leer(CARRIL0, 0xd00)? & 1 != 0;
        // Un conector fijo puede pasar de HDMI a DisplayPort: se borran las
        // calibraciones del PLL A.
        if self.tc(puerto).modo == Modo::Fijo {
            for i in 0..4 {
                b.sram(0x303d + i, 0)?;
            }
            espera::pausa_us(4_000);
        }
        let nuevo = self.chip.discreta && self.chip.pantalla == 14;
        let (base_tx, base_cmn, base_a, base_b): (u16, u16, u16, u16) = match (nuevo, en_uso_a) {
            (false, true) => (0xcf2e, 0xcdaa, 0xccf0, 0xcb5a),
            (false, false) => (0xcf2a, 0xcda5, 0xcce5, 0xcb4e),
            (true, true) => (0xcf5e, 0xce8e, 0xce58, 0xccc2),
            (true, false) => (0xcf5a, 0xce89, 0xce4d, 0xccb6),
        };
        for (i, &v) in (0u16..).zip(tx) {
            b.sram(base_tx - i, v)?;
        }
        for (i, &v) in (0u16..).zip(cmn) {
            b.sram(base_cmn - i, v)?;
        }
        let base = if tx[0] & 1 << 7 != 0 { base_b } else { base_a };
        for (i, &v) in (0u16..).zip(mpll) {
            b.sram(base - i, v)?;
        }
        // Protocolo, velocidad y ancho.
        let propios = self.propios(puerto);
        let (ancho, serdes) = match uso {
            Uso::Dp => {
                let codigo: u8 = match khz {
                    162_000 => 0,
                    270_000 => 1,
                    540_000 => 2,
                    810_000 => 3,
                    216_000 => 4,
                    243_000 => 5,
                    324_000 => 6,
                    432_000 => 7,
                    1_000_000 => 8,
                    1_350_000 => 9,
                    2_000_000 => 10,
                    648_000 => 11,
                    675_000 => 12,
                    _ => return Err(Fallo::no_soportado(&format!("un enlace a {khz} kHz"))),
                };
                (if khz >= 1_000_000 { 2 } else { 0 }, 1 << 6 | codigo << 1)
            }
            Uso::Hdmi => (0, 0),
        };
        b.cambiar(propios, 0xd02, 3, ancho, true)?;
        b.cambiar(propios, 0xd00, 1 << 7 | 1 << 6 | 0xf << 1, serdes, true)?;
        if uso == Uso::Hdmi {
            b.cambiar(AMBOS, 0xd01, 3, 0, true)?;
        }
        b.cambiar(propios, 0xd00, 1, u8::from(!en_uso_a), true)
    }

    /// El reloj de un túnel Thunderbolt: lo da el controlador Thunderbolt.
    fn reloj_tbt(&self, m: &Mmio, puerto: u8, khz: u32) -> Result<(), Fallo> {
        let elegido: u32 = match khz {
            162_000 => 0xc,
            270_000 => 0xd,
            540_000 => 0xe,
            810_000 => 0xf,
            1_000_000 if self.chip.pantalla >= 30 => 0x18,
            2_000_000 if self.chip.pantalla >= 30 => 0x19,
            _ => return Err(Fallo::no_soportado(&format!("{khz} kHz por Thunderbolt"))),
        };
        let reloj = self.bus(m, puerto).reloj;
        m.cambiar(reloj, self.seleccion() | RELOJ_DESTAPAR, elegido << 12 | RELOJ_DESTAPAR);
        m.cambiar(reloj, 0, RELOJ_TBT_PEDIDO);
        m.esperar("el reloj de Thunderbolt no llegó", reloj, RELOJ_TBT_DADO, RELOJ_TBT_DADO, 100)?;
        m.escribir(VALFREQ + u32::from(puerto) * 0x100, simbolo_khz(khz));
        Ok(())
    }

    /// La máscara del selector de reloj, un bit más ancha desde la pantalla 30.
    fn seleccion(&self) -> u32 {
        if self.chip.pantalla >= 30 { 0x1f << 12 } else { 0xf << 12 }
    }

    fn encender_reloj(&mut self, m: &Mmio, puerto: u8, khz: u32, uso: Uso) -> Result<(), Fallo> {
        let buf1 = puerto_buf_ctl1(&self.chip, puerto);
        let bit = 1 << puerto.min(15);
        if uso == Uso::Dp && khz >= 1_000_000 {
            self.rapidos |= bit;
        } else {
            self.rapidos &= !bit;
        }
        if self.tc(puerto).modo == Modo::Tbt {
            m.cambiar(buf1, 0, BUF_TBT);
            return self.reloj_tbt(m, puerto, khz);
        }
        // Antes de tocar nada, que haya con qué.
        let valores = self.valores(puerto, khz, uso)?;
        let girado = m.leer(DDI_BUF_CTL + u32::from(puerto) * 0x100) & BUF_GIRADO != 0;
        let propios = self.propios(puerto);
        m.cambiar(buf1, BUF_TBT | BUF_GIRADO, if girado { BUF_GIRADO } else { 0 });
        self.preparar_bus(m, puerto);
        let b = self.bus(m, puerto);
        let reloj = b.reloj;
        let mut v = RELOJ_DESTAPAR | RELOJ_MAXPCLK << 12;
        if girado {
            v |= RELOJ_CARRIL1;
        }
        m.cambiar(reloj, RELOJ_CARRIL1 | RELOJ_DESTAPAR | self.seleccion() | RELOJ_SSC, v);

        // El PHY sale de su reinicio con el reloj de referencia en un carril.
        m.esperar("el PHY no salió del reinicio", buf1, BUF_SOC_LISTO, BUF_SOC_LISTO, 100)?;
        let buf2 = buf1 + 4;
        let (reinicio, estado) = if propios == AMBOS { (3u32 << 30, 3u32 << 28) } else { (1 << 31, 1 << 29) };
        m.cambiar(buf2, reinicio, reinicio);
        m.esperar("el carril no entró en reinicio", buf2, estado, estado, 10)?;
        let pedidos = |c: u8| (if c & CARRIL0 != 0 { 1u32 << 29 } else { 0 }) | (if c & CARRIL1 != 0 { 1u32 << 25 } else { 0 });
        let principal = if girado { CARRIL1 } else { CARRIL0 };
        m.cambiar(reloj, pedidos(propios), pedidos(principal));
        m.esperar("el PHY no dio el reloj de referencia", reloj, pedidos(propios) >> 1, pedidos(principal) >> 1, 10)?;
        b.energia(buf1, AMBOS, P2)?;
        // Estados de reposo y de trabajo.
        m.cambiar(buf2, 0xf << 4, P2 << 4);
        m.cambiar(buf1 + 8, 0xf | 0xff << 8, P0);
        m.cambiar(buf2, reinicio, 0);
        m.esperar("el carril no salió del reinicio", buf2, estado, 0, 15_000)?;
        b.energia(buf1, AMBOS, P2)?;

        match &valores {
            Pll::C10 { tx, cmn, pll } => self.programar_c10(&b, *tx, *cmn, pll)?,
            Pll::C20 { tx, cmn, mpll, n } => self.programar_c20(&b, puerto, khz, uso, tx, cmn, mpll.get(..*n).unwrap_or(mpll))?,
        }
        let alterno = self.tc(puerto).modo == Modo::Alterno;
        let carriles = if propios == AMBOS { 4 } else { 2 };
        b.transmisores(propios, carriles, girado, alterno, puerto < self.c10)?;

        m.escribir(VALFREQ + u32::from(puerto) * 0x100, simbolo_khz(khz));
        let enganche = |c: u8| if c == CARRIL1 { 1u32 << 27 } else { 1 << 31 };
        m.cambiar(reloj, enganche(CARRIL0) | enganche(CARRIL1), enganche(principal));
        let dados = (enganche(CARRIL0) | enganche(CARRIL1)) >> 1;
        m.esperar("el PLL del PHY no enganchó", reloj, dados, enganche(principal) >> 1, 3_200)?;
        if uso == Uso::Hdmi && puerto < self.c10 {
            // Sin esta vuelta, los carriles de HDMI salen desparejos en los C10.
            b.energia(buf1, AMBOS, P0)?;
            b.energia(buf1, AMBOS, P2)?;
        }
        Ok(())
    }

    /// Los niveles eléctricos de cada carril.
    fn niveles(&self, m: &Mmio, puerto: u8, khz: u32, uso: Uso, niveles: &[[u8; 3]]) -> Result<(), Fallo> {
        if self.tc(puerto).modo == Modo::Tbt {
            return Ok(());
        }
        let es_c10 = puerto < self.c10;
        let propios = self.propios(puerto);
        self.preparar_bus(m, puerto);
        let b = self.bus(m, puerto);
        if es_c10 {
            b.abrir_c10(propios)?;
            // Refuerzo de tensión y terminación según la señal.
            let rapido = uso == Uso::Dp && !self.es_panel(puerto) && (khz == 540_000 || khz == 810_000);
            let (refuerzo, terminacion): (u8, u8) = match uso {
                Uso::Hdmi => (5, 6),
                Uso::Dp if rapido => (5, 5),
                Uso::Dp => (4, 2),
            };
            b.cambiar(propios, 0xc23, 7 << 5, refuerzo << 5, false)?;
            b.cambiar(propios, 0xc31, 7 << 5, terminacion << 5, true)?;
        }
        for (ln, &[amplitud, antes, despues]) in (0u16..4).zip(niveles) {
            let carril = if ln < 2 { CARRIL0 } else { CARRIL1 };
            if propios & carril == 0 {
                continue;
            }
            let base = 0xd80 + ((ln / 2) ^ (ln % 2)) * 0x10;
            for (i, v) in (0u16..).zip([antes, amplitud, despues]) {
                b.cambiar(carril, base + i, 0x3f, v & 0x3f, true)?;
            }
        }
        // Que valgan los niveles escritos.
        b.cambiar(propios, 0xd71, 0, 1 | 1 << 2, true)?;
        if es_c10 {
            b.cerrar_c10(propios, false)?;
        }
        Ok(())
    }

    fn soltar_tc(&mut self, m: &Mmio, puerto: u8) {
        let Some(i) = self.indice_tc(puerto) else { return };
        if self.usb.get(i).is_some_and(|t| t.tomado) {
            let buf1 = puerto_buf_ctl1(&self.chip, puerto);
            m.cambiar(buf1, BUF_PHY_TOMADO, 0);
            self.pedir_tcss(m, buf1, false);
        }
        if let Some(t) = self.usb.get_mut(i) {
            *t = PuertoTc::default();
        }
    }

    fn pedir_tcss(&self, m: &Mmio, buf1: u32, encender: bool) {
        // Panther Lake: hay que avisar antes al subsistema USB-C por su buzón.
        if self.chip.pantalla == 30 {
            let libre = || espera::hasta(10_000, || m.leer(TCSS_BUZON) & 1 << 31 == 0);
            if libre() {
                m.escribir(TCSS_BUZON_DATO, u32::from(encender));
                m.escribir(TCSS_BUZON, 1 << 31 | 1);
                libre();
            }
        }
        m.cambiar(buf1, BUF_PEDIR_ENERGIA, if encender { BUF_PEDIR_ENERGIA } else { 0 });
    }

    /// Toma el PHY de un puerto USB-C para la pantalla; da sus carriles.
    fn tomar(&self, m: &Mmio, puerto: u8, tc: usize) -> Result<u8, Fallo> {
        pozos::base(m, &self.chip)?;
        let buf1 = puerto_buf_ctl1(&self.chip, puerto);
        let estado = TCSS_ESTADO + tc as u32 * 4;
        self.pedir_tcss(m, buf1, true);
        let listo = m
            .esperar("el PHY del puerto USB-C no quedó listo", estado, 1 << 2, 1 << 2, 500_000)
            .and_then(|_| m.esperar("el puerto USB-C sin energía", buf1, BUF_CON_ENERGIA, BUF_CON_ENERGIA, 5_000));
        if let Err(f) = listo {
            self.pedir_tcss(m, buf1, false);
            return Err(f);
        }
        m.cambiar(buf1, 0, BUF_PHY_TOMADO);
        // La asignación de pines dice cuántos carriles quedan para la pantalla.
        let pines = if self.chip.pantalla >= 20 {
            (m.leer(estado) >> 25) & 0xf
        } else {
            let tc = tc as u32;
            let modular = m.leer(FIA[0] + 0x8a0) & 1 << 4 != 0;
            let (base, lugar) = if modular { (FIA[(tc / 2).min(2) as usize], tc % 2) } else { (FIA[0], tc) };
            (m.leer(base + 0x880) >> (lugar * 4)) & 0xf
        };
        Ok(if pines == 4 { 2 } else { 4 })
    }
}

fn c10(t: &C10) -> Pll {
    let mut pll = t.3;
    // Sin espectro ensanchado, sus registros van en cero.
    for v in pll.iter_mut().skip(4).take(5) {
        *v = 0;
    }
    Pll::C10 { tx: t.1, cmn: t.2, pll }
}

fn c20(t: &C20) -> Pll {
    let mut mpll = [0u16; 11];
    let n = t.3.len().min(11);
    for (d, &o) in mpll.iter_mut().zip(t.3) {
        *d = o;
    }
    Pll::C20 { tx: t.1, cmn: t.2, mpll, n }
}

fn c10_calculado(khz: u32) -> Result<Pll, Fallo> {
    let p = pll_hdmi::calcular(&pll_hdmi::C10, khz, 38_400_000, 0).ok_or_else(|| Fallo::no_soportado(&format!("{khz} kHz por HDMI")))?;
    let [m0, m1, ..] = p.multiplicador.to_le_bytes();
    let [q0, q1, ..] = p.fracn_quot.to_le_bytes();
    let [r0, r1, ..] = p.fracn_rem.to_le_bytes();
    let fraccionario = u8::from(p.fraccionario);
    let (int_gs, prop_gs) = (30u32, 28u32);
    let mut pll = [0u8; 20];
    pll[0] = 1 << 2 | fraccionario << 4 | fraccionario << 5 | (p.vco as u8 & 3) << 6;
    pll[2] = m0;
    pll[3] = m1 & 0xf;
    pll[9] = 0xff;
    pll[10] = 0xff;
    pll[11] = q0;
    pll[12] = q1;
    pll[13] = r0;
    pll[14] = r1;
    pll[15] = (p.tx_clk_div as u8 & 7) | 1 << 3;
    pll[16] = (p.cp_int & 0x7f) as u8 | ((int_gs & 1) as u8) << 7;
    pll[17] = ((int_gs >> 1) & 0x3f) as u8 | ((p.cp_prop & 3) as u8) << 6;
    pll[18] = ((p.cp_prop >> 2) & 0x1f) as u8 | ((prop_gs & 7) as u8) << 5;
    pll[19] = ((prop_gs >> 3) & 0xf) as u8 | (p.v2i as u8 & 3) << 4;
    Ok(Pll::C10 { tx: 0x10, cmn: 0x1, pll })
}

impl Plataforma for Cx0 {
    fn usb_c(&mut self, m: &Mmio, puerto: u8, en_uso: bool) -> Option<Result<UsbC, Fallo>> {
        let tc = self.indice_tc(puerto)?;
        let pica = m.leer(PICA_ISR);
        let alterno = pica & 1 << (16 + tc) != 0;
        let tbt = pica & 1 << tc != 0;
        let fijo = m.leer(SDE_ISR) & 1 << (24 + tc) != 0;
        let antes = self.usb.get(tc).copied().unwrap_or_default();
        if !alterno && !tbt && !fijo {
            if !en_uso {
                self.soltar_tc(m, puerto);
            }
            return Some(Ok(UsbC { hay: false, tbt: en_uso && antes.modo == Modo::Tbt }));
        }
        if tbt && !alterno && !fijo {
            if let Some(t) = self.usb.get_mut(tc) {
                *t = PuertoTc { modo: Modo::Tbt, carriles: 4, tomado: false };
            }
            return Some(Ok(UsbC { hay: true, tbt: true }));
        }
        let modo = if alterno { Modo::Alterno } else { Modo::Fijo };
        if !antes.tomado {
            match self.tomar(m, puerto, tc) {
                Ok(carriles) => {
                    if let Some(t) = self.usb.get_mut(tc) {
                        *t = PuertoTc { modo, carriles, tomado: true };
                    }
                }
                Err(f) => return Some(Err(f)),
            }
        }
        Some(Ok(UsbC { hay: true, tbt: false }))
    }

    fn panel(&mut self, puerto: u8) {
        self.paneles |= 1 << puerto.min(15);
    }

    fn cambia_reloj(&self, puerto: u8) -> bool {
        puerto <= 1 || (3..=6).contains(&puerto)
    }

    fn reloj_tmds(&mut self, m: &Mmio, puerto: u8, khz: u32) -> Result<(), Fallo> {
        self.encender_reloj(m, puerto, khz, Uso::Hdmi)
    }

    fn niveles_tmds(&mut self, m: &Mmio, puerto: u8, khz: u32) -> Result<(), Fallo> {
        let nivel = if puerto < self.c10 { C10_HDMI_NIVEL } else { C20_HDMI_NIVEL };
        self.niveles(m, puerto, khz, Uso::Hdmi, &[nivel; 4])
    }

    fn reloj_dp(&mut self, m: &Mmio, puerto: u8, simbolo_khz: u32) -> Result<(), Fallo> {
        self.encender_reloj(m, puerto, simbolo_khz, Uso::Dp)
    }

    fn niveles_dp(&mut self, m: &Mmio, puerto: u8, simbolo_khz: u32, ajustes: &[Ajuste]) -> Result<(), Fallo> {
        // Con 128b/132b el monitor pide un preajuste, que llega como voltaje.
        let uhbr = simbolo_khz >= 1_000_000;
        let tabla: &[[u8; 3]] = match (puerto < self.c10, uhbr) {
            (true, _) => &C10_NIVELES,
            (false, false) => &C20_NIVELES,
            (false, true) => &C20_UHBR,
        };
        let primero = ajustes.first().copied().unwrap_or(Ajuste { voltaje: 0, preenfasis: 0 });
        let mut n = [[0; 3]; 4];
        for (i, v) in n.iter_mut().enumerate() {
            let a = ajustes.get(i).copied().unwrap_or(primero);
            let lugar = if uhbr { usize::from(a.voltaje) } else { indice_nivel(a) };
            *v = tabla.get(lugar).copied().ok_or_else(|| Fallo::protocolo("la tabla de niveles no llega a ese ajuste"))?;
        }
        let usados = ajustes.len().clamp(1, 4);
        self.niveles(m, puerto, simbolo_khz, Uso::Dp, &n[..usados])
    }

    fn velocidades_uhbr(&self, puerto: u8) -> &'static [u32] {
        // Solo los C20; por un túnel Thunderbolt, no. Battlemage llega a 13,5
        // Gb/s y los demás a 20.
        if puerto < self.c10 || self.es_panel(puerto) || self.tc(puerto).modo == Modo::Tbt {
            &[]
        } else if self.chip.discreta && self.chip.pantalla == 14 {
            &[1_000_000, 1_350_000]
        } else {
            &[1_000_000, 2_000_000]
        }
    }

    fn limites_dp(&self, puerto: u8) -> Limites {
        let carriles = if self.propios(puerto) == AMBOS { 4 } else { 2 };
        Limites { carriles, simbolo_khz: 810_000, voltaje: 3, preenfasis: 3, patron3: true, patron4: true }
    }

    fn alimentar_carriles(&mut self, m: &Mmio, puerto: u8, carriles: u8, girados: bool) -> Result<(), Fallo> {
        let buf1 = puerto_buf_ctl1(&self.chip, puerto);
        let t = self.tc(puerto);
        if t.modo != Modo::Tbt {
            self.preparar_bus(m, puerto);
            self.bus(m, puerto).transmisores(self.propios(puerto), carriles, girados, t.modo == Modo::Alterno, puerto < self.c10)?;
        }
        // El enlace entre bloques de la pantalla: en el DDI desde Lunar Lake.
        let d2d = if self.chip.pantalla >= 20 { DDI_BUF_CTL + u32::from(puerto) * 0x100 } else { buf1 };
        m.cambiar(d2d, 0, BUF_D2D);
        m.esperar("el enlace del puerto no encendió", d2d, BUF_D2D_ACTIVO, BUF_D2D_ACTIVO, 100)?;
        let codigo = if carriles == 3 { 4 } else { u32::from(carriles.clamp(1, 4) - 1) };
        let datos = if self.rapidos & 1 << puerto.min(15) != 0 { BUF_DATOS_40 } else { 0 };
        m.cambiar(buf1, BUF_ANCHO | BUF_ANCHO_DATOS | BUF_GIRADO, codigo << 1 | datos | if girados { BUF_GIRADO } else { 0 });
        Ok(())
    }

    fn soltar_reloj(&mut self, m: &Mmio, puerto: u8) {
        let buf1 = puerto_buf_ctl1(&self.chip, puerto);
        let d2d = if self.chip.pantalla >= 20 { DDI_BUF_CTL + u32::from(puerto) * 0x100 } else { buf1 };
        m.cambiar(d2d, BUF_D2D, 0);
        let _ = m.esperar("el enlace del puerto no se apagó", d2d, BUF_D2D_ACTIVO, 0, 100);
        let b = self.bus(m, puerto);
        let reloj = b.reloj;
        if self.tc(puerto).modo == Modo::Tbt {
            m.cambiar(reloj, RELOJ_TBT_PEDIDO, 0);
            let _ = m.esperar("el reloj de Thunderbolt no se soltó", reloj, RELOJ_TBT_DADO, 0, 10);
        } else {
            self.preparar_bus(m, puerto);
            let reposo = if puerto < self.c10
                || (self.chip.discreta && puerto == 0)
                || (self.chip.pantalla >= 30 && self.es_panel(puerto))
            {
                P2PG
            } else {
                P4PG
            };
            let _ = b.energia(buf1, AMBOS, reposo);
            // Los pedidos de PLL y de referencia de los dos carriles, y sus respuestas.
            let pedidos = 1u32 << 31 | 1 << 29 | 1 << 27 | 1 << 25;
            m.cambiar(reloj, pedidos, 0);
            let _ = m.esperar("el PLL del PHY no se soltó", reloj, pedidos >> 1, 0, 20);
        }
        m.escribir(VALFREQ + u32::from(puerto) * 0x100, 0);
        m.cambiar(reloj, self.seleccion() | RELOJ_DESTAPAR, 0);
        m.cambiar(buf1, BUF_TBT, 0);
    }
}
