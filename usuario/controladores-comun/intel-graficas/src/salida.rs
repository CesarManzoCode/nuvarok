//! Los puertos digitales (DDI) y lo que sale por ellos: a qué transcodificador
//! escuchan, TMDS (HDMI y DVI) y el lado de la gráfica de un enlace
//! DisplayPort.

use alloc::format;

use controlador::espera;
use controlador::fallo::Fallo;
use pantalla::enlace::{Ajuste, Enlace, Limites, Patron, Transmisor};

use crate::chip::Chip;
use crate::dp2;
use crate::mmio::Mmio;
use crate::plataforma::Plataforma;

const DDI_BUF_CTL: u32 = 0x64000;
const BUF_ENCENDIDO: u32 = 1 << 31;
const BUF_QUIETO: u32 = 1 << 7;
const BUF_GIRADO: u32 = 1 << 16;
const BUF_PHY_TOMADO: u32 = 1 << 6;
const BUF_A_4_CARRILES: u32 = 1 << 4;
/// Desde Lunar Lake, el enlace entre los bloques de la pantalla (D2D).
const BUF_D2D: u32 = 1 << 29;
const DP2_CTL: u32 = 0xa0;
const DP2_FRECUENCIA_ALTA: u32 = 0xa4;
const DP2_FRECUENCIA_BAJA: u32 = 0xa8;
const FUNC: u32 = 0x400;
const FUNC2: u32 = 0x404;
pub const FUNC_ENCENDIDA: u32 = 1 << 31;
const FUNC_V_POSITIVO: u32 = 1 << 17;
const FUNC_H_POSITIVO: u32 = 1 << 16;
const FUNC_TMDS_ALTO: u32 = 1 << 4;
const FUNC_SCRAMBLER_CTS: u32 = 1 << 7;
const FUNC_SCRAMBLER_REINICIO: u32 = 1 << 6;
const FUNC_SCRAMBLING: u32 = 1 << 0;
const CLK_SEL: u32 = 0x46140;
const MSA: u32 = 0x410;
const MSA_SINCRONO: u32 = 1;
/// La colorimetría va en el paquete VSC.
const MSA_COLOR_POR_VSC: u32 = 1 << 14;
const DATOS_M: u32 = 0x30;
const DATOS_N: u32 = 0x34;
const ENLACE_M: u32 = 0x40;
const ENLACE_N: u32 = 0x44;
const TP_ENCENDIDO: u32 = 1 << 31;
const TP_MEJORADO: u32 = 1 << 18;
const TP_SIN_SCRAMBLING: u32 = 1 << 7;
const TP_PARADO: u32 = 1 << 25;
const TP_MST: u32 = 1 << 27;
const TP_FEC: u32 = 1 << 30;
const TP_FEC_EN_MARCHA: u32 = 1 << 28;
/// En el estado del transporte: el cambio de tabla (ACT) ya se mandó.
const TP_ACT_MANDADO: u32 = 1 << 24;
const FUNC_RANURAS: u32 = 1 << 8;

/// Qué va por un transcodificador.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Senalizacion {
    Hdmi,
    Dvi,
    DisplayPort,
    DisplayPortMst,
    /// DisplayPort 2 por un enlace 128b/132b.
    DisplayPortUhbr,
}

/// Lo que dice `TRANS_DDI_FUNC_CTL` de un transcodificador encendido.
#[derive(Clone, Copy, Debug)]
pub struct Funcion {
    pub puerto: u8,
    pub senal: Senalizacion,
    pub h_positivo: bool,
    pub v_positivo: bool,
    pub carriles: u8,
    /// Bits por color: 6, 8, 10 o 12.
    pub bits: u8,
    /// Para el de eDP, la tubería de la que se alimenta.
    pub tuberia_edp: u8,
}

pub fn leer_funcion(m: &Mmio, chip: &Chip, trans: u32) -> Option<Funcion> {
    let v = m.leer(trans + FUNC);
    if v & FUNC_ENCENDIDA == 0 {
        return None;
    }
    let puerto = if chip.transcodificador_nuevo() { ((v >> 27) & 0xf).checked_sub(1)? as u8 } else { ((v >> 28) & 7) as u8 };
    let senal = match (v >> 24) & 7 {
        0 => Senalizacion::Hdmi,
        1 => Senalizacion::Dvi,
        2 => Senalizacion::DisplayPort,
        3 => Senalizacion::DisplayPortMst,
        4 if chip.pantalla >= 13 => Senalizacion::DisplayPortUhbr,
        _ => return None,
    };
    let bits = match (v >> 20) & 7 {
        1 => 10,
        2 => 6,
        3 => 12,
        _ => 8,
    };
    let tuberia_edp = match (v >> 12) & 7 {
        5 => 1,
        6 => 2,
        7 => 3,
        _ => 0,
    };
    Some(Funcion {
        puerto,
        senal,
        h_positivo: v & FUNC_H_POSITIVO != 0,
        v_positivo: v & FUNC_V_POSITIVO != 0,
        carriles: (((v >> 1) & 7) + 1) as u8,
        bits,
        tuberia_edp,
    })
}

/// El PHY de un puerto desde Alder Lake P y Arc: los USB-C van del sexto en
/// adelante, y los puertos D y E, detrás del C.
pub fn phy_de(puerto: u8) -> u8 {
    match puerto {
        3..=6 => puerto + 2,
        7 | 8 => puerto - 4,
        p => p,
    }
}

/// Dirección de un registro de puerto desde Meteor Lake: A y B en un juego y
/// los USB-C en otro (`a`, `b`, `tc1` y `tc2` son los de esos cuatro puertos).
/// Desde Lunar Lake los A y B pasan detrás del último USB-C.
pub fn registro_de_puerto(chip: &Chip, puerto: u8, a: u32, b: u32, tc1: u32, tc2: u32) -> u32 {
    let i = u32::from(puerto);
    let i = if chip.pantalla >= 20 && i < 3 { 7 + i } else { i };
    if i < 3 { a + i * (b - a) } else { tc1 + (i - 3) * (tc2 - tc1) }
}

/// `XELPDP_PORT_BUF_CTL1`: el estado y el ancho del puerto desde Meteor Lake.
pub fn puerto_buf_ctl1(chip: &Chip, puerto: u8) -> u32 {
    registro_de_puerto(chip, puerto, 0x6_4004, 0x6_4104, 0x16_f200, 0x16_f400)
}

/// El transcodificador escucha al reloj del puerto (no vale para el de eDP).
pub fn elegir_reloj(m: &Mmio, chip: &Chip, transcodificador: u8, puerto: Option<u8>) {
    let desplazo = if chip.transcodificador_nuevo() { 28 } else { 29 };
    let puerto = puerto.map(|p| if chip.pantalla >= 13 { phy_de(p) } else { p });
    let v = puerto.map_or(0, |p| (u32::from(p) + 1) << desplazo);
    m.escribir(CLK_SEL + u32::from(transcodificador) * 4, v);
}

/// Lo que se programa en `TRANS_DDI_FUNC_CTL`.
#[derive(Clone, Copy)]
pub struct PedidoFuncion {
    pub puerto: u8,
    pub senal: Senalizacion,
    pub h_positivo: bool,
    pub v_positivo: bool,
    pub carriles: u8,
    /// El reloj del puerto en TMDS; el de píxel en DisplayPort.
    pub reloj_khz: u32,
    /// Bits por color: 8 o 10.
    pub bits: u8,
    /// Tubería, cuando el transcodificador es el de eDP.
    pub tuberia_edp: Option<u8>,
    /// Con MST desde Tiger Lake, el transcodificador que lleva el enlace.
    pub maestro: Option<u8>,
}

pub fn encender_funcion(m: &Mmio, chip: &Chip, trans: u32, p: &PedidoFuncion) {
    let puerto = if chip.transcodificador_nuevo() { (u32::from(p.puerto) + 1) << 27 } else { u32::from(p.puerto) << 28 };
    let modo = match p.senal {
        Senalizacion::Hdmi => 0,
        Senalizacion::Dvi => 1,
        Senalizacion::DisplayPort => 2,
        Senalizacion::DisplayPortMst => 3,
        Senalizacion::DisplayPortUhbr => 4,
    };
    let mut v = FUNC_ENCENDIDA | puerto | modo << 24 | u32::from(p.carriles.saturating_sub(1)) << 1;
    v |= u32::from(p.bits == 10) << 20;
    v |= if p.h_positivo { FUNC_H_POSITIVO } else { 0 } | if p.v_positivo { FUNC_V_POSITIVO } else { 0 };
    if chip.pantalla >= 12 && matches!(p.senal, Senalizacion::DisplayPortMst | Senalizacion::DisplayPortUhbr) {
        v |= u32::from(p.maestro.unwrap_or(0) & 3) << 10;
    }
    if let Some(t) = p.tuberia_edp {
        v |= match t {
            0 => 0,
            n => (4 + u32::from(n)) << 12,
        };
    }
    // Sobre 340 MHz, HDMI 2.0 va con scrambling y el reloj a la cuarta parte.
    if p.senal == Senalizacion::Hdmi && p.reloj_khz > 340_000 {
        v |= FUNC_TMDS_ALTO | FUNC_SCRAMBLING | FUNC_SCRAMBLER_CTS | FUNC_SCRAMBLER_REINICIO;
    }
    if chip.pantalla >= 11 {
        m.escribir(trans + FUNC2, 0);
    }
    m.escribir(trans + FUNC, v);
}

pub fn apagar_funcion(m: &Mmio, trans: u32) {
    m.cambiar(trans + FUNC, FUNC_ENCENDIDA | 0xf << 27 | 7 << 24, 0);
}

/// El reloj de píxel que un enlace 128b/132b lleva como referencia del flujo.
pub fn frecuencia_de_video(m: &Mmio, trans: u32, pixel_khz: u32) {
    let hz = u64::from(pixel_khz) * 1000;
    m.escribir(trans + DP2_FRECUENCIA_ALTA, ((hz >> 24) as u32 & 0x00ff_ffff) << 8);
    m.escribir(trans + DP2_FRECUENCIA_BAJA, (hz as u32 & 0x00ff_ffff) << 8);
}

/// Si el transcodificador codifica en 128b/132b (pantalla 13 en adelante).
pub fn codificar_128b132b(m: &Mmio, chip: &Chip, trans: u32, si: bool) {
    if chip.pantalla >= 13 {
        m.escribir(trans + DP2_CTL, if si { 1 << 31 } else { 0 });
    }
}

/// Pide (`si`) o suelta las ranuras de tiempo de un flujo MST y espera a que
/// salga el aviso de cambio. `maestro`: el transcodificador que lleva el enlace.
pub fn repartir_ranuras(m: &Mmio, chip: &Chip, puerto: u8, maestro: u32, trans: u32, si: bool) -> Result<(), Fallo> {
    let estado = tp_ctl(chip, puerto, maestro) + 4;
    m.escribir(estado, TP_ACT_MANDADO);
    m.cambiar(trans + FUNC, FUNC_RANURAS, if si { FUNC_RANURAS } else { 0 });
    m.esperar("el cambio de ranuras MST no salió", estado, TP_ACT_MANDADO, TP_ACT_MANDADO, 5_000).map(|_| ())
}

/// Los dos M/N y los atributos de un flujo DisplayPort de `bits` por color que
/// viaja a `bpp_16` dieciseisavos por píxel. `ranuras`: las del flujo en cada
/// trama MST; 64 sin MST.
#[allow(clippy::too_many_arguments)]
pub fn escribir_mn(m: &Mmio, trans: u32, enlace: &Enlace, pixel_khz: u32, bpp_16: u32, bits: u8, por_vsc: bool, ranuras: u8) -> Result<(), Fallo> {
    // En bits de datos por milisegundo.
    let capacidad = if dp2::es_uhbr(enlace) {
        dp2::capacidad_kbps(enlace.velocidad.simbolo_khz, enlace.carriles)
    } else {
        u64::from(enlace.velocidad.simbolo_khz) * u64::from(enlace.carriles) * 8
    };
    if capacidad == 0 {
        return Err(Fallo::protocolo("un enlace sin velocidad"));
    }
    const N_DATOS: u64 = 0x80_0000;
    // La corrección de errores ocupa un 2,4 % más.
    let sobra = if enlace.fec { 1_024_000 } else { 1_000_000 };
    let datos_m = u128::from(N_DATOS) * u128::from(pixel_khz) * u128::from(bpp_16) * sobra / (16 * u128::from(capacidad) * 1_000_000);
    let datos_m = u64::try_from(datos_m).unwrap_or(u64::MAX);
    if datos_m >= N_DATOS {
        return Err(Fallo::no_soportado(&format!("{} kHz en un enlace de {} carriles a {} kHz", pixel_khz, enlace.carriles, enlace.velocidad.simbolo_khz)));
    }
    let (m_enlace, n_enlace) = if dp2::es_uhbr(enlace) {
        const N: u64 = 0x8000;
        let m = u64::from(pixel_khz) * N / u64::from(dp2::simbolo_khz(enlace).max(1));
        (u32::try_from(m).unwrap_or(u32::MAX), N as u32)
    } else {
        enlace.mn(pixel_khz)
    };
    m.escribir(trans + DATOS_M, u32::from(ranuras.clamp(1, 64) - 1) << 25 | datos_m as u32);
    m.escribir(trans + DATOS_N, N_DATOS as u32);
    m.escribir(trans + ENLACE_M, m_enlace);
    m.escribir(trans + ENLACE_N, n_enlace);
    let profundidad = if bits == 10 { 2 } else { 1 };
    m.escribir(trans + MSA, MSA_SINCRONO | profundidad << 5 | if por_vsc { MSA_COLOR_POR_VSC } else { 0 });
    Ok(())
}

fn buf(puerto: u8) -> u32 {
    DDI_BUF_CTL + u32::from(puerto) * 0x100
}

pub fn puerto_girado(m: &Mmio, puerto: u8) -> bool {
    m.leer(buf(puerto)) & BUF_GIRADO != 0
}

/// Enciende el buffer del puerto con `nivel` (la entrada de la tabla en los de
/// Skylake) y los carriles dados.
pub fn encender_buffer(m: &Mmio, chip: &Chip, puerto: u8, nivel: u32, carriles: u8) -> Result<(), Fallo> {
    let r = buf(puerto);
    // Lo que el firmware sabe del cableado (carriles al revés, A de 4) y la
    // propiedad de un PHY USB-C se conservan.
    let fijos = m.leer(r) & (BUF_GIRADO | BUF_A_4_CARRILES | BUF_PHY_TOMADO);
    let d2d = if chip.pantalla >= 20 { BUF_D2D } else { 0 };
    m.escribir(r, BUF_ENCENDIDO | fijos | d2d | nivel << 24 | u32::from(carriles.saturating_sub(1)) << 1);
    m.asentar(r);
    if chip.pantalla >= 14 {
        m.esperar("el puerto no salió del reposo", puerto_buf_ctl1(chip, puerto), BUF_QUIETO, 0, 10_000)?;
    } else if chip.pantalla >= 10 {
        m.esperar("el puerto no salió del reposo", r, BUF_QUIETO, 0, 10_000)?;
    } else {
        espera::pausa_us(600);
    }
    Ok(())
}

pub fn apagar_buffer(m: &Mmio, chip: &Chip, puerto: u8) -> Result<(), Fallo> {
    let r = buf(puerto);
    if m.leer(r) & BUF_ENCENDIDO == 0 {
        return Ok(());
    }
    m.cambiar(r, BUF_ENCENDIDO, 0);
    if chip.es_atom9() {
        espera::pausa_us(20);
        return Ok(());
    }
    let estado = if chip.pantalla >= 14 { puerto_buf_ctl1(chip, puerto) } else { r };
    m.esperar("el puerto no quedó en reposo", estado, BUF_QUIETO, BUF_QUIETO, 10_000).map(|_| ())
}

fn tp_ctl(chip: &Chip, puerto: u8, trans: u32) -> u32 {
    if chip.transcodificador_nuevo() { trans + 0x540 } else { 0x64040 + u32::from(puerto) * 0x100 }
}

/// Pone la corrección de errores en un enlace ya entrenado.
pub fn encender_fec(m: &Mmio, chip: &Chip, puerto: u8, trans: u32) {
    m.cambiar(tp_ctl(chip, puerto, trans), 0, TP_FEC);
}

pub fn esperar_fec(m: &Mmio, chip: &Chip, puerto: u8, trans: u32) -> Result<(), Fallo> {
    let estado = tp_ctl(chip, puerto, trans) + 4;
    m.esperar("la corrección de errores no arrancó", estado, TP_FEC_EN_MARCHA, TP_FEC_EN_MARCHA, 5_000).map(|_| ())
}

pub fn apagar_tp(m: &Mmio, chip: &Chip, puerto: u8, trans: u32) {
    m.cambiar(tp_ctl(chip, puerto, trans), TP_ENCENDIDO, 0);
}

/// El lado de la gráfica de un enlace DisplayPort por un puerto.
pub struct Enlazador<'a> {
    pub mmio: &'a Mmio,
    pub chip: &'a Chip,
    pub plataforma: &'a mut dyn Plataforma,
    pub puerto: u8,
    pub trans: u32,
    pub mejorado: bool,
    /// Con MST el enlace va por ranuras de tiempo.
    pub mst: bool,
}

impl Transmisor for Enlazador<'_> {
    fn limites(&self) -> Limites {
        self.plataforma.limites_dp(self.puerto)
    }

    fn encender(&mut self, enlace: &Enlace) -> Result<(), Fallo> {
        apagar_buffer(self.mmio, self.chip, self.puerto)?;
        self.plataforma.reloj_dp(self.mmio, self.puerto, enlace.velocidad.simbolo_khz)?;
        let girado = puerto_girado(self.mmio, self.puerto);
        self.plataforma.alimentar_carriles(self.mmio, self.puerto, enlace.carriles, girado)?;
        let cero = [Ajuste { voltaje: 0, preenfasis: 0 }; 4];
        let n = usize::from(enlace.carriles.clamp(1, 4));
        self.plataforma.niveles_dp(self.mmio, self.puerto, enlace.velocidad.simbolo_khz, &cero[..n])?;
        self.patron(enlace, Patron::Entrenar(1))?;
        let nivel = self.plataforma.entrada_ddi(&cero[..n]);
        encender_buffer(self.mmio, self.chip, self.puerto, nivel, enlace.carriles)
    }

    fn patron(&mut self, enlace: &Enlace, patron: Patron) -> Result<(), Fallo> {
        let uhbr = dp2::es_uhbr(enlace);
        let (codigo, scrambling) = match patron {
            Patron::Entrenar(1) => (0, false),
            Patron::Entrenar(2) => (1, false),
            Patron::Entrenar(3) => (4, false),
            Patron::Entrenar(4) => (5, true),
            Patron::Entrenar(n) => return Err(Fallo::no_soportado(&format!("el patrón de entrenamiento {n}"))),
            Patron::Normal { .. } => (3, true),
        };
        if let Patron::Normal { mejorado } = patron {
            self.mejorado = mejorado;
        }
        let r = tp_ctl(self.chip, self.puerto, self.trans);
        let v = TP_ENCENDIDO
            | codigo << 8
            | if self.mst { TP_MST } else if self.mejorado { TP_MEJORADO } else { 0 }
            | if scrambling || uhbr { 0 } else { TP_SIN_SCRAMBLING };
        // Antes de los datos, el puerto manda un tramo de reposo.
        if matches!(patron, Patron::Normal { .. }) {
            self.mmio.escribir(r, (v & !(7 << 8)) | 2 << 8);
            let estado = r + 4;
            if self.puerto != 0 || self.chip.transcodificador_nuevo() {
                let _ = espera::hasta(2_000, || self.mmio.leer(estado) & TP_PARADO != 0);
            }
        }
        self.mmio.escribir(r, v);
        self.mmio.asentar(r);
        Ok(())
    }

    fn ajustar(&mut self, enlace: &Enlace, ajustes: &[Ajuste]) -> Result<(), Fallo> {
        self.plataforma.niveles_dp(self.mmio, self.puerto, enlace.velocidad.simbolo_khz, ajustes)?;
        let nivel = self.plataforma.entrada_ddi(ajustes);
        self.mmio.cambiar(buf(self.puerto), 0xf << 24, nivel << 24);
        Ok(())
    }

    fn apagar(&mut self) -> Result<(), Fallo> {
        apagar_buffer(self.mmio, self.chip, self.puerto)?;
        apagar_tp(self.mmio, self.chip, self.puerto, self.trans);
        self.plataforma.soltar_reloj(self.mmio, self.puerto);
        Ok(())
    }
}
