//! Reinicio de la tarjeta entera y encendido desde cero. Se pierden la imagen y
//! lo que hubiera en la memoria de video: solo se llega aquí por orden de quien
//! usa la máquina o cuando un motor ya no vuelve de otra manera.

use super::perfil::Perfil;
use crate::atom::{Atom, Orden};
use crate::base::Con;
use crate::gpu::registros::Reg;
use crate::interfaz::{Bloque, Falla, R, Registros};
use alloc::format;
use alloc::string::String;
use biblioteca::Aparato;

/// RCC_CONFIG_MEMSIZE, en palabras: cero si nadie ha encendido la tarjeta.
const MEMORIA_EN_MIB: u32 = 0xde3;
const PLAZO_US: u64 = 1_000_000;

const fn nbif(segmento: usize, r: u32) -> Reg {
    Reg(Bloque::Nbif, segmento, r)
}
const CAMPANA_VIGILADA: Reg = nbif(2, 0xfc);
const VIDEO_ABIERTO: Reg = nbif(2, 0xff);
const BACO: Reg = nbif(2, 0x10b);
const TIRAS: Reg = nbif(2, 0);
const MARCADOR_6: Reg = nbif(1, 0x3e);
const MARCADOR_7: Reg = nbif(1, 0x3f);
const TERMICO_BACO: Reg = Reg(Bloque::Thm, 0, 0x7c);

// Bits de BACO.
const ENCENDIDO: u32 = 1;
const RELOJ_DEL_BUS: u32 = 1 << 1;
const CARGA_FALSA: u32 = 1 << 2;
const SIN_CORRIENTE: u32 = 1 << 3;
const SIN_MIRAR_ESTADO: u32 = 1 << 5;
const SIN_AVISO: u32 = 1 << 6;
const DENTRO: u32 = 1 << 8;
// Bits de TERMICO_BACO.
const AISLAR: u32 = 1 << 1;
const CORRIENTE_BIEN: u32 = 1 << 2;
const REINICIAR: u32 = 1 << 3;
const REINICIAR_VDCI: u32 = 1 << 4;
const RELOJ_SMN: u32 = 1 << 5;
const SIN_RELOJ: u32 = 1 << 6;
const AISLAR_AEB: u32 = 1 << 7;
const SALIR: u32 = 1 << 8;
const AISLAR_ANALOGICO: u32 = 1 << 9;
const CERCA: u32 = 1 << 30;
const OCIOSO: u32 = 1 << 31;

/// Verdadero si nadie corrió el encendido del BIOS de la tarjeta: es la segunda
/// de la máquina, o volvió de una suspensión que le quitó la corriente. Lo dice
/// un marcador que el propio BIOS deja; en las nuevas la memoria ya tiene tamaño
/// antes de eso.
pub fn sin_encender(regs: &dyn Registros, atom: &Atom) -> bool {
    /// Marcador 7: el encendido terminó.
    const TERMINADO: u32 = 1 << 9;
    if sin_memoria(regs) {
        return true;
    }
    match atom.firmware() {
        Ok(f) if f.registro_marcadores != 0 => {
            regs.leer_absoluto(f.registro_marcadores.saturating_add(7)) & TERMINADO == 0
        }
        _ => false,
    }
}

fn sin_memoria(regs: &dyn Registros) -> bool {
    matches!(regs.leer_absoluto(MEMORIA_EN_MIB), 0 | u32::MAX)
}

/// Enciende la tarjeta con la orden de su BIOS: relojes, memoria y bus.
pub fn encender(regs: &dyn Registros, atom: &mut Atom) -> R<String> {
    /// La memoria no se conservó refrescándose sola: se inicia entera.
    const MEMORIA_DE_CERO: u32 = 0;
    match atom.revision_orden(Orden::IniciarAsic) {
        Some((2, 1..)) => {}
        v => return Err(Falla::nueva(format!("no soportado: orden de encendido del BIOS de la revisión {v:?}"))),
    }
    let info = atom.firmware()?;
    // En unidades de 10 kHz, en los 24 bits bajos.
    let reloj = |khz: u32| khz / 10 & 0xff_ffff;
    let mut parametros = [0u32; 18];
    parametros[0] = reloj(info.reloj_motor_khz);
    parametros[1] = reloj(info.reloj_memoria_khz) | MEMORIA_DE_CERO << 24;
    atom.ejecutar(regs, Orden::IniciarAsic, &mut parametros)?;
    if sin_memoria(regs) {
        return Err(Falla::nueva("el BIOS de la tarjeta corrió, pero la memoria de video sigue sin tamaño"));
    }
    Ok(format!("encendida por su BIOS, {} MiB", regs.leer_absoluto(MEMORIA_EN_MIB)))
}

/// Si la tarjeta sabe apagarse dejando vivo el bus (BACO): lo dicen su BIOS y
/// un fusible.
fn con_baco(regs: &dyn Registros, atom: &Atom) -> R<bool> {
    const TABLA_ENERGIA: usize = 15;
    /// Capacidades, detrás de cabecera, revisión, tamaño y tres identificadores.
    const CAPACIDADES: usize = 17;
    const BACO_EN_BIOS: u8 = 0x8;
    const INDICE: u32 = 0x1_2074;
    const DATO: u32 = 0x1_2075;
    const FUSIBLE: u32 = 0xfff0_003b;
    const ENLACE_CAPAZ: u32 = 1 << 7;
    let tabla = atom.tabla_datos(TABLA_ENERGIA)?;
    if tabla.bytes.get(CAPACIDADES).is_none_or(|b| b & BACO_EN_BIOS == 0) {
        return Ok(false);
    }
    regs.escribir_absoluto(INDICE, FUSIBLE);
    Ok(regs.leer_absoluto(DATO) == 1 && TIRAS.leer(regs) & ENLACE_CAPAZ != 0)
}

/// Entra y sale de BACO: la tarjeta se queda sin corriente salvo el bus, que
/// conserva sus direcciones. `avisar` le dice a la SMU que se entra.
fn ciclo_baco(regs: &dyn Registros, p: &Perfil, avisar: impl FnOnce() -> R<()>) -> R<()> {
    let bus = |bits, valor| BACO.cambiar(regs, bits, valor);
    let termico = |bits, valor| TERMICO_BACO.cambiar(regs, bits, valor);
    CAMPANA_VIGILADA.cambiar(regs, 1 << 4, if p.gc == (9, 0, 1) { 1 << 4 } else { 0 });
    VIDEO_ABIERTO.escribir(regs, 0);
    bus(SIN_MIRAR_ESTADO, SIN_MIRAR_ESTADO);
    bus(SIN_AVISO, SIN_AVISO);
    avisar()?;

    TERMICO_BACO.esperar(regs, "la tarjeta ociosa antes de BACO", OCIOSO, OCIOSO, PLAZO_US)?;
    for b in [ENCENDIDO, RELOJ_DEL_BUS, CARGA_FALSA] {
        bus(b, b);
    }
    for b in [REINICIAR_VDCI, RELOJ_SMN, AISLAR, AISLAR_AEB, AISLAR_ANALOGICO, SIN_RELOJ] {
        termico(b, b);
    }
    bus(SIN_CORRIENTE, SIN_CORRIENTE);
    regs.dormir_us(5_000);
    termico(REINICIAR, REINICIAR);
    termico(CORRIENTE_BIEN, 0);
    BACO.esperar(regs, "la tarjeta dentro de BACO", DENTRO, DENTRO, PLAZO_US)?;

    // Al menos 20 ms entre quitar la corriente y devolverla.
    regs.dormir_us(20_000);
    bus(SIN_CORRIENTE, 0);
    regs.dormir_us(10_000);
    for b in [SIN_RELOJ, AISLAR_ANALOGICO, AISLAR_AEB, AISLAR] {
        termico(b, 0);
    }
    termico(CORRIENTE_BIEN, CORRIENTE_BIEN);
    termico(RELOJ_SMN, 0);
    termico(REINICIAR_VDCI, 0);
    termico(SALIR, SALIR);
    termico(REINICIAR, 0);
    TERMICO_BACO.esperar(regs, "la salida de BACO", SALIR, 0, PLAZO_US)?;
    termico(CERCA, 0);
    for b in [CARGA_FALSA, RELOJ_DEL_BUS, ENCENDIDO] {
        bus(b, 0);
    }
    BACO.esperar(regs, "la tarjeta fuera de BACO", DENTRO, 0, PLAZO_US)?;
    MARCADOR_6.escribir(regs, 0);
    MARCADOR_7.escribir(regs, 0);
    Ok(())
}

/// Cómo se reinicia entera una tarjeta.
enum Forma {
    /// Quitándole la corriente; la cifra es el mensaje con que lo sabe su SMU.
    Baco(u32),
    /// Modo 1 pedido al PSP.
    Seguridad,
    /// Modo 1 pedido a la SMU por su buzón de depuración, que no contesta.
    Energia { segmento: usize, desde: u32, espera_us: u64 },
}

impl Forma {
    fn de(regs: &dyn Registros, p: &Perfil, atom: &Atom) -> R<Forma> {
        let baco = match p.gc {
            (9, 0, 1) => Some(0x1e),
            (9, 2, 1) => Some(0x25),
            _ => None,
        };
        if let Some(mensaje) = baco {
            if con_baco(regs, atom)? {
                return Ok(Forma::Baco(mensaje));
            }
        }
        match (p.mp1, p.mp0.0) {
            _ if p.integrada => Err(Falla::nueva("una gráfica integrada no se reinicia aparte del procesador")),
            ((13, 0, 0 | 7 | 10), _) => Ok(Forma::Energia { segmento: 0, desde: 0x240, espera_us: 500_000 }),
            ((14, 0, 2 | 3), _) => Ok(Forma::Energia { segmento: 1, desde: 0x40, espera_us: 1_000_000 }),
            (_, 9 | 11) => Ok(Forma::Seguridad),
            _ => Err(Falla::nueva(format!("no soportado: reiniciar entera una {} (SMU {:?}, PSP {:?})", p.nombre, p.mp1, p.mp0))),
        }
    }
}

// Buzones del PSP: 31 dice que está listo, 0..16 el resultado.
const LISTO: u32 = 1 << 31;
const LISTO_Y_RESULTADO: u32 = 0x8000_ffff;

fn buzon_psp(n: u32) -> Reg {
    Reg(Bloque::Mp0, 0, 0x40 + n)
}

/// Pide el modo 1. Desde aquí el aparato no contesta: no se le lee nada hasta
/// que se le repone la configuración del bus.
fn modo_1(regs: &dyn Registros, p: &Perfil, forma: &Forma) -> R<()> {
    const REINICIO: u32 = 7 << 16;
    const DE_DEPURACION: u32 = 2;
    match *forma {
        Forma::Energia { segmento, desde, espera_us } => {
            let buzon = |n| Reg(Bloque::Mp1, segmento, desde + n);
            buzon(53).escribir(regs, 0);
            buzon(75).escribir(regs, DE_DEPURACION);
            buzon(54).escribir(regs, 0);
            regs.dormir_us(espera_us);
        }
        _ => {
            let mascara = if p.mp0.0 == 9 { LISTO_Y_RESULTADO } else { LISTO };
            buzon_psp(64).esperar(regs, "PSP listo para el reinicio de modo 1", mascara, LISTO, PLAZO_US)?;
            buzon_psp(64).escribir(regs, REINICIO);
            regs.dormir_us(500_000);
        }
    }
    Ok(())
}

/// Tras el modo 1: el cargador del PSP otra vez en marcha y la memoria con
/// respuesta.
fn esperar_vuelta(regs: &dyn Registros, p: &Perfil) -> R<()> {
    const PLAZO_CARGADOR_US: u64 = 2_000_000;
    let (buzon, mascara) = match p.mp0.0 {
        9 => (33, LISTO),
        11 => (35, LISTO_Y_RESULTADO),
        13 => (35, u32::MAX),
        _ => (35, LISTO),
    };
    buzon_psp(buzon).esperar(regs, "PSP de vuelta del reinicio de modo 1", mascara, LISTO, PLAZO_CARGADOR_US)?;
    let limite = regs.ahora_ns().saturating_add(PLAZO_US * 1000);
    while regs.leer_absoluto(MEMORIA_EN_MIB) == u32::MAX {
        if regs.ahora_ns() >= limite {
            return Err(Falla::nueva(format!("RCC_CONFIG_MEMSIZE=0xffffffff {PLAZO_US} us después del reinicio")));
        }
        regs.pausa_us(10);
    }
    Ok(())
}

/// Deja dicho en los marcadores del BIOS si el motor está colgado.
fn marcar_colgado(regs: &dyn Registros, atom: &Atom, si: bool) {
    const COLGADO: u32 = 1 << 29;
    if let Some(r) = atom.firmware().ok().map(|f| f.registro_marcadores).filter(|&r| r != 0) {
        let r = r.saturating_add(3);
        let v = regs.leer_absoluto(r);
        regs.escribir_absoluto(r, if si { v | COLGADO } else { v & !COLGADO });
    }
}

/// Si esta tarjeta tiene una forma conocida de reiniciarse entera.
pub fn se_reinicia(regs: &dyn Registros, p: &Perfil, atom: &Atom) -> R<()> {
    Forma::de(regs, p, atom).map(|_| ())
}

/// Reinicia la tarjeta entera y la vuelve a encender con su BIOS. Los motores
/// tienen que estar suspendidos; después no queda nada de lo que hubiera en ella
/// ni su interrupción.
pub fn reiniciar(regs: &dyn Registros, aparato: &Aparato, p: &Perfil, atom: &mut Atom) -> R<String> {
    let forma = Forma::de(regs, p, atom)?;
    marcar_colgado(regs, atom, true);
    aparato
        .reinicio_propio(|| match forma {
            Forma::Baco(mensaje) => ciclo_baco(regs, p, || super::energia::avisar_baco(regs, mensaje)),
            _ => modo_1(regs, p, &forma),
        })
        .con("AparatoReinicioPropio")??;
    aparato.bus_maestro(true).con("AparatoBusMaestro(true)")?;
    if !matches!(forma, Forma::Baco(_)) {
        esperar_vuelta(regs, p)?;
    }
    marcar_colgado(regs, atom, false);
    let como = match forma {
        Forma::Baco(_) => "sin corriente un momento (BACO)",
        Forma::Seguridad => "en modo 1 por el PSP",
        Forma::Energia { .. } => "en modo 1 por la SMU",
    };
    encender(regs, atom).map(|e| format!("reiniciada {como}; {e}"))
}
