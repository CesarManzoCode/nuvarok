//! Las órdenes al anfitrión: se arman en un trozo al final de la memoria de
//! video (cabecera, datos y cola con una suma) y se entregan escribiendo su
//! desplazamiento en el puerto 0x3d0. El anfitrión las atiende antes de que la
//! escritura vuelva y contesta en los mismos datos.

use alloc::boxed::Box;
use alloc::vec::Vec;

use controlador::buses::acpi::PuertosEs;
use controlador::pci::dma;
use controlador::{Causa, Fallo};
use video_marco::Mapeada;

/// El trozo de la memoria de video reservado para órdenes.
pub const BYTES: u64 = 65_536;
const CANAL_VBVA: u8 = 0x02;

pub const CONSULTAR_CONFIGURACION: u16 = 1;
pub const PANTALLA: u16 = 6;
pub const PISTAS_DE_MODO: u16 = 19;

/// Cuántas pantallas tiene.
pub const CONFIG_PANTALLAS: u32 = 0;

const CABECERA: usize = 16;
const COLA: usize = 8;

fn mezclar(mut suma: u32, datos: &[u8]) -> u32 {
    for &b in datos {
        suma = suma.wrapping_add(u32::from(b));
        suma = suma.wrapping_add(suma << 10);
        suma ^= suma >> 6;
    }
    suma
}

/// La suma de la cola: desplazamiento, cabecera y los 4 primeros bytes de la
/// cola (la mezcla «una a una» de Jenkins).
fn suma(desde: u32, cabecera: &[u8]) -> u32 {
    let mut s = mezclar(0, &desde.to_le_bytes());
    s = mezclar(s, cabecera);
    s = mezclar(s, &[0; 4]);
    s = s.wrapping_add(s << 3);
    s ^= s >> 11;
    s.wrapping_add(s << 15)
}

pub struct Ordenes {
    pub zona: Mapeada,
    /// Dónde está la zona dentro de la memoria de video.
    pub desde: u32,
    pub puerto: Box<dyn PuertosEs>,
}

impl Ordenes {
    /// Manda una orden con esos datos y devuelve los datos como los dejó el anfitrión.
    pub fn mandar(&self, orden: u16, datos: &[u8]) -> Result<Vec<u8>, Fallo> {
        let total = CABECERA + datos.len() + COLA;
        if total as u64 > BYTES / 2 {
            return Err(Fallo::nuevo(Causa::Argumento, "una orden HGSMI demasiado grande"));
        }
        let mut cabecera = [0u8; CABECERA];
        cabecera[0..4].copy_from_slice(&(datos.len() as u32).to_le_bytes());
        cabecera[5] = CANAL_VBVA;
        cabecera[6..8].copy_from_slice(&orden.to_le_bytes());
        self.zona.escribir(0, &cabecera);
        self.zona.escribir(CABECERA, datos);
        let mut cola = [0u8; COLA];
        cola[4..8].copy_from_slice(&suma(self.desde, &cabecera).to_le_bytes());
        self.zona.escribir(CABECERA + datos.len(), &cola);
        dma::publicar();
        self.puerto.escribir32(0, self.desde)?;
        dma::barrera();
        let mut vuelta = alloc::vec![0u8; datos.len()];
        self.zona.leer(CABECERA, &mut vuelta);
        Ok(vuelta)
    }
}
