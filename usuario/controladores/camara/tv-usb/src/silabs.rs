//! El demodulador Si2168 (DVB-T, T2 y C) y el sintonizador Si2157/2146/2158
//! de Silicon Labs. Los dos se manejan con órdenes por I²C: se escriben y se
//! lee la respuesta hasta que el bit 7 del primer byte dice que terminó.

use alloc::format;
use alloc::vec::Vec;

use controlador::familias::camara::{EstadoSenal, Parametros, Sistema};
use controlador::modulo::Diario;
use controlador::{Causa, Fallo, Firmware, espera};

use crate::comun::{Bus, argumento};

const PLAZO_DEMODULADOR: u64 = 140_000;
const PLAZO_SINTONIZADOR: u64 = 80_000;

pub const TS_PARALELO: u8 = 0x06;
pub const TS_SERIE: u8 = 0x03;

/// Escribe `orden` (si la hay) y lee `respuesta` (si se espera).
fn orden(bus: &mut dyn Bus, dir: u8, orden: &[u8], respuesta: &mut [u8], plazo_us: u64) -> Result<(), Fallo> {
    if !orden.is_empty() {
        bus.enviar(dir, orden)?;
    }
    if respuesta.is_empty() {
        return Ok(());
    }
    let mut fallo = None;
    let listo = espera::hasta(plazo_us, || match bus.pedir(dir, respuesta) {
        Ok(()) => respuesta.first().is_some_and(|&b| b & 0x80 != 0),
        Err(e) => {
            fallo = Some(e);
            true
        }
    });
    if let Some(e) = fallo {
        return Err(e);
    }
    let primera = orden.first().copied().unwrap_or(0);
    if !listo {
        return Err(Fallo::plazo(&format!("la orden {primera:#04x} al chip I²C {dir:#04x}")));
    }
    if respuesta.first().is_some_and(|&b| b & 0x40 != 0) {
        return Err(Fallo::protocolo(format!("el chip I²C {dir:#04x} rechazó la orden {primera:#04x}")));
    }
    Ok(())
}

pub struct Si2168 {
    pub dir: u8,
    pub modo_ts: u8,
    pub reloj_ts_invertido: bool,
    pub reloj_ts_a_saltos: bool,
    pub espectro_invertido: bool,
    firmware: &'static str,
    revision: [u8; 2],
    version: u32,
    /// Conserva el firmware cargado.
    caliente: bool,
    sistema: Option<Sistema>,
}

const ARRANCAR: &[u8] = &[0xc0, 0x12, 0x00, 0x0c, 0x00, 0x0d, 0x16, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
const EN_FRIO: &[u8] = &[0xc0, 0x06, 0x01, 0x0f, 0x00, 0x20, 0x20, 0x01];
const EN_CALIENTE: &[u8] = &[0xc0, 0x06, 0x08, 0x0f, 0x00, 0x20, 0x21, 0x01];

impl Si2168 {
    pub fn buscar(bus: &mut dyn Bus, dir: u8, modo_ts: u8) -> Result<Si2168, Fallo> {
        let t = PLAZO_DEMODULADOR;
        orden(bus, dir, ARRANCAR, &mut [], t)?;
        orden(bus, dir, EN_FRIO, &mut [0; 1], t)?;
        let mut r = [0u8; 13];
        orden(bus, dir, &[0x02], &mut r, t)?;
        let firmware = match (r[1], r[2], r[3], r[4]) {
            (b'A', 68, b'2', b'0') => "dvb-demod-si2168-a20-01.fw",
            (b'A', 68, b'3', b'0') => "dvb-demod-si2168-a30-01.fw",
            (b'B', 68, b'4', b'0') => "dvb-demod-si2168-b40-01.fw",
            (b'D', 68, b'6', b'0') => "dvb-demod-si2168-d60-01.fw",
            _ => {
                return Err(Fallo::no_soportado(&format!("el Si2168 de identidad {:02x} {:02x} {:02x} {:02x}", r[1], r[2], r[3], r[4])));
            }
        };
        Ok(Si2168 {
            dir,
            modo_ts,
            reloj_ts_invertido: false,
            reloj_ts_a_saltos: false,
            espectro_invertido: false,
            firmware,
            revision: [r[1], r[3]],
            version: 0,
            caliente: false,
            sistema: None,
        })
    }

    pub fn iniciar(&mut self, bus: &mut dyn Bus, firmware: &Firmware, diario: &mut Diario) -> Result<(), Fallo> {
        let t = PLAZO_DEMODULADOR;
        let dir = self.dir;
        orden(bus, dir, ARRANCAR, &mut [], t)?;
        if self.caliente {
            orden(bus, dir, EN_CALIENTE, &mut [0; 1], t)?;
            espera::pausa_us(100);
            return orden(bus, dir, &[0x85], &mut [0; 1], t);
        }
        orden(bus, dir, EN_FRIO, &mut [0; 1], t)?;
        let fw = firmware.leer(self.firmware)?;
        if fw.len() % 17 == 0 && fw.first().is_some_and(|&b| b > 5) {
            for registro in fw.chunks_exact(17) {
                let largo = usize::from(registro[0]);
                let datos = registro
                    .get(1..1 + largo)
                    .ok_or_else(|| Fallo::protocolo(format!("{}: un registro dice {largo} bytes y trae 16", self.firmware)))?;
                orden(bus, dir, datos, &mut [0; 1], t).map_err(|e| e.en("cargar el firmware del Si2168"))?;
            }
        } else if !fw.is_empty() && fw.len() % 8 == 0 {
            for trozo in fw.chunks_exact(8) {
                orden(bus, dir, trozo, &mut [0; 1], t).map_err(|e| e.en("cargar el firmware del Si2168"))?;
            }
        } else {
            return Err(Fallo::protocolo(format!("{}: {} bytes no son un firmware de Si2168", self.firmware, fw.len())));
        }
        orden(bus, dir, &[0x01, 0x01], &mut [0; 1], t).map_err(|e| e.en("arrancar el firmware del Si2168"))?;
        let mut r = [0u8; 10];
        orden(bus, dir, &[0x11], &mut r, t)?;
        self.version = u32::from_be_bytes([b'@'.wrapping_add(r[9]), r[6].wrapping_sub(b'0'), r[7].wrapping_sub(b'0'), r[8]]);
        diario.anotar(format!(
            "Si2168 {}{}: firmware {} en marcha, versión {:08x}",
            char::from(self.revision[0]),
            char::from(self.revision[1]),
            self.firmware,
            self.version
        ));
        self.transporte(bus, true)?;
        self.caliente = true;
        Ok(())
    }

    fn transporte(&mut self, bus: &mut dyn Bus, encendido: bool) -> Result<(), Fallo> {
        let mut modo = 0x10;
        if encendido {
            modo |= self.modo_ts;
        }
        if self.reloj_ts_a_saltos {
            modo |= 0x40;
        }
        orden(bus, self.dir, &[0x14, 0x00, 0x01, 0x10, modo, 0x00], &mut [0; 4], PLAZO_DEMODULADOR)
    }

    /// Programa el demodulador. El sintonizador ha de estar ya en la frecuencia.
    pub fn sintonizar(&mut self, bus: &mut dyn Bus, p: &Parametros) -> Result<(), Fallo> {
        let (entrega, modo_agc): (u8, [u8; 2]) = match p.sistema {
            Sistema::DvbT => (0x20, [0xff, 0x98]),
            Sistema::DvbC => (0x30, [0x89, 0xf0]),
            Sistema::DvbT2 => (0x70, [0x89, 0x20]),
            s => return Err(Fallo::no_soportado(&format!("{s:?} en el Si2168"))),
        };
        let ancho = match ancho_de(p)? {
            0..=2_000_000 => 0x02,
            2_000_001..=5_000_000 => 0x05,
            5_000_001..=6_000_000 => 0x06,
            6_000_001..=7_000_000 => 0x07,
            7_000_001..=8_000_000 => 0x08,
            8_000_001..=9_000_000 => 0x09,
            9_000_001..=10_000_000 => 0x0a,
            _ => 0x0f,
        };
        let simbolos = u16::try_from(p.simbolos / 1000).map_err(|_| argumento("demasiados símbolos por segundo"))?;
        if p.sistema == Sistema::DvbC && simbolos == 0 {
            return Err(argumento("el cable necesita los símbolos por segundo"));
        }
        let dir = self.dir;
        let t = PLAZO_DEMODULADOR;
        let mut o = |b: &[u8], n: usize| {
            let mut r = [0u8; 12];
            orden(bus, dir, b, r.get_mut(..n).unwrap_or_default(), t)
        };
        o(&[0x88, 0x02, 0x02, 0x02, 0x02], 5)?;
        o(&[0x89, 0x21, 0x06, 0x11, modo_agc[0], modo_agc[1]], 3)?;
        if p.sistema == Sistema::DvbT2 {
            o(&[0x52, p.flujo.unwrap_or(0), u8::from(p.flujo.is_some())], 1)?;
        }
        o(&[0x51, 0x03], 12)?;
        o(&[0x12, 0x08, 0x04], 3)?;
        o(&[0x14, 0x00, 0x0c, 0x10, 0x12, 0x00], 4)?;
        o(&[0x14, 0x00, 0x06, 0x10, 0x24, 0x00], 4)?;
        o(&[0x14, 0x00, 0x07, 0x10, 0x00, 0x24], 4)?;
        o(&[0x14, 0x00, 0x0a, 0x10, entrega | ancho, u8::from(self.espectro_invertido)], 4)?;
        if p.sistema == Sistema::DvbC {
            let s = simbolos.to_le_bytes();
            o(&[0x14, 0x00, 0x02, 0x11, s[0], s[1]], 4)?;
        }
        let flanco = if self.reloj_ts_invertido { 0x00 } else { 0x10 };
        o(&[0x14, 0x00, 0x0f, 0x10, 0x10, 0x00], 4)?;
        o(&[0x14, 0x00, 0x09, 0x10, 0xe3, 0x08 | flanco], 4)?;
        o(&[0x14, 0x00, 0x08, 0x10, 0xd7, 0x05 | flanco], 4)?;
        o(&[0x14, 0x00, 0x01, 0x12, 0x00, 0x00], 4)?;
        o(&[0x14, 0x00, 0x01, 0x03, 0x0c, 0x00], 4)?;
        o(&[0x85], 1)?;
        self.sistema = Some(p.sistema);
        self.transporte(bus, true)
    }

    pub fn estado(&mut self, bus: &mut dyn Bus) -> Result<EstadoSenal, Fallo> {
        let (peticion, largo): (u8, usize) = match self.sistema {
            Some(Sistema::DvbT) => (0xa0, 13),
            Some(Sistema::DvbC) => (0x90, 9),
            Some(Sistema::DvbT2) => (0x50, 14),
            _ => return Ok(EstadoSenal::default()),
        };
        let t = PLAZO_DEMODULADOR;
        let mut r = [0u8; 14];
        orden(bus, self.dir, &[peticion, 0x01], r.get_mut(..largo).unwrap_or_default(), t)?;
        let nivel = (r[2] >> 1) & 0x03;
        let mut e = EstadoSenal { senal: nivel != 0, portadora: nivel != 0, sincronia: nivel == 3, bloqueo: nivel == 3, ..Default::default() };
        if e.bloqueo {
            e.ruido_mdb = Some(i32::from(r[3]) * 250);
            let mut b = [0u8; 3];
            orden(bus, self.dir, &[0x82, 0x00], &mut b, t)?;
            // Errores de cada 10^8 bits, con la potencia de diez aparte.
            let potencia = u32::from(8u8.saturating_sub(b[1]).min(8));
            e.errores_bit = Some(u64::from(b[2]).saturating_mul(10u64.pow(potencia)).saturating_mul(10));
        }
        Ok(e)
    }

    pub fn dormir(&mut self, bus: &mut dyn Bus) -> Result<(), Fallo> {
        self.sistema = None;
        self.transporte(bus, false)?;
        // Desde la 4.0.11 de la revisión B, dormir pierde el firmware.
        if self.version >= u32::from_be_bytes([b'B', 4, 0, 11]) {
            self.caliente = false;
        }
        orden(bus, self.dir, &[0x13], &mut [], PLAZO_DEMODULADOR)
    }

    /// Tras cortar la corriente no queda nada cargado.
    pub fn olvidar(&mut self) {
        self.caliente = false;
        self.sistema = None;
    }

    /// Abre o cierra el paso de su bus I²C al sintonizador que cuelga de él.
    pub fn paso(&mut self, bus: &mut dyn Bus, abierto: bool) -> Result<(), Fallo> {
        orden(bus, self.dir, &[0xc0, 0x0d, u8::from(abierto)], &mut [], PLAZO_DEMODULADOR)
    }
}

/// El ancho del canal; el cable que no lo diga usa el europeo de 8 MHz.
fn ancho_de(p: &Parametros) -> Result<u32, Fallo> {
    match (p.ancho_hz, p.sistema) {
        (0, Sistema::DvbC) => Ok(8_000_000),
        (0, _) => Err(argumento("falta el ancho del canal")),
        (a, _) => Ok(a),
    }
}

pub struct Si2157 {
    pub dir: u8,
    /// Por qué patilla sale la frecuencia intermedia.
    pub puerto_fi: u8,
    pub invertido: bool,
    /// El Si2146 se enciende y se configura distinto.
    pub es_2146: bool,
    listo: bool,
    fi: u32,
}

impl Si2157 {
    pub fn buscar(bus: &mut dyn Bus, dir: u8, puerto_fi: u8) -> Result<Si2157, Fallo> {
        // Basta con que conteste: un chip recién encendido aún marca error.
        let mut r = [0u8; 1];
        bus.pedir(dir, &mut r).map_err(|e| e.en(&format!("buscar el sintonizador Si2157 en {dir:#04x}")))?;
        Ok(Si2157 { dir, puerto_fi, invertido: false, es_2146: false, listo: false, fi: 5_000_000 })
    }

    pub fn iniciar(&mut self, bus: &mut dyn Bus, firmware: &Firmware, diario: &mut Diario) -> Result<(), Fallo> {
        if self.listo {
            return Ok(());
        }
        let t = PLAZO_SINTONIZADOR;
        let dir = self.dir;
        let encender: &[u8] = if self.es_2146 {
            &[0xc0, 0x05, 0x01, 0x00, 0x00, 0x0b, 0x00, 0x00, 0x01]
        } else {
            &[0xc0, 0x00, 0x0c, 0x00, 0x00, 0x01, 0x01, 0x01, 0x01, 0x01, 0x01, 0x02, 0x00, 0x00, 0x01]
        };
        orden(bus, dir, encender, &mut [0; 1], t).map_err(|e| e.en("encender el sintonizador Si2157"))?;
        let mut r = [0u8; 13];
        orden(bus, dir, &[0x02], &mut r, t)?;
        let (parte, rom) = (r[2], r[12]);
        // (parte, ROM): obligatorio, el nombre nuevo y el de antes.
        let (obligado, nombre, otro): (bool, Option<&str>, Option<&str>) = match (parte, rom) {
            (46, 0x11) => (false, Some("dvb_driver_si2146_rom11.fw"), None),
            (47, 0x50) => (false, Some("dvb_driver_si2147_rom50.fw"), None),
            (48, 0x32) => (true, Some("dvb_driver_si2148_rom32.fw"), Some("dvb-tuner-si2158-a20-01.fw")),
            (48, 0x33) => (true, Some("dvb_driver_si2148_rom33.fw"), Some("dvb-tuner-si2158-a20-01.fw")),
            (57, 0x50) => (false, Some("dvb_driver_si2157_rom50.fw"), Some("dvb-tuner-si2157-a30-01.fw")),
            (58, 0x50) => (false, Some("dvb_driver_si2178_rom50.fw"), Some("dvb-tuner-si2158-a20-01.fw")),
            (58, 0x51) => (false, Some("dvb_driver_si2158_rom51.fw"), Some("dvb-tuner-si2158-a20-01.fw")),
            (77, 0x50) => (false, Some("dvb_driver_si2177_rom50.fw"), Some("dvb-tuner-si2157-a30-01.fw")),
            _ => (false, None, None),
        };
        if nombre.is_none() && !matches!(parte, 46 | 47 | 57 | 58 | 77) {
            return Err(Fallo::no_soportado(&format!("el sintonizador Silicon Labs Si21{parte} con ROM {rom:#04x}")));
        }
        let mut fw: Option<(&str, Vec<u8>)> = None;
        let mut falta = None;
        for n in [nombre, otro].into_iter().flatten() {
            match firmware.leer(n) {
                Ok(d) => {
                    fw = Some((n, d));
                    break;
                }
                Err(e) => {
                    falta.get_or_insert(e);
                }
            }
        }
        match fw {
            Some((n, datos)) => {
                if datos.len() % 17 != 0 {
                    return Err(Fallo::protocolo(format!("{n}: {} bytes no son un firmware de Si2157", datos.len())));
                }
                for registro in datos.chunks_exact(17) {
                    let largo = usize::from(registro[0]);
                    let d = registro
                        .get(1..1 + largo)
                        .ok_or_else(|| Fallo::protocolo(format!("{n}: un registro dice {largo} bytes y trae 16")))?;
                    orden(bus, dir, d, &mut [0; 1], t).map_err(|e| e.en("cargar el firmware del sintonizador"))?;
                }
            }
            None => match falta {
                Some(e) if obligado => return Err(e),
                Some(e) => diario.anotar(format!("el sintonizador sigue con su ROM: {e}")),
                None => {}
            },
        }
        orden(bus, dir, &[0x01, 0x01], &mut [0; 1], t)?;
        orden(bus, dir, &[0x11], &mut [0; 10], t)?;
        for propiedad in [0x05, 0x06, 0x07] {
            orden(bus, dir, &[0x14, 0x00, 0x01, propiedad, 0x01, 0x00], &mut [0; 1], t)?;
        }
        diario.anotar(format!("sintonizador Si21{parte}, ROM {rom:#04x}"));
        self.listo = true;
        Ok(())
    }

    /// Pone la frecuencia y devuelve la intermedia con la que sale.
    pub fn sintonizar(&mut self, bus: &mut dyn Bus, p: &Parametros) -> Result<u32, Fallo> {
        let (entrega, fi): (u8, u32) = match p.sistema {
            Sistema::Atsc => (0x00, 3_250_000),
            Sistema::ClearQam => (0x10, 4_000_000),
            Sistema::DvbT | Sistema::DvbT2 => (0x20, 5_000_000),
            Sistema::DvbC => (0x30, 5_000_000),
            Sistema::IsdbT => (0x40, 5_000_000),
            Sistema::DvbS | Sistema::DvbS2 => return Err(Fallo::no_soportado("el satélite en un sintonizador terrestre")),
        };
        let ancho = match ancho_de(p)? {
            0..=6_000_000 => 6,
            6_000_001..=7_000_000 => 7,
            _ => 8,
        };
        let frecuencia = u32::try_from(p.frecuencia_hz).map_err(|_| argumento("frecuencia fuera de rango"))?.to_le_bytes();
        let t = PLAZO_SINTONIZADOR;
        let dir = self.dir;
        orden(bus, dir, &[0x14, 0x00, 0x03, 0x07, entrega | ancho, u8::from(self.invertido)], &mut [0; 4], t)?;
        orden(bus, dir, &[0x14, 0x00, 0x02, 0x07, self.puerto_fi, u8::from(self.es_2146)], &mut [0; 4], t)?;
        if fi != self.fi {
            let k = ((fi / 1000) as u16).to_le_bytes();
            orden(bus, dir, &[0x14, 0x00, 0x06, 0x07, k[0], k[1]], &mut [0; 4], t)?;
            self.fi = fi;
        }
        let o = [0x41, 0x00, 0x00, 0x00, frecuencia[0], frecuencia[1], frecuencia[2], frecuencia[3]];
        orden(bus, dir, &o, &mut [0; 1], t)?;
        // Se espera a que acabe de sintonizar; si no lo dice, el demodulador lo verá.
        let mut r = [0u8; 1];
        let _ = espera::hasta(40_000, || bus.pedir(dir, &mut r).is_ok() && r[0] & 0x81 == 0x81);
        Ok(fi)
    }

    pub fn dormir(&mut self, bus: &mut dyn Bus) -> Result<(), Fallo> {
        if !self.listo {
            return Ok(());
        }
        self.listo = false;
        self.fi = 5_000_000;
        orden(bus, self.dir, &[0x16, 0x00], &mut [0; 1], PLAZO_SINTONIZADOR)
    }

    pub fn olvidar(&mut self) {
        self.listo = false;
        self.fi = 5_000_000;
    }
}

/// `true` si el fallo es que el chip no está donde se lo buscó.
pub fn no_esta(e: &Fallo) -> bool {
    matches!(e.causa, Causa::Rechazado | Causa::PlazoVencido)
}
