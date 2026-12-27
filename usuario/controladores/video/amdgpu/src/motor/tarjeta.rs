//! Reinicio de la tarjeta entera y encendido desde cero. Se pierden la imagen y
//! lo que hubiera en la memoria de video: nada de aquí se llama solo por un
//! motor colgado.

use super::perfil::Perfil;
use crate::atom::{Atom, Orden};
use crate::gpu::registros::Reg;
use crate::interfaz::{Bloque, Falla, R, Registros};
use alloc::format;
use alloc::string::String;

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

/// Reinicia la tarjeta entera y la vuelve a encender. Los motores tienen que
/// estar suspendidos. Solo Vega 10 y 12, por BACO: el modo 1 de las demás borra
/// las direcciones del aparato en el bus, y un módulo no puede reponerlas.
pub fn reiniciar(regs: &dyn Registros, p: &Perfil, atom: &mut Atom) -> R<String> {
    let mensaje = match p.gc {
        (9, 0, 1) => 0x1e,
        (9, 2, 1) => 0x25,
        _ => {
            return Err(Falla::nueva(format!(
                "no soportado: reiniciar entera una {}; su modo 1 borra las direcciones del bus, que la base no deja reponer",
                p.nombre
            )));
        }
    };
    if !con_baco(regs, atom)? {
        return Err(Falla::nueva("no soportado: esta tarjeta no se puede apagar dejando vivo el bus (BACO)"));
    }
    ciclo_baco(regs, p, || super::energia::avisar_baco(regs, mensaje))?;
    encender(regs, atom)
}
