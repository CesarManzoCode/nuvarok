//! Las claves que descifra y cifra el chip: el firmware las guarda en su CAM
//! por «usuario» (1 a 63 de pareja, 64 a 67 de grupo) (I-096).

use alloc::vec::Vec;

use controlador::familias::wifi::{CabeceraClave, Cifrado, Clave, Mac, UsoClave};
use controlador::{Causa, Fallo};

use crate::enlace::{Transporte, orden};

const DE_GRUPO: u8 = 64;
const ENTRADAS: u8 = 68;

const NINGUNO: u16 = 0;
const WEP40: u16 = 1;
const TKIP: u16 = 2;
const CCMP: u16 = 4;
const WEP104: u16 = 5;

struct Puesta {
    interfaz: u8,
    estacion: Option<u16>,
    indice: u8,
    usuario: u8,
    cifrado: Cifrado,
    tipo: u16,
    mac: Mac,
    clave: Vec<u8>,
}

impl Drop for Puesta {
    fn drop(&mut self) {
        self.clave.fill(0);
        core::hint::black_box(&mut self.clave);
    }
}

#[derive(Default)]
pub struct Claves(Vec<Puesta>);

/// Manda al firmware la clave `parte` (0, o 1 para los MIC de TKIP) de un usuario.
fn subir(t: &mut Transporte, usuario: u8, parte: u16, tipo: u16, mac: &Mac, clave: &[u8]) -> Result<(), Fallo> {
    let mut d = [0u8; 28];
    d[0..2].copy_from_slice(&u16::from(usuario).to_le_bytes());
    d[2..4].copy_from_slice(&parte.to_le_bytes());
    d[4..6].copy_from_slice(&tipo.to_le_bytes());
    d[6..12].copy_from_slice(mac);
    let n = clave.len().min(16);
    d[12..12 + n].copy_from_slice(&clave[..n]);
    let r = t.ordenar(orden::PONER_CLAVE, &d, 0);
    d.fill(0);
    r.map(|_| ())
}

fn apagar(t: &mut Transporte, usuario: u8) -> Result<(), Fallo> {
    t.ordenar(orden::QUITAR_CLAVE, &u32::from(usuario).to_le_bytes(), 0).map(|_| ())
}

fn escribir(t: &mut Transporte, p: &Puesta) -> Result<(), Fallo> {
    subir(t, p.usuario, 0, p.tipo, &p.mac, p.clave.get(..16).unwrap_or(&p.clave))?;
    if p.tipo == TKIP {
        subir(t, p.usuario, 1, p.tipo, &p.mac, p.clave.get(16..32).unwrap_or(&[]))?;
    }
    Ok(())
}

/// Vacía la CAM entera, como al arrancar.
pub fn limpiar(t: &mut Transporte) -> Result<(), Fallo> {
    let todos = [0xff; 6];
    for usuario in 0..ENTRADAS {
        subir(t, usuario, 0, NINGUNO, &todos, &[])?;
        subir(t, usuario, 1, NINGUNO, &todos, &[])?;
        if usuario < DE_GRUPO {
            apagar(t, usuario)?;
        }
    }
    Ok(())
}

impl Claves {
    /// Pone una clave. `mac` es la del otro extremo en las de pareja.
    pub fn poner(&mut self, t: &mut Transporte, c: &Clave, mac: Option<Mac>) -> Result<UsoClave, Fallo> {
        let tipo = match c.cifrado {
            Cifrado::Wep40 => WEP40,
            Cifrado::Wep104 => WEP104,
            Cifrado::Tkip => TKIP,
            Cifrado::Ccmp128 => CCMP,
            _ => return Err(Fallo::no_soportado("ese cifrado en el chip")),
        };
        self.quitar(t, c.interfaz, c.estacion, c.indice)?;
        let usuario = match c.estacion {
            None => {
                if c.indice > 3 {
                    return Err(Fallo::no_soportado("claves de integridad en el chip"));
                }
                DE_GRUPO + c.indice
            }
            // El usuario 0 queda reservado para las WEP sin estación.
            Some(_) => (1..DE_GRUPO)
                .find(|u| self.0.iter().all(|p| p.usuario != *u))
                .ok_or_else(|| Fallo::nuevo(Causa::Lleno, "no quedan lugares para claves"))?,
        };
        let p = Puesta {
            interfaz: c.interfaz,
            estacion: c.estacion,
            indice: c.indice,
            usuario,
            cifrado: c.cifrado,
            tipo,
            mac: mac.unwrap_or([0xff; 6]),
            clave: c.clave.clone(),
        };
        escribir(t, &p)?;
        self.0.push(p);
        // El número de paquete y la cabecera los pone el equipo, igual que el MIC
        // de Michael; las de gestión las cifra el servicio.
        Ok(UsoClave {
            cabecera: CabeceraClave::Equipo,
            hueco_final: false,
            michael_equipo: tipo == TKIP,
            gestion_equipo: true,
        })
    }

    fn sacar(t: &mut Transporte, p: &Puesta) -> Result<(), Fallo> {
        if p.usuario >= DE_GRUPO {
            subir(t, p.usuario, 0, NINGUNO, &p.mac, &[])?;
            if p.tipo == TKIP {
                subir(t, p.usuario, 1, NINGUNO, &p.mac, &[])?;
            }
        }
        apagar(t, p.usuario)
    }

    /// Quita las que cumplan `cual`.
    fn quitar_si(&mut self, t: &mut Transporte, cual: impl Fn(&Puesta) -> bool) -> Result<(), Fallo> {
        let mut r = Ok(());
        self.0.retain(|p| {
            if !cual(p) {
                return true;
            }
            if let Err(f) = Self::sacar(t, p) {
                r = Err(f);
            }
            false
        });
        r
    }

    pub fn quitar(&mut self, t: &mut Transporte, interfaz: u8, estacion: Option<u16>, indice: u8) -> Result<(), Fallo> {
        self.quitar_si(t, |p| p.interfaz == interfaz && p.estacion == estacion && p.indice == indice)
    }

    pub fn quitar_de_estacion(&mut self, t: &mut Transporte, estacion: u16) -> Result<(), Fallo> {
        self.quitar_si(t, |p| p.estacion == Some(estacion))
    }

    pub fn quitar_de_interfaz(&mut self, t: &mut Transporte, interfaz: u8) -> Result<(), Fallo> {
        self.quitar_si(t, |p| p.interfaz == interfaz)
    }

    /// Vuelve a escribirlas tras un reinicio del chip.
    pub fn reponer(&self, t: &mut Transporte) -> Result<(), Fallo> {
        for p in &self.0 {
            escribir(t, p)?;
        }
        Ok(())
    }

    /// El cifrado con que sale una trama.
    pub fn para_enviar(&self, interfaz: u8, estacion: Option<u16>, indice: u8, pareja: bool) -> Option<Cifrado> {
        let estacion = estacion.filter(|_| pareja);
        self.0
            .iter()
            .find(|p| p.interfaz == interfaz && p.indice == indice && p.estacion == estacion)
            .map(|p| p.cifrado)
    }
}
