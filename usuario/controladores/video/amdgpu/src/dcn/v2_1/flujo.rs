//! Lo que las versiones posteriores a DCN 2.1 agregaron entre los tiempos y el
//! enlace: los relojes de símbolo y el modo del codificador, el divisor del
//! reloj de píxel, la cola de entrada y la memoria de los paquetes. En una DCN
//! 2.1 (y donde la versión no lo tiene) no hace nada.

use super::doce;
use super::registros::*;
use super::salida::Camino;
use crate::interfaz::{Bloque, R};

/// Relojes de símbolo de cada transmisor y codificador (3.5 en adelante).
const SIMBOLO: Sitio = Sitio(1, 0xa0, 1);
/// Compuertas de esos relojes y de los de DTBCLK.
pub const COMPUERTAS5: Sitio = Sitio(1, 0x69, 0);
const COMPUERTAS6: Sitio = Sitio(1, 0xa9, 0);
/// De dónde saca su reloj el divisor de DisplayPort (3.1.4 en adelante).
const ORIGEN_DTO: Sitio = Sitio(1, 0x68, 0);

/// Origen del reloj de píxel: 0 el transmisor, 1 el divisor de DisplayPort.
const ELEGIR_RELOJ: u32 = 12;
const DTO_ANDA: u32 = 1 << 7;

/// El codificador pasa por la señal que se va a dar, antes de armarla.
pub fn abrir(p: Puerto, c: &Camino) -> R<()> {
    let (fe, fisico, otg) = (c.fe, c.conexion.fisico, c.otg);
    let modo = c.senal() as u32;
    if let Some(reloj) = p.g.propio(|x| x.fe_reloj) {
        // La 4.1 enciende sola la mitad del transmisor.
        if p.g.version.0 == 3 {
            p.cx(COMPUERTAS5, 0, 0, 1 << (18 + fisico), 1 << (18 + fisico));
            p.cx(SIMBOLO, 0, fisico, 1, 1);
        }
        p.cx(COMPUERTAS5, 0, 0, 1 << (24 + fe), 1 << (24 + fe));
        p.cx(SIMBOLO, 0, fe, 1 << 4 | 7 << 8, 1 << 4 | (fisico as u32) << 8);
        p.cx(reloj, 0, fe, 7 | 1 << 4 | 1 << 5, modo | 1 << 4);
        p.cx(reloj, 1, fe, 1, 1);
    }
    if let Some(mapa) = p.g.propio(|x| x.mapa) {
        p.cx(mapa, 0, fe, 7, fisico as u32);
    }
    if let Some(razon) = p.g.propio(|x| x.razon_pixel) {
        if p.g.version.0 == 4 {
            // Solo cuenta en TMDS: un ciclo de cada cuatro.
            if !c.dp {
                p.cx(razon, 0, 0, 1 << (5 * otg), 1 << (5 * otg));
            }
        } else {
            // El primer divisor en 1 y el segundo en 4.
            p.cx(razon, 0, 0, 7 << (3 * otg), 3 << (3 * otg + 1));
        }
        esperar_razon(p)?;
    }
    if let Some(cola) = p.g.propio(|x| x.fifo) {
        // Un píxel por ciclo.
        p.cx(cola, 0, fe, 3 << 8, 0);
        llenar(p, fe)?;
    }
    Ok(())
}

/// Vacía la cola de entrada del codificador y la pone a andar.
pub fn llenar(p: Puerto, fe: usize) -> R<()> {
    let Some(cola) = p.g.propio(|x| x.fifo) else { return Ok(()) };
    const REINICIAR: u32 = 1 << 1;
    const REINICIADA: u32 = 1 << 20;
    p.cx(cola, 0, fe, 0x1f << 2, 7 << 2);
    // Sin reloj de símbolo no contesta: entonces solo se le da tiempo.
    for v in [REINICIAR, 0] {
        p.cx(cola, 0, fe, REINICIAR, v);
        let _ = p.esperax("reiniciar la cola del codificador", cola, 0, fe, REINICIADA, if v != 0 { REINICIADA } else { 0 }, 5_000);
    }
    p.cx(cola, 0, fe, 1, 1);
    Ok(())
}

pub fn cerrar(p: Puerto, c: &Camino) {
    let fe = c.fe;
    if let Some(cola) = p.g.propio(|x| x.fifo) {
        p.cx(cola, 0, fe, 1, 0);
    }
    if let Some(reloj) = p.g.propio(|x| x.fe_reloj) {
        p.cx(reloj, 1, fe, 1, 0);
        p.cx(reloj, 0, fe, 1 << 4, 0);
        p.cx(SIMBOLO, 0, fe, 1 << 4 | 7 << 8, 0);
    }
}

/// Con más de 8 bits por color el reloj de píxel es una fracción del que da el
/// transmisor `fisico`. Se escribe solo si cambia.
pub fn color_profundo(p: Puerto, fisico: usize, bits: u8) {
    let r = match fisico {
        0..=3 => 0x40 + fisico as u32,
        4 => 0x4c,
        5 => 0x7e,
        _ => return,
    };
    let razon = Sitio(1, r, 0);
    let v = u32::from(bits.saturating_sub(8) / 2) << 4;
    if p.lx(razon, 0, 0) & 3 << 4 != v {
        p.cx(razon, 0, 0, 3 << 4, v);
    }
}

/// En TMDS el reloj de píxel sale del transmisor.
pub fn reloj_del_transmisor(p: Puerto, otg: usize) {
    if p.g.desde((3, 1, 4)) {
        let campo = if p.g.version.0 == 4 { 1 } else { 3 };
        p.cr(inst(RELOJ_PIXEL, PASO_RELOJ_OTG, otg), campo << ELEGIR_RELOJ | DTO_HABILITADO, 0);
    }
}

/// Enciende el reloj del divisor de `otg` y elige de dónde sale: 0 la
/// referencia de DisplayPort, 2 el de alta velocidad.
pub fn origen_dto(p: Puerto, otg: usize, cual: u32) {
    p.cx(COMPUERTAS5, 0, 0, 1 << otg, 1 << otg);
    p.cx(ORIGEN_DTO, 0, 0, 7 << (3 * otg), (cual | 1 << 2) << (3 * otg));
}

pub fn soltar_origen(p: Puerto, otg: usize) {
    p.cx(ORIGEN_DTO, 0, 0, 7 << (3 * otg), 0);
    p.cx(COMPUERTAS5, 0, 0, 1 << otg, 0);
}

/// Los dos divisores del reloj de píxel de `otg`, como van en su registro (3.x).
pub fn razon(p: Puerto, otg: usize, campo: u32) -> R<()> {
    let Some(razon) = p.g.propio(|x| x.razon_pixel) else { return Ok(()) };
    p.cx(razon, 0, 0, 7 << (3 * otg), campo << (3 * otg));
    esperar_razon(p)
}

fn esperar_razon(p: Puerto) -> R<()> {
    p.regs.esperar("divisor del reloj de píxel", Bloque::Dmu, 1, DISPCLK_DIVISOR, 1 << 19, 1 << 19, 100_000).map(drop)
}

/// Genera el reloj de píxel de `otg` desde la referencia de DP.
pub fn reloj_dp(p: Puerto, otg: usize, khz: u32) -> R<()> {
    reloj_desde(p, otg, khz, p.g.ref_dp_khz, 0)
}

/// Lo mismo desde una referencia de `referencia` kHz; `origen` es el de
/// `origen_dto`, que solo cuenta en la 4.1.
pub fn reloj_desde(p: Puerto, otg: usize, khz: u32, referencia: u32, origen: u32) -> R<()> {
    let control = inst(RELOJ_PIXEL, PASO_RELOJ_OTG, otg);
    let (mut entero, mut fase) = (0, khz);
    if p.g.version.0 == 4 {
        entero = khz / referencia.max(1);
        fase = khz % referencia.max(1);
        origen_dto(p, otg, origen);
    }
    p.er(inst(DTO_FASE, PASO_RELOJ_OTG, otg), fase.saturating_mul(1000));
    p.er(inst(DTO_MODULO, PASO_RELOJ_OTG, otg), referencia.saturating_mul(1000));
    if let (4, Some(razon)) = (p.g.version.0, p.g.propio(|x| x.razon_pixel)) {
        p.cx(razon, 0, 0, 0xf << (5 * otg + 1), entero.min(0xf) << (5 * otg + 1));
    }
    let (campo, origen) = match p.g.version {
        (4, ..) => (1 << ELEGIR_RELOJ, 1 << ELEGIR_RELOJ),
        v if v >= (3, 1, 4) && !matches!(v, (3, 1, 5 | 6)) => (3 << ELEGIR_RELOJ, 1 << ELEGIR_RELOJ),
        // Ahí 1 es DTBCLK.
        (3, 1, _) => (1 << ELEGIR_RELOJ, 0),
        _ => (0, 0),
    };
    p.cr(control, DTO_HABILITADO | campo, DTO_HABILITADO | origen);
    if p.g.desde((3, 1, 2)) {
        p.regs.esperar("reloj de píxel de DisplayPort", Bloque::Dmu, 1, control, DTO_ANDA, DTO_ANDA, 1_000)?;
    }
    Ok(())
}

/// Despierta el formateador de audio y la memoria de los paquetes.
pub fn despertar_paquetes(p: Puerto, fe: usize) -> R<()> {
    if let Some(energia) = p.g.propio(|x| x.afmt_energia) {
        p.cx(energia, 0, fe, 1 | 3 << 4, 1);
        p.esperax("despertar los paquetes", energia, 0, fe, 3 << 8, 0, 1_000)?;
    }
    if let Some(vpg) = p.g.propio(|x| x.vpg) {
        p.cx(vpg, 5, fe, 1 | 1 << 4, 1);
    }
    Ok(())
}

fn palabras(datos: &[u8; 32]) -> impl Iterator<Item = u32> + '_ {
    datos.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
}

/// Guarda el paquete `n` en la memoria de paquetes `vpg` de la instancia `i`.
pub fn guardar_en(p: Puerto, vpg: Sitio, i: usize, n: u32, cabecera: [u8; 4], datos: &[u8; 32]) -> R<()> {
    // Que no se duerma mientras se escribe.
    p.cx(vpg, 5, i, 1 | 1 << 4, 1);
    // Si la gráfica lo está leyendo se borra el choque y se sigue.
    let _ = p.esperax("escribir un paquete", vpg, 4, i, 1 << 1, 0, 500);
    p.cx(vpg, 4, i, 1 << 4, 1 << 4);
    p.ex(vpg, 0, i, n * 9);
    p.ex(vpg, 1, i, u32::from_le_bytes(cabecera));
    palabras(datos).for_each(|v| p.ex(vpg, 1, i, v));
    p.cx(vpg, 2, i, 1 << n, 1 << n);
    Ok(())
}

/// Guarda el paquete `n` donde la versión lo guarda, con su cabecera de cuatro
/// bytes; entra completo en el siguiente cuadro.
pub fn guardar_paquete(p: Puerto, fe: usize, n: u32, cabecera: [u8; 4], datos: &[u8; 32]) -> R<()> {
    let d = |r| inst(r, PASO_DIG, fe);
    p.c(d(AFMT_CONTROL), 1, 1);
    if let Some(vpg) = p.g.propio(|x| x.vpg) {
        despertar_paquetes(p, fe)?;
        return guardar_en(p, vpg, fe, n, cabecera, datos);
    }
    p.espera("escribir un paquete de HDMI", d(AFMT_VBI), 1 << 16, 0, 1_000)?;
    p.c(d(AFMT_VBI), 1 << 17 | 0xf << 28, 1 << 17 | n << 28);
    p.e(d(AFMT_CABECERA), u32::from_le_bytes(cabecera));
    palabras(datos).enumerate().for_each(|(k, v)| p.e(d(AFMT_DATOS + k as u32), v));
    if doce::es(p) {
        doce::estrenar_generico(p, fe, n);
        return Ok(());
    }
    p.c(d(AFMT_ACTUALIZAR), 1 << (4 * n + 2), 1 << (4 * n + 2));
    Ok(())
}

/// La tubería `i` recibe el DPPCLK entero.
pub fn dpp_entero(p: Puerto, i: usize) {
    p.er(DPPCLK_DTO + i as u32, 0xff | 0xff << 16);
    match p.g.propio(|x| x.dppclk) {
        Some(relojes) => {
            p.cx(COMPUERTAS6, 0, 0, 1 << i, 1 << i);
            p.pausa(10);
            p.cx(relojes, 0, 0, 1 << (3 * i), 1 << (3 * i));
        }
        None => p.cr(DPPCLK_DTO_CONTROL, 1 << (4 * i), 1 << (4 * i)),
    }
}

/// Da a la tubería `i` su parte de memoria intermedia, quitándosela a la que
/// se reserva para lo comprimido (que aquí no se usa).
pub fn repartir_intermedia(p: Puerto, i: usize) -> R<()> {
    use crate::dcn::generacion::TROZOS_INTERMEDIA as TROZOS;
    let (Some(det), Some(resto)) = (p.g.propio(|x| x.det), p.g.propio(|x| x.compbuf)) else { return Ok(()) };
    let actual = |i| p.lx(det, 0, i) >> 8 & 0x1f;
    let tiene = actual(i);
    if tiene >= TROZOS {
        return Ok(());
    }
    let queda = p.lx(resto, 0, 0) >> 8 & 0x1f;
    let falta = TROZOS - tiene;
    let otras: u32 = p.tuberias().filter(|&k| k != i).map(actual).sum();
    if queda < falta {
        return Err(falla!(
            "no queda memoria intermedia para la tubería {}: tiene {} trozos de 64 KiB, las demás {} y quedan {}",
            i, tiene, otras, queda
        ));
    }
    p.cx(resto, 0, 0, 0x1f, queda - falta);
    p.esperax("achicar la memoria de lo comprimido", resto, 0, 0, 0x1f << 8, (queda - falta) << 8, 100_000)?;
    p.cx(det, 0, i, 0x1f, TROZOS);
    p.esperax("repartir la memoria intermedia", det, 0, i, 0x1f << 8, TROZOS << 8, 100_000)?;
    if p.lx(resto, 0, 0) >> 31 != 0 {
        return Err(falla!("la gráfica rechazó el reparto de memoria intermedia: {:#x}", p.lx(resto, 0, 0)));
    }
    Ok(())
}
