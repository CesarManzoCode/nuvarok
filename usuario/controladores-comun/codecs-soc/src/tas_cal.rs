//! La calibración de fábrica de los altavoces de un TAS2563 o un TAS2781 tal
//! como la deja el fabricante en variables de UEFI: la resistencia medida de
//! cada uno y sus límites.

use alloc::format;

use biblioteca::interfaz::GuidEfi;

use crate::maquina::Maquina;
use crate::tas::registro;
use crate::tas_dsp::Calibracion;

const LENOVO: GuidEfi = GuidEfi::nuevo(0x1f52_d2a1, 0xbb3a, 0x457d, [0xbc, 0x09, 0x43, 0xa3, 0xf4, 0x31, 0x0a, 0x92]);
const DELL: GuidEfi = GuidEfi::nuevo(0xcc92_382d, 0x6337, 0x41cb, [0xa8, 0x8b, 0x8e, 0xce, 0x74, 0x91, 0xea, 0x9f]);
const HP: GuidEfi = GuidEfi::nuevo(0x02f9_af02, 0x7734, 0x4233, [0xb4, 0x3d, 0x93, 0xfe, 0x5a, 0xa3, 0x5d, 0xb3]);

/// La tabla que marca que un grupo trae direcciones de registros.
const DIRECCIONES: u32 = 0x80;

/// Los cinco registros, en el orden de la variable: resistencia, su inversa,
/// su parte baja, potencia y límite térmico.
pub(crate) type Registros = [u32; 5];

fn por_defecto() -> Registros {
    [registro(0, 0x17, 0x74), registro(0, 0x18, 0x0c), registro(0, 0x18, 0x14), registro(0, 0x13, 0x70), registro(0, 0x18, 0x7c)]
}

/// El TAS2563 guarda cada valor en su variable: `R0_1`, `R0_Low_1`…
pub(crate) fn tas2563(m: &Maquina, posicion: usize) -> Option<Calibracion> {
    let n = posicion.checked_add(1)?;
    let variables = [
        ("R0", registro(0, 0x0f, 0x34)),
        ("R0_Low", registro(0, 0x0f, 0x48)),
        ("InvR0", registro(0, 0x0f, 0x40)),
        ("Power", registro(0, 0x0d, 0x3c)),
        ("TLim", registro(0, 0x10, 0x14)),
    ];
    let mut valores = [(0, [0u8; 4]); 5];
    for (v, (nombre, reg)) in valores.iter_mut().zip(variables) {
        let datos = m.variable(&format!("{}_{}", nombre, n), &LENOVO)?;
        let mut b = <[u8; 4]>::try_from(datos.as_slice()).ok().filter(|b| *b != [0; 4])?;
        b.reverse();
        *v = (reg, b);
    }
    Some(Calibracion::de(valores))
}

/// La suma CRC-32 de siempre (reflejada, con semilla y final en unos).
fn crc32(datos: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in datos {
        c ^= u32::from(b);
        for _ in 0..8 {
            c = (c >> 1) ^ (0xedb8_8320 & (c & 1).wrapping_neg());
        }
    }
    !c
}

fn palabra(d: &[u8], i: usize) -> Option<u32> {
    let p = i.checked_mul(4)?;
    d.get(p..p.checked_add(4)?).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes)
}

fn cinco(d: &[u8], desde: usize) -> Option<[u32; 5]> {
    let mut v = [0u32; 5];
    for (i, x) in v.iter_mut().enumerate() {
        *x = palabra(d, desde.checked_add(i)?)?;
    }
    Some(v)
}

/// La forma nueva: cuántos grupos, y cada grupo con su marca y cinco palabras.
fn forma_nueva(d: &[u8], posicion: usize) -> Option<([u32; 5], Option<Registros>)> {
    let grupos = palabra(d, 1)? as usize;
    if grupos == 0 || grupos > 16 {
        return None;
    }
    let fin = 3 + grupos * 6;
    if crc32(d.get(..fin * 4)?) != palabra(d, fin)? {
        return None;
    }
    let mut valores = None;
    let mut registros = None;
    let mut vistos = 0;
    for g in 0..grupos {
        let marca = 3 + g * 6;
        if palabra(d, marca)? == DIRECCIONES {
            let mut r = [0u32; 5];
            for (i, x) in r.iter_mut().enumerate() {
                let p = (marca + 1 + i) * 4;
                let b = d.get(p..p + 4)?;
                *x = registro(*b.get(1)?, *b.get(2)?, *b.get(3)?);
            }
            registros = Some(r);
        } else {
            if vistos == posicion {
                valores = cinco(d, marca + 1);
            }
            vistos += 1;
        }
    }
    Some((valores?, registros))
}

/// La forma vieja: cuatro aparatos de cinco palabras, la fecha y la suma.
fn forma_vieja(d: &[u8], posicion: usize, cuantos: usize) -> Option<[u32; 5]> {
    if posicion >= 4 || d.len() < 88 {
        return None;
    }
    if crc32(d.get(..84)?) != palabra(d, 21)? {
        // Algunas máquinas dejan fecha y suma en cero: se admite si cada
        // resistencia y su inversa multiplican uno (Q27 por Q31).
        const UNO: u64 = 1 << 58;
        let coherente = (1..=4).contains(&cuantos)
            && (0..cuantos).all(|i| {
                let (Some(r), Some(inversa)) = (palabra(d, i * 5), palabra(d, i * 5 + 1)) else { return false };
                let producto = u64::from(r) * u64::from(inversa);
                r != 0 && inversa != 0 && (UNO - UNO / 10..=UNO + UNO / 10).contains(&producto)
            });
        if palabra(d, 20)? != 0 || palabra(d, 21)? != 0 || !coherente {
            return None;
        }
    }
    cinco(d, posicion * 5)
}

/// La calibración del TAS2781 número `posicion` de `cuantos`. `basico` dice que
/// el programa no trae los registros y van los de siempre; si no, `del_programa`.
pub(crate) fn tas2781(m: &Maquina, posicion: usize, cuantos: usize, basico: bool, del_programa: Option<Registros>) -> Option<Calibracion> {
    let datos = [LENOVO, DELL, HP]
        .iter()
        .find_map(|g| ["CALI_DATA", "SmartAmpCalibrationData"].iter().find_map(|n| m.variable(n, g)))?;
    let (valores, propios) = if palabra(&datos, 0)? == 2781 {
        forma_nueva(&datos, posicion)?
    } else {
        (forma_vieja(&datos, posicion, cuantos)?, None)
    };
    let registros = match propios {
        Some(r) => r,
        None if basico => por_defecto(),
        None => del_programa?,
    };
    let mut salida = [(0, [0u8; 4]); 5];
    for ((s, r), v) in salida.iter_mut().zip(registros).zip(valores) {
        *s = (r, v.to_be_bytes());
    }
    Some(Calibracion::de(salida))
}
