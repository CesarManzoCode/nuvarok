//! El protocolo de bloques T=1 (ISO/IEC 7816-3), para los lectores que solo
//! llevan bloques: encadenamiento, repetición, WTX, IFS y resincronización.

use alloc::vec::Vec;

use controlador::Fallo;

const R: u8 = 0x80;
const S: u8 = 0xc0;
const S_RESPUESTA: u8 = 0x20;
const MAS: u8 = 0x20;
const ERROR_EDC: u8 = 0x01;
const ERROR_OTRO: u8 = 0x02;
const S_RESINCRONIZAR: u8 = 0x00;
const S_IFS: u8 = 0x01;
const S_ABORTAR: u8 = 0x02;
const S_WTX: u8 = 0x03;

/// Lo que se ofrece recibir por bloque.
pub const IFSD: u8 = 254;
const REINTENTOS: u32 = 3;
const RESINCRONIZACIONES: u32 = 3;
/// Tope de una respuesta entera.
const MAX_RESPUESTA: usize = 65_536 + 2;
/// Bloques de un intercambio como mucho.
const MAX_BLOQUES: u32 = 4_096;

/// Manda un bloque y trae el de la tarjeta; `espera` multiplica el tiempo de
/// bloque (0, el normal).
pub type Canal<'a> = dyn FnMut(&[u8], u8) -> Result<Vec<u8>, Fallo> + 'a;

#[derive(Clone, Copy, Debug)]
pub struct T1 {
    ns: u8,
    nr: u8,
    ifsc: usize,
    crc: bool,
}

/// CRC de la ISO/IEC 13239, como lo usa T=1.
fn crc(datos: &[u8]) -> [u8; 2] {
    let mut v = 0xffffu16;
    for &b in datos {
        v ^= u16::from(b);
        for _ in 0..8 {
            v = if v & 1 != 0 { v >> 1 ^ 0x8408 } else { v >> 1 };
        }
    }
    v.to_be_bytes()
}

impl T1 {
    pub fn nuevo(ifsc: Option<u8>, con_crc: bool) -> T1 {
        let ifsc = match ifsc {
            Some(v @ 1..=254) => usize::from(v),
            _ => 32,
        };
        T1 { ns: 0, nr: 0, ifsc, crc: con_crc }
    }

    pub fn bloque(&self, pcb: u8, datos: &[u8]) -> Vec<u8> {
        let mut b = Vec::with_capacity(datos.len() + 5);
        // NAD 0; el largo ya viene acotado por IFSC.
        b.extend_from_slice(&[0, pcb, datos.len() as u8]);
        b.extend_from_slice(datos);
        if self.crc {
            let c = crc(&b);
            b.extend_from_slice(&c);
        } else {
            let lrc = b.iter().fold(0, |x, v| x ^ v);
            b.push(lrc);
        }
        b
    }

    /// `(PCB, datos)` de un bloque bien formado; si no, qué error contestar.
    fn leer(&self, b: &[u8]) -> Result<(u8, Vec<u8>), u8> {
        let cola = if self.crc { 2 } else { 1 };
        let [nad, pcb, largo, ..] = *b else { return Err(ERROR_OTRO) };
        let total = 3 + usize::from(largo) + cola;
        if nad != 0 || largo == 0xff || b.len() < total {
            return Err(ERROR_OTRO);
        }
        let (cuerpo, edc) = (&b[..total - cola], &b[total - cola..total]);
        let bien = if self.crc { edc == crc(cuerpo) } else { edc == [cuerpo.iter().fold(0, |x, v| x ^ v)] };
        if !bien {
            return Err(ERROR_EDC);
        }
        Ok((pcb, cuerpo[3..].to_vec()))
    }

    /// Ofrece a la tarjeta bloques de hasta `IFSD` bytes.
    pub fn pedir_ifsd(&mut self, canal: &mut Canal<'_>) -> Result<(), Fallo> {
        let pedido = self.bloque(S | S_IFS, &[IFSD]);
        for _ in 0..REINTENTOS {
            let r = canal(&pedido, 0)?;
            if let Ok((pcb, datos)) = self.leer(&r)
                && pcb == S | S_RESPUESTA | S_IFS
                && datos == [IFSD]
            {
                return Ok(());
            }
        }
        Err(Fallo::protocolo("la tarjeta no aceptó el tamaño de bloque"))
    }

    /// La primera parte de una APDU como bloque I, sin mandarlo: para el PIN en
    /// el lector, que lo manda él.
    pub fn prologo(&self, apdu: &[u8]) -> Result<[u8; 3], Fallo> {
        if apdu.len() > self.ifsc {
            return Err(Fallo::no_soportado("pedir el PIN con una APDU mayor que un bloque de la tarjeta"));
        }
        Ok([0, self.ns << 6, apdu.len() as u8])
    }

    pub fn intercambiar(&mut self, apdu: &[u8], canal: &mut Canal<'_>) -> Result<Vec<u8>, Fallo> {
        self.conversar(apdu, None, canal)
    }

    /// Como `intercambiar`, cuando el primer bloque ya lo mandó el lector y
    /// `llegado` es lo que contestó la tarjeta.
    pub fn seguir(&mut self, apdu: &[u8], llegado: Vec<u8>, canal: &mut Canal<'_>) -> Result<Vec<u8>, Fallo> {
        self.conversar(apdu, Some(llegado), canal)
    }

    fn bloque_i(&self, apdu: &[u8], desde: usize) -> (Vec<u8>, usize) {
        let resto = apdu.get(desde..).unwrap_or_default();
        let n = resto.len().min(self.ifsc);
        let mas = if n < resto.len() { MAS } else { 0 };
        (self.bloque(self.ns << 6 | mas, resto.get(..n).unwrap_or_default()), n)
    }

    fn conversar(&mut self, apdu: &[u8], mut llegado: Option<Vec<u8>>, canal: &mut Canal<'_>) -> Result<Vec<u8>, Fallo> {
        let mut enviado = 0;
        let (mut actual, mut en_vuelo) = self.bloque_i(apdu, 0);
        let mut respuesta = Vec::new();
        let mut recibiendo = false;
        let (mut errores, mut resincronizaciones, mut espera) = (0u32, 0u32, 0u8);
        let mut resincronizando = false;
        for _ in 0..MAX_BLOQUES {
            let crudo = match llegado.take() {
                Some(c) => Ok(c),
                None => canal(&actual, core::mem::take(&mut espera)),
            };
            // Lo que el lector no pudo traer se trata como un bloque roto.
            let leido = match &crudo {
                Ok(c) => self.leer(c),
                Err(_) => Err(ERROR_OTRO),
            };
            let (pcb, datos) = match leido {
                Ok(v) => v,
                Err(que) => {
                    errores += 1;
                    if errores < REINTENTOS && !resincronizando {
                        actual = self.bloque(R | self.nr << 4 | que, &[]);
                        continue;
                    }
                    resincronizaciones += 1;
                    if resincronizaciones > RESINCRONIZACIONES {
                        return Err(crudo.err().unwrap_or_else(|| {
                            Fallo::protocolo("la tarjeta dejó de entenderse: apáguela y vuelva a encenderla")
                        }));
                    }
                    resincronizando = true;
                    errores = 0;
                    actual = self.bloque(S | S_RESINCRONIZAR, &[]);
                    continue;
                }
            };
            if resincronizando {
                if pcb == S | S_RESPUESTA | S_RESINCRONIZAR {
                    // Se empieza la APDU de nuevo.
                    (self.ns, self.nr) = (0, 0);
                    (enviado, recibiendo, resincronizando) = (0, false, false);
                    respuesta.clear();
                    (actual, en_vuelo) = self.bloque_i(apdu, 0);
                } else {
                    llegado = Some(Vec::new());
                }
                continue;
            }
            if pcb & 0xc0 == S {
                let tipo = pcb & 0x1f;
                if pcb & S_RESPUESTA != 0 {
                    errores += 1;
                    actual = self.bloque(R | self.nr << 4 | ERROR_OTRO, &[]);
                    continue;
                }
                match (tipo, datos.as_slice()) {
                    (S_WTX, [veces]) => espera = *veces,
                    (S_IFS, [v @ 1..=254]) => self.ifsc = usize::from(*v),
                    (S_ABORTAR, []) => {
                        let fin = self.bloque(S | S_RESPUESTA | S_ABORTAR, &[]);
                        let _ = canal(&fin, 0);
                        return Err(Fallo::protocolo("la tarjeta abortó el intercambio"));
                    }
                    _ => {
                        errores += 1;
                        actual = self.bloque(R | self.nr << 4 | ERROR_OTRO, &[]);
                        continue;
                    }
                }
                actual = self.bloque(S | S_RESPUESTA | tipo, &datos);
                continue;
            }
            if pcb & 0xc0 == R {
                errores += 1;
                if errores >= REINTENTOS {
                    llegado = Some(Vec::new());
                    continue;
                }
                let pide = pcb >> 4 & 1;
                if recibiendo {
                    actual = self.bloque(R | self.nr << 4, &[]);
                } else if pide != self.ns && enviado + en_vuelo < apdu.len() {
                    // Recibió el bloque: va el siguiente.
                    errores = 0;
                    self.ns ^= 1;
                    enviado += en_vuelo;
                    (actual, en_vuelo) = self.bloque_i(apdu, enviado);
                } else {
                    (actual, _) = self.bloque_i(apdu, enviado);
                }
                continue;
            }
            // Bloque I.
            if !recibiendo {
                // El primero de la tarjeta confirma el último mandado.
                self.ns ^= 1;
                recibiendo = true;
            }
            if pcb >> 6 & 1 != self.nr {
                errores += 1;
                if errores >= REINTENTOS {
                    llegado = Some(Vec::new());
                    continue;
                }
                actual = self.bloque(R | self.nr << 4 | ERROR_OTRO, &[]);
                continue;
            }
            errores = 0;
            self.nr ^= 1;
            if respuesta.len() + datos.len() > MAX_RESPUESTA {
                return Err(Fallo::protocolo("la tarjeta no termina de contestar"));
            }
            respuesta.extend_from_slice(&datos);
            if pcb & MAS == 0 {
                return Ok(respuesta);
            }
            actual = self.bloque(R | self.nr << 4, &[]);
        }
        Err(Fallo::protocolo("el intercambio T=1 no termina"))
    }
}
