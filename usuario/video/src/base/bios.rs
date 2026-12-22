//! El BIOS de video. En un procesador con gráfica integrada no tiene memoria
//! propia: el firmware lo deja copiado en la sombra de la ROM (física
//! 0xC0000); si ahí no vale, se busca en la ROM de expansión del aparato (si
//! el firmware la dejó encendida) y al principio de la memoria de video. Cada
//! copia se comprueba entera (`Atom::nuevo`: firmas, largo, suma y tablas)
//! antes de usarla.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use nv::{Aparato, Memoria, Recurso};

use super::{Con, Mapa};
use crate::atom::Atom;
use crate::interfaz::{Falla, R};

/// La sombra de la ROM de video: 128 KiB desde aquí.
const SOMBRA: u64 = 0xc_0000;
const LARGO_SOMBRA: usize = 128 << 10;
/// Registro de configuración PCI de la ROM de expansión.
const CONFIG_ROM: u32 = 0x30;

/// Un BIOS comprobado.
pub struct Bios {
    pub rom: Vec<u8>,
    pub atom: Atom,
    /// De dónde salió y por qué no valieron las copias anteriores.
    pub origen: String,
}

/// Recorta la copia al largo que dice la ROM y la comprueba entera.
fn validar(mut datos: Vec<u8>) -> R<(Vec<u8>, Atom)> {
    if datos.len() < 3 || datos[0] != 0x55 || datos[1] != 0xaa {
        return Err(Falla::nueva(format!("no empieza con la firma de ROM 55 AA (empieza con {:02x?})", &datos[..datos.len().min(4)])));
    }
    let largo = usize::from(datos[2]) * 512;
    if largo == 0 || largo > datos.len() {
        return Err(Falla::nueva(format!("dice medir {} bytes y hay {}", largo, datos.len())));
    }
    datos.truncate(largo);
    let atom = Atom::nuevo(&datos)?;
    Ok((datos, atom))
}

fn copiar(mapa: &Mapa, largo: usize) -> Vec<u8> {
    let mut datos = alloc::vec![0u8; largo.min(mapa.largo())];
    mapa.copiar_desde(0, &mut datos);
    datos
}

fn fisica(memoria_fisica: Option<&Recurso>, base: u64, que: &str) -> R<Vec<u8>> {
    let recurso = memoria_fisica.ok_or_else(|| Falla::nueva("el proceso no recibió el recurso de memoria física"))?;
    let memoria = Memoria::fisica(recurso, base, LARGO_SOMBRA as u64).con(&format!("MemoriaFisica({})", que))?;
    let mapa = Mapa::nuevo(memoria, LARGO_SOMBRA, false, &format!("EspacioMapear({})", que))?;
    Ok(copiar(&mapa, LARGO_SOMBRA))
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
    fisica(memoria_fisica, base & !0xfff, "ROM")
}

/// El BIOS de video; si ninguna copia vale, por qué cada una.
pub fn leer(aparato: &Aparato, bar0: &Mapa, memoria_fisica: Option<&Recurso>) -> R<Bios> {
    let mut razones = String::new();
    let intentos: [(&str, &dyn Fn() -> R<Vec<u8>>); 3] = [
        ("sombra de la ROM en 0xC0000", &|| fisica(memoria_fisica, SOMBRA, "0xC0000")),
        ("ROM de expansión del aparato", &|| de_rom(aparato, memoria_fisica)),
        ("principio de la memoria de video", &|| Ok(copiar(bar0, LARGO_SOMBRA))),
    ];
    for (origen, leer) in intentos {
        match leer().and_then(validar) {
            Ok((rom, atom)) => {
                let origen = format!("{} ({} bytes){}", origen, rom.len(), razones);
                return Ok(Bios { rom, atom, origen });
            }
            Err(e) => razones.push_str(&format!("; en la {}: {}", origen, e)),
        }
    }
    Err(Falla::nueva(format!("no hay un BIOS de video que valga{}", razones)))
}
