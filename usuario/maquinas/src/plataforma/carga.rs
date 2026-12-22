//! La carga de la imagen del invitado, haciendo de firmware: tablas ACPI,
//! mapa e820 y la imagen según su protocolo (programa plano en modo real, ELF
//! de 64 bits con arranque PVH, o `bzImage` con el protocolo de arranque de
//! x86).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::acpi::{self, Descripcion};
use super::mapa;
use super::memoria::Ram;
use crate::interfaz::MemoriaInvitado;

/// Qué se arranca.
#[derive(Clone, Debug)]
pub enum Arranque {
    /// Bytes puestos en `direccion` (bajo 640 KiB) que empiezan en modo real en
    /// `entrada`.
    Plano { programa: Vec<u8>, direccion: u64, entrada: u64 },
    /// ELF de 64 bits con la nota `XEN_ELFNOTE_PHYS32_ENTRY` (arranque PVH).
    Pvh { imagen: Vec<u8>, ordenes: String, modulos: Vec<Vec<u8>> },
    /// Núcleo `bzImage` (protocolo de arranque de x86 2.06 o posterior,
    /// entrada de 32 bits).
    BzImage { imagen: Vec<u8>, ordenes: String, initrd: Option<Vec<u8>> },
}

/// Cómo empieza el procesador de arranque.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Partida {
    Real { entrada: u64 },
    /// Modo protegido de 32 bits plano, sin paginación, con la GDT de `GDT`.
    Protegido { entrada: u64, rbx: u64, rsi: u64 },
}

/// GDT que deja el cargador: nula, nula, código (0x10), datos (0x18).
pub const GDT: u64 = 0x500;
pub const GDT_LIMITE: u32 = 4 * 8 - 1;
const DESCRIPTORES: [u64; 4] = [0, 0, 0x00CF_9B00_0000_FFFF, 0x00CF_9300_0000_FFFF];

const INICIO_PVH: u64 = 0x6000;
const MODULOS_PVH: u64 = 0x6100;
const PARAMETROS: u64 = 0x7000;
const MAPA_PVH: u64 = 0x8000;
const ORDENES: u64 = 0x2_0000;
const ORDENES_MAXIMO: usize = 0x1_0000;
const MODULOS_MAXIMOS: usize = 16;

const E820_RAM: u32 = 1;
const E820_RESERVADA: u32 = 2;

/// El mapa de memoria que ve el invitado.
pub fn e820(ram: &Ram, ecam: bool) -> Vec<(u64, u64, u32)> {
    let mut m = alloc::vec![
        (0, mapa::FIN_BAJA, E820_RAM),
        (mapa::FIN_BAJA, mapa::INICIO_VIDEO - mapa::FIN_BAJA, E820_RESERVADA),
        (mapa::TABLAS_ACPI, mapa::UN_MIB - mapa::TABLAS_ACPI, E820_RESERVADA),
        (mapa::UN_MIB, ram.fin_bajo() - mapa::UN_MIB, E820_RAM),
    ];
    if ecam {
        m.push((mapa::ECAM_BASE, mapa::ECAM_LARGO, E820_RESERVADA));
    }
    for t in ram.tramos().iter().filter(|t| t.inicio >= mapa::CUATRO_GIB) {
        m.push((t.inicio, t.largo, E820_RAM));
    }
    m
}

fn poner(ram: &Ram, direccion: u64, datos: &[u8], que: &str) -> Result<(), String> {
    ram.escribir(direccion, datos)
        .map_err(|_| format!("{} ({} bytes en {:#x}) no cabe en la memoria del invitado", que, datos.len(), direccion))
}

fn poner_ordenes(ram: &Ram, ordenes: &str, maximo: usize) -> Result<(), String> {
    if ordenes.len() > maximo.min(ORDENES_MAXIMO - 1) || ordenes.contains('\0') {
        return Err(format!("la línea de órdenes mide {} bytes y admite {}", ordenes.len(), maximo));
    }
    poner(ram, ORDENES, ordenes.as_bytes(), "la línea de órdenes")?;
    poner(ram, ORDENES + ordenes.len() as u64, &[0], "la línea de órdenes")
}

/// Escribe en la memoria las tablas, la GDT y la imagen.
pub fn cargar(ram: &Ram, arranque: &Arranque, d: &Descripcion) -> Result<Partida, String> {
    poner(ram, mapa::TABLAS_ACPI, &acpi::tablas(mapa::TABLAS_ACPI, d), "las tablas ACPI")?;
    let gdt: Vec<u8> = DESCRIPTORES.iter().flat_map(|d| d.to_le_bytes()).collect();
    poner(ram, GDT, &gdt, "la GDT")?;
    let memoria = e820(ram, d.ecam);
    match arranque {
        Arranque::Plano { programa, direccion, entrada } => {
            if *entrada >= mapa::UN_MIB || direccion.saturating_add(programa.len() as u64) > mapa::INICIO_VIDEO {
                return Err(format!(
                    "un programa plano va bajo 640 KiB y entra bajo 1 MiB: {} bytes en {:#x}, entrada {:#x}",
                    programa.len(),
                    direccion,
                    entrada
                ));
            }
            poner(ram, *direccion, programa, "el programa")?;
            Ok(Partida::Real { entrada: *entrada })
        }
        Arranque::Pvh { imagen, ordenes, modulos } => cargar_pvh(ram, imagen, ordenes, modulos, &memoria),
        Arranque::BzImage { imagen, ordenes, initrd } => cargar_bzimage(ram, imagen, ordenes, initrd.as_deref(), &memoria),
    }
}

fn trozo(imagen: &[u8], desde: u64, largo: u64) -> Result<&[u8], String> {
    usize::try_from(desde)
        .ok()
        .zip(usize::try_from(largo).ok())
        .and_then(|(d, l)| imagen.get(d..d.checked_add(l)?))
        .ok_or_else(|| format!("la imagen está cortada: faltan {} bytes en {:#x}", largo, desde))
}

fn le16(i: &[u8], d: u64) -> Result<u16, String> {
    Ok(u16::from_le_bytes(trozo(i, d, 2)?.try_into().unwrap_or_default()))
}

fn le32(i: &[u8], d: u64) -> Result<u32, String> {
    Ok(u32::from_le_bytes(trozo(i, d, 4)?.try_into().unwrap_or_default()))
}

fn le64(i: &[u8], d: u64) -> Result<u64, String> {
    Ok(u64::from_le_bytes(trozo(i, d, 8)?.try_into().unwrap_or_default()))
}

/// La entrada de 32 bits de la nota PVH dentro de un segmento de notas.
fn entrada_pvh(notas: &[u8]) -> Option<u64> {
    const PHYS32_ENTRY: u32 = 18;
    let mut i = 0usize;
    while let Some(cabecera) = notas.get(i..i + 12) {
        let campo = |n: usize| u32::from_le_bytes(cabecera[n * 4..n * 4 + 4].try_into().unwrap_or_default());
        let (nombre, datos, tipo) = (campo(0) as usize, campo(1) as usize, campo(2));
        let d = i + 12 + nombre.checked_next_multiple_of(4)?;
        if tipo == PHYS32_ENTRY && notas.get(i + 12..i + 12 + nombre)? == b"Xen\0" {
            let v = notas.get(d..d + datos)?;
            return match datos {
                4 => Some(u64::from(u32::from_le_bytes(v.try_into().ok()?))),
                8 => Some(u64::from_le_bytes(v.try_into().ok()?)),
                _ => None,
            };
        }
        i = d.checked_add(datos.checked_next_multiple_of(4)?)?;
    }
    None
}

fn cargar_pvh(ram: &Ram, imagen: &[u8], ordenes: &str, modulos: &[Vec<u8>], memoria: &[(u64, u64, u32)]) -> Result<Partida, String> {
    const PT_LOAD: u32 = 1;
    const PT_NOTE: u32 = 4;
    if trozo(imagen, 0, 6)? != b"\x7FELF\x02\x01" || le16(imagen, 18)? != 62 {
        return Err(String::from("la imagen no es un ELF de 64 bits para x86-64"));
    }
    let (tabla, tamano, cantidad) = (le64(imagen, 32)?, u64::from(le16(imagen, 54)?), u64::from(le16(imagen, 56)?));
    let mut entrada = None;
    let mut fin_imagen = mapa::UN_MIB;
    for i in 0..cantidad {
        let p = tabla.saturating_add(i * tamano);
        let (tipo, desde, fisica, en_archivo, en_memoria) =
            (le32(imagen, p)?, le64(imagen, p + 8)?, le64(imagen, p + 24)?, le64(imagen, p + 32)?, le64(imagen, p + 40)?);
        if tipo == PT_NOTE {
            entrada = entrada.or_else(|| entrada_pvh(trozo(imagen, desde, en_archivo).ok()?));
        }
        if tipo != PT_LOAD || en_memoria == 0 {
            continue;
        }
        if fisica < mapa::UN_MIB || en_archivo > en_memoria {
            return Err(format!("el segmento {} carga {} bytes en {:#x}: debe ir desde 1 MiB", i, en_memoria, fisica));
        }
        poner(ram, fisica, trozo(imagen, desde, en_archivo)?, "un segmento del ELF")?;
        ram.borrar(fisica + en_archivo, en_memoria - en_archivo)
            .map_err(|_| format!("el segmento {} (hasta {:#x}) no cabe en la memoria", i, fisica.saturating_add(en_memoria)))?;
        fin_imagen = fin_imagen.max(fisica + en_memoria);
    }
    let entrada = entrada.ok_or_else(|| String::from("el ELF no tiene la nota PVH (XEN_ELFNOTE_PHYS32_ENTRY)"))?;
    if modulos.len() > MODULOS_MAXIMOS {
        return Err(format!("son {} módulos y caben {}", modulos.len(), MODULOS_MAXIMOS));
    }
    poner_ordenes(ram, ordenes, ORDENES_MAXIMO - 1)?;

    // Los módulos van al final de la memoria baja, hacia abajo.
    let mut tope = ram.fin_bajo();
    let mut lista = Vec::new();
    for (i, m) in modulos.iter().enumerate() {
        tope = tope.checked_sub(m.len() as u64).map(|t| t & !0xFFF).filter(|t| *t >= fin_imagen).ok_or_else(|| {
            format!("el módulo {} ({} bytes) no cabe sobre la imagen, que llega a {:#x}", i, m.len(), fin_imagen)
        })?;
        poner(ram, tope, m, "un módulo")?;
        for v in [tope, m.len() as u64, 0, 0] {
            lista.extend_from_slice(&v.to_le_bytes());
        }
    }
    poner(ram, MODULOS_PVH, &lista, "la lista de módulos")?;

    let mut tabla_memoria = Vec::new();
    for &(inicio, largo, tipo) in memoria {
        tabla_memoria.extend_from_slice(&inicio.to_le_bytes());
        tabla_memoria.extend_from_slice(&largo.to_le_bytes());
        tabla_memoria.extend_from_slice(&tipo.to_le_bytes());
        tabla_memoria.extend_from_slice(&0u32.to_le_bytes());
    }
    poner(ram, MAPA_PVH, &tabla_memoria, "el mapa de memoria")?;

    // hvm_start_info, versión 1.
    let mut info = Vec::new();
    for v in [0x336E_C578u32, 1, 0, modulos.len() as u32] {
        info.extend_from_slice(&v.to_le_bytes());
    }
    for v in [MODULOS_PVH, ORDENES, mapa::TABLAS_ACPI, MAPA_PVH] {
        info.extend_from_slice(&v.to_le_bytes());
    }
    info.extend_from_slice(&(memoria.len() as u32).to_le_bytes());
    info.extend_from_slice(&0u32.to_le_bytes());
    poner(ram, INICIO_PVH, &info, "la información de arranque")?;
    Ok(Partida::Protegido { entrada, rbx: INICIO_PVH, rsi: 0 })
}

fn cargar_bzimage(
    ram: &Ram,
    imagen: &[u8],
    ordenes: &str,
    initrd: Option<&[u8]>,
    memoria: &[(u64, u64, u32)],
) -> Result<Partida, String> {
    if le16(imagen, 0x1FE)? != 0xAA55 || trozo(imagen, 0x202, 4)? != b"HdrS" {
        return Err(String::from("la imagen no tiene la cabecera del protocolo de arranque de x86"));
    }
    let version = le16(imagen, 0x206)?;
    let banderas = trozo(imagen, 0x211, 1)?[0];
    if version < 0x206 || banderas & 1 == 0 {
        return Err(format!("protocolo de arranque {:#x} (banderas {:#x}): hace falta 2.06 con carga alta", version, banderas));
    }
    let sectores = match trozo(imagen, 0x1F1, 1)?[0] {
        0 => 4,
        n => u64::from(n),
    };
    let desde = (sectores + 1) * 512;
    let nucleo = trozo(imagen, desde, (imagen.len() as u64).saturating_sub(desde))?;
    // Lo que el núcleo necesita mientras se descomprime.
    let mut fin = mapa::UN_MIB + nucleo.len() as u64;
    if version >= 0x20A {
        fin = fin.max(le64(imagen, 0x258)?.saturating_add(u64::from(le32(imagen, 0x260)?)));
    }
    if fin > ram.fin_bajo() {
        return Err(format!("el núcleo necesita memoria hasta {:#x} y la baja llega a {:#x}", fin, ram.fin_bajo()));
    }
    poner(ram, mapa::UN_MIB, nucleo, "el núcleo")?;
    poner_ordenes(ram, ordenes, le32(imagen, 0x238)? as usize)?;

    let mut parametros = alloc::vec![0u8; 4096];
    let fin_cabecera = 0x202 + u64::from(trozo(imagen, 0x201, 1)?[0]);
    let cabecera = trozo(imagen, 0x1F1, fin_cabecera.min(0x290) - 0x1F1)?;
    parametros[0x1F1..0x1F1 + cabecera.len()].copy_from_slice(cabecera);
    let mut fijar = |d: usize, v: &[u8]| parametros[d..d + v.len()].copy_from_slice(v);
    fijar(0x070, &mapa::TABLAS_ACPI.to_le_bytes());
    // Modo de vídeo normal y cargador sin número asignado.
    fijar(0x1FA, &0xFFFFu16.to_le_bytes());
    fijar(0x210, &[0xFF]);
    fijar(0x228, &(ORDENES as u32).to_le_bytes());
    if let Some(initrd) = initrd {
        let tope = ram.fin_bajo().min(u64::from(le32(imagen, 0x22C)?) + 1);
        let direccion = tope.checked_sub(initrd.len() as u64).map(|d| d & !0xFFF).filter(|d| *d >= fin).ok_or_else(|| {
            format!("el initrd ({} bytes) no cabe entre {:#x} y {:#x}", initrd.len(), fin, tope)
        })?;
        poner(ram, direccion, initrd, "el initrd")?;
        fijar(0x218, &(direccion as u32).to_le_bytes());
        fijar(0x21C, &(initrd.len() as u32).to_le_bytes());
    }
    fijar(0x1E8, &[memoria.len() as u8]);
    for (i, &(inicio, largo, tipo)) in memoria.iter().enumerate() {
        let d = 0x2D0 + i * 20;
        fijar(d, &inicio.to_le_bytes());
        fijar(d + 8, &largo.to_le_bytes());
        fijar(d + 16, &tipo.to_le_bytes());
    }
    poner(ram, PARAMETROS, &parametros, "los parámetros de arranque")?;
    let entrada = match le32(imagen, 0x214)? {
        0 => mapa::UN_MIB,
        e => u64::from(e),
    };
    Ok(Partida::Protegido { entrada, rbx: 0, rsi: PARAMETROS })
}
