//! La memoria de claves del chip: 32 entradas, las cuatro primeras para las de
//! grupo (por su índice) y las demás para las de cada estación.

use controlador::fallo::{Causa, Fallo};
use controlador::familias::wifi::{CabeceraClave, Cifrado, Clave, Mac, UsoClave};

use crate::equipo::Equipo;
use crate::reg;

const ENTRADAS: usize = 32;
const DE_GRUPO: usize = 4;
const ESCRIBIR: u32 = (1 << 16) | (1 << 31);

#[derive(Clone, Copy, Default)]
struct Entrada {
    ocupada: bool,
    interfaz: u8,
    estacion: Option<u16>,
    indice: u8,
    tipo: u8,
}

#[derive(Default)]
pub struct Claves {
    entradas: [Entrada; ENTRADAS],
}

/// El número del cifrado en el chip.
fn tipo_de(c: Cifrado) -> Option<u8> {
    match c {
        Cifrado::Wep40 => Some(1),
        Cifrado::Tkip => Some(2),
        Cifrado::Ccmp128 => Some(4),
        Cifrado::Wep104 => Some(5),
        _ => None,
    }
}

/// El código que lleva el descriptor de envío para cifrar con esta entrada.
pub fn codigo_de_envio(tipo: u8) -> u32 {
    match tipo {
        4 => 3,
        _ => 1,
    }
}

fn escribir(e: &mut Equipo, donde: usize, palabra: u32, valor: u32) {
    e.regs.e32(reg::SEC_WRITE, valor);
    e.regs.e32(reg::SEC_CMD, ESCRIBIR | ((donde as u32) << 3) | palabra);
}

impl Claves {
    /// La entrada con que se cifra para `estacion` (o para el grupo) con el
    /// índice dado, y el tipo de cifrado del chip.
    pub fn buscar(&self, interfaz: u8, estacion: Option<u16>, indice: u8) -> Option<u8> {
        self.entradas
            .iter()
            .find(|k| k.ocupada && k.interfaz == interfaz && k.estacion == estacion && k.indice == indice)
            .map(|k| k.tipo)
    }

    pub fn poner(&mut self, e: &mut Equipo, clave: &Clave, mac: Mac) -> Result<UsoClave, Fallo> {
        let tipo = tipo_de(clave.cifrado).ok_or_else(|| Fallo::no_soportado("ese cifrado no lo hace el motor del chip"))?;
        if clave.clave.len() != clave.cifrado.largo_clave() || clave.indice > 3 {
            return Err(Fallo::nuevo(Causa::Argumento, "clave de un largo o índice que no corresponde"));
        }
        let existente = self.entradas.iter().position(|k| {
            k.ocupada && k.interfaz == clave.interfaz && k.estacion == clave.estacion && k.indice == clave.indice
        });
        let libre = || {
            let rango = match clave.estacion {
                None => {
                    let i = usize::from(clave.indice);
                    i..i + 1
                }
                Some(_) => DE_GRUPO..ENTRADAS,
            };
            rango.into_iter().find(|&i| !self.entradas[i].ocupada)
        };
        let donde = existente
            .or_else(libre)
            .ok_or_else(|| Fallo::nuevo(Causa::Lleno, "no quedan entradas de claves en el chip"))?;
        let mac = if clave.estacion.is_some() { mac } else { [0xff; 6] };
        let mut material = [0u8; 16];
        let n = clave.clave.len().min(16);
        material[..n].copy_from_slice(&clave.clave[..n]);
        let control = u32::from(clave.indice & 3)
            | (u32::from(tipo & 7) << 2)
            | (u32::from(clave.estacion.is_none()) << 6)
            | (1 << 15)
            | (u32::from(mac[0]) << 16)
            | (u32::from(mac[1]) << 24);
        // De la última palabra a la primera: la que valida la entrada va al final.
        escribir(e, donde, 7, 0);
        escribir(e, donde, 6, 0);
        for i in (0..4).rev() {
            let b = &material[i * 4..i * 4 + 4];
            escribir(e, donde, 2 + i as u32, u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
        }
        escribir(e, donde, 1, u32::from_le_bytes([mac[2], mac[3], mac[4], mac[5]]));
        escribir(e, donde, 0, control);
        material.fill(0);
        core::hint::black_box(&material);
        e.regs.comprobar("escribir una clave en el chip")?;
        self.entradas[donde] = Entrada { ocupada: true, interfaz: clave.interfaz, estacion: clave.estacion, indice: clave.indice, tipo };
        // El chip cifra con la trama ya con su cabecera de cifrado puesta por el
        // servicio; en TKIP el MIC de Michael es cosa del servicio, y las tramas
        // de gestión protegidas también.
        Ok(UsoClave {
            cabecera: CabeceraClave::Equipo,
            hueco_final: false,
            michael_equipo: clave.cifrado == Cifrado::Tkip,
            gestion_equipo: clave.cifrado == Cifrado::Ccmp128,
        })
    }

    fn borrar_entrada(&mut self, e: &mut Equipo, i: usize) {
        escribir(e, i, 0, 0);
        self.entradas[i] = Entrada::default();
    }

    pub fn quitar(&mut self, e: &mut Equipo, interfaz: u8, estacion: Option<u16>, indice: u8) -> Result<(), Fallo> {
        for i in 0..ENTRADAS {
            let k = self.entradas[i];
            if k.ocupada && k.interfaz == interfaz && k.estacion == estacion && k.indice == indice {
                self.borrar_entrada(e, i);
            }
        }
        e.regs.comprobar("borrar una clave del chip")
    }

    /// Las de una estación que se va.
    pub fn quitar_estacion(&mut self, e: &mut Equipo, estacion: u16) -> Result<(), Fallo> {
        for i in 0..ENTRADAS {
            if self.entradas[i].ocupada && self.entradas[i].estacion == Some(estacion) {
                self.borrar_entrada(e, i);
            }
        }
        e.regs.comprobar("borrar las claves de una estación")
    }

    /// Todas, en el chip y en la cuenta.
    pub fn vaciar(&mut self, e: &mut Equipo) -> Result<(), Fallo> {
        for i in 0..ENTRADAS {
            self.borrar_entrada(e, i);
        }
        e.regs.comprobar("borrar las claves del chip")
    }
}
