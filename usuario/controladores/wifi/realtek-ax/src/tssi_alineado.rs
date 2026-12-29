//! El alineado fino del lazo de potencia: se emiten tramas de prueba a dos
//! potencias, se lee lo que midió el lazo y con la diferencia se corrigen los
//! puntos de alineamiento de la cadena. Solo el 8852B y el 8852BT lo hacen; los
//! demás se quedan con los valores de tabla.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::espera;
use realtek_wifi::Regs;

use crate::banda_base::{escribir, leer, poner, poner_campo, quitar, rf_leer};
use crate::chip::Chip;
use crate::sintonia::Sintonia;
use crate::transporte::Bus;
use crate::tssi_trama::TRAMA_DE_PRUEBA;

/// Los cuatro registros de alineamiento de la cadena A; los de la B van 0x2000
/// más allá.
const ALINEAMIENTO: [u32; 4] = [0x5630, 0x5634, 0x563c, 0x5640];
/// Lo que se cambia para emitir y se repone después.
const RESPALDO: [u32; 16] = [
    0x5820, 0x7820, 0x4978, 0x58e4, 0x78e4, 0x49c0, 0x0d18, 0x0d80, 0x458c, 0x49c4, 0x45b4, 0x12ac, 0x12b0, 0x32ac,
    0x32b0, 0x4594,
];
/// Las dos potencias de prueba: con la cadena sola y con las dos.
const POTENCIAS: [i32; 2] = [48, 20];

/// Lo ya medido desde que se levantó la radio.
#[derive(Default)]
pub struct Alineado {
    /// (canal, cadena, registros).
    por_canal: Vec<(u8, u8, [u32; 4])>,
    /// Lo último de cada banda (2,4 y los tres tramos de 5 GHz), por cadena.
    por_banda: [[Option<[u32; 4]>; 4]; 2],
    /// La medida que no salió, por contar.
    pub aviso: Option<String>,
}

fn banda(canal: u8) -> usize {
    match canal {
        36..=64 => 1,
        100..=144 => 2,
        149..=177 => 3,
        _ => 0,
    }
}

fn poner_guardado(r: &mut Regs<Bus>, cadena: u8, v: [u32; 4]) {
    for (dir, v) in ALINEAMIENTO.into_iter().zip(v) {
        escribir(r, dir + u32::from(cadena) * 0x2000, v);
    }
}

/// Enciende o apaga el generador de tramas: cien tramas cada 5000.
fn generador(r: &mut Regs<Bus>, si: bool, cinco: bool) {
    if !si {
        poner_campo(r, 0x09c4, 1 << 4, 0);
        poner_campo(r, 0x0c3c, 1 << 9, 0);
        if !cinco {
            quitar(r, 0x2344, 1 << 31);
        }
        return;
    }
    poner_campo(r, 0x0980, 1 << 0, 1);
    poner_campo(r, 0x0980, 1 << 16, 1);
    poner_campo(r, 0x0988, 0x0fff, 0x3f);
    poner_campo(r, 0x0704, 1 << 1, 0);
    poner_campo(r, 0x0c3c, 1 << 9, 1);
    poner(r, 0x2344, 1 << 31);
    poner_campo(r, 0x0704, 1 << 1, 1);
    poner_campo(r, 0x09c4, 1 << 4, 1);
    poner_campo(r, 0x09c4, 0xffff_ff00, 5000);
    escribir(r, 0x09c8, 100);
    poner_campo(r, 0x09c0, 1 << 0, 1);
    poner_campo(r, 0x09c0, 1 << 0, 0);
}

/// Prepara el envío por la cadena `cadena` (o deja los caminos como están, con
/// `None`) a la potencia dada.
fn caminos(r: &mut Regs<Bus>, cadena: Option<u8>, potencia: i32) {
    for &(dir, mascara, dato) in TRAMA_DE_PRUEBA {
        poner_campo(r, dir, mascara, dato);
    }
    poner_campo(r, 0x09a4, 0x1c, 7);
    let reinicio = match cadena {
        Some(c) => {
            let uno = u32::from(c) + 1;
            poner_campo(r, 0x458c, 0xf000_0000, uno);
            poner_campo(r, 0x45b4, 0x001e_0000, 0);
            poner_campo(r, 0x49c4, 0xf, uno);
            poner_campo(r, 0x49c0, 0x0003_c000, uno);
            poner_campo(r, 0x49c0, 0x003c_0000, uno);
            poner_campo(r, 0x0d18, 0x300, 0);
            poner_campo(r, 0x0d18, 0x0060_0000, 0);
            poner_campo(r, 0x0d80, 0x3fc0, 4);
            poner_campo(r, 0x0d80, 0x0001_c000, 0);
            poner_campo(r, 0x0d80, 0x0380_0000, 0);
            if c == 0 { 0x58dc } else { 0x78dc }
        }
        None => 0x78dc,
    };
    poner_campo(r, reinicio, 0xc000_0000, 1);
    poner_campo(r, reinicio, 0xc000_0000, 3);
    poner_campo(r, 0x09a4, 1 << 16, 1);
    poner_campo(r, 0x4594, 0x7fc0_0000, potencia as u32);
}

/// Lo que midió el lazo a cada una de las dos potencias.
fn medir(r: &mut Regs<Bus>, cadena: u8, cinco: bool) -> Option<[i32; 2]> {
    let c = u32::from(cadena) * 0x2000;
    let mut medidas = [0i32; 2];
    for (i, (v, potencia)) in medidas.iter_mut().zip(POTENCIAS).enumerate() {
        quitar(r, 0x5820 + c, 1 << 31);
        poner(r, 0x5820 + c, 1 << 31);
        caminos(r, (i == 0).then_some(cadena), potencia);
        generador(r, true, cinco);
        let dir = 0x1c18 + c;
        let lista = espera::hasta(100_000, || leer(r, dir) & 1 << 16 != 0);
        *v = (leer(r, dir) & 0x1ff) as i32;
        generador(r, false, cinco);
        if !lista {
            return None;
        }
    }
    Some(medidas)
}

/// El valor de tabla de un punto: diez bits, con el signo en el noveno.
fn de_tabla(v: u32, desde: u32) -> i32 {
    ((((v >> desde) & 0x3ff) << 23) as i32) >> 23
}

/// Mide la cadena y corrige sus puntos. No puede haber envíos en curso.
fn medir_y_corregir(r: &mut Regs<Bus>, chip: Chip, cadena: u8, cinco: bool) -> Option<[u32; 4]> {
    let c = u32::from(cadena) * 0x2000;
    // Se espera a que las dos radios dejen de emitir.
    for radio in 0..2u8 {
        if !espera::hasta(5_000, || matches!(rf_leer(r, chip, radio, 0, 0xf_0000), Ok(m) if m != 2)) {
            return None;
        }
    }
    let respaldo = RESPALDO.map(|d| leer(r, d));
    let potencia_por_mac = leer(r, 0x09a4) & 1 << 16;
    // Promedios del lazo para medir.
    for base in [0x5800, 0x7800] {
        poner_campo(r, base + 0x20, 0xf000, 8);
        poner_campo(r, base + 0xe4, 0x3800, 2);
    }
    let medidas = medir(r, cadena, cinco);
    let nuevo = medidas.map(|[sola, ambas]| {
        let base = leer(r, ALINEAMIENTO[0] + c);
        // Cuánto se apartó del valor de tabla el primer punto; los otros dos se
        // corren lo mismo.
        let primero = sola - (POTENCIAS[0] - POTENCIAS[1]) * 2 - ambas + de_tabla(base, 20);
        let desvio = primero - de_tabla(base, 20);
        let diez = |v: i32| v as u32 & 0x3ff;
        let v = diez(primero) << 20 | diez(de_tabla(base, 10) + desvio) << 10 | diez(de_tabla(base, 0) + desvio);
        for d in [ALINEAMIENTO[0], ALINEAMIENTO[2]] {
            poner_campo(r, d + c, 0x3fff_ffff, v);
        }
        ALINEAMIENTO.map(|d| leer(r, d + c))
    });
    for (d, v) in RESPALDO.into_iter().zip(respaldo) {
        escribir(r, d, v);
    }
    // El generador queda suelto y la potencia vuelve a quien la tenía.
    poner_campo(r, 0x0980, 1 << 0, 0);
    poner_campo(r, 0x0980, 1 << 16, 0);
    poner_campo(r, 0x0988, 0x0fff, 0);
    poner_campo(r, 0x0994, 0xf0, 0);
    poner_campo(r, 0x09a4, 1 << 10, 0);
    poner_campo(r, 0x09a4, 0x1c, 0);
    poner_campo(r, 0x09a4, 1 << 16, u32::from(potencia_por_mac != 0));
    nuevo
}

impl Alineado {
    /// Alinea las cadenas en el canal puesto, antes de encender el lazo. Con
    /// `completa` en falso (al recorrer canales) solo se repone lo medido en la
    /// banda.
    pub fn en_el_canal(&mut self, r: &mut Regs<Bus>, chip: Chip, s: &Sintonia, completa: bool) {
        if !matches!(chip, Chip::R8852b | Chip::R8852bt) {
            return;
        }
        let b = banda(s.central);
        for cadena in 0..2u8 {
            let de_banda = self.por_banda.get(usize::from(cadena)).and_then(|p| p.get(b)).copied().flatten();
            if !completa {
                if let Some(v) = de_banda {
                    poner_guardado(r, cadena, v);
                }
                continue;
            }
            // El 8852B guarda además lo de cada canal y no vuelve a emitir.
            let de_canal = self.por_canal.iter().find(|x| x.0 == s.central && x.1 == cadena).map(|x| x.2);
            if let Some(v) = de_canal {
                poner_guardado(r, cadena, v);
                continue;
            }
            let Some(v) = medir_y_corregir(r, chip, cadena, s.cinco) else {
                self.aviso = Some(format!(
                    "el lazo de potencia de la cadena {} no dio medida en el canal {}: quedan los valores de tabla",
                    cadena, s.central
                ));
                continue;
            };
            if let Some(x) = self.por_banda.get_mut(usize::from(cadena)).and_then(|p| p.get_mut(b)) {
                *x = Some(v);
            }
            if chip == Chip::R8852b {
                self.por_canal.push((s.central, cadena, v));
            }
        }
    }
}
