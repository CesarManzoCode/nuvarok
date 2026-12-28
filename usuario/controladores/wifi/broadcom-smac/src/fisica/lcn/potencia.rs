//! La potencia de envío de la capa LCN: las ganancias de la cadena, el control
//! por detector (TSSI) o, en las placas que no lo calibran, por temperatura.

use controlador::espera;

use super::{EPA, FisicaLcn, PUERTA, T_SECUENCIA_RF, tablas};
use crate::d11::{D11, shm};

pub(super) const T_POTENCIA: u16 = 7;
/// Desplazamientos dentro de la tabla de potencia.
const POR_DIRECCION: u16 = 128;
const GANANCIA: u16 = 192;
const IQ: u16 = 320;
const PORTADORA: u16 = 448;
const RF: u16 = 576;
const POR_TASA: u16 = 832;

/// El índice con que se envía mientras no manda nadie más.
pub(super) const INDICE_FIJO: u8 = 78;
/// El índice de partida del control por detector en la 4313 de 2,4 GHz.
const INDICE_DEL_DETECTOR: u16 = 140;
/// Margen y piso de la potencia que se pide, en cuartos de dBm.
const MARGEN: u8 = 6;
const PISO: u8 = 40;
/// El bit de banderas de anfitrión: la capa gobierna la potencia.
const POTENCIA_EN_LA_CAPA: u64 = 0x0080_0000;

/// El modo de envío y la segunda palabra de capa de la trama de prueba.
pub(super) const PRUEBA_FISICA_1: u16 = 0x1A02;
pub(super) const PRUEBA_AUX: u16 = 0x00D0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Control {
    Apagado,
    /// La capa ajusta sola (por detector) o por temperatura.
    Equipo,
}

#[derive(Clone, Copy)]
pub(super) struct Ganancias {
    pub gm: u16,
    pub pga: u16,
    pub pad: u16,
    pub dac: u16,
}

pub(super) struct Estado {
    /// El índice de la tabla de ganancias en uso.
    pub indice: u8,
    indice_del_detector: u16,
    tramas_por_medida: u16,
    tramas_vistas: u16,
    /// Lo más que pide quien gobierna la red, en cuartos de dBm.
    limite: u8,
    /// La potencia menor entre las de todas las tasas.
    minima: u8,
}

impl Estado {
    pub fn nuevo() -> Estado {
        Estado {
            indice: INDICE_FIJO,
            indice_del_detector: INDICE_DEL_DETECTOR,
            tramas_por_medida: 1,
            tramas_vistas: 0,
            limite: u8::MAX,
            minima: PISO,
        }
    }
}

pub(super) fn con_signo9(v: u16) -> i32 {
    let v = i32::from(v & 0x1FF);
    if v > 255 { v - 512 } else { v }
}

/// log2 de `x` en coma fija con 16 bits de fracción.
fn log2(x: u32) -> u32 {
    let x = x.max(1);
    let entero = 31 - x.leading_zeros();
    let mut m = (u64::from(x) << 31) >> entero;
    let mut fraccion = 0u32;
    for i in (0..16).rev() {
        m = (m * m) >> 31;
        if m >= 1 << 32 {
            m >>= 1;
            fraccion |= 1 << i;
        }
    }
    entero << 16 | fraccion
}

/// La potencia de salida estimada de un índice, según su multiplicador de banda
/// base: `2·índice + 160·log10(multiplicador / 64)`, redondeado.
fn potencia_de_rf(indice: u16, multiplicador: u8) -> u32 {
    let relativo = i64::from(log2(u32::from(multiplicador))) - (6 << 16);
    // 160·log10(2) = 48,165.
    let v = (i64::from(indice) << 17) + relativo * 48_165 / 1000 + (1 << 15);
    (v >> 16) as u32
}

/// La potencia en cuartos de dBm que da la lectura `tssi` del detector.
fn potencia_del_detector(tssi: i32, pa: [i16; 3]) -> i64 {
    let (b0, b1, a1) = (i64::from(pa[0]), i64::from(pa[1]), i64::from(pa[2]));
    let a = 32768 + a1 * i64::from(tssi);
    let b = 1024 * b0 + 64 * b1 * i64::from(tssi);
    if a == 0 { 0 } else { (2 * b + a) / (2 * a) }
}

impl FisicaLcn {
    // --- Las ganancias ---

    pub(super) fn cargar_ganancias_de_envio(&self, d: &D11) {
        let epa = self.con(EPA);
        let (tabla, pa) = if epa { (&tablas::GANANCIAS_EPA, 0x10u32) } else { (&tablas::GANANCIAS_IPA, 0x60) };
        for (i, &[gm, pga, pad, dac, multiplicador]) in tabla.iter().enumerate() {
            let gm = if epa { gm } else { 15 };
            let ganancia = pa << 24 | u32::from(pad) << 16 | u32::from(pga) << 8 | u32::from(gm);
            d.poner_tabla32(PUERTA, T_POTENCIA, GANANCIA + i as u16, &[ganancia]);
            let iq = u32::from(dac) << 28 | u32::from(multiplicador) << 20;
            d.poner_tabla32(PUERTA, T_POTENCIA, IQ + i as u16, &[iq]);
        }
    }

    pub(super) fn cargar_potencia_de_rf(&self, d: &D11) {
        let tabla = if self.con(EPA) { &tablas::GANANCIAS_EPA } else { &tablas::GANANCIAS_IPA };
        for (i, fila) in tabla.iter().enumerate() {
            let v = potencia_de_rf(i as u16, fila[4]);
            d.poner_tabla32(PUERTA, T_POTENCIA, RF + i as u16, &[v]);
        }
    }

    pub(super) fn ganancias_forzadas(&self, d: &D11, si: bool) {
        let v = |bit: u16| if si { bit } else { 0 };
        d.fis_ms(0x4B0, !0x0080, v(0x0080));
        d.fis_ms(0x4B0, !0x4000, v(0x4000));
        d.fis_ms(0x43B, !0x0040, v(0x0040));
    }

    pub(super) fn hay_ganancias_forzadas(&self, d: &D11) -> bool {
        d.fis(0x43B) & 0x0040 != 0
    }

    pub(super) fn ganancias(&self, d: &D11) -> Ganancias {
        let dac = d.fis(0x439);
        let baja = d.fis(0x4B5);
        let alta = d.fis(0x4FB) & 0x7FFF;
        Ganancias { dac: (dac & 0x380) >> 7, gm: baja & 0xFF, pga: baja >> 8, pad: alta & 0xFF }
    }

    pub(super) fn poner_ganancias(&self, d: &D11, g: Ganancias) {
        let amplificador = self.ganancia_del_amplificador(d);
        let baja = g.gm | g.pga << 8;
        let alta = (g.pad | amplificador << 8) & 0x7FFF;
        d.pon_fis(0x4B5, baja);
        d.fis_ms(0x4FB, !0x7FFF, alta);
        d.pon_fis(0x4FC, baja);
        d.fis_ms(0x4FD, !0x7FFF, alta);
        let dac = (d.fis(0x439) & 0x0C7F) | g.dac << 7;
        d.fis_ms(0x439, !0x0FFF, dac & 0x0FFF);
        self.ganancias_forzadas(d, true);
    }

    pub(super) fn ganancia_del_amplificador(&self, d: &D11) -> u16 {
        (d.fis(0x4FB) >> 8) & 0x7F
    }

    pub(super) fn poner_ganancia_del_amplificador(&self, d: &D11, g: u16) {
        d.fis_ms(0x4FB, !0x7F00, (g & 0x7F) << 8);
        d.fis_ms(0x4FD, !0x7F00, (g & 0x7F) << 8);
    }

    pub(super) fn multiplicador(&self, d: &D11) -> u8 {
        let mut v = [0u16];
        d.leer_tabla16(PUERTA, super::T_IQLOCAL, 87, &mut v);
        (v[0] >> 8) as u8
    }

    pub(super) fn poner_multiplicador(&self, d: &D11, m: u8) {
        d.poner_tabla16(PUERTA, super::T_IQLOCAL, 87, &[u16::from(m) << 8]);
    }

    /// Fija las ganancias de una fila de la tabla, con su corrección de IQ y de
    /// portadora; el control automático queda apagado.
    pub(super) fn potencia_por_indice(&mut self, d: &D11, indice: u8) {
        self.potencia.indice = indice;
        self.control_de_potencia(d, Control::Apagado);
        let i = u16::from(indice.min(127));
        let leer = |donde: u16| {
            let mut v = [0u32];
            d.leer_tabla32(PUERTA, T_POTENCIA, donde + i, &mut v);
            v[0]
        };
        let iq = leer(IQ);
        let ganancia = leer(GANANCIA);
        self.poner_ganancias(
            d,
            Ganancias {
                gm: (ganancia & 0xFF) as u16,
                pga: (ganancia >> 8) as u16 & 0xFF,
                pad: (ganancia >> 16) as u16 & 0xFF,
                dac: (iq >> 28) as u16 & 0x7,
            },
        );
        self.poner_ganancia_del_amplificador(d, (ganancia >> 24) as u16 & 0x7F);
        self.poner_multiplicador(d, (iq >> 20) as u8);
        self.ganancias_forzadas(d, true);
        if self.por_detector {
            d.poner_tabla16(PUERTA, super::T_IQLOCAL, 80, &[(iq >> 10) as u16 & 0x3FF, iq as u16 & 0x3FF]);
            let portadora = leer(PORTADORA) as u16;
            d.poner_tabla16(PUERTA, super::T_IQLOCAL, 85, &[portadora]);
            let rf = leer(RF);
            d.fis_ms(0x6A6, !0x1FFF, (rf.wrapping_mul(8) & 0x1FFF) as u16);
        }
    }

    /// El índice que está usando la capa.
    pub(super) fn indice_en_uso(&self, d: &D11) -> u8 {
        if d.fis(0x4A4) & 0xE000 != 0xE000 {
            self.potencia.indice
        } else if self.por_detector {
            ((d.fis(0x473) & 0x1FF) / 2) as u8
        } else {
            self.potencia.indice
        }
    }

    // --- El control automático ---

    pub(super) fn control(&self, d: &D11) -> Control {
        if d.fis(0x4A4) & 0xE000 == 0 { Control::Apagado } else { Control::Equipo }
    }

    pub(super) fn control_de_potencia(&mut self, d: &D11, nuevo: Control) {
        let antes = self.control(d);
        let lo_lleva_el_detector = nuevo == Control::Equipo && self.por_detector;
        d.fis_ms(0x6DA, !0x0040, if lo_lleva_el_detector { 0x0040 } else { 0 });
        d.fis_ms(0x6A3, !0x0010, if lo_lleva_el_detector { 0 } else { 0x0010 });
        if antes == nuevo {
            return;
        }
        if antes == Control::Equipo && self.por_detector {
            self.anotar_tramas_medidas(d);
            self.borrar_desplazamientos_de_potencia(d);
        }
        match nuevo {
            Control::Equipo => {
                if self.por_detector {
                    self.desplazamientos_por_tasa(d);
                    d.fis_ms(0x4A4, !0x01FF, self.potencia.indice_del_detector & 0x1FF);
                    d.fis_ms(0x4A5, !0x0700, (self.potencia.tramas_por_medida & 7) << 8);
                    d.rad_y(0x11F, !0x04);
                    self.potencia.tramas_vistas = d.leer_compartida(shm::TRAMAS_ENVIADAS);
                    self.ganancias_forzadas(d, false);
                } else {
                    self.ganancias_forzadas(d, false);
                }
            }
            Control::Apagado => self.ganancias_forzadas(d, true),
        }
        d.fis_ms(0x4A4, !0xE000, if nuevo == Control::Equipo { 0xE000 } else { 0 });
        if nuevo == Control::Equipo && !self.por_detector {
            let indice = self.indice_por_temperatura(d);
            self.control_por_programa(d, indice);
            self.potencia.indice = ((d.fis(0x4A9) & 0xFF) / 2) as u8;
        }
    }

    /// Guarda por dónde iba el control del detector para retomarlo.
    fn anotar_tramas_medidas(&mut self, d: &D11) {
        let total = d.leer_compartida(shm::TRAMAS_ENVIADAS);
        let npt = (d.fis(0x4A5) >> 8) & 7;
        if total.wrapping_sub(self.potencia.tramas_vistas) > 1 << npt {
            self.potencia.tramas_vistas = total;
            self.potencia.indice_del_detector = u16::from(self.indice_en_uso(d));
            self.potencia.tramas_por_medida = npt;
        }
    }

    pub(super) fn borrar_desplazamientos_de_potencia(&self, d: &D11) {
        if self.por_detector {
            d.poner_tabla32(PUERTA, T_POTENCIA, POR_TASA, &[0; 30]);
        }
        d.poner_tabla32(PUERTA, T_POTENCIA, POR_DIRECCION, &[0; 64]);
    }

    /// La potencia de cada tasa: lo grabado en la placa, menos el margen, sin
    /// pasar del límite.
    fn potencias(&self) -> [u8; 20] {
        let mut v = [0u8; 20];
        for (v, &maxima) in v.iter_mut().zip(&self.placa.maximas) {
            *v = maxima.saturating_sub(MARGEN).min(self.potencia.limite).max(PISO);
        }
        v
    }

    /// Las diferencias de cada tasa con la menor y la potencia que se pide.
    fn desplazamientos_por_tasa(&mut self, d: &D11) {
        let potencias = self.potencias();
        let minima = potencias.iter().copied().min().unwrap_or(PISO);
        self.potencia.minima = minima;
        let tabla = potencias.map(|p| (-i32::from(p - minima)) as u32);
        d.poner_tabla32(PUERTA, T_POTENCIA, POR_TASA, &tabla);
        if d.fis(0x4A7) & 0xFF != u16::from(minima) {
            d.fis_ms(0x4A7, 0xFF00, u16::from(minima));
            self.potencia.indice_del_detector = INDICE_DEL_DETECTOR;
            self.potencia.tramas_por_medida = 1;
        }
    }

    /// Lo que el microcódigo necesita saber de la potencia de cada tasa.
    pub(super) fn potencia_por_omision(&mut self, d: &D11) {
        let potencias = self.potencias();
        let minima = potencias.iter().copied().min().unwrap_or(PISO);
        let maxima = potencias.iter().copied().max().unwrap_or(PISO);
        self.potencia.minima = minima;
        // Los códigos de las tasas OFDM, de 6 a 54 Mbit/s.
        const CODIGOS: [u16; 8] = [0xB, 0xF, 0xA, 0xE, 0x9, 0xD, 0x8, 0xC];
        if !self.por_detector {
            let primera = u16::from(maxima - potencias[4]).next_multiple_of(8);
            d.escribir_compartida(shm::DESPLAZAMIENTO_OFDM, (primera + 7) >> 3);
            d.poner_banderas(d.banderas() & !POTENCIA_EN_LA_CAPA);
            return;
        }
        d.escribir_compartida(shm::POTENCIA_MAXIMA, 63);
        d.escribir_compartida(shm::POTENCIA_TRAMAS, 1 << 4);
        d.escribir_compartida(shm::POTENCIA_OBJETIVO, u16::from(minima) << 4);
        for (&codigo, &p) in CODIGOS.iter().zip(&potencias[4..12]) {
            let entrada = d.leer_compartida(shm::OFDM_DIRECTAS + 2 * codigo).wrapping_mul(2);
            let resta = u16::from(p - minima);
            d.escribir_compartida(entrada.wrapping_add(6), resta);
            d.escribir_compartida(entrada.wrapping_add(14), (resta / 2).wrapping_neg() & 0xFF);
        }
        d.poner_banderas(d.banderas() | POTENCIA_EN_LA_CAPA);
    }

    pub fn ajustar_potencia(&mut self, d: &D11, dbm: Option<i8>) -> Result<(), controlador::Fallo> {
        self.potencia.limite = dbm.map_or(u8::MAX, |p| u8::try_from(i16::from(p.max(0)) * 4).unwrap_or(u8::MAX));
        d.detener()?;
        self.potencia_por_omision(d);
        if self.por_detector {
            let antes = self.control(d);
            self.control_de_potencia(d, Control::Apagado);
            self.desplazamientos_por_tasa(d);
            self.control_de_potencia(d, antes);
        } else {
            self.ajustar_por_temperatura(d);
        }
        d.soltar();
        Ok(())
    }

    // --- Temperatura ---

    /// La última medida del sensor de temperatura, en 9 bits.
    pub(super) fn temperatura(&self, d: &D11) -> u16 {
        let primera = d.fis(0x476) & 0x1FF;
        let segunda = d.fis(0x477) & 0x1FF;
        if self.placa.opcion_de_temperatura == 2 {
            return primera;
        }
        let a = con_signo9(primera);
        let b = con_signo9(segunda);
        let v = if self.placa.opcion_de_temperatura == 1 || self.por_detector { a - b } else { (a + b) / 2 };
        (v & 0x1FF) as u16
    }

    /// El índice que corresponde a la temperatura de ahora.
    fn indice_por_temperatura(&self, d: &D11) -> u8 {
        let p = &self.placa;
        if p.pendiente_de_temperatura == 0 {
            return INDICE_FIJO;
        }
        let de_placa = i32::from(p.potencia_medida) - i32::from(self.potencia.minima);
        let diferencia = con_signo9(p.temperatura_de_fabrica) - con_signo9(self.temperatura(d));
        let divisor = i32::from(p.pendiente_de_temperatura) * 10;
        let por_temperatura = (diferencia.abs() * 192 + divisor / 2) / divisor * diferencia.signum();
        // La corrección de la revisión 1 es fija; la canal 1 y los demás
        // tienen distinto margen en el borde de la banda.
        let borde = if self.canal == 1 { 4 } else { 2 };
        let nuevo = i32::from(INDICE_FIJO) + de_placa + por_temperatura - borde + 4;
        if (0..=126).contains(&nuevo) { nuevo as u8 } else { 127 }
    }

    /// Sin detector, el índice se fija a mano en el control de la capa.
    fn control_por_programa(&self, d: &D11, indice: u8) {
        d.fis_o(0x4A4, 0x4000);
        d.fis_y(0x4A4, !0x4000);
        d.fis_o(0x6DA, 0x0040);
        d.poner_tabla32(PUERTA, T_POTENCIA, POR_TASA, &[22; 4]);
        d.poner_tabla32(PUERTA, T_POTENCIA, POR_TASA + 4, &[0; 26]);
        d.fis_o(0x4A4, 0xE000);
        d.fis_y(0x4B0, !0x0080);
        d.fis_y(0x43B, !0x0040);
        d.fis_o(0x4A9, 0x8000);
        d.fis_ms(0x4A9, !0x01FF, u16::from(indice) * 2);
        d.fis_y(0x6A3, !0x0010);
    }

    pub(super) fn ajustar_por_temperatura(&mut self, d: &D11) {
        if self.por_detector || self.control(d) == Control::Apagado {
            return;
        }
        let indice = self.indice_por_temperatura(d);
        d.fis_ms(0x4A9, !0x01FF, u16::from(indice) * 2);
        self.potencia.indice = ((d.fis(0x4A9) & 0xFF) / 2) as u8;
    }

    // --- El detector y el sensor ---

    /// Cuánto tarda en encender el convertidor de las medidas.
    fn encendido_del_convertidor(&self, d: &D11) -> u16 {
        let a = d.fis(0x4A5);
        let b = d.fis(0x40D);
        let c = d.fis(0x4A2);
        let suma = u32::from(a & 0xFF)
            + (1 << ((a >> 12) & 7))
            + u32::from(b & 0xFF)
            + (1 << ((b >> 8) & 7))
            + 2 * (u32::from(c & 0xFF) + (1 << ((c >> 8) & 7)));
        (2 * suma + 80).clamp(1600, u32::from(u16::MAX)) as u16
    }

    fn patillas_del_detector(&self, d: &D11) {
        if self.con(EPA) {
            // Detector externo.
            d.fis_o(0x4D9, 0x0004);
            d.fis_y(0x4D9, !0x0008);
            d.rad_y(0x03A, !0x01);
            d.rad_o(0x11A, 0x08);
        } else {
            // Detector interno, después del amplificador.
            d.fis_y(0x4D9, !0x0004);
            d.fis_o(0x4D9, 0x0008);
            d.rad_o(0x03A, 0x01);
            d.rad_o(0x11A, 0x08);
            d.rad_y(0x028, !0x01);
            d.rad_o(0x11A, 0x04);
            d.rad_y(0x036, !0x10);
            d.rad_o(0x11A, 0x10);
            d.rad_y(0x036, !0x03);
            d.rad_ms(0x035, !0xFF, 0x77);
            d.rad_ms(0x028, !0x1E, 0x0E << 1);
            d.rad_o(0x112, 0x80);
            d.rad_ms(0x005, !0x07, 1 << 1);
            d.rad_y(0x029, !0xF0);
        }
    }

    /// Prepara la medida de potencia del detector.
    pub(super) fn preparar_detector(&self, d: &D11) {
        let seleccion: u16 = if self.con(EPA) { 0x1 } else { 0xE };
        let mut rampa = [0u32; 128];
        for (i, v) in rampa.iter_mut().enumerate() {
            *v = i as u32;
        }
        d.poner_tabla32(PUERTA, T_POTENCIA, 0, &rampa);
        d.poner_tabla32(PUERTA, T_POTENCIA, 704, &rampa);
        d.fis_y(0x503, !0x0005);
        d.fis_o(0x503, 0x0010);

        d.fis_o(0x4D7, 0x0041);
        self.patillas_del_detector(d);
        d.fis_y(0x637, !0xC000);
        if self.con(EPA) {
            d.pon_rad(0x07F, 1);
            d.rad_ms(0x005, !0x07, 0x2);
            d.rad_o(0x112, 0x80);
            d.rad_ms(0x028, !0x1F, 0x3);
        }

        d.fis_y(0x4A4, !0x4000);
        d.fis_o(0x4A4, 0x8000);
        d.fis_y(0x4D0, !0x0020);
        d.fis_y(0x4A4, !0x01FF);
        d.fis_ms(0x4A5, !0x00FF, 255);
        d.fis_ms(0x4A5, !0x7000, 5 << 12);
        d.fis_y(0x4A5, !0x0700);
        d.fis_ms(0x40D, !0x00FF, 64);
        d.fis_ms(0x40D, !0x0700, 4 << 8);
        d.fis_ms(0x4A2, !0x00FF, 64);
        d.fis_ms(0x4A2, !0x0700, 4 << 8);
        d.fis_y(0x4D0, !0x7FC0);
        d.fis_ms(0x4A8, !0x00FF, 1);
        self.borrar_desplazamientos_de_potencia(d);
        d.fis_o(0x4A6, 0x8000);
        d.fis_ms(0x4A6, !0x01FF, 0xFF);
        d.fis_ms(0x49A, !0x01FF, 0xFF);
        d.rad_ms(0x028, !0x1E, seleccion << 1);
        d.rad_o(0x03A, 0x01);
        d.rad_o(0x11A, 0x08);
        d.pon_rad(0x025, 0x0C);
        d.rad_o(0x03A, 0x02);
        d.rad_o(0x03A, 0x04);
        d.rad_o(0x11A, 0x01);
        d.rad_o(0x005, 0x08);
        if self.por_detector {
            d.fis_ms(0x4D7, !0x7008, 2 << 12);
        }
        let encendido = self.encendido_del_convertidor(d);
        d.poner_tabla16(PUERTA, T_SECUENCIA_RF, 6, &[encendido]);
        d.fis_o(0x938, 0x0004);
        d.fis_o(0x939, 0x0004);
        d.fis_o(0x4A4, 0x1000);
        d.fis_o(0x4D7, 0x0004);
        d.fis_y(0x4D7, !0x0F00);
        d.rad_y(0x035, !0xFF);
        d.rad_y(0x036, !0x03);
        d.rad_o(0x11A, 0x08);
        // Las entradas del convertidor auxiliar.
        let p = &self.placa;
        let medio = 2u16 << 8 | p.rssi_vc << 4 | p.rssi_vf;
        let medio_de_temperatura = 2u16 << 8 | 8 << 4 | 4;
        d.fis_y(0x4D8, !0x0003);
        d.fis_y(0x4D7, !0x0008);
        for reg in [0x4DB, 0x4DC, 0x40A] {
            d.fis_ms(reg, !0x73FF, medio | p.rssi_gs << 12);
        }
        for reg in [0x40B, 0x40C] {
            d.fis_ms(reg, !0x73FF, medio_de_temperatura | 2 << 12);
        }
        d.rad_o(0x082, 0x20);
        d.rad_o(0x07C, 0x01);
    }

    /// Mide cuánto marca el detector sin señal y se lo dice a la capa.
    pub(super) fn medir_detector_en_reposo(&mut self, d: &D11) {
        let control = self.control(d);
        let ganancia_media = d.rad(0x112);
        let conmutador = d.rad(0x007) & 1;
        let auxiliar = d.rad(0x0FF) & 0x10;
        let convertidor = d.rad(0x11F) & 4;
        let multiplicador = self.multiplicador(d);

        self.control_de_potencia(d, Control::Apagado);
        let forzadas = self.hay_ganancias_forzadas(d);
        let antes = self.ganancias(d);
        self.ganancias_forzadas(d, true);
        self.potencia_por_indice(d, 127);
        d.pon_rad(0x112, 0x6);
        d.rad_o(0x007, 0x01);
        d.rad_o(0x0FF, 0x10);
        d.rad_o(0x11F, 0x04);
        self.preparar_detector(d);
        d.fis_o(0x4D7, 0x0041);
        self.poner_multiplicador(d, 0);
        d.trama_de_prueba(true, Some(PRUEBA_FISICA_1), PRUEBA_AUX);

        let medida = d.fis(0x63E) & 0x1FF;
        d.fis_ms(0x4A6, !0x01FF, medida);
        d.fis_y(0x44C, !0x1000);

        self.poner_multiplicador(d, multiplicador);
        self.ganancias_forzadas(d, forzadas);
        self.poner_ganancias(d, antes);
        self.control_de_potencia(d, control);
        d.pon_rad(0x112, ganancia_media);
        d.rad_ms(0x007, !0x01, conmutador);
        d.rad_ms(0x0FF, !0x10, auxiliar);
        d.rad_ms(0x11F, !0x04, convertidor);
        d.rad_o(0x112, 0x80);
    }

    /// Escribe la tabla que traduce la lectura del detector en potencia.
    pub(super) fn tabla_del_detector(&self, d: &D11) {
        let minima = potencia_del_detector(125, self.placa.pa);
        let mut tabla = [0u32; 128];
        for (i, v) in tabla.iter_mut().enumerate() {
            *v = potencia_del_detector(i as i32, self.placa.pa).max(minima) as u32;
        }
        d.poner_tabla32(PUERTA, T_POTENCIA, 0, &tabla);
    }

    /// Enciende el sensor de temperatura y deja una medida hecha.
    fn preparar_sensor(&mut self, d: &D11) {
        const DE_LA_CAPA: [u16; 13] =
            [0x503, 0x4A4, 0x4D0, 0x4D9, 0x4DA, 0x4A6, 0x938, 0x939, 0x4D8, 0x4D7, 0x4A5, 0x40D, 0x4A2];
        const DE_LA_RADIO: [u16; 6] = [0x007, 0x0FF, 0x11F, 0x005, 0x025, 0x112];
        espera::pausa_us(999);
        let radio = DE_LA_RADIO.map(|r| d.rad(r));
        let capa = DE_LA_CAPA.map(|r| d.fis(r));
        let indice = self.potencia.indice;
        self.control_de_potencia(d, Control::Apagado);
        self.potencia_por_indice(d, 127);
        d.rad_o(0x007, 0x01);
        d.rad_o(0x0FF, 0x10);
        d.rad_o(0x11F, 0x04);
        d.fis_y(0x503, !0x0005);
        d.fis_y(0x4A4, !0xC000);
        d.fis_y(0x4D0, !0x0020);
        d.fis_ms(0x4A5, !0x00FF, 255);
        d.fis_ms(0x4A5, !0x7000, 5 << 12);
        d.fis_y(0x4A5, !0x0700);
        d.fis_ms(0x40D, !0x00FF, 64);
        d.fis_ms(0x40D, !0x0700, 6 << 8);
        d.fis_ms(0x4A2, !0x00FF, 64);
        d.fis_ms(0x4A2, !0x0700, 6 << 8);
        d.fis_ms(0x4D9, !0x0070, 2 << 4);
        d.fis_ms(0x4D9, !0x0700, 3 << 8);
        d.fis_ms(0x4D9, !0x7000, 1 << 12);
        d.fis_y(0x4DA, !0x1000);
        d.fis_o(0x4DA, 0x2000);
        d.fis_o(0x4A6, 0x8000);
        d.pon_rad(0x025, 0x0C);
        d.rad_o(0x005, 0x08);
        d.fis_o(0x938, 0x0004);
        d.fis_o(0x939, 0x0004);
        d.fis_o(0x4A4, 0x1000);
        let encendido = self.encendido_del_convertidor(d);
        d.poner_tabla16(PUERTA, T_SECUENCIA_RF, 6, &[encendido]);
        d.fis_o(0x4D7, 0x0008);
        d.fis_ms(0x4D7, !0x7000, 1 << 12);
        d.rad_o(0x082, 0x20);
        let medio = 2u16 << 8 | 8 << 4 | 4;
        d.fis_o(0x4D8, 0x0001);
        d.fis_ms(0x4D8, !0x0FFC, medio << 2);
        d.fis_o(0x4D8, 0x0002);
        d.fis_ms(0x4D8, !0x7000, 2 << 12);
        d.fis_o(0x4D0, 0x0020);
        d.pon_rad(0x112, 0x6);
        d.trama_de_prueba(true, Some(PRUEBA_FISICA_1), PRUEBA_AUX);
        espera::hasta(100, || d.fis(0x476) & 0x8000 != 0);
        for (&r, &v) in DE_LA_RADIO.iter().zip(&radio) {
            d.pon_rad(r, v);
        }
        for (&r, &v) in DE_LA_CAPA.iter().zip(&capa) {
            d.pon_fis(r, v);
        }
        self.potencia_por_indice(d, indice);
        espera::pausa_us(999);
    }

    /// La puesta en marcha del control de potencia, con la MAC detenida.
    pub(super) fn iniciar_potencia(&mut self, d: &D11) -> Result<(), controlador::Fallo> {
        d.fis_o(0x6DA, 0);
        if !self.por_detector {
            self.poner_ganancias(d, Ganancias { gm: 4, pga: 12, pad: 12, dac: 0 });
            self.poner_multiplicador(d, 150);
            self.preparar_sensor(d);
        } else {
            self.medir_detector_en_reposo(d);
            self.borrar_desplazamientos_de_potencia(d);
            self.tabla_del_detector(d);
            d.fis_y(0x4D0, !0x0015);
            d.pon_fis(0x4D3, 0);
            d.fis_y(0x410, !0x0080);
            d.pon_fis(0x4A8, 10);
            d.fis_ms(0x4A7, 0xFF00, 60);
            self.control_de_potencia(d, Control::Equipo);
        }
        Ok(())
    }
}

