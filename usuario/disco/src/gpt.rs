//! Tabla de particiones GPT (UEFI, capítulo «GUID Partition Table»).
//!
//! Solo lee: comprueba el MBR protector, la cabecera primaria (LBA 1) y, si
//! esa no sirve, la de respaldo (último LBA); verifica los CRC-32 de la
//! cabecera y de la tabla de entradas; y entrega las particiones en uso. No
//! escribe nada ni arregla una tabla dañada.
//!
//! La lectura de sectores se la pide a quien llama (`leer`), así que sirve
//! igual dentro del servicio (leyendo del disco por DMA) que sobre una imagen
//! en memoria.

use alloc::vec::Vec;

use crate::{InfoGpt, InfoParticion, estado_gpt, fijar_texto};

/// CRC-32 (el de zlib y de UEFI: polinomio 0xEDB88320 reflejado).
pub fn crc32(datos: &[u8]) -> u32 {
    const TABLA: [u32; 256] = {
        let mut t = [0u32; 256];
        let mut i = 0;
        while i < 256 {
            let mut c = i as u32;
            let mut k = 0;
            while k < 8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
                k += 1;
            }
            t[i] = c;
            i += 1;
        }
        t
    };
    let mut c = 0xFFFF_FFFFu32;
    for &b in datos {
        c = TABLA[((c ^ u32::from(b)) & 0xFF) as usize] ^ (c >> 8);
    }
    !c
}

/// Firma de la cabecera.
const FIRMA: &[u8; 8] = b"EFI PART";
/// Bytes mínimos de una cabecera.
const CABECERA_MIN: usize = 92;
/// Entradas como mucho que se aceptan (la norma reserva 128; Linux y Windows
/// aceptan más pero no se usan).
const MAX_ENTRADAS: u32 = 1024;
/// Bytes como mucho de la tabla de entradas.
const MAX_TABLA: u64 = 1 << 20;

fn u32_en(b: &[u8], desde: usize) -> u32 {
    u32::from_le_bytes([b[desde], b[desde + 1], b[desde + 2], b[desde + 3]])
}

fn u64_en(b: &[u8], desde: usize) -> u64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[desde..desde + 8]);
    u64::from_le_bytes(a)
}

/// Cabecera GPT ya validada.
#[derive(Clone, Copy, Debug)]
struct Cabecera {
    lba_propio: u64,
    lba_otra: u64,
    primer_usable: u64,
    ultimo_usable: u64,
    guid: [u8; 16],
    lba_entradas: u64,
    entradas: u32,
    tamano_entrada: u32,
    crc_entradas: u32,
}

/// Valida un sector como cabecera GPT que debe estar en `esperado`.
/// `Err(true)` = tiene la firma pero algo no cuadra; `Err(false)` = ni firma.
fn leer_cabecera(sector: &[u8], esperado: u64, total: u64) -> Result<Cabecera, bool> {
    if sector.len() < CABECERA_MIN || &sector[0..8] != FIRMA {
        return Err(false);
    }
    let largo = u32_en(sector, 12) as usize;
    if largo < CABECERA_MIN || largo > sector.len() {
        return Err(true);
    }
    // La suma se calcula con su propio campo en cero.
    let mut copia: Vec<u8> = sector[..largo].to_vec();
    let crc = u32_en(&copia, 16);
    copia[16..20].fill(0);
    if crc32(&copia) != crc {
        return Err(true);
    }
    let c = Cabecera {
        lba_propio: u64_en(sector, 24),
        lba_otra: u64_en(sector, 32),
        primer_usable: u64_en(sector, 40),
        ultimo_usable: u64_en(sector, 48),
        guid: {
            let mut g = [0u8; 16];
            g.copy_from_slice(&sector[56..72]);
            g
        },
        lba_entradas: u64_en(sector, 72),
        entradas: u32_en(sector, 80),
        tamano_entrada: u32_en(sector, 84),
        crc_entradas: u32_en(sector, 88),
    };
    let tabla = u64::from(c.entradas) * u64::from(c.tamano_entrada);
    let coherente = c.lba_propio == esperado
        && c.entradas > 0
        && c.entradas <= MAX_ENTRADAS
        && c.tamano_entrada >= 128
        && c.tamano_entrada.is_power_of_two()
        && tabla <= MAX_TABLA
        && c.primer_usable <= c.ultimo_usable
        && c.ultimo_usable < total
        && c.lba_entradas < total;
    if coherente { Ok(c) } else { Err(true) }
}

/// Las particiones en uso de una tabla de entradas.
fn entradas_en_uso(tabla: &[u8], c: &Cabecera) -> Vec<InfoParticion> {
    let mut salida = Vec::new();
    for i in 0..c.entradas as usize {
        let e = &tabla[i * c.tamano_entrada as usize..(i + 1) * c.tamano_entrada as usize];
        if e[0..16].iter().all(|&b| b == 0) {
            continue; // tipo en cero: entrada sin usar
        }
        let mut p = InfoParticion::default();
        p.indice = i as u32;
        p.tipo.copy_from_slice(&e[0..16]);
        p.unica.copy_from_slice(&e[16..32]);
        p.primer_lba = u64_en(e, 32);
        p.ultimo_lba = u64_en(e, 40);
        p.atributos = u64_en(e, 48);
        let unidades = (0..36).map(|k| u16::from_le_bytes([e[56 + 2 * k], e[57 + 2 * k]])).take_while(|&u| u != 0);
        let nombre: alloc::string::String = char::decode_utf16(unidades)
            .map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect();
        fijar_texto(&mut p.nombre, &nombre);
        salida.push(p);
    }
    salida
}

/// Resultado de leer la tabla: lo que se sabe de ella y sus particiones.
#[derive(Clone, Debug)]
pub struct Tabla {
    pub info: InfoGpt,
    pub particiones: Vec<InfoParticion>,
}

/// Lee la tabla de un disco de `total` sectores lógicos de `tamano_sector`
/// bytes. `leer(lba, sectores)` devuelve exactamente `sectores` sectores; un
/// error suyo corta la lectura y se devuelve tal cual.
pub fn leer_tabla<E>(
    tamano_sector: u32,
    total: u64,
    leer: &mut dyn FnMut(u64, u32) -> Result<Vec<u8>, E>,
) -> Result<Tabla, E> {
    let mut info = InfoGpt::default();
    info.estado = estado_gpt::SIN_GPT;
    if total < 3 {
        return Ok(Tabla { info, particiones: Vec::new() });
    }
    // MBR protector: firma 0x55AA y primera entrada de tipo 0xEE.
    let mbr = leer(0, 1)?;
    if mbr.len() >= 512 && mbr[510] == 0x55 && mbr[511] == 0xAA {
        if mbr[450] == 0xEE {
            info.mbr = 1;
        } else if mbr[446..510].iter().any(|&b| b != 0) {
            info.mbr = 2;
        }
    }
    let mut vio_firma = false;
    let mut elegida: Option<(Cabecera, bool, Vec<u8>)> = None;
    let mut respaldo_valido = false;
    for (esperado, es_respaldo) in [(1u64, false), (total - 1, true)] {
        let sector = leer(esperado, 1)?;
        match leer_cabecera(&sector, esperado, total) {
            Ok(c) => {
                if es_respaldo && elegida.is_some() {
                    respaldo_valido = true;
                    continue;
                }
                // La tabla de entradas tiene que coincidir con su CRC.
                let bytes = u64::from(c.entradas) * u64::from(c.tamano_entrada);
                let sectores = bytes.div_ceil(u64::from(tamano_sector)) as u32;
                let tabla = leer(c.lba_entradas, sectores)?;
                if tabla.len() as u64 >= bytes && crc32(&tabla[..bytes as usize]) == c.crc_entradas {
                    if elegida.is_none() {
                        elegida = Some((c, es_respaldo, tabla));
                    }
                } else {
                    vio_firma = true;
                }
            }
            Err(con_firma) => vio_firma |= con_firma,
        }
    }
    let Some((c, es_respaldo, tabla)) = elegida else {
        if vio_firma {
            info.estado = estado_gpt::INVALIDA;
        }
        return Ok(Tabla { info, particiones: Vec::new() });
    };
    let bytes = (u64::from(c.entradas) * u64::from(c.tamano_entrada)) as usize;
    let particiones = entradas_en_uso(&tabla[..bytes], &c);
    info.estado = if es_respaldo { estado_gpt::SOLO_RESPALDO } else { estado_gpt::VALIDA };
    info.banderas = u32::from(respaldo_valido);
    info.lba_cabecera = c.lba_propio;
    info.lba_respaldo = c.lba_otra;
    info.primer_usable = c.primer_usable;
    info.ultimo_usable = c.ultimo_usable;
    info.disco_guid = c.guid;
    info.entradas = c.entradas;
    info.tamano_entrada = c.tamano_entrada;
    info.cantidad = particiones.len() as u32;
    Ok(Tabla { info, particiones })
}

/// GUID en su forma de texto (`8-4-4-4-12`, mayúsculas): los tres primeros
/// grupos están en orden de bytes invertido (little endian).
pub fn guid_a_texto(g: &[u8; 16]) -> alloc::string::String {
    use alloc::format;
    format!(
        "{:02X}{:02X}{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
        g[3], g[2], g[1], g[0], g[5], g[4], g[7], g[6], g[8], g[9], g[10], g[11], g[12], g[13], g[14], g[15]
    )
}

/// Nombre de los tipos de partición más comunes, o `None`.
pub fn nombre_de_tipo(g: &[u8; 16]) -> Option<&'static str> {
    let texto = guid_a_texto(g);
    Some(match texto.as_str() {
        "C12A7328-F81F-11D2-BA4B-00A0C93EC93B" => "sistema EFI",
        "21686148-6449-6E6F-744E-656564454649" => "BIOS boot",
        "EBD0A0A2-B9E5-4433-87C0-68B6B72699C7" => "datos básicos (Microsoft)",
        "E3C9E316-0B5C-4DB8-817D-F92DF00215AE" => "reservada (Microsoft)",
        "DE94BBA4-06D1-4D40-A16A-BFD50179D6AC" => "recuperación (Windows)",
        "0FC63DAF-8483-4772-8E79-3D69D8477DE4" => "datos de Linux",
        "4F68BCE3-E8CD-4DB1-96E7-FBCAF984B709" => "raíz de Linux x86-64",
        "933AC7E1-2EB4-4F13-B844-0E14E2AEF915" => "/home de Linux",
        "BC13C2FF-59E6-4262-A352-B275FD6F7172" => "arranque extendido (XBOOTLDR)",
        "0657FD6D-A4AB-43C4-84E5-0933C84B4F4F" => "intercambio de Linux",
        "E6D6D379-F507-44C2-A23C-238F2A3DF928" => "LVM de Linux",
        "A19D880F-05FC-4D3B-A006-743F0F84911E" => "RAID de Linux",
        _ => return None,
    })
}
