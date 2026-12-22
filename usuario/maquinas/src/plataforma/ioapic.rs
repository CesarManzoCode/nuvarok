//! El IOAPIC de 24 patillas. Las patillas llevan niveles lógicos (cierto =
//! pidiendo), así que la polaridad que programa el invitado no cambia nada.

use super::apic::Entrega;

pub const PATILLAS: usize = 24;
/// Versión 0x20 (con registro EOI) y 24 entradas.
const VERSION: u32 = 0x20 | ((PATILLAS as u32 - 1) << 16);

const REMOTA: u64 = 1 << 14;
const POR_NIVEL: u64 = 1 << 15;
const ENMASCARADA: u64 = 1 << 16;
/// Bits de solo lectura de una entrada (estado de entrega e IRR remota).
const SOLO_LECTURA: u64 = (1 << 12) | REMOTA;

pub struct IoApic {
    selector: u8,
    id: u32,
    entradas: [u64; PATILLAS],
    niveles: [bool; PATILLAS],
}

/// Mensajes que salen de un cambio; como mucho uno por patilla.
pub type Salientes = alloc::vec::Vec<Entrega>;

impl IoApic {
    pub fn nuevo(id: u32) -> IoApic {
        IoApic { selector: 0, id: id << 24, entradas: [ENMASCARADA; PATILLAS], niveles: [false; PATILLAS] }
    }

    fn mensaje(entrada: u64) -> Entrega {
        Entrega {
            destino: (entrada >> 56) as u32,
            logico: entrada & (1 << 11) != 0,
            modo: ((entrada >> 8) & 7) as u8,
            vector: entrada as u8,
            por_nivel: entrada & POR_NIVEL != 0,
        }
    }

    fn entregar_nivel(&mut self, patilla: usize, salientes: &mut Salientes) {
        let e = self.entradas[patilla];
        if self.niveles[patilla] && e & POR_NIVEL != 0 && e & (ENMASCARADA | REMOTA) == 0 {
            self.entradas[patilla] |= REMOTA;
            salientes.push(Self::mensaje(e));
        }
    }

    /// Cambia el nivel de una patilla.
    pub fn patilla(&mut self, patilla: usize, nivel: bool, salientes: &mut Salientes) {
        if patilla >= PATILLAS {
            return;
        }
        let antes = self.niveles[patilla];
        self.niveles[patilla] = nivel;
        let e = self.entradas[patilla];
        if e & POR_NIVEL != 0 {
            self.entregar_nivel(patilla, salientes);
        } else if nivel && !antes && e & ENMASCARADA == 0 {
            // Un flanco enmascarado se pierde, como en el aparato.
            salientes.push(Self::mensaje(e));
        }
    }

    /// Un APIC local terminó la interrupción por nivel `vector`.
    pub fn fin(&mut self, vector: u8, salientes: &mut Salientes) {
        for i in 0..PATILLAS {
            if self.entradas[i] as u8 == vector && self.entradas[i] & REMOTA != 0 {
                self.entradas[i] &= !REMOTA;
                self.entregar_nivel(i, salientes);
            }
        }
    }

    pub fn leer(&self, desplazamiento: u64) -> u32 {
        match desplazamiento {
            0x00 => u32::from(self.selector),
            0x10 => match self.selector {
                0 | 2 => self.id,
                1 => VERSION,
                r @ 0x10..=0x3F => {
                    let e = self.entradas[usize::from((r - 0x10) / 2)];
                    if r & 1 == 0 { e as u32 } else { (e >> 32) as u32 }
                }
                _ => 0,
            },
            _ => 0,
        }
    }

    pub fn escribir(&mut self, desplazamiento: u64, valor: u32, salientes: &mut Salientes) {
        match desplazamiento {
            0x00 => self.selector = valor as u8,
            0x10 => match self.selector {
                0 => self.id = valor & 0x0F00_0000,
                r @ 0x10..=0x3F => {
                    let i = usize::from((r - 0x10) / 2);
                    let viejo = self.entradas[i];
                    let nuevo = if r & 1 == 0 {
                        (viejo & (0xFFFF_FFFF_0000_0000 | SOLO_LECTURA)) | (u64::from(valor) & !SOLO_LECTURA)
                    } else {
                        (viejo & 0xFFFF_FFFF) | (u64::from(valor) << 32)
                    };
                    self.entradas[i] = if nuevo & POR_NIVEL == 0 { nuevo & !REMOTA } else { nuevo };
                    self.entregar_nivel(i, salientes);
                }
                _ => {}
            },
            0x40 => self.fin(valor as u8, salientes),
            _ => {}
        }
    }

    /// Las entradas programadas, para el volcado.
    pub fn resumen(&self) -> alloc::string::String {
        let mut t = alloc::string::String::from("ioapic:");
        for (i, e) in self.entradas.iter().enumerate() {
            if *e != ENMASCARADA {
                t.push_str(&alloc::format!(" {}={:#x}{}", i, e, if self.niveles[i] { "(alto)" } else { "" }));
            }
        }
        t
    }
}
