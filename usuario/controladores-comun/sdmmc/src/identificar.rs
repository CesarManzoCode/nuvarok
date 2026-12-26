//! Qué hay en una ranura: SDIO, SD (o SD Express) o eMMC, y a qué velocidad se
//! lo puede llevar.

use alloc::format;
use alloc::string::String;

use controlador::espera;
use controlador::{Causa, Fallo};

use crate::anfitrion::{Anfitrion, Capacidades, Formato, tipos};
use crate::protocolo::{self as p, fallo};
use crate::sd::Problema;
use crate::tarjeta::{NIVEL_MINIMO, Tarjeta, recortar};
use crate::{mmc, sd, sdio};

pub enum Cosa {
    Memoria(Tarjeta),
    Sdio(sdio::Estado),
    /// Una SD Express que la ranura cedió a PCIe.
    Express,
}

/// Relojes con que se intenta la identificación.
const RELOJES: [u32; 4] = [400_000, 300_000, 200_000, 100_000];

/// Alimenta la ranura desde cero y deja el bus a velocidad de identificación.
fn encender(a: &mut dyn Anfitrion, cap: &Capacidades, reloj: u32) -> Result<(), Fallo> {
    a.interrupcion_tarjeta(false);
    a.apagar()?;
    espera::pausa_ms(10);
    a.encender(cap.ocr)?;
    a.reloj(reloj)?;
    // La tarjeta necesita 74 ciclos y que la alimentación se asiente.
    espera::pausa_ms(10);
    Ok(())
}

/// Un intento completo: reconocer qué es y dejarlo listo.
fn intentar(a: &mut dyn Anfitrion, cap: &Capacidades, sin_180: bool) -> Result<Cosa, Problema> {
    let admite = |t: u8| cap.tipos & t != 0;
    if admite(tipos::SDIO) {
        sdio::reiniciar_tarjeta(a);
    }
    p::orden(a, p::IR_A_REPOSO, 0, Formato::Nada).map_err(fallo)?;
    espera::pausa_ms(1);
    let v2 = admite(tipos::SD | tipos::SDIO) && sd::condicion(a, 0).is_some();
    if admite(tipos::SDIO)
        && let Some(ocr) = sdio::sondear(a)
    {
        return Ok(Cosa::Sdio(sdio::iniciar(a, cap, ocr, sin_180)?));
    }
    if admite(tipos::SD) && sd::sondear(a).is_some() {
        if v2 && cap.express && !a.protegida() {
            // Bit 12: la ranura habla PCIe; bit 13: también a 1,2 V.
            let pedido = 0x1000 | if cap.senal_120 { 0x2000 } else { 0 };
            if let Some(r) = sd::condicion(a, pedido)
                && r & 0x3000 != 0
                && a.express(r & 0x3000 == 0x3000)?
            {
                return Ok(Cosa::Express);
            }
        }
        return Ok(Cosa::Memoria(sd::iniciar(a, cap, v2, sin_180)?));
    }
    if admite(tipos::MMC) && mmc::sondear(a).is_some() {
        return Ok(Cosa::Memoria(mmc::iniciar(a, cap)?));
    }
    Err(Fallo::nuevo(Causa::Protocolo, "nada contesta: ni CMD5, ni ACMD41, ni CMD1").into())
}

/// Identifica lo que haya, empezando en `nivel` y bajando la velocidad hasta que
/// funcione. Devuelve también el nivel con que quedó; en `bitacora` se anota
/// cada intento fallido.
pub fn identificar(a: &mut dyn Anfitrion, nivel: u8, mut bitacora: impl FnMut(String)) -> Result<(Cosa, u8), Fallo> {
    let base = a.capacidades();
    let mut nivel = nivel.min(NIVEL_MINIMO);
    let mut sin_180 = false;
    let mut reloj = 0;
    loop {
        let cap = recortar(base, nivel);
        let resultado = encender(a, &cap, RELOJES[reloj]).map_err(Problema::Fallo).and_then(|()| intentar(a, &cap, sin_180));
        let motivo = match resultado {
            Ok(cosa) => return Ok((cosa, nivel)),
            Err(Problema::SinCambioDeVoltaje(f)) if !sin_180 => {
                bitacora(format!("sin pasar a 1,8 V: {}", f.texto));
                sin_180 = true;
                continue;
            }
            Err(Problema::SinCambioDeVoltaje(f) | Problema::Fallo(f)) => f,
        };
        bitacora(format!("nivel {}, {} kHz: {}", nivel, RELOJES[reloj] / 1000, motivo.texto));
        let _ = a.recuperar();
        if motivo.causa == Causa::Ausente || !a.presente() || a.ausente() {
            let _ = a.apagar();
            return Err(motivo);
        }
        if motivo.causa == Causa::NoSoportado || nivel == NIVEL_MINIMO {
            // Queda probar a identificar más despacio.
            if reloj + 1 < RELOJES.len() && motivo.causa != Causa::NoSoportado {
                reloj += 1;
                continue;
            }
            let _ = a.apagar();
            return Err(motivo);
        }
        nivel += 1;
    }
}
