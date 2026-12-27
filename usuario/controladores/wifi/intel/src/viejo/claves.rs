//! Las claves en 7000 a 9000. Para recibir van en el chip (`ADD_STA_KEY`); para
//! enviar, la de CCMP va en cada trama y las de GCMP se nombran por su lugar. El
//! número de paquete lo escribe siempre el servicio. TKIP y WEP los hace él.

use alloc::format;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::fallo::Causa;
use controlador::familias::wifi::{CabeceraClave, Cifrado, Clave, Modo, UsoClave};
use intel_wifi::{Arma, Familia};

use crate::chip::Chip;
use crate::estaciones::bit;

mod marca {
    pub const CCMP: u16 = 2;
    pub const GCMP: u16 = 5;
    /// Es de una estación y no de todo el chip.
    pub const PROPIA: u16 = 1 << 3;
    pub const INVALIDA: u16 = 1 << 11;
    pub const DE_32: u16 = 1 << 12;
    pub const GRUPO: u16 = 1 << 14;
    pub const GESTION: u16 = 1 << 15;
}

const LUGARES: u8 = 16;
/// Dónde se guarda el lugar, sobre las banderas de una clave puesta.
const LUGAR: u32 = 16;

/// Una clave de una estación, para cifrar lo que se le manda.
pub struct Cifra {
    pub indice: u8,
    pub cifrado: Cifrado,
    pub clave: Vec<u8>,
    pub lugar: u8,
}

impl Drop for Cifra {
    fn drop(&mut self) {
        self.clave.fill(0);
        // Que el compilador no quite el borrado.
        core::hint::black_box(&self.clave);
    }
}

/// Con qué se cifra una trama que sale.
pub(super) enum Llave {
    EnLaTrama([u8; 16]),
    DelChip(u8),
}

fn cifra(c: Cifrado) -> u16 {
    match c {
        Cifrado::Gcmp128 | Cifrado::BipGmac128 => marca::GCMP,
        Cifrado::Gcmp256 | Cifrado::BipGmac256 => marca::GCMP | marca::DE_32,
        _ => marca::CCMP,
    }
}

fn uso() -> UsoClave {
    UsoClave { cabecera: CabeceraClave::Equipo, ..UsoClave::default() }
}

impl Chip {
    pub fn poner_llave_vieja(&mut self, i: usize, c: &Clave) -> Result<UsoClave, Fallo> {
        let nueve = self.m.mac.familia >= Familia::S9000;
        let punto = self.interfaces[i].i.modo == Modo::PuntoAcceso;
        let sirve = match c.cifrado {
            Cifrado::Ccmp128 => true,
            Cifrado::Gcmp128 | Cifrado::Gcmp256 => nueve,
            // Lo que manda un punto lo firma el servicio.
            Cifrado::BipCmac128 => !punto && matches!(c.indice, 4 | 5),
            Cifrado::BipGmac128 | Cifrado::BipGmac256 => nueve && !punto && matches!(c.indice, 4 | 5),
            _ => false,
        };
        if !sirve {
            return Err(Fallo::no_soportado(&format!("cifrar con {:?} en este chip", c.cifrado)));
        }
        let Some(id) = c.estacion else {
            let (_, e) = self.donde(c.interfaz, c.enlace)?;
            let puesta = self.interfaces[i].enlaces[e].claves.iter().copied().find(|v| v.0 == c.indice);
            if let Some(v) = puesta {
                self.quitar_puesta(i, e, v)?;
            }
            let l = &mut self.interfaces[i].enlaces[e];
            l.llaves.retain(|v| v.indice != c.indice);
            l.llaves.push(c.clone());
            self.poner_grupo_viejo(i, e)?;
            return Ok(uso());
        };
        let k = self.esta(id)?;
        self.sacar_clave_de(k, c.indice)?;
        let sta = self.sta_vieja(k)?;
        let banderas = cifra(c.cifrado) | if self.estaciones[k].e.gestion_protegida { marca::GESTION } else { 0 };
        let lugar = self.mandar_llave(sta, c, banderas)?;
        let s = &mut self.estaciones[k];
        s.claves.push((c.indice, u32::from(banderas) | u32::from(lugar) << LUGAR));
        s.cifra.push(Cifra { indice: c.indice, cifrado: c.cifrado, clave: c.clave.clone(), lugar });
        if c.para_enviar || s.envia_con.is_none() {
            s.envia_con = Some(c.cifrado);
        }
        Ok(uso())
    }

    fn sta_vieja(&self, k: usize) -> Result<u8, Fallo> {
        let s = &self.estaciones[k];
        s.fw.first().map(|f| f.1).ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("la estación {} no está en el firmware", s.e.id)))
    }

    /// Da al chip las de grupo guardadas que ya puede llevar. Como punto, la de CCMP
    /// va en cada trama y no hace falta que la tenga.
    pub fn poner_grupo_viejo(&mut self, i: usize, e: usize) -> Result<(), Fallo> {
        let punto = self.interfaces[i].i.modo == Modo::PuntoAcceso;
        let quien = if punto {
            self.interfaces[i].enlaces[e].grupo.map(|n| n.sta)
        } else {
            self.punto_de(self.interfaces[i].i.id).and_then(|k| self.sta_vieja(k).ok())
        };
        let Some(sta) = quien else { return Ok(()) };
        for c in self.interfaces[i].enlaces[e].llaves.clone() {
            if self.interfaces[i].enlaces[e].claves.iter().any(|v| v.0 == c.indice) || punto && c.cifrado == Cifrado::Ccmp128 {
                continue;
            }
            let puesta = if c.cifrado.es_de_integridad() {
                self.mandar_integridad(sta, c.indice, Some(&c))?;
                u32::from(cifra(c.cifrado))
            } else {
                let banderas = cifra(c.cifrado) | marca::GRUPO;
                u32::from(banderas) | u32::from(self.mandar_llave(sta, &c, banderas)?) << LUGAR
            };
            self.interfaces[i].enlaces[e].claves.push((c.indice, bit(sta), puesta));
        }
        Ok(())
    }

    /// `ADD_STA_KEY`. Devuelve el lugar que tomó.
    fn mandar_llave(&mut self, sta: u8, c: &Clave, banderas: u16) -> Result<u8, Fallo> {
        let lugar = (0..LUGARES).find(|n| self.viejo.llaves >> n & 1 == 0).ok_or_else(|| Fallo::nuevo(Causa::Lleno, "el chip no lleva más de 16 claves"))?;
        let version = self.version_llave();
        let pn = c.rsc.to_be_bytes();
        let mut a = Arma::nueva();
        a.b(sta).b(lugar).h(banderas | marca::PROPIA | u16::from(c.indice & 3) << 8).campo(&c.clave, 32);
        // Tras los dos primeros bytes del número hay un hueco, hasta la versión 3.
        a.bytes(&pn[2..4]).ceros(if version >= 3 { 0 } else { 2 }).bytes(&pn[4..8]).hasta(52);
        a.hasta(largo(version));
        let r = self.t.orden_estado(0, 0x17, &a.0);
        a.0.fill(0);
        core::hint::black_box(&a.0);
        match r? {
            1 => {
                self.viejo.llaves |= 1 << lugar;
                Ok(lugar)
            }
            otro => Err(Fallo::nuevo(Causa::Rechazado, format!("el firmware no tomó la clave {} ({:#x})", c.indice, otro))),
        }
    }

    fn version_llave(&self) -> u8 {
        self.v(0, 0x17, if self.u.api(29) { 2 } else { 1 })
    }

    fn borrar_llave(&mut self, sta: u8, indice: u8, banderas: u32) -> Result<(), Fallo> {
        let lugar = (banderas >> LUGAR) as u8 & (LUGARES - 1);
        let grupo = banderas as u16 & marca::GRUPO;
        let mut a = Arma::nueva();
        a.b(sta).b(lugar).h(marca::INVALIDA | marca::PROPIA | grupo | u16::from(indice & 3) << 8);
        a.hasta(largo(self.version_llave()));
        self.viejo.llaves &= !(1 << lugar);
        match self.t.orden_estado(0, 0x17, &a.0)? {
            1 => Ok(()),
            otro => {
                // Una estación que ya no está se llevó sus claves.
                self.diario.anotar(format!("el firmware no quitó la clave {} de la estación {} ({:#x})", indice, sta, otro));
                Ok(())
            }
        }
    }

    /// `MGMT_MCAST_KEY`: la que comprueba la gestión de grupo; sin clave, la quita.
    fn mandar_integridad(&mut self, sta: u8, indice: u8, c: Option<&Clave>) -> Result<(), Fallo> {
        let mut a = Arma::nueva();
        a.w(u32::from(c.map_or(marca::INVALIDA, |c| cifra(c.cifrado))));
        let vacia: &[u8] = &[];
        let clave = c.map_or(vacia, |c| &c.clave);
        // Los de antes de 9000 dejan además lugar para las claves derivadas.
        if self.u.capa(68) {
            a.campo(clave, 32);
        } else {
            a.campo(clave, 16).ceros(32);
        }
        a.w(u32::from(indice)).w(u32::from(sta)).d(c.map_or(0, |c| c.rsc));
        let r = self.orden(0, 0x1f, &a).map(drop);
        a.0.fill(0);
        core::hint::black_box(&a.0);
        r
    }

    pub fn quitar_puesta_vieja(&mut self, _i: usize, v: (u8, u32, u32)) -> Result<(), Fallo> {
        let (indice, stas, banderas) = v;
        let sta = stas.trailing_zeros() as u8;
        if indice >= 4 { self.mandar_integridad(sta, indice, None) } else { self.borrar_llave(sta, indice, banderas) }
    }

    pub fn sacar_clave_vieja(&mut self, k: usize, indice: u8, banderas: u32) -> Result<(), Fallo> {
        self.estaciones[k].cifra.retain(|c| c.indice != indice);
        let sta = self.sta_vieja(k)?;
        self.borrar_llave(sta, indice, banderas)
    }

    /// Con qué cifrar una trama que dice llevar esa clave.
    pub(super) fn llave_para(&self, i: usize, e: usize, k: Option<usize>, clave: (u8, bool)) -> Option<Llave> {
        let (indice, propia) = clave;
        let de = |cifrado: Cifrado, clave: &[u8], lugar: u8| -> Option<Llave> {
            match cifrado {
                Cifrado::Ccmp128 => <[u8; 16]>::try_from(clave).ok().map(Llave::EnLaTrama),
                Cifrado::Gcmp128 | Cifrado::Gcmp256 => Some(Llave::DelChip(lugar)),
                _ => None,
            }
        };
        if propia {
            let c = self.estaciones.get(k?)?.cifra.iter().find(|c| c.indice == indice)?;
            return de(c.cifrado, &c.clave, c.lugar);
        }
        let l = self.interfaces.get(i)?.enlaces.get(e)?;
        let c = l.llaves.iter().find(|c| c.indice == indice)?;
        let lugar = l.claves.iter().find(|v| v.0 == indice).map(|v| (v.2 >> LUGAR) as u8);
        if c.cifrado != Cifrado::Ccmp128 && lugar.is_none() {
            return None;
        }
        de(c.cifrado, &c.clave, lugar.unwrap_or(0))
    }
}

fn largo(version: u8) -> usize {
    if version >= 2 { 76 } else { 64 }
}
