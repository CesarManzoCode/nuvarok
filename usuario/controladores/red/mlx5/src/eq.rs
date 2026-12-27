//! Una cola de sucesos (EQ): entradas de 64 bytes que escribe el aparato, con
//! un bit de dueño que se invierte en cada vuelta, y un timbre en la página UAR
//! que dice hasta dónde se leyó y, si se quiere, la vuelve a armar.

use controlador::Fallo;
use controlador::pci::{Coherente, Dma, Registros, dma};

pub const ENTRADA: usize = 64;
/// Timbres de la EQ dentro de la página UAR: armar y solo mover el índice.
const TIMBRE_ARMAR: usize = 0x40;
const TIMBRE_SIN_ARMAR: usize = 0x48;

/// Tipos de suceso (byte 1 de la entrada).
pub mod tipo {
    pub const TERMINACION: u8 = 0x00;
    pub const ERROR_CQ: u8 = 0x04;
    pub const CATASTROFE_COLA: u8 = 0x05;
    pub const ERROR_INTERNO: u8 = 0x08;
    pub const PUERTO: u8 = 0x09;
    pub const PAGINAS: u8 = 0x0b;
    pub const VPORT: u8 = 0x0d;
    pub const PETICION_INVALIDA: u8 = 0x10;
    pub const ACCESO_DENEGADO: u8 = 0x11;
    pub const TEMPERATURA: u8 = 0x17;
}

/// Los sucesos que se piden a la cola asíncrona.
pub const ASINCRONOS: u64 = 1 << tipo::ERROR_CQ
    | 1 << tipo::CATASTROFE_COLA
    | 1 << tipo::ERROR_INTERNO
    | 1 << tipo::PUERTO
    | 1 << tipo::PAGINAS
    | 1 << tipo::PETICION_INVALIDA
    | 1 << tipo::ACCESO_DENEGADO;

pub struct Eq {
    pub anillo: Coherente,
    pub entradas: u32,
    ci: u32,
    pub numero: u8,
    /// Desplazamiento de la página UAR en el BAR 0.
    uar: usize,
}

impl Eq {
    /// El anillo, con todas las entradas del aparato.
    pub fn memoria(dma: &Dma, entradas: u32) -> Result<Coherente, Fallo> {
        let anillo = dma.coherente(entradas as usize * ENTRADA)?;
        for i in 0..entradas as usize {
            anillo.escribir(i * ENTRADA + 63, 1u8);
        }
        dma::publicar();
        Ok(anillo)
    }

    pub fn nueva(anillo: Coherente, entradas: u32, numero: u8, uar: usize) -> Eq {
        Eq { anillo, entradas, ci: 0, numero, uar }
    }

    fn hay(&self) -> bool {
        let en = (self.ci & (self.entradas - 1)) as usize * ENTRADA;
        // SEGURIDAD: cualquier contenido es un `u8`.
        let duenno: u8 = unsafe { self.anillo.leer(en + 63) };
        (duenno & 1 != 0) == (self.ci & self.entradas != 0)
    }

    pub fn siguiente(&mut self) -> Option<[u8; ENTRADA]> {
        if !self.hay() {
            return None;
        }
        dma::recoger();
        let mut e = [0u8; ENTRADA];
        self.anillo.copiar_de((self.ci & (self.entradas - 1)) as usize * ENTRADA, &mut e);
        self.ci = self.ci.wrapping_add(1);
        Some(e)
    }

    /// Dice al aparato hasta dónde se leyó; con `armar`, pide interrumpir otra vez.
    pub fn timbre(&self, regs: &Registros, armar: bool) {
        let valor = self.ci & 0x00ff_ffff | u32::from(self.numero) << 24;
        let registro = if armar { TIMBRE_ARMAR } else { TIMBRE_SIN_ARMAR };
        regs.escribir32(self.uar + registro, valor.to_be());
        dma::barrera();
    }
}
