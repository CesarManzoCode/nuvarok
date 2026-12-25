//! El espacio de configuración de un aparato PCI y sus capacidades.

use alloc::format;

use biblioteca::Aparato;

use crate::espera;
use crate::fallo::{Con, Fallo};

/// Identificadores de la lista de capacidades (PCI Code and ID Assignment).
pub mod id {
    pub const ENERGIA: u8 = 0x01;
    pub const VPD: u8 = 0x03;
    pub const MSI: u8 = 0x05;
    pub const FABRICANTE: u8 = 0x09;
    pub const PCIE: u8 = 0x10;
    pub const MSIX: u8 = 0x11;
}

/// Identificadores de las capacidades extendidas de PCIe.
pub mod extendida {
    pub const AER: u16 = 0x0001;
    pub const NUMERO_SERIE: u16 = 0x0003;
    pub const SRIOV: u16 = 0x0010;
    pub const BAR_REDIMENSIONABLE: u16 = 0x0015;
    pub const LTR: u16 = 0x0018;
    pub const L1SS: u16 = 0x001e;
}

const ESTADO: u32 = 0x06;
const ESTADO_CON_LISTA: u16 = 1 << 4;
const PUNTERO: u32 = 0x34;
const PRIMERA_EXTENDIDA: u32 = 0x100;
/// En la capacidad de PCIe: control del aparato y sus bits.
const PCIE_CONTROL: u32 = 0x08;
const PCIE_ESTADO: u32 = 0x0a;
const PCIE_ESTADO_PENDIENTES: u16 = 1 << 5;
/// En la capacidad de energía: control y estado, con el estado D en los bits 0-1.
const ENERGIA_CONTROL: u32 = 0x04;

/// Las capacidades de un aparato.
pub struct Capacidades<'a> {
    aparato: &'a Aparato,
}

impl<'a> Capacidades<'a> {
    pub fn de(aparato: &'a Aparato) -> Capacidades<'a> {
        Capacidades { aparato }
    }

    pub fn leer8(&self, d: u32) -> Result<u8, Fallo> {
        self.aparato.config_leer(d, 1).map(|v| v as u8).con(&format!("AparatoConfigLeer({:#x})", d))
    }

    pub fn leer16(&self, d: u32) -> Result<u16, Fallo> {
        self.aparato.config_leer(d, 2).map(|v| v as u16).con(&format!("AparatoConfigLeer({:#x})", d))
    }

    pub fn leer32(&self, d: u32) -> Result<u32, Fallo> {
        self.aparato.config_leer(d, 4).map(|v| v as u32).con(&format!("AparatoConfigLeer({:#x})", d))
    }

    pub fn escribir8(&self, d: u32, valor: u8) -> Result<(), Fallo> {
        self.aparato.config_escribir(d, 1, u64::from(valor)).con(&format!("AparatoConfigEscribir({:#x})", d))
    }

    pub fn escribir16(&self, d: u32, valor: u16) -> Result<(), Fallo> {
        self.aparato.config_escribir(d, 2, u64::from(valor)).con(&format!("AparatoConfigEscribir({:#x})", d))
    }

    pub fn escribir32(&self, d: u32, valor: u32) -> Result<(), Fallo> {
        self.aparato.config_escribir(d, 4, u64::from(valor)).con(&format!("AparatoConfigEscribir({:#x})", d))
    }

    /// Dónde empieza la capacidad `id`; `None` si no la tiene.
    pub fn buscar(&self, id: u8) -> Result<Option<u32>, Fallo> {
        self.buscar_desde(id, None)
    }

    /// La siguiente con ese `id` después de la que está en `anterior`.
    pub fn buscar_desde(&self, id: u8, anterior: Option<u32>) -> Result<Option<u32>, Fallo> {
        if self.leer16(ESTADO)? & ESTADO_CON_LISTA == 0 {
            return Ok(None);
        }
        let mut en = match anterior {
            Some(a) => self.leer8(a + 1)?,
            None => self.leer8(PUNTERO)?,
        } & !3;
        // Una lista bien hecha no pasa de 48: una con un ciclo no cuelga.
        for _ in 0..48 {
            if en < 0x40 {
                return Ok(None);
            }
            let cabecera = self.leer16(u32::from(en))?;
            if cabecera == u16::MAX {
                return Err(Fallo::ausente("la lista de capacidades PCI"));
            }
            if cabecera as u8 == id {
                return Ok(Some(u32::from(en)));
            }
            en = (cabecera >> 8) as u8 & !3;
        }
        Err(Fallo::protocolo("la lista de capacidades PCI no termina"))
    }

    /// Dónde empieza la capacidad extendida `id` de PCIe.
    pub fn buscar_extendida(&self, id: u16) -> Result<Option<u32>, Fallo> {
        if self.buscar(self::id::PCIE)?.is_none() {
            return Ok(None);
        }
        let mut en = PRIMERA_EXTENDIDA;
        for _ in 0..960 {
            let cabecera = self.leer32(en)?;
            if cabecera == 0 || cabecera == u32::MAX {
                return Ok(None);
            }
            if cabecera as u16 == id {
                return Ok(Some(en));
            }
            en = (cabecera >> 20) & !3;
            if en < PRIMERA_EXTENDIDA {
                return Ok(None);
            }
        }
        Err(Fallo::protocolo("la lista de capacidades extendidas de PCIe no termina"))
    }

    /// Pone al aparato en D0 y espera lo que pide la especificación (10 ms al
    /// salir de D3). `false` si no tiene la capacidad de energía.
    pub fn despertar(&self) -> Result<bool, Fallo> {
        let Some(c) = self.buscar(id::ENERGIA)? else { return Ok(false) };
        let control = self.leer16(c + ENERGIA_CONTROL)?;
        if control & 3 != 0 {
            self.escribir16(c + ENERGIA_CONTROL, control & !3)?;
            espera::pausa_ms(10);
            if self.leer16(c + ENERGIA_CONTROL)? & 3 != 0 {
                return Err(Fallo::protocolo("el aparato no salió de su estado de bajo consumo (D0)"));
            }
        }
        Ok(true)
    }

    /// Bytes de carga por paquete y de pedido de lectura con que quedó el enlace.
    pub fn tamanos_pcie(&self) -> Result<Option<(u32, u32)>, Fallo> {
        let Some(c) = self.buscar(id::PCIE)? else { return Ok(None) };
        let control = self.leer16(c + PCIE_CONTROL)?;
        Ok(Some((128 << ((control >> 5) & 7), 128 << ((control >> 12) & 7))))
    }

    /// Espera a que el aparato no tenga lecturas suyas en curso: antes de
    /// reiniciarlo o de soltar la memoria que estaba leyendo.
    pub fn esperar_quieto(&self, plazo_us: u64) -> Result<(), Fallo> {
        let Some(c) = self.buscar(id::PCIE)? else { return Ok(()) };
        espera::exigir("terminar las lecturas PCIe en curso", plazo_us, || {
            self.leer16(c + PCIE_ESTADO).is_ok_and(|e| e & PCIE_ESTADO_PENDIENTES == 0)
        })
    }
}
