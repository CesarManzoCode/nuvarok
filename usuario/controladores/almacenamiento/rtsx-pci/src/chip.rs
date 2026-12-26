//! El puente del lector: registros internos, PHY, cola de órdenes, DMA y la
//! configuración PCI.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca::Aparato;
use controlador::espera;
use controlador::pci::{Capacidades as Configuracion, Coherente, Registros, capacidades};
use controlador::{Causa, Fallo};

use crate::modelos::{Ajustes, Modelo};
use crate::registros::*;

/// La cola de órdenes ocupa el principio del búfer; la tabla ADMA, el resto.
pub const BYTES_DE_COLA: usize = 1024;
pub const BYTES_DE_BUFER: usize = 4096;
/// Entradas de la tabla ADMA (8 bytes cada una).
pub const ENTRADAS_DE_TABLA: usize = (BYTES_DE_BUFER - BYTES_DE_COLA) / 8;

/// Orden de la cola que todavía no se terminó de mandar.
#[derive(Default)]
pub struct Lote {
    ordenes: Vec<u32>,
}

impl Lote {
    fn anotar(&mut self, tipo: u32, registro: u16, mascara: u8, dato: u8) {
        self.ordenes.push((tipo << 30) | (u32::from(registro & 0x3FFF) << 16) | (u32::from(mascara) << 8) | u32::from(dato));
    }

    pub fn escribir(&mut self, registro: u16, mascara: u8, dato: u8) {
        self.anotar(WRITE_REG_CMD, registro, mascara, dato);
    }

    pub fn comprobar(&mut self, registro: u16, mascara: u8, dato: u8) {
        self.anotar(CHECK_REG_CMD, registro, mascara, dato);
    }

    pub fn leer(&mut self, registro: u16) {
        self.anotar(READ_REG_CMD, registro, 0, 0);
    }
}

/// Lo que dijeron las interrupciones y falta atender.
#[derive(Default, Clone, Copy)]
pub struct Pendiente {
    pub tarjeta: bool,
    pub sobrecorriente: bool,
}

/// Cómo terminó una cola o una transferencia.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fin {
    Bien,
    Error,
    Plazo,
    Ausente,
}

/// Lo que el enlace PCIe tiene encendido (subestados de L1 y LTR).
#[derive(Default, Clone, Copy)]
pub struct Enlace {
    pub aspm_l1_1: bool,
    pub aspm_l1_2: bool,
    pub pm_l1_1: bool,
    pub pm_l1_2: bool,
    pub ltr: bool,
    /// La capacidad de PCIe y el ASPM que dejó el firmware.
    pub pcie: Option<u32>,
    pub aspm_original: u16,
}

impl Enlace {
    pub fn algun_subestado(&self) -> bool {
        self.aspm_l1_1 || self.aspm_l1_2 || self.pm_l1_1 || self.pm_l1_2
    }
}

pub struct Puente {
    pub r: Registros,
    pub aparato: Arc<Aparato>,
    pub modelo: Modelo,
    pub version: u8,
    pub ajustes: Ajustes,
    pub enlace: Enlace,
    pub bufer: Coherente,
    /// Primer acceso a un registro interno que no terminó.
    fallo: Option<String>,
    pub pendiente: Pendiente,
    pub ausente: bool,
}

// Configuración PCI.
const SUBSISTEMA: u32 = 0x2C;
/// En la capacidad PCIe: control del enlace y del aparato 2.
const PCIE_ENLACE: u32 = 0x10;
const PCIE_APARATO2: u32 = 0x28;
const PCIE_ENLACE2: u32 = 0x30;
const ENLACE_ASPM: u16 = 0x0003;
const ENLACE_CLKREQ: u16 = 0x0100;
const APARATO2_LTR: u16 = 0x0400;
/// Control 1 de los subestados de L1.
const L1SS_CONTROL1: u32 = 0x08;

impl Puente {
    pub fn nuevo(r: Registros, aparato: Arc<Aparato>, modelo: Modelo, bufer: Coherente) -> Result<Puente, Fallo> {
        let mut p = Puente {
            r,
            aparato,
            modelo,
            version: 0,
            ajustes: Ajustes::de(modelo),
            enlace: Enlace::default(),
            bufer,
            fallo: None,
            pendiente: Pendiente::default(),
            ausente: false,
        };
        p.leer_enlace()?;
        Ok(p)
    }

    pub fn config(&self) -> Configuracion<'_> {
        Configuracion::de(&self.aparato)
    }

    /// Lee un registro de configuración; 0xFFFFFFFF si no se puede.
    pub fn config32(&self, d: u32) -> u32 {
        self.config().leer32(d).unwrap_or(u32::MAX)
    }

    pub fn config8(&self, d: u32) -> u8 {
        self.config().leer8(d).unwrap_or(0xFF)
    }

    pub fn config_poner8(&mut self, d: u32, v: u8) {
        if let Err(f) = self.config().escribir8(d, v) {
            self.anotar_fallo(f.texto);
        }
    }

    pub fn config_poner32(&mut self, d: u32, v: u32) {
        if let Err(f) = self.config().escribir32(d, v) {
            self.anotar_fallo(f.texto);
        }
    }

    pub fn subsistema(&self) -> (u16, u16) {
        let v = self.config32(SUBSISTEMA);
        (v as u16, (v >> 16) as u16)
    }

    fn leer_enlace(&mut self) -> Result<(), Fallo> {
        let c = Configuracion::de(&self.aparato);
        let mut e = Enlace::default();
        if let Some(p) = c.buscar(capacidades::id::PCIE)? {
            e.pcie = Some(p);
            e.aspm_original = c.leer16(p + PCIE_ENLACE)? & ENLACE_ASPM;
            if let Some(l1) = c.buscar_extendida(capacidades::extendida::L1SS)? {
                let v = c.leer32(l1 + L1SS_CONTROL1)?;
                e.pm_l1_2 = v & 1 != 0;
                e.pm_l1_1 = v & 2 != 0;
                e.aspm_l1_2 = v & 4 != 0;
                e.aspm_l1_1 = v & 8 != 0;
                e.ltr = c.leer16(p + PCIE_APARATO2)? & APARATO2_LTR != 0;
            }
        }
        self.enlace = e;
        Ok(())
    }

    /// Bits de control del enlace: `quitar` y luego `poner`.
    fn cambiar_enlace(&mut self, quitar: u16, poner: u16) {
        let Some(p) = self.enlace.pcie else {
            return;
        };
        let c = Configuracion::de(&self.aparato);
        let r = c.leer16(p + PCIE_ENLACE).and_then(|v| c.escribir16(p + PCIE_ENLACE, (v & !quitar) | poner));
        if let Err(f) = r {
            self.anotar_fallo(f.texto);
        }
    }

    pub fn pedir_clkreq(&mut self) {
        self.cambiar_enlace(0, ENLACE_CLKREQ);
    }

    /// Deja el ASPM como lo puso el firmware (en reposo) o apagado (con trabajo).
    pub fn aspm(&mut self, si: bool) {
        let v = if si { self.enlace.aspm_original } else { 0 };
        self.cambiar_enlace(ENLACE_ASPM, v);
    }

    /// Velocidad objetivo del enlace (RTS5264 al pasar a SD Express).
    pub fn velocidad_objetivo(&mut self, gen2: bool) {
        let Some(p) = self.enlace.pcie else {
            return;
        };
        let c = Configuracion::de(&self.aparato);
        let v = if gen2 { 2 } else { 1 };
        let r = c.leer16(p + PCIE_ENLACE2).and_then(|x| c.escribir16(p + PCIE_ENLACE2, (x & !0xF) | v));
        if let Err(f) = r {
            self.anotar_fallo(f.texto);
        }
    }

    pub fn anotar_fallo(&mut self, texto: String) {
        if self.fallo.is_none() {
            self.fallo = Some(texto);
        }
    }

    /// El fallo pendiente, si algún acceso desde la última vez no terminó.
    pub fn comprobar(&mut self, que: &str) -> Result<(), Fallo> {
        match self.fallo.take() {
            None => Ok(()),
            Some(t) if self.ausente => Err(Fallo::nuevo(Causa::Ausente, format!("{}: {}", que, t))),
            Some(t) => Err(Fallo::protocolo(format!("{}: {}", que, t))),
        }
    }

    // ---- registros internos y PHY --------------------------------------------

    fn acceso(&mut self, orden: u32, registro: u16) -> u8 {
        if self.ausente {
            return 0;
        }
        self.r.escribir32(RTSX_HAIMR, orden);
        let mut v = 0;
        let listo = espera::hasta(10_000, || {
            v = self.r.leer32(RTSX_HAIMR);
            v & HAIMR_TRANS_END == 0 || v == u32::MAX
        });
        if v == u32::MAX {
            self.ausente = true;
            self.anotar_fallo(format!("el lector no responde (registro {:#06x})", registro));
            return 0;
        }
        if !listo {
            self.anotar_fallo(format!("el registro interno {:#06x} no contesta", registro));
        }
        v as u8
    }

    pub fn leer(&mut self, registro: u16) -> u8 {
        let orden = HAIMR_READ_START | (u32::from(registro & 0x3FFF) << 16);
        self.acceso(orden, registro)
    }

    /// Escribe los bits de `mascara` del registro interno.
    pub fn poner(&mut self, registro: u16, mascara: u8, dato: u8) {
        let orden = HAIMR_WRITE_START | (u32::from(registro & 0x3FFF) << 16) | (u32::from(mascara) << 8) | u32::from(dato);
        self.acceso(orden, registro);
    }

    fn phy_dir(&self, direccion: u8) -> u8 {
        // El RTS524A corre las direcciones altas del PHY.
        if self.modelo == Modelo::R524a && direccion & 0x80 != 0 {
            (direccion & 0x7F) | 0x40
        } else {
            direccion
        }
    }

    fn phy_listo(&mut self) {
        let listo = espera::hasta(100_000, || self.leer(PHYRWCTL) & 0x80 == 0 || self.ausente);
        if !listo {
            self.anotar_fallo(String::from("el PHY no contesta"));
        }
    }

    pub fn phy_poner(&mut self, direccion: u8, valor: u16) {
        let d = self.phy_dir(direccion);
        self.poner(PHYDATA0, 0xFF, valor as u8);
        self.poner(PHYDATA1, 0xFF, (valor >> 8) as u8);
        self.poner(PHYADDR, 0xFF, d);
        self.poner(PHYRWCTL, 0xFF, 0x81);
        self.phy_listo();
    }

    pub fn phy_leer(&mut self, direccion: u8) -> u16 {
        let d = self.phy_dir(direccion);
        self.poner(PHYADDR, 0xFF, d);
        self.poner(PHYRWCTL, 0xFF, 0x80);
        self.phy_listo();
        u16::from(self.leer(PHYDATA0)) | u16::from(self.leer(PHYDATA1)) << 8
    }

    /// `(viejo & mascara) | agregar`.
    pub fn phy_cambiar(&mut self, direccion: u8, mascara: u16, agregar: u16) {
        let v = self.phy_leer(direccion);
        self.phy_poner(direccion, (v & mascara) | agregar);
    }

    // ---- cola, DMA e interrupciones --------------------------------------------

    /// Las interrupciones que el lector puede levantar.
    pub fn habilitar_avisos(&mut self) {
        let mut v = TRANS_OK_INT | TRANS_FAIL_INT | SD_INT;
        if self.ajustes.ocp {
            v |= SD_OC_INT;
        }
        if self.modelo == Modelo::R5264 {
            v |= SD_OVP_INT;
        }
        self.r.escribir32(RTSX_BIER, v);
    }

    /// Lee y baja los avisos pendientes; anota los de tarjeta y sobrecorriente.
    pub fn avisos(&mut self) -> u32 {
        let v = self.r.leer32(RTSX_BIPR);
        if v == u32::MAX {
            self.ausente = true;
            self.pendiente.tarjeta = true;
            return v;
        }
        let bajar = v & (TRANS_OK_INT | TRANS_FAIL_INT | SD_INT | SD_OC_INT | SD_OVP_INT);
        if bajar != 0 {
            self.r.escribir32(RTSX_BIPR, bajar);
        }
        if v & SD_INT != 0 {
            self.pendiente.tarjeta = true;
        }
        if v & SD_OC_INT != 0 && self.ajustes.ocp || v & SD_OVP_INT != 0 && self.modelo == Modelo::R5264 {
            self.pendiente.sobrecorriente = true;
        }
        v
    }

    /// Manda la cola sin esperar.
    pub fn lanzar(&mut self, lote: &Lote) -> Result<(), Fallo> {
        let n = lote.ordenes.len();
        if n * 4 > BYTES_DE_COLA {
            return Err(Fallo::protocolo("la cola del lector no da para tantas órdenes"));
        }
        self.bufer.poner_cero(0, BYTES_DE_COLA);
        for (i, o) in lote.ordenes.iter().enumerate() {
            self.bufer.escribir::<u32>(i * 4, *o);
        }
        controlador::pci::dma::publicar();
        // Avisos viejos de una cola anterior.
        self.avisos();
        self.r.escribir32(RTSX_HCBAR, self.bufer.bus() as u32);
        // Disparo y respuesta automática.
        self.r.escribir32(RTSX_HCBCTLR, 0x8000_0000 | 0x4000_0000 | (n as u32 * 4));
        Ok(())
    }

    /// Espera el aviso de fin de la cola o del DMA.
    pub fn esperar_fin(&mut self, plazo_ms: u32) -> Fin {
        let mut visto = 0;
        espera::hasta(u64::from(plazo_ms) * 1000, || {
            visto = self.r.leer32(RTSX_BIPR);
            visto & (TRANS_OK_INT | TRANS_FAIL_INT) != 0 || visto == u32::MAX
        });
        let v = self.avisos();
        if v == u32::MAX || visto == u32::MAX {
            return Fin::Ausente;
        }
        let v = v | visto;
        if v & TRANS_FAIL_INT != 0 {
            Fin::Error
        } else if v & TRANS_OK_INT != 0 {
            Fin::Bien
        } else {
            Fin::Plazo
        }
    }

    /// Manda la cola y espera; si falla, frena el lector.
    pub fn mandar(&mut self, lote: &Lote, plazo_ms: u32) -> Fin {
        if let Err(f) = self.lanzar(lote) {
            self.anotar_fallo(f.texto);
            return Fin::Error;
        }
        let fin = self.esperar_fin(plazo_ms);
        if fin != Fin::Bien {
            self.frenar();
        }
        fin
    }

    /// Los resultados de la cola: un byte por cada lectura o comprobación.
    pub fn resultados(&self, destino: &mut [u8]) {
        controlador::pci::dma::recoger();
        let n = destino.len().min(BYTES_DE_COLA);
        self.bufer.copiar_de(0, &mut destino[..n]);
    }

    /// Arranca el DMA por la tabla ADMA. `entradas` son `(dirección, largo)`.
    pub fn lanzar_dma(&mut self, entradas: &[(u32, u32)], leer: bool) -> Result<(), Fallo> {
        if entradas.is_empty() || entradas.len() > ENTRADAS_DE_TABLA {
            return Err(Fallo::protocolo(format!("{} tramos no caben en la tabla ADMA", entradas.len())));
        }
        // El RTS5261 y el RTS5228 ponen el largo en otro sitio.
        let largo_corto = matches!(self.modelo, Modelo::R5261 | Modelo::R5228);
        for (i, (direccion, largo)) in entradas.iter().enumerate() {
            let mut opcion = RTSX_SG_VALID | RTSX_SG_TRANS_DATA;
            if i + 1 == entradas.len() {
                opcion |= RTSX_SG_END;
            }
            let l = u64::from(*largo);
            let campo = if largo_corto { ((l & 0xFFFF) << 16) | ((l >> 16) << 6) } else { l << 12 };
            self.bufer.escribir::<u64>(BYTES_DE_COLA + i * 8, (u64::from(*direccion) << 32) | campo | opcion);
        }
        controlador::pci::dma::publicar();
        self.r.escribir32(RTSX_HDBAR, self.bufer.bus_en(BYTES_DE_COLA) as u32);
        // Sentido: 1 del aparato a la memoria.
        let sentido = u32::from(leer) << 29;
        self.r.escribir32(RTSX_HDBCTLR, sentido | TRIG_DMA | ADMA_MODE);
        Ok(())
    }

    /// Frena la cola y el DMA tras un fallo.
    pub fn frenar(&mut self) {
        self.r.escribir32(RTSX_HCBCTLR, STOP_CMD);
        self.r.escribir32(RTSX_HDBCTLR, STOP_DMA);
        match self.modelo {
            Modelo::R5260 | Modelo::R5261 | Modelo::R5228 => {
                let v = RTS5260_DMA_RST | RTS5260_ADMA3_RST;
                self.poner(RTS5260_DMA_RST_CTL_0, v, v);
            }
            _ => self.poner(DMACTL, DMA_RST, DMA_RST),
        }
        self.poner(RBCTL, RB_FLUSH, RB_FLUSH);
        self.avisos();
    }
}
