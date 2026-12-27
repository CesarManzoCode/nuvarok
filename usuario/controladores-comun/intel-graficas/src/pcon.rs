//! HDMI 2.1 detrás de un convertidor de DisplayPort (PCON). Los HDMI propios de
//! Intel no hacen FRL: lo hace el convertidor, con el enlace HDMI que se le
//! pide por el canal AUX.

use controlador::espera;
use controlador::fallo::Fallo;
use pantalla::canal_aux::{self, Aux};

mod dpcd {
    pub const BAJADA_PRESENTE: u32 = 0x005;
    pub const PUERTO_DE_BAJADA: u32 = 0x080;
    pub const HDMI_DESPUES_DE_FRL: u32 = 0x3036;
    pub const HDMI_ESTADO: u32 = 0x303b;
    pub const SALIDA: u32 = 0x3050;
    pub const HDMI_ENLACE_1: u32 = 0x305a;
    pub const HDMI_ENLACE_2: u32 = 0x305b;
}

/// En `HDMI_ENLACE_1`: la fuente decide, enlace FRL y arrancarlo.
const FUENTE_DECIDE: u8 = 1 << 3;
const MODO_FRL: u8 = 1 << 5;
const ARRANCAR: u8 = 1 << 7;
/// En `HDMI_ESTADO`.
const LISTO_PARA_FRL: u8 = 1 << 1;

/// Los Gb/s de cada código de FRL (0: no tiene).
fn gbps(codigo: u8) -> u8 {
    match codigo {
        1 => 9,
        2 => 18,
        3 => 24,
        4 => 32,
        5 => 40,
        6 => 48,
        _ => 0,
    }
}

/// El código de FRL más alto del convertidor, o 0 si no es uno a HDMI 2.1.
pub fn maximo(aux: &mut dyn Aux) -> Result<u8, Fallo> {
    let presente = canal_aux::leer_uno(aux, dpcd::BAJADA_PRESENTE)?;
    // Hay algo detrás y el convertidor lo detalla.
    if presente & (1 << 0 | 1 << 4) != 1 << 0 | 1 << 4 {
        return Ok(0);
    }
    let mut puerto = [0u8; 4];
    canal_aux::leer(aux, dpcd::PUERTO_DE_BAJADA, &mut puerto)?;
    if puerto[0] & 7 != 3 {
        return Ok(0);
    }
    Ok((puerto[2] >> 2 & 7).min(6))
}

/// Levanta el enlace HDMI del convertidor en FRL, al máximo que tengan él y el
/// monitor (`monitor`: su código). Devuelve los Gb/s que quedaron, o `None` si
/// no hay FRL en común.
pub fn entrenar(aux: &mut dyn Aux, convertidor: u8, monitor: u8) -> Result<Option<u8>, Fallo> {
    let codigo = convertidor.min(monitor).min(6);
    if codigo == 0 {
        return Ok(None);
    }
    let mascara = 1u8 << (codigo - 1);
    canal_aux::escribir(aux, dpcd::SALIDA, &[1])?;
    canal_aux::escribir(aux, dpcd::HDMI_ENLACE_1, &[FUENTE_DECIDE | MODO_FRL])?;
    if !espera::hasta(500_000, || canal_aux::leer_uno(aux, dpcd::HDMI_ESTADO).is_ok_and(|v| v & LISTO_PARA_FRL != 0)) {
        return Err(Fallo::plazo("el convertidor a HDMI no quedó listo para FRL"));
    }
    // El código de ancho coincide con el de la norma; enlaces en secuencia.
    canal_aux::escribir(aux, dpcd::HDMI_ENLACE_1, &[FUENTE_DECIDE | MODO_FRL | codigo])?;
    canal_aux::escribir(aux, dpcd::HDMI_ENLACE_2, &[mascara])?;
    canal_aux::escribir(aux, dpcd::HDMI_ENLACE_1, &[FUENTE_DECIDE | MODO_FRL | codigo | ARRANCAR])?;
    let mut quedo = 0u8;
    let entrenado = espera::hasta(1_000_000, || {
        let v = canal_aux::leer_uno(aux, dpcd::HDMI_DESPUES_DE_FRL).unwrap_or(0);
        // Bit 0: en FRL; 1 a 6, las velocidades entrenadas.
        quedo = if v & 1 != 0 { v >> 1 & 0x3f } else { 0 };
        quedo & mascara != 0
    });
    if !entrenado {
        return Err(Fallo::plazo("el convertidor a HDMI no entrenó su enlace FRL"));
    }
    let alto = (8 - quedo.leading_zeros()) as u8;
    Ok(Some(gbps(alto)))
}

/// El enlace HDMI del convertidor en TMDS, decidido por la fuente.
pub fn tmds(aux: &mut dyn Aux) -> Result<(), Fallo> {
    canal_aux::escribir(aux, dpcd::HDMI_ENLACE_1, &[FUENTE_DECIDE])?;
    canal_aux::escribir(aux, dpcd::HDMI_ENLACE_1, &[FUENTE_DECIDE | ARRANCAR])
}
