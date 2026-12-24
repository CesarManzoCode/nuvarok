//! La capa de registros: trocear, cifrar y descifrar, en TLS 1.2 y 1.3.

use alloc::vec;
use alloc::vec::Vec;

use cripto::chacha;
use cripto::gcm::Gcm;

use super::{ErrorTls, Suite, expandir_etiqueta};
use crate::Transporte;

pub(super) const CAMBIO: u8 = 20;
pub(super) const ALERTA: u8 = 21;
pub(super) const MANEJO: u8 = 22;
pub(super) const DATOS: u8 = 23;

/// Lo que mide como mucho el contenido de un registro.
const CLARO_MAXIMO: usize = 1 << 14;
const ETIQUETA: usize = 16;
/// Lo que se le pide de una vez al transporte.
const ADELANTO: usize = 32 * 1024;

enum Cifra {
    Gcm(Gcm),
    Chacha([u8; 32]),
}

/// La cifra de un sentido y su cuenta de registros.
pub(super) struct Proteccion {
    cifra: Cifra,
    iv: [u8; 12],
    secuencia: u64,
    tls13: bool,
}

impl Proteccion {
    /// Con la clave y la parte fija del nonce (12 bytes, o 4 en GCM de 1.2).
    pub fn nueva(suite: &Suite, clave: &[u8], fijo: &[u8]) -> Result<Proteccion, ErrorTls> {
        let mal = ErrorTls::Protocolo("claves de largo inesperado");
        let cifra = if suite.chacha {
            Cifra::Chacha(clave.try_into().map_err(|_| mal)?)
        } else {
            Cifra::Gcm(Gcm::nuevo(clave).map_err(|_| mal)?)
        };
        let mut iv = [0; 12];
        iv.get_mut(..fijo.len()).ok_or(mal)?.copy_from_slice(fijo);
        Ok(Proteccion { cifra, iv, secuencia: 0, tls13: suite.tls13 })
    }

    /// Las de TLS 1.3, de un secreto de tráfico.
    pub fn de_secreto(suite: &Suite, secreto: &[u8]) -> Result<Proteccion, ErrorTls> {
        let clave = expandir_etiqueta(suite.hash, secreto, b"key", &[], suite.largo_clave())?;
        let iv = expandir_etiqueta(suite.hash, secreto, b"iv", &[], 12)?;
        Proteccion::nueva(suite, &clave, &iv)
    }

    /// Si en este modo una parte del nonce viaja en el registro.
    fn explicito(&self) -> bool {
        !self.tls13 && matches!(self.cifra, Cifra::Gcm(_))
    }

    fn nonce(&self) -> [u8; 12] {
        let mut n = self.iv;
        let s = self.secuencia.to_be_bytes();
        if self.explicito() {
            n[4..].copy_from_slice(&s);
        } else {
            for (n, s) in n[4..].iter_mut().zip(s) {
                *n ^= s;
            }
        }
        n
    }

    fn avanzar(&mut self) -> Result<(), ErrorTls> {
        self.secuencia = self.secuencia.checked_add(1).ok_or(ErrorTls::Protocolo("se agotaron los registros"))?;
        Ok(())
    }

    fn aad_12(&self, tipo: u8, largo: usize) -> [u8; 13] {
        let mut a = [0; 13];
        a[..8].copy_from_slice(&self.secuencia.to_be_bytes());
        a[8] = tipo;
        a[9..11].copy_from_slice(&[3, 3]);
        a[11..].copy_from_slice(&(largo as u16).to_be_bytes());
        a
    }

    /// El registro cifrado, con su cabecera.
    fn sellar(&mut self, tipo: u8, datos: &[u8]) -> Result<Vec<u8>, ErrorTls> {
        let nonce = self.nonce();
        let explicito = if self.explicito() { 8 } else { 0 };
        let interior = datos.len() + usize::from(self.tls13);
        let largo = explicito + interior + ETIQUETA;
        let mut r = Vec::with_capacity(5 + largo);
        r.extend_from_slice(&[if self.tls13 { DATOS } else { tipo }, 3, 3]);
        r.extend_from_slice(&(largo as u16).to_be_bytes());
        r.extend_from_slice(&nonce[12 - explicito..]);
        let desde = r.len();
        r.extend_from_slice(datos);
        let mut aad = [0u8; 13];
        let aad: &[u8] = if self.tls13 {
            r.push(tipo);
            aad[..5].copy_from_slice(&r[..5]);
            &aad[..5]
        } else {
            aad = self.aad_12(tipo, datos.len());
            &aad
        };
        let marca = match &self.cifra {
            Cifra::Gcm(g) => g.cifrar(&nonce, aad, &mut r[desde..]),
            Cifra::Chacha(k) => chacha::cifrar(k, &nonce, aad, &mut r[desde..]),
        };
        r.extend_from_slice(&marca);
        self.avanzar()?;
        Ok(r)
    }

    /// Descifra el cuerpo de un registro; devuelve su tipo y su contenido.
    fn abrir(&mut self, cabecera: &[u8; 5], mut cuerpo: Vec<u8>) -> Result<(u8, Vec<u8>), ErrorTls> {
        let explicito = if self.explicito() { 8 } else { 0 };
        let largo = cuerpo.len().checked_sub(explicito + ETIQUETA).ok_or(ErrorTls::Autenticidad)?;
        let mut nonce = self.nonce();
        nonce[12 - explicito..].copy_from_slice(if explicito > 0 { &cuerpo[..explicito] } else { &[] });
        let marca = cuerpo.split_off(explicito + largo);
        cuerpo.drain(..explicito);
        let aad_12;
        let aad: &[u8] = if self.tls13 {
            cabecera
        } else {
            aad_12 = self.aad_12(cabecera[0], largo);
            &aad_12
        };
        let bien = match &self.cifra {
            Cifra::Gcm(g) => g.descifrar(&nonce, aad, &mut cuerpo, &marca),
            Cifra::Chacha(k) => chacha::descifrar(k, &nonce, aad, &mut cuerpo, &marca),
        };
        if !bien {
            return Err(ErrorTls::Autenticidad);
        }
        self.avanzar()?;
        if !self.tls13 {
            return Ok((cabecera[0], cuerpo));
        }
        // El tipo verdadero es el último byte que no es relleno.
        while let Some(tipo) = cuerpo.pop() {
            if tipo != 0 {
                return Ok((tipo, cuerpo));
            }
        }
        Err(ErrorTls::Protocolo("registro sin tipo"))
    }
}

pub(super) struct Canal<T: Transporte> {
    transporte: T,
    pub lectura: Option<Proteccion>,
    pub escritura: Option<Proteccion>,
    /// Si ya salió el primer saludo.
    saludado: bool,
    /// Lo leído del transporte sin gastar, todavía cifrado: cada lectura es un
    /// viaje al servicio de red y un registro serían dos.
    adelanto: Vec<u8>,
    desde: usize,
    hasta: usize,
}

impl<T: Transporte> Canal<T> {
    pub fn nuevo(transporte: T) -> Canal<T> {
        let adelanto = vec![0; ADELANTO];
        Canal { transporte, lectura: None, escritura: None, saludado: false, adelanto, desde: 0, hasta: 0 }
    }

    fn escribir_todo(&mut self, mut datos: &[u8]) -> Result<(), ErrorTls> {
        while !datos.is_empty() {
            let n = self.transporte.escribir(datos).map_err(ErrorTls::Transporte)?;
            if n == 0 {
                return Err(ErrorTls::Cortado);
            }
            datos = datos.get(n..).ok_or(ErrorTls::Protocolo("el transporte dice haber escrito de más"))?;
        }
        Ok(())
    }

    fn leer_todo(&mut self, mut destino: &mut [u8]) -> Result<(), ErrorTls> {
        while !destino.is_empty() {
            if self.desde == self.hasta {
                let n = self.transporte.leer(&mut self.adelanto).map_err(ErrorTls::Transporte)?;
                if n == 0 {
                    return Err(ErrorTls::Cortado);
                }
                if n > self.adelanto.len() {
                    return Err(ErrorTls::Protocolo("el transporte dice haber leído de más"));
                }
                (self.desde, self.hasta) = (0, n);
            }
            let n = destino.len().min(self.hasta - self.desde);
            destino[..n].copy_from_slice(&self.adelanto[self.desde..self.desde + n]);
            self.desde += n;
            destino = &mut destino[n..];
        }
        Ok(())
    }

    pub fn enviar(&mut self, tipo: u8, datos: &[u8]) -> Result<(), ErrorTls> {
        for parte in datos.chunks(CLARO_MAXIMO) {
            let registro = match &mut self.escritura {
                Some(p) => p.sellar(tipo, parte)?,
                None => {
                    // El primer saludo sale como 1.0, por los intermediarios
                    // viejos; lo demás ya tiene que decir 1.2.
                    let mut r = vec![tipo, 3, if self.saludado { 3 } else { 1 }];
                    self.saludado = true;
                    r.extend_from_slice(&(parte.len() as u16).to_be_bytes());
                    r.extend_from_slice(parte);
                    r
                }
            };
            self.escribir_todo(&registro)?;
        }
        Ok(())
    }

    /// El registro que sigue, ya descifrado.
    pub fn recibir(&mut self) -> Result<(u8, Vec<u8>), ErrorTls> {
        let mut cabecera = [0u8; 5];
        self.leer_todo(&mut cabecera)?;
        let largo = usize::from(u16::from_be_bytes([cabecera[3], cabecera[4]]));
        if cabecera[1] != 3 || largo > CLARO_MAXIMO + 2048 {
            return Err(ErrorTls::Protocolo("eso no es un registro TLS"));
        }
        let mut cuerpo = vec![0u8; largo];
        self.leer_todo(&mut cuerpo)?;
        let (tipo, cuerpo) = match &mut self.lectura {
            // En 1.3 el aviso de cambio de cifrado va siempre sin cifrar.
            Some(p) if !(p.tls13 && cabecera[0] == CAMBIO) => {
                if p.tls13 && cabecera[0] != DATOS {
                    return Err(ErrorTls::Protocolo("registro sin cifrar donde no puede"));
                }
                p.abrir(&cabecera, cuerpo)?
            }
            _ => (cabecera[0], cuerpo),
        };
        if cuerpo.len() > CLARO_MAXIMO {
            return Err(ErrorTls::Protocolo("registro demasiado largo"));
        }
        Ok((tipo, cuerpo))
    }
}
