//! Lo que el fabricante dejó grabado en el chip: la memoria de una sola
//! escritura se lee byte a byte, se decodifica a su mapa lógico y de él salen la
//! dirección MAC, el tipo de placa, el cristal, la temperatura de calibración y
//! las potencias de fábrica.

use alloc::format;
use alloc::vec::Vec;

use controlador::espera;
use controlador::fallo::{Causa, Fallo};
use realtek_wifi::Via;

use crate::chip::Chip;
use crate::equipo::Equipo;
use crate::r8814a;
use crate::r88xxa;
use crate::reg;

/// Bytes de potencias de cada cadena de radio.
pub const POTENCIAS_CAMINO: usize = 42;
const POTENCIAS_DESDE: usize = 0x10;
const C2H_INFORME: u8 = 0x19;
/// Se escribe antes de cargar el firmware para que informe lo que sabe el chip.
pub const C2H_PEDIR_INFORME: u8 = 0xfd;

#[derive(Clone)]
pub struct Efuse {
    pub mac: [u8; 6],
    /// La MAC grabada no servía y se inventó una local.
    pub mac_inventada: bool,
    pub rfe: u8,
    pub placa: u8,
    /// Tipo de frente analógico; solo lo usa el 8723D.
    pub afe: u8,
    /// Los bytes de amplificadores (PA, LNA de 2,4 y de 5 GHz) y de escala de
    /// salida tal como están: los 8812A y 8821A los interpretan a su manera.
    pub amplificadores: [u8; 3],
    pub escala_cruda: [u8; 2],
    /// Los tipos de amplificador (LNA y PA de 2,4; LNA y PA de 5) que eligen
    /// filas en las tablas del 8812A.
    pub tipos: [u8; 4],
    /// El juego de bits de placa con el que se leen las tablas de 8812A/8821A.
    pub placa_bits: u8,
    pub cristal: u8,
    /// Cómo cablea la placa las antenas, en los 8814A.
    pub opcion_antenas: u8,
    pub plan_canales: u8,
    pub pais: Option<[u8; 2]>,
    pub antena_compartida: bool,
    /// Con un solo conector de antena usado, el auxiliar.
    pub antena_auxiliar: bool,
    pub coexistencia: bool,
    pub termico: [u8; 2],
    pub tipo_seguimiento: u8,
    /// Ajuste de la escala digital de transmisión en 2,4 y 5 GHz.
    pub escala: [u8; 2],
    pub pa_2g_externo: bool,
    pub lna_2g_externo: bool,
    pub pa_5g_externo: bool,
    pub lna_5g_externo: bool,
    pub tipo_lna_2g: u8,
    pub tipo_lna_5g: u8,
    pub potencias: [[u8; POTENCIAS_CAMINO]; 4],
    /// Cadenas y anchos que declara el chip; 0 si no informa.
    pub cadenas: u8,
    pub anchos: u8,
}

fn permiso(e: &mut Equipo, dar: bool) {
    if !matches!(e.chip(), Chip::R8723d | Chip::R8703b | Chip::R8812a | Chip::R8821a | Chip::R8814a) {
        return;
    }
    if dar {
        e.regs.e8(0x00cf, 0x69);
        e.regs.poner16(reg::SYS_FUNC_EN, 1 << 12);
        e.regs.poner16(reg::SYS_CLK_CTRL, (1 << 5) | (1 << 1));
    } else {
        e.regs.e8(0x00cf, 0);
    }
}

/// Apaga el regulador de 2,5 V, que solo hace falta para grabar.
fn apagar_grabacion(e: &mut Equipo) {
    match e.chip() {
        Chip::R8822b | Chip::R8821c | Chip::R8723d | Chip::R8703b => e.regs.quitar8(reg::LDO_EFUSE_CTRL + 3, 1 << 7),
        Chip::R8822c => e.regs.quitar8(0x0029, 1),
        Chip::R8812a | Chip::R8821a | Chip::R8814a => {}
    }
}

fn leer_fisica(e: &mut Equipo) -> Result<Vec<u8>, Fallo> {
    let tamano = e.par.efuse_fisico;
    let mut mapa = alloc::vec![0xffu8; tamano];
    permiso(e, true);
    e.regs.poner_campo32(reg::LDO_EFUSE_CTRL, 0x300, 0);
    apagar_grabacion(e);
    let mut control = e.regs.l32(reg::EFUSE_CTRL);
    let mut falla = None;
    for (dir, byte) in mapa.iter_mut().enumerate() {
        control &= !(0xff | 0x3ff00);
        control |= (dir as u32 & 0x3ff) << 8;
        e.regs.e32(reg::EFUSE_CTRL, control & !(1 << 31));
        let listo = espera::hasta(10_000, || {
            control = e.regs.l32(reg::EFUSE_CTRL);
            control & (1 << 31) != 0
        });
        if !listo || control == u32::MAX {
            falla = Some(dir);
            break;
        }
        *byte = control as u8;
    }
    permiso(e, false);
    e.regs.comprobar("leer la memoria de fábrica")?;
    match falla {
        None => Ok(mapa),
        Some(dir) => Err(Fallo::nuevo(Causa::PlazoVencido, format!("la memoria de fábrica no contestó en el byte {:#x}", dir))),
    }
}

/// Deshace el formato de la memoria física: cabeceras de bloque y, detrás, las
/// palabras de 16 bits que el bloque tiene escritas.
fn decodificar(fisica: &[u8], protegidos: usize, largo_logico: usize) -> Result<Vec<u8>, Fallo> {
    let mut logica = alloc::vec![0xffu8; largo_logico];
    let fin = fisica.len().saturating_sub(protegidos);
    let en = |i: usize| fisica.get(i).copied().unwrap_or(0xff);
    let mut i = 0;
    while i < fin {
        let (c1, c2) = (en(i), en(i + 1));
        if c1 == 0xff || ((c1 & 0x1f) == 0x0f && c2 == 0xff) {
            break;
        }
        let (bloque, palabras) = if c1 & 0x1f == 0x0f {
            i += 2;
            ((usize::from(c2 & 0xf0) >> 1) | usize::from((c1 >> 5) & 7), c2 & 0x0f)
        } else {
            i += 1;
            (usize::from(c1 & 0xf0) >> 4, c1 & 0x0f)
        };
        for p in 0..4usize {
            if palabras & (1 << p) != 0 {
                continue;
            }
            let destino = (bloque << 3) + (p << 1);
            let cabe = i + 2 <= fin && destino + 2 <= logica.len();
            if !cabe {
                return Err(Fallo::protocolo("la memoria de fábrica tiene un bloque que se sale del mapa"));
            }
            logica[destino] = en(i);
            logica[destino + 1] = en(i + 1);
            i += 2;
        }
    }
    Ok(logica)
}

/// Dónde está la MAC en el mapa lógico.
fn sitio_mac(chip: Chip, via: Via) -> usize {
    match (chip, via) {
        (Chip::R8822c, Via::Pcie) => 0x120,
        (Chip::R8822c, Via::Usb) => 0x157,
        (Chip::R8822c, Via::Sdio) => 0x16a,
        (Chip::R8812a, _) => 0xd7,
        (Chip::R8814a, Via::Usb) => 0xd8,
        (Chip::R8821a, _) => 0x107,
        (_, Via::Pcie) => 0xd0,
        (_, Via::Usb) => 0x107,
        (_, Via::Sdio) => 0x11a,
    }
}

fn mac_valida(m: &[u8; 6]) -> bool {
    m[0] & 1 == 0 && m.iter().any(|&b| b != 0)
}

fn interpretar(e: &mut Equipo, logica: &[u8]) -> Result<Efuse, Fallo> {
    let chip = e.chip();
    let via = e.regs.via();
    let en = |i: usize| logica.get(i).copied().unwrap_or(0xff);
    let limpio = |v: u8| if v == 0xff { 0 } else { v };
    let desde = sitio_mac(chip, via);
    let mut mac = [0u8; 6];
    for (i, b) in mac.iter_mut().enumerate() {
        *b = en(desde + i);
    }
    let mac_inventada = !mac_valida(&mac);
    if mac_inventada {
        biblioteca::llamada::azar_obtener(&mut mac).map_err(|x| Fallo::sistema("sortear una MAC", x))?;
        // De administración local y de un solo destino.
        mac[0] = (mac[0] & 0xfc) | 0x02;
    }
    let mut potencias = [[0xffu8; POTENCIAS_CAMINO]; 4];
    for (c, camino) in potencias.iter_mut().enumerate() {
        for (i, b) in camino.iter_mut().enumerate() {
            *b = en(POTENCIAS_DESDE + c * POTENCIAS_CAMINO + i);
        }
    }
    let (lna_2g, lna_5g) = (limpio(en(0xbd)), limpio(en(0xbf)));
    let pa = limpio(en(0xbc));
    let placa = limpio(en(0xc1));
    let (cristal, termico) = match chip {
        Chip::R8822c => (limpio(en(0xb9)) & 0x7f, [en(0xd0), en(0xd1)]),
        // Sin grabar, el cristal de estos es el del medio.
        Chip::R8812a | Chip::R8821a | Chip::R8814a => {
            (if en(0xb9) == 0xff { 0x20 } else { en(0xb9) & 0x3f }, [en(0xba), en(0xba)])
        }
        _ => (limpio(en(0xb9)), [en(0xba), en(0xba)]),
    };
    let pais = [en(0xcb), en(0xcc)];
    Ok(Efuse {
        mac,
        mac_inventada,
        rfe: en(0xca),
        placa,
        afe: en(0x04),
        amplificadores: [en(0xbc), en(0xbd), en(0xbf)],
        escala_cruda: [en(0xc6), en(0xc7)],
        tipos: [0; 4],
        placa_bits: 0,
        cristal,
        opcion_antenas: en(0xc9),
        plan_canales: if en(0xb8) == 0xff { 0x7f } else { en(0xb8) },
        pais: pais.iter().all(u8::is_ascii_uppercase).then_some(pais),
        // Sin grabar (0xff) estos dos bits valen puestos.
        antena_compartida: en(0xc3) & 1 != 0,
        antena_auxiliar: en(0xc3) & 0x40 != 0,
        coexistencia: placa & 0xe0 == 0x20,
        termico,
        tipo_seguimiento: en(0xc8) >> 4,
        escala: [limpio(en(0xc6)), limpio(en(0xc7))],
        pa_2g_externo: pa & (1 << 4) != 0,
        lna_2g_externo: lna_2g & (1 << 3) != 0,
        pa_5g_externo: pa & 1 != 0,
        lna_5g_externo: lna_5g & (1 << 3) != 0,
        tipo_lna_2g: lna_2g,
        tipo_lna_5g: lna_5g,
        potencias,
        cadenas: 0,
        anchos: 0,
    })
}

/// Lee la memoria de fábrica y lo que el firmware informa del chip. Se llama con
/// el MAC encendido y el firmware recién cargado.
pub fn leer(e: &mut Equipo) -> Result<Efuse, Fallo> {
    let fisica = leer_fisica(e)?;
    let logica = decodificar(&fisica, e.par.efuse_protegido, e.par.efuse_logico)?;
    let mut ef = interpretar(e, &logica)?;
    if matches!(e.chip(), Chip::R8812a | Chip::R8821a) {
        r88xxa::interpretar_fabrica(e, &mut ef);
    } else if e.chip() == Chip::R8814a {
        r8814a::interpretar_fabrica(e, &mut ef);
    }
    // Los chips con firmware 3081 y los 8723 dejan su informe en la casilla C2H.
    if !matches!(e.chip(), Chip::R8812a | Chip::R8821a | Chip::R8814a) {
        let id = e.regs.l8(reg::C2HEVT);
        if id == C2H_INFORME {
            let mut palabra = 0u32;
            for i in 0..4u32 {
                palabra |= u32::from(e.regs.l8(reg::C2HEVT + 2 + 4 + i)) << (8 * i);
            }
            e.regs.e8(reg::C2HEVT, 0);
            let cadenas = ((palabra >> 19) & 3) as u8;
            ef.cadenas = if cadenas > e.par.cadenas { e.par.cadenas } else { cadenas };
            ef.anchos = ((palabra >> 16) & 7) as u8;
        } else {
            e.anotar(format!("el firmware no informó lo que sabe el chip (C2H {:#04x})", id));
        }
    }
    e.regs.comprobar("leer lo que informa el chip")?;
    Ok(ef)
}
