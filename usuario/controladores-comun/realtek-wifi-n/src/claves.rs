//! La memoria de claves del MAC (CAM): cada entrada lleva el cifrado, el índice,
//! la dirección de la estación (la del punto de acceso en las de grupo) y la
//! clave. Se guarda qué entrada es de quién para quitarla.

use controlador::fallo::{Causa, Fallo};
use controlador::familias::wifi::{Cifrado, Clave};

use crate::bus::{Bus, m16};
use crate::regs as r;

/// Entradas que el silicio puede llegar a tener.
const TOPE: usize = 64;

#[derive(Clone, Copy)]
struct Ocupada {
    interfaz: u8,
    estacion: Option<u16>,
    indice: u8,
}

pub(crate) struct Claves {
    entradas: [Option<Ocupada>; TOPE],
    cuantas: usize,
}

/// El código de cifrado de la CAM.
fn codigo(c: Cifrado) -> Option<u32> {
    Some(match c {
        Cifrado::Wep40 => 1,
        Cifrado::Tkip => 2,
        Cifrado::Ccmp128 => 4,
        Cifrado::Wep104 => 5,
        _ => return None,
    })
}

/// Enciende el motor de cifrado con las claves por omisión para las de grupo.
pub(crate) fn activar_motor(bus: &dyn Bus) {
    m16(bus, r::CR, 0, r::CR_SECURITY_ENABLE);
    let v = r::SEC_CFG_TX_SEC_ENABLE
        | r::SEC_CFG_TXBC_USE_DEFKEY
        | r::SEC_CFG_RX_SEC_ENABLE
        | r::SEC_CFG_RXBC_USE_DEFKEY
        | r::SEC_CFG_TX_USE_DEFKEY
        | r::SEC_CFG_RX_USE_DEFKEY;
    bus.escribir8(r::SECURITY_CFG, v as u8);
}

impl Claves {
    pub fn nueva(cuantas: u8) -> Claves {
        Claves { entradas: [None; TOPE], cuantas: usize::from(cuantas).min(TOPE) }
    }

    /// Escribe la clave en una entrada libre (o en la que ya tenía ese dueño e
    /// índice) y devuelve cuál.
    pub fn poner(&mut self, bus: &dyn Bus, clave: &Clave, mac: &[u8; 6]) -> Result<u8, Fallo> {
        let Some(cifrado) = codigo(clave.cifrado) else {
            return Err(Fallo::no_soportado("cifrado en el chip"));
        };
        if clave.indice > 3 {
            return Err(Fallo::no_soportado("clave de gestión de grupo en el chip"));
        }
        let mismo = |o: &Ocupada| {
            o.interfaz == clave.interfaz && o.estacion == clave.estacion && o.indice == clave.indice
        };
        let libre = self
            .entradas
            .iter()
            .take(self.cuantas)
            .position(|e| e.as_ref().is_some_and(mismo))
            .or_else(|| self.entradas.iter().take(self.cuantas).position(Option::is_none));
        let Some(n) = libre else {
            return Err(Fallo::nuevo(Causa::Lleno, "la memoria de claves del chip está llena"));
        };

        let mut k = [0u8; 16];
        let largo = clave.clave.len().min(16);
        k[..largo].copy_from_slice(&clave.clave[..largo]);
        let mut control = (cifrado << 2) | u32::from(clave.indice) | r::CAM_WRITE_VALID;
        if clave.estacion.is_none() {
            control |= 1 << 6;
        }
        let palabra = |b: &[u8], i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        // De la última palabra a la primera: la entrada queda válida al final.
        for j in (0..6u32).rev() {
            let v = match j {
                0 => control | (u32::from(mac[0]) << 16) | (u32::from(mac[1]) << 24),
                1 => palabra(mac, 2),
                _ => palabra(&k, (j as usize - 2) * 4),
            };
            escribir(bus, n as u32, j, v);
        }
        self.entradas[n] = Some(Ocupada { interfaz: clave.interfaz, estacion: clave.estacion, indice: clave.indice });
        Ok(n as u8)
    }

    pub fn quitar(&mut self, bus: &dyn Bus, interfaz: u8, estacion: Option<u16>, indice: u8) {
        for n in 0..self.cuantas {
            if self.entradas[n].is_some_and(|o| o.interfaz == interfaz && o.estacion == estacion && o.indice == indice) {
                escribir(bus, n as u32, 0, 0);
                self.entradas[n] = None;
            }
        }
    }

    /// Las de una estación o una interfaz que se quita.
    pub fn quitar_todas(&mut self, bus: &dyn Bus, de: impl Fn(u8, Option<u16>) -> bool) {
        for n in 0..self.cuantas {
            if self.entradas[n].is_some_and(|o| de(o.interfaz, o.estacion)) {
                escribir(bus, n as u32, 0, 0);
                self.entradas[n] = None;
            }
        }
    }

    /// Borra la memoria entera al encender.
    pub fn vaciar(&mut self, bus: &dyn Bus) {
        bus.escribir32(r::CAM_CMD, r::CAM_CMD_POLLING | (1 << 30));
        self.entradas = [None; TOPE];
    }
}

fn escribir(bus: &dyn Bus, entrada: u32, palabra: u32, v: u32) {
    bus.escribir32(r::CAM_WRITE, v);
    let donde = (entrada << r::CAM_CMD_KEY_SHIFT).wrapping_add(palabra);
    bus.escribir32(r::CAM_CMD, r::CAM_CMD_POLLING | r::CAM_CMD_WRITE | donde);
    controlador::espera::pausa_us(100);
}
