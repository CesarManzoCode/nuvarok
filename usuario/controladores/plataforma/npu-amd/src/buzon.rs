//! Un canal del buzón: un anillo de pedidos y otro de respuestas en el SRAM,
//! con sus índices en los registros del buzón.
//!
//! Cada mensaje es una cabecera (bytes del cuerpo, tamaño y versión,
//! identificador, operación) y su cuerpo. Un mensaje no se parte: si no cabe al
//! final, se marca el final y se sigue desde el principio.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::vec::Vec;

use controlador::pci::mmio::Registros;
use controlador::{Causa, Fallo, espera};

use crate::barras::Barras;
use crate::chips::Chip;

const FINAL: u32 = 0xDEAD_FACE;
const MAGIA: u32 = 0x1D00_0000;
const MASCARA_MAGIA: u32 = 0xFF00_0000;
const VERSION: u32 = 1;
const CABECERA: u32 = 16;
/// Pedidos sin contestar a la vez en un canal.
const RANURAS: u32 = 64;
const PLAZO_LUGAR: u64 = 2_000_000;

/// Un anillo, con las direcciones que dio el firmware.
#[derive(Clone, Copy)]
pub struct Anillo {
    pub cabeza: u32,
    pub cola: u32,
    pub inicio: u32,
    pub bytes: u32,
}

#[derive(Clone, Copy)]
struct Lugar {
    cabeza: usize,
    cola: usize,
    inicio: usize,
    bytes: u32,
}

pub struct Respuesta {
    pub id: u32,
    pub operacion: u32,
    pub cuerpo: Vec<u32>,
}

impl Respuesta {
    pub fn palabra(&self, n: usize) -> u32 {
        self.cuerpo.get(n).copied().unwrap_or(0)
    }
}

pub struct Canal {
    pedidos: Lugar,
    respuestas: Lugar,
    /// El registro que avisa de respuestas nuevas, en el buzón.
    aviso: usize,
    cola: u32,
    cabeza: u32,
    siguiente: u32,
    /// Identificador de cada pedido sin contestar y su operación.
    pendientes: BTreeMap<u32, u32>,
}

fn en_bar(direccion: u32, base: u32, largo: u32, bar: &Registros, que: &str) -> Result<usize, Fallo> {
    direccion
        .checked_sub(base)
        .map(|d| d as usize)
        .filter(|d| d % 4 == 0 && d.checked_add(largo as usize).is_some_and(|fin| fin <= bar.largo()))
        .ok_or_else(|| Fallo::protocolo(format!("el firmware pone {} en {:#x}, fuera de su BAR", que, direccion)))
}

impl Canal {
    pub fn nuevo(b: &Barras, chip: &Chip, pedidos: Anillo, respuestas: Anillo) -> Result<Canal, Fallo> {
        let buzon = b.bar(chip.bar_buzon)?;
        let sram = b.bar(chip.bar_sram)?;
        let lugar = |a: Anillo| -> Result<Lugar, Fallo> {
            if !(64..=1 << 20).contains(&a.bytes) || a.bytes % 4 != 0 {
                return Err(Fallo::protocolo(format!("el firmware da un anillo de {} bytes", a.bytes)));
            }
            Ok(Lugar {
                cabeza: en_bar(a.cabeza, chip.base_buzon, 4, buzon, "un índice")?,
                cola: en_bar(a.cola, chip.base_buzon, 4, buzon, "un índice")?,
                inicio: en_bar(a.inicio, chip.base_sram, a.bytes, sram, "un anillo")?,
                bytes: a.bytes,
            })
        };
        let pedidos = lugar(pedidos)?;
        let respuestas = lugar(respuestas)?;
        let aviso = respuestas.cabeza + 4;
        if aviso + 4 > buzon.largo() {
            return Err(Fallo::protocolo("el registro de aviso de un canal se sale del buzón"));
        }
        let cola = buzon.leer32(pedidos.cola);
        let cabeza = buzon.leer32(respuestas.cabeza);
        if cola >= pedidos.bytes || cabeza > respuestas.bytes || cola % 4 != 0 || cabeza % 4 != 0 {
            return Err(Fallo::protocolo(format!("índices de un canal fuera de sus anillos: {:#x} y {:#x}", cola, cabeza)));
        }
        buzon.escribir32(aviso, 0);
        Ok(Canal { pedidos, respuestas, aviso, cola, cabeza, siguiente: 0, pendientes: BTreeMap::new() })
    }

    pub fn sin_contestar(&self) -> usize {
        self.pendientes.len()
    }

    /// Manda un pedido y devuelve su identificador.
    pub fn enviar(&mut self, b: &Barras, chip: &Chip, operacion: u32, cuerpo: &[u32]) -> Result<u32, Fallo> {
        let buzon = b.bar(chip.bar_buzon)?;
        let sram = b.bar(chip.bar_sram)?;
        let bytes = u32::try_from(cuerpo.len() * 4).map_err(|_| Fallo::protocolo("mensaje demasiado grande"))?;
        let total = bytes.saturating_add(CABECERA);
        let util = self.pedidos.bytes - 4;
        if total > util || bytes > 0x7ff || cuerpo.first() == Some(&FINAL) {
            return Err(Fallo::protocolo(format!("un mensaje de {} bytes no entra en el canal", bytes)));
        }
        let id = (0..RANURAS)
            .map(|i| MAGIA | (self.siguiente.wrapping_add(i) % RANURAS))
            .find(|id| !self.pendientes.contains_key(id))
            .ok_or_else(|| Fallo::nuevo(Causa::Lleno, "el canal tiene demasiados pedidos sin contestar"))?;
        let leida = || buzon.leer32(self.pedidos.cabeza);
        let mut cola = self.cola;
        let mut cabeza = leida();
        if cola >= cabeza && cola + total > util {
            sram.escribir32(self.pedidos.inicio + cola as usize, FINAL);
            cola = 0;
        }
        if cola < cabeza && cola + total >= cabeza {
            let lugar = espera::hasta(PLAZO_LUGAR, || {
                cabeza = leida();
                cola + total < cabeza || cola >= cabeza
            });
            if !lugar {
                return Err(Fallo::plazo("lugar en el anillo de pedidos"));
            }
            if cola >= cabeza && cola + total > util {
                sram.escribir32(self.pedidos.inicio + cola as usize, FINAL);
                cola = 0;
            }
        }
        let tamano_y_version = bytes | VERSION << 16;
        let mut en = self.pedidos.inicio + cola as usize;
        for palabra in [bytes, tamano_y_version, id, operacion].into_iter().chain(cuerpo.iter().copied()) {
            sram.escribir32(en, palabra);
            en += 4;
        }
        self.cola = cola + total;
        buzon.escribir32(self.pedidos.cola, self.cola);
        self.siguiente = (id & !MASCARA_MAGIA).wrapping_add(1);
        self.pendientes.insert(id, operacion);
        Ok(id)
    }

    /// La siguiente respuesta, si hay. Con identificador 0 es un aviso que el
    /// firmware manda por su cuenta.
    pub fn recibir(&mut self, b: &Barras, chip: &Chip) -> Result<Option<Respuesta>, Fallo> {
        let buzon = b.bar(chip.bar_buzon)?;
        let sram = b.bar(chip.bar_sram)?;
        let tope = self.respuestas.bytes;
        // Como mucho una vuelta: un índice que no avanza no cuelga al módulo.
        for _ in 0..2 {
            let cola = buzon.leer32(self.respuestas.cola);
            if cola > tope || cola % 4 != 0 {
                return Err(Fallo::protocolo(format!("el canal dice un final de respuestas de {:#x}", cola)));
            }
            if self.cabeza == cola {
                return Ok(None);
            }
            let cabeza = if self.cabeza == tope { 0 } else { self.cabeza };
            let base = self.respuestas.inicio + cabeza as usize;
            let bytes = sram.leer32(base);
            if bytes == FINAL {
                if cabeza < cola {
                    return Err(Fallo::protocolo("marca de final de anillo fuera de sitio"));
                }
                self.cabeza = 0;
                buzon.escribir32(self.respuestas.cabeza, 0);
                continue;
            }
            let total = bytes.saturating_add(CABECERA);
            if bytes == 0 || bytes % 4 != 0 || total > tope - cabeza || (cabeza < cola && total > cola - cabeza) {
                return Err(Fallo::protocolo(format!("una respuesta dice medir {} bytes (de {:#x} a {:#x})", bytes, cabeza, cola)));
            }
            let id = sram.leer32(base + 8);
            let operacion = sram.leer32(base + 12);
            let cuerpo: Vec<u32> = (0..bytes as usize / 4).map(|i| sram.leer32(base + CABECERA as usize + i * 4)).collect();
            self.cabeza = cabeza + total;
            buzon.escribir32(self.respuestas.cabeza, self.cabeza);
            if id != 0 && self.pendientes.remove(&id).is_none() {
                return Err(Fallo::protocolo(format!("respuesta a un pedido que no se hizo: {:#x}", id)));
            }
            return Ok(Some(Respuesta { id, operacion, cuerpo }));
        }
        Ok(None)
    }

    /// Apaga el aviso de respuestas. `true` si volvió a encenderse.
    pub fn reconocer(&self, b: &Barras, chip: &Chip) -> bool {
        b.bar(chip.bar_buzon).is_ok_and(|buzon| {
            buzon.escribir32(self.aviso, 0);
            let cola = buzon.leer32(self.respuestas.cola);
            cola != self.cabeza
        })
    }
}
