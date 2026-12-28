//! Cifrar y descifrar tramas 802.11 (MPDU) por software, para los chips que no lo
//! hacen o para los cifrados que no conocen: WEP, TKIP, CCMP, GCMP y BIP
//! (IEEE 802.11, 12.3 y 12.5). Lleva la cuenta de paquetes de cada sentido.

use alloc::vec::Vec;

use cripto::ccm::Ccm;
use cripto::cmac::Cmac;
use cripto::gcm::Gcm;
use cripto::rc4::Rc4;

use crate::{Cifrado, Mac};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorTrama {
    Corta,
    /// Con otra clave, o alterada.
    Autenticidad,
    /// Un número de paquete ya visto.
    Repetida,
    /// Se gastaron los números de paquete: hace falta otra clave.
    Agotada,
    /// La clave no es del largo de su cifrado.
    Clave,
}

/// Dónde está cada cosa en la cabecera de una trama.
struct Cabecera {
    largo: usize,
    tid: Option<u8>,
    gestion: bool,
}

fn cabecera(t: &[u8]) -> Option<Cabecera> {
    let fc = u16::from_le_bytes([*t.first()?, *t.get(1)?]);
    let gestion = fc & 0x000c == 0;
    let mut largo = 24;
    let mut tid = None;
    if !gestion {
        if fc & 0x0300 == 0x0300 {
            largo += 6;
        }
        if fc & 0x0088 == 0x0088 {
            tid = Some(*t.get(largo)? & 0xf);
            largo += 2;
        }
    }
    // El campo HT solo cuenta en gestión y en datos con QoS.
    if fc & 0x8000 != 0 && (gestion || tid.is_some()) {
        largo += 4;
    }
    (t.len() >= largo).then_some(Cabecera { largo, tid, gestion })
}

/// Los datos asociados de CCMP y GCMP: la cabecera con lo que puede cambiar en el
/// camino puesto a cero.
fn asociados(t: &[u8], c: &Cabecera) -> Vec<u8> {
    let fc = u16::from_le_bytes([t[0], t[1]]);
    // Reintento, energía y más datos; en los datos, el subtipo menos el bit de QoS;
    // y el de orden cuando hay QoS.
    let mut mascara: u16 = !0x3800;
    if !c.gestion {
        mascara &= !0x0070;
        if c.tid.is_some() {
            mascara &= !0x8000;
        }
    }
    let fc = (fc & mascara) | 0x4000;
    let mut a = Vec::with_capacity(32);
    a.extend_from_slice(&fc.to_le_bytes());
    a.extend_from_slice(&t[4..22]);
    // Del control de secuencia queda solo el fragmento.
    a.extend_from_slice(&[t[22] & 0x0f, 0]);
    if !c.gestion && fc & 0x0300 == 0x0300 {
        a.extend_from_slice(&t[24..30]);
    }
    if let Some(tid) = c.tid {
        a.extend_from_slice(&[tid, 0]);
    }
    a
}

/// Las repeticiones se llevan por TID, con uno aparte para la gestión y otro para
/// los datos sin QoS.
const CUENTAS: usize = 18;

fn cuenta_de(c: &Cabecera) -> usize {
    match (c.gestion, c.tid) {
        (true, _) => 17,
        (_, Some(t)) => usize::from(t),
        _ => 16,
    }
}

enum Motor {
    Wep(Vec<u8>),
    Tkip { tk: [u8; 16], fase1: Option<(u32, Mac, [u16; 5])> },
    Ccm(Ccm, usize),
    Gcm(Gcm),
}

/// Una clave de datos en uso por el servicio.
pub struct Llave {
    motor: Motor,
    cifrado: Cifrado,
    indice: u8,
    /// Las de Michael: con cuál se manda y con cuál se recibe.
    michael: Option<([u8; 8], [u8; 8])>,
    /// El último número mandado y los últimos recibidos.
    enviado: u64,
    vistos: [Option<u64>; CUENTAS],
}

impl Drop for Llave {
    fn drop(&mut self) {
        match &mut self.motor {
            Motor::Wep(k) => cripto::borrar(k),
            Motor::Tkip { tk, .. } => cripto::borrar(tk),
            _ => {}
        }
        if let Some((a, b)) = &mut self.michael {
            cripto::borrar(a);
            cripto::borrar(b);
        }
    }
}

impl Llave {
    /// `clave` como la reparte el saludo. `punto`: si esta parte es el punto de
    /// acceso (en TKIP cambia cuál de las de Michael es la de mandar). `rsc`: el
    /// último número que mandó el otro.
    pub fn nueva(cifrado: Cifrado, indice: u8, clave: &[u8], rsc: u64, punto: bool) -> Result<Llave, ErrorTrama> {
        if clave.len() != cifrado.largo_clave() {
            return Err(ErrorTrama::Clave);
        }
        let mal = |_| ErrorTrama::Clave;
        let mut michael = None;
        let motor = match cifrado {
            Cifrado::Wep40 | Cifrado::Wep104 => Motor::Wep(clave.to_vec()),
            Cifrado::Tkip => {
                let (a, b) = (crate::primeros(&clave[16..24]), crate::primeros(&clave[24..32]));
                michael = Some(if punto { (a, b) } else { (b, a) });
                Motor::Tkip { tk: crate::primeros(clave), fase1: None }
            }
            Cifrado::Ccmp128 => Motor::Ccm(Ccm::nuevo(clave, 8).map_err(mal)?, 8),
            Cifrado::Ccmp256 => Motor::Ccm(Ccm::nuevo(clave, 16).map_err(mal)?, 16),
            Cifrado::Gcmp128 | Cifrado::Gcmp256 => Motor::Gcm(Gcm::nuevo(clave).map_err(mal)?),
            _ => return Err(ErrorTrama::Clave),
        };
        Ok(Llave { motor, cifrado, indice, michael, enviado: 0, vistos: [Some(rsc).filter(|r| *r != 0); CUENTAS] })
    }

    pub fn cifrado(&self) -> Cifrado {
        self.cifrado
    }

    pub fn indice(&self) -> u8 {
        self.indice
    }

    /// El último número mandado y el último recibido de cada TID.
    pub fn cuentas(&self) -> (u64, [u64; 16]) {
        (self.enviado, core::array::from_fn(|t| self.vistos[t].unwrap_or(0)))
    }

    /// El número para la próxima trama.
    pub fn siguiente(&mut self) -> Result<u64, ErrorTrama> {
        // WEP repite sus 24 bits; los demás no pueden repetir nunca.
        if self.enviado >= (1 << 48) - 1 {
            return Err(ErrorTrama::Agotada);
        }
        self.enviado += 1;
        Ok(self.enviado)
    }

    /// Lo que va delante de los datos cifrados con ese número.
    pub fn cabecera_de(&self, pn: u64) -> Vec<u8> {
        let p = pn.to_le_bytes();
        let id = self.indice << 6;
        match self.motor {
            Motor::Wep(_) => alloc::vec![p[2], p[1], p[0], id],
            // El segundo byte evita las claves débiles de RC4.
            Motor::Tkip { .. } => alloc::vec![p[1], (p[1] | 0x20) & 0x7f, p[0], id | 0x20, p[2], p[3], p[4], p[5]],
            _ => alloc::vec![p[0], p[1], 0, id | 0x20, p[2], p[3], p[4], p[5]],
        }
    }

    /// Cifra una trama entera (con su cabecera 802.11, sin FCS). En TKIP los datos
    /// ya llevan su MIC de Michael (`michael`).
    pub fn cifrar(&mut self, trama: &[u8]) -> Result<Vec<u8>, ErrorTrama> {
        let c = cabecera(trama).ok_or(ErrorTrama::Corta)?;
        let pn = self.siguiente()?;
        let mut s = Vec::with_capacity(trama.len() + 24);
        s.extend_from_slice(&trama[..c.largo]);
        s[1] |= 0x40;
        s.extend_from_slice(&self.cabecera_de(pn));
        let desde = s.len();
        s.extend_from_slice(&trama[c.largo..]);
        match &mut self.motor {
            Motor::Wep(k) => {
                let p = pn.to_le_bytes();
                let icv = crc32(&s[desde..]).to_le_bytes();
                s.extend_from_slice(&icv);
                Rc4::nuevo(&[&[p[2], p[1], p[0]][..], k].concat()).aplicar(&mut s[desde..]);
            }
            Motor::Tkip { tk, fase1 } => {
                let icv = crc32(&s[desde..]).to_le_bytes();
                s.extend_from_slice(&icv);
                let ta = crate::primeros(&trama[10..16]);
                Rc4::nuevo(&mezclar(tk, fase1, &ta, pn)).aplicar(&mut s[desde..]);
            }
            Motor::Ccm(ccm, m) => {
                let aad = asociados(&s, &c);
                let marca = ccm.cifrar(&nonce_ccm(&s, &c, pn), &aad, &mut s[desde..]).ok_or(ErrorTrama::Corta)?;
                s.extend_from_slice(&marca[..*m]);
            }
            Motor::Gcm(gcm) => {
                let aad = asociados(&s, &c);
                let marca = gcm.cifrar(&nonce_gcm(&s, pn), &aad, &mut s[desde..]);
                s.extend_from_slice(&marca);
            }
        }
        Ok(s)
    }

    /// Descifra y comprueba; contesta la trama sin nada del cifrado y su número. No
    /// mira repeticiones: eso va con `comprobar`, ya en orden.
    pub fn descifrar(&mut self, trama: &[u8]) -> Result<(Vec<u8>, u64), ErrorTrama> {
        let c = cabecera(trama).ok_or(ErrorTrama::Corta)?;
        let (delante, detras) = self.cifrado.agregados();
        let desde = c.largo + delante;
        if trama.len() < desde + detras {
            return Err(ErrorTrama::Corta);
        }
        let h = &trama[c.largo..desde];
        let mut datos = trama[desde..].to_vec();
        let pn = match &mut self.motor {
            Motor::Wep(k) => {
                Rc4::nuevo(&[&h[..3], k].concat()).aplicar(&mut datos);
                comprobar_icv(&mut datos)?;
                u64::from(h[2]) | (u64::from(h[1]) << 8) | (u64::from(h[0]) << 16)
            }
            Motor::Tkip { tk, fase1 } => {
                let pn = u64::from_le_bytes([h[2], h[0], h[4], h[5], h[6], h[7], 0, 0]);
                let ta = crate::primeros(&trama[10..16]);
                Rc4::nuevo(&mezclar(tk, fase1, &ta, pn)).aplicar(&mut datos);
                comprobar_icv(&mut datos)?;
                pn
            }
            motor => {
                let pn = numero_de(h);
                let marca = datos.split_off(datos.len() - detras);
                let aad = asociados(trama, &c);
                let bien = match motor {
                    Motor::Ccm(ccm, _) => ccm.descifrar(&nonce_ccm(trama, &c, pn), &aad, &mut datos, &marca),
                    Motor::Gcm(gcm) => gcm.descifrar(&nonce_gcm(trama, pn), &aad, &mut datos, &marca),
                    _ => false,
                };
                if !bien {
                    return Err(ErrorTrama::Autenticidad);
                }
                pn
            }
        };
        let mut s = trama[..c.largo].to_vec();
        s[1] &= !0x40;
        s.append(&mut datos);
        Ok((s, pn))
    }

    /// Si ese número es nuevo para su cuenta, lo anota. WEP no protege de esto.
    pub fn comprobar(&mut self, trama: &[u8], pn: u64) -> Result<(), ErrorTrama> {
        if matches!(self.motor, Motor::Wep(_)) {
            return Ok(());
        }
        let c = cabecera(trama).ok_or(ErrorTrama::Corta)?;
        let visto = &mut self.vistos[cuenta_de(&c)];
        if visto.is_some_and(|v| pn <= v) {
            return Err(ErrorTrama::Repetida);
        }
        *visto = Some(pn);
        Ok(())
    }

    /// El MIC de Michael de un MSDU, si el cifrado es TKIP. `mandar`: con la clave
    /// de mandar o con la de recibir.
    pub fn michael(&self, mandar: bool, destino: &Mac, origen: &Mac, prioridad: u8, datos: &[u8]) -> Option<[u8; 8]> {
        let (tx, rx) = self.michael.as_ref()?;
        Some(michael(if mandar { tx } else { rx }, destino, origen, prioridad, datos))
    }
}

/// El número de paquete de una cabecera de CCMP o GCMP.
pub fn numero_de(h: &[u8]) -> u64 {
    match h {
        [a, b, _, _, c, d, e, f, ..] => u64::from_le_bytes([*a, *b, *c, *d, *e, *f, 0, 0]),
        _ => 0,
    }
}

fn nonce_ccm(t: &[u8], c: &Cabecera, pn: u64) -> [u8; 13] {
    let mut n = [0u8; 13];
    n[0] = c.tid.unwrap_or(0) | (u8::from(c.gestion) << 4);
    n[1..7].copy_from_slice(&t[10..16]);
    n[7..].copy_from_slice(&pn.to_be_bytes()[2..]);
    n
}

fn nonce_gcm(t: &[u8], pn: u64) -> [u8; 12] {
    let mut n = [0u8; 12];
    n[..6].copy_from_slice(&t[10..16]);
    n[6..].copy_from_slice(&pn.to_be_bytes()[2..]);
    n
}

fn comprobar_icv(datos: &mut Vec<u8>) -> Result<(), ErrorTrama> {
    let corte = datos.len().checked_sub(4).ok_or(ErrorTrama::Corta)?;
    let icv = datos.split_off(corte);
    if crc32(datos).to_le_bytes()[..] == icv[..] { Ok(()) } else { Err(ErrorTrama::Autenticidad) }
}

/// El CRC-32 de Ethernet, que hace de ICV en WEP y TKIP.
fn crc32(datos: &[u8]) -> u32 {
    let mut c = u32::MAX;
    for &b in datos {
        c ^= u32::from(b);
        for _ in 0..8 {
            c = (c >> 1) ^ (0xedb8_8320 & 0u32.wrapping_sub(c & 1));
        }
    }
    !c
}

// --- TKIP -----------------------------------------------------------------------------------

/// Producto en GF(2^8) con el polinomio de AES.
const fn por(mut a: u8, mut b: u8) -> u8 {
    let mut r = 0;
    while b != 0 {
        if b & 1 != 0 {
            r ^= a;
        }
        a = (a << 1) ^ (if a & 0x80 != 0 { 0x1b } else { 0 });
        b >>= 1;
    }
    r
}

/// La caja S de AES: el inverso (x^254) y su transformación afín.
const fn caja_aes(x: u8) -> u8 {
    let mut inverso = 1u8;
    let mut i = 0;
    while i < 254 {
        inverso = por(inverso, x);
        i += 1;
    }
    inverso ^ inverso.rotate_left(1) ^ inverso.rotate_left(2) ^ inverso.rotate_left(3) ^ inverso.rotate_left(4) ^ 0x63
}

/// La tabla de 16 bits de TKIP: la caja S por 2 en el byte alto y por 3 en el bajo.
const CAJA: [u16; 256] = {
    let mut t = [0u16; 256];
    let mut i = 0;
    while i < 256 {
        let s = caja_aes(i as u8);
        t[i] = ((por(s, 2) as u16) << 8) | por(s, 3) as u16;
        i += 1;
    }
    t
};

fn sustituir(v: u16) -> u16 {
    CAJA[usize::from(v & 0xff)] ^ CAJA[usize::from(v >> 8)].swap_bytes()
}

fn par(b: &[u8; 16], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}

fn primera_fase(tk: &[u8; 16], ta: &Mac, iv32: u32) -> [u16; 5] {
    let mut p = [
        iv32 as u16,
        (iv32 >> 16) as u16,
        u16::from_le_bytes([ta[0], ta[1]]),
        u16::from_le_bytes([ta[2], ta[3]]),
        u16::from_le_bytes([ta[4], ta[5]]),
    ];
    for i in 0..8u16 {
        let j = usize::from(2 * (i & 1));
        for (k, base) in [0, 4, 8, 12, 0].into_iter().enumerate() {
            p[k] = p[k].wrapping_add(sustituir(p[(k + 4) % 5] ^ par(tk, base + j)));
        }
        p[4] = p[4].wrapping_add(i);
    }
    p
}

/// La clave RC4 de un paquete. Guarda la primera fase, que solo cambia cada 65536.
fn mezclar(tk: &[u8; 16], fase1: &mut Option<(u32, Mac, [u16; 5])>, ta: &Mac, pn: u64) -> [u8; 16] {
    let (iv32, iv16) = ((pn >> 16) as u32, pn as u16);
    let p1 = match fase1 {
        Some((i, m, p)) if *i == iv32 && m == ta => *p,
        _ => {
            let p = primera_fase(tk, ta, iv32);
            *fase1 = Some((iv32, *ta, p));
            p
        }
    };
    let mut p = [p1[0], p1[1], p1[2], p1[3], p1[4], p1[4].wrapping_add(iv16)];
    for i in 0..6 {
        p[i] = p[i].wrapping_add(sustituir(p[(i + 5) % 6] ^ par(tk, 2 * i)));
    }
    p[0] = p[0].wrapping_add((p[5] ^ par(tk, 12)).rotate_right(1));
    p[1] = p[1].wrapping_add((p[0] ^ par(tk, 14)).rotate_right(1));
    for i in 2..6 {
        p[i] = p[i].wrapping_add(p[i - 1].rotate_right(1));
    }
    let mut k = [0u8; 16];
    k[0] = (iv16 >> 8) as u8;
    k[1] = (k[0] | 0x20) & 0x7f;
    k[2] = iv16 as u8;
    k[3] = ((p[5] ^ par(tk, 0)) >> 1) as u8;
    for (i, v) in p.iter().enumerate() {
        k[4 + 2 * i..6 + 2 * i].copy_from_slice(&v.to_le_bytes());
    }
    k
}

/// El MIC de Michael sobre un MSDU (tras la cabecera LLC inclusive).
pub fn michael(clave: &[u8; 8], destino: &Mac, origen: &Mac, prioridad: u8, datos: &[u8]) -> [u8; 8] {
    let mut l = u32::from_le_bytes(crate::primeros(&clave[..4]));
    let mut r = u32::from_le_bytes(crate::primeros(&clave[4..]));
    let mut palabra = |p: [u8; 4]| {
        l ^= u32::from_le_bytes(p);
        r ^= l.rotate_left(17);
        l = l.wrapping_add(r);
        r ^= ((l & 0xff00_ff00) >> 8) | ((l & 0x00ff_00ff) << 8);
        l = l.wrapping_add(r);
        r ^= l.rotate_left(3);
        l = l.wrapping_add(r);
        r ^= l.rotate_right(2);
        l = l.wrapping_add(r);
    };
    let mut cabeza = [0u8; 16];
    cabeza[..6].copy_from_slice(destino);
    cabeza[6..12].copy_from_slice(origen);
    cabeza[12] = prioridad;
    for p in cabeza.as_chunks::<4>().0 {
        palabra(*p);
    }
    let (enteras, resto) = datos.as_chunks::<4>();
    for p in enteras {
        palabra(*p);
    }
    let mut ultima = [0u8; 4];
    ultima[..resto.len()].copy_from_slice(resto);
    ultima[resto.len()] = 0x5a;
    palabra(ultima);
    palabra([0; 4]);
    let mut m = [0u8; 8];
    m[..4].copy_from_slice(&l.to_le_bytes());
    m[4..].copy_from_slice(&r.to_le_bytes());
    m
}

// --- BIP ------------------------------------------------------------------------------------

/// Una clave de integridad de la gestión de grupo (IGTK) o de las balizas (BIGTK).
pub struct LlaveGestion {
    motor: MotorBip,
    cifrado: Cifrado,
    indice: u8,
    enviado: u64,
    visto: Option<u64>,
}

enum MotorBip {
    Cmac(Cmac),
    Gmac(Gcm),
}

const MMIE: u8 = 76;

impl LlaveGestion {
    pub fn nueva(cifrado: Cifrado, indice: u8, clave: &[u8], ipn: u64) -> Result<LlaveGestion, ErrorTrama> {
        if clave.len() != cifrado.largo_clave() {
            return Err(ErrorTrama::Clave);
        }
        let mal = |_| ErrorTrama::Clave;
        let motor = match cifrado {
            Cifrado::BipCmac128 | Cifrado::BipCmac256 => MotorBip::Cmac(Cmac::nuevo(clave).map_err(mal)?),
            Cifrado::BipGmac128 | Cifrado::BipGmac256 => MotorBip::Gmac(Gcm::nuevo(clave).map_err(mal)?),
            _ => return Err(ErrorTrama::Clave),
        };
        Ok(LlaveGestion { motor, cifrado, indice, enviado: ipn, visto: Some(ipn).filter(|i| *i != 0) })
    }

    pub fn cifrado(&self) -> Cifrado {
        self.cifrado
    }

    pub fn indice(&self) -> u8 {
        self.indice
    }

    fn largo_mic(&self) -> usize {
        if self.cifrado == Cifrado::BipCmac128 { 8 } else { 16 }
    }

    /// La trama va hasta el MIC, que cuenta como ceros. En una baliza la marca de
    /// tiempo tampoco cuenta: el chip la pone después.
    fn mic(&self, trama: &[u8], ipn: u64) -> Vec<u8> {
        let fc = u16::from_le_bytes([trama[0], trama[1]]);
        let mut aad = (fc & !0x3800).to_le_bytes().to_vec();
        aad.extend_from_slice(&trama[4..22]);
        let mut cuerpo = trama[24..].to_vec();
        if fc & 0x00fc == 0x0080 {
            if let Some(marca) = cuerpo.get_mut(..8) {
                marca.fill(0);
            }
        }
        let ceros = [0u8; 16];
        let mut m = match &self.motor {
            MotorBip::Cmac(c) => c.etiqueta(&[&aad, &cuerpo, &ceros[..self.largo_mic()]]).to_vec(),
            MotorBip::Gmac(g) => {
                aad.extend_from_slice(&cuerpo);
                aad.extend_from_slice(&ceros);
                g.cifrar(&nonce_gcm(trama, ipn), &aad, &mut []).to_vec()
            }
        };
        m.truncate(self.largo_mic());
        m
    }

    /// Le agrega a una trama de gestión de grupo su elemento MMIC.
    pub fn firmar(&mut self, trama: &mut Vec<u8>) -> Result<(), ErrorTrama> {
        if trama.len() < 24 {
            return Err(ErrorTrama::Corta);
        }
        if self.enviado >= (1 << 48) - 1 {
            return Err(ErrorTrama::Agotada);
        }
        self.enviado += 1;
        let ipn = self.enviado;
        trama.extend_from_slice(&[MMIE, (8 + self.largo_mic()) as u8, self.indice, 0]);
        trama.extend_from_slice(&ipn.to_le_bytes()[..6]);
        let m = self.mic(trama, ipn);
        trama.extend_from_slice(&m);
        Ok(())
    }

    /// Comprueba el MMIC del final y lo quita. El índice del que trae, con
    /// `indice_de`.
    pub fn comprobar(&mut self, trama: &mut Vec<u8>) -> Result<(), ErrorTrama> {
        let l = self.largo_mic();
        let mmie = trama.len().checked_sub(10 + l).filter(|m| *m >= 24).ok_or(ErrorTrama::Corta)?;
        let e = &trama[mmie..];
        if e[0] != MMIE || usize::from(e[1]) != 8 + l || u16::from_le_bytes([e[2], e[3]]) != u16::from(self.indice) {
            return Err(ErrorTrama::Autenticidad);
        }
        let ipn = u64::from_le_bytes([e[4], e[5], e[6], e[7], e[8], e[9], 0, 0]);
        if !cripto::igual_constante(&self.mic(&trama[..mmie + 10], ipn), &e[10..]) {
            return Err(ErrorTrama::Autenticidad);
        }
        if self.visto.is_some_and(|v| ipn <= v) {
            return Err(ErrorTrama::Repetida);
        }
        self.visto = Some(ipn);
        trama.truncate(mmie);
        Ok(())
    }

    /// Con cuál clave dice ir firmada una trama.
    pub fn indice_de(trama: &[u8]) -> Option<u8> {
        [26usize, 18].into_iter().find_map(|l| {
            let e = trama.get(trama.len().checked_sub(l)?..)?;
            (e[0] == MMIE && usize::from(e[1]) == l - 2 && e[3] == 0).then_some(e[2])
        })
    }
}
