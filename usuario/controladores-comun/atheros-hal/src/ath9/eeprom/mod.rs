//! La EEPROM de un Atheros, en sus cuatro formas: la de AR5416/9160/9280, la de
//! AR9285/9271 (4k), la de AR9287 y la comprimida de AR9300 en adelante. De
//! ella salen la dirección, las cadenas, las ganancias, los ajustes de la placa
//! y la potencia de cada tasa.

pub mod mapa;

mod ar9300;
mod comun;
mod potencia;
mod potencia_4k;
mod potencia_9287;
mod potencia_9300;
mod potencia_def;

use alloc::format;
use alloc::vec::Vec;

use controlador::{Causa, Fallo};

use super::regs::r;
use super::version::Version;
use crate::acceso::Regs;
use crate::canal::CanalAth;

pub const MODO_A: u8 = 0x01;
pub const MODO_G: u8 = 0x02;

const MAGIA: u16 = 0xa55a;

/// Lo que se usa fuera de este módulo.
#[derive(Clone, Copy, Debug, Default)]
pub struct Datos {
    /// `MODO_A` y `MODO_G`.
    pub modos: u8,
    /// Máscaras de cadenas.
    pub tx: u8,
    pub rx: u8,
    pub mac: [u8; 6],
    /// Revisión menor de la estructura.
    pub revision: u16,
    /// Dominio regulatorio grabado.
    pub dominio: u16,
    /// Si el interruptor de radio está en un GPIO, cuál y con qué polaridad.
    pub rf_silencio: u16,
    pub reloj_rapido: bool,
    pub reloj_pwd: bool,
    pub lazo_abierto: bool,
    pub fraccion_5g: bool,
    pub ganancia_tx: u8,
    pub ganancia_rx: u8,
    /// Ganancia de la antena en medios dB, en 2,4 y en 5 GHz.
    pub antena: [u8; 2],
    /// Umbral del ruido de fondo, en 2,4 y en 5 GHz.
    pub umbral_ruido: [i8; 2],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tipo {
    Ninguna,
    Def,
    Cuatro,
    Ar9287,
    Ar9300,
}

pub struct Eeprom {
    tipo: Tipo,
    octetos: Vec<u8>,
    /// La EEPROM declara sus campos de varios octetos en orden grande.
    grande: bool,
    d: Datos,
}

impl Eeprom {
    pub fn ninguna() -> Eeprom {
        Eeprom { tipo: Tipo::Ninguna, octetos: Vec::new(), grande: false, d: Datos::default() }
    }

    pub fn leer(r: &mut Regs, v: &Version, usb: bool) -> Result<Eeprom, Fallo> {
        if v.es_9003() {
            return ar9300::leer(r, v);
        }
        let (tipo, inicio, largo, nombre) = if v.es_9287() {
            // Por USB (AR7010 con AR9287) la estructura empieza en otra palabra.
            (Tipo::Ar9287, if usb { 256 } else { 128 }, mapa::ar9287::TAM, "AR9287")
        } else if v.es_9285() || v.es_9271() {
            (Tipo::Cuatro, 64, mapa::cuatro_k::TAM, "4k")
        } else {
            (Tipo::Def, 256, mapa::def::TAM, "AR5416")
        };
        let magia = palabra(r, v, 0)?;
        let cambiar = magia == MAGIA.swap_bytes();
        if magia != MAGIA && !cambiar {
            return Err(Fallo::protocolo(format!("EEPROM: la marca es {:#06x} y no {:#06x}", magia, MAGIA)));
        }
        let mut octetos = Vec::with_capacity(largo + 1);
        for i in 0..(largo / 2) as u32 {
            let p = palabra(r, v, inicio + i)?;
            let p = if cambiar { p.swap_bytes() } else { p };
            octetos.extend_from_slice(&p.to_le_bytes());
        }
        octetos.resize(largo, 0);
        let mut e = Eeprom { tipo, octetos, grande: false, d: Datos::default() };
        // Las tres formas empiezan igual: largo, suma, versión, modos y orden.
        e.grande = e.u8(mapa::base_def::EEP_MISC) & 1 != 0;
        let declarado = usize::from(e.u16(mapa::base_def::LENGTH)) / 2;
        let suma = e
            .octetos
            .chunks_exact(2)
            .take(declarado.min(largo / 2))
            .fold(0u16, |s, p| s ^ u16::from_le_bytes([p[0], p[1]]));
        if suma != 0xffff {
            return Err(Fallo::protocolo(format!("EEPROM {}: la suma de comprobación da {:#06x}", nombre, suma)));
        }
        let version = e.u16(mapa::base_def::VERSION);
        if version >> 12 != 0xe || version & 0xfff < 1 {
            return Err(Fallo::protocolo(format!("EEPROM {}: versión {:#06x} desconocida", nombre, version)));
        }
        e.d = e.datos_clasicos(usb);
        Ok(e)
    }

    fn datos_clasicos(&self, usb: bool) -> Datos {
        use mapa::base_def as b;
        let revision = self.u16(b::VERSION) & 0xfff;
        let mut d = Datos {
            modos: self.u8(b::OP_CAP_FLAGS),
            tx: self.u8(b::TX_MASK),
            rx: self.u8(b::RX_MASK),
            revision,
            dominio: self.u16(b::REG_DMN),
            rf_silencio: self.u16(b::RF_SILENT),
            ..Datos::default()
        };
        d.mac.copy_from_slice(self.trozo(b::MAC_ADDR, 6).unwrap_or(&[0; 6]));
        match self.tipo {
            Tipo::Def => {
                // La primera cabecera modal es la de 5 GHz.
                let cinco = mapa::def::MODAL_HEADER;
                let dos = cinco + mapa::modal_def::TAM;
                use mapa::modal_def as m;
                d.reloj_rapido = self.u8(b::FAST_CLK5G) != 0;
                d.reloj_pwd = self.u8(b::PWDCLKIND) != 0;
                d.lazo_abierto = revision >= 19 && self.u8(b::OPEN_LOOP_PWR_CNTL) != 0;
                d.fraccion_5g = revision >= 22 && self.u8(b::FRAC_N_5G) != 0;
                d.ganancia_tx = self.u8(b::TX_GAIN_TYPE);
                d.ganancia_rx = self.u8(b::RX_GAIN_TYPE);
                for (i, modal) in [dos, cinco].into_iter().enumerate() {
                    d.antena[i] = (0..3).map(|c| self.u8(modal + m::ANTENNA_GAIN_CH + c)).max().unwrap_or(0);
                    d.umbral_ruido[i] = self.u8(modal + m::NOISE_FLOOR_THRESH_CH) as i8;
                }
            }
            Tipo::Cuatro => {
                let modal = mapa::cuatro_k::MODAL_HEADER;
                use mapa::modal_4k as m;
                d.ganancia_tx = self.u8(mapa::base_4k::TX_GAIN_TYPE);
                d.antena = [self.u8(modal + m::ANTENNA_GAIN_CH), 0];
                d.umbral_ruido = [self.u8(modal + m::NOISE_FLOOR_THRESH_CH) as i8, 0];
                // Un AR9271 por USB no tiene 5 GHz.
                if usb {
                    d.modos &= !MODO_A;
                }
            }
            Tipo::Ar9287 => {
                let modal = mapa::ar9287::MODAL_HEADER;
                use mapa::modal_9287 as m;
                d.lazo_abierto = self.u8(mapa::base_9287::OPEN_LOOP_PWR_CNTL) != 0;
                d.antena[0] = self.u8(modal + m::ANTENNA_GAIN_CH).max(self.u8(modal + m::ANTENNA_GAIN_CH + 1));
                d.umbral_ruido = [self.u8(modal + m::NOISE_FLOOR_THRESH_CH) as i8, 0];
            }
            Tipo::Ar9300 | Tipo::Ninguna => {}
        }
        d
    }

    pub fn datos(&self) -> &Datos {
        &self.d
    }

    /// Un octeto; 0 fuera de la estructura.
    /// Dónde está la lista de frecuencias espurias de la banda y cuánto ocupa
    /// cada una.
    pub(crate) fn sitio_de_espurias(&self, dos_ghz: bool) -> Option<(usize, usize)> {
        use mapa::{ar9287, ar9300, cuatro_k, def, espurio, modal_4k, modal_9287, modal_9300, modal_def};
        Some(match self.tipo {
            Tipo::Def => {
                let banda = if dos_ghz { modal_def::TAM } else { 0 };
                (def::MODAL_HEADER + banda + modal_def::SPUR_CHANS, espurio::TAM)
            }
            Tipo::Cuatro => (cuatro_k::MODAL_HEADER + modal_4k::SPUR_CHANS, espurio::TAM),
            Tipo::Ar9287 => (ar9287::MODAL_HEADER + modal_9287::SPUR_CHANS, espurio::TAM),
            Tipo::Ar9300 => {
                let modal = if dos_ghz { ar9300::MODAL_HEADER2_G } else { ar9300::MODAL_HEADER5_G };
                (modal + modal_9300::SPUR_CHANS, 1)
            }
            Tipo::Ninguna => return None,
        })
    }

    /// Si la tarjeta describe diversidad de LNA combinada por programa.
    pub(crate) fn combina_lnas(&self, es_9285: bool, es_suelta_9003: bool, es_9565: bool) -> bool {
        use mapa::{ar9300, cuatro_k, extension_1, modal_4k};
        match self.tipo {
            Tipo::Cuatro if es_9285 => {
                let modal = cuatro_k::MODAL_HEADER;
                let control = self.u8(modal + modal_4k::ANTDIV_CTL1) >> 4;
                self.u8(modal + modal_4k::VERSION) >= 3 && control & 0x9 == 0x9
            }
            // El QCA9565 no la lee de la memoria: siempre la describe.
            Tipo::Ar9300 if es_suelta_9003 => {
                es_9565 || self.u8(ar9300::BASE_EXT1 + extension_1::ANT_DIV_CONTROL) >> 6 == 0x3
            }
            _ => false,
        }
    }

    pub(crate) fn u8(&self, donde: usize) -> u8 {
        self.octetos.get(donde).copied().unwrap_or(0)
    }

    pub(crate) fn i8(&self, donde: usize) -> i8 {
        self.u8(donde) as i8
    }

    pub(crate) fn u16(&self, donde: usize) -> u16 {
        let p = [self.u8(donde), self.u8(donde + 1)];
        if self.grande { u16::from_be_bytes(p) } else { u16::from_le_bytes(p) }
    }

    pub(crate) fn u32(&self, donde: usize) -> u32 {
        let p = [self.u8(donde), self.u8(donde + 1), self.u8(donde + 2), self.u8(donde + 3)];
        if self.grande { u32::from_be_bytes(p) } else { u32::from_le_bytes(p) }
    }

    pub(crate) fn trozo(&self, donde: usize, largo: usize) -> Option<&[u8]> {
        self.octetos.get(donde..donde.checked_add(largo)?)
    }

    /// Los sesgos de salida (`ob`, `db`) de la radio externa de AR5416/9160.
    pub fn sesgo_salida(&self, canal: CanalAth) -> Option<(u32, u32)> {
        if self.tipo != Tipo::Def || self.d.revision < 2 {
            return None;
        }
        let modal = mapa::def::MODAL_HEADER + if canal.es_5g() { 0 } else { mapa::modal_def::TAM };
        Some((u32::from(self.u8(modal + mapa::modal_def::OB)), u32::from(self.u8(modal + mapa::modal_def::DB))))
    }
}

/// Una palabra de la EEPROM por los registros (igual por PCI que por USB).
fn palabra(r: &mut Regs, v: &Version, indice: u32) -> Result<u16, Fallo> {
    if indice >= 0x800 {
        return Err(Fallo::nuevo(Causa::Argumento, format!("EEPROM: la palabra {:#x} queda fuera", indice)));
    }
    // La lectura de la ventana lanza el acceso; el dato aparece en el estado.
    r.leer(0x2000 + (indice << 2));
    let estado = if v.es_9003() { r::AR_EEPROM_STATUS_DATA_9300 } else { r::AR_EEPROM_STATUS_DATA };
    r.esperar(
        "lectura de la EEPROM",
        estado,
        r::AR_EEPROM_STATUS_DATA_BUSY | r::AR_EEPROM_STATUS_DATA_PROT_ACCESS,
        0,
        100_000,
    )?;
    Ok(r.campo(estado, r::AR_EEPROM_STATUS_DATA_VAL) as u16)
}
