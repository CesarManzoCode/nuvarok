//! Las PMK que se recuerdan para entrar otra vez sin repetir SAE ni 802.1X
//! (IEEE 802.11, 12.6.10.3).

use alloc::vec::Vec;

use crate::derivar::pmkid;
use crate::{Akm, Mac};

/// Cuánto vale una y cuántas se guardan.
pub const VIDA_NS: i64 = 12 * 3600 * 1_000_000_000;
const MAXIMO: usize = 32;

#[derive(Clone)]
pub struct Pmksa {
    pub ssid: Vec<u8>,
    pub punto: Mac,
    pub propia: Mac,
    pub akm: Akm,
    pub pmkid: [u8; 16],
    pub pmk: Vec<u8>,
    /// Hasta cuándo, en el reloj monotónico.
    pub hasta: i64,
}

impl Drop for Pmksa {
    fn drop(&mut self) {
        cripto::borrar(&mut self.pmk);
    }
}

#[derive(Default)]
pub struct Memoria {
    lista: Vec<Pmksa>,
}

impl Memoria {
    pub const fn nueva() -> Memoria {
        Memoria { lista: Vec::new() }
    }

    pub fn guardar(&mut self, p: Pmksa) {
        self.lista.retain(|x| !(x.punto == p.punto && x.propia == p.propia && x.akm == p.akm));
        if self.lista.len() >= MAXIMO {
            self.lista.remove(0);
        }
        self.lista.push(p);
    }

    /// La que se tiene con ese punto o, en 802.1X, la que tendría si comparte sus
    /// claves con otro de la misma red (caché oportunista): si no la tiene, la
    /// red solo pide autenticarse.
    pub fn para(&mut self, ssid: &[u8], punto: &Mac, propia: &Mac, akm: Akm, ahora: i64) -> Option<([u8; 16], Vec<u8>)> {
        self.lista.retain(|x| x.hasta > ahora);
        let de = |x: &&Pmksa| x.ssid == ssid && x.propia == *propia && x.akm == akm;
        if let Some(x) = self.lista.iter().filter(de).find(|x| x.punto == *punto) {
            return Some((x.pmkid, x.pmk.clone()));
        }
        if !matches!(akm, Akm::Dot1x | Akm::Dot1xSha256) {
            return None;
        }
        let x = self.lista.iter().rev().find(de)?;
        Some((pmkid(akm, &x.pmk, punto, propia)?, x.pmk.clone()))
    }

    /// El punto ya no la reconoce, o la red se olvidó.
    pub fn olvidar(&mut self, pmkid: &[u8; 16]) {
        self.lista.retain(|x| x.pmkid != *pmkid);
    }

    pub fn olvidar_red(&mut self, ssid: &[u8]) {
        self.lista.retain(|x| x.ssid != ssid);
    }
}
