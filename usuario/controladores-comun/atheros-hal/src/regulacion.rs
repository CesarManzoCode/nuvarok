//! Qué límites de la EEPROM rigen: el grupo (FCC, ETSI, MKK) sale de la región
//! que dé el servicio y, si no la sabe, del dominio grabado en la EEPROM. Con él
//! se busca en las tablas CTL el máximo de cada borde de banda.

use controlador::familias::wifi::Region;

use crate::tablas::dominios::{PAISES, PARES};

/// Los bits de grupo de un índice CTL.
pub mod grupo {
    pub const FCC: u8 = 0x10;
    pub const ETSI: u8 = 0x30;
    pub const MKK: u8 = 0x40;
    /// Sin grupo: vale el menor de todos.
    pub const NINGUNO: u8 = 0xe0;
}

/// El modo (los 4 bits bajos de un índice CTL).
pub mod modo {
    pub const A: u8 = 0;
    pub const B: u8 = 1;
    pub const G: u8 = 2;
    pub const HT20_2G: u8 = 5;
    pub const HT20_5G: u8 = 6;
    pub const HT40_2G: u8 = 7;
    pub const HT40_5G: u8 = 8;
}

/// Potencia sin límite, en medios dBm.
pub const MAXIMA: u8 = 63;

const CON_PAIS: u16 = 0x8000;

fn pais_de(dominio: u16) -> Option<&'static (u16, u16, [u8; 2])> {
    if dominio & CON_PAIS != 0 {
        PAISES.iter().find(|p| p.0 == dominio & !CON_PAIS)
    } else {
        PAISES.iter().find(|p| p.1 == dominio)
    }
}

/// El país que dice la EEPROM, o `00` si es un dominio de varios.
pub fn pais(dominio: u16) -> [u8; 2] {
    if dominio & CON_PAIS != 0 { pais_de(dominio).map_or(*b"00", |p| p.2) } else { *b"00" }
}

/// `radar` es el de `Region`: 1 FCC, 2 ETSI, 3 Japón, 0 sin saber.
pub fn grupo(dominio: u16, radar: u8, es_5g: bool) -> u8 {
    match radar {
        1 => return grupo::FCC,
        2 => return grupo::ETSI,
        3 => return grupo::MKK,
        _ => {}
    }
    let regdmn = if dominio & CON_PAIS != 0 {
        match pais_de(dominio) {
            Some(p) => p.1,
            None => return grupo::NINGUNO,
        }
    } else {
        // Los dominios 0x60 a 0x6f son «todo el mundo»: ninguno en particular.
        if dominio == 0 || dominio & 0xfff0 == 0x60 {
            return grupo::NINGUNO;
        }
        dominio
    };
    match PARES.iter().find(|p| p.0 == regdmn) {
        Some(p) => {
            let g = if es_5g { p.1 } else { p.2 };
            if g == 0xff { grupo::NINGUNO } else { g }
        }
        None => grupo::NINGUNO,
    }
}

/// Un borde de banda de una tabla CTL: el canal codificado y `potencia | marcas`.
#[derive(Clone, Copy, Debug, Default)]
pub struct Borde {
    pub canal: u8,
    pub dato: u8,
}

/// La frecuencia de un canal codificado de la EEPROM.
pub fn frecuencia(codigo: u8, es_2g: bool) -> u16 {
    if es_2g { 2300 + u16::from(codigo) } else { 4800 + 5 * u16::from(codigo) }
}

/// El máximo (medios dBm) que ponen los bordes de una tabla en `mhz`.
pub fn maximo_en(mhz: u16, bordes: &[Borde], es_2g: bool) -> u8 {
    for (i, b) in bordes.iter().enumerate() {
        if b.canal == 0xff {
            break;
        }
        let f = frecuencia(b.canal, es_2g);
        if mhz == f {
            return b.dato & 0x3f;
        }
        if i > 0 && mhz < f {
            let anterior = bordes[i - 1];
            if frecuencia(anterior.canal, es_2g) < mhz && anterior.dato >> 6 != 0 {
                return anterior.dato & 0x3f;
            }
            break;
        }
    }
    MAXIMA
}

/// El límite CTL en `mhz` para un modo: `indices` son los de la EEPROM (0 corta)
/// y `bordes(i)` los de la tabla `i` para las cadenas en uso.
pub fn limite(grupo: u8, modo: u8, indices: &[u8], bordes: impl Fn(usize) -> [Borde; 8], mhz: u16, es_2g: bool) -> u8 {
    let buscado = grupo & 0xf0 | modo & 0x0f;
    let mut maximo = MAXIMA;
    for (i, &indice) in indices.iter().enumerate() {
        if indice == 0 {
            break;
        }
        if buscado != indice && buscado != indice & 0x0f | grupo::NINGUNO {
            continue;
        }
        let este = maximo_en(mhz, &bordes(i), es_2g);
        if grupo == grupo::NINGUNO {
            maximo = maximo.min(este);
        } else {
            return este;
        }
    }
    maximo
}

/// Lo más que se puede transmitir en `mhz`, en medios dBm.
pub fn limite_de_canal(region: Option<&Region>, mhz: u16, pedida: Option<i8>) -> u8 {
    let de_region = region.and_then(|r| r.canales.iter().find(|c| c.mhz == mhz)).map_or(MAXIMA, |c| {
        (i32::from(c.potencia_max).max(0) * 2).min(i32::from(MAXIMA)) as u8
    });
    let de_quien = pedida.map_or(MAXIMA, |p| (i32::from(p).max(0) * 2).min(i32::from(MAXIMA)) as u8);
    de_region.min(de_quien)
}
