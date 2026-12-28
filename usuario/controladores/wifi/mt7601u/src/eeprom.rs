//! La configuración de fábrica del MT7601U, en su eFuse de 256 bytes.

use alloc::format;

use controlador::familias::wifi::Mac;
use controlador::modulo::Diario;
use controlador::Fallo;
use mediatek_wifi::registros::{Bus, esperar};

use crate::bus::Llave;
use crate::regs as r;

const LARGO: usize = 256;
// Posiciones.
const VERSION: usize = 0x03;
const MAC: usize = 0x04;
const NIC_CONF_1: usize = 0x36;
const CRISTAL: usize = 0x3a;
const GANANCIA_LNA: usize = 0x44;
const RSSI: usize = 0x46;
const DELTA_BW40: usize = 0x50;
const POTENCIA_CANAL: usize = 0x52;
const TSSI_PENDIENTE: usize = 0x6e;
const TSSI_GRUPOS: usize = 0x6f;
const TSSI_DESVIO: usize = 0x76;
const POTENCIA_OBJETIVO: usize = 0xd0;
const TEMPERATURA: usize = 0xd1;
const CRISTAL_COMPENSACION: usize = 0xdb;
const POTENCIA_POR_TASA: usize = 0xde;
/// El mapa de uso del eFuse (se lee «en físico»).
const MAPA_DE_USO: u32 = 0x1e0;
const LARGO_DEL_MAPA: usize = 29;

/// Potencia de una pareja de tasas, en medios dB sobre la del canal.
#[derive(Clone, Copy, Default)]
pub struct Potencia {
    pub bw20: i8,
    pub bw40: i8,
}

#[derive(Default)]
pub struct Fabrica {
    pub mac: Mac,
    /// La placa mide la potencia que sale (TSSI) y la corrige.
    pub tssi: bool,
    pub potencia_canal: [u8; 14],
    pub cristal: u8,
    pub rssi: i8,
    pub temperatura: i8,
    pub ganancia_lna: i8,
    /// CCK (2), OFDM (4) y HT (4).
    pub potencias: [Potencia; 10],
    /// Los registros de potencia por tasa, si la EEPROM los trae.
    pub registros: [Option<u32>; 5],
    pub tssi_pendiente: u8,
    pub tssi_desvio: i32,
    pub tssi_grupos: [i8; 3],
}

/// Seis bits con signo.
pub fn s6(v: u32) -> i8 {
    let v = (v & 0x3f) as i8;
    if v & 0x20 != 0 { v - 0x40 } else { v }
}

pub fn a_s6(v: i32) -> u32 {
    (v.clamp(-32, 31) as u32) & 0x3f
}

fn valido(v: u8) -> u8 {
    if v == 0xff { 0 } else { v }
}

fn leer_bloque(m: &mut Llave, direccion: u32, fisico: bool, destino: &mut [u8]) -> Result<(), Fallo> {
    let mut v = m.leer(r::EFUSE_CTRL) & !(r::EFUSE_CTRL_AIN | r::EFUSE_CTRL_MODE);
    v |= (direccion & !0xf) << 16 & r::EFUSE_CTRL_AIN;
    v |= u32::from(fisico) << 6 | r::EFUSE_CTRL_KICK;
    m.escribir(r::EFUSE_CTRL, v);
    esperar(m, "la lectura del eFuse", 1_000_000, r::EFUSE_CTRL, r::EFUSE_CTRL_KICK, 0)?;
    let v = m.leer(r::EFUSE_CTRL);
    // Un bloque sin programar.
    let vacio = v & r::EFUSE_CTRL_AOUT == r::EFUSE_CTRL_AOUT;
    for (i, c) in destino.chunks_mut(4).enumerate() {
        let w = if vacio { u32::MAX } else { m.leer(r::EFUSE_DATA_BASE + i as u32 * 4) };
        c.copy_from_slice(&w.to_le_bytes()[..c.len()]);
    }
    Ok(())
}

impl Fabrica {
    pub fn leer(m: &mut Llave, diario: &mut Diario) -> Result<Fabrica, Fallo> {
        // Un eFuse casi vacío pediría una EEPROM de archivo que no existe.
        let mut mapa = [0u8; 32];
        for (i, bloque) in mapa.chunks_mut(16).enumerate() {
            leer_bloque(m, MAPA_DE_USO + i as u32 * 16, true, bloque)?;
        }
        let mapa = &mapa[..LARGO_DEL_MAPA];
        let libres = match (mapa.iter().position(|v| *v == 0), mapa.iter().rposition(|v| *v == 0)) {
            (Some(a), Some(b)) => b - a + 1,
            _ => 1,
        };
        if LARGO_DEL_MAPA.saturating_sub(libres) < 5 {
            return Err(Fallo::no_soportado("un aparato sin datos de fábrica en su eFuse"));
        }
        let mut e = [0u8; LARGO];
        for (i, bloque) in e.chunks_mut(16).enumerate() {
            leer_bloque(m, i as u32 * 16, false, bloque)?;
        }
        if e[VERSION] > 0x0d {
            diario.avisar(format!("versión de EEPROM {:#04x}, más nueva de lo conocido", e[VERSION]));
        }

        let nic = u16::from_le_bytes([e[NIC_CONF_1], e[NIC_CONF_1 + 1]]);
        let mide = nic != 0xffff && nic & 1 << 13 != 0;
        let limpio = if nic & 0xff == 0xff { nic & 0xff00 } else { nic };
        let tssi = mide && limpio & 1 << 1 == 0;

        // El máximo que el chip admite en un canal.
        let maximo = (m.leer(r::TX_ALC_CFG_0) >> 16 & 0x3f) as u8;
        let mut potencia_canal = [0u8; 14];
        if mide {
            let mut objetivo = e[POTENCIA_OBJETIVO];
            if objetivo > maximo || objetivo == 0 {
                objetivo = 0x20;
            }
            potencia_canal = [objetivo; 14];
        } else {
            for (i, p) in potencia_canal.iter_mut().enumerate() {
                let v = valido(e[POTENCIA_CANAL + i]);
                *p = if v > maximo || v > 0x7f { 6 } else { v };
            }
        }

        let mut cristal = valido(e[CRISTAL]);
        let comp = valido(e[CRISTAL_COMPENSACION]);
        cristal = if comp & 0x80 != 0 { cristal.wrapping_sub(comp & 0x7f) } else { cristal.wrapping_add(comp) };
        let rssi = e[RSSI] as i8;

        // Diferencia de los canales de 40 MHz.
        let d = e[DELTA_BW40];
        let delta = if d != 0xff && d & 0x80 != 0 {
            let v = (d & 0x1f).min(8) as i8;
            if d & 0x40 != 0 { -v } else { v }
        } else {
            0
        };
        let mut potencias = [Potencia::default(); 10];
        let mut registros = [None; 5];
        for (i, registro) in registros.iter_mut().enumerate() {
            let o = POTENCIA_POR_TASA + i * 4;
            let w = u32::from_le_bytes([e[o], e[o + 1], e[o + 2], e[o + 3]]);
            *registro = (w != u32::MAX).then_some(w);
            // Las tres primeras palabras: CCK y OFDM, OFDM y HT, HT.
            let destinos: &[usize] = match i {
                0 => &[0, 1, 2, 3],
                1 => &[4, 5, 6, 7],
                2 => &[8, 9],
                _ => &[],
            };
            for (k, destino) in destinos.iter().enumerate() {
                let v = (w >> (k * 8)) as u8;
                if v != 0xff {
                    let bw20 = s6(u32::from(v));
                    potencias[*destino] = Potencia { bw20, bw40: bw20.saturating_add(delta) };
                }
            }
        }

        Ok(Fabrica {
            mac: core::array::from_fn(|i| e[MAC + i]),
            tssi,
            potencia_canal,
            cristal,
            rssi: if (-10..=10).contains(&rssi) { rssi } else { 0 },
            temperatura: e[TEMPERATURA] as i8,
            ganancia_lna: e[GANANCIA_LNA] as i8,
            potencias,
            registros,
            tssi_pendiente: e[TSSI_PENDIENTE],
            tssi_desvio: i32::from(e[TSSI_DESVIO]) * 1024,
            tssi_grupos: core::array::from_fn(|i| e[TSSI_GRUPOS + i] as i8),
        })
    }
}
