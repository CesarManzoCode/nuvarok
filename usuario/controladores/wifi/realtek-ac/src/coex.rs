//! Convivencia con el Bluetooth del mismo adaptador: quién usa la antena. Aquí
//! se preparan el árbitro del chip (PTA) y el camino de la antena según la
//! banda, con un reparto de partida; `bluetooth` lo cambia según lo que el
//! Bluetooth esté haciendo.
//!
//! Para el RTL8812A el fabricante no trae tabla de reparto: solo se dan las
//! prioridades a sus respuestas y balizas.

use controlador::fallo::Fallo;

use crate::chip::Chip;
use crate::efuse::Efuse;
use crate::equipo::Equipo;
use crate::phy::{campo, escribir_rf};
use crate::reg;

/// Quién manda en la concesión de antena a cada lado.
const ARBITRO: u32 = 0;
const CONCEDIDO_NO: u32 = 1;
const CONCEDIDO_SI: u32 = 3;

/// Adónde va el conmutador de antena externo de la placa.
#[derive(Clone, Copy, PartialEq)]
enum Antena {
    /// Solo wifi: el conmutador fijo hacia él.
    SoloWifi,
    Comparte2G,
    Wifi5G,
}

/// La ventana por la que se alcanza el árbitro: (control, dato a escribir, dato
/// leído). Los 8723 la tienen en otro sitio.
fn ventana(e: &Equipo) -> (u32, u32, u32) {
    if matches!(e.chip(), Chip::R8723d | Chip::R8703b) {
        (0x07c0, 0x07c4, 0x07c8)
    } else {
        (reg::LTECOEX_CTRL, reg::LTECOEX_WDATA, reg::LTECOEX_RDATA)
    }
}

fn esperar_ventana(e: &mut Equipo, control: u32) -> Result<(), Fallo> {
    e.regs.esperar32("el registro de coexistencia", 10_000, control, reg::LTECOEX_READY, reg::LTECOEX_READY)
}

/// Lee un registro del árbitro, que solo se alcanza por una ventana.
pub(crate) fn leer_indirecto(e: &mut Equipo, direccion: u32) -> Result<u32, Fallo> {
    let (control, _, leido) = ventana(e);
    esperar_ventana(e, control)?;
    e.regs.e32(control, 0x800f_0000 | direccion);
    Ok(e.regs.l32(leido))
}

pub(crate) fn indirecto(e: &mut Equipo, direccion: u32, mascara: u32, valor: u32) -> Result<(), Fallo> {
    let (control, escrito, _) = ventana(e);
    let antes = leer_indirecto(e, direccion)?;
    let v = (antes & !mascara) | ((valor << mascara.trailing_zeros()) & mascara);
    esperar_ventana(e, control)?;
    e.regs.e32(escrito, v);
    e.regs.e32(control, 0xc00f_0000 | direccion);
    Ok(())
}

fn concesion(e: &mut Equipo, bluetooth: u32, wifi: u32) -> Result<(), Fallo> {
    for mascara in [0xc000, 0x0c00] {
        indirecto(e, 0x38, mascara, bluetooth)?;
    }
    for mascara in [0x3000, 0x0300] {
        indirecto(e, 0x38, mascara, wifi)?;
    }
    Ok(())
}

/// Bits de un byte suelto.
fn bits8(e: &mut Equipo, registro: u32, mascara: u8, valor: u8) {
    let v = e.regs.l8(registro);
    e.regs.e8(registro, (v & !mascara) | ((valor << mascara.trailing_zeros()) & mascara));
}

/// El conmutador de antena de las placas con 8822B u 8821C.
fn conmutar(e: &mut Equipo, ef: &Efuse, destino: Antena) {
    let (mut control, mut posicion) = match destino {
        Antena::SoloWifi => (0u8, 1u8),
        Antena::Comparte2G => (1, 3),
        Antena::Wifi5G => (0, 2),
    };
    let es_8821c = e.chip() == Chip::R8821c;
    let rfe = ef.rfe;
    if !es_8821c && matches!(rfe, 0x12 | 0x15 | 0x16) {
        return;
    }
    let invertida = es_8821c && matches!(rfe, 3 | 4 | 11 | 12);
    if es_8821c {
        if matches!(rfe, 5 | 6 | 13 | 14) {
            return;
        }
        // Con la antena de 2,4 GHz compartida dentro del chip, va siempre igual.
        if matches!(rfe, 2 | 4 | 7 | 10 | 12 | 15) {
            control = 0;
            posicion = if invertida { 2 } else { 4 };
        }
    }
    bits8(e, 0x004e, 0x80, 0);
    bits8(e, 0x004f, 0x01, 1);
    bits8(e, 0x0cb4, 0xff, if control == 1 { 0x66 } else { 0x77 });
    let valor: u8 = if control == 1 {
        if invertida { 1 } else { 2 }
    } else if posicion == 4 {
        if !matches!(rfe, 2 | 4) { 3 } else if invertida { 1 } else { 2 }
    } else if (posicion == 1) != invertida {
        2
    } else {
        1
    };
    if es_8821c {
        campo(e, 0x0cb4, 0xf000_0000, u32::from(valor));
        e.regs.poner8(0x0067, 0x30);
    } else {
        bits8(e, 0x0cbd, 0x03, valor);
    }
}

/// Las rutas de señales de arbitraje dentro del chip.
fn sondas_fuera(e: &mut Equipo) {
    if e.chip() == Chip::R8821c {
        e.regs.quitar32(0x0064, 0x0110_8000);
        e.regs.quitar32(0x0040, 0x0008_0000);
        e.regs.quitar32(0x0070, 0x0804_0000);
    } else {
        for (registro, mascara) in [(0x66, 0x10), (0x67, 0x01), (0x42, 0x08), (0x65, 0x80), (0x73, 0x08)] {
            bits8(e, registro, mascara, 0);
        }
    }
}

/// Ajustes del 8822C que dependen de la banda.
fn antena_8822c(e: &mut Equipo, ef: &Efuse, g5: bool) {
    let version = e.regs.l8(0x00f1) >> 4;
    let mut uno = if version == 0 && g5 { 0x40021 } else { 0x40000 };
    if ef.antena_compartida {
        uno |= 0x2000;
    }
    escribir_rf(e, 1, 0x01, 0xf_ffff, uno);
    bits8(e, 0x1c32, 0x40, 1);
    bits8(e, 0x1c39, 0x10, 0);
    bits8(e, 0x1c3b, 0x10, 1);
    bits8(e, 0x4160, 0x08, 1);
    if g5 || !ef.antena_compartida {
        if version >= 3 {
            bits8(e, 0x1860, 0x08, 0);
            bits8(e, 0x1ca7, 0x08, 1);
        } else {
            bits8(e, 0x1860, 0x08, 1);
        }
    } else {
        bits8(e, 0x1860, 0x08, 0);
        if version >= 3 {
            bits8(e, 0x1ca7, 0x08, 0);
        }
    }
}

/// Prioridad alta para las respuestas y las balizas propias (bits 3, 4 y 27 de
/// la máscara que empieza en 0x6CC).
fn prioridades(e: &mut Equipo) {
    e.regs.poner8(0x06cc, (1 << 3) | (1 << 4));
    e.regs.poner8(0x06cf, 1 << 3);
}

/// Reparto fijo del tiempo de antena.
fn reparto(e: &mut Equipo) {
    e.regs.e32(0x06c0, 0x5555_5555);
    e.regs.e32(0x06c4, 0x5555_5555);
    e.regs.e32(0x06c8, 0xf0ff_ffff);
}

/// El conmutador de antena del 8821A.
fn conmutar_8821a(e: &mut Equipo, ef: &Efuse, destino: Option<Antena>) {
    let compartida = ef.antena_compartida;
    e.regs.quitar32(0x004c, 1 << 23);
    let (manual, pines, ruta) = match destino {
        // Apagado: el conmutador se suelta para el Bluetooth.
        None => (true, 0x77u8, if compartida { 2 } else { 1 }),
        Some(Antena::SoloWifi) => (false, 0x77, 1),
        Some(Antena::Comparte2G) => (false, if compartida { 0x66 } else { 0x77 }, 1),
        Some(Antena::Wifi5G) => (true, 0x77, if compartida { 2 } else { 1 }),
    };
    if destino.is_some() {
        e.regs.poner32(0x004c, 1 << 24);
    } else {
        e.regs.quitar32(0x004c, 1 << 24);
    }
    bits8(e, 0x0765, 0x18, if manual { 3 } else { 0 });
    e.regs.e8(0x0cb4, pines);
    campo(e, 0x0cb4, 0x3000_0000, ruta);
}

/// Los 8723 y los 88xxA tienen su propio arranque del árbitro.
fn iniciar_n(e: &mut Equipo, ef: &Efuse) -> Result<(), Fallo> {
    let chip = e.chip();
    let es_8723 = matches!(chip, Chip::R8723d | Chip::R8703b);
    if chip == Chip::R8812a {
        prioridades(e);
        e.regs.poner8(0x0073, 0x04);
        return e.regs.comprobar("preparar la coexistencia con Bluetooth");
    }
    // Función de baliza y ritmo de los informes del Bluetooth.
    e.regs.poner8(0x0550, 0x08);
    bits8(e, 0x0790, 0x3f, 0x05);
    if es_8723 {
        e.regs.e8(0x0778, 0x01);
        // El árbitro y sus patillas, y la señal de envío del wifi.
        e.regs.poner32(0x0040, (1 << 5) | (1 << 9));
        e.regs.poner8(0x04c6, 1 << 4);
        if chip == Chip::R8723d {
            // Por qué entrada va la antena: la principal o la auxiliar.
            let ruta = match (ef.antena_compartida, ef.antena_auxiliar) {
                (true, true) => 0x0080,
                (true, false) => 0x0200,
                (false, true) => 0x0280,
                (false, false) => 0x0000,
            };
            e.regs.e16(0x0948, ruta);
        }
        // Sin la coexistencia con LTE, que no existe aquí.
        indirecto(e, 0x38, 0x80, 0)?;
        indirecto(e, 0x00a0, 0xffff, 0xffff)?;
        indirecto(e, 0x00a4, 0xffff, 0xffff)?;
        if chip == Chip::R8723d {
            for (registro, mascara) in [(0x4e, 0x40), (0x67, 0x01), (0x4a, 0x10), (0x42, 0x02), (0x67, 0x02), (0x66, 0x80), (0x09, 0x02), (0x73, 0x08)] {
                bits8(e, registro, mascara, 0);
            }
            // La ruta BTG la lleva el wifi.
            e.regs.poner8(0x0067, 0x80);
        }
    } else {
        e.regs.e8(0x076e, if ef.antena_compartida { 0x0c } else { 0x04 });
        e.regs.e8(0x0778, 0x03);
        e.regs.poner32(0x0040, 1 << 5);
    }
    e.regs.e8(0xff1a, 0);
    prioridades(e);
    reparto(e);
    if es_8723 {
        // Avisar al Bluetooth de que el wifi está encendido.
        e.regs.e16(0x00aa, 0x8003);
    }
    // La coordinación la lleva el lado wifi.
    e.regs.poner8(0x0073, 0x04);
    banda(e, ef, false)?;
    e.regs.comprobar("preparar la coexistencia con Bluetooth")
}

/// Al encender, ya con el firmware en marcha.
pub fn iniciar(e: &mut Equipo, ef: &Efuse) -> Result<(), Fallo> {
    let chip = e.chip();
    e.regs.poner8(0x0002, 0x03);
    match chip {
        Chip::R8822b => {
            e.regs.e8(0x0974, 0xff);
            bits8(e, 0x1991, 0x03, 0);
            bits8(e, 0x0cbe, 0x08, 0);
        }
        Chip::R8821c | Chip::R8822c => {}
        Chip::R8814a => return Ok(()),
        // En los 88xxA sin Bluetooth no hay nada que repartir; los 8723 eligen
        // igualmente por dónde va la antena.
        Chip::R8812a | Chip::R8821a if !ef.coexistencia => return Ok(()),
        _ => return iniciar_n(e, ef),
    }
    indirecto(e, 0x38, 0x80, 0)?;
    indirecto(e, 0x00a0, 0xffff, 0xffff)?;
    indirecto(e, 0x00a4, 0xffff, 0xffff)?;
    sondas_fuera(e);
    e.regs.e8(0xff1a, 0);

    e.regs.poner8(0x0550, 0x08);
    bits8(e, 0x0790, 0x3f, 0x05);
    e.regs.e8(0x0778, 0x01);
    e.regs.poner32(0x0040, 0x220);
    e.regs.poner8(0x04c6, 0x10);
    e.regs.quitar8(0x04c6, 0x20);
    e.regs.poner16(0x0762, 0x1000);
    match chip {
        Chip::R8821c => bits8(e, 0x06cf, 0x08, 1),
        Chip::R8822c => {
            e.regs.quitar8(0x04fc, 0x03);
            escribir_rf(e, 1, 0x01, 0xf_ffff, 0x40000);
        }
        _ => {}
    }
    prioridades(e);
    reparto(e);
    // Avisar al Bluetooth de que el wifi está encendido.
    e.regs.e16(0x00aa, 0x8003);
    // La coordinación la lleva el lado wifi.
    e.regs.poner8(0x0073, 0x04);
    banda(e, ef, false)?;
    e.regs.comprobar("preparar la coexistencia con Bluetooth")
}

/// Al cambiar de banda: en 5 GHz el Bluetooth no estorba.
pub fn banda(e: &mut Equipo, ef: &Efuse, g5: bool) -> Result<(), Fallo> {
    let chip = e.chip();
    if matches!(chip, Chip::R8812a | Chip::R8814a) {
        return Ok(());
    }
    let destino = if !ef.coexistencia {
        Antena::SoloWifi
    } else if g5 {
        Antena::Wifi5G
    } else {
        Antena::Comparte2G
    };
    if chip == Chip::R8821a {
        // Sin Bluetooth, el conmutador lo lleva la sintonía.
        if ef.coexistencia {
            conmutar_8821a(e, ef, Some(destino));
        }
        return Ok(());
    }
    match destino {
        Antena::SoloWifi => concesion(e, CONCEDIDO_NO, CONCEDIDO_SI)?,
        Antena::Wifi5G => concesion(e, ARBITRO, CONCEDIDO_SI)?,
        Antena::Comparte2G => concesion(e, ARBITRO, ARBITRO)?,
    }
    match chip {
        Chip::R8822c => antena_8822c(e, ef, g5),
        Chip::R8822b | Chip::R8821c => conmutar(e, ef, destino),
        // Los 8723 no llevan conmutador fuera del chip.
        _ => {}
    }
    Ok(())
}

/// Al apagar: el Bluetooth se queda con la antena.
pub fn apagar(e: &mut Equipo, ef: &Efuse) -> Result<(), Fallo> {
    let chip = e.chip();
    if !ef.coexistencia || chip == Chip::R8814a {
        return Ok(());
    }
    match chip {
        Chip::R8821a => conmutar_8821a(e, ef, None),
        Chip::R8812a => {}
        // Los demás comparten un tablón de avisos con el Bluetooth.
        _ => e.regs.e16(0x00aa, 0x8000),
    }
    if chip == Chip::R8723d {
        e.regs.quitar8(0x0067, 0x80);
    }
    e.regs.quitar8(0x0073, 0x04);
    Ok(())
}
