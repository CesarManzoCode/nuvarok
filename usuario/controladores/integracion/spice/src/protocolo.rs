//! El protocolo del agente de SPICE (`vd_agent.h`): mensajes dentro de trozos,
//! cada trozo con su puerto y su largo. Lo que llega se junta hasta tener el
//! mensaje entero.

use alloc::vec::Vec;

/// `VD_AGENT_PROTOCOL`.
const VERSION: u32 = 1;
/// `VDP_CLIENT_PORT` y `VDP_SERVER_PORT`.
pub const AL_CLIENTE: u32 = 1;
const AL_SERVIDOR: u32 = 2;
/// Lo que mide como mucho un trozo que sale (`VD_AGENT_MAX_DATA_SIZE`).
const TROZO: usize = 2048;
/// Lo que se acepta como mucho en un trozo o en un mensaje que llega.
const MAXIMO: usize = 1024 * 1024;
const CABECERA: usize = 20;

/// Un mensaje entero.
pub struct Mensaje {
    pub puerto: u32,
    pub tipo: u32,
    pub datos: Vec<u8>,
}

fn u32_en(d: &[u8], en: usize) -> u32 {
    d.get(en..en + 4).and_then(|b| b.try_into().ok()).map_or(0, u32::from_le_bytes)
}

/// Lo que va llegando.
#[derive(Default)]
pub struct Entrada {
    crudo: Vec<u8>,
    puertos: [Vec<u8>; 2],
}

impl Entrada {
    /// Olvida lo que estaba a medias.
    pub fn vaciar(&mut self) {
        *self = Entrada::default();
    }

    /// Suma `datos` y entrega los mensajes que queden enteros. `Err` si el
    /// flujo no tiene sentido: entonces se olvida todo.
    pub fn sumar(&mut self, datos: &[u8], mensajes: &mut Vec<Mensaje>) -> Result<(), &'static str> {
        self.crudo.extend_from_slice(datos);
        let mut usado = 0;
        while let Some(resto) = self.crudo.get(usado..)
            && resto.len() >= 8
        {
            let (puerto, largo) = (u32_en(resto, 0), u32_en(resto, 4) as usize);
            if !(AL_CLIENTE..=AL_SERVIDOR).contains(&puerto) || largo > MAXIMO {
                self.vaciar();
                return Err("un trozo sin sentido");
            }
            let Some(carga) = resto.get(8..8 + largo) else { break };
            let Some(junto) = self.puertos.get_mut((puerto - AL_CLIENTE) as usize) else { break };
            junto.extend_from_slice(carga);
            usado += 8 + largo;
            while junto.len() >= CABECERA {
                let (version, tipo, largo) = (u32_en(junto, 0), u32_en(junto, 4), u32_en(junto, 16) as usize);
                if version != VERSION || largo > MAXIMO {
                    self.vaciar();
                    return Err("un mensaje de otra versión o demasiado largo");
                }
                let Some(datos) = junto.get(CABECERA..CABECERA + largo) else { break };
                mensajes.push(Mensaje { puerto, tipo, datos: datos.to_vec() });
                junto.drain(..CABECERA + largo);
            }
        }
        self.crudo.drain(..usado);
        Ok(())
    }
}

/// Los bytes que mandar para un mensaje.
pub fn armar(puerto: u32, tipo: u32, datos: &[u8]) -> Vec<u8> {
    let mut mensaje = Vec::with_capacity(CABECERA + datos.len());
    mensaje.extend_from_slice(&VERSION.to_le_bytes());
    mensaje.extend_from_slice(&tipo.to_le_bytes());
    mensaje.extend_from_slice(&0u64.to_le_bytes());
    mensaje.extend_from_slice(&(datos.len() as u32).to_le_bytes());
    mensaje.extend_from_slice(datos);
    let mut salida = Vec::with_capacity(mensaje.len() + 8 * mensaje.len().div_ceil(TROZO));
    for trozo in mensaje.chunks(TROZO) {
        salida.extend_from_slice(&puerto.to_le_bytes());
        salida.extend_from_slice(&(trozo.len() as u32).to_le_bytes());
        salida.extend_from_slice(trozo);
    }
    salida
}
