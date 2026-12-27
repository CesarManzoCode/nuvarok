//! Las patillas de uso general del chip: con ellas se reinician y alimentan los
//! PHY externos y se sabe si hay un módulo puesto.

use controlador::Fallo;

use crate::chip::Chip;
use crate::regs as r;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Nivel {
    Bajo,
    Alto,
    /// Suelta: la mueve lo que haya del otro lado.
    Suelta,
}

/// Mueve una patilla compartida (SPIO); `bit` ya es su máscara.
pub fn spio(c: &Chip, bit: u32, nivel: Nivel) -> Result<(), Fallo> {
    c.tomar(r::HW_LOCK_RESOURCE_SPIO)?;
    let mut v = c.leer(r::MISC_REG_SPIO) & r::MISC_SPIO_FLOAT;
    match nivel {
        Nivel::Bajo => v = v & !(bit << r::MISC_SPIO_FLOAT_POS) | bit << r::MISC_SPIO_CLR_POS,
        Nivel::Alto => v = v & !(bit << r::MISC_SPIO_FLOAT_POS) | bit << r::MISC_SPIO_SET_POS,
        Nivel::Suelta => v |= bit << r::MISC_SPIO_FLOAT_POS,
    }
    c.escribir(r::MISC_REG_SPIO, v);
    c.soltar(r::HW_LOCK_RESOURCE_SPIO);
    Ok(())
}

/// Los puertos están cruzados en la placa.
pub fn cruzados(c: &Chip) -> bool {
    c.leer(r::NIG_REG_PORT_SWAP) != 0 && c.leer(r::NIG_REG_STRAP_OVERRIDE) != 0
}

fn mascara(c: &Chip, patilla: u32, puerto: u32) -> u32 {
    let puerto = puerto ^ u32::from(cruzados(c));
    1 << (patilla + if puerto != 0 { r::MISC_REGISTERS_GPIO_PORT_SHIFT } else { 0 })
}

pub fn leer(c: &Chip, patilla: u32, puerto: u32) -> bool {
    c.leer(r::MISC_REG_GPIO) & mascara(c, patilla, puerto) != 0
}

/// Mueve la patilla `patilla` (0 a 3) del puerto.
pub fn poner(c: &Chip, patilla: u32, nivel: Nivel, puerto: u32) -> Result<(), Fallo> {
    let m = mascara(c, patilla, puerto);
    c.tomar(r::HW_LOCK_RESOURCE_GPIO)?;
    let v = c.leer(r::MISC_REG_GPIO) & r::MISC_REGISTERS_GPIO_FLOAT;
    c.escribir(r::MISC_REG_GPIO, aplicar(v, m, nivel));
    c.soltar(r::HW_LOCK_RESOURCE_GPIO);
    Ok(())
}

/// Mueve varias a la vez, por máscara y sin mirar si los puertos se cruzan.
pub fn poner_varias(c: &Chip, patillas: u32, nivel: Nivel) -> Result<(), Fallo> {
    c.tomar(r::HW_LOCK_RESOURCE_GPIO)?;
    let quitar = patillas << r::MISC_REGISTERS_GPIO_FLOAT_POS
        | patillas << r::MISC_REGISTERS_GPIO_CLR_POS
        | patillas << r::MISC_REGISTERS_GPIO_SET_POS;
    let v = c.leer(r::MISC_REG_GPIO) & !quitar;
    c.escribir(r::MISC_REG_GPIO, aplicar(v, patillas, nivel));
    c.soltar(r::HW_LOCK_RESOURCE_GPIO);
    Ok(())
}

fn aplicar(v: u32, m: u32, nivel: Nivel) -> u32 {
    match nivel {
        Nivel::Bajo => v & !(m << r::MISC_REGISTERS_GPIO_FLOAT_POS) | m << r::MISC_REGISTERS_GPIO_CLR_POS,
        Nivel::Alto => v & !(m << r::MISC_REGISTERS_GPIO_FLOAT_POS) | m << r::MISC_REGISTERS_GPIO_SET_POS,
        Nivel::Suelta => v | m << r::MISC_REGISTERS_GPIO_FLOAT_POS,
    }
}

/// Pide que la patilla avise cuando quede en alto (`true`) o en bajo.
pub fn avisar(c: &Chip, patilla: u32, en_alto: bool, puerto: u32) -> Result<(), Fallo> {
    let m = mascara(c, patilla, puerto);
    let (poner, quitar) = if en_alto {
        (r::MISC_REGISTERS_GPIO_INT_SET_POS, r::MISC_REGISTERS_GPIO_INT_CLR_POS)
    } else {
        (r::MISC_REGISTERS_GPIO_INT_CLR_POS, r::MISC_REGISTERS_GPIO_INT_SET_POS)
    };
    c.tomar(r::HW_LOCK_RESOURCE_GPIO)?;
    c.escribir(r::MISC_REG_GPIO_INT, c.leer(r::MISC_REG_GPIO_INT) & !(m << quitar) | m << poner);
    c.soltar(r::HW_LOCK_RESOURCE_GPIO);
    Ok(())
}

/// Una patilla según el número con que la nombra la memoria compartida de los
/// 578xx: las ocho del chip o las 32 del firmware de gestión.
pub fn poner_de_placa(c: &Chip, patilla: u32, alto: bool) -> Result<(), Fallo> {
    if patilla == r::PIN_CFG_NA {
        return Ok(());
    }
    if patilla < r::PIN_CFG_EPIO0 {
        let n = patilla - r::PIN_CFG_GPIO0_P0;
        return poner(c, n & 3, if alto { Nivel::Alto } else { Nivel::Bajo }, n >> 2);
    }
    let bit = de_gestion(patilla)?;
    if alto { c.poner(r::MCP_REG_MCPR_GP_OUTPUTS, bit) } else { c.quitar(r::MCP_REG_MCPR_GP_OUTPUTS, bit) }
    c.poner(r::MCP_REG_MCPR_GP_OENABLE, bit);
    Ok(())
}

/// `None` si la placa no tiene esa patilla.
pub fn leer_de_placa(c: &Chip, patilla: u32) -> Result<Option<bool>, Fallo> {
    if patilla == r::PIN_CFG_NA {
        return Ok(None);
    }
    if patilla < r::PIN_CFG_EPIO0 {
        let n = patilla - r::PIN_CFG_GPIO0_P0;
        return Ok(Some(leer(c, n & 3, n >> 2)));
    }
    let bit = de_gestion(patilla)?;
    c.quitar(r::MCP_REG_MCPR_GP_OENABLE, bit);
    Ok(Some(c.leer(r::MCP_REG_MCPR_GP_INPUTS) & bit != 0))
}

fn de_gestion(patilla: u32) -> Result<u32, Fallo> {
    let n = patilla - r::PIN_CFG_EPIO0;
    1u32.checked_shl(n).ok_or_else(|| Fallo::protocolo(alloc::format!("la placa nombra la patilla {}, que no existe", patilla)))
}
