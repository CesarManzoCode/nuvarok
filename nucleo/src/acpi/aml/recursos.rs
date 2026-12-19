//! Descriptores de recursos (ACPI 6.x, 6.4): lo que devuelven `_CRS`, `_PRS`
//! y los registros de `_CST` y `_CPC`.

use alloc::vec::Vec;

use super::ErrorAml;

/// Espacio de direcciones (Word, DWord, QWord y Extended Address Space).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EspacioDirecciones {
    /// 0 = memoria, 1 = E/S, 2 = números de bus, 192–255 = del fabricante.
    pub tipo_recurso: u8,
    /// Banderas generales (consumidor, decodificación, mínimo y máximo fijos).
    pub banderas_generales: u8,
    /// Banderas propias del tipo (caché y escritura para memoria, rango para E/S).
    pub banderas_tipo: u8,
    pub granularidad: u64,
    pub minimo: u64,
    pub maximo: u64,
    pub traduccion: u64,
    pub largo: u64,
    /// Ancho del descriptor: 16, 32 o 64 bits (Extended también es 64).
    pub ancho: u8,
}

/// Un descriptor de recurso ya interpretado.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Recurso {
    /// IRQ (descriptor corto 0x04): máscara de líneas 0–15.
    Irq {
        lineas: u16,
        flanco: bool,
        activo_bajo: bool,
        compartido: bool,
        despierta: bool,
    },
    /// DMA (0x05): máscara de canales y banderas.
    Dma { canales: u8, banderas: u8 },
    /// I/O (0x08).
    Es {
        decodifica_16: bool,
        minimo: u16,
        maximo: u16,
        alineacion: u8,
        largo: u8,
    },
    /// Fixed I/O (0x09).
    EsFija { base: u16, largo: u8 },
    /// Fixed DMA (0x0A).
    DmaFija { solicitud: u16, canal: u16, ancho: u8 },
    /// Memory24 (0x81), con los valores ya en bytes.
    Memoria24 {
        escribible: bool,
        minimo: u32,
        maximo: u32,
        alineacion: u32,
        largo: u32,
    },
    /// Memory32 (0x85).
    Memoria32 {
        escribible: bool,
        minimo: u32,
        maximo: u32,
        alineacion: u32,
        largo: u32,
    },
    /// Memory32Fixed (0x86).
    Memoria32Fija { escribible: bool, base: u32, largo: u32 },
    /// Word, DWord, QWord o Extended Address Space (0x88, 0x87, 0x8A, 0x8B).
    Espacio(EspacioDirecciones),
    /// Extended Interrupt (0x89): números de interrupción global.
    Interrupcion {
        consumidor: bool,
        flanco: bool,
        activo_bajo: bool,
        compartido: bool,
        despierta: bool,
        lineas: Vec<u32>,
    },
    /// Generic Register (0x82): una dirección genérica (GAS).
    RegistroGenerico {
        espacio: u8,
        ancho_bits: u8,
        desplazamiento_bits: u8,
        acceso: u8,
        direccion: u64,
    },
    /// Cualquier otro descriptor (dependientes, del fabricante, GPIO, buses
    /// serie, funciones de pines…), con sus bytes de datos.
    Otro { tipo: u8, grande: bool, datos: Vec<u8> },
}

fn u16_le(d: &[u8], i: usize) -> u64 {
    d.get(i..i + 2).map_or(0, |b| u64::from(u16::from_le_bytes([b[0], b[1]])))
}

fn u32_le(d: &[u8], i: usize) -> u64 {
    d.get(i..i + 4)
        .map_or(0, |b| u64::from(u32::from_le_bytes([b[0], b[1], b[2], b[3]])))
}

fn u64_le(d: &[u8], i: usize) -> u64 {
    d.get(i..i + 8)
        .map_or(0, |b| u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
}

fn corto(tipo: u8, nombre: &str, datos: &[u8], minimo: usize) -> Result<(), ErrorAml> {
    if datos.len() < minimo {
        return Err(fallo!(
            Formato,
            "descriptor de recursos {} ({:#04x}) de {} bytes; necesita {}",
            nombre,
            tipo,
            datos.len(),
            minimo
        ));
    }
    Ok(())
}

/// Interpreta una plantilla de recursos hasta la etiqueta de fin (o hasta el
/// final del búfer).
pub fn decodificar(plantilla: &[u8]) -> Result<Vec<Recurso>, ErrorAml> {
    let mut recursos = Vec::new();
    let mut pos = 0usize;
    while pos < plantilla.len() {
        let cabecera = plantilla[pos];
        let (tipo, grande, inicio_datos, largo) = if cabecera & 0x80 == 0 {
            ((cabecera >> 3) & 0x0F, false, pos + 1, usize::from(cabecera & 0x07))
        } else {
            let largo = plantilla
                .get(pos + 1..pos + 3)
                .map(|b| usize::from(u16::from_le_bytes([b[0], b[1]])))
                .ok_or_else(|| fallo!(Formato, "descriptor de recursos grande cortado en {:#x}", pos))?;
            (cabecera & 0x7F, true, pos + 3, largo)
        };
        let fin = inicio_datos + largo;
        let datos = plantilla.get(inicio_datos..fin).ok_or_else(|| {
            fallo!(
                Formato,
                "el descriptor de recursos {:#04x} en {:#x} pasa del final de la plantilla",
                cabecera,
                pos
            )
        })?;
        pos = fin;
        let recurso = match (grande, tipo) {
            // Etiqueta de fin.
            (false, 0x0F) => break,
            (false, 0x04) => {
                corto(cabecera, "IRQ", datos, 2)?;
                let banderas = datos.get(2).copied();
                Recurso::Irq {
                    lineas: u16_le(datos, 0) as u16,
                    // Sin byte de banderas: flanco, activo alto, exclusivo.
                    flanco: banderas.is_none_or(|b| b & 0x01 != 0),
                    activo_bajo: banderas.is_some_and(|b| b & 0x08 != 0),
                    compartido: banderas.is_some_and(|b| b & 0x10 != 0),
                    despierta: banderas.is_some_and(|b| b & 0x20 != 0),
                }
            }
            (false, 0x05) => {
                corto(cabecera, "DMA", datos, 2)?;
                Recurso::Dma {
                    canales: datos[0],
                    banderas: datos[1],
                }
            }
            (false, 0x08) => {
                corto(cabecera, "I/O", datos, 7)?;
                Recurso::Es {
                    decodifica_16: datos[0] & 0x01 != 0,
                    minimo: u16_le(datos, 1) as u16,
                    maximo: u16_le(datos, 3) as u16,
                    alineacion: datos[5],
                    largo: datos[6],
                }
            }
            (false, 0x09) => {
                corto(cabecera, "Fixed I/O", datos, 3)?;
                Recurso::EsFija {
                    base: (u16_le(datos, 0) & 0x3FF) as u16,
                    largo: datos[2],
                }
            }
            (false, 0x0A) => {
                corto(cabecera, "Fixed DMA", datos, 5)?;
                Recurso::DmaFija {
                    solicitud: u16_le(datos, 0) as u16,
                    canal: u16_le(datos, 2) as u16,
                    ancho: datos[4],
                }
            }
            (true, 0x01) => {
                corto(cabecera, "Memory24", datos, 9)?;
                Recurso::Memoria24 {
                    escribible: datos[0] & 0x01 != 0,
                    minimo: (u16_le(datos, 1) as u32) << 8,
                    maximo: (u16_le(datos, 3) as u32) << 8,
                    alineacion: u16_le(datos, 5) as u32,
                    largo: (u16_le(datos, 7) as u32) << 8,
                }
            }
            (true, 0x02) => {
                corto(cabecera, "Generic Register", datos, 12)?;
                Recurso::RegistroGenerico {
                    espacio: datos[0],
                    ancho_bits: datos[1],
                    desplazamiento_bits: datos[2],
                    acceso: datos[3],
                    direccion: u64_le(datos, 4),
                }
            }
            (true, 0x05) => {
                corto(cabecera, "Memory32", datos, 17)?;
                Recurso::Memoria32 {
                    escribible: datos[0] & 0x01 != 0,
                    minimo: u32_le(datos, 1) as u32,
                    maximo: u32_le(datos, 5) as u32,
                    alineacion: u32_le(datos, 9) as u32,
                    largo: u32_le(datos, 13) as u32,
                }
            }
            (true, 0x06) => {
                corto(cabecera, "Memory32Fixed", datos, 9)?;
                Recurso::Memoria32Fija {
                    escribible: datos[0] & 0x01 != 0,
                    base: u32_le(datos, 1) as u32,
                    largo: u32_le(datos, 5) as u32,
                }
            }
            (true, 0x07) => {
                corto(cabecera, "DWord Address Space", datos, 23)?;
                Recurso::Espacio(EspacioDirecciones {
                    tipo_recurso: datos[0],
                    banderas_generales: datos[1],
                    banderas_tipo: datos[2],
                    granularidad: u32_le(datos, 3),
                    minimo: u32_le(datos, 7),
                    maximo: u32_le(datos, 11),
                    traduccion: u32_le(datos, 15),
                    largo: u32_le(datos, 19),
                    ancho: 32,
                })
            }
            (true, 0x08) => {
                corto(cabecera, "Word Address Space", datos, 13)?;
                Recurso::Espacio(EspacioDirecciones {
                    tipo_recurso: datos[0],
                    banderas_generales: datos[1],
                    banderas_tipo: datos[2],
                    granularidad: u16_le(datos, 3),
                    minimo: u16_le(datos, 5),
                    maximo: u16_le(datos, 7),
                    traduccion: u16_le(datos, 9),
                    largo: u16_le(datos, 11),
                    ancho: 16,
                })
            }
            (true, 0x09) => {
                corto(cabecera, "Extended Interrupt", datos, 2)?;
                let banderas = datos[0];
                let cantidad = usize::from(datos[1]);
                corto(cabecera, "Extended Interrupt", datos, 2 + cantidad * 4)?;
                Recurso::Interrupcion {
                    consumidor: banderas & 0x01 != 0,
                    flanco: banderas & 0x02 != 0,
                    activo_bajo: banderas & 0x04 != 0,
                    compartido: banderas & 0x08 != 0,
                    despierta: banderas & 0x10 != 0,
                    lineas: (0..cantidad).map(|i| u32_le(datos, 2 + i * 4) as u32).collect(),
                }
            }
            (true, 0x0A) => {
                corto(cabecera, "QWord Address Space", datos, 43)?;
                Recurso::Espacio(EspacioDirecciones {
                    tipo_recurso: datos[0],
                    banderas_generales: datos[1],
                    banderas_tipo: datos[2],
                    granularidad: u64_le(datos, 3),
                    minimo: u64_le(datos, 11),
                    maximo: u64_le(datos, 19),
                    traduccion: u64_le(datos, 27),
                    largo: u64_le(datos, 35),
                    ancho: 64,
                })
            }
            (true, 0x0B) => {
                corto(cabecera, "Extended Address Space", datos, 53)?;
                Recurso::Espacio(EspacioDirecciones {
                    tipo_recurso: datos[0],
                    banderas_generales: datos[1],
                    banderas_tipo: datos[2],
                    granularidad: u64_le(datos, 5),
                    minimo: u64_le(datos, 13),
                    maximo: u64_le(datos, 21),
                    traduccion: u64_le(datos, 29),
                    largo: u64_le(datos, 37),
                    ancho: 64,
                })
            }
            _ => Recurso::Otro {
                tipo,
                grande,
                datos: datos.to_vec(),
            },
        };
        recursos.push(recurso);
    }
    Ok(recursos)
}
