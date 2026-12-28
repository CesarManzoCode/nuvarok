//! El sonido que acompaña a la imagen por HDMI y DisplayPort: avisarle al
//! códec HDA del chip qué transcodificador lo tiene y dejarle los datos del
//! monitor (ELD) en su búfer. El códec y sus paquetes son del servicio
//! `sonido`, que los lee por los verbos HDA.

use biblioteca as nv;
use controlador::fallo::Fallo;
use nv::tiempo::Duracion;

use crate::chip::{Chip, Familia};
use crate::mmio::Mmio;
use crate::pozos;

const CONFIG: u32 = 0x65000;
const PRESENCIA: u32 = 0x650c0;
const ELD_CONTROL: u32 = 0x650b4;
const ELD_DATOS: u32 = 0x65050;
const ELD_DIRECCION: u32 = 0x1f << 5;
/// La energía de los pines de sonido, desde Gemini Lake.
const PINES: u32 = 0x48414;
const PINES_ENCENDIDOS: u32 = 1 << 31;
const CONFIG_N_DE_TABLA: u32 = 1 << 29;
const CONFIG_N_A_MANO: u32 = 1 << 28;
const CONFIG_N: u32 = 0xff << 20 | 0xfff << 4;
const CONFIG_RELOJ: u32 = 0xf << 16;

/// El reloj del enlace HD Audio de la gráfica (`AUD_FREQ_CNTRL`), desde Skylake.
const FRECUENCIA: u32 = 0x65900;
/// El de 96 MHz en 8T que pide la pantalla 12 en adelante.
const FRECUENCIA_GEN12: u32 = 2 << 14 | 1 << 4;
/// `HSW_AUD_CHICKENBIT` y su señal para que el códec pida otra enumeración.
const DIAGNOSTICO: u32 = 0x65f10;
const SENAL_DESPERTAR: u32 = 1 << 15;
/// Gemini Lake necesita el reloj de la pantalla al doble de los 96 MHz del BCLK.
const CDCLK_MINIMO_GLK: u32 = 192_000;

/// El valor de `AUD_FREQ_CNTRL` que se repone al pedir la corriente; 0: no se
/// toca. Se calcula al arrancar, con lo que dejó el firmware.
pub fn frecuencia(m: &Mmio, chip: &Chip) -> u32 {
    let firmware = match m.leer(FRECUENCIA) {
        u32::MAX => 0,
        v => v,
    };
    // Tiger Lake y Rocket Lake valen con el del firmware salvo uno sabido malo
    // (el de 96 MHz con 2 en `PULLCLKS`).
    let del_firmware = matches!(chip.familia, Familia::TigerLake | Familia::RocketLake)
        && firmware != 0
        && firmware != FRECUENCIA_GEN12 | 2 << 11;
    if chip.pantalla >= 12 && !del_firmware { FRECUENCIA_GEN12 } else { firmware }
}

/// Enciende lo que el códec necesita para contestar. Devuelve el reloj de la
/// pantalla en kHz (0: no se sabe).
pub fn dar_corriente(m: &Mmio, chip: &Chip, frecuencia: u32) -> Result<u32, Fallo> {
    pozos::audio(m, chip)?;
    if frecuencia != 0 {
        m.escribir(FRECUENCIA, frecuencia);
    }
    if chip.pantalla >= 10 {
        m.cambiar(PINES, 0, PINES_ENCENDIDOS);
    }
    let cdclk = pozos::reloj_pantalla_khz(m, chip).unwrap_or(0);
    if chip.familia == Familia::GeminiLake && cdclk != 0 && cdclk < CDCLK_MINIMO_GLK {
        return Err(Fallo::no_soportado(&alloc::format!(
            "el sonido por el cable con el reloj de la pantalla (CDCLK) en {cdclk} kHz: necesita {CDCLK_MINIMO_GLK} y no se sabe cambiarlo"
        )));
    }
    Ok(cdclk)
}

/// Pone o quita la señal de despertar del códec (se quita siempre antes).
pub fn despertar(m: &Mmio, si: bool) {
    m.cambiar(DIAGNOSTICO, SENAL_DESPERTAR, 0);
    nv::hilo::dormir(Duracion::desde_ms(1));
    if si {
        m.cambiar(DIAGNOSTICO, 0, SENAL_DESPERTAR);
        nv::hilo::dormir(Duracion::desde_ms(1));
    }
}

fn reloj_hdmi(khz: u32) -> u32 {
    let tabla = [25_175u32, 25_200, 27_000, 27_027, 54_000, 54_054, 74_176, 74_250, 148_352, 148_500, 296_703, 297_000, 593_407, 594_000];
    let mejor = tabla.iter().enumerate().min_by_key(|&(_, &t)| t.abs_diff(khz));
    mejor.map_or(1, |(i, _)| i as u32)
}

pub fn encender(m: &Mmio, chip: &Chip, transcodificador: u8, displayport: bool, pixel_khz: u32, eld: &[u8]) {
    let b = u32::from(transcodificador) * 0x100;
    if chip.pantalla >= 10 {
        m.cambiar(PINES, 0, PINES_ENCENDIDOS);
    }
    let r = CONFIG + b;
    let valor = if displayport { CONFIG_N_DE_TABLA } else { reloj_hdmi(pixel_khz) << 16 };
    m.cambiar(r, CONFIG_N_DE_TABLA | CONFIG_N_A_MANO | CONFIG_N | CONFIG_RELOJ, valor);
    let n = u32::from(transcodificador) * 4;
    m.cambiar(PRESENCIA, 1 << n, 1 << (n + 2));
    // El ELD, desde el principio del búfer y con ceros detrás.
    m.cambiar(ELD_CONTROL + b, ELD_DIRECCION, 0);
    let tam = (m.leer(ELD_CONTROL + b) >> 10 & 0x1f).clamp(1, 24);
    for i in 0..tam as usize {
        let mut palabra = [0u8; 4];
        for (j, o) in palabra.iter_mut().enumerate() {
            *o = eld.get(i * 4 + j).copied().unwrap_or(0);
        }
        m.escribir(ELD_DATOS + b, u32::from_le_bytes(palabra));
    }
    // Válido: el códec avisa al sonido.
    m.cambiar(PRESENCIA, 0, 1 << n);
}

pub fn apagar(m: &Mmio, transcodificador: u8) {
    let n = u32::from(transcodificador) * 4;
    m.cambiar(PRESENCIA, 1 << n, 0);
    m.cambiar(PRESENCIA, 1 << (n + 2), 0);
}
