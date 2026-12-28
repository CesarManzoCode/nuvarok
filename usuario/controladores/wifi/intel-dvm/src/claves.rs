//! Las claves. Para recibir van en el chip, en la estación que las usa; para
//! enviar, la de cada trama va en su orden. El número de paquete lo escribe
//! siempre el servicio. El chip hace CCMP; TKIP, WEP y la integridad de grupo los
//! hace el servicio.

use alloc::format;

use controlador::Fallo;
use controlador::fallo::Causa;
use controlador::familias::wifi::{CabeceraClave, Cifrado, Clave, UsoClave};
use intel_wifi::{Arma, en8};

use crate::chip::{Chip, Cifra};

mod marca {
    pub const CCMP: u16 = 2;
    /// Es de una estación y no de todo el chip.
    pub const PROPIA: u16 = 1 << 3;
    pub const INVALIDA: u16 = 1 << 11;
    pub const GRUPO: u16 = 1 << 14;
}

/// En `ADD_STA`: cambia una clave.
const CAMBIA_CLAVE: u8 = 1;
const LARGO_ALTA: usize = 92;

impl Chip {
    /// El firmware con la segunda red lleva el doble.
    fn cuantas(&self) -> u8 {
        if self.pan { 16 } else { 8 }
    }

    pub fn poner_llave(&mut self, c: &Clave) -> Result<UsoClave, Fallo> {
        let r = self.red(c.interfaz)?;
        if c.cifrado != Cifrado::Ccmp128 || c.indice > 3 {
            return Err(Fallo::no_soportado(&format!("cifrar con {:?} en este chip", c.cifrado)));
        }
        if c.clave.len() != 16 {
            return Err(Fallo::nuevo(Causa::Argumento, format!("una clave de CCMP de {} bytes", c.clave.len())));
        }
        // Con una búsqueda en marcha el firmware puede perder la clave.
        self.cortar_busqueda()?;
        let uso = UsoClave { cabecera: CabeceraClave::Equipo, ..UsoClave::default() };
        let Some(id) = c.estacion else {
            self.sacar_grupo(r, c.indice)?;
            // Como punto propio las de grupo solo sirven para enviar.
            let lugar = match self.punto_de(r) {
                Some(k) if self.estaciones[k].puesta => {
                    let (sta, mac) = (self.estaciones[k].sta, self.estaciones[k].e.mac);
                    Some(self.mandar_llave(sta, mac, c, true)?)
                }
                _ => None,
            };
            let red = &mut self.redes[r];
            red.llaves.retain(|v| v.indice != c.indice);
            red.llaves.push(c.clone());
            red.grupo.push(Cifra { indice: c.indice, cifrado: c.cifrado, clave: c.clave.clone(), lugar });
            return Ok(uso);
        };
        let k = self.esta(id)?;
        self.sacar_clave_de(k, c.indice)?;
        if !self.estaciones[k].puesta {
            return Err(Fallo::nuevo(Causa::Argumento, format!("la estación {} no está en el firmware", id)));
        }
        let (sta, mac) = (self.estaciones[k].sta, self.estaciones[k].e.mac);
        let lugar = self.mandar_llave(sta, mac, c, false)?;
        self.estaciones[k].claves.push(Cifra { indice: c.indice, cifrado: c.cifrado, clave: c.clave.clone(), lugar: Some(lugar) });
        Ok(uso)
    }

    pub fn sacar_llave(&mut self, interfaz: u8, estacion: Option<u16>, indice: u8) -> Result<(), Fallo> {
        let r = self.red(interfaz)?;
        match estacion {
            Some(id) => {
                let k = self.esta(id)?;
                self.sacar_clave_de(k, indice)
            }
            None => {
                self.redes[r].llaves.retain(|c| c.indice != indice);
                self.sacar_grupo(r, indice)
            }
        }
    }

    fn sacar_grupo(&mut self, r: usize, indice: u8) -> Result<(), Fallo> {
        let Some(n) = self.redes[r].grupo.iter().position(|c| c.indice == indice) else { return Ok(()) };
        let lugar = self.redes[r].grupo.remove(n).lugar;
        match (lugar, self.punto_de(r)) {
            (Some(l), Some(k)) => self.borrar_llave(k, indice, l, true),
            (Some(l), None) => {
                self.lugares &= !(1 << l);
                Ok(())
            }
            _ => Ok(()),
        }
    }

    pub fn sacar_clave_de(&mut self, k: usize, indice: u8) -> Result<(), Fallo> {
        let Some(n) = self.estaciones[k].claves.iter().position(|c| c.indice == indice) else { return Ok(()) };
        match self.estaciones[k].claves.remove(n).lugar {
            Some(l) => self.borrar_llave(k, indice, l, false),
            None => Ok(()),
        }
    }

    /// Da al chip una clave de una estación. Devuelve el lugar que tomó.
    fn mandar_llave(&mut self, sta: u8, mac: [u8; 6], c: &Clave, grupo: bool) -> Result<u8, Fallo> {
        let n = self.cuantas();
        // Sin lugar en el chip, la usa el servicio.
        let lugar = (0..n).find(|l| self.lugares >> l & 1 == 0).ok_or_else(|| Fallo::no_soportado(&format!("llevar más de {} claves en el chip", n)))?;
        let banderas = marca::CCMP | marca::PROPIA | u16::from(c.indice) << 8 | if grupo { marca::GRUPO } else { 0 };
        self.cambiar_llave(sta, mac, banderas, lugar, &c.clave)?;
        self.lugares |= 1 << lugar;
        Ok(lugar)
    }

    fn cambiar_llave(&mut self, sta: u8, mac: [u8; 6], banderas: u16, lugar: u8, clave: &[u8]) -> Result<(), Fallo> {
        let mut a = Arma::nueva();
        a.b(1).ceros(3).bytes(&mac).h(0).b(sta).b(CAMBIA_CLAVE).h(0);
        a.h(banderas).hasta(30).b(lugar).b(0).campo(clave, 16).hasta(LARGO_ALTA);
        let r = self.t.orden(0, 0x18, &a.0);
        a.0.fill(0);
        core::hint::black_box(&a.0);
        match en8(&r?, 0) {
            1 => Ok(()),
            otro => Err(Fallo::nuevo(Causa::Rechazado, format!("el firmware no tomó una clave de la estación {} ({:#x})", sta, otro))),
        }
    }

    fn borrar_llave(&mut self, k: usize, indice: u8, lugar: u8, grupo: bool) -> Result<(), Fallo> {
        self.lugares &= !(1 << lugar);
        let s = &self.estaciones[k];
        let (sta, mac) = (s.sta, s.e.mac);
        if !s.puesta {
            return Ok(());
        }
        let banderas = marca::PROPIA | marca::INVALIDA | u16::from(indice & 3) << 8 | if grupo { marca::GRUPO } else { 0 };
        self.cambiar_llave(sta, mac, banderas, lugar, &[])
    }

    // --- Al soltar una red el firmware las olvida ------------------------------------------------

    /// Los lugares que ocupan las claves de una red.
    pub fn lugares_de(&self, r: usize) -> u16 {
        let propias = self.estaciones.iter().filter(|s| s.red == r).flat_map(|s| &s.claves);
        propias.chain(&self.redes[r].grupo).filter_map(|c| c.lugar).fold(0, |m, l| m | 1 << l)
    }

    pub fn reponer_claves(&mut self, k: usize) -> Result<(), Fallo> {
        let (sta, mac, interfaz) = (self.estaciones[k].sta, self.estaciones[k].e.mac, self.estaciones[k].e.interfaz);
        for n in 0..self.estaciones[k].claves.len() {
            let v = &self.estaciones[k].claves[n];
            let c = Clave { interfaz, estacion: None, enlace: 0, cifrado: v.cifrado, indice: v.indice, clave: v.clave.clone(), rsc: 0, para_enviar: true };
            let lugar = self.mandar_llave(sta, mac, &c, false)?;
            self.estaciones[k].claves[n].lugar = Some(lugar);
        }
        Ok(())
    }

    pub fn reponer_grupo(&mut self, r: usize) -> Result<(), Fallo> {
        let Some(k) = self.punto_de(r).filter(|k| self.estaciones[*k].puesta) else { return Ok(()) };
        let (sta, mac) = (self.estaciones[k].sta, self.estaciones[k].e.mac);
        for c in self.redes[r].llaves.clone() {
            let lugar = self.mandar_llave(sta, mac, &c, true)?;
            if let Some(v) = self.redes[r].grupo.iter_mut().find(|v| v.indice == c.indice) {
                v.lugar = Some(lugar);
            }
        }
        Ok(())
    }

    /// Con qué cifrar una trama que dice llevar esa clave.
    pub fn llave_para(&self, r: usize, k: Option<usize>, clave: (u8, bool)) -> Option<[u8; 16]> {
        let (indice, propia) = clave;
        let c = if propia { &self.estaciones.get(k?)?.claves } else { &self.redes.get(r)?.grupo }.iter().find(|c| c.indice == indice)?;
        c.clave.as_slice().try_into().ok()
    }
}
