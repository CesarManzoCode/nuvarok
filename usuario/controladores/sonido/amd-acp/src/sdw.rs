//! SoundWire en el ACP 6.3 y 7.x. El maestro y el bus son los comunes
//! (`controladores-comun/soundwire`); aquí va lo de la tarjeta: los terminales,
//! el DMA de cada puerto y qué periféricos son amplificadores.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use controlador::pci::Registros;
use soundwire::Registros32;
use soundwire::amd::{ACP_PAD_PULLDOWN_CTRL, ACP_SW_PAD_KEEPER_EN, Amd, PASO_MAESTRO, cuantos_puertos};
use soundwire::bus::{Bus, Periferico};

use crate::chip::{Chip, Familia};
use crate::registros::*;

/// Terminales de cada enlace: retenedor que se pone y resistencias que se quitan.
const RETENEDOR: [u32; 2] = [0x01, 0x10];
const RESISTENCIAS: [u32; 2] = [0x60, 0x05];
/// Estado de energía de los enlaces en 7.x; dos bits por enlace, 0 es D0.
const ESTADO_ENLACES: usize = 0x1430;
/// Los periféricos que solo son amplificador: (fabricante, pieza).
const AMPLIFICADORES: &[(u16, u16)] = &[
    (0x0102, 0x0000),
    (0x019f, 0x8363),
    (0x019f, 0x8373),
    (0x01fa, 0x3556),
    (0x01fa, 0x3557),
    (0x01fa, 0x3562),
    (0x01fa, 0x3563),
    (0x025d, 0x1308),
    (0x025d, 0x1316),
    (0x025d, 0x1318),
    (0x025d, 0x1320),
    (0x025d, 0x1321),
];

struct RegistrosMaestro {
    regs: Arc<Registros>,
    base: u32,
}

impl Registros32 for RegistrosMaestro {
    fn leer32(&self, desplazamiento: u32) -> u32 {
        self.regs.leer32((self.base + desplazamiento) as usize)
    }

    fn escribir32(&self, desplazamiento: u32, valor: u32) {
        self.regs.escribir32((self.base + desplazamiento) as usize, valor);
    }
}

/// Un enlace con periféricos.
pub struct Enlace {
    pub instancia: u8,
    pub bus: Bus,
}

/// Con qué puerto conoce el servicio a un periférico.
pub fn puerto_de(instancia: u8, numero: u8) -> u32 {
    0x10 * (u32::from(instancia) + 1) + u32::from(numero & 0x0f)
}

/// El enlace y el número de periférico de un puerto de `puerto_de`.
pub fn de_puerto(puerto: u32) -> Option<(u8, u8)> {
    let enlace = puerto >> 4;
    (1..=2).contains(&enlace).then(|| (enlace as u8 - 1, (puerto & 0x0f) as u8))
}

pub fn es_amplificador(p: &Periferico) -> bool {
    AMPLIFICADORES.contains(&(p.id.fabricante, p.id.pieza))
}

/// Los terminales de un enlace y, en 7.x, su estado D0.
fn terminales(regs: &Registros, chip: &Chip, instancia: u8) {
    let i = usize::from(instancia & 1);
    regs.cambiar32(ACP_SW_PAD_KEEPER_EN as usize, 0, RETENEDOR[i]);
    regs.cambiar32(ACP_PAD_PULLDOWN_CTRL as usize, RESISTENCIAS[i], 0);
    if chip.familia == Familia::Acp70 {
        regs.cambiar32(ESTADO_ENLACES, 0x3 << (2 * i), 0);
    }
}

/// Vuelve a poner lo de la plataforma tras encender el ACP.
pub fn reponer(regs: &Registros, chip: &Chip, enlaces: &[Enlace]) {
    for e in enlaces {
        terminales(regs, chip, e.instancia);
    }
}

/// Arranca los dos maestros y se queda con los que tienen periféricos; a los
/// otros les devuelve los terminales como estaban. No se puede preguntar al
/// ACPI cuáles están cableados.
pub fn abrir(regs: &Arc<Registros>, chip: &Chip, notas: &mut Vec<String>) -> Vec<Enlace> {
    let mut enlaces = Vec::new();
    for instancia in 0..2u8 {
        let retenedor = regs.leer32(ACP_SW_PAD_KEEPER_EN as usize);
        let resistencias = regs.leer32(ACP_PAD_PULLDOWN_CTRL as usize);
        terminales(regs, chip, instancia);
        let base = u32::from(instancia) * PASO_MAESTRO;
        let registros: Arc<dyn Registros32> = Arc::new(RegistrosMaestro { regs: Arc::clone(regs), base });
        let abierto = Amd::nuevo(registros, chip.revision, instancia).and_then(|maestro| {
            let bus = Bus::nuevo(Box::new(maestro));
            let hay = bus.iniciar()?;
            Ok((bus, hay.len()))
        });
        match abierto {
            Ok((bus, hay)) if hay > 0 => {
                notas.push(format!("SoundWire {}: {} periféricos", instancia, hay));
                enlaces.push(Enlace { instancia, bus });
                continue;
            }
            Ok((bus, _)) => {
                if let Err(f) = bus.suspender() {
                    notas.push(format!("SoundWire {}: sin periféricos y no se pudo parar: {}", instancia, f));
                }
            }
            Err(f) => notas.push(format!("SoundWire {}: {}", instancia, f)),
        }
        regs.escribir32(ACP_SW_PAD_KEEPER_EN as usize, retenedor);
        regs.escribir32(ACP_PAD_PULLDOWN_CTRL as usize, resistencias);
    }
    enlaces
}

// --- El DMA de los puertos del maestro -------------------------------------------------------

/// Los puertos del maestro de un sentido: primero las salidas.
pub fn puertos(chip: &Chip, instancia: u8, entrada: bool) -> core::ops::Range<u8> {
    let total = cuantos_puertos(chip.revision, instancia) as u8;
    let mitad = total / 2;
    if entrada { mitad..total } else { 0..mitad }
}

/// Registros del DMA de un puerto (los mismos desplazamientos que en I²S).
pub fn dma(chip: &Chip, instancia: u8, puerto: u8) -> usize {
    let mitad = (cuantos_puertos(chip.revision, instancia) / 2).max(1);
    let salida = usize::from(puerto) < mitad;
    // El segundo maestro de 6.3 tiene un solo par, en el segundo juego.
    let audio = if chip.familia == Familia::Acp63 && instancia == 1 { 1 } else { usize::from(puerto) % mitad };
    let base = if instancia == 0 { 0x2000 } else { 0x3a00 };
    base + audio * 0x48 + if salida { 0x24 } else { 0 }
}

/// El registro que enciende el DMA de un puerto; en el siguiente, su estado.
pub fn habilitar(chip: &Chip, instancia: u8, puerto: u8) -> usize {
    const EN: [usize; 6] = [0x3010, 0x3050, 0x306c, 0x3088, 0x3128, 0x3144];
    let segundo_63 = chip.familia == Familia::Acp63 && instancia == 1;
    let i = if segundo_63 { if puerto == 0 { 1 } else { 4 } } else { usize::from(puerto).min(5) };
    EN[i] + usize::from(instancia) * PASO_MAESTRO as usize
}

pub fn fifo(instancia: u8, puerto: u8) -> u32 {
    0x100 + u32::from(instancia) * 0x500 + u32::from(puerto) * 0x100
}

/// La tabla de traducción (grupo 2) y la ventana con que el DMA ve el anillo.
pub fn tabla(instancia: u8, puerto: u8) -> (usize, u32) {
    let dentro = u32::from(instancia) * 0x600 + u32::from(puerto) * 0x100;
    (SCRATCH_0 + SDW_TABLA + dentro as usize, VENTANA_DMA_2 + dentro * 512)
}
