//! El BIOS de video. Se busca donde lo deja el firmware —al principio de la
//! memoria de video, en la sombra de la ROM (física 0xC0000), en la ROM de
//! expansión— y, en las tarjetas con memoria propia, leyendo la ROM por los
//! registros del chip. Cada copia se comprueba entera (`Atom::nuevo`: firmas,
//! largo, suma y tablas) antes de usarla.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::fallo::{Con, Fallo};
use controlador::pci::Registros;
use nv::{Aparato, Memoria, Recurso};

use atom::Atom;
use crate::chip::{Chip, Familia};
use crate::memoria::Gmc;
use crate::mmio::Mmio;

/// La sombra de la ROM de video: 128 KiB desde aquí.
const SOMBRA: u64 = 0xc_0000;
const LARGO_SOMBRA: usize = 128 << 10;
/// Registro de configuración PCI de la ROM de expansión.
const CONFIG_ROM: u32 = 0x30;
/// El más largo que se lee por los registros.
const TOPE: usize = 256 << 10;

/// Índice y dato de la ROM: directos en Southern Islands.
const ROM_INDEX_SI: u32 = 0x2a;
const ROM_DATA_SI: u32 = 0x2b;
/// Los mismos, por el par indirecto del SMC, de Sea Islands en adelante.
const IX_ROM_INDEX: u32 = 0xc060_0010;
const IX_ROM_DATA: u32 = 0xc060_0014;
const SMC_INDEX_0: u32 = 0x80;
const SMC_INDEX_11: u32 = 0x1ac;

/// Un BIOS comprobado.
pub struct Bios {
    pub atom: Atom,
    /// De dónde salió y por qué no valieron las copias anteriores.
    pub origen: String,
}

fn error(texto: String) -> Fallo {
    Fallo::protocolo(texto)
}

/// Lo que mide una copia según su cabecera.
fn largo(datos: &[u8]) -> Result<usize, Fallo> {
    if datos.len() < 3 || datos[0] != 0x55 || datos[1] != 0xaa {
        return Err(error(format!("no empieza con la firma de ROM 55 AA (empieza con {:02x?})", &datos[..datos.len().min(4)])));
    }
    let largo = usize::from(datos[2]) * 512;
    if largo == 0 || largo > TOPE {
        return Err(error(format!("dice medir {largo} bytes")));
    }
    Ok(largo)
}

/// Recorta la copia a su largo y la comprueba entera.
fn validar(mut datos: Vec<u8>) -> Result<(usize, Atom), Fallo> {
    let largo = largo(&datos)?;
    if largo > datos.len() {
        return Err(error(format!("dice medir {largo} bytes y hay {}", datos.len())));
    }
    datos.truncate(largo);
    let atom = Atom::nuevo(&datos).map_err(|e| error(e.texto))?;
    Ok((largo, atom))
}

fn de_video(gmc: &Gmc) -> Result<Vec<u8>, Fallo> {
    let mut datos = alloc::vec![0u8; TOPE.min(usize::try_from(gmc.visible).unwrap_or(TOPE))];
    gmc.leer_video(0, &mut datos)?;
    Ok(datos)
}

fn fisica(recurso: Option<&Recurso>, base: u64, que: &str) -> Result<Vec<u8>, Fallo> {
    let recurso = recurso.ok_or_else(|| error(String::from("el proceso no recibió el recurso de memoria física")))?;
    let memoria = Memoria::fisica(recurso, base, LARGO_SOMBRA as u64).con(&format!("MemoriaFisica({que})"))?;
    let mapa = Registros::de(memoria, LARGO_SOMBRA)?;
    let mut datos = alloc::vec![0u8; LARGO_SOMBRA];
    mapa.copiar_de(0, &mut datos);
    Ok(datos)
}

fn de_expansion(aparato: &Aparato, recurso: Option<&Recurso>) -> Result<Vec<u8>, Fallo> {
    let registro = aparato.config_leer(CONFIG_ROM, 4).con("AparatoConfigLeer(ROM)")? as u32;
    let base = u64::from(registro & 0xffff_f800);
    if base == 0 || registro & 1 == 0 {
        return Err(error(format!("registro de la ROM = {registro:#010x}: sin dirección o apagada")));
    }
    fisica(recurso, base & !0xfff, "ROM")
}

fn de_registros(mmio: &Mmio, chip: Chip) -> Result<Vec<u8>, Fallo> {
    if chip.integrada() {
        return Err(error(String::from("una gráfica integrada no tiene ROM propia")));
    }
    let (indice, dato) = match chip.familia() {
        Familia::Si => (ROM_INDEX_SI, ROM_DATA_SI),
        Familia::Ci => (SMC_INDEX_0, SMC_INDEX_0 + 1),
        Familia::Vi => (SMC_INDEX_11, SMC_INDEX_11 + 1),
    };
    if chip.familia() == Familia::Si {
        mmio.escribir(indice, 0);
    } else {
        mmio.escribir(indice, IX_ROM_INDEX);
        mmio.escribir(dato, 0);
        mmio.escribir(indice, IX_ROM_DATA);
    }
    // Cada lectura del dato avanza cuatro bytes.
    let mut datos = Vec::from(mmio.leer(dato).to_le_bytes());
    let total = largo(&datos)?;
    while datos.len() < total {
        datos.extend_from_slice(&mmio.leer(dato).to_le_bytes());
    }
    Ok(datos)
}

/// El BIOS de video; si ninguna copia vale, por qué cada una.
pub fn leer(
    aparato: &Aparato,
    mmio: &Mmio,
    gmc: Option<&Gmc>,
    chip: Chip,
    recurso: Option<&Recurso>,
) -> Result<Bios, Fallo> {
    let mut razones = String::new();
    let intentos: [(&str, &dyn Fn() -> Result<Vec<u8>, Fallo>); 4] = [
        ("memoria de video", &|| match gmc {
            Some(g) => de_video(g),
            None => Err(error(String::from("la gráfica todavía no está en marcha"))),
        }),
        ("sombra de la ROM en 0xC0000", &|| fisica(recurso, SOMBRA, "0xC0000")),
        ("ROM de expansión", &|| de_expansion(aparato, recurso)),
        ("ROM leída por registros", &|| de_registros(mmio, chip)),
    ];
    for (origen, leer) in intentos {
        match leer().and_then(validar) {
            Ok((bytes, atom)) => {
                return Ok(Bios { atom, origen: format!("{origen} ({bytes} bytes){razones}") });
            }
            Err(e) => razones.push_str(&format!("; en la {origen}: {}", e.texto)),
        }
    }
    Err(error(format!("no hay un BIOS de video que valga{razones}")))
}
