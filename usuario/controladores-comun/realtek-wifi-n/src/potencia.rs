//! La potencia de envío: la fábrica deja en el eFuse el índice de cada camino
//! por grupo de canales y las diferencias entre modulaciones; al cambiar de
//! canal se calculan y se escriben en la banda base.

use crate::bus::{Bus, m32};
use crate::chip::Chip;
use crate::efuse::LARGO;
use crate::regs as r;

/// Índice máximo que admite la radio.
const MAXIMO: u8 = 0x3f;

/// Las diferencias propias de cada modelo gen1, sumadas a cada tasa.
struct Base {
    a: [u32; 6],
    b: [u32; 6],
}

const BASE_8723A: Base = Base {
    a: [0x0a0c0c0c, 0x02040608, 0x0a0c0d0e, 0x02040608, 0x0a0c0d0e, 0x02040608],
    b: [0x0a0c0c0c, 0x02040608, 0x0a0c0d0e, 0x02040608, 0x0a0c0d0e, 0x02040608],
};
const BASE_8192C: Base = Base {
    a: [0x07090c0c, 0x01020405, 0x0b0c0c0e, 0x01030506, 0x0b0c0d0e, 0x01030509],
    b: [0x07090c0c, 0x01020405, 0x0b0c0d0e, 0x01030509, 0x0b0c0d0e, 0x01030509],
};
const BASE_8188R: Base = Base {
    a: [0x06080808, 0x00040406, 0x04060608, 0x00020204, 0x04060608, 0x00020204],
    b: [0x06080808, 0x00040406, 0x04060608, 0x00020204, 0x04060608, 0x00020204],
};

/// Lo que el eFuse dice de la potencia, por camino (A, B).
#[derive(Clone, Copy, Default)]
pub(crate) struct Potencias {
    cck: [[u8; 6]; 2],
    ht40: [[u8; 6]; 2],
    /// gen1: por grupo de canales; las demás: por cantidad de flujos.
    ofdm: [[i8; 4]; 2],
    ht20: [[i8; 4]; 2],
    ancho40: [[i8; 4]; 2],
    dos_flujos: [[i8; 4]; 2],
}

/// Un nibble con signo.
fn nibble(b: u8, alto: bool) -> i8 {
    let v = if alto { b >> 4 } else { b & 0x0f };
    ((v << 4) as i8) >> 4
}

impl Potencias {
    pub fn del_efuse(chip: Chip, mapa: &[u8; LARGO]) -> Potencias {
        let mut p = Potencias::default();
        match chip {
            Chip::R8192C | Chip::R8723A => {
                let (cck, ht40, ht20, ofdm, dos) = if chip == Chip::R8192C {
                    (0x5a, 0x60, 0x69, 0x6c, Some(0x66))
                } else {
                    (0x10, 0x16, 0x1c, 0x1f, None)
                };
                for camino in 0..2 {
                    let alto = camino == 1;
                    for g in 0..3 {
                        p.cck[camino][g] = mapa[cck + camino * 3 + g];
                        p.ht40[camino][g] = mapa[ht40 + camino * 3 + g];
                        p.ht20[camino][g] = nibble(mapa[ht20 + g], alto);
                        p.ofdm[camino][g] = nibble(mapa[ofdm + g], alto);
                        if let Some(d) = dos {
                            p.dos_flujos[camino][g] = nibble(mapa[d + g], alto);
                        }
                    }
                }
            }
            _ => {
                for (camino, base) in [0x10usize, 0x3a].into_iter().enumerate() {
                    p.cck[camino].copy_from_slice(&mapa[base..base + 6]);
                    p.ht40[camino][..5].copy_from_slice(&mapa[base + 6..base + 11]);
                    let primero = mapa[base + 0x0b];
                    p.ht20[camino][0] = nibble(primero, true);
                    p.ofdm[camino][0] = nibble(primero, false);
                    for i in 1..4 {
                        let (a, b) = (mapa[base + 0x0c + (i - 1) * 2], mapa[base + 0x0d + (i - 1) * 2]);
                        p.ht20[camino][i] = nibble(a, false);
                        p.ancho40[camino][i] = nibble(a, true);
                        p.ofdm[camino][i] = nibble(b, false);
                    }
                }
                match chip {
                    // Los de un camino leen solo A y sin diferencias propias.
                    Chip::R8188E => {
                        p.ht20 = [[0; 4]; 2];
                        p.ofdm = [[0; 4]; 2];
                        p.ancho40 = [[0; 4]; 2];
                    }
                    Chip::R8188F => {
                        for v in p.cck[0].iter_mut().filter(|v| **v > MAXIMO) {
                            *v = 0x22;
                        }
                        for v in p.ht40[0].iter_mut().take(5).filter(|v| **v > MAXIMO) {
                            *v = 0x27;
                        }
                    }
                    Chip::R8192E => p.ofdm = [[0, p.ofdm[0][1], p.ofdm[0][2], p.ofdm[0][3]], [0, p.ofdm[1][1], p.ofdm[1][2], p.ofdm[1][3]]],
                    _ => {}
                }
            }
        }
        p
    }

    /// Escribe la potencia del canal `canal` (1 a 14).
    pub fn poner(&self, bus: &dyn Bus, chip: Chip, canal: u8, ancho40: bool, tx: u8, alta_potencia: bool) {
        match chip {
            Chip::R8192C | Chip::R8723A => self.gen1(bus, chip, canal, ancho40, tx, alta_potencia),
            Chip::R8188E | Chip::R8188F => {
                let g = grupo(canal);
                let gcck = if canal == 14 && chip == Chip::R8188F { 5 } else { g };
                cck_a(bus, self.cck[0][gcck]);
                let base = self.ht40[0][g];
                escribir_a(bus, base.wrapping_add_signed(self.ofdm[0][0]), self.mcs(0, 0, base, ancho40));
            }
            Chip::R8192E => {
                let g = grupo(canal);
                cck_a(bus, self.cck[0][g]);
                let base = self.ht40[0][g];
                escribir_a(bus, base.wrapping_add_signed(self.ofdm[0][0]), self.mcs(0, 0, base, ancho40));
                if tx > 1 {
                    let cck = u32::from(self.cck[1][g]);
                    m32(bus, r::TX_AGC_B_CCK1_55_MCS32, 0xffff_ff00, (cck << 8) | (cck << 16) | (cck << 24));
                    m32(bus, r::TX_AGC_B_CCK11_A_CCK2_11, 0xff, cck);
                    let base = self.ht40[1][g];
                    escribir_b(bus, base.wrapping_add_signed(self.ofdm[1][1]), self.mcs(1, 1, base, ancho40));
                }
            }
            Chip::R8723B => {
                let g = grupo(canal);
                // Este chip envía por el camino de la antena compartida (B).
                cck_a(bus, self.cck[1][g]);
                let base = self.ht40[1][g];
                escribir_a(bus, base.wrapping_add_signed(self.ofdm[1][0]), self.mcs(1, 0, base, ancho40));
            }
        }
    }

    fn mcs(&self, camino: usize, flujo: usize, base: u8, ancho40: bool) -> u8 {
        let d = if ancho40 { self.ancho40[camino][flujo] } else { self.ht20[camino][flujo] };
        base.wrapping_add_signed(d)
    }

    fn gen1(&self, bus: &dyn Bus, chip: Chip, canal: u8, ancho40: bool, tx: u8, alta_potencia: bool) {
        let g: usize = if canal < 4 {
            0
        } else if canal < 10 {
            1
        } else {
            2
        };
        let base_modelo = match (chip, alta_potencia) {
            (Chip::R8723A, _) => &BASE_8723A,
            (_, true) => &BASE_8188R,
            _ => &BASE_8192C,
        };
        let mut cck = [self.cck[0][g], self.cck[1][g]];
        let mut ofdm = [self.ht40[0][g], self.ht40[1][g]];
        let mut ofdm_base = [0u8; 2];
        let mut mcs_base = [0u8; 2];
        for c in 0..2 {
            if alta_potencia {
                cck[c] = cck[c].min(0x20);
            }
            ofdm_base[c] = ofdm[c].wrapping_add_signed(self.ofdm[c][g]);
            mcs_base[c] = ofdm[c];
            if !ancho40 {
                mcs_base[c] = mcs_base[c].wrapping_add_signed(self.ht20[c][g]);
            }
            if tx > 1 && i16::from(ofdm[c]) > i16::from(self.dos_flujos[c][g]) {
                ofdm[c] = ofdm[c].wrapping_add_signed(self.dos_flujos[c][g].wrapping_neg());
            }
            cck[c] = cck[c].min(MAXIMO);
        }
        let cuatro = |v: u8| u32::from(v) * 0x0101_0101;
        cck_a(bus, cck[0]);
        m32(bus, r::TX_AGC_B_CCK11_A_CCK2_11, 0xff, u32::from(cck[1]));
        let b1 = u32::from(cck[1]);
        m32(bus, r::TX_AGC_B_CCK1_55_MCS32, 0xffff_ff00, (b1 << 8) | (b1 << 16) | (b1 << 24));

        let (a, b) = (cuatro(ofdm_base[0]), cuatro(ofdm_base[1]));
        bus.escribir32(r::TX_AGC_A_RATE18_06, a.wrapping_add(base_modelo.a[0]));
        bus.escribir32(r::TX_AGC_B_RATE18_06, b.wrapping_add(base_modelo.b[0]));
        bus.escribir32(r::TX_AGC_A_RATE54_24, a.wrapping_add(base_modelo.a[1]));
        bus.escribir32(r::TX_AGC_B_RATE54_24, b.wrapping_add(base_modelo.b[1]));
        let (a, b) = (cuatro(mcs_base[0]), cuatro(mcs_base[1]));
        let destinos_a = [r::TX_AGC_A_MCS03_MCS00, r::TX_AGC_A_MCS07_MCS04, r::TX_AGC_A_MCS11_MCS08, r::TX_AGC_A_MCS15_MCS12];
        let destinos_b = [r::TX_AGC_B_MCS03_MCS00, r::TX_AGC_B_MCS07_MCS04, r::TX_AGC_B_MCS11_MCS08, r::TX_AGC_B_MCS15_MCS12];
        for i in 0..4 {
            bus.escribir32(destinos_a[i], a.wrapping_add(base_modelo.a[i + 2]));
            bus.escribir32(destinos_b[i], b.wrapping_add(base_modelo.b[i + 2]));
        }
        // El desequilibrio IQ de los caminos C y D sigue a la tasa más alta.
        for (registro, ultima) in [
            (r::OFDM0_XC_TX_IQ_IMBALANCE, a.wrapping_add(base_modelo.a[5])),
            (r::OFDM0_XD_TX_IQ_IMBALANCE, b.wrapping_add(base_modelo.b[5])),
        ] {
            let mut v = (ultima >> 24) as u8;
            for i in 0..3u16 {
                v = v.saturating_sub(if i != 2 { 8 } else { 6 });
                bus.escribir8(registro + i, v);
            }
        }
    }
}

/// Grupo de canales de las generaciones siguientes.
fn grupo(canal: u8) -> usize {
    match canal {
        0..=2 => 0,
        3..=5 => 1,
        6..=8 => 2,
        9..=11 => 3,
        _ => 4,
    }
}

fn cck_a(bus: &dyn Bus, cck: u8) {
    let v = u32::from(cck);
    m32(bus, r::TX_AGC_A_CCK1_MCS32, 0x0000_ff00, v << 8);
    m32(bus, r::TX_AGC_B_CCK11_A_CCK2_11, 0xffff_ff00, (v << 8) | (v << 16) | (v << 24));
}

fn escribir_a(bus: &dyn Bus, ofdm: u8, mcs: u8) {
    let v = u32::from(ofdm) * 0x0101_0101;
    bus.escribir32(r::TX_AGC_A_RATE18_06, v);
    bus.escribir32(r::TX_AGC_A_RATE54_24, v);
    let v = u32::from(mcs) * 0x0101_0101;
    for d in [r::TX_AGC_A_MCS03_MCS00, r::TX_AGC_A_MCS07_MCS04, r::TX_AGC_A_MCS11_MCS08, r::TX_AGC_A_MCS15_MCS12] {
        bus.escribir32(d, v);
    }
}

fn escribir_b(bus: &dyn Bus, ofdm: u8, mcs: u8) {
    let v = u32::from(ofdm) * 0x0101_0101;
    bus.escribir32(r::TX_AGC_B_RATE18_06, v);
    bus.escribir32(r::TX_AGC_B_RATE54_24, v);
    let v = u32::from(mcs) * 0x0101_0101;
    for d in [r::TX_AGC_B_MCS03_MCS00, r::TX_AGC_B_MCS07_MCS04, r::TX_AGC_B_MCS11_MCS08, r::TX_AGC_B_MCS15_MCS12] {
        bus.escribir32(d, v);
    }
}
