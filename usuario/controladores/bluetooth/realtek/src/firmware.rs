//! Los archivos de firmware de `rtl_bt`: el de parches, en sus dos formatos, y
//! el de configuración.

use alloc::format;
use alloc::vec::Vec;

use controlador::Fallo;

/// La cola que cierra todo archivo de parches.
const COLA: [u8; 4] = [0x51, 0x04, 0xfd, 0x77];
const MARCA_1: &[u8] = b"Realtech";
const MARCA_2: &[u8] = b"RTBTCore";
const MARCA_CONFIG: u32 = 0x8723_ab55;

fn roto(que: &str) -> Fallo {
    Fallo::protocolo(format!("el firmware de Realtek está mal formado: {que}"))
}

fn u16_en(d: &[u8], en: usize) -> Option<u16> {
    let b = d.get(en..en.checked_add(2)?)?;
    Some(u16::from_le_bytes([*b.first()?, *b.get(1)?]))
}

fn u32_en(d: &[u8], en: usize) -> Option<u32> {
    let b = d.get(en..en.checked_add(4)?)?;
    Some(u32::from_le_bytes([*b.first()?, *b.get(1)?, *b.get(2)?, *b.get(3)?]))
}

/// La familia de chips (su `lmp_subver`) de cada número de proyecto.
fn familia_de_proyecto(proyecto: u8) -> Option<u16> {
    Some(match proyecto {
        0 => 0x1200,
        1 | 9 => 0x8723,
        2 | 10 => 0x8821,
        3 | 14 | 51 => 0x8761,
        7 => 0x8703,
        8 | 13 => 0x8822,
        18 | 20 | 25 | 47 => 0x8852,
        36 => 0x8851,
        44 => 0x8922,
        _ => return None,
    })
}

/// Lee hacia atrás las instrucciones del final hasta la que dice el proyecto.
fn proyecto(datos: &[u8], cabecera: usize) -> Result<u8, Fallo> {
    let mut p = datos.len().saturating_sub(COLA.len());
    while p >= cabecera + 3 {
        let (Some(&codigo), Some(&largo), Some(&dato)) = (datos.get(p - 1), datos.get(p - 2), datos.get(p - 3)) else {
            break;
        };
        p -= 3;
        if codigo == 0xff {
            break;
        }
        if largo == 0 {
            return Err(roto("una instrucción de largo cero"));
        }
        if codigo == 0 && largo == 1 {
            return Ok(dato);
        }
        p = p.saturating_sub(usize::from(largo));
    }
    Err(roto("no dice para qué chip es"))
}

/// Saca de `datos` los parches que le tocan a un chip de la familia `lmp`, con
/// esa versión de ROM y esa llave.
pub fn parches(datos: &[u8], lmp: u16, rom: u8, llave: u8) -> Result<Vec<u8>, Fallo> {
    let marca = datos.get(..8).ok_or_else(|| roto("es demasiado corto"))?;
    let cabecera = match marca {
        m if m == MARCA_1 => 14,
        m if m == MARCA_2 => 20,
        _ => return Err(roto("no empieza con una marca conocida")),
    };
    if datos.len() < cabecera + COLA.len() + 3 || !datos.ends_with(&COLA) {
        return Err(roto("le falta la cola"));
    }
    let proyecto = proyecto(datos, cabecera)?;
    match familia_de_proyecto(proyecto) {
        Some(f) if f == lmp => {}
        Some(f) => return Err(roto(&format!("es para la familia {f:#06x} y el chip es {lmp:#06x}"))),
        None => return Err(roto(&format!("es de un proyecto desconocido ({proyecto})"))),
    }
    let eco = rom.wrapping_add(1);
    if marca == MARCA_1 { formato_1(datos, eco) } else { formato_2(datos, eco, llave) }
}

/// Una tabla de números de chip, otra de largos y otra de posiciones.
fn formato_1(datos: &[u8], chip: u8) -> Result<Vec<u8>, Fallo> {
    let version = datos.get(8..12).ok_or_else(|| roto("sin versión"))?;
    let cuantos = usize::from(u16_en(datos, 12).ok_or_else(|| roto("sin cuenta de parches"))?);
    for i in 0..cuantos {
        let id = u16_en(datos, 14 + 2 * i).ok_or_else(|| roto("la tabla de chips está cortada"))?;
        if id != u16::from(chip) {
            continue;
        }
        let largo = usize::from(u16_en(datos, 14 + 2 * cuantos + 2 * i).ok_or_else(|| roto("sin largo del parche"))?);
        let donde = u32_en(datos, 14 + 4 * cuantos + 4 * i).ok_or_else(|| roto("sin posición del parche"))?;
        let donde = usize::try_from(donde).map_err(|_| roto("posición fuera del archivo"))?;
        let parche = donde
            .checked_add(largo)
            .filter(|_| donde != 0 && largo >= 4)
            .and_then(|fin| datos.get(donde..fin))
            .ok_or_else(|| roto("el parche se sale del archivo"))?;
        // Los últimos cuatro bytes llevan la versión del archivo.
        let mut salida = parche.get(..largo - 4).unwrap_or_default().to_vec();
        salida.extend_from_slice(version);
        return Ok(salida);
    }
    Err(roto(&format!("no trae parche para la ROM {}", chip.wrapping_sub(1))))
}

const RETAZOS: u32 = 1;
const RELLENO: u32 = 2;
const SEGURIDAD: u32 = 3;

/// Secciones con subsecciones, cada una con su ROM y su prioridad.
fn formato_2(datos: &[u8], eco: u8, llave: u8) -> Result<Vec<u8>, Fallo> {
    let cuantas = u32_en(datos, 16).ok_or_else(|| roto("sin cuenta de secciones"))?;
    let util = datos.get(..datos.len().saturating_sub(7)).unwrap_or_default();
    let mut en = 20usize;
    let mut elegidas: Vec<(u8, &[u8])> = Vec::new();
    for _ in 0..cuantas {
        let (Some(codigo), Some(largo)) = (u32_en(util, en), u32_en(util, en.saturating_add(4))) else { break };
        let comienzo = en.saturating_add(8);
        let Some(seccion) = usize::try_from(largo)
            .ok()
            .and_then(|l| comienzo.checked_add(l))
            .and_then(|fin| util.get(comienzo..fin))
        else {
            break;
        };
        en = comienzo.saturating_add(seccion.len());
        match codigo {
            RETAZOS | RELLENO => {}
            SEGURIDAD if llave != 0 => {}
            _ => continue,
        }
        let subs = u16_en(seccion, 0).ok_or_else(|| roto("sección sin cabecera"))?;
        let mut p = 4usize;
        for _ in 0..subs {
            let (Some(&su_eco), Some(&prioridad), Some(&su_llave), Some(l)) =
                (seccion.get(p), seccion.get(p + 1), seccion.get(p + 2), u32_en(seccion, p + 4))
            else {
                return Err(roto("subsección cortada"));
            };
            let desde = p.saturating_add(8);
            let trozo = usize::try_from(l)
                .ok()
                .and_then(|l| desde.checked_add(l))
                .and_then(|fin| seccion.get(desde..fin))
                .ok_or_else(|| roto("una subsección se sale de su sección"))?;
            p = desde.saturating_add(trozo.len());
            if su_eco != eco || (codigo == SEGURIDAD && su_llave != llave) {
                continue;
            }
            let donde = elegidas.iter().position(|(otra, _)| *otra >= prioridad).unwrap_or(elegidas.len());
            elegidas.insert(donde, (prioridad, trozo));
        }
    }
    let salida: Vec<u8> = elegidas.iter().flat_map(|(_, t)| t.iter().copied()).collect();
    if salida.is_empty() {
        return Err(roto(&format!("no trae nada para la ROM {}", eco.wrapping_sub(1))));
    }
    Ok(salida)
}

/// Lo que la configuración dice de la línea serie.
#[derive(Clone, Copy)]
pub struct Serie {
    /// El código de velocidad que se le manda al chip.
    pub codigo: u32,
    pub baudios: u32,
    pub flujo: bool,
}

fn baudios(codigo: u32) -> u32 {
    match codigo {
        0x0252_a00a => 230_400,
        0x05f7_5004 => 921_600,
        0x0000_5004 => 1_000_000,
        0x0492_8002 | 0x0112_8002 => 1_500_000,
        0x0000_5002 => 2_000_000,
        0x0000_b001 => 2_500_000,
        0x0492_8001 => 3_000_000,
        0x052a_6001 => 3_500_000,
        0x0000_5001 => 4_000_000,
        _ => 115_200,
    }
}

/// La entrada de la línea serie (posición 0x000c) de un archivo de
/// configuración.
pub fn serie(config: &[u8]) -> Option<Serie> {
    if u32_en(config, 0)? != MARCA_CONFIG {
        return None;
    }
    let total = usize::from(u16_en(config, 4)?);
    let entradas = config.get(6..6usize.checked_add(total)?)?;
    let mut en = 0usize;
    while let (Some(posicion), Some(&largo)) = (u16_en(entradas, en), entradas.get(en + 2)) {
        let datos = entradas.get(en + 3..en + 3 + usize::from(largo))?;
        if posicion == 0x000c {
            let codigo = u32_en(datos, 0)?;
            let flujo = datos.get(12).is_some_and(|b| b & 0x04 != 0);
            return Some(Serie { codigo, baudios: baudios(codigo), flujo });
        }
        en += 3 + usize::from(largo);
    }
    None
}
