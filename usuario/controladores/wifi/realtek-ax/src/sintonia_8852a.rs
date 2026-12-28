//! La sintonía de canal del RTL8852A, que es de una generación anterior: otros
//! registros de banda base, sin tabla de ganancias en el firmware y con la
//! radio puesta solo en su registro de canal.

use controlador::fallo::Fallo;
use realtek_wifi::Regs;

use crate::banda_base::{TODO_RF, poner, poner_campo, quitar, rf_escribir, rf_leer};
use crate::chip::Chip;
use crate::sintonia::{FILTRO_14, FILTRO_CCK, Sintonia, UMBRAL_BARKER, UMBRAL_CCK, compensacion_de_reloj};
use crate::transporte::Bus;

const CHIP: Chip = Chip::R8852a;

/// Canal y anchura en la banda base y en las dos cadenas de la radio. El envío
/// ya está detenido.
pub fn banda_base_y_radio(r: &mut Regs<Bus>, s: &Sintonia) -> Result<(), Fallo> {
    let dos = !s.cinco;
    if dos {
        let i = usize::from(s.primario.saturating_sub(1)).min(13);
        poner_campo(r, 0x23b0, 0x7_ffff, UMBRAL_BARKER[i]);
        poner_campo(r, 0x23b4, 0x7_ffff, UMBRAL_CCK[i]);
    }
    for d in [0x4644, 0x4718] {
        poner_campo(r, d, 0xc000_0000, u32::from(dos));
    }
    poner_campo(r, 0x4974, 0x7f, compensacion_de_reloj(s.central));
    poner_campo(r, 0x4498, 1 << 30, u32::from(dos));
    let filtro = if s.central == 14 { &FILTRO_14 } else { &FILTRO_CCK };
    for (i, &v) in filtro.iter().enumerate() {
        poner_campo(r, 0x2300 + 4 * i as u32, 0x00ff_ffff, v);
    }
    anchura(r, s)?;
    poner_campo(r, 0x2344, 1 << 31, u32::from(s.cinco));
    if s.cinco {
        // La banda base se reinicia con el seguimiento de potencia congelado.
        for d in [0x5818, 0x7818] {
            poner(r, d, 1 << 30);
        }
        reiniciar_todo(r);
        for d in [0x5818, 0x7818] {
            quitar(r, d, 1 << 30);
        }
        controlador::espera::pausa_us(1);
    }
    tono_espurio(r, s);
    antena_compartida(r, s);
    poner_campo(r, 0x0734, 0x00ff_0000, u32::from(s.primario));
    reiniciar_todo(r);
    r.comprobar("sintonizar el 8852A")
}

fn reiniciar_todo(r: &mut Regs<Bus>) {
    for v in [1, 0, 1] {
        poner_campo(r, 0x0704, 0x2, v);
    }
}

fn anchura(r: &mut Regs<Bus>, s: &Sintonia) -> Result<(), Fallo> {
    let lugar = if s.ancho == 0 { 0 } else { u32::from(s.lugar) };
    poner_campo(r, 0x4974, 0xc000_0000, u32::from(s.ancho));
    poner_campo(r, 0x4978, 0x3000, 0);
    poner_campo(r, 0x4978, 0xf00, lugar);
    if s.ancho == 1 {
        poner_campo(r, 0x237c, 0x1, u32::from(s.lugar == 1));
    }
    let codigo = match s.ancho {
        0 => 3,
        1 => 2,
        _ => 1,
    };
    for cadena in 0..2u8 {
        let base = u32::from(cadena) * 0x2000;
        poner_campo(r, 0x12d0 + base, 0x6000, 0);
        poner_campo(r, 0x12ec + base, 0x30, 0x2);
        let mut v = rf_leer(r, CHIP, cadena, 0x18, TODO_RF)?;
        v &= !(0x3_0000 | 0xc00 | 0x3ff);
        v |= u32::from(s.central) | codigo << 10;
        if s.cinco {
            v |= 1 << 16 | 1 << 8;
        }
        rf_escribir(r, CHIP, cadena, 0x18, TODO_RF, v)?;
    }
    Ok(())
}

/// El armónico de 5760 MHz: se le pone una muesca y se le dice a la banda base
/// qué tono ignorar.
fn tono_espurio(r: &mut Regs<Bus>, s: &Sintonia) {
    let valores = match (s.cinco, s.central) {
        (true, 151) => Some((0x210, 0x40)),
        (true, 153) => Some((0x210, 0x7c0)),
        (true, 155) => Some((0x2d0, 0x740)),
        _ => None,
    };
    if let Some((muesca, tono)) = valores {
        for d in [0x469c, 0x4770] {
            poner_campo(r, d, 0xfff, muesca);
        }
        poner_campo(r, 0x42ac, 0x7ff, tono);
    }
    let si = u32::from(valores.is_some());
    for d in [0x469c, 0x4770] {
        poner_campo(r, d, 0x1000, si);
    }
    poner_campo(r, 0x42c4, 1 << 23, si);
}

/// En 2,4 GHz la cadena B comparte la entrada con el Bluetooth.
fn antena_compartida(r: &mut Regs<Bus>, s: &Sintonia) {
    let dos = !s.cinco;
    poner_campo(r, 0x466c, 0x0006_0000, u32::from(dos));
    poner_campo(r, 0x4740, 0x0006_0000, if dos { 3 } else { 0 });
    if dos {
        poner_campo(r, 0x0980, 0x001e_0000, 0);
    } else {
        poner_campo(r, 0x0980, 0x001e_0000, 0xf);
        poner_campo(r, 0x0980, 0x3c00_0000, 0x4);
    }
}

