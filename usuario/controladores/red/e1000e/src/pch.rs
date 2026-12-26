//! Lo de los PCH: registros paginados del PHY (dirección 1), despertar por red
//! a través del PHY, EEE, K1 y la errata de las tramas grandes.

use controlador::{Fallo, espera};
use intel_gbe::phy::Phy;
use intel_gbe::regs::{self as r, Regs};
use intel_gbe::semaforo::{self, Cerrojo};

use crate::kmrn;

const PAGINA: u8 = 31;

// (página, registro)
pub const HV_PM_CTRL: (u16, u8) = (770, 17);
const BM_PUERTO: u16 = 769;
/// Página de los registros de despertar; se entra por una puerta aparte.
const BM_WUC_PAGINA: u16 = 800;

/// Un registro paginado. Deja la página 0.
pub fn paginado(regs: &Regs, cerrojo: Cerrojo, (pagina, registro): (u16, u8), quitar: u16, poner: u16) -> Result<u16, Fallo> {
    let phy = Phy::nuevo(1, cerrojo);
    let _c = semaforo::tomar(regs, phy.cerrojo)?;
    phy.transaccion(regs, PAGINA, Some(pagina << 5))?;
    let hecho = phy.transaccion(regs, registro, None).and_then(|v| {
        let nuevo = v & !quitar | poner;
        if quitar != 0 || poner != 0 {
            phy.transaccion(regs, registro, Some(nuevo))?;
        }
        Ok(nuevo)
    });
    phy.transaccion(regs, PAGINA, Some(0))?;
    hecho
}

fn poner(regs: &Regs, cerrojo: Cerrojo, donde: (u16, u8), valor: u16) -> Result<(), Fallo> {
    paginado(regs, cerrojo, donde, u16::MAX, valor).map(drop)
}

/// Apaga K1 (el ahorro del enlace MAC-PHY, que pierde tramas). En el 82577 y
/// 82578 se quita en el Kumeran y se pulsa la velocidad; después, en el PHY.
pub fn apagar_k1(regs: &Regs, cerrojo: Cerrojo, pchlan: bool) -> Result<(), Fallo> {
    if !pchlan {
        return paginado(regs, cerrojo, HV_PM_CTRL, 1 << 14, 0).map(drop);
    }
    kmrn::cambiar(regs, cerrojo, 0x7, 0x0002, 0)?;
    espera::pausa_us(30);
    let ctrl_ext = regs.leer(r::CTRL_EXT);
    let ctrl = regs.leer(r::CTRL);
    // CTRL_EXT.SPD_BYPS (bit 15) con la velocidad forzada a cero.
    regs.escribir(r::CTRL, ctrl & !r::CTRL_VELOCIDAD | r::CTRL_FRCSPD);
    regs.escribir(r::CTRL_EXT, ctrl_ext | (1 << 15));
    regs.asentar();
    espera::pausa_us(30);
    regs.escribir(r::CTRL, ctrl);
    regs.escribir(r::CTRL_EXT, ctrl_ext);
    regs.asentar();
    Ok(())
}

/// Copia el filtro al PHY, que es quien despierta desde el 82577, y lo arma.
/// `rar` son las direcciones que hay en el MAC.
pub fn armar_despertar(regs: &Regs, cerrojo: Cerrojo, rar: usize, mta: usize, wufc: u32) -> Result<(), Fallo> {
    let phy = Phy::nuevo(1, cerrojo);
    let _c = semaforo::tomar(regs, phy.cerrojo)?;
    // Puerta: página 769, registro 17 (bit 2 abre, bits 4 y 5 quién despierta).
    phy.transaccion(regs, PAGINA, Some(BM_PUERTO << 5))?;
    let antes = phy.transaccion(regs, 17, None)?;
    phy.transaccion(regs, 17, Some((antes | (1 << 2)) & !((1 << 4) | (1 << 5))))?;
    phy.transaccion(regs, PAGINA, Some(BM_WUC_PAGINA << 5))?;
    // En la página 800 el registro se elige por 0x11 y el dato va por 0x12.
    let wuc = |registro: u16, valor: u16| -> Result<(), Fallo> {
        phy.transaccion(regs, 0x11, Some(registro))?;
        phy.transaccion(regs, 0x12, Some(valor)).map(drop)
    };
    let copiar = || -> Result<(), Fallo> {
        for n in 0..rar.min(7) {
            let bajo = regs.leer(r::RAL0 + 8 * n);
            let alto = regs.leer(r::RAH0 + 8 * n);
            let base = 16 + 4 * n as u16;
            wuc(base, bajo as u16)?;
            wuc(base + 1, (bajo >> 16) as u16)?;
            wuc(base + 2, alto as u16)?;
            wuc(base + 3, ((alto & r::RAH_AV) >> 16) as u16)?;
        }
        for n in 0..mta.min(32) {
            let v = regs.leer(r::MTA + 4 * n);
            let base = 128 + 2 * n as u16;
            wuc(base, v as u16)?;
            wuc(base + 1, (v >> 16) as u16)?;
        }
        // BM_RCTL: unicast y multicast promiscuos, desplazamiento de la tabla,
        // difusión, tramas de control del MAC y pausas.
        let rctl = regs.leer(r::RCTL);
        let mut bm = (((rctl >> 12) & 3) << 3) as u16;
        for (bit, en_phy) in [(r::RCTL_UPE, 0x01), (r::RCTL_MPE, 0x02), (r::RCTL_BAM, 0x20), (1 << 23, 0x40)] {
            if rctl & bit != 0 {
                bm |= en_phy;
            }
        }
        if regs.leer(r::CTRL) & r::CTRL_RFCE != 0 {
            bm |= 0x80;
        }
        wuc(0, bm)?;
        // WUFC del PHY y, al final, su WUC (PME_En y APME).
        wuc(2, wufc as u16)?;
        wuc(1, (r::WUC_PME_EN | r::WUC_APME) as u16)
    };
    let copiado = copiar();
    // Se cierra la puerta pidiendo el despertar del equipo.
    phy.transaccion(regs, PAGINA, Some(BM_PUERTO << 5))?;
    phy.transaccion(regs, 17, Some(antes | (1 << 2) | (1 << 4)))?;
    phy.transaccion(regs, PAGINA, Some(0))?;
    copiado?;
    // PHY_WAKE (bit 8), APMPME (3) y PME_Status (2), además de PME_En y APME.
    regs.escribir(r::WUC, (1 << 8) | (1 << 3) | (1 << 2) | r::WUC_PME_EN | r::WUC_APME);
    Ok(())
}

/// EEE del 82579 y del I217/I218/I219: el MAC pide reposo (LPI) en las
/// velocidades que anuncian los dos lados. Sus registros son EMI, por los
/// registros 0x10 (dirección) y 0x11 (dato) del PHY.
pub fn eee(regs: &Regs, phy: Phy, cerrojo: Cerrojo, i217: bool) -> Result<(), Fallo> {
    let emi = |registro: u16, escribir: Option<u16>| -> Result<u16, Fallo> {
        let _c = semaforo::tomar(regs, phy.cerrojo)?;
        phy.transaccion(regs, 0x10, Some(registro))?;
        match escribir {
            Some(v) => phy.transaccion(regs, 0x11, Some(v)),
            None => phy.transaccion(regs, 0x11, None),
        }
    };
    let (lp, anuncio, pcs) = if i217 { (0x8002, 0x8001, 0x9401) } else { (0x040f, 0x040e, 0x182e) };
    let comun = emi(lp, None)? & emi(anuncio, None)?;
    let mut lpi = 0u16;
    // Bit 2 es 1000BASE-T y bit 1 100BASE-TX (este, solo en dúplex completo).
    if comun & (1 << 2) != 0 {
        lpi |= 0x4000;
    }
    if comun & (1 << 1) != 0 && phy.leer(regs, 5)? & 0x0100 != 0 {
        lpi |= 0x2000;
    }
    if !i217 {
        // 82579: no apagar el PLL en el reposo de 100.
        let v = emi(0x4412, None)?;
        emi(0x4412, Some(v & !(1 << 2)))?;
    }
    // Leerlo limpia el estado anterior.
    emi(pcs, None)?;
    paginado(regs, cerrojo, (772, 20), 0x6000, lpi).map(drop)
}

/// El CRC-32 de IEEE 802.3, para las direcciones que el 82579 comprueba con
/// tramas grandes.
fn crc32(datos: &[u8]) -> u32 {
    let mut c = u32::MAX;
    for &b in datos {
        c ^= u32::from(b);
        for _ in 0..8 {
            c = (c >> 1) ^ if c & 1 != 0 { 0xedb8_8320 } else { 0 };
        }
    }
    !c
}

/// Errata de las tramas grandes del 82579 en adelante: se pone con `activar` y
/// se deshace sin él.
pub fn tramas_grandes(regs: &Regs, cerrojo: Cerrojo, activar: bool) -> Result<(), Fallo> {
    const FFLT_DBG: usize = 0x5f04;
    paginado(regs, cerrojo, (769, 20), 0, 1 << 14)?;
    if activar {
        // RAICC: el CRC de cada dirección válida.
        for n in 0..1 {
            let bajo = regs.leer(r::RAL0 + 8 * n).to_le_bytes();
            let alto = regs.leer(r::RAH0 + 8 * n);
            if alto & r::RAH_AV != 0 {
                let a = alto.to_le_bytes();
                regs.escribir(0x5f50 + 4 * n, crc32(&[bajo[0], bajo[1], bajo[2], bajo[3], a[0], a[1]]));
            }
        }
        regs.cambiar(FFLT_DBG, 1 << 14, 7 << 15);
    } else {
        regs.cambiar(FFLT_DBG, 0xf << 14, 0);
    }
    kmrn::cambiar(regs, cerrojo, 0x1, 1, u16::from(activar))?;
    kmrn::cambiar(regs, cerrojo, 0x10, 0x0f00, 0x0b00)?;
    paginado(regs, cerrojo, (769, 23), 0x7f << 5, if activar { 0x37 << 5 } else { 0 })?;
    paginado(regs, cerrojo, (769, 16), 1 << 13, if activar { 0 } else { 1 << 13 })?;
    paginado(regs, cerrojo, (776, 20), 0x3ff << 2, if activar { 0x1f << 2 } else { 0x08 << 2 })?;
    poner(regs, cerrojo, (776, 23), if activar { 0xf100 } else { 0x7e00 })?;
    if activar {
        paginado(regs, cerrojo, HV_PM_CTRL, 0, 1 << 10)?;
    }
    Ok(())
}

/// Ajuste del PHY del 82577 con tramas grandes.
pub fn tramas_grandes_82577(regs: &Regs, cerrojo: Cerrojo, phy: Phy) -> Result<(), Fallo> {
    paginado(regs, cerrojo, (770, 26), 0x0007, 1 << 2)?;
    let v = phy.leer(regs, 22)? & 0x0fff | (1 << 14);
    phy.escribir(regs, 0x10, 0x2823)?;
    phy.escribir(regs, 0x11, 0x0003)?;
    phy.escribir(regs, 22, v)
}
