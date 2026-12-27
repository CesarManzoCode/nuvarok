//! Sintonizadores FC0012 y FC0013 de Fitipower, de frecuencia intermedia cero.

use controlador::{Fallo, espera};

use crate::comun::{Bus, argumento};

const DIR: u8 = 0x63;

/// Los registros 0x01 a 0x15 recién encendido, con el cristal de 28,8 MHz.
const INICIALES_0012: [u8; 21] = [
    0x05, 0x10, 0x00, 0x00, 0x0f, 0x00, 0x20, 0xff, 0x6e, 0xb8, 0x82, 0xfc, 0x02, 0x00, 0x00, 0x00, 0x00, 0x1f, 0x08,
    0x00, 0x04,
];
const INICIALES_0013: [u8; 21] = [
    0x09, 0x16, 0x00, 0x00, 0x17, 0x02, 0x2a, 0xff, 0x6f, 0xb8, 0x82, 0xfc, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x50, 0x01,
];

pub struct Fc001x {
    pub es_0013: bool,
}

/// Por cuánto se multiplica la frecuencia en el oscilador: (hasta qué kHz, por
/// cuánto, registro 5, registro 6).
const MULTIPLOS_0012: [(u32, u32, u8, u8); 10] = [
    (37_084, 96, 0x82, 0x00), (55_625, 64, 0x82, 0x02), (74_167, 48, 0x42, 0x00), (111_250, 32, 0x42, 0x02),
    (148_334, 24, 0x22, 0x00), (222_500, 16, 0x22, 0x02), (296_667, 12, 0x12, 0x00), (445_000, 8, 0x12, 0x02),
    (593_334, 6, 0x0a, 0x00), (u32::MAX, 4, 0x0a, 0x02),
];
const MULTIPLOS_0013: [(u32, u32, u8, u8); 11] = [
    (37_084, 96, 0x82, 0x00), (55_625, 64, 0x02, 0x02), (74_167, 48, 0x42, 0x00), (111_250, 32, 0x82, 0x02),
    (148_334, 24, 0x22, 0x00), (222_500, 16, 0x42, 0x02), (296_667, 12, 0x12, 0x00), (445_000, 8, 0x22, 0x02),
    (593_334, 6, 0x0a, 0x00), (950_000, 4, 0x12, 0x02), (u32::MAX, 2, 0x0a, 0x02),
];

fn escribir(bus: &mut dyn Bus, registro: u8, valor: u8) -> Result<(), Fallo> {
    bus.enviar(DIR, &[registro, valor])
}

fn leer(bus: &mut dyn Bus, registro: u8) -> Result<u8, Fallo> {
    let mut b = [0u8; 1];
    bus.preguntar(DIR, registro, &mut b)?;
    Ok(b[0])
}

fn cambiar(bus: &mut dyn Bus, registro: u8, f: impl FnOnce(u8) -> u8) -> Result<(), Fallo> {
    let v = leer(bus, registro)?;
    escribir(bus, registro, f(v))
}

/// Mide la tensión del oscilador y devuelve su lectura.
fn medir(bus: &mut dyn Bus) -> Result<u8, Fallo> {
    escribir(bus, 0x0e, 0x80)?;
    escribir(bus, 0x0e, 0x00)?;
    escribir(bus, 0x0e, 0x00)?;
    espera::pausa_ms(10);
    Ok(leer(bus, 0x0e)? & 0x3f)
}

impl Fc001x {
    pub fn iniciar(&self, bus: &mut dyn Bus) -> Result<(), Fallo> {
        let tabla = if self.es_0013 { &INICIALES_0013 } else { &INICIALES_0012 };
        for (i, v) in tabla.iter().enumerate() {
            escribir(bus, 1 + i as u8, *v)?;
        }
        Ok(())
    }

    pub fn sintonizar(&self, bus: &mut dyn Bus, hz: u32, ancho_hz: u32) -> Result<(), Fallo> {
        let khz = hz / 1000;
        // Medio cristal de 28,8 MHz, en kHz.
        const MEDIO: u32 = 14_400;
        if self.es_0013 {
            // Filtro de seguimiento de VHF y ganancia según la banda.
            let pista = match khz {
                0..=177_500 => 0x1c,
                177_501..=184_500 => 0x18,
                184_501..=191_500 => 0x14,
                191_501..=198_500 => 0x10,
                198_501..=205_500 => 0x0c,
                205_501..=219_500 => 0x08,
                219_501..=299_999 => 0x04,
                _ => 0x1c,
            };
            cambiar(bus, 0x1d, |v| (v & 0xe3) | pista)?;
            let vhf = khz < 300_000;
            cambiar(bus, 0x07, |v| if vhf { v | 0x10 } else { v & 0xef })?;
            let banda = match khz {
                0..=299_999 => 0x00,
                300_000..=862_000 => 0x40,
                _ => 0x20,
            };
            cambiar(bus, 0x14, |v| (v & 0x1f) | banda)?;
        }
        let tabla: &[(u32, u32, u8, u8)] = if self.es_0013 { &MULTIPLOS_0013 } else { &MULTIPLOS_0012 };
        let (_, por, r5, mut r6) = tabla.iter().find(|m| khz < m.0).copied().ok_or_else(|| argumento("frecuencia fuera de rango"))?;
        let vco = khz.checked_mul(por).ok_or_else(|| argumento("frecuencia fuera de rango"))?;
        let alto = vco >= 3_060_000;
        if alto {
            r6 |= 0x08;
        }
        let (r1, r2) = if khz >= 45_000 {
            let mut d = vco / MEDIO;
            if vco - d * MEDIO >= MEDIO / 2 {
                d += 1;
            }
            let pm = d / 8;
            let am = d - 8 * pm;
            if am < 2 { ((am + 8) as u8, pm.saturating_sub(1) as u8) } else { (am as u8, pm as u8) }
        } else {
            (0x06, 0x11)
        };
        r6 |= 0x20;
        let mut xin = ((vco % MEDIO) << 15) / MEDIO;
        if xin >= 16_384 {
            xin += 32_768;
        }
        // Los dos bits altos del registro 6 dicen el ancho.
        r6 &= 0x3f;
        r6 |= match ancho_hz {
            6_000_000 => 0x80,
            7_000_000 => 0x40,
            _ => 0x00,
        };
        let registros = [r1, r2, (xin >> 8) as u8, xin as u8, r5 | 0x07, r6];
        for (i, v) in registros.into_iter().enumerate() {
            escribir(bus, 1 + i as u8, v)?;
        }
        if self.es_0013 {
            cambiar(bus, 0x11, |v| if por == 64 { v | 0x04 } else { v & 0xfb })?;
        }
        // Si la tensión queda en el extremo, se cambia de banda del oscilador.
        let lectura = medir(bus)?;
        let cambio = if alto && lectura > 0x3c {
            Some(r6 & !0x08)
        } else if !alto && lectura < 0x02 {
            Some(r6 | 0x08)
        } else {
            None
        };
        if let Some(r6) = cambio {
            escribir(bus, 0x06, r6)?;
            escribir(bus, 0x0e, 0x80)?;
            escribir(bus, 0x0e, 0x00)?;
        }
        Ok(())
    }
}
