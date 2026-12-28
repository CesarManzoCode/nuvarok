//! AR5416 a QCA9565 y AR9271: lo que comparten `ath9k` (PCI) y `ath9k-htc`
//! (USB). El que lo usa mueve las tramas; aquí está el chip.
//!
//! - `chip`: energía, reinicio, PLL, cambio de canal y tiempos.
//! - `ini`: las tablas iniciales de cada revisión.
//! - `phy`, `phy9003`: el canal en la banda base y la radio de cada familia.
//! - `eeprom`: las cuatro formas de EEPROM, sus ajustes de placa y la potencia.
//! - `calib`: ruido de fondo y calibraciones.
//! - `gpio`: las patas de la placa y el interruptor de radio.
//! - `mac`: colas, interrupciones, filtro, balizas y reloj.
//! - `desc`: descriptores de envío y recepción.
//! - `ani`: la defensa contra interferencias.
//! - `comun`: capacidades, claves, filtro y potencia como los ve el servicio.

pub mod ani;
pub mod calib;
pub mod chip;
pub mod comun;
pub mod desc;
pub mod diversidad;
pub mod eeprom;
mod espurias;
pub mod gpio;
pub mod ini;
pub mod mac;
pub mod phy;
pub mod phy9003;
pub mod regs;
pub mod txiq;
pub mod version;

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::{Causa, Fallo};

use crate::acceso::Regs;
use crate::canal::CanalAth;
pub use eeprom::Eeprom;
use regs::r;
pub use version::Version;

/// Lo que sabe hacer la tarjeta, sacado del chip y de su EEPROM.
#[derive(Clone, Copy, Debug, Default)]
pub struct Capacidades {
    pub g2: bool,
    pub g5: bool,
    /// Máscaras de cadenas de envío y recepción.
    pub tx: u8,
    pub rx: u8,
    pub ht: bool,
    /// GI corto en 20 MHz (AR9287 1.1 en adelante).
    pub gi_corto_20: bool,
    /// El MAC usa 44 MHz en 5 GHz (AR9280 2.0 en adelante con esa opción).
    pub reloj_rapido: bool,
    /// Máximo de bytes de un agregado protegido con un solo RTS.
    pub limite_rts: u32,
    pub ldpc: bool,
}

impl Capacidades {
    pub fn flujos_tx(&self) -> u8 {
        self.tx.count_ones() as u8
    }
    pub fn flujos_rx(&self) -> u8 {
        self.rx.count_ones() as u8
    }
}

/// Modo en el que queda el MAC.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ModoMac {
    #[default]
    Estacion,
    PuntoAcceso,
    Monitor,
}

pub struct Ath9 {
    pub r: Regs,
    pub v: Version,
    pub usb: bool,
    /// Identificador PCI del aparato; 0 por USB.
    pub devid: u16,
    pub caps: Capacidades,
    pub mac: [u8; 6],
    pub eep: Eeprom,
    pub(crate) ini: ini::Seleccion,
    /// Lo que se le pone a `AR_WA` al despertar (AR9003).
    pub(crate) wa: u32,
    pub(crate) sta_id1: u32,
    pub(crate) nivel_disparo_tx: u32,
    pub(crate) misc: u32,
    pub canal: Option<CanalAth>,
    pub(crate) energia: chip::Energia,
    pub(crate) dormido_del_todo: bool,
    pub modo: ModoMac,
    pub bssid: [u8; 6],
    pub aid: u16,
    pub mascara_bssid: [u8; 6],
    pub ranura: u32,
    /// 0 ninguna, 1 FCC, 2 ETSI, 3 Japón.
    pub radar_region: u8,
    /// Lo más que se deja transmitir en el canal, en medios dBm.
    pub limite_potencia: u8,
    /// La potencia que quedó puesta, en medios dBm.
    pub potencia_puesta: u8,
    pub(crate) imr: u32,
    pub(crate) colas: mac::Colas,
    pub(crate) calibracion: calib::Estado,
    pub ani: ani::Estado,
    pub(crate) diversidad: diversidad::Diversidad,
    pub notas: Vec<String>,
}

impl Ath9 {
    /// Identifica el chip, lo enciende y lee su EEPROM.
    pub fn nuevo(mut regs: Regs, usb: bool, devid: u16) -> Result<Ath9, Fallo> {
        let srev = regs.leer(r::AR_SREV);
        regs.comprobar()?;
        if srev == u32::MAX {
            return Err(Fallo::nuevo(Causa::Ausente, format!("AR_SREV leyó {:#010x}: el chip no contesta", srev)));
        }
        let v = Version::de_srev(srev);
        if !v.conocido() {
            return Err(Fallo::nuevo(
                Causa::NoSoportado,
                format!("chip Atheros desconocido: AR_SREV={:#010x}, versión {:#x} revisión {}", srev, v.mac, v.rev),
            ));
        }
        let mut ah = Ath9 {
            r: regs,
            v,
            usb,
            devid,
            caps: Capacidades::default(),
            mac: [0; 6],
            eep: Eeprom::ninguna(),
            ini: ini::Seleccion::de(&v),
            wa: 0,
            // CRPT_MIC_ENABLE y MCAST_KSRCH.
            sta_id1: r::AR_STA_ID1_CRPT_MIC_ENABLE | r::AR_STA_ID1_MCAST_KSRCH,
            // Umbral de la FIFO antes de empezar a transmitir: 512 bytes (256 en
            // AR9285 y AR9271).
            nivel_disparo_tx: if v.es_9285() || v.es_9271() { 4 } else { 8 },
            // Las dos claves MIC de TKIP en la misma entrada de la caché.
            misc: r::AR_PCU_MIC_NEW_LOC_ENA | if v.es_9003() { r::AR_PCU_ALWAYS_PERFORM_KEYSEARCH } else { 0 },
            canal: None,
            energia: chip::Energia::Desconocida,
            dormido_del_todo: false,
            modo: ModoMac::Estacion,
            bssid: [0; 6],
            aid: 0,
            mascara_bssid: [0xff; 6],
            ranura: 9,
            radar_region: 0,
            limite_potencia: 63,
            potencia_puesta: 0,
            imr: 0,
            colas: mac::Colas::default(),
            calibracion: calib::Estado::default(),
            ani: ani::Estado::default(),
            diversidad: diversidad::Diversidad::default(),
            notas: Vec::new(),
        };
        ah.iniciar_hardware()?;
        Ok(ah)
    }

    fn iniciar_hardware(&mut self) -> Result<(), Fallo> {
        if self.v.es_9003() {
            self.wa = self.r.leer(r::AR_WA) | r::AR_WA_D3_L1_DISABLE | r::AR_WA_ASPM_TIMER_BASED_DISABLE;
        }
        self.reinicio_encendido()?;
        if self.v.es_9565() {
            self.wa |= 1 << 22;
            self.r.escribir(r::AR_WA, self.wa);
        }
        self.despertar()?;
        if self.v.es_9271() {
            self.v.pcie = false;
        }
        if !self.v.pcie && self.v.es_5416() {
            self.apagar_pcie();
        }
        if !self.usb {
            self.probar_registros()?;
        }
        self.eep = Eeprom::leer(&mut self.r, &self.v, self.usb)?;
        self.fijar_capacidades()?;
        // Las ganancias de las tablas iniciales las elige la EEPROM.
        let synth9 = if self.v.es_9285() { self.r.leer(r::AR_AN_SYNTH9) } else { 0 };
        self.ini.elegir_ganancias(&self.v, self.eep.datos(), synth9);
        self.preparar_interruptor();
        self.r.comprobar()
    }

    /// Escribe patrones en un registro sin efectos y los relee: si el bus
    /// corrompe accesos se sabe antes de nada.
    fn probar_registros(&mut self) -> Result<(), Fallo> {
        let registros: &[u32] = if self.v.es_9003() { &[r::AR_STA_ID0] } else { &[r::AR_STA_ID0, 0x9800 + (8 << 2)] };
        for &reg in registros {
            let antes = self.r.leer(reg);
            for patron in [0x5555_5555u32, 0xaaaa_aaaa, 0x6666_6666, 0x9999_9999, 0x00ff_00ff] {
                self.r.escribir(reg, patron);
                let leido = self.r.leer(reg);
                if leido != patron {
                    return Err(Fallo::protocolo(format!(
                        "prueba de registros: en {:#06x} se escribió {:#010x} y se leyó {:#010x}",
                        reg, patron, leido
                    )));
                }
            }
            self.r.escribir(reg, antes);
        }
        self.r.pausa_us(100);
        Ok(())
    }

    fn fijar_capacidades(&mut self) -> Result<(), Fallo> {
        let d = *self.eep.datos();
        let v = self.v;
        let c = &mut self.caps;
        c.g5 = d.modos & eeprom::MODO_A != 0;
        c.g2 = d.modos & eeprom::MODO_G != 0;
        if !c.g2 && !c.g5 {
            return Err(Fallo::protocolo(format!("la EEPROM no habilita ninguna banda (modos {:#04x})", d.modos)));
        }
        let del_chip: u8 = if v.es_9485() || v.es_9285() || v.es_9565() || v.es_9271() {
            1
        } else if !v.desde_9280() {
            7
        } else if !v.es_9003() || v.es_9462() {
            3
        } else {
            7
        };
        let recortar = |m: u8| if m & del_chip == 0 { 1 } else { m & del_chip };
        c.tx = recortar(d.tx);
        // La CB71 (AR5416 PCI solo de 2,4 GHz) dice en el GPIO 0 cuántas cadenas tiene.
        let rx = if v.es_5416() && !c.g5 && self.r.leer(r::AR_GPIO_IN_OUT) & (1 << 14) != 0 { 0x5 } else { d.rx };
        c.rx = recortar(rx);
        // El AR2427 (0x002c) es un AR9285 sin 802.11n.
        c.ht = self.devid != 0x002c;
        c.gi_corto_20 = v.es_9271() || (v.mac >= version::V9287);
        c.reloj_rapido = v.es_9003() || (v.es_9280() && d.reloj_rapido);
        c.limite_rts = if v.mac >= version::V9160 { 65535 } else { 8 * 1024 };
        c.ldpc = v.es_9003();
        self.mac = d.mac;
        if self.mac == [0; 6] || self.mac == [0xff; 6] || self.mac[0] & 1 != 0 {
            return Err(Fallo::protocolo(format!("la EEPROM trae una dirección MAC no válida: {:02x?}", self.mac)));
        }
        Ok(())
    }

    pub fn nombre(&self) -> String {
        format!("{} rev {} ({}x{})", self.v.nombre(), self.v.rev, self.caps.flujos_tx(), self.caps.flujos_rx())
    }

    pub(crate) fn anotar(&mut self, texto: String) {
        if self.notas.len() < 64 {
            self.notas.push(texto);
        }
    }
}
