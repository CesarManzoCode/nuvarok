//! El descriptor de envío que va delante de cada trama: de 32 bytes en la
//! primera generación y el 8188E, de 40 en las demás.

use controlador::familias::wifi::{Ancho, TASAS_LEGADAS, Tasa};

use crate::bus::Cola;
use crate::chip::Chip;

/// Número de tasa del chip: 0 a 3 las CCK, 4 a 11 las OFDM y desde 12 las MCS.
pub(crate) const TASA_MCS0: u8 = 0x0c;
pub(crate) const TASA_24M: u8 = 0x08;

pub(crate) fn numero(t: Tasa) -> u8 {
    match t {
        Tasa::Legado { x100k, .. } => TASAS_LEGADAS.iter().position(|&v| v == x100k).unwrap_or(0) as u8,
        Tasa::Ht { mcs, .. } => TASA_MCS0 + mcs.min(15),
        _ => 0,
    }
}

pub(crate) fn tasa(numero: u8, ancho40: bool, gi_corto: bool, preambulo_corto: bool) -> Option<Tasa> {
    if let Some(mcs) = numero.checked_sub(TASA_MCS0) {
        let ancho = if ancho40 { Ancho::M40 } else { Ancho::M20 };
        return (mcs < 16).then_some(Tasa::Ht { mcs, ancho, gi_corto });
    }
    TASAS_LEGADAS.get(usize::from(numero)).map(|&x100k| Tasa::Legado { x100k, preambulo_corto })
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Cifra {
    #[default]
    Ninguna,
    /// WEP y TKIP.
    Rc4,
    Ccmp,
}

pub(crate) struct Pedido {
    pub cola: Cola,
    /// Estación en la tabla de tasas del microcontrolador.
    pub macid: u8,
    pub grupo: bool,
    pub gestion: bool,
    pub datos: bool,
    pub qos: bool,
    pub secuencia: u16,
    pub cifra: Cifra,
    /// La entrada de la memoria de claves para las de grupo de un punto de acceso.
    pub clave_de_grupo: Option<u8>,
    /// La tasa la fija el controlador; `None` la elige el microcontrolador.
    pub tasa: Option<u8>,
    pub reintentos: Option<u8>,
    pub rts: bool,
    pub cts_propio: bool,
    pub agregar: bool,
    /// Separación mínima entre subtramas que pide el receptor (0 a 7).
    pub densidad: u8,
    pub preambulo_corto: bool,
    pub gi_corto: bool,
    /// Si va en 40 MHz: `Some(true)` con el secundario arriba.
    pub ancho40: Option<bool>,
    pub informe: bool,
}

/// Arma el descriptor; devuelve sus palabras y cuántas son.
pub(crate) fn descriptor(chip: Chip, p: &Pedido, largo: u16) -> ([u32; 10], usize) {
    let mut d = [0u32; 10];
    let largos = chip.desc_nuevo();
    let palabras = if largos { 10 } else { 8 };
    // Propietario, primer y último trozo, y difusión.
    let marcas = 0x80 | 0x08 | 0x04 | u32::from(p.grupo);
    d[0] = u32::from(largo) | ((palabras as u32 * 4) << 16) | (marcas << 24);
    d[1] = (p.cola as u32) << 8;
    match p.cifra {
        Cifra::Ninguna => {}
        Cifra::Rc4 => d[1] |= 0x0040_0000,
        Cifra::Ccmp => d[1] |= 0x00c0_0000,
    }
    let mut macid = p.macid;
    if let Some(entrada) = p.clave_de_grupo.filter(|_| p.grupo) {
        d[1] |= 1 << 21;
        macid = entrada;
    }
    if p.agregar {
        d[2] |= u32::from(p.densidad.min(7)) << 20;
    }
    if p.informe {
        d[2] |= 1 << 19;
    }
    // El preámbulo corto existe a 2, 5,5 y 11 Mbit/s; a 1 siempre es largo.
    let corto = p.preambulo_corto && p.tasa.is_none_or(|t| t != 0);
    let protegida = p.agregar || p.rts;
    let tasa_rts = if protegida || p.cts_propio { u32::from(TASA_24M) } else { 0 };
    if largos {
        // El ancho y el intervalo de guarda los pone el microcontrolador, según
        // la tabla de tasas de la estación.
        d[1] |= u32::from(macid);
        d[2] |= if p.agregar { 1 << 12 } else { 1 << 16 };
        d[4] = u32::from(p.tasa.unwrap_or(0));
        if p.datos {
            d[4] |= 0x1f << 8;
        }
        d[9] = u32::from(p.secuencia & 0x0fff) << 12;
        if p.tasa.is_some() {
            d[3] |= 1 << 8;
        }
        if let Some(r) = p.reintentos {
            d[4] |= (1 << 17) | (u32::from(r.min(63)) << 18);
        }
        if corto {
            d[5] |= 1 << 4;
        }
        d[4] |= tasa_rts << 24;
        if protegida {
            d[3] |= (1 << 12) | (1 << 13);
        } else if p.cts_propio {
            d[3] |= 1 << 11;
        }
    } else {
        // La estación, para que el informe de reintentos diga de quién es.
        d[1] |= u32::from(macid & 0x1f);
        d[5] = u32::from(p.tasa.unwrap_or(0));
        // Con el 8188E la tasa la pone siempre el controlador.
        let fija = p.tasa.is_some() || chip == Chip::R8188E;
        if fija {
            d[4] |= 1 << 8;
        }
        if p.datos {
            d[5] |= 0x0001_ff00;
        }
        d[3] = u32::from(p.secuencia & 0x0fff) << 16;
        if chip == Chip::R8188E {
            d[2] |= if p.agregar { 1 << 12 } else { 1 << 16 };
            // Las dos antenas.
            d[2] |= (1 << 24) | (1 << 25);
            d[7] |= 0x2000 << 16;
        } else {
            d[1] |= if p.agregar { 1 << 5 } else { 1 << 6 };
        }
        if let Some(r) = p.reintentos {
            d[5] |= (1 << 17) | (u32::from(r.min(63)) << 18);
        }
        if p.qos {
            d[4] |= 1 << 6;
        }
        // El ancho solo se pide en los datos QoS: lo demás va en 20 MHz.
        if let Some(arriba) = p.ancho40.filter(|_| p.qos) {
            d[4] |= (1 << 25) | if arriba { 1 << 20 } else { 1 << 21 };
        }
        if corto {
            d[4] |= 1 << 24;
        }
        // El intervalo de guarda corto solo existe en las tasas HT: con las demás el
        // chip manda una trama que nadie entiende (E-449).
        if p.gi_corto && p.tasa.is_none_or(|t| t >= TASA_MCS0) {
            d[5] |= 1 << 6;
        }
        d[4] |= tasa_rts;
        if protegida {
            d[4] |= (1 << 12) | (1 << 13);
        } else if p.cts_propio {
            d[4] |= (1 << 11) | (1 << 13);
        }
    }
    // Suma de comprobación: O exclusivo de las 16 medias palabras de las
    // primeras ocho, con el campo de la suma en cero.
    let suma = d.iter().take(8).fold(0u32, |a, &w| a ^ (w & 0xffff) ^ (w >> 16));
    d[7] |= suma;
    (d, palabras)
}
