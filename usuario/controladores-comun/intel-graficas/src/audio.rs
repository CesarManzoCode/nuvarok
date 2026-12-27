//! El sonido que acompaña a la imagen por HDMI y DisplayPort: avisarle al
//! códec HDA del chip qué transcodificador lo tiene y dejarle los datos del
//! monitor (ELD) en su búfer. El códec y sus paquetes son del servicio
//! `sonido`, que los lee por los verbos HDA.

use crate::chip::Chip;
use crate::mmio::Mmio;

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
