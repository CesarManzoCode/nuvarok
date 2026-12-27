//! Un PN532 en su puerto serie de alta velocidad (HSU), sobre cualquier puerto:
//! un adaptador USB abierto por el cliente de `buses` o una UART de placa.
//!
//! ```ignore
//! let puerto = Arc::new(buses::periferico::Cliente::nuevo(canal).serie("serie0")?);
//! let lector = nfc::hsu::pn532(puerto)?;
//! let etiqueta = lector.buscar(5_000)?;
//! ```

use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::familias::periferico::{Flujo, ModoSerial, Paradas, Paridad, PuertoSerial};
use controlador::Fallo;
use nv::sinc::Mutex;
use nv::tiempo::{Duracion, Instante};

use crate::pn53x::{self, Chip, Enlace53x, Pn53x, Trama};

const ESCRITURA_MS: u32 = 500;
/// En cuánto debe llegar el ACK.
const ACK_MS: u64 = 500;

pub struct Hsu {
    puerto: Arc<dyn PuertoSerial>,
    /// Lo recibido que todavía no forma una trama; una orden a la vez.
    entrada: Mutex<Vec<u8>>,
}

/// La trama siguiente, leyendo del puerto hasta `limite`.
fn esperar(puerto: &dyn PuertoSerial, entrada: &mut Vec<u8>, limite: Instante) -> Result<Trama, Fallo> {
    loop {
        let (trama, usados) = pn53x::leer_trama(entrada);
        entrada.drain(..usados);
        match trama {
            Some(Ok(t)) => return Ok(t),
            Some(Err(())) => return Err(Fallo::protocolo("llegó una trama rota del PN532")),
            None => {}
        }
        let falta = limite.duracion_desde(Instante::ahora()).como_ms().min(u64::from(u32::MAX)) as u32;
        if falta == 0 {
            return Err(Fallo::plazo("que el PN532 conteste"));
        }
        let mut b = [0; 256];
        let n = puerto.leer(&mut b, falta)?;
        entrada.extend_from_slice(b.get(..n).unwrap_or_default());
    }
}

impl Enlace53x for Hsu {
    fn orden(&self, codigo: u8, datos: &[u8], plazo_ms: u32) -> Result<Vec<u8>, Fallo> {
        let mut entrada = self.entrada.tomar();
        let puerto = &*self.puerto;
        entrada.clear();
        puerto.vaciar(true, false)?;
        puerto.escribir(&pn53x::trama(codigo, datos), ESCRITURA_MS)?;
        let limite = Instante::ahora() + Duracion::desde_ms(ACK_MS);
        while esperar(puerto, &mut entrada, limite)? != Trama::Ack {}
        let limite = Instante::ahora() + Duracion::desde_ms(u64::from(plazo_ms));
        match esperar(puerto, &mut entrada, limite) {
            Ok(Trama::Datos(d)) => pn53x::respuesta(codigo, d),
            Ok(_) => Err(Fallo::protocolo("el PN532 no entendió la orden")),
            Err(f) => {
                // Un ACK abandona la orden en curso.
                let _ = puerto.escribir(&pn53x::ACK, ESCRITURA_MS);
                Err(f)
            }
        }
    }
}

/// Despierta al PN532 y lo deja listo.
pub fn pn532(puerto: Arc<dyn PuertoSerial>) -> Result<Pn53x<Hsu>, Fallo> {
    puerto.fijar_modo(ModoSerial { baudios: 115_200, bits: 8, paridad: Paridad::Ninguna, paradas: Paradas::Una, flujo: Flujo::Ninguno })?;
    // En reposo se despierta con 0x55 y una espera larga antes de la trama.
    let mut despierta = [0u8; 16];
    despierta[..2].fill(0x55);
    puerto.escribir(&despierta, ESCRITURA_MS)?;
    Pn53x::nuevo(Hsu { puerto, entrada: Mutex::new(Vec::new()) }, Chip::Pn532)
}
