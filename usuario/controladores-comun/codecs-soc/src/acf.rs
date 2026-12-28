//! El archivo ACF de Awinic: una cabecera, una lista de entradas (para qué
//! aparato y qué perfil es cada una) y, por entrada, los binarios de registros,
//! de configuración y de firmware de su DSP. Todo en little-endian.

use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;

const MARCA: u32 = 0x0a15_f908;
const VERSION_0: u32 = 0x0000_0001;
const VERSION_1: u32 = 0x0100_0000;
/// Tipos de entrada: para un aparato concreto o la de reserva.
const DE_APARATO: u32 = 0;
const DE_RESERVA: u32 = 2;
/// La sección que trae varios binarios.
const VARIOS_BINARIOS: u32 = 7;
/// Versión de la cabecera de un binario.
const BINARIO_V1: u32 = 0x0100_0000;
const CABECERA: usize = 60;
const BINARIO_REGISTROS: u32 = 0x00;
const BINARIO_CONFIGURACION: u32 = 0x10;
const BINARIO_FIRMWARE: u32 = 0x21;
const BINARIO_VARIOS: u32 = 0x2000;

/// Lo que un perfil le pone al chip.
pub struct Perfil {
    pub nombre: String,
    /// `(registro, valor)`.
    pub registros: Vec<(u8, u16)>,
    /// La configuración y el firmware del DSP, con los bytes como van al chip.
    pub configuracion: Vec<u8>,
    pub firmware: Vec<u8>,
}

fn roto(que: &str) -> Fallo {
    Fallo::protocolo(alloc::format!("archivo ACF roto: {}", que))
}

fn trozo(d: &[u8], desde: usize, largo: usize) -> Result<&[u8], Fallo> {
    desde.checked_add(largo).and_then(|hasta| d.get(desde..hasta)).ok_or_else(|| roto("se corta"))
}

fn u16_en(d: &[u8], en: usize) -> Result<u16, Fallo> {
    let b = trozo(d, en, 2)?;
    Ok(u16::from_le_bytes([b[0], b[1]]))
}

fn u32_en(d: &[u8], en: usize) -> Result<u32, Fallo> {
    let b = trozo(d, en, 4)?;
    Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// CRC-8 reflejado de polinomio 0x8c, desde cero.
fn crc8(datos: &[u8]) -> u8 {
    datos.iter().fold(0u8, |crc, &b| {
        (0..8).fold(crc ^ b, |c, _| if c & 1 != 0 { (c >> 1) ^ 0x8c } else { c >> 1 })
    })
}

struct Entrada<'a> {
    tipo: u32,
    indice: u16,
    direccion: u16,
    perfil: u16,
    seccion: u32,
    datos: &'a [u8],
    nombre: String,
    /// Solo la versión 1 dice para qué chip es.
    chip: Option<u32>,
}

fn entradas(archivo: &[u8]) -> Result<Vec<Entrada<'_>>, Fallo> {
    if u32_en(archivo, 0)? != MARCA {
        return Err(roto("no tiene la marca de Awinic"));
    }
    let largo_lista = u32_en(archivo, 52)? as usize;
    let cuantas = u32_en(archivo, 56)? as usize;
    let donde = u32_en(archivo, 60)? as usize;
    let version = u32_en(archivo, 64)?;
    let paso = match version {
        VERSION_0 => 64,
        VERSION_1 => 96,
        _ => return Err(roto("de una versión que no se conoce")),
    };
    if cuantas > 1024 {
        return Err(roto("demasiadas entradas"));
    }
    let mut total = donde.saturating_add(largo_lista);
    let mut salen = Vec::with_capacity(cuantas);
    for i in 0..cuantas {
        let e = trozo(archivo, donde.saturating_add(i.saturating_mul(paso)), paso)?;
        let largo = u32_en(e, 32)? as usize;
        let datos = trozo(archivo, u32_en(e, 36)? as usize, largo)?;
        if u32::from(crc8(datos)) != u32_en(e, 40)? {
            return Err(roto("no cuadra la suma de una entrada"));
        }
        total = total.saturating_add(largo);
        let (nombre, chip) = if version == VERSION_1 {
            let texto = trozo(e, 44, 32)?;
            let fin = texto.iter().position(|&c| c == 0).unwrap_or(texto.len());
            (String::from_utf8_lossy(texto.get(..fin).unwrap_or(texto)).into_owned(), Some(u32_en(e, 76)?))
        } else {
            (String::new(), None)
        };
        salen.push(Entrada {
            tipo: u32_en(e, 0)?,
            indice: u16_en(e, 20)?,
            direccion: u16_en(e, 24)?,
            perfil: u16_en(e, 26)?,
            seccion: u32_en(e, 28)?,
            datos,
            nombre,
            chip,
        });
    }
    if total != archivo.len() {
        return Err(roto("el tamaño no coincide con sus entradas"));
    }
    Ok(salen)
}

struct Binario<'a> {
    tipo: u32,
    datos: &'a [u8],
    bytes_registro: u32,
    bytes_valor: u32,
}

/// El binario que empieza en `en`, con su suma comprobada, y dónde acaba.
fn binario(d: &[u8], en: usize) -> Result<(Binario<'_>, usize), Fallo> {
    let c = trozo(d, en, CABECERA)?;
    if u32_en(c, 4)? != BINARIO_V1 || u32_en(c, 12)? != 1 {
        return Err(roto("un binario de una versión que no se conoce"));
    }
    let largo = u32_en(c, 16)? as usize;
    let todo = trozo(d, en, CABECERA.saturating_add(largo))?;
    let suma = todo.iter().skip(4).fold(0u32, |s, &b| s.wrapping_add(u32::from(b)));
    if suma != u32_en(c, 0)? {
        return Err(roto("no cuadra la suma de un binario"));
    }
    let b = Binario {
        tipo: u32_en(c, 8)?,
        datos: todo.get(CABECERA..).unwrap_or(&[]),
        bytes_registro: u32_en(c, 32)?,
        bytes_valor: u32_en(c, 36)?,
    };
    Ok((b, en.saturating_add(todo.len())))
}

/// Las palabras de 16 bits, con sus bytes al revés.
fn girar(datos: &[u8]) -> Result<Vec<u8>, Fallo> {
    if datos.len() % 2 != 0 {
        return Err(roto("un binario de largo impar"));
    }
    Ok(datos.chunks_exact(2).flat_map(|p| [p[1], p[0]]).collect())
}

fn seccion(entrada: &Entrada<'_>) -> Result<Perfil, Fallo> {
    let d = entrada.datos;
    let (cabeza, _) = binario(d, 0)?;
    if cabeza.tipo != BINARIO_VARIOS {
        return Err(roto("una sección sin sus binarios"));
    }
    let cuantos = u32_en(cabeza.datos, 0)? as usize;
    if cuantos > 16 {
        return Err(roto("demasiados binarios en una sección"));
    }
    let mut en = CABECERA.saturating_add(u32_en(cabeza.datos, 4)? as usize);
    let mut p = Perfil { nombre: entrada.nombre.clone(), registros: Vec::new(), configuracion: Vec::new(), firmware: Vec::new() };
    for _ in 0..cuantos {
        let (b, sigue) = binario(d, en)?;
        en = sigue;
        match b.tipo {
            BINARIO_REGISTROS => {
                let cuantos = u32_en(b.datos, 0)? as usize;
                let cada = b.bytes_registro.saturating_add(b.bytes_valor) as usize;
                let resto = b.datos.get(4..).ok_or_else(|| roto("sin registros"))?;
                if cada != 4 || cuantos.saturating_mul(cada) != resto.len() {
                    return Err(roto("los registros no cuadran"));
                }
                p.registros = resto
                    .chunks_exact(4)
                    .map(|r| (r[0], u16::from_le_bytes([r[2], r[3]])))
                    .collect();
            }
            BINARIO_CONFIGURACION | BINARIO_FIRMWARE => {
                // Delante van la dirección de descarga, la cuenta y el tamaño
                // (o la versión).
                let resto = b.datos.get(12..).ok_or_else(|| roto("sin datos del DSP"))?;
                if b.tipo == BINARIO_FIRMWARE {
                    p.firmware = girar(resto)?;
                } else {
                    p.configuracion = girar(resto)?;
                }
            }
            _ => return Err(roto("un binario de un tipo que no se conoce")),
        }
    }
    if p.registros.is_empty() || p.configuracion.is_empty() || p.firmware.is_empty() {
        return Err(roto("un perfil sin registros, configuración o firmware"));
    }
    Ok(p)
}

/// El perfil de música (el primero) del chip `chip` en la dirección `direccion`;
/// `canal` es el de reserva cuando el archivo no habla de esa dirección.
pub fn perfil(archivo: &[u8], chip: u32, direccion: u16, canal: u16) -> Result<Perfil, Fallo> {
    let todas = entradas(archivo)?;
    let sirve = |e: &Entrada<'_>| e.seccion == VARIOS_BINARIOS && e.chip.is_none_or(|c| c == chip);
    // En la versión 0 manda el número de perfil; en la 1, el orden del archivo.
    let orden = |e: &&Entrada<'_>| if e.chip.is_some() { 0 } else { e.perfil };
    let elegida = todas
        .iter()
        .filter(|e| sirve(e) && e.tipo == DE_APARATO && e.direccion == direccion)
        .min_by_key(orden)
        .or_else(|| todas.iter().filter(|e| sirve(e) && e.tipo == DE_RESERVA && e.indice == canal).min_by_key(orden))
        .ok_or_else(|| roto("no trae un perfil para este amplificador"))?;
    seccion(elegida)
}
