//! Formación de haces, del lado que la recibe: cuando el punto sabe dirigir su
//! señal, el chip le contesta los sondeos con cómo le llega cada antena. El MAC
//! lo hace solo una vez que sabe quién sondea (hoja I-094). Con un usuario en
//! los 88xxA, el 8814A, el 8822B, el 8822C y el 8821C; con varios a la vez, en
//! estos tres últimos.

use controlador::familias::wifi::Mac;

use crate::chip::Chip;
use crate::equipo::Equipo;
use crate::phy::{aplicar, campo};

/// Quién sondea y cómo.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Formador {
    pub mac: Mac,
    pub aid: u16,
    /// Atiende a varios a la vez.
    pub multiple: bool,
    /// Antenas con las que sondea, menos una.
    dimensiones: u8,
}

fn con_varios(chip: Chip) -> bool {
    matches!(chip, Chip::R8822b | Chip::R8822c | Chip::R8821c)
}

/// Los bits del elemento VHT con los que el chip dice que sabe recibirla.
pub fn capacidad(chip: Chip, flujos: usize) -> u32 {
    let dimensiones: u32 = match chip {
        Chip::R8723d | Chip::R8703b => return 0,
        // Las que puede contestar además de la primera.
        Chip::R8814a => {
            if flujos >= 3 {
                2
            } else {
                1
            }
        }
        _ => 3,
    };
    (1 << 12) | (dimensiones << 13) | if con_varios(chip) { 1 << 20 } else { 0 }
}

/// Qué hacer con un punto según su elemento VHT; `None` si no forma haces.
pub fn formador(chip: Chip, vht: &[u8; 12], mac: Mac, aid: u16) -> Option<Formador> {
    if matches!(chip, Chip::R8723d | Chip::R8703b) {
        return None;
    }
    let cap = u32::from_le_bytes([vht[0], vht[1], vht[2], vht[3]]);
    let multiple = con_varios(chip) && cap & (1 << 19) != 0;
    if !multiple && cap & (1 << 11) == 0 {
        return None;
    }
    Some(Formador { mac, aid, multiple, dimensiones: ((cap >> 16) & 7) as u8 })
}

/// Lo que los 8822B, 8822C y 8821C tienen puesto de partida para sondeos.
fn partida(e: &mut Equipo) {
    // Reintentos de varios usuarios, apagado hasta que haya sondeo y sin grupos.
    let v = e.regs.l32(0x14c0);
    e.regs.e32(0x14c0, ((v | (1 << 16)) & !0xf000 & !(1 << 7) & !0x3f) | 0xa000);
    e.regs.e8(0x167c, 0x70);
    e.regs.e16(0x1680, 0);
    e.regs.poner32(0x042c, 1 << 30);
    e.regs.e8(0x045f, 0x10);
    // El informe sale a 6 Mb/s hasta saber con qué señal se oye.
    campo(e, 0x06dc, 0x3f00_0000, 0x04);
}

fn escribir_mac(e: &mut Equipo, mac: Mac) {
    for (i, b) in mac.into_iter().enumerate() {
        e.regs.e8(0x06e4 + i as u32, b);
    }
}

/// `recepcion` es cuántas cadenas (o flujos) oyen.
pub fn poner(e: &mut Equipo, f: &Formador, recepcion: u8) {
    let chip = e.chip();
    let nc = u32::from(recepcion.saturating_sub(1).min(7));
    // Libro de códigos de 802.11ac, sin agrupar portadoras.
    let parametros = |coeficientes: u32, nr: u32| (coeficientes << 10) | (1 << 8) | (nr << 3) | nc;
    match chip {
        Chip::R8812a | Chip::R8821a => {
            // El contenido del informe, según las cadenas del chip.
            e.regs.e32(0x09b4, if recepcion >= 2 { 0 } else { 0x0108_1008 });
            e.regs.e8(0x0718, 0xcb);
            escribir_mac(e, f.mac);
            let v = parametros(0, 1);
            for d in [0x06f4, 0x06f8, 0x06fc] {
                e.regs.e32(d, v | (v << 16));
            }
            e.regs.e8(0x071b, 0x50);
        }
        _ => {
            if con_varios(chip) {
                partida(e);
            }
            escribir_mac(e, f.mac);
            if f.multiple {
                let p_aid = (u16::from(f.mac[5]) << 1) | u16::from(f.mac[4] >> 7);
                e.regs.e16(0x06ea, p_aid);
                e.regs.e16(0x06f4, parametros(0, 1) as u16);
                let v = e.regs.l16(0x1680) & 0xc000;
                e.regs.e16(0x1680, v | (f.aid & 0x0fff));
                sondeo_de_varios(e);
            } else {
                let v = e.regs.l8(0x0718);
                e.regs.e8(0x0718, (v & !0x9f) | 0x9b);
                e.regs.e16(0x06f4, parametros(3, u32::from(f.dimensiones)) as u16);
                e.regs.e8(0x071b, 0x70);
                if chip == Chip::R8814a {
                    aplicar(e, &[(0x0718, 0x0000_ff00, 2), (0x0718, 0x00ff_0000, 2)]);
                    e.regs.e8(0x0718, 0xdb);
                    e.regs.e8(0x071b, 0x40);
                }
            }
        }
    }
}

fn sondeo_de_varios(e: &mut Equipo) {
    // El informe va al ancho del sondeo, o en 20 MHz en el 8822C.
    let ancho: u32 = if e.chip() == Chip::R8822c { 0 } else { 1 };
    // Con la tasa del sondeo y como estación.
    let psf = (e.regs.l32(0x06dc) | (1 << 30) | (ancho << 13)) & !(1 << 12);
    let v = e.regs.l8(0x0718);
    e.regs.e8(0x0718, (v & !0x9f) | 0x9b);
    e.regs.e8(0x071b, 0x26);
    e.regs.quitar8(0x068a, 1 << 4);
    e.regs.e32(0x06dc, psf);
    // Las tramas de acción sin acuse; las de sondeo las deja pasar el filtro
    // de control, que pone quien filtra.
    e.regs.poner16(0x06a0, 1 << 14);
}

/// Los bits del filtro de control que necesita el sondeo de varios.
pub const FILTRO_DE_SONDEO: u16 = (1 << 4) | (1 << 5);

pub fn quitar(e: &mut Equipo, f: &Formador) {
    let chip = e.chip();
    escribir_mac(e, [0; 6]);
    if matches!(chip, Chip::R8812a | Chip::R8821a) {
        e.regs.e8(0x0718, 0xc8);
        return;
    }
    let v = e.regs.l8(0x0718);
    e.regs.e8(0x0718, (v & !0x9f) | 0x98);
    e.regs.e16(0x06f4, 0);
    if f.multiple {
        e.regs.e16(0x06ea, 0);
        e.regs.e16(0x1680, 0);
        e.regs.e8(0x14c0, 0);
        e.regs.quitar8(0x0718, 0x9f);
    }
}

/// La tabla de grupos que manda el punto: a cuáles pertenece esta estación y en
/// qué posición está en cada uno (la trama `Group ID Management`, sin sus dos
/// primeros bytes).
pub fn grupos(e: &mut Equipo, tabla: &[u8; 24]) {
    let palabra = |i: usize| u32::from_le_bytes([tabla[i], tabla[i + 1], tabla[i + 2], tabla[i + 3]]);
    let v = e.regs.l8(0x14c0) & !0x3f;
    e.regs.e8(0x14c0, (v | 0x03) & !0x80);
    let selector = e.regs.l8(0x14c1) & 0xf8;
    // Dos mitades de 32 grupos, cada una con sus dos palabras de posiciones.
    for mitad in 0..2 {
        e.regs.e8(0x14c1, selector | mitad as u8);
        e.regs.e32(0x14c4, palabra(4 * mitad));
        e.regs.e32(0x14c8, palabra(8 + 8 * mitad));
        e.regs.e32(0x14cc, palabra(12 + 8 * mitad));
    }
}

/// La tasa con que sale el informe sigue a la señal. Se llama tras ajustar las
/// tasas de respuesta, que la pisan.
pub fn ritmo(e: &mut Equipo, buena_senal: bool) {
    if !con_varios(e.chip()) {
        return;
    }
    let mut v = 0x0b00_0000;
    if e.chip() == Chip::R8822c {
        v |= 1 << 15;
    }
    let psf = e.regs.l32(0x06dc) & !0x3f00_0000;
    e.regs.e32(0x06dc, psf | v);
    // Con buena señal, 54 Mb/s entre las de respuesta.
    campo(e, 0x0440, 1 << 11, u32::from(buena_senal));
}
