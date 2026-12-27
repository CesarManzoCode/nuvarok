//! Los bloques de ISO/IEC 14443-4 (ISO-DEP), para los lectores que solo llevan
//! tramas: el lado que lee y el lado que se presenta como tarjeta.

use alloc::vec::Vec;

use controlador::{Causa, Fallo};

/// El bloque I, el número de bloque y el encadenamiento.
const I: u8 = 0x02;
const ENCADENA: u8 = 0x10;
const R_ACK: u8 = 0xa2;
const R_NAK: u8 = 0xb2;
const S_WTX: u8 = 0xf2;
pub const S_SOLTAR: u8 = 0xc2;
/// La petición de ATS.
pub const RATS: u8 = 0xe0;
/// El ATS que se contesta: tramas de 256, sin CID ni NAD.
pub const ATS: [u8; 5] = [0x05, 0x78, 0x80, 0x70, 0x00];
/// Los tamaños de trama por su código FSCI.
const TRAMAS: [usize; 9] = [16, 24, 32, 40, 48, 64, 96, 128, 256];
const REINTENTOS: u32 = 3;
const MAX_RESPUESTA: usize = 65_538;

/// Manda una trama y trae la de la tarjeta, con su plazo en milisegundos.
pub type Canal<'a> = dyn FnMut(&[u8], u32) -> Result<Vec<u8>, Fallo> + 'a;

#[derive(Clone, Copy, Debug)]
pub struct Lector {
    numero: u8,
    /// Bytes de datos por bloque: la trama menos PCB y CRC.
    trozo: usize,
    /// El tiempo de espera de trama.
    espera_ms: u32,
}

fn espera_de(fwi: u8) -> u32 {
    // 302 µs por 2 elevado a FWI; 15 es reservado y vale 4.
    let fwi = if fwi >= 15 { 4 } else { fwi };
    (302u32 << fwi) / 1000 + 10
}

impl Lector {
    fn nuevo(fsci: u8, fwi: u8) -> Lector {
        let trama = TRAMAS[usize::from(fsci).min(8)];
        Lector { numero: 0, trozo: trama - 3, espera_ms: espera_de(fwi) }
    }

    /// Según el ATS de un destino de tipo A.
    pub fn de_ats(ats: &[u8]) -> Lector {
        let t0 = ats.get(1).copied().unwrap_or(0x02);
        // TB1 va detrás de TA1, si está.
        let tb = (t0 & 0x20 != 0).then(|| ats.get(2 + usize::from(t0 >> 4 & 1)).copied()).flatten();
        Lector::nuevo(t0 & 0x0f, tb.map_or(4, |b| b >> 4))
    }

    /// Según el ATQB de un destino de tipo B.
    pub fn de_atqb(atqb: &[u8]) -> Lector {
        Lector::nuevo(atqb.get(10).map_or(0, |b| b >> 4), atqb.get(11).map_or(4, |b| b >> 4))
    }

    /// Manda un bloque y espera la respuesta, con las prórrogas y los
    /// reintentos; `repetir` es lo que se manda si algo se pierde.
    fn bloque(&self, mut trama: Vec<u8>, repetir: u8, canal: &mut Canal<'_>) -> Result<Vec<u8>, Fallo> {
        let mut fallos = 0;
        let mut espera = self.espera_ms;
        loop {
            match canal(&trama, espera) {
                Ok(r) if !r.is_empty() => {
                    if let [S_WTX, m, ..] = r[..] {
                        // Se concede lo que pide.
                        espera = self.espera_ms.saturating_mul(u32::from(m & 0x3f).max(1));
                        trama = alloc::vec![S_WTX, m & 0x3f];
                        continue;
                    }
                    return Ok(r);
                }
                otro => {
                    fallos += 1;
                    if fallos > REINTENTOS {
                        return Err(otro.err().unwrap_or_else(|| Fallo::protocolo("la tarjeta contestó vacío")));
                    }
                    trama = alloc::vec![repetir | self.numero];
                }
            }
        }
    }

    pub fn intercambiar(&mut self, apdu: &[u8], canal: &mut Canal<'_>) -> Result<Vec<u8>, Fallo> {
        let mal = || Fallo::protocolo("la tarjeta rompió ISO-DEP");
        let mut trozos = apdu.chunks(self.trozo).peekable();
        let mut r = loop {
            let trozo = trozos.next().unwrap_or_default();
            let sigue = trozos.peek().is_some();
            let mut t = alloc::vec![I | if sigue { ENCADENA } else { 0 } | self.numero];
            t.extend_from_slice(trozo);
            let mut r = self.bloque(t.clone(), R_NAK, canal)?;
            // Un ACK del bloque anterior pide repetir este.
            let mut veces = 0;
            while r[0] == R_ACK | (self.numero ^ 1) && veces < REINTENTOS {
                veces += 1;
                r = self.bloque(t.clone(), R_NAK, canal)?;
            }
            if sigue {
                if r[0] != R_ACK | self.numero {
                    return Err(mal());
                }
                self.numero ^= 1;
                continue;
            }
            break r;
        };
        let mut respuesta = Vec::new();
        loop {
            let pcb = r[0];
            if pcb & !(ENCADENA | 1) != I || pcb & 1 != self.numero {
                return Err(mal());
            }
            self.numero ^= 1;
            respuesta.extend_from_slice(&r[1..]);
            if pcb & ENCADENA == 0 {
                return Ok(respuesta);
            }
            if respuesta.len() > MAX_RESPUESTA {
                return Err(Fallo::protocolo("la tarjeta no termina de contestar"));
            }
            r = self.bloque(alloc::vec![R_ACK | self.numero], R_ACK, canal)?;
        }
    }
}

/// El lado de la tarjeta: convierte las tramas del lector en APDU.
#[derive(Default)]
pub struct Tarjeta {
    /// Lo que va llegando encadenado.
    apdu: Vec<u8>,
    ultima: Vec<u8>,
    soltada: bool,
}

impl Tarjeta {
    /// Si el lector mandó S(DESELECT).
    pub fn soltada(&self) -> bool {
        self.soltada
    }

    /// La trama con que se contesta a `trama`; `None` si no se contesta.
    pub fn atender(&mut self, trama: &[u8], contestar: &mut dyn FnMut(&[u8]) -> Vec<u8>) -> Option<Vec<u8>> {
        let (&pcb, datos) = trama.split_first()?;
        if pcb == RATS {
            (self.apdu, self.soltada) = (Vec::new(), false);
            self.ultima = ATS.to_vec();
        } else if pcb & !(ENCADENA | 1) == I {
            if self.apdu.len() + datos.len() > MAX_RESPUESTA {
                return None;
            }
            self.apdu.extend_from_slice(datos);
            self.ultima = if pcb & ENCADENA != 0 {
                alloc::vec![R_ACK | pcb & 1]
            } else {
                let mut r = alloc::vec![I | pcb & 1];
                r.extend(contestar(&core::mem::take(&mut self.apdu)));
                r
            };
        } else if pcb & !1 == R_NAK || pcb & !1 == R_ACK {
            // Se repite lo último.
        } else if pcb == S_SOLTAR {
            self.soltada = true;
            self.ultima = alloc::vec![S_SOLTAR];
        } else {
            return None;
        }
        (!self.ultima.is_empty()).then(|| self.ultima.clone())
    }
}

/// Que el plazo haya vencido no es un error al esperar a un lector.
pub fn es_plazo(f: &Fallo) -> bool {
    f.causa == Causa::PlazoVencido
}
