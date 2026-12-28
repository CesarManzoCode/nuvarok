//! GuestRPC: canales de mensajes por la puerta trasera. Uno (RPCI) lleva
//! pedidos al anfitrión y otro (TCLO) trae los suyos.

use alloc::format;
use alloc::vec::Vec;

use controlador::Fallo;

use crate::puerta::{self, MAGIA, MENSAJE, Registros};

pub const RPCI: u32 = 0x4943_5052;
pub const TCLO: u32 = 0x4F4C_4354;
const CON_GALLETA: u32 = 0x8000_0000;
const ABRIR: u32 = 0;
const MANDAR_LARGO: u32 = 1;
const MANDAR_TROZO: u32 = 2;
const PEDIR_LARGO: u32 = 3;
const PEDIR_TROZO: u32 = 4;
const PEDIR_ESTADO: u32 = 5;
const CERRAR: u32 = 6;
const BIEN: u32 = 1;
const HAY_MENSAJE: u32 = 2;
const MAX_MENSAJE: usize = 64 * 1024;

pub struct Canal {
    id: u32,
    galleta_alta: u32,
    galleta_baja: u32,
}

impl Canal {
    pub fn abrir(protocolo: u32) -> Result<Canal, Fallo> {
        for banderas in [CON_GALLETA, 0] {
            let r = puerta::llamar(Registros { a: MAGIA, b: protocolo | banderas, c: MENSAJE | ABRIR << 16, d: 0, si: 0, di: 0 })?;
            if r.c >> 16 & BIEN != 0 {
                return Ok(Canal { id: r.d >> 16, galleta_alta: r.si, galleta_baja: r.di });
            }
        }
        Err(Fallo::protocolo(format!("VMware no abrió el canal de mensajes {:#x}", protocolo)))
    }

    /// Una operación del canal; `b` es su dato.
    fn operar(&self, tipo: u32, b: u32) -> Result<Registros, Fallo> {
        let r = puerta::llamar(Registros {
            a: MAGIA,
            b,
            c: MENSAJE | tipo << 16,
            d: self.id << 16,
            si: self.galleta_alta,
            di: self.galleta_baja,
        })?;
        if r.c >> 16 & BIEN == 0 {
            return Err(Fallo::protocolo(format!("VMware rechazó la operación {} de un mensaje", tipo)));
        }
        Ok(r)
    }

    pub fn mandar(&self, mensaje: &[u8]) -> Result<(), Fallo> {
        if mensaje.len() > MAX_MENSAJE {
            return Err(Fallo::protocolo("un mensaje a VMware demasiado largo"));
        }
        self.operar(MANDAR_LARGO, mensaje.len() as u32)?;
        for trozo in mensaje.chunks(4) {
            let mut b = [0u8; 4];
            b[..trozo.len()].copy_from_slice(trozo);
            self.operar(MANDAR_TROZO, u32::from_le_bytes(b))?;
        }
        Ok(())
    }

    /// El mensaje que haya esperando.
    pub fn recibir(&self) -> Result<Option<Vec<u8>>, Fallo> {
        let r = self.operar(PEDIR_LARGO, 0)?;
        if r.c >> 16 & HAY_MENSAJE == 0 {
            return Ok(None);
        }
        let largo = r.b as usize;
        if r.d >> 16 != MANDAR_LARGO || largo > MAX_MENSAJE {
            return Err(Fallo::protocolo(format!("VMware anunció un mensaje sin sentido ({} bytes)", largo)));
        }
        let mut mensaje = Vec::with_capacity(largo + 4);
        while mensaje.len() < largo {
            let r = self.operar(PEDIR_TROZO, BIEN)?;
            if r.d >> 16 != MANDAR_TROZO {
                return Err(Fallo::protocolo("VMware no mandó el trozo de mensaje que se esperaba"));
            }
            mensaje.extend_from_slice(&r.b.to_le_bytes());
        }
        mensaje.truncate(largo);
        self.operar(PEDIR_ESTADO, BIEN)?;
        Ok(Some(mensaje))
    }
}

impl Drop for Canal {
    fn drop(&mut self) {
        if let Err(f) = self.operar(CERRAR, 0) {
            biblioteca::eprintln!("vmware: {}", f);
        }
    }
}

/// Manda un pedido al anfitrión y devuelve su respuesta entera (`1 …` salió
/// bien, `0 …` no).
pub fn consultar(mensaje: &[u8]) -> Result<Vec<u8>, Fallo> {
    let canal = Canal::abrir(RPCI)?;
    canal.mandar(mensaje)?;
    canal.recibir()?.ok_or_else(|| Fallo::protocolo("VMware no contestó el pedido"))
}

/// Un pedido del que solo importa que salga bien.
pub fn pedir(mensaje: &[u8]) -> Result<(), Fallo> {
    let respuesta = consultar(mensaje)?;
    if !respuesta.starts_with(b"1 ") {
        let texto = alloc::string::String::from_utf8_lossy(&respuesta);
        return Err(Fallo::protocolo(format!("VMware rechazó el pedido: {}", texto)));
    }
    Ok(())
}
