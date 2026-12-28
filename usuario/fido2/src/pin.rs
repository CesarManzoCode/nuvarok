//! El PIN de la llave: los protocolos PIN/UV 1 y 2, ponerlo y cambiarlo, y
//! conseguir el permiso (pinUvAuthToken) que autoriza las demás órdenes.

use alloc::format;
use alloc::vec::Vec;

use controlador::{Causa, Fallo};
use cripto::aes::Aes;
use cripto::ec::{self, Curva};
use cripto::{Algoritmo, Hash, hkdf, hmac};

use crate::cbor::Valor;
use crate::ctap2::{Informacion, mapa, pedir};
use crate::{LlaveFido, PLAZO_MS, PLAZO_TOQUE_MS, azar};

const CLIENTE_PIN: u8 = 0x06;

const INTENTOS: i64 = 0x01;
const CLAVE: i64 = 0x02;
const PONER: i64 = 0x03;
const CAMBIAR: i64 = 0x04;
const PERMISO_VIEJO: i64 = 0x05;
const PERMISO_CON_UV: i64 = 0x06;
const INTENTOS_UV: i64 = 0x07;
const PERMISO_CON_PIN: i64 = 0x09;

/// Para qué sirve un permiso; se combinan sumando.
pub mod para {
    pub const CREAR: u8 = 0x01;
    pub const FIRMAR: u8 = 0x02;
    pub const GESTIONAR: u8 = 0x04;
    pub const HUELLAS: u8 = 0x08;
    pub const BLOBS: u8 = 0x10;
    pub const CONFIGURAR: u8 = 0x20;
}

/// El permiso ya descifrado.
pub struct Permiso {
    protocolo: u8,
    token: Vec<u8>,
}

impl Drop for Permiso {
    fn drop(&mut self) {
        cripto::borrar(&mut self.token);
    }
}

impl Permiso {
    pub fn protocolo(&self) -> i64 {
        i64::from(self.protocolo)
    }

    /// El `pinUvAuthParam` de un mensaje.
    pub fn autorizar(&self, mensaje: &[u8]) -> Vec<u8> {
        autenticar(self.protocolo, &self.token, mensaje)
    }
}

fn autenticar(protocolo: u8, clave: &[u8], mensaje: &[u8]) -> Vec<u8> {
    let clave = &clave[..clave.len().min(32)];
    let mut h = hmac(Algoritmo::Sha256, clave, mensaje);
    if protocolo == 1 {
        h.truncate(16);
    }
    h
}

fn cbc_cifrar(aes: &Aes, iv: [u8; 16], datos: &mut [u8]) {
    let mut anterior = iv;
    for bloque in datos.as_chunks_mut::<16>().0 {
        bloque.iter_mut().zip(anterior).for_each(|(b, a)| *b ^= a);
        aes.cifrar_bloque(bloque);
        anterior = *bloque;
    }
}

fn cbc_descifrar(aes: &Aes, iv: [u8; 16], datos: &mut [u8]) {
    let mut anterior = iv;
    for bloque in datos.as_chunks_mut::<16>().0 {
        let cifrado = *bloque;
        aes.descifrar_bloque(bloque);
        bloque.iter_mut().zip(anterior).for_each(|(b, a)| *b ^= a);
        anterior = cifrado;
    }
}

/// El secreto compartido de un intercambio y nuestra clave pública.
pub(crate) struct Secreto {
    pub(crate) protocolo: u8,
    /// Protocolo 1: 32 bytes. Protocolo 2: la de HMAC y la de AES.
    clave: Vec<u8>,
    publica: Vec<u8>,
}

impl Drop for Secreto {
    fn drop(&mut self) {
        cripto::borrar(&mut self.clave);
    }
}

impl Secreto {
    fn aes(&self) -> Result<Aes, Fallo> {
        let clave = if self.protocolo == 2 { self.clave.get(32..) } else { Some(&self.clave[..]) };
        Aes::nuevo(clave.unwrap_or_default()).map_err(|e| Fallo::protocolo(format!("clave compartida: {}", e)))
    }

    /// `datos` mide un múltiplo de 16.
    pub(crate) fn cifrar(&self, datos: &[u8]) -> Result<Vec<u8>, Fallo> {
        let mut iv = [0u8; 16];
        let mut salida = datos.to_vec();
        if self.protocolo == 2 {
            azar(&mut iv)?;
        }
        cbc_cifrar(&self.aes()?, iv, &mut salida);
        if self.protocolo == 2 {
            salida.splice(..0, iv);
        }
        Ok(salida)
    }

    pub(crate) fn descifrar(&self, datos: &[u8]) -> Result<Vec<u8>, Fallo> {
        let mal = || Fallo::protocolo("la llave mandó un cifrado de mal tamaño");
        let (iv, cifrado) = if self.protocolo == 2 {
            let (iv, r) = datos.split_first_chunk::<16>().ok_or_else(mal)?;
            (*iv, r)
        } else {
            ([0; 16], datos)
        };
        if cifrado.is_empty() || !cifrado.len().is_multiple_of(16) {
            return Err(mal());
        }
        let mut claro = cifrado.to_vec();
        cbc_descifrar(&self.aes()?, iv, &mut claro);
        Ok(claro)
    }

    pub(crate) fn autenticar(&self, mensaje: &[u8]) -> Vec<u8> {
        autenticar(self.protocolo, &self.clave, mensaje)
    }

    /// Nuestra clave como COSE_Key.
    pub(crate) fn cose(&self) -> Valor {
        let (x, y) = self.publica.get(1..65).map_or((&[][..], &[][..]), |p| p.split_at(32));
        Valor::Mapa(alloc::vec![
            (Valor::Entero(1), Valor::Entero(2)),
            (Valor::Entero(3), Valor::Entero(-25)),
            (Valor::Entero(-1), Valor::Entero(1)),
            (Valor::Entero(-2), Valor::bytes(x)),
            (Valor::Entero(-3), Valor::bytes(y)),
        ])
    }
}

/// El protocolo PIN/UV que prefiere la llave de los que aquí se hablan.
pub(crate) fn protocolo(info: &Informacion) -> u8 {
    info.protocolos_pin.iter().find_map(|&p| u8::try_from(p).ok().filter(|p| matches!(p, 1 | 2))).unwrap_or(1)
}

fn sub(llave: &dyn LlaveFido, protocolo: u8, suborden: i64, mut mas: Vec<(i64, Option<Valor>)>, plazo_ms: u32) -> Result<Valor, Fallo> {
    let mut campos = alloc::vec![(1, Some(Valor::Entero(i64::from(protocolo)))), (2, Some(Valor::Entero(suborden)))];
    campos.append(&mut mas);
    pedir(llave, CLIENTE_PIN, Some(&mapa(campos)), plazo_ms)
}

/// Acuerda una clave con la llave (ECDH P-256).
pub(crate) fn acordar(llave: &dyn LlaveFido, p: u8) -> Result<Secreto, Fallo> {
    let r = sub(llave, p, CLAVE, Vec::new(), PLAZO_MS)?;
    let suya = r.clave(1).ok_or_else(|| Fallo::protocolo("la llave no mandó su clave"))?;
    let (Some(x), Some(y)) = (suya.clave(-2).and_then(Valor::como_bytes), suya.clave(-3).and_then(Valor::como_bytes)) else {
        return Err(Fallo::protocolo("la clave de la llave está incompleta"));
    };
    let mut punto = alloc::vec![4u8];
    punto.extend_from_slice(x);
    punto.extend_from_slice(y);
    let mut privada = [0u8; 32];
    // Un escalar al azar casi siempre vale; si no, se saca otro.
    let publica = loop {
        azar(&mut privada)?;
        if let Some(p) = ec::publica(Curva::P256, &privada) {
            break p;
        }
    };
    let z = ec::acordar(Curva::P256, &privada, &punto).ok_or_else(|| Fallo::protocolo("la clave de la llave no está en la curva"));
    cripto::borrar(&mut privada);
    let mut z = z?;
    let clave = if p == 2 {
        let prk = hkdf::extraer(Hash::Sha256, &[0; 32], &z);
        let parte = |info: &[u8]| hkdf::expandir(Hash::Sha256, &prk, info, 32).map_err(|e| Fallo::protocolo(format!("derivar la clave: {}", e)));
        let mut k = parte(b"CTAP2 HMAC key")?;
        k.extend_from_slice(&parte(b"CTAP2 AES key")?);
        k
    } else {
        cripto::sha256(&z).to_vec()
    };
    cripto::borrar(&mut z);
    Ok(Secreto { protocolo: p, clave, publica })
}

/// Intentos de PIN que quedan, y si antes hay que sacar y volver a poner la
/// llave.
pub fn intentos(llave: &dyn LlaveFido, info: &Informacion) -> Result<(u32, bool), Fallo> {
    let r = sub(llave, protocolo(info), INTENTOS, Vec::new(), PLAZO_MS)?;
    let n = r.clave(3).and_then(Valor::entero).ok_or_else(|| Fallo::protocolo("la llave no dijo los intentos"))?;
    Ok((u32::try_from(n).unwrap_or(0), r.clave(4).and_then(Valor::logico).unwrap_or(false)))
}

/// Intentos de la verificación propia (huella) que quedan.
pub fn intentos_uv(llave: &dyn LlaveFido, info: &Informacion) -> Result<u32, Fallo> {
    let r = sub(llave, protocolo(info), INTENTOS_UV, Vec::new(), PLAZO_MS)?;
    let n = r.clave(5).and_then(Valor::entero).ok_or_else(|| Fallo::protocolo("la llave no dijo los intentos"))?;
    Ok(u32::try_from(n).unwrap_or(0))
}

/// El PIN, relleno con ceros hasta 64 bytes.
fn rellenar(info: &Informacion, pin: &str) -> Result<[u8; 64], Fallo> {
    let minimo = info.pin_minimo.unwrap_or(4);
    if (pin.chars().count() as u64) < minimo || pin.len() > 63 || pin.ends_with('\0') {
        return Err(Fallo::nuevo(Causa::Argumento, format!("el PIN va de {} caracteres a 63 bytes", minimo)));
    }
    let mut r = [0u8; 64];
    r[..pin.len()].copy_from_slice(pin.as_bytes());
    Ok(r)
}

fn prueba(secreto: &Secreto, pin: &str) -> Result<Vec<u8>, Fallo> {
    let mut h = cripto::sha256(pin.as_bytes());
    let r = secreto.cifrar(&h[..16]);
    cripto::borrar(&mut h);
    r
}

/// Pone el primer PIN.
pub fn poner(llave: &dyn LlaveFido, info: &Informacion, pin: &str) -> Result<(), Fallo> {
    let mut relleno = rellenar(info, pin)?;
    let s = acordar(llave, protocolo(info))?;
    let nuevo = s.cifrar(&relleno);
    cripto::borrar(&mut relleno);
    let nuevo = nuevo?;
    let firma = s.autenticar(&nuevo);
    let campos = alloc::vec![(3, Some(s.cose())), (4, Some(Valor::Bytes(firma))), (5, Some(Valor::Bytes(nuevo)))];
    sub(llave, s.protocolo, PONER, campos, PLAZO_MS).map(|_| ())
}

pub fn cambiar(llave: &dyn LlaveFido, info: &Informacion, actual: &str, pin: &str) -> Result<(), Fallo> {
    let mut relleno = rellenar(info, pin)?;
    let s = acordar(llave, protocolo(info))?;
    let nuevo = s.cifrar(&relleno);
    cripto::borrar(&mut relleno);
    let nuevo = nuevo?;
    let vieja = prueba(&s, actual)?;
    let mut firmado = nuevo.clone();
    firmado.extend_from_slice(&vieja);
    let campos = alloc::vec![
        (3, Some(s.cose())),
        (4, Some(Valor::Bytes(s.autenticar(&firmado)))),
        (5, Some(Valor::Bytes(nuevo))),
        (6, Some(Valor::Bytes(vieja)))
    ];
    sub(llave, s.protocolo, CAMBIAR, campos, PLAZO_MS).map(|_| ())
}

fn leer_permiso(s: &Secreto, r: &Valor) -> Result<Permiso, Fallo> {
    let cifrado = r.clave(2).and_then(Valor::como_bytes).ok_or_else(|| Fallo::protocolo("la llave no mandó el permiso"))?;
    let token = s.descifrar(cifrado)?;
    if !matches!(token.len(), 16 | 32) {
        return Err(Fallo::protocolo("el permiso tiene un largo imposible"));
    }
    Ok(Permiso { protocolo: s.protocolo, token })
}

/// Consigue el permiso con el PIN. `rp` hace falta para crear y firmar.
pub fn permiso_con_pin(llave: &dyn LlaveFido, info: &Informacion, pin: &str, usos: u8, rp: Option<&str>) -> Result<Permiso, Fallo> {
    let s = acordar(llave, protocolo(info))?;
    let mut campos = alloc::vec![(3, Some(s.cose())), (6, Some(Valor::Bytes(prueba(&s, pin)?)))];
    // Las llaves 2.0 solo saben el permiso sin usos, que vale para todo lo suyo.
    let suborden = if info.opcion("pinUvAuthToken") == Some(true) {
        campos.push((9, Some(Valor::Entero(i64::from(usos)))));
        campos.push((10, rp.map(Valor::texto)));
        PERMISO_CON_PIN
    } else {
        PERMISO_VIEJO
    };
    let r = sub(llave, s.protocolo, suborden, campos, PLAZO_MS)?;
    leer_permiso(&s, &r)
}

/// Consigue el permiso con la verificación propia de la llave (huella, teclado).
pub fn permiso_con_uv(llave: &dyn LlaveFido, info: &Informacion, usos: u8, rp: Option<&str>) -> Result<Permiso, Fallo> {
    if info.opcion("uv") != Some(true) || info.opcion("pinUvAuthToken") != Some(true) {
        return Err(Fallo::no_soportado("verificar a la persona en una llave sin verificación propia"));
    }
    let s = acordar(llave, protocolo(info))?;
    let campos = alloc::vec![(3, Some(s.cose())), (9, Some(Valor::Entero(i64::from(usos)))), (10, rp.map(Valor::texto))];
    let r = sub(llave, s.protocolo, PERMISO_CON_UV, campos, PLAZO_TOQUE_MS)?;
    leer_permiso(&s, &r)
}
