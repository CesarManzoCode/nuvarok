//! Los contenedores de firmware de Atheros y Qualcomm: `fw-N.bin` (ath6kl),
//! `firmware-N.bin` (ath10k), `firmware-2.bin` (ath11k/ath12k) y `board-2.bin`,
//! que lleva un dato de placa por combinación de identificadores.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;

use crate::le::u32_en;

/// Un elemento: identificador y contenido.
#[derive(Clone, Copy)]
pub struct Elemento<'a> {
    pub id: u32,
    pub datos: &'a [u8],
}

/// La lista de elementos `{id: le32, largo: le32, datos}`. Con `alineados`, cada
/// uno se rellena a 4 bytes (ath10k en adelante; ath6kl no).
pub fn elementos(d: &[u8], alineados: bool) -> Result<Vec<Elemento<'_>>, Fallo> {
    let mut lista = Vec::new();
    let mut i = 0usize;
    while d.len().saturating_sub(i) >= 8 {
        let id = u32_en(d, i).unwrap_or(0);
        let largo = u32_en(d, i + 4).unwrap_or(0) as usize;
        let inicio = i + 8;
        let fin = inicio.checked_add(largo).filter(|&f| f <= d.len()).ok_or_else(|| {
            Fallo::protocolo(format!("el elemento {} en {:#x} dice {} bytes y quedan {}", id, i, largo, d.len() - inicio))
        })?;
        lista.push(Elemento { id, datos: &d[inicio..fin] });
        i = if alineados { inicio.saturating_add(largo.next_multiple_of(4)) } else { fin };
        if i > d.len() {
            break;
        }
    }
    Ok(lista)
}

/// Lo que sigue a la marca inicial (con su cero). `alineada`: la marca se
/// rellena a 4 bytes.
pub fn cuerpo<'a>(d: &'a [u8], marca: &str, alineada: bool, archivo: &str) -> Result<&'a [u8], Fallo> {
    let n = marca.len() + 1;
    let empieza = d.len() >= n && &d[..marca.len()] == marca.as_bytes() && d[marca.len()] == 0;
    if !empieza {
        return Err(Fallo::protocolo(format!("«{}» no empieza con la marca «{}»", archivo, marca)));
    }
    let n = if alineada { n.next_multiple_of(4) } else { n };
    d.get(n..).ok_or_else(|| Fallo::protocolo(format!("«{}» se corta tras la marca", archivo)))
}

/// Identificadores de elementos de `board-2.bin`.
pub const BD_PLACA: u32 = 0;
/// En ath11k/ath12k, los de la base regulatoria.
pub const BD_REGDB: u32 = 1;
const BD_NOMBRE: u32 = 0;
const BD_DATOS: u32 = 1;

/// El dato de placa (o de `regdb`, según `tipo`) para el primero de `nombres`
/// que esté en `board-2.bin`. `marca` es `QCA-ATH1xK-BOARD`.
pub fn de_board2<'a>(d: &'a [u8], marca: &str, tipo: u32, nombres: &[String]) -> Result<(String, &'a [u8]), Fallo> {
    let resto = cuerpo(d, marca, true, "board-2.bin")?;
    let lista = elementos(resto, true)?;
    for nombre in nombres {
        for e in lista.iter().filter(|e| e.id == tipo) {
            let partes = elementos(e.datos, true)?;
            let mut coincide = false;
            for p in &partes {
                match p.id {
                    BD_NOMBRE => coincide |= p.datos == nombre.as_bytes(),
                    BD_DATOS if coincide => return Ok((nombre.clone(), p.datos)),
                    _ => {}
                }
            }
        }
    }
    Err(Fallo::protocolo(format!("board-2.bin no tiene dato para ninguna de: {}", nombres.join(" | "))))
}

/// Las imágenes que trae un `firmware-2.bin` de ath11k o ath12k.
#[derive(Default, Clone, Copy)]
pub struct Firmware2<'a> {
    pub amss: Option<&'a [u8]>,
    pub m3: Option<&'a [u8]>,
    /// El microcontrolador auxiliar de los QCC2072.
    pub auxiliar: Option<&'a [u8]>,
}

pub fn de_firmware2<'a>(d: &'a [u8], marca: &str) -> Result<Firmware2<'a>, Fallo> {
    let resto = cuerpo(d, marca, true, "firmware-2.bin")?;
    let mut f = Firmware2::default();
    for e in elementos(resto, true)? {
        match e.id {
            2 => f.amss = Some(e.datos),
            3 => f.m3 = Some(e.datos),
            5 => f.auxiliar = Some(e.datos),
            _ => {}
        }
    }
    Ok(f)
}

/// Los nombres con que se busca el dato de placa de un ath11k o ath12k, del
/// más preciso al más general.
pub fn nombres_de_placa(bus: &str, pci: (u16, u16, u16, u16), chip: u32, placa: u32) -> Vec<String> {
    alloc::vec![
        format!(
            "bus={},vendor={:04x},device={:04x},subsystem-vendor={:04x},subsystem-device={:04x},qmi-chip-id={},qmi-board-id={}",
            bus, pci.0, pci.1, pci.2, pci.3, chip, placa
        ),
        format!("bus={},qmi-chip-id={},qmi-board-id={}", bus, chip, placa),
        format!("bus={},qmi-chip-id={}", bus, chip),
        format!("bus={}", bus),
    ]
}
