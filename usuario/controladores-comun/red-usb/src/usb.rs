//! El aparato y sus avisos, con los pedidos de control que usan estos chips.

use alloc::boxed::Box;
use alloc::format;

use controlador::buses::usb::{AparatoUsb, Interfaz, Pedido, TipoPunto, tipo};
use controlador::{Avisos, Causa, Con, Fallo};

/// Plazo de un pedido de control.
pub const PLAZO_MS: u32 = 1000;

pub struct Usb {
    pub aparato: Box<dyn AparatoUsb>,
    pub avisos: Avisos,
}

impl Usb {
    pub fn nuevo(aparato: Box<dyn AparatoUsb>, avisos: Avisos) -> Usb {
        Usb { aparato, avisos }
    }

    fn entrada(&self, clase: u8, pedido: u8, valor: u16, indice: u16, destino: &mut [u8]) -> Result<(), Fallo> {
        let largo = destino.len();
        let p = Pedido { tipo: clase, pedido, valor, indice };
        let n = self
            .aparato
            .control_entrada(p, destino, PLAZO_MS)
            .con(&format!("leer con el pedido {:#04x}, valor {:#06x}, índice {:#06x}", pedido, valor, indice))?;
        if n < largo {
            return Err(Fallo::protocolo(format!(
                "el pedido {:#04x} (valor {:#06x}, índice {:#06x}) devolvió {} bytes de {}",
                pedido, valor, indice, n, largo
            )));
        }
        Ok(())
    }

    fn salida(&self, clase: u8, pedido: u8, valor: u16, indice: u16, datos: &[u8]) -> Result<(), Fallo> {
        let p = Pedido { tipo: clase, pedido, valor, indice };
        self.aparato
            .control_salida(p, datos, PLAZO_MS)
            .con(&format!("escribir con el pedido {:#04x}, valor {:#06x}, índice {:#06x}", pedido, valor, indice))
    }

    /// Pedido de fabricante al aparato, hacia el equipo; exige todos los bytes.
    pub fn leer_fab(&self, pedido: u8, valor: u16, indice: u16, destino: &mut [u8]) -> Result<(), Fallo> {
        self.entrada(tipo::FABRICANTE | tipo::APARATO, pedido, valor, indice, destino)
    }

    pub fn escribir_fab(&self, pedido: u8, valor: u16, indice: u16, datos: &[u8]) -> Result<(), Fallo> {
        self.salida(tipo::FABRICANTE | tipo::APARATO, pedido, valor, indice, datos)
    }

    /// Pedido de clase a una interfaz.
    pub fn leer_clase(&self, pedido: u8, valor: u16, interfaz: u8, destino: &mut [u8]) -> Result<usize, Fallo> {
        let p = Pedido { tipo: tipo::CLASE | tipo::INTERFAZ, pedido, valor, indice: u16::from(interfaz) };
        self.aparato.control_entrada(p, destino, PLAZO_MS).con(&format!("el pedido de clase {:#04x}", pedido))
    }

    pub fn escribir_clase(&self, pedido: u8, valor: u16, interfaz: u8, datos: &[u8]) -> Result<(), Fallo> {
        self.salida(tipo::CLASE | tipo::INTERFAZ, pedido, valor, u16::from(interfaz), datos)
    }

    /// El texto del descriptor `indice`, en el primer idioma que dé el aparato.
    pub fn texto(&self, indice: u8) -> Result<alloc::string::String, Fallo> {
        let mut b = [0u8; 255];
        // GET_DESCRIPTOR de una cadena (USB 2.0, 9.4.3 y 9.6.7).
        let p = Pedido { tipo: 0, pedido: 6, valor: 0x0300 | u16::from(indice), indice: 0x0409 };
        let n = self.aparato.control_entrada(p, &mut b, PLAZO_MS).con("leer un texto del aparato")?;
        let largo = usize::from(b[0]).min(n);
        let unidades = b.get(2..largo).unwrap_or(&[]).chunks_exact(2).map(|p| u16::from_le_bytes([p[0], p[1]]));
        Ok(char::decode_utf16(unidades).map(|c| c.unwrap_or('?')).collect())
    }

    /// La configuración que está puesta (`bConfigurationValue`).
    pub fn configuracion(&self) -> u8 {
        self.aparato.descriptores().1.get(5).copied().unwrap_or(0)
    }

    /// Pone la configuración `valor` si no está.
    pub fn exigir_configuracion(&mut self, valor: u8) -> Result<(), Fallo> {
        if self.configuracion() == valor {
            return Ok(());
        }
        self.aparato.configurar(valor).con(&format!("poner la configuración {}", valor))
    }

    /// Los puntos bulk y el de interrupción de una interfaz, en la primera
    /// alternativa que tenga bulk de entrada y de salida. Devuelve también la
    /// interfaz, para alternar.
    pub fn puntos_de(&self, filtro: impl Fn(&Interfaz) -> bool) -> Result<(Interfaz, crate::Puntos), Fallo> {
        let todas = self.aparato.interfaces();
        for i in todas.iter().filter(|i| filtro(i)) {
            let entrada = i.punto(TipoPunto::Bulk, true);
            let salida = i.punto(TipoPunto::Bulk, false);
            if let (Some(e), Some(s)) = (entrada, salida) {
                // El de interrupción puede estar en la interfaz de control.
                let interrupcion = i
                    .punto(TipoPunto::Interrupcion, true)
                    .or_else(|| todas.iter().find_map(|o| o.punto(TipoPunto::Interrupcion, true)))
                    .map(|p| (p.direccion, usize::from(p.paquete_maximo).max(8)));
                let puntos = crate::Puntos {
                    entrada: e.direccion,
                    salida: s.direccion,
                    paquete: usize::from(s.paquete_maximo).max(8),
                    interrupcion,
                };
                return Ok((i.clone(), puntos));
            }
        }
        Err(Fallo::nuevo(Causa::Protocolo, "el aparato no tiene una interfaz con un punto bulk de entrada y otro de salida"))
    }
}
