//! Revisa las órdenes de un cliente antes de ponerlas en su canal. Las
//! direcciones no hace falta mirarlas: su canal solo ve su espacio y no tiene
//! privilegio. Se miran las que salen de ahí: métodos del propio PFIFO, los que
//! le hablan al microcódigo y las copias por dirección física. Formato: I-128.

use alloc::format;
use alloc::vec::Vec;

use controlador::familias::video::Motor;
use controlador::{Causa, Fallo};

use crate::chip::{Chip, Familia};
use crate::copias;
use crate::motores::canales::PALABRAS;
use crate::motores::{computo, dos_d};

/// Qué clase tiene cada subcanal del canal de un cliente.
pub type Subcanales = [u32; 8];

/// La clase 3D del chip.
fn clase_3d(chip: &Chip) -> u32 {
    match chip.familia {
        Familia::Kepler if matches!(chip.conjunto, 0xe4 | 0xe6 | 0xe7) => 0xa097,
        Familia::Kepler => 0xa197,
        Familia::Maxwell1 => 0xb097,
        Familia::Maxwell2 => 0xb197,
        Familia::Pascal if chip.conjunto == 0x130 => 0xc097,
        Familia::Pascal => 0xc197,
        Familia::Volta => 0xc397,
    }
}

/// La clase que escribe en memoria los datos que van en las órdenes.
fn clase_datos(chip: &Chip) -> u32 {
    if matches!(chip.conjunto, 0xe4 | 0xe6 | 0xe7) { 0xa040 } else { 0xa140 }
}

fn permitida(chip: &Chip, motor: Motor, clase: u32) -> bool {
    match motor {
        Motor::Graficos => [clase_3d(chip), computo::clase(chip), clase_datos(chip), dos_d::CLASE].contains(&clase),
        Motor::Computo => [computo::clase(chip), clase_datos(chip)].contains(&clase),
        Motor::Copias => clase == copias::clase(chip),
    }
}

fn metodo_permitido(copia: bool, de_3d: bool, metodo: u32, dato: u32) -> Result<(), &'static str> {
    match metodo {
        // Semáforos, cuenta de referencia y esperar al motor.
        0x10 | 0x14 | 0x18 | 0x1c | 0x50 | 0x78 => Ok(()),
        0x00..=0xff => Err("un método del planificador que es solo del módulo"),
        0x2300..=0x237c if !copia => Err("una orden para el microcódigo del motor"),
        // Una macro podría mandar por dentro lo que aquí se rechaza.
        0x114..=0x120 if de_3d => Err("cargar una macro"),
        // LAUNCH_DMA con el origen o el destino por dirección física.
        0x300 if copia && dato & 3 << 12 != 0 => Err("una copia por dirección física"),
        _ => Ok(()),
    }
}

/// Comprueba las órdenes y las parte en envíos que quepan, sin cortar ninguna.
/// `subcanales` queda como lo dejan ellas.
pub fn revisar<'a>(chip: &Chip, motor: Motor, subcanales: &mut Subcanales, palabras: &'a [u32]) -> Result<Vec<&'a [u32]>, Fallo> {
    let mut envios = Vec::new();
    let (mut inicio, mut i) = (0, 0);
    let mut clases = *subcanales;
    while let Some(&cabecera) = palabras.get(i) {
        let falla = |t: &str| Err(Fallo::nuevo(Causa::Rechazado, format!("palabra {i} ({cabecera:#010x}): {t}")));
        let (tipo, cuantos) = (cabecera >> 29, (cabecera >> 16 & 0x1fff) as usize);
        let (subcanal, metodo) = ((cabecera >> 13 & 7) as usize, (cabecera & 0x1fff) << 2);
        let inmediato = [cuantos as u32];
        let datos: &[u32] = match tipo {
            1 | 3 | 5 => match palabras.get(i + 1..i + 1 + cuantos) {
                Some(d) => d,
                None => return falla("le faltan datos"),
            },
            4 => &inmediato,
            _ => return falla("no es una cabecera que se acepte"),
        };
        for (n, &dato) in datos.iter().enumerate() {
            let avance = match tipo {
                1 => n as u32,
                5 => n.min(1) as u32,
                _ => 0,
            };
            let metodo = metodo + avance * 4;
            let Some(clase) = clases.get_mut(subcanal) else { return falla("ese subcanal no existe") };
            if metodo == 0 {
                if dato >> 16 != 0 || !permitida(chip, motor, dato) {
                    return falla(&format!("la clase {dato:#x} no es de este motor"));
                }
                // En la lista de gráficos el subcanal 4 es el del motor de copia
                // y los de 5 en adelante no son de ninguno.
                if (dato == copias::clase(chip)) != (subcanal == 4) || subcanal > 4 {
                    return falla(&format!("la clase {dato:#x} no va en el subcanal {subcanal}: del 0 al 3 son de gráficos y el 4, de copia"));
                }
                *clase = dato;
                continue;
            }
            if metodo >= 0x100 && !permitida(chip, motor, *clase) {
                return falla(&format!("el subcanal {subcanal} no tiene una clase de este motor"));
            }
            if let Err(t) = metodo_permitido(*clase == copias::clase(chip), *clase == clase_3d(chip), metodo, dato) {
                return falla(&format!("el método {metodo:#x} es {t}"));
            }
        }
        let fin = i + 1 + if tipo == 4 { 0 } else { cuantos };
        if fin - inicio > PALABRAS {
            envios.push(&palabras[inicio..i]);
            inicio = i;
        }
        i = fin;
    }
    if inicio < palabras.len() {
        envios.push(&palabras[inicio..]);
    }
    if envios.is_empty() {
        return Err(Fallo::nuevo(Causa::Argumento, "no hay órdenes que mandar"));
    }
    *subcanales = clases;
    Ok(envios)
}
