//! Los microcódigos `bnx2/*`: dos procesadores RV2P y cinco MIPS. La cabecera
//! de cada archivo son palabras de 32 bits con el byte alto primero.

use alloc::format;
use alloc::vec::Vec;

use controlador::Fallo;

use crate::acceso::Acceso;
use crate::regs::*;

fn palabra(f: &[u8], en: usize) -> Result<u32, Fallo> {
    en.checked_add(4)
        .and_then(|fin| f.get(en..fin))
        .and_then(|b| b.try_into().ok())
        .map(u32::from_be_bytes)
        .ok_or_else(|| Fallo::protocolo(format!("microcódigo recortado en el byte {}", en)))
}

/// El tramo de `largo` bytes desde `en`.
fn tramo(f: &[u8], en: u32, largo: u32) -> Result<&[u8], Fallo> {
    let (en, largo) = (en as usize, largo as usize);
    en.checked_add(largo)
        .filter(|_| largo % 4 == 0)
        .and_then(|fin| f.get(en..fin))
        .ok_or_else(|| Fallo::protocolo(format!("microcódigo con una sección de {} bytes en {} que no cabe", largo, en)))
}

/// Carga un procesador RV2P; `entrada` es su cabecera: dirección, largo,
/// desplazamiento y ocho arreglos.
fn rv2p(a: &Acceso, f: &[u8], entrada: usize, proc: u32) -> Result<(), Fallo> {
    let largo = palabra(f, entrada + 4)?;
    let codigo = tramo(f, palabra(f, entrada + 8)?, largo)?;
    let (orden, reinicio) = if proc == 1 {
        (RV2P_PROC1_ADDR_CMD, RV2P_PROC1_RESET)
    } else {
        (RV2P_PROC2_ADDR_CMD, RV2P_PROC2_RESET)
    };
    for (i, par) in codigo.chunks_exact(8).enumerate() {
        a.escribir(RV2P_INSTR_HIGH, palabra(par, 0)?);
        a.escribir(RV2P_INSTR_LOW, palabra(par, 4)?);
        a.escribir(orden, i as u32 | RV2P_RDWR);
    }
    for i in 0..8usize {
        let en = palabra(f, entrada + 12 + i * 4)? as usize;
        if en == 0 || en >= codigo.len() / 4 {
            continue;
        }
        a.escribir(RV2P_INSTR_HIGH, palabra(codigo, (en - 1) * 4)?);
        let mut baja = palabra(codigo, en * 4)?;
        // El primer arreglo del procesador 1 es el tamaño de página de BD.
        if proc == 1 && i == 0 {
            baja = (baja & !0xffff) | (4096 / 16 - 1);
        }
        a.escribir(RV2P_INSTR_LOW, baja);
        a.escribir(orden, (en / 2) as u32 | RV2P_RDWR);
    }
    a.escribir(RV2P_COMMAND, reinicio);
    Ok(())
}

/// Carga y suelta un procesador MIPS; `entrada` es su cabecera: arranque y
/// tres secciones de dirección, largo y desplazamiento.
fn mips(a: &Acceso, f: &[u8], entrada: usize, cpu: u32, memoria: u32) -> Result<(), Fallo> {
    let modo = a.ind_leer(cpu + CPU_MODE) | CPU_HALT;
    a.ind_escribir(cpu + CPU_MODE, modo);
    a.ind_escribir(cpu + CPU_STATE, 0x00ff_ffff);
    for s in 0..3 {
        let c = entrada + 4 + s * 12;
        let (dir, largo, en) = (palabra(f, c)?, palabra(f, c + 4)?, palabra(f, c + 8)?);
        if largo == 0 {
            continue;
        }
        let destino = dir
            .checked_sub(0x0800_0000)
            .filter(|d| d.saturating_add(largo) <= 0x2_0000)
            .ok_or_else(|| Fallo::protocolo(format!("microcódigo para una dirección ajena: {:#x}", dir)))?;
        for (i, p) in tramo(f, en, largo)?.chunks_exact(4).enumerate() {
            a.ind_escribir(memoria + destino + i as u32 * 4, palabra(p, 0)?);
        }
    }
    a.ind_escribir(cpu + CPU_INSTRUCTION, 0);
    a.ind_escribir(cpu + CPU_PC, palabra(f, entrada)?);
    let modo = a.ind_leer(cpu + CPU_MODE) & !CPU_HALT;
    a.ind_escribir(cpu + CPU_STATE, 0x00ff_ffff);
    a.ind_escribir(cpu + CPU_MODE, modo);
    Ok(())
}

pub struct Microcodigo {
    pub mips: Vec<u8>,
    pub rv2p: Vec<u8>,
}

impl Microcodigo {
    pub fn nombres(a: &Acceso) -> (&'static str, &'static str) {
        if !a.es_5709() {
            ("bnx2/bnx2-mips-06-6.2.3.fw", "bnx2/bnx2-rv2p-06-6.0.15.fw")
        } else if a.rev() == 0 {
            ("bnx2/bnx2-mips-09-6.2.1b.fw", "bnx2/bnx2-rv2p-09ax-6.0.17.fw")
        } else {
            ("bnx2/bnx2-mips-09-6.2.1b.fw", "bnx2/bnx2-rv2p-09-6.0.17.fw")
        }
    }

    pub fn cargar(&self, a: &Acceso) -> Result<(), Fallo> {
        rv2p(a, &self.rv2p, 0, 1)?;
        rv2p(a, &self.rv2p, 44, 2)?;
        // En el archivo van com, cp, rxp, tpat y txp, de 40 bytes cada uno.
        mips(a, &self.mips, 80, RXP_CPU, RXP_SCRATCH)?;
        mips(a, &self.mips, 160, TXP_CPU, TXP_SCRATCH)?;
        mips(a, &self.mips, 120, TPAT_CPU, TPAT_SCRATCH)?;
        mips(a, &self.mips, 0, COM_CPU, COM_SCRATCH)?;
        mips(a, &self.mips, 40, CP_CPU, CP_SCRATCH)
    }
}
