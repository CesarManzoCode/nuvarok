//! El aparato VMMDev de VirtualBox: cada pedido es una estructura en memoria
//! cuya dirección física (bajo 4 GiB) se escribe en un puerto; el anfitrión la
//! contesta ahí mismo antes de seguir, salvo los de HGCM.

use alloc::format;

use controlador::buses::acpi::PuertosEs;
use controlador::pci::dma::barrera;
use controlador::pci::{Coherente, Dma};
use controlador::remoto::acpi::Puertos;
use controlador::{Causa, Fallo};

const VERSION_DE_PEDIDO: u32 = 0x1_0001;
pub const CABECERA: usize = 24;
pub const LARGO: usize = 4096;

pub const ESTADO_DEL_RATON: u32 = 1;
pub const FIJAR_RATON: u32 = 2;
pub const HORA: u32 = 10;
pub const ACUSAR_SUCESOS: u32 = 41;
pub const FILTRO_DE_SUCESOS: u32 = 42;
pub const INFORMACION: u32 = 50;
pub const CAPACIDADES: u32 = 56;
pub const ESTADO: u32 = 59;
pub const HGCM_CONECTAR: u32 = 60;
pub const HGCM_DESCONECTAR: u32 = 61;
/// La llamada con direcciones de 64 bits.
pub const HGCM_LLAMAR: u32 = 63;
pub const HGCM_CANCELAR: u32 = 65;
pub const META_DEL_GLOBO: u32 = 111;
pub const CAMBIAR_GLOBO: u32 = 113;

/// La cabecera de un pedido de `largo` bytes en total.
pub fn cabecera(tipo: u32, largo: usize) -> [u8; CABECERA] {
    let mut c = [0u8; CABECERA];
    c[0..4].copy_from_slice(&(largo as u32).to_le_bytes());
    c[4..8].copy_from_slice(&VERSION_DE_PEDIDO.to_le_bytes());
    c[8..12].copy_from_slice(&tipo.to_le_bytes());
    // Un error mientras el anfitrión no escriba otra cosa.
    c[12..16].copy_from_slice(&(-1i32).to_le_bytes());
    c
}

pub struct Vmmdev {
    puertos: Puertos,
    pedido: Coherente,
}

impl Vmmdev {
    pub fn nuevo(puertos: Puertos, dma: &Dma) -> Result<Vmmdev, Fallo> {
        Ok(Vmmdev { puertos, pedido: dma.coherente(LARGO)? })
    }

    /// Le entrega el pedido ya armado en `memoria` y devuelve su código.
    pub fn enviar(&self, memoria: &Coherente) -> Result<i32, Fallo> {
        barrera();
        let fisica = u32::try_from(memoria.bus())
            .map_err(|_| Fallo::nuevo(Causa::NoSoportado, "la página de pedidos quedó sobre 4 GiB"))?;
        self.puertos.escribir32(0, fisica)?;
        barrera();
        Ok(memoria.leer32(12) as i32)
    }

    /// Hace un pedido con `cuerpo` y devuelve el cuerpo como lo deja el anfitrión.
    pub fn pedir(&mut self, tipo: u32, cuerpo: &mut [u8]) -> Result<(), Fallo> {
        let largo = CABECERA + cuerpo.len();
        if largo > LARGO {
            return Err(Fallo::nuevo(Causa::Argumento, "un pedido a VMMDev de más de una página"));
        }
        self.pedido.copiar_a(0, &cabecera(tipo, largo));
        self.pedido.copiar_a(CABECERA, cuerpo);
        let resultado = self.enviar(&self.pedido)?;
        if resultado < 0 {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("VirtualBox rechazó el pedido {} (código {})", tipo, resultado)));
        }
        self.pedido.copiar_de(CABECERA, cuerpo);
        Ok(())
    }
}
