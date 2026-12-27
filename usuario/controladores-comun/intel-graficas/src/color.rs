//! El color de una tubería: la matriz (CSC) y después la tabla de gama de 1024
//! entradas de 10 bits, el fondo y la profundidad con que sale la imagen.

use controlador::familias::video::Gama;

use crate::chip::Chip;
use crate::mmio::Mmio;
use crate::tiempos::tub;

const CSC_COEF: u32 = 0x49010;
const CSC_MODE: u32 = 0x49028;
const CSC_PREOFF: u32 = 0x49030;
const CSC_POSTOFF: u32 = 0x49040;
/// Desde Ice Lake la matriz se enciende en su propio registro.
const CSC_ENCENDIDA: u32 = 1 << 31;

const GAMMA_MODE: u32 = 0x4a480;
const GAMMA_10_BITS: u32 = 1;
const GAMMA_DESPUES_DE_CSC: u32 = 1 << 30;
const PALETA_INDICE: u32 = 0x4a400;
const PALETA_DATO: u32 = 0x4a404;
const PALETA_AVANZA: u32 = 1 << 15;
/// Los topes de la curva por encima de 1.
const PALETA_TOPE: u32 = 0x4a420;
const PALETA_TOPE2: u32 = 0x4a430;

/// Antes de Ice Lake la gama y la matriz se encienden en el color de fondo.
const FONDO: u32 = 0x70034;
const FONDO_GAMA: u32 = 1 << 31;
const FONDO_CSC: u32 = 1 << 30;

const PIPE_MISC: u32 = 0x70030;
const MISC_PRECISION_HDR: u32 = 1 << 23;
const MISC_REDONDEO: u32 = 1 << 8;
const MISC_TRAMADO: u32 = 1 << 4;

/// Las entradas de la gama que se anuncian.
pub const ENTRADAS: u32 = 1024;

/// Un coeficiente en coma fija con 32 bits de fracción, al formato del CSC:
/// signo, exponente y mantisa de 9 bits.
fn coeficiente(v: i64) -> u32 {
    const UNO: u64 = 1 << 32;
    let signo = if v < 0 { 1u32 << 15 } else { 0 };
    let a = v.unsigned_abs().min(4 * UNO - 1);
    let (exponente, bits) = match a {
        _ if a < UNO / 8 => (3, 12),
        _ if a < UNO / 4 => (2, 11),
        _ if a < UNO / 2 => (1, 10),
        _ if a < UNO => (0, 9),
        _ if a < 2 * UNO => (7, 8),
        _ => (6, 7),
    };
    let mantisa = ((a >> (32 - bits - 3)).saturating_add(4).min(0xfff) as u32) & 0xff8;
    signo | exponente << 12 | mantisa
}

/// Pone la matriz y la gama de la tubería; `None` en cada una, identidad.
pub fn programar(m: &Mmio, chip: &Chip, tuberia: u8, matriz: Option<&[i64; 9]>, gama: Option<&Gama>) {
    let b = u32::from(tuberia) * 0x100;
    let p = u32::from(tuberia) * 0x800;
    if let Some(c) = matriz {
        for i in 0..3 {
            m.escribir(CSC_PREOFF + b + i * 4, 0);
            m.escribir(CSC_POSTOFF + b + i * 4, 0);
        }
        for (fila, f) in c.as_chunks::<3>().0.iter().enumerate() {
            let r = CSC_COEF + b + fila as u32 * 8;
            m.escribir(r, coeficiente(f[0]) << 16 | coeficiente(f[1]));
            m.escribir(r + 4, coeficiente(f[2]) << 16);
        }
    }
    let gama = gama.filter(|g| g.rojo.len() >= 2 && g.verde.len() == g.rojo.len() && g.azul.len() == g.rojo.len());
    if let Some(g) = gama {
        m.escribir(PALETA_INDICE + p, 0);
        m.escribir(PALETA_INDICE + p, PALETA_AVANZA);
        let n = g.rojo.len();
        for i in 0..ENTRADAS as usize {
            let pos = i * (n - 1) / (ENTRADAS as usize - 1);
            let diez = |v: &[u16]| v.get(pos).map_or(0, |&x| u32::from(x >> 6));
            m.escribir(PALETA_DATO + p, diez(&g.rojo) << 20 | diez(&g.verde) << 10 | diez(&g.azul));
        }
        m.escribir(PALETA_INDICE + p, 0);
        for i in 0..3 {
            m.escribir(PALETA_TOPE + p + i * 4, 1 << 16);
            if chip.pantalla >= 10 {
                m.escribir(PALETA_TOPE2 + p + i * 4, 1 << 16);
            }
        }
    }
    let modo_gama = if gama.is_some() { GAMMA_10_BITS } else { 0 };
    if chip.pantalla >= 11 {
        m.escribir(GAMMA_MODE + p, modo_gama | if gama.is_some() { GAMMA_DESPUES_DE_CSC } else { 0 });
        m.escribir(CSC_MODE + b, if matriz.is_some() { CSC_ENCENDIDA } else { 0 });
    } else {
        m.escribir(GAMMA_MODE + p, modo_gama);
        m.escribir(CSC_MODE + b, 0);
        let v = if gama.is_some() { FONDO_GAMA } else { 0 } | if matriz.is_some() { FONDO_CSC } else { 0 };
        m.cambiar(FONDO + tub(tuberia), FONDO_GAMA | FONDO_CSC, v);
    }
}

/// Bits por color que saca la tubería hacia el transcodificador. Si la imagen
/// se compone con más, se trama. `hdr`: más precisión por dentro.
pub fn profundidad(m: &Mmio, chip: &Chip, tuberia: u8, bits: u8, hdr: bool) {
    let codigo = match bits {
        10 => 1,
        6 => 2,
        _ => 0,
    };
    let mut v = codigo << 5;
    if bits == 6 {
        v |= MISC_TRAMADO;
    }
    if chip.pantalla >= 11 && hdr {
        v |= MISC_PRECISION_HDR;
    }
    if chip.pantalla >= 12 {
        v |= MISC_REDONDEO;
    }
    m.escribir(PIPE_MISC + tub(tuberia), v);
}
