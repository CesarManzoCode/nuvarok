//! El bus Kumeran entre el MAC y el PHY en los ICH, PCH y 80003: registros
//! propios a través de `KMRNCTRLSTA`.

use controlador::{Fallo, espera};
use intel_gbe::regs::{self as r, Regs};
use intel_gbe::semaforo::{self, Cerrojo};

/// Orden de lectura.
const REN: u32 = 1 << 21;

fn orden(desplazamiento: u32) -> u32 {
    (desplazamiento << 16) & 0x001f_0000
}

pub fn leer(regs: &Regs, cerrojo: Cerrojo, desplazamiento: u32) -> Result<u16, Fallo> {
    let _c = semaforo::tomar(regs, cerrojo)?;
    regs.escribir(r::KMRNCTRLSTA, orden(desplazamiento) | REN);
    regs.asentar();
    espera::pausa_us(2);
    Ok(regs.leer(r::KMRNCTRLSTA) as u16)
}

pub fn escribir(regs: &Regs, cerrojo: Cerrojo, desplazamiento: u32, valor: u16) -> Result<(), Fallo> {
    let _c = semaforo::tomar(regs, cerrojo)?;
    regs.escribir(r::KMRNCTRLSTA, orden(desplazamiento) | u32::from(valor));
    regs.asentar();
    espera::pausa_us(2);
    Ok(())
}

pub fn cambiar(regs: &Regs, cerrojo: Cerrojo, desplazamiento: u32, quitar: u16, poner: u16) -> Result<(), Fallo> {
    let v = leer(regs, cerrojo, desplazamiento)?;
    escribir(regs, cerrojo, desplazamiento, v & !quitar | poner)
}
