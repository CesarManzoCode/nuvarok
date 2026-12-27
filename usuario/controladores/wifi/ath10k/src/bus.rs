//! Cómo se llega al chip: PCIe, con sus motores de copia y la memoria del
//! equipo, o un bus de mensajes (USB y SDIO), donde todo va dentro del mensaje.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;
use qualcomm_wifi::bmi::CanalBmi;

use crate::pci::{Pci, TUBO_HTC_ENTRA, TUBO_HTC_SALE, TUBO_HTT_ENTRA, TUBO_HTT_SALE, TUBO_WMI_ENTRA, TUBO_WMI_SALE};

/// Por dónde sale un mensaje.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cola {
    Control,
    Wmi,
    Htt,
}

impl Cola {
    fn tubo(self) -> usize {
        match self {
            Cola::Control => TUBO_HTC_SALE,
            Cola::Wmi => TUBO_WMI_SALE,
            Cola::Htt => TUBO_HTT_SALE,
        }
    }
}

/// Un bus que lleva mensajes HTC. El BMI va por él antes de que el firmware
/// arranque.
pub trait Mensajes: CanalBmi + Send {
    fn nombre(&self) -> &'static str;
    /// Deja la ROM del chip lista para el BMI.
    fn preparar(&mut self) -> Result<(), Fallo>;
    /// Lo que el bus pide dejar puesto antes de subir el firmware.
    fn configurar(&mut self) -> Result<(), Fallo> {
        Ok(())
    }
    /// Tras `BMI_DONE`: se empieza a recibir.
    fn arrancado(&mut self) -> Result<(), Fallo>;
    /// Tras el «listo» del HTC.
    fn tras_listo(&mut self) -> Result<(), Fallo> {
        Ok(())
    }
    /// El firmware da por enviado lo que se le escribe y reparte créditos al HTT.
    fn confirma_al_escribir(&self) -> bool {
        false
    }
    fn enviar(&mut self, cola: Cola, mensaje: &[u8]) -> Result<(), Fallo>;
    /// Mensajes que se pueden enviar ahora.
    fn lugar(&mut self) -> usize;
    /// Los que hayan llegado, sin esperar.
    fn recibir(&mut self) -> Result<Vec<Vec<u8>>, Fallo>;
    fn confirmar_interrupcion(&mut self) -> Result<(), Fallo> {
        Ok(())
    }
    fn caido(&self) -> bool {
        false
    }
    /// Una palabra de la memoria del chip.
    fn leer_diag(&mut self, direccion: u32) -> Result<u32, Fallo>;
    fn detener(&mut self);
    fn ausente(&self) -> bool;
}

pub enum Enlace {
    Pci(Pci),
    Mensajes(Box<dyn Mensajes>),
}

impl Enlace {
    pub fn nombre(&self) -> &'static str {
        match self {
            Enlace::Pci(_) => "PCIe",
            Enlace::Mensajes(m) => m.nombre(),
        }
    }

    pub fn ausente(&self) -> bool {
        match self {
            Enlace::Pci(p) => p.ausente(),
            Enlace::Mensajes(m) => m.ausente(),
        }
    }

    /// Lo que se sabe del firmware, para los fallos.
    pub fn estado(&self) -> String {
        match self {
            Enlace::Pci(p) => format!("indicador del firmware {:#010x}", p.indicador_fw()),
            Enlace::Mensajes(m) => format!("por {}{}", m.nombre(), if m.caido() { ", el chip avisó que se cayó" } else { "" }),
        }
    }

    pub fn caido(&self) -> bool {
        match self {
            Enlace::Pci(p) => p.firmware_caido(),
            Enlace::Mensajes(m) => m.caido(),
        }
    }

    /// Envía las partes seguidas como un mensaje.
    pub fn enviar(&mut self, cola: Cola, partes: &[&[u8]], meta: u16) -> Result<(), Fallo> {
        match self {
            Enlace::Pci(p) => p.enviar(cola.tubo(), partes, meta),
            Enlace::Mensajes(m) => m.enviar(cola, &partes.concat()),
        }
    }

    pub fn lugar(&mut self, cola: Cola) -> usize {
        match self {
            Enlace::Pci(p) => p.lugar(cola.tubo()),
            Enlace::Mensajes(m) => m.lugar(),
        }
    }

    /// Lo que haya llegado. El booleano marca los que van derecho al camino de
    /// datos, sin contar créditos.
    pub fn recibir(&mut self) -> Result<Vec<(bool, Vec<u8>)>, Fallo> {
        match self {
            Enlace::Pci(p) => {
                let mut v = Vec::new();
                for tubo in [TUBO_HTC_ENTRA, TUBO_WMI_ENTRA, TUBO_HTT_ENTRA] {
                    v.extend(p.recibir(tubo, 64).into_iter().map(|m| (tubo == TUBO_HTT_ENTRA, m)));
                }
                Ok(v)
            }
            Enlace::Mensajes(m) => Ok(m.recibir()?.into_iter().map(|m| (false, m)).collect()),
        }
    }

    /// Lee memoria del chip; el largo debe ser múltiplo de 4.
    pub fn leer_diag_en(&mut self, direccion: u32, destino: &mut [u8]) -> Result<(), Fallo> {
        match self {
            Enlace::Pci(p) => p.leer_diag_en(direccion, destino),
            Enlace::Mensajes(m) => {
                for (i, palabra) in destino.chunks_exact_mut(4).enumerate() {
                    let d = direccion.wrapping_add(4 * i as u32);
                    palabra.copy_from_slice(&m.leer_diag(d)?.to_le_bytes());
                }
                Ok(())
            }
        }
    }

    pub fn leer_diag(&mut self, direccion: u32) -> Result<u32, Fallo> {
        let mut r = [0u8; 4];
        self.leer_diag_en(direccion, &mut r)?;
        Ok(u32::from_le_bytes(r))
    }

    pub fn detener(&mut self) -> Result<(), Fallo> {
        match self {
            Enlace::Pci(p) => p.detener(),
            Enlace::Mensajes(m) => {
                m.detener();
                Ok(())
            }
        }
    }
}
