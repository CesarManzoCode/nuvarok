//! Lo común del modo monitor en los chips con anillos: qué tramas se le piden
//! al MAC y cómo se recorre lo que devuelve en descriptores de enlace.

use alloc::vec::Vec;

use controlador::pci::Coherente;

/// Los cuatro grupos de tramas de la elección de recepción (gestión, gestión,
/// control, control y datos) pidiendo las propias y las ajenas: de cada tres
/// bits, el primero y el tercero.
pub const TODAS: [u32; 4] = [cada_tres(30), cada_tres(18), cada_tres(30), cada_tres(27)];

const fn cada_tres(bits: u32) -> u32 {
    let mut m = 0;
    let mut i = 0;
    while i < bits {
        if i % 3 != 1 {
            m |= 1 << i;
        }
        i += 1;
    }
    m
}

/// El MSDU sigue en el búfer siguiente (`rx_msdu_desc`, `info0`).
const SIGUE: u32 = 1 << 2;

/// Un descriptor de enlace de MSDU: dónde está el que sigue y lo que dice de
/// cada búfer (`info0`), en orden.
pub struct Enlace {
    pub siguiente: (u32, u32),
    pub infos: Vec<u32>,
}

/// Lee el que empieza en el byte `d` de `m`: cabecera de 32 bytes (con la
/// dirección del siguiente en el 4) y seis entradas de 16.
pub fn leer_enlace(m: &Coherente, d: usize) -> Enlace {
    let siguiente = (m.leer32(d + 4), m.leer32(d + 8));
    let mut infos = Vec::new();
    for k in 0..6 {
        let e = d + 32 + k * 16;
        if m.leer32(e) == 0 {
            break;
        }
        infos.push(m.leer32(e + 8));
    }
    Enlace { siguiente, infos }
}

/// Separa los búferes de un MPDU en MSDU: cada uno, con los que lo continúan.
pub fn msdus(buferes: &[(usize, u32)]) -> Vec<Vec<usize>> {
    let mut v: Vec<Vec<usize>> = Vec::new();
    let mut sigue = false;
    for &(i, info) in buferes {
        match v.last_mut() {
            Some(m) if sigue => m.push(i),
            _ => v.push(alloc::vec![i]),
        }
        sigue = info & SIGUE != 0;
    }
    v
}

/// Lo que el MAC da por perdido en un anillo de entrada del reordenador
/// (`info1`): devuelto por error, y el error es de desborde, de largo del MPDU
/// o de vaciado.
pub fn perdido(info1: u32) -> bool {
    info1 & 3 == 0 && matches!((info1 >> 2) & 0x1f, 0 | 1 | 13)
}
