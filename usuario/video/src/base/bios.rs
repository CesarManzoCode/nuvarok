//! El BIOS de video. En un procesador con gráfica integrada no tiene memoria
//! propia: el firmware lo deja copiado en la sombra de la ROM (física
//! 0xC0000); si no está ahí, se busca al principio de la memoria de video y en
//! la ROM de expansión del aparato, si el firmware la dejó encendida. Cada
//! copia se comprueba (firma de ROM y marca ATOM) antes de usarla.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::{Aparato, Memoria, Recurso};

use super::{Con, Mapa};
use crate::interfaz::{Falla, R};

/// La sombra de la ROM de video: 128 KiB desde aquí.
const SOMBRA: u64 = 0xc_0000;
const LARGO_SOMBRA: usize = 128 << 10;
/// Registro de configuración PCI de la ROM de expansión.
const CONFIG_ROM: u32 = 0x30;

/// El largo de la ROM si `datos` es un BIOS de video ATOM.
fn largo_valido(datos: &[u8]) -> R<usize> {
    if datos.len() < 0x4a || datos[0] != 0x55 || datos[1] != 0xaa {
        return Err(Falla::nueva(format!("no empieza con la firma de ROM 55 AA (empieza con {:02x?})", &datos[..2.min(datos.len())])));
    }
    let largo = usize::from(datos[2]) * 512;
    if largo < 0x4a || largo > datos.len() {
        return Err(Falla::nueva(format!("dice medir {} bytes y hay {}", largo, datos.len())));
    }
    let cabecera = usize::from(u16::from_le_bytes([datos[0x48], datos[0x49]]));
    match datos.get(cabecera + 4..cabecera + 8) {
        Some(marca) if marca == b"ATOM" || marca == b"MOTA" => Ok(largo),
        Some(marca) => Err(Falla::nueva(format!("su cabecera en {:#x} dice {:02x?}, no ATOM", cabecera, marca))),
        None => Err(Falla::nueva(format!("su cabecera en {:#x} está fuera de la ROM", cabecera))),
    }
}

fn copiar(mapa: &Mapa) -> R<Vec<u8>> {
    let mut datos = alloc::vec![0u8; mapa.largo()];
    mapa.copiar_desde(0, &mut datos);
    let largo = largo_valido(&datos)?;
    datos.truncate(largo);
    Ok(datos)
}

fn de_sombra(memoria_fisica: Option<&Recurso>) -> R<Vec<u8>> {
    let recurso = memoria_fisica.ok_or_else(|| Falla::nueva("el proceso no recibió el recurso de memoria física"))?;
    let memoria = Memoria::fisica(recurso, SOMBRA, LARGO_SOMBRA as u64).con("MemoriaFisica(0xC0000)")?;
    copiar(&Mapa::nuevo(memoria, LARGO_SOMBRA, false, "EspacioMapear(0xC0000)")?)
}

fn de_video(bar0: &Mapa) -> R<Vec<u8>> {
    let mut datos = alloc::vec![0u8; LARGO_SOMBRA.min(bar0.largo())];
    bar0.copiar_desde(0, &mut datos);
    let largo = largo_valido(&datos)?;
    datos.truncate(largo);
    Ok(datos)
}

fn de_rom(aparato: &Aparato, memoria_fisica: Option<&Recurso>) -> R<Vec<u8>> {
    let registro = aparato.config_leer(CONFIG_ROM, 4).con("AparatoConfigLeer(ROM)")? as u32;
    let base = u64::from(registro & 0xffff_f800);
    if base == 0 || registro & 1 == 0 {
        return Err(Falla::nueva(format!(
            "registro de la ROM = {:#010x}: sin dirección o apagada, y encenderla es del núcleo",
            registro
        )));
    }
    let recurso = memoria_fisica.ok_or_else(|| Falla::nueva("el proceso no recibió el recurso de memoria física"))?;
    let memoria = Memoria::fisica(recurso, base & !0xfff, LARGO_SOMBRA as u64).con("MemoriaFisica(ROM)")?;
    copiar(&Mapa::nuevo(memoria, LARGO_SOMBRA, false, "EspacioMapear(ROM)")?)
}

/// El BIOS de video y de dónde salió; si ninguna copia vale, por qué cada una.
pub fn leer(aparato: &Aparato, bar0: &Mapa, memoria_fisica: Option<&Recurso>) -> R<(Vec<u8>, String)> {
    let mut razones = String::new();
    let intentos: [(&str, &dyn Fn() -> R<Vec<u8>>); 3] = [
        ("sombra de la ROM en 0xC0000", &|| de_sombra(memoria_fisica)),
        ("principio de la memoria de video", &|| de_video(bar0)),
        ("ROM de expansión del aparato", &|| de_rom(aparato, memoria_fisica)),
    ];
    for (origen, leer) in intentos {
        match leer() {
            Ok(rom) => {
                let origen = format!("{} ({} bytes){}", origen, rom.len(), razones);
                return Ok((rom, origen));
            }
            Err(e) => razones.push_str(&format!("; en la {}: {}", origen, e)),
        }
    }
    Err(Falla::nueva(format!("no hay BIOS de video{}", razones)))
}
