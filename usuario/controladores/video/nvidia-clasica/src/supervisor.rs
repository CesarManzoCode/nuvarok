//! Los tres pasos en que el motor de pantalla se detiene a mitad de un cambio de
//! modo para que se ajuste lo que no maneja: los guiones del VBIOS, el reloj de
//! píxel, el reparto de DisplayPort y el reloj del SOR. El orden es del
//! hardware (I-091).

use pantalla::enlace::Enlace;

use crate::bios::dcb::{Salida, TipoSalida};
use crate::bios::guiones::Senas;
use crate::bios::pll;
use crate::bios::salidas::Guiones;
use crate::modo::Tiempos;
use crate::motor::{self, Recursos};
use crate::canal::Generacion;
use crate::sor::{self, Sor};
use crate::soporte::{self, Soporte};

/// Qué salida de la DCB alimenta una cabeza y por dónde.
#[derive(Clone, Copy, Debug)]
pub struct Conexion {
    pub salida: Salida,
    /// Número de SOR o de DAC, y enlaces.
    pub codificador: Sor,
    /// El protocolo como lo nombra el canal del núcleo (0 LVDS o VGA, 1 y 2
    /// TMDS, 5 TMDS doble, 8 y 9 DisplayPort).
    pub protocolo: u8,
}

/// Lo que una cabeza va a tener después del cambio.
#[derive(Clone, Copy, Debug)]
pub struct Plan {
    pub conexion: Conexion,
    pub tiempos: Tiempos,
    pub bits: u8,
    /// El enlace ya entrenado y si va con entramado mejorado.
    pub dp: Option<(Enlace, bool)>,
}

/// El cambio entero que el supervisor acompaña.
#[derive(Default)]
pub struct Cambio {
    /// Lo que cada cabeza tenía antes.
    pub antes: [Option<Conexion>; 4],
    /// Lo que va a tener.
    pub despues: [Option<Plan>; 4],
}

/// Los guiones de la salida `s` para la cabeza `h`.
pub fn guiones_de(s: &Soporte<'_>, salida: &Salida, h: u8) -> Option<Guiones> {
    let l = salida.enlaces.trailing_zeros() + 1;
    let l = if salida.enlaces == 0 { 0 } else { l as u16 };
    let mascara = (0x0100u16 << h) | l << 6 | u16::from(salida.salidas_or);
    Guiones::buscar(s.bios, salida.hasht(), mascara)
}

fn senas(c: &Conexion, h: u8) -> Senas {
    Senas { salida: Some(c.salida), or: c.codificador.id, enlace: c.codificador.enlace, cabeza: h }
}

/// El guion de apagado `cual` (1 `OffInt1`, 2 `OffInt2`).
fn apagar(s: &mut Soporte<'_>, c: &Conexion, h: u8, cual: usize) {
    let Some(g) = guiones_de(s, &c.salida, h) else { return };
    soporte::correr(s, if cual == 1 { "OffInt1" } else { "OffInt2" }, g.guion[cual], senas(c, h));
}

/// El guion de encendido que corresponde al reloj (`cual`: 0 `OnInt2`, 1 `OnInt3`).
fn encender(s: &mut Soporte<'_>, c: &Conexion, h: u8, bits: u8, cual: usize, khz: u32) {
    let Some(g) = guiones_de(s, &c.salida, h) else { return };
    let mut banderas = 0u16;
    if c.salida.tipo == TipoSalida::Lvds && bits >= 8 {
        banderas |= 0x02;
    }
    if c.codificador.enlace == 3 {
        banderas |= 0x01;
    }
    let Some(guion) = g.por_reloj(s.bios, c.protocolo, banderas, cual, khz) else { return };
    soporte::correr(s, if cual == 0 { "OnInt2" } else { "OnInt3" }, guion, senas(c, h));
}

/// Atiende las partes `pendiente` (bits 0 a 2) del supervisor.
pub fn paso(
    s: &mut Soporte<'_>,
    generacion: Generacion,
    recursos: &Recursos,
    cambio: &Cambio,
    pendiente: u32,
) -> Result<(), controlador::Fallo> {
    let mut pedidos = [0u32; 4];
    for h in recursos.cabezas().filter(|&h| h < 4) {
        pedidos[usize::from(h)] = motor::pedido(s.regs, generacion, h);
    }
    let presentes = recursos.cabezas;
    let cabezas = move || (0..4u8).filter(move |&h| presentes & (1 << h) != 0);
    if pendiente & 1 != 0 {
        for h in cabezas() {
            let i = usize::from(h);
            if pedidos[i] & 0x1000 != 0 && let Some(c) = &cambio.antes[i] {
                apagar(s, c, h, 1);
            }
        }
    } else if pendiente & 2 != 0 {
        for h in cabezas() {
            let i = usize::from(h);
            if pedidos[i] & 0x1000 != 0 && let Some(c) = &cambio.antes[i] {
                apagar(s, c, h, 2);
            }
        }
        for h in cabezas() {
            let i = usize::from(h);
            if pedidos[i] & 0x1_0000 != 0 && let Some(p) = &cambio.despues[i] {
                pll::programar_vpll(s.regs, s.bios, s.chip, h, p.tiempos.reloj_khz)?;
            }
        }
        for h in cabezas() {
            let i = usize::from(h);
            if pedidos[i] & 0x1000 == 0 {
                continue;
            }
            let Some(p) = &cambio.despues[i] else { continue };
            encender(s, &p.conexion, h, p.bits, 0, p.tiempos.reloj_khz);
            // Divisor del reloj del raster: 1.
            s.regs.cambiar32(0x61_2200 + i * 0x800, 0x0000_000f, 1);
            if let Some((enlace, mejorado)) = &p.dp {
                repartir_dp(s, generacion, h, p, enlace, *mejorado);
            }
            match p.conexion.salida.tipo {
                TipoSalida::Tmds => p.conexion.codificador.reloj_tmds(s.regs, p.tiempos.reloj_khz > 340_000),
                TipoSalida::Analogica => {
                    let d = usize::from(p.conexion.codificador.id) * 0x800;
                    s.regs.cambiar32(0x61_2280 + d, 0x0707_0707, 0);
                }
                _ => {
                    let d = usize::from(p.conexion.codificador.id) * 0x800;
                    let doble = u32::from(p.conexion.codificador.enlace == 3);
                    s.regs.cambiar32(0x61_2300 + d, 0x0000_0707, doble << 8 | doble);
                }
            }
        }
    } else if pendiente & 4 != 0 {
        for h in cabezas() {
            let i = usize::from(h);
            if pedidos[i] & 0x1000 != 0 && let Some(p) = &cambio.despues[i] {
                encender(s, &p.conexion, h, p.bits, 1, p.tiempos.reloj_khz);
            }
        }
    }
    Ok(())
}

/// La marca de agua y los símbolos que caben en los blanqueos, que dependen del
/// modo y del enlace ya entrenado.
fn repartir_dp(s: &mut Soporte<'_>, generacion: Generacion, h: u8, p: &Plan, enlace: &Enlace, mejorado: bool) {
    let t = &p.tiempos;
    let khz = u64::from(t.reloj_khz.max(1));
    let carriles = u64::from(enlace.carriles.max(1));
    let enlace_khz = u64::from(enlace.velocidad.simbolo_khz.max(1));
    // Símbolos en el blanqueo horizontal y en el vertical.
    let blanco_h = u64::from((t.h_blanco_fin + t.h_total).saturating_sub(t.h_blanco_inicio + 7));
    let h_simbolos = (blanco_h * enlace_khz / khz).saturating_sub(3 * u64::from(mejorado) + 12 / carriles);
    let blanco_v = u64::from(t.v_blanco_inicio.saturating_sub(t.v_blanco_fin + 25));
    let v_simbolos = (blanco_v * enlace_khz / khz).saturating_sub(36 / carriles + 3 + 1);
    // Marca de agua: con la proporción de datos del enlace y TU de 64.
    const UNO: u64 = 100_000;
    let datos = khz * u64::from(p.bits) * 3 / 8 / carriles;
    let razon = (datos * UNO / enlace_khz).min(UNO);
    let marca = (UNO - razon) * 64 * razon / UNO / UNO + 6;
    sor::dp_reparto(
        s.regs,
        generacion == Generacion::NvDisplay,
        h,
        marca.min(0x3f) as u8,
        h_simbolos.min(0xffff) as u16,
        v_simbolos.min(0x00ff_ffff) as u32,
    );
}

/// El codificador y el protocolo que muestra la cabeza `h`, leídos de lo que el
/// motor tiene armado: para lo que dejó el firmware.
pub fn armado(s: &Soporte<'_>, generacion: Generacion, h: u8) -> Option<(bool, u8, u8)> {
    let (base, mascara) = match generacion {
        Generacion::NvDisplay => (0x68_8300, 0xff),
        _ => (0x64_0200, 0x0f),
    };
    for n in 0..8u8 {
        let registro = base + usize::from(n) * 0x20;
        let v = s.regs.leer32(registro);
        if v & mascara & (1 << h) != 0 {
            return Some((false, n, ((v >> 8) & 0x0f) as u8));
        }
    }
    if generacion != Generacion::NvDisplay {
        for n in 0..4u8 {
            let v = s.regs.leer32(0x64_0180 + usize::from(n) * 0x20);
            if v & 0x0f & (1 << h) != 0 {
                return Some((true, n, 0));
            }
        }
    }
    None
}

/// La salida de la DCB y los enlaces que corresponden a un codificador con ese
/// protocolo.
pub fn salida_de(s: &Soporte<'_>, analogica: bool, codificador: u8, protocolo: u8) -> Option<Conexion> {
    for salida in &s.dcb.salidas {
        let tipo_bien = match protocolo {
            _ if analogica => salida.tipo == TipoSalida::Analogica,
            0 => salida.tipo == TipoSalida::Lvds,
            1 | 2 | 5 => salida.tipo == TipoSalida::Tmds,
            8 | 9 => salida.tipo == TipoSalida::Dp,
            _ => false,
        };
        if !tipo_bien {
            continue;
        }
        let enlace = match protocolo {
            2 | 9 => 2,
            5 => 3,
            _ => 1,
        };
        if analogica {
            if salida.salidas_or & (1 << codificador) != 0 {
                return Some(Conexion { salida: *salida, codificador: Sor { id: codificador, enlace: 0 }, protocolo });
            }
            continue;
        }
        if let Some(r) = sor::ruta(s.regs, s.chip, salida.salidas_or, salida.enlaces)
            && r.id == codificador
            && (salida.enlaces == 0 || salida.enlaces & enlace != 0)
        {
            return Some(Conexion { salida: *salida, codificador: Sor { id: codificador, enlace }, protocolo });
        }
    }
    None
}
