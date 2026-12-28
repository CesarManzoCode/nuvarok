//! Las órdenes que usa la pantalla, con nombre, y sus parámetros tipados en
//! las revisiones que trae este BIOS. Cada envío comprueba la revisión de la
//! tabla: con otra, los mismos bytes significarían otra cosa.

use crate::interfaz::{Falla, R, Registros};

use super::Atom;

/// Una tabla de órdenes, por su lugar en la tabla maestra.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Orden {
    IniciarAsic,
    CodificadorDig,
    RelojPixel,
    EncendidoBloques,
    BlanquearCrtc,
    EncenderCrtc,
    RelojSmu,
    RelojPantalla,
    TiemposCrtc,
    CodificadorExterno,
    TransaccionI2c,
    Transmisor,
    TransaccionAux,
    Indice(u8),
}

impl Orden {
    pub fn indice(self) -> usize {
        match self {
            Orden::IniciarAsic => 0,
            Orden::CodificadorDig => 4,
            Orden::RelojPixel => 12,
            Orden::EncendidoBloques => 13,
            Orden::BlanquearCrtc => 34,
            Orden::EncenderCrtc => 35,
            Orden::RelojSmu => 41,
            Orden::RelojPantalla => 46,
            Orden::TiemposCrtc => 49,
            Orden::CodificadorExterno => 50,
            Orden::TransaccionI2c => 54,
            Orden::Transmisor => 76,
            Orden::TransaccionAux => 78,
            Orden::Indice(i) => usize::from(i),
        }
    }

    pub fn nombre(self) -> &'static str {
        match self {
            Orden::IniciarAsic => "iniciar la gráfica",
            Orden::CodificadorDig => "codificador DIG",
            Orden::RelojPixel => "reloj de píxel",
            Orden::EncendidoBloques => "encendido de bloques",
            Orden::BlanquearCrtc => "blanquear CRTC",
            Orden::EncenderCrtc => "encender CRTC",
            Orden::RelojSmu => "reloj de la SMU",
            Orden::RelojPantalla => "reloj de pantalla",
            Orden::TiemposCrtc => "tiempos del CRTC",
            Orden::CodificadorExterno => "codificador externo",
            Orden::TransaccionI2c => "transacción I2C",
            Orden::Transmisor => "transmisor",
            Orden::TransaccionAux => "transacción AUX",
            Orden::Indice(_) => "por índice",
        }
    }
}

/// Qué señal sale por el enlace.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModoSenal {
    Dp = 0,
    Lvds = 1,
    Dvi = 2,
    Hdmi = 3,
    /// HDMI con enlace de velocidad fija.
    Frl = 4,
    DpMst = 5,
}

/// Lo que se le pide al codificador DIG.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccionCodificador {
    Apagar = 0,
    Encender = 1,
    EntrenamientoInicio = 8,
    Patron1 = 9,
    Patron2 = 0x0A,
    EntrenamientoCompleto = 0x0B,
    VideoDpApagado = 0x0C,
    VideoDpEncendido = 0x0D,
    PrepararFlujo = 0x0F,
    ModoPanel = 0x10,
    PrepararEnlace = 0x11,
    Patron3 = 0x13,
    Patron4 = 0x14,
}

/// Lo que se le pide al transmisor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccionTransmisor {
    Apagar = 0,
    Encender = 1,
    /// La luz de un panel.
    ApagarLuz = 2,
    EncenderLuz = 3,
    Iniciar = 7,
    ApagarSalida = 8,
    EncenderSalida = 9,
    Preparar = 10,
    /// Voltaje y preénfasis de DP: `modo_o_ajuste` es el `DP_LANE_SET`.
    Voltaje = 11,
    DarEnergia = 12,
    QuitarEnergia = 13,
}

/// Preparación de flujo del codificador (revisión 1.5).
#[derive(Clone, Copy, Debug)]
pub struct Codificador {
    /// DIG0 a DIG6.
    pub dig: u8,
    pub accion: AccionCodificador,
    pub senal: ModoSenal,
    pub carriles: u8,
    pub reloj_pixel_khz: u32,
    /// Bits por color: 6, 8, 10, 12 o 16.
    pub bits_por_color: u8,
    /// Velocidad de DP en múltiplos de 270 MHz (6, 10, 20 o 30), o 0.
    pub dp_270mhz: u8,
}

/// Control del transmisor (revisión 1.6).
#[derive(Clone, Copy, Debug)]
pub struct Transmisor {
    /// 0 = UNIPHY A, 1 = B, 2 = C…
    pub phy: u8,
    pub accion: AccionTransmisor,
    /// El modo de señal, o el `DP_LANE_SET` con `Voltaje`.
    pub modo_o_ajuste: u8,
    pub carriles: u8,
    pub reloj_simbolo_khz: u32,
    /// 1 a 6, o 0 sin pin de conexión.
    pub hpd: u8,
    /// Qué DIG lo alimentan, un bit por cada uno (bit 0 = DIG0).
    pub digs: u8,
    /// Número de objeto del conector (`Conector::id_objeto`).
    pub conector: u8,
    /// Qué enlace de alta velocidad lo alimenta, con las señales que van por
    /// ellos; en las demás, 0.
    pub hpo: u8,
}

/// Reloj de píxel (revisión 1.7).
#[derive(Clone, Copy, Debug)]
pub struct RelojPixel {
    /// En cientos de hercios; 0 apaga el PLL.
    pub reloj_100hz: u32,
    /// PLL del PHY: 20 = PLL del PHY A, 21 = B…
    pub pll: u8,
    /// Número de objeto del codificador (`Conector::id_codificador`).
    pub codificador: u8,
    pub senal: ModoSenal,
    /// Banderas de la orden (forzar el PLL, solo el del PHY, referencia, doble enlace).
    pub banderas: u8,
    /// Tubo de pantalla (OTG), desde 0.
    pub crtc: u8,
    /// 0 sin color profundo, 1 = 5/4, 2 = 3/2, 3 = 2/1.
    pub color_profundo: u8,
}

/// Tiempos de un CRTC, como los pide la orden en su contenido 3.
#[derive(Clone, Copy, Debug)]
pub struct TiemposCrtc {
    pub crtc: u8,
    pub ancho: u16,
    pub h_blanco: u16,
    pub alto: u16,
    pub v_blanco: u16,
    pub h_sinc_desde: u16,
    pub h_sinc_ancho: u16,
    pub v_sinc_desde: u16,
    pub v_sinc_ancho: u16,
    /// 2, sincronía horizontal negativa; 4, vertical negativa.
    pub banderas: u16,
    pub senal: ModoSenal,
}

fn palabra(bytes: [u8; 4]) -> u32 {
    u32::from_le_bytes(bytes)
}

fn dos(bajo: u16, alto: u16) -> u32 {
    u32::from(bajo) | (u32::from(alto) << 16)
}

impl Codificador {
    pub fn palabras(&self) -> [u32; 8] {
        let color = match self.bits_por_color {
            6 => 1,
            8 => 2,
            10 => 3,
            12 => 4,
            16 => 5,
            _ => 0,
        };
        let mut p = [0; 8];
        p[0] = palabra([self.dig, self.accion as u8, self.senal as u8, self.carriles]);
        p[1] = self.reloj_pixel_khz / 10;
        // Con color profundo, HDMI sube el reloj del enlace en la misma razón.
        if self.senal == ModoSenal::Hdmi && self.bits_por_color > 8 {
            p[1] = (u64::from(p[1]) * u64::from(self.bits_por_color) / 8) as u32;
        }
        p[2] = palabra([color, self.dp_270mhz, 0, 0]);
        p
    }
}

impl Transmisor {
    pub fn palabras(&self) -> [u32; 8] {
        let mut p = [0; 8];
        p[0] = palabra([self.phy, self.accion as u8, self.modo_o_ajuste, self.carriles]);
        p[1] = self.reloj_simbolo_khz / 10;
        p[2] = palabra([self.hpd, self.digs, self.conector, self.hpo]);
        p
    }
}

impl RelojPixel {
    pub fn palabras(&self) -> [u32; 8] {
        let mut p = [0; 8];
        p[0] = self.reloj_100hz;
        p[1] = palabra([self.pll, self.codificador, self.senal as u8, self.banderas]);
        p[2] = palabra([self.crtc, self.color_profundo, 0, 0]);
        p
    }
}

impl TiemposCrtc {
    pub fn palabras(&self) -> [u32; 8] {
        let mut p = [0; 8];
        p[0] = dos(self.ancho, self.h_blanco);
        p[1] = dos(self.alto, self.v_blanco);
        p[2] = dos(self.h_sinc_desde, self.h_sinc_ancho);
        p[3] = dos(self.v_sinc_desde, self.v_sinc_ancho);
        // Bordes en cero.
        p[4] = u32::from(self.banderas);
        p[5] = palabra([self.crtc, self.senal as u8, 0, 0]);
        p
    }
}

impl Atom {
    fn enviar(&mut self, regs: &dyn Registros, orden: Orden, revision: (u8, u8), mut p: [u32; 8]) -> R<[u32; 8]> {
        let hay = self.revision_orden(orden);
        if hay != Some(revision) {
            return Err(Falla::nueva(alloc::format!(
                "orden {}: se sabe hablarle a la revisión {}.{} y el BIOS trae {:?}",
                orden.nombre(),
                revision.0,
                revision.1,
                hay
            )));
        }
        self.ejecutar(regs, orden, &mut p)?;
        Ok(p)
    }

    /// La revisión que trae el BIOS de una orden cuyos parámetros dependen solo
    /// de su contenido (el segundo número).
    fn con_contenido(&self, orden: Orden, contenido: u8) -> R<(u8, u8)> {
        let hay = self.revision_orden(orden);
        hay.filter(|r| r.1 == contenido).ok_or_else(|| {
            Falla::nueva(alloc::format!("no soportado: orden {} del BIOS de video en la revisión {:?}; se conoce la x.{}", orden.nombre(), hay, contenido))
        })
    }

    /// El BIOS trae las órdenes que hacen falta para encender una pantalla, en
    /// revisiones conocidas. `tiempos`: también las de los tiempos y el reloj
    /// de pantalla, que en DCE 12 no se ponen de otra forma.
    pub fn enciende_pantallas(&self, tiempos: bool) -> R<()> {
        if tiempos {
            for (orden, contenido) in [(Orden::TiemposCrtc, 3), (Orden::EncenderCrtc, 1), (Orden::RelojPantalla, 1)] {
                self.con_contenido(orden, contenido)?;
            }
        }
        for (orden, conocidas) in
            [(Orden::CodificadorDig, &[(1, 5)][..]), (Orden::Transmisor, &[(1, 6), (1, 7)]), (Orden::RelojPixel, &[(1, 7)])]
        {
            let hay = self.revision_orden(orden);
            if !hay.is_some_and(|r| conocidas.contains(&r)) {
                return Err(Falla::nueva(alloc::format!(
                    "no soportado: orden {} del BIOS de video en la revisión {:?}; se conocen {:?}",
                    orden.nombre(),
                    hay,
                    conocidas
                )));
            }
        }
        Ok(())
    }

    /// Prepara una tarjeta que perdió la energía y que el firmware no volvió a
    /// preparar: relojes y memoria. Dice si hacía falta.
    pub fn iniciar_tarjeta(&mut self, regs: &dyn Registros) -> R<bool> {
        /// El octavo marcador del BIOS dice en este bit que ya se hizo.
        const HECHA: u32 = 0x200;
        let info = self.firmware()?;
        if regs.leer_absoluto(info.registro_marcadores + 7) & HECHA != 0 {
            return Ok(false);
        }
        let revision = self.revision_orden(Orden::IniciarAsic);
        if !revision.is_some_and(|r| r.0 == 2 && r.1 >= 1) {
            return Err(Falla::nueva(alloc::format!("no soportado: la orden de iniciar la tarjeta en la revisión {:?}", revision)));
        }
        let mut p = [0; 18];
        p[0] = info.reloj_motor_khz / 10 & 0xff_ffff;
        p[1] = info.reloj_memoria_khz / 10 & 0xff_ffff;
        self.ejecutar(regs, Orden::IniciarAsic, &mut p)?;
        Ok(true)
    }

    pub fn codificador(&mut self, regs: &dyn Registros, c: &Codificador) -> R<()> {
        self.enviar(regs, Orden::CodificadorDig, (1, 5), c.palabras()).map(drop)
    }

    pub fn transmisor(&mut self, regs: &dyn Registros, t: &Transmisor) -> R<()> {
        // La 1.7 agrega después el enlace de alta velocidad; la otra no lo mira.
        let revision = self.revision_orden(Orden::Transmisor).filter(|r| *r == (1, 7)).unwrap_or((1, 6));
        self.enviar(regs, Orden::Transmisor, revision, t.palabras()).map(drop)
    }

    pub fn reloj_pixel(&mut self, regs: &dyn Registros, r: &RelojPixel) -> R<()> {
        self.enviar(regs, Orden::RelojPixel, (1, 7), r.palabras()).map(drop)
    }

    pub fn tiempos_crtc(&mut self, regs: &dyn Registros, t: &TiemposCrtc) -> R<()> {
        let revision = self.con_contenido(Orden::TiemposCrtc, 3)?;
        self.enviar(regs, Orden::TiemposCrtc, revision, t.palabras()).map(drop)
    }

    pub fn encender_crtc(&mut self, regs: &dyn Registros, crtc: u8, encender: bool) -> R<()> {
        let mut p = [0; 8];
        p[0] = palabra([crtc, u8::from(encender), 0, 0]);
        let revision = self.con_contenido(Orden::EncenderCrtc, 1)?;
        self.enviar(regs, Orden::EncenderCrtc, revision, p).map(drop)
    }

    pub fn blanquear_crtc(&mut self, regs: &dyn Registros, crtc: u8, blanquear: bool) -> R<()> {
        let mut p = [0; 8];
        p[0] = palabra([crtc, u8::from(blanquear), 0, 0]);
        self.enviar(regs, Orden::BlanquearCrtc, (1, 1), p).map(drop)
    }

    /// Enciende, apaga o (con `iniciar`) prepara la energía de un tubo de pantalla.
    pub fn energia_tubo(&mut self, regs: &dyn Registros, tubo: u8, encender: bool, iniciar: bool) -> R<()> {
        let accion = if iniciar { 7 } else { u8::from(encender) };
        let mut p = [0; 8];
        p[0] = palabra([tubo, accion, 0, 0]);
        self.enviar(regs, Orden::EncendidoBloques, (2, 1), p).map(drop)
    }

    /// Pide un reloj de pantalla (`tipo` 0 DISPCLK, 1 DPREFCLK) a la fuente
    /// `fuente`; devuelve el que quedó, en kHz.
    pub fn reloj_de_pantalla(&mut self, regs: &dyn Registros, khz: u32, tipo: u8, fuente: u8) -> R<u32> {
        let mut p = [0; 8];
        p[0] = khz / 10;
        p[1] = palabra([tipo, fuente, 0, 0]);
        let revision = self.con_contenido(Orden::RelojPantalla, 1)?;
        let p = self.enviar(regs, Orden::RelojPantalla, revision, p)?;
        Ok(p[0].saturating_mul(10))
    }

    /// La frecuencia del VCO de un PLL del sistema, en kHz, según la SMU.
    pub fn frecuencia_vco(&mut self, regs: &dyn Registros, syspll: u8) -> R<u32> {
        let mut p = [0; 8];
        p[0] = palabra([syspll, 0, 1, 0]);
        let p = self.enviar(regs, Orden::RelojSmu, (3, 1), p)?;
        Ok(p[0].saturating_mul(10))
    }
}
