//! El cambio rápido entre puntos de una misma red (802.11r, IEEE 802.11 13): la
//! jerarquía de claves y los elementos de sus tramas, por el lado de la estación.

use alloc::vec;
use alloc::vec::Vec;

use cripto::envoltura;
use cripto::hash::Hash;

use crate::derivar::{Forma, Ptk, kdf};
use crate::llave::ClaveGrupo;
use crate::rsn::Rsn;
use crate::{Akm, Cifrado, Elementos, Mac, primeros};

/// Los subelementos del FTE.
mod sub {
    pub const R1KH: u8 = 1;
    pub const GTK: u8 = 2;
    pub const R0KH: u8 = 3;
    pub const IGTK: u8 = 4;
    pub const BIGTK: u8 = 6;
}

/// Las claves de una sesión en un dominio de movilidad.
#[derive(Clone)]
pub struct Jerarquia {
    hash: Hash,
    r0: Vec<u8>,
    pub r0_nombre: [u8; 16],
    r1: Vec<u8>,
    pub r1_nombre: [u8; 16],
    pub r0kh: Vec<u8>,
    propia: Mac,
}

impl core::fmt::Debug for Jerarquia {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "Jerarquia(dueño de R0 {:?})", self.r0kh)
    }
}

impl Drop for Jerarquia {
    fn drop(&mut self) {
        cripto::borrar(&mut self.r0);
        cripto::borrar(&mut self.r1);
    }
}

fn hash_de(akm: Akm, largo_clave: usize) -> Hash {
    match akm {
        Akm::FtDot1xSha384 => Hash::Sha384,
        Akm::FtSaeExt if largo_clave >= 48 => Hash::Sha384,
        _ => Hash::Sha256,
    }
}

impl Jerarquia {
    /// `clave`: la PSK, la PMK de SAE o la parte de la MSK que le toca
    /// (`derivar::pmk_de_msk`). `r1kh` y `r0kh` vienen en el FTE del punto.
    pub fn nueva(akm: Akm, clave: &[u8], ssid: &[u8], mdid: [u8; 2], r0kh: &[u8], r1kh: &Mac, propia: &Mac) -> Option<Jerarquia> {
        if ssid.len() > 32 || r0kh.is_empty() || r0kh.len() > 48 || clave.is_empty() {
            return None;
        }
        let hash = hash_de(akm, clave.len());
        let n = hash.largo();
        let contexto = [&[ssid.len() as u8][..], ssid, &mdid, &[r0kh.len() as u8], r0kh, propia].concat();
        let mut datos = kdf(hash, clave, b"FT-R0", &contexto, n + 16);
        let r0 = datos[..n].to_vec();
        let r0_nombre = primeros(&hash.resumir(&[b"FT-R0N", &datos[n..]]));
        cripto::borrar(&mut datos);
        let mut j = Jerarquia { hash, r0, r0_nombre, r1: Vec::new(), r1_nombre: [0; 16], r0kh: r0kh.to_vec(), propia: *propia };
        j.apuntar(r1kh);
        Some(j)
    }

    /// Calcula la PMK-R1 de otro punto.
    pub fn apuntar(&mut self, r1kh: &Mac) {
        let duenos = [&r1kh[..], &self.propia].concat();
        cripto::borrar(&mut self.r1);
        self.r1 = kdf(self.hash, &self.r0, b"FT-R1", &duenos, self.hash.largo());
        self.r1_nombre = primeros(&self.hash.resumir(&[b"FT-R1N", &self.r0_nombre, &duenos]));
    }

    pub fn ptk(&self, forma: &Forma, pareja: Cifrado, punto: &Mac, estacion: &Mac, anonce: &[u8; 32], snonce: &[u8; 32]) -> Ptk {
        let contexto = [&snonce[..], anonce, punto, estacion].concat();
        let largo = forma.kck + forma.kek + pareja.largo_clave();
        Ptk::partir(kdf(self.hash, &self.r1, b"FT-PTK", &contexto, largo), forma)
    }
}

/// Un FTE (55) leído. Los rangos de la firma dependen del método.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Fte {
    pub cuenta: u8,
    pub rsnxe: bool,
    pub mic: Vec<u8>,
    pub anonce: [u8; 32],
    pub snonce: [u8; 32],
    pub r0kh: Vec<u8>,
    pub r1kh: Option<Mac>,
    /// Los subelementos de claves: tipo y cuerpo.
    claves: Vec<(u8, Vec<u8>)>,
}

impl Fte {
    /// Del elemento entero.
    pub fn leer(e: &[u8], mic: usize) -> Option<Fte> {
        let c = crate::elemento(e, 55)?;
        let fijo = 2 + mic + 64;
        let (cabeza, resto) = c.split_at_checked(fijo)?;
        let mut f = Fte {
            rsnxe: cabeza[0] & 1 != 0,
            cuenta: cabeza[1],
            mic: cabeza[2..2 + mic].to_vec(),
            anonce: primeros(&cabeza[2 + mic..]),
            snonce: primeros(&cabeza[2 + mic + 32..]),
            ..Fte::default()
        };
        for (id, d, _) in Elementos(resto) {
            match id {
                sub::R1KH if d.len() == 6 => f.r1kh = Some(primeros(d)),
                sub::R0KH if (1..=48).contains(&d.len()) => f.r0kh = d.to_vec(),
                sub::GTK | sub::IGTK | sub::BIGTK => f.claves.push((id, d.to_vec())),
                _ => {}
            }
        }
        Some(f)
    }

    /// El elemento entero, sin claves.
    pub fn escribir(&self, mic: usize) -> Vec<u8> {
        let mut c = vec![u8::from(self.rsnxe), self.cuenta];
        c.extend_from_slice(&self.mic);
        c.resize(2 + mic, 0);
        c.extend_from_slice(&self.anonce);
        c.extend_from_slice(&self.snonce);
        if let Some(r1) = self.r1kh {
            crate::poner_elemento(&mut c, sub::R1KH, &r1);
        }
        if !self.r0kh.is_empty() {
            crate::poner_elemento(&mut c, sub::R0KH, &self.r0kh);
        }
        let mut e = Vec::new();
        crate::poner_elemento(&mut e, 55, &c);
        e
    }

    /// Las claves de grupo que trae, abiertas con la KEK.
    fn abrir(&self, kek: &[u8]) -> Option<Vec<ClaveGrupo>> {
        let mut r = Vec::new();
        for (tipo, d) in &self.claves {
            // Los dos llevan dos bytes de índice, el largo y el último paquete, en
            // distinto orden.
            let (largo, pn, envuelta) = match *tipo {
                sub::GTK => (*d.get(2)?, d.get(3..9)?, d.get(11..)?),
                _ => (*d.get(8)?, d.get(2..8)?, d.get(9..)?),
            };
            let claro = envoltura::desenvolver(kek, envuelta)?;
            let indice = if *tipo == sub::GTK { *d.first()? & 3 } else { *d.first()? };
            r.push(ClaveGrupo {
                enlace: 0,
                indice,
                clave: claro.get(..usize::from(largo))?.to_vec(),
                rsc: pn.iter().rev().fold(0, |a, &b| (a << 8) | u64::from(b)),
                transmite: false,
            });
        }
        Some(r)
    }
}

/// Si los dos FTE nombran a los mismos dueños de claves.
pub(crate) fn mismos_duenos(a: &[u8], b: &[u8]) -> bool {
    [16, 24].iter().any(|&m| match (Fte::leer(a, m), Fte::leer(b, m)) {
        (Some(a), Some(b)) => a.r1kh.is_some() && !a.r0kh.is_empty() && a.r1kh == b.r1kh && a.r0kh == b.r0kh,
        _ => false,
    })
}

/// Por qué no se pudo cambiar de punto por FT: se cae a una asociación entera.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorFt {
    Formato,
    /// Contestó con otros nombres, nonces o dueños de claves.
    NoCuadra,
    Firma,
}

/// Un cambio de punto en marcha.
pub struct Cambio {
    akm: Akm,
    pareja: Cifrado,
    forma: Forma,
    propia: Mac,
    punto: Mac,
    j: Jerarquia,
    /// El MDE del punto nuevo, entero.
    mde: Vec<u8>,
    rsne: Rsn,
    rsnxe: Vec<u8>,
    snonce: [u8; 32],
    ptk: Option<Ptk>,
    recibido: Fte,
}

/// Lo que queda al terminar.
pub struct Cambiado {
    pub ptk: Ptk,
    pub grupo: Vec<ClaveGrupo>,
    pub jerarquia: Jerarquia,
    pub fte: Vec<u8>,
}

impl Cambio {
    /// `rsne`: el que se mandaría al asociarse, sin PMKID. `mde`: el de la baliza
    /// del punto nuevo, que tiene que ser del mismo dominio.
    #[allow(clippy::too_many_arguments)]
    pub fn nuevo(
        akm: Akm,
        pareja: Cifrado,
        j: Jerarquia,
        propia: Mac,
        punto: Mac,
        mde: Vec<u8>,
        rsne: Rsn,
        rsnxe: Vec<u8>,
        snonce: [u8; 32],
    ) -> Cambio {
        let forma = Forma::de(akm, pareja, j.r1.len());
        Cambio { akm, pareja, forma, propia, punto, j, mde, rsne, rsnxe, snonce, ptk: None, recibido: Fte::default() }
    }

    fn rsne_con(&self, nombre: [u8; 16]) -> Vec<u8> {
        let mut r = self.rsne.clone();
        r.akms = vec![self.akm];
        r.pmkids = vec![nombre];
        r.escribir()
    }

    /// Los elementos de la petición (autenticación FT, transacción 1).
    pub fn peticion(&self) -> Vec<u8> {
        let f = Fte { snonce: self.snonce, r0kh: self.j.r0kh.clone(), ..Fte::default() };
        [self.rsne_con(self.j.r0_nombre), self.mde.clone(), f.escribir(self.forma.mic)].concat()
    }

    /// Lee la respuesta (transacción 2) y contesta los elementos de la
    /// reasociación, ya firmados.
    pub fn respuesta(&mut self, elementos: &[u8]) -> Result<Vec<u8>, ErrorFt> {
        let rsn = crate::elemento(elementos, 48).and_then(Rsn::leer).ok_or(ErrorFt::Formato)?;
        let f = Fte::leer(elementos, self.forma.mic).ok_or(ErrorFt::Formato)?;
        let mde = crate::elemento(elementos, 54).ok_or(ErrorFt::Formato)?;
        let r1kh = f.r1kh.ok_or(ErrorFt::Formato)?;
        if f.snonce != self.snonce || f.r0kh != self.j.r0kh || !rsn.pmkids.contains(&self.j.r0_nombre) || Some(mde) != self.mde.get(2..) {
            return Err(ErrorFt::NoCuadra);
        }
        self.j.apuntar(&r1kh);
        let ptk = self.j.ptk(&self.forma, self.pareja, &self.punto, &self.propia, &f.anonce, &self.snonce);
        let rsne = self.rsne_con(self.j.r1_nombre);
        let mut mio = Fte {
            rsnxe: !self.rsnxe.is_empty(),
            cuenta: 3 + u8::from(!self.rsnxe.is_empty()),
            mic: Vec::new(),
            ..f.clone()
        };
        mio.claves.clear();
        let sin_firma = mio.escribir(self.forma.mic);
        mio.mic = self.forma.firmar(&ptk.kck, &[&self.propia, &self.punto, &[5], &rsne, &self.mde, &sin_firma, &self.rsnxe]);
        self.ptk = Some(ptk);
        self.recibido = f;
        Ok([rsne, self.mde.clone(), mio.escribir(self.forma.mic), self.rsnxe.clone()].concat())
    }

    /// Lee los elementos de la respuesta a la reasociación. Con FT el saludo de 4
    /// vías sobra: ya están todas las claves.
    pub fn terminar(self, elementos: &[u8]) -> Result<Cambiado, ErrorFt> {
        let ptk = self.ptk.ok_or(ErrorFt::Formato)?;
        let entero = |id: u8| Elementos(elementos).find(|e| e.0 == id).map(|e| e.2);
        let (Some(rsne), Some(mde), Some(fte)) = (entero(48), entero(54), entero(55)) else { return Err(ErrorFt::Formato) };
        let f = Fte::leer(fte, self.forma.mic).ok_or(ErrorFt::Formato)?;
        let nombre = Rsn::leer(&rsne[2..]).is_some_and(|r| r.pmkids.contains(&self.j.r1_nombre));
        if !nombre || f.anonce != self.recibido.anonce || f.snonce != self.snonce || f.r1kh != self.recibido.r1kh || f.r0kh != self.j.r0kh || mde != self.mde {
            return Err(ErrorFt::NoCuadra);
        }
        // La firma se calcula con su propio lugar en ceros.
        let mut limpio = fte.to_vec();
        limpio.get_mut(4..4 + self.forma.mic).ok_or(ErrorFt::Formato)?.fill(0);
        let rsnxe = if f.rsnxe { entero(244).unwrap_or(&[]) } else { &[] };
        // La respuesta puede traer también el descriptor de recursos, que no se pide.
        let firma = self.forma.firmar(&ptk.kck, &[&self.propia, &self.punto, &[6], rsne, mde, &limpio, rsnxe]);
        if firma.is_empty() || !cripto::igual_constante(&firma, &f.mic) {
            return Err(ErrorFt::Firma);
        }
        let grupo = f.abrir(&ptk.kek).ok_or(ErrorFt::Formato)?;
        Ok(Cambiado { ptk, grupo, jerarquia: self.j, fte: fte.to_vec() })
    }
}
