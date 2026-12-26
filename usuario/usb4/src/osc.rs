//! Quién administra el USB4: el firmware del equipo o el sistema. Se acuerda
//! con `_OSC` de `\_SB`: primero se pregunta si cede el USB4 y después qué
//! túneles deja hacer.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use biblioteca::interfaz::valor_acpi;
use biblioteca::{Error, Recurso, acpi};

const PLATAFORMA: [u8; 16] = match acpi::uuid("0811B06E-4A27-44F9-8D60-3CBBC22E7B48") {
    Some(u) => u,
    None => panic!("identificador mal escrito"),
};
const USB4: [u8; 16] = match acpi::uuid("23A0D13A-26AB-486C-9C5F-0FFA525A575A") {
    Some(u) => u,
    None => panic!("identificador mal escrito"),
};

const PREGUNTAR: u32 = 1 << 0;
/// Falla general, identificador o revisión desconocidos. El bit 4 solo dice que
/// quitó algo de lo pedido.
const ERRORES: u32 = 0b1110;
const PLATAFORMA_USB4: u32 = 1 << 18;

const USB3: u32 = 1 << 0;
const DP: u32 = 1 << 1;
const PCIE: u32 = 1 << 2;
const EQUIPOS: u32 = 1 << 3;

/// Qué túneles puede hacer el sistema.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Permitidos {
    /// El firmware del equipo cedió la administración de forma expresa.
    pub nativo: bool,
    pub usb3: bool,
    pub dp: bool,
    pub pcie: bool,
    pub equipos: bool,
}

impl Permitidos {
    /// Sin acuerdo de por medio: todo, como en los equipos sin `_OSC` de USB4.
    pub const TODOS: Permitidos = Permitidos { nativo: false, usb3: true, dp: true, pcie: true, equipos: true };
}

impl fmt::Display for Permitidos {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut algo = false;
        for (si, nombre) in [(self.usb3, "USB 3"), (self.dp, "DisplayPort"), (self.pcie, "PCIe"), (self.equipos, "otros equipos")] {
            if si {
                f.write_str(if algo { ", " } else { "" })?;
                f.write_str(nombre)?;
                algo = true;
            }
        }
        if algo { Ok(()) } else { f.write_str("ninguno") }
    }
}

/// `_OSC(uuid, revisión, cantidad, palabras)` con las palabras de `p`, que
/// quedan como las devolvió. `Ok(false)` si el equipo no conoce ese acuerdo.
fn evaluar(recurso: &Recurso, uuid: &[u8; 16], p: &mut [u32]) -> Result<bool, Error> {
    let mut a = Vec::with_capacity(96);
    let mut numero = |v: u32| a.extend_from_slice(&v.to_le_bytes());
    numero(4);
    numero(valor_acpi::BUFER);
    numero(16);
    a.extend_from_slice(uuid);
    for v in [1, p.len() as u64] {
        a.extend_from_slice(&valor_acpi::ENTERO.to_le_bytes());
        a.extend_from_slice(&v.to_le_bytes());
    }
    a.extend_from_slice(&valor_acpi::BUFER.to_le_bytes());
    a.extend_from_slice(&(p.len() as u32 * 4).to_le_bytes());
    for v in p.iter() {
        a.extend_from_slice(&v.to_le_bytes());
    }
    let r = match recurso.acpi_evaluar("\\_SB._OSC", Some(&a)) {
        Ok(r) => r,
        Err(Error::NoEncontrado) => return Ok(false),
        Err(e) => return Err(e),
    };
    let mut palabras = r.chunks_exact(4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    if palabras.next() != Some(valor_acpi::BUFER) || palabras.next() != Some(p.len() as u32 * 4) {
        return Err(Error::FormatoInvalido);
    }
    for d in p.iter_mut() {
        *d = palabras.next().ok_or(Error::FormatoInvalido)?;
    }
    Ok(p[0] & ERRORES == 0)
}

/// Pide la administración del USB4. `recurso` lleva la parte `Acpi`. Se llama
/// una vez, y solo si el equipo tiene un NHI. Devuelve también lo que pasó.
pub fn negociar(recurso: &Recurso) -> (Permitidos, Vec<String>) {
    let mut notas = Vec::new();
    match pedir(recurso, &mut notas) {
        Ok(Some(p)) => {
            notas.push(format!("el firmware del equipo cede el USB4: {}", p));
            (p, notas)
        }
        Ok(None) => (Permitidos::TODOS, notas),
        Err(e) => {
            notas.push(format!("no hubo acuerdo sobre el USB4 con el firmware del equipo: {} ({:?})", e.nombre(), e));
            (Permitidos::TODOS, notas)
        }
    }
}

fn pedir(recurso: &Recurso, notas: &mut Vec<String>) -> Result<Option<Permitidos>, Error> {
    let mut p = [PREGUNTAR, PLATAFORMA_USB4];
    if !evaluar(recurso, &PLATAFORMA, &mut p)? {
        notas.push(String::from("el firmware del equipo no negocia sus funciones"));
        return Ok(None);
    }
    // La segunda vez se repite solo lo que aceptó, ya en firme.
    p[0] = 0;
    if !evaluar(recurso, &PLATAFORMA, &mut p)? || p[1] & PLATAFORMA_USB4 == 0 {
        notas.push(String::from("el firmware del equipo no trata el USB4 aparte"));
        return Ok(None);
    }
    let todos = USB3 | DP | PCIE | EQUIPOS;
    let mut p = [PREGUNTAR, 0, todos];
    if !evaluar(recurso, &USB4, &mut p)? {
        notas.push(String::from("el firmware del equipo no conoce el acuerdo de USB4"));
        return Ok(None);
    }
    p[0] = 0;
    p[1] = 0;
    if !evaluar(recurso, &USB4, &mut p)? {
        notas.push(String::from("el firmware del equipo rechazó lo que él mismo había aceptado"));
        return Ok(None);
    }
    let dado = p[2] & todos;
    if dado == 0 {
        // Lo sigue administrando él, con el firmware del chip.
        notas.push(String::from("el firmware del equipo no cede ningún túnel"));
        return Ok(None);
    }
    Ok(Some(Permitidos {
        nativo: true,
        usb3: dado & USB3 != 0,
        dp: dado & DP != 0,
        pcie: dado & PCIE != 0,
        equipos: dado & EQUIPOS != 0,
    }))
}
