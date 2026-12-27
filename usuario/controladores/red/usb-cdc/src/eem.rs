//! CDC-EEM 1.0: tramas con una cabecera de 2 bytes por los dos bulk, sin
//! interfaz de control ni avisos de enlace.

use red_usb::preludio::*;

const ORDEN: u16 = 0x8000;
const CON_CRC: u16 = 0x4000;
/// Lo que va en el lugar del CRC cuando no se calcula, tal como viaja.
const SIN_CRC: [u8; 4] = [0xde, 0xad, 0xbe, 0xef];
const ECO: u16 = 0;
const RESPUESTA_ECO: u16 = 1;
const TOPE_TX: usize = 8 * 1024;

pub struct Eem {
    puntos: Puntos,
    mac: [u8; 6],
    /// Respuestas de eco que esperan salir con la próxima transferencia.
    ecos: Vec<u8>,
}

impl Eem {
    pub fn iniciar(usb: &mut Usb, diario: &mut Diario) -> Result<Eem, Fallo> {
        let numero = crate::control(usb)?.numero;
        let (_, puntos) = usb.puntos_de(|i| i.numero == numero)?;
        // EEM no da dirección: es la de quien está al otro lado del cable.
        let mac = mac_o_azar(None, diario);
        Ok(Eem { puntos, mac, ecos: Vec::new() })
    }
}

impl Chip for Eem {
    fn nombre(&self) -> String {
        String::from("CDC-EEM")
    }

    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn puntos(&self) -> Puntos {
        self.puntos
    }

    fn medidas(&self) -> Medidas {
        Medidas { rx: 4096, rx_en_vuelo: 16, tx: TOPE_TX }
    }

    fn armar(&mut self, bufer: &mut Vec<u8>, envio: &Envio<'_>) -> Result<bool, ErrorTx> {
        let largo = envio.datos.len() + SIN_CRC.len();
        if !bufer.is_empty() && bufer.len() + 2 + largo > TOPE_TX {
            return Ok(false);
        }
        bufer.append(&mut self.ecos);
        bufer.extend_from_slice(&(largo as u16).to_le_bytes());
        bufer.extend_from_slice(envio.datos);
        bufer.extend_from_slice(&SIN_CRC);
        Ok(true)
    }

    /// Un múltiplo del paquete se cierra con un paquete EEM de largo cero.
    fn cerrar(&mut self, bufer: &mut Vec<u8>) -> bool {
        if bufer.len() % self.puntos.paquete == 0 {
            bufer.extend_from_slice(&[0, 0]);
        }
        false
    }

    fn desarmar(&mut self, b: &[u8], recibo: &mut Recibo) {
        let mut d = 0;
        while let Some(c) = le16(b, d) {
            d += 2;
            if c & ORDEN != 0 {
                let orden = (c >> 11) & 7;
                let largo = if orden == ECO || orden == RESPUESTA_ECO { usize::from(c & 0x07ff) } else { 0 };
                if orden == ECO
                    && c & CON_CRC == 0
                    && self.ecos.len() < 4096
                    && let Some(cuerpo) = b.get(d..d + largo)
                {
                    self.ecos.extend_from_slice(&(ORDEN | RESPUESTA_ECO << 11 | largo as u16).to_le_bytes());
                    self.ecos.extend_from_slice(cuerpo);
                }
                d += largo;
                continue;
            }
            if c == 0 {
                continue;
            }
            let largo = usize::from(c & 0x3fff);
            match b.get(d..d + largo) {
                Some(t) if largo > 4 => recibo.simple(&t[..largo - 4]),
                _ => {
                    recibo.errores += 1;
                    return;
                }
            }
            d += largo;
        }
    }

    fn leer_enlace(&mut self, _usb: &Usb) -> Result<EstadoEnlace, Fallo> {
        Ok(EstadoEnlace { arriba: true, velocidad: 0, duplex: 2 })
    }

    fn despertar(&mut self, _usb: &mut Usb) -> Result<(), Fallo> {
        self.ecos.clear();
        Ok(())
    }
}
