//! En qué canal y con qué ancho opera una red, según sus elementos, y las clases de
//! operación (tabla E-4 de 802.11).

use alloc::vec::Vec;

use controlador::familias::wifi::{Ancho, Banda, Canal, mhz_de, numero_de};

use crate::elementos::{elemento, elemento_extendido, ext, id};
use crate::{u16le, u32le};

/// El centro del bloque de ese ancho que contiene al canal de 20 MHz. En 2.4 GHz no
/// hay bloques; en 6 GHz de 320 MHz se da el primero de los dos que lo contienen.
pub fn bloque(banda: Banda, primario: u16, ancho: Ancho) -> Option<u16> {
    let n = u16::from(numero_de(primario)?);
    let mhz = ancho.mhz();
    if mhz == 20 {
        return Some(primario);
    }
    // Cada 5 MHz es un número: el ancho en números y dónde empieza la cuenta.
    let paso = mhz / 5;
    let desde = match banda {
        Banda::G2 => return None,
        Banda::G5 if mhz == 320 => return None,
        Banda::G5 if (36..=144).contains(&n) => 36,
        Banda::G5 if (149..=177).contains(&n) => 149,
        Banda::G6 if n != 2 && n <= 233 => 1,
        _ => return None,
    };
    let inicio = (n - desde) / paso * paso + desde;
    let ultimo = inicio + paso - 4;
    let tope = match banda {
        // De 68 a 96 no hay canales de 20 MHz.
        Banda::G5 if inicio < 100 && ultimo > 64 && inicio >= 68 => return None,
        Banda::G5 if desde == 36 => 144,
        Banda::G5 => 177,
        _ => 233,
    };
    if ultimo > tope {
        return None;
    }
    let base = if banda == Banda::G5 { 5000 } else { 5950 };
    Some(base + (inicio + (paso - 4) / 2) * 5)
}

/// El canal con ese centro si es un bloque válido que contiene al primario.
fn armar(banda: Banda, primario: u16, ancho: Ancho, centro: u16, centro2: u16) -> Option<Canal> {
    let c = Canal { banda, primario, ancho, centro, centro2, perforado: 0 };
    let (bajo, alto) = c.bordes();
    // El primario cae en una de sus casillas de 20 MHz.
    let dentro = primario >= bajo.checked_add(10)? && primario <= alto.checked_sub(10)?;
    (dentro && (primario - bajo - 10) % 20 == 0).then_some(c)
}

fn de_40(banda: Banda, primario: u16, donde: u8) -> Option<Canal> {
    match donde & 3 {
        1 => armar(banda, primario, Ancho::M40, primario + 10, 0),
        3 => armar(banda, primario, Ancho::M40, primario - 10, 0),
        _ => None,
    }
}

fn centro_de(banda: Banda, numero: u8) -> u16 {
    let base = if banda == Banda::G6 { 5950 } else { 5000 };
    if numero == 0 { 0 } else { base + 5 * u16::from(numero) }
}

/// El de 80 o 160 MHz que dicen los dos centros de `VHT Operation`, o de la parte de
/// 6 GHz de `HE Operation`.
fn de_dos_centros(banda: Banda, primario: u16, c0: u8, c1: u8) -> Option<Canal> {
    let (a, b) = (centro_de(banda, c0), centro_de(banda, c1));
    match c0.abs_diff(c1) {
        _ if c1 == 0 => armar(banda, primario, Ancho::M80, a, 0),
        8 => armar(banda, primario, Ancho::M160, b, 0),
        d if d > 16 => armar(banda, primario, Ancho::M80Mas80, a, b),
        _ => armar(banda, primario, Ancho::M80, a, 0),
    }
}

/// La información de operación de EHT: control, los dos centros y los subcanales
/// que no se usan.
fn de_eht(banda: Banda, primario: u16, info: &[u8], perforados: bool) -> Option<Canal> {
    let &[control, c0, c1, ..] = info else { return None };
    let (a, b) = (centro_de(banda, c0), centro_de(banda, c1));
    let mut canal = match control & 7 {
        0 => armar(banda, primario, Ancho::M20, a, 0),
        1 => armar(banda, primario, Ancho::M40, a, 0),
        2 => armar(banda, primario, Ancho::M80, a, 0),
        3 => armar(banda, primario, Ancho::M160, b, 0),
        4 => armar(banda, primario, Ancho::M320, b, 0),
        _ => None,
    }?;
    if perforados {
        let mapa = u16le(info, 3)?;
        // El primario no puede estar perforado.
        let mio = (canal.primario - canal.bordes().0) / 20;
        if mapa >> mio & 1 == 0 {
            canal.perforado = mapa;
        }
    }
    Some(canal)
}

/// El canal de una red. `mhz`: en cuál se oyó, por si no lo dice.
pub fn de_red(elementos: &[u8], mhz: u16) -> Option<Canal> {
    let banda = Banda::de_mhz(mhz)?;
    let ht = elemento(elementos, id::OPERACION_HT);
    let he = elemento_extendido(elementos, ext::OPERACION_HE);
    let seis = he.and_then(operacion_6ghz).filter(|_| banda == Banda::G6);
    let numero = match banda {
        Banda::G6 => seis.map(|s| s[0]),
        _ => ht.and_then(|h| h.first().copied()).or_else(|| elemento(elementos, id::CANAL_DS)?.first().copied()),
    };
    // Un canal de 2.4 GHz se oye también en los vecinos: manda lo que dice la red.
    let primario = numero.and_then(|n| mhz_de(banda, n)).unwrap_or(mhz);
    let mut canal = Canal::de_20(primario)?;
    match (banda, seis) {
        (Banda::G6, Some([_, control, c0, c1, _])) => {
            canal = match control & 3 {
                0 => Some(canal),
                1 => armar(banda, primario, Ancho::M40, centro_de(banda, c0), 0),
                2 => armar(banda, primario, Ancho::M80, centro_de(banda, c0), 0),
                _ => de_dos_centros(banda, primario, c0, c1),
            }
            .unwrap_or(canal);
        }
        _ => {
            let Some(h) = ht.filter(|h| h.len() >= 22) else {
                if banda != Banda::G6 {
                    canal.ancho = Ancho::M20SinHt;
                }
                return Some(canal);
            };
            // Con el ancho fijo en 20 el lugar del secundario no cuenta.
            if h[1] & 0x04 != 0 {
                canal = de_40(banda, primario, h[1]).unwrap_or(canal);
            }
            if let (Banda::G5, Some(&[ancho, c0, c1, ..])) = (banda, elemento(elementos, id::OPERACION_VHT)) {
                canal = match ancho {
                    1 => de_dos_centros(banda, primario, c0, c1),
                    // Las dos formas viejas de decirlo.
                    2 => armar(banda, primario, Ancho::M160, centro_de(banda, c0), 0),
                    3 => armar(banda, primario, Ancho::M80Mas80, centro_de(banda, c0), centro_de(banda, c1)),
                    _ => None,
                }
                .unwrap_or(canal);
            }
        }
    }
    if let Some(e) = elemento_extendido(elementos, ext::OPERACION_EHT) {
        // Banderas, cuatro bytes de MCS y, si se anuncia, la información.
        if let (Some(&b), Some(info)) = (e.first(), e.get(5..)) {
            if b & 1 != 0 {
                canal = de_eht(banda, primario, info, b & 2 != 0).unwrap_or(canal);
            }
        }
    }
    Some(canal)
}

/// Los cinco bytes de la operación en 6 GHz: canal, control, dos centros y tasa.
pub fn operacion_6ghz(he: &[u8]) -> Option<[u8; 5]> {
    let p = u32le(he, 0)?;
    if p & 0x0002_0000 == 0 {
        return None;
    }
    let en = 6 + if p & 0x4000 != 0 { 3 } else { 0 } + if p & 0x8000 != 0 { 1 } else { 0 };
    he.get(en..en + 5)?.try_into().ok()
}

/// El mismo canal, más angosto. Si ya lo es, igual.
pub fn reducir(c: &Canal, a: Ancho) -> Canal {
    if a == Ancho::M20SinHt && c.ancho.mhz() == 20 {
        return Canal { ancho: a, ..*c };
    }
    if c.ancho.mhz() <= a.mhz() && !(c.ancho == Ancho::M80Mas80 && a == Ancho::M160) {
        return *c;
    }
    if a.mhz() == 20 {
        return Canal { ancho: a, centro: c.primario, centro2: 0, perforado: 0, ..*c };
    }
    if c.ancho == Ancho::M80Mas80 && a.mhz() == 160 {
        return Canal { ancho: Ancho::M80, centro2: 0, ..*c };
    }
    let (bajo, _) = c.bordes();
    let w = a.mhz();
    let salto = c.primario.saturating_sub(bajo) / w;
    let casillas = w / 20;
    let perforado = c.perforado >> (salto * casillas).min(15) & ((1u32 << casillas) - 1) as u16;
    // Los bloques angostos con huecos solo valen desde 80 MHz.
    let perforado = if w >= 80 { perforado } else { 0 };
    Canal { ancho: a, centro: bajo + salto * w + w / 2, centro2: 0, perforado, ..*c }
}

/// El más ancho de la red que además admiten `maximo` y la prueba.
pub fn mas_ancho(red: &Canal, maximo: Ancho, admite: impl Fn(&Canal) -> bool) -> Option<Canal> {
    let sin_ht = red.ancho == Ancho::M20SinHt || maximo == Ancho::M20SinHt;
    [Ancho::M320, Ancho::M160, Ancho::M80Mas80, Ancho::M80, Ancho::M40, Ancho::M20]
        .into_iter()
        .filter(|a| a.mhz() <= maximo.mhz() && (*a != Ancho::M80Mas80 || maximo == Ancho::M80Mas80))
        .map(|a| match a {
            Ancho::M20 if sin_ht => reducir(red, Ancho::M20SinHt),
            _ => reducir(red, a),
        })
        .find(|c| (c.ancho != Ancho::M80Mas80 || maximo == Ancho::M80Mas80) && admite(c))
}

/// Un canal del ancho pedido para una red propia.
pub fn propio(primario: u16, ancho: Ancho) -> Option<Canal> {
    let banda = Banda::de_mhz(primario)?;
    match (banda, ancho) {
        (_, Ancho::M20SinHt | Ancho::M20) => Canal::de_20(primario).map(|c| Canal { ancho, ..c }),
        (_, Ancho::M80Mas80) => None,
        (Banda::G2, Ancho::M40) => de_40(banda, primario, if primario <= 2432 { 1 } else { 3 }),
        (Banda::G2, _) => None,
        _ => armar(banda, primario, ancho, bloque(banda, primario, ancho)?, 0),
    }
}

// --- Clases de operación -------------------------------------------------------------------------

/// La banda y el ancho de una clase global.
pub fn de_clase(clase: u8) -> Option<(Banda, Ancho)> {
    Some(match clase {
        81 | 82 => (Banda::G2, Ancho::M20),
        83 | 84 => (Banda::G2, Ancho::M40),
        115 | 118 | 121 | 124 | 125 => (Banda::G5, Ancho::M20),
        116 | 117 | 119 | 120 | 122 | 123 | 126 | 127 => (Banda::G5, Ancho::M40),
        128 | 130 => (Banda::G5, Ancho::M80),
        129 => (Banda::G5, Ancho::M160),
        131 | 136 => (Banda::G6, Ancho::M20),
        132 => (Banda::G6, Ancho::M40),
        133 | 135 => (Banda::G6, Ancho::M80),
        134 => (Banda::G6, Ancho::M160),
        137 => (Banda::G6, Ancho::M320),
        _ => return None,
    })
}

/// La frecuencia de un canal de 20 MHz dicho con su clase.
pub fn mhz_de_clase(clase: u8, numero: u8) -> Option<u16> {
    mhz_de(de_clase(clase)?.0, numero)
}

/// La clase global de un canal.
pub fn clase(c: &Canal) -> Option<u8> {
    let n = c.numero();
    let arriba = c.secundario_arriba();
    Some(match (c.banda, c.ancho) {
        (Banda::G2, Ancho::M20SinHt | Ancho::M20) => if n == 14 { 82 } else { 81 },
        (Banda::G2, Ancho::M40) => if arriba { 83 } else { 84 },
        (Banda::G5, Ancho::M20SinHt | Ancho::M20) => match n {
            36..=48 => 115,
            52..=64 => 118,
            100..=144 => 121,
            149..=177 => 125,
            _ => return None,
        },
        (Banda::G5, Ancho::M40) => {
            let baja = match n {
                36..=48 => 116,
                52..=64 => 119,
                100..=144 => 122,
                149..=177 => 126,
                _ => return None,
            };
            baja + u8::from(!arriba)
        }
        (Banda::G5, Ancho::M80) => 128,
        (Banda::G5, Ancho::M160) => 129,
        (Banda::G5, Ancho::M80Mas80) => 130,
        (Banda::G6, Ancho::M20SinHt | Ancho::M20) => if n == 2 { 136 } else { 131 },
        (Banda::G6, Ancho::M40) => 132,
        (Banda::G6, Ancho::M80) => 133,
        (Banda::G6, Ancho::M160) => 134,
        (Banda::G6, Ancho::M80Mas80) => 135,
        (Banda::G6, Ancho::M320) => 137,
        _ => return None,
    })
}

/// El cuerpo de las clases admitidas: la de ahora y todas las de los canales que se
/// pueden usar.
pub fn clases(actual: &Canal, canales: &[u16]) -> Vec<u8> {
    let mut r = Vec::new();
    r.extend(clase(actual));
    let mut otras: Vec<u8> = canales.iter().filter_map(|m| Canal::de_20(*m)).filter_map(|c| clase(&c)).collect();
    otras.sort_unstable();
    otras.dedup();
    r.extend(otras);
    r
}
