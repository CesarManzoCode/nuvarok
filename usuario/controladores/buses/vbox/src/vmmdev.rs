//! El aparato VMMDev de VirtualBox: cada pedido es una estructura en memoria
//! cuya dirección física (bajo 4 GiB) se escribe en un puerto; el anfitrión la
//! contesta ahí mismo antes de seguir.

use alloc::format;

use controlador::buses::acpi::PuertosEs;
use controlador::pci::dma::barrera;
use controlador::pci::{Coherente, Dma};
use controlador::remoto::acpi::Puertos;
use controlador::{Causa, Fallo};

const VERSION_DE_PEDIDO: u32 = 0x1_0001;
const CABECERA: usize = 24;
pub const LARGO: usize = 4096;

pub const HORA: u32 = 10;
pub const FILTRO_DE_SUCESOS: u32 = 42;
pub const INFORMACION: u32 = 50;
pub const ESTADO: u32 = 59;
pub const META_DEL_GLOBO: u32 = 111;
pub const CAMBIAR_GLOBO: u32 = 113;

pub struct Vmmdev {
    puertos: Puertos,
    pedido: Coherente,
}

impl Vmmdev {
    pub fn nuevo(puertos: Puertos, dma: &Dma) -> Result<Vmmdev, Fallo> {
        Ok(Vmmdev { puertos, pedido: dma.coherente(LARGO)? })
    }

    /// Hace un pedido con `cuerpo` y devuelve el cuerpo como lo deja el anfitrión.
    pub fn pedir(&mut self, tipo: u32, cuerpo: &mut [u8]) -> Result<(), Fallo> {
        let largo = CABECERA + cuerpo.len();
        if largo > LARGO {
            return Err(Fallo::nuevo(Causa::Argumento, "un pedido a VMMDev de más de una página"));
        }
        let mut cabecera = [0u8; CABECERA];
        cabecera[0..4].copy_from_slice(&(largo as u32).to_le_bytes());
        cabecera[4..8].copy_from_slice(&VERSION_DE_PEDIDO.to_le_bytes());
        cabecera[8..12].copy_from_slice(&tipo.to_le_bytes());
        // Un error mientras el anfitrión no escriba otra cosa.
        cabecera[12..16].copy_from_slice(&(-1i32).to_le_bytes());
        self.pedido.copiar_a(0, &cabecera);
        self.pedido.copiar_a(CABECERA, cuerpo);
        barrera();
        let fisica = u32::try_from(self.pedido.bus())
            .map_err(|_| Fallo::nuevo(Causa::NoSoportado, "la página de pedidos quedó sobre 4 GiB"))?;
        self.puertos.escribir32(0, fisica)?;
        barrera();
        self.pedido.copiar_de(0, &mut cabecera);
        let resultado = i32::from_le_bytes([cabecera[12], cabecera[13], cabecera[14], cabecera[15]]);
        if resultado < 0 {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("VirtualBox rechazó el pedido {} (código {})", tipo, resultado)));
        }
        self.pedido.copiar_de(CABECERA, cuerpo);
        Ok(())
    }
}
