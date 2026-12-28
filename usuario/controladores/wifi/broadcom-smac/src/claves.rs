//! La tabla de claves del núcleo, en su memoria compartida: cuatro de grupo (las
//! «por omisión») y cincuenta de pareja, cada una con la dirección de su
//! estación en la memoria de direcciones (RCMTA). El chip hace WEP y CCMP; el
//! TKIP, que necesita mezclar la clave en cada salto del número, lo hace el
//! servicio.

use alloc::format;

use controlador::Fallo;
use controlador::familias::wifi::{CabeceraClave, Cifrado, Clave, UsoClave};

use crate::d11::{D11, RCMTA_CUANTAS, SHM_RCMTA, anfitrion, shm};
use crate::trama::ClaveDeEnvio;

const DE_GRUPO: usize = 4;
const DE_PAREJA: usize = 50;
const TOTAL: usize = DE_GRUPO + DE_PAREJA;

#[derive(Clone, Copy)]
struct Ranura {
    interfaz: u8,
    estacion: Option<u16>,
    indice: u8,
    cifrado: Cifrado,
}

pub struct Claves {
    /// Donde empieza la tabla en la memoria compartida.
    tabla: u16,
    ranuras: [Option<Ranura>; TOTAL],
}

fn algoritmo(c: Cifrado) -> Option<u8> {
    match c {
        Cifrado::Wep40 => Some(1),
        Cifrado::Ccmp128 => Some(3),
        Cifrado::Wep104 => Some(4),
        _ => None,
    }
}

/// Bytes de IV tras la cabecera y de comprobación al final.
fn medidas(c: Cifrado) -> (usize, usize) {
    c.agregados()
}

impl Claves {
    /// Con el microcódigo ya corriendo: la tabla queda vacía.
    pub fn nuevas(d: &D11) -> Claves {
        let c = Claves { tabla: d.leer_compartida(shm::PUNTERO_CLAVES).wrapping_mul(2), ranuras: [None; TOTAL] };
        d.w16(RCMTA_CUANTAS, DE_PAREJA as u16);
        for i in 0..TOTAL {
            c.escribir(d, i, 0, &[], None);
        }
        c
    }

    fn direccion(d: &D11, i: usize, mac: Option<&[u8; 6]>) {
        let Some(n) = i.checked_sub(DE_GRUPO) else { return };
        let m = mac.copied().unwrap_or([0; 6]);
        d.poner_shm32(SHM_RCMTA, n as u16 * 2, u32::from_le_bytes([m[0], m[1], m[2], m[3]]));
        d.poner_shm16(SHM_RCMTA, n as u16 * 2 + 1, u16::from_le_bytes([m[4], m[5]]));
    }

    fn escribir(&self, d: &D11, i: usize, algoritmo: u8, clave: &[u8], mac: Option<&[u8; 6]>) {
        // La dirección se borra primero para que no se use a medio escribir.
        Self::direccion(d, i, None);
        d.escribir_compartida(shm::BLOQUE_CLAVES + i as u16 * 2, (i as u16) << 4 | u16::from(algoritmo));
        let mut b = [0u8; 16];
        let n = clave.len().min(16);
        b[..n].copy_from_slice(&clave[..n]);
        d.a_compartida(self.tabla.wrapping_add(i as u16 * 16), &b);
        b.fill(0);
        if mac.is_some() {
            Self::direccion(d, i, mac);
        }
    }

    pub fn poner(&mut self, d: &D11, c: &Clave, mac: Option<[u8; 6]>) -> Result<UsoClave, Fallo> {
        let Some(alg) = algoritmo(c.cifrado) else {
            return Err(Fallo::no_soportado(&format!("cifrar {:?} en el chip", c.cifrado)));
        };
        if c.clave.len() != c.cifrado.largo_clave() {
            return Err(Fallo::protocolo(format!("una clave de {:?} de {} bytes", c.cifrado, c.clave.len())));
        }
        let i = match c.estacion {
            None => {
                if usize::from(c.indice) >= DE_GRUPO {
                    return Err(Fallo::no_soportado("claves de gestión o de baliza en el chip"));
                }
                usize::from(c.indice)
            }
            Some(_) => {
                if mac.is_none() {
                    return Err(Fallo::protocolo("una clave de pareja de una estación que no está puesta"));
                }
                let suya = |r: &Option<Ranura>| r.is_some_and(|r| r.estacion == c.estacion && r.indice == c.indice);
                self.ranuras
                    .iter()
                    .position(suya)
                    .or_else(|| self.ranuras.iter().enumerate().skip(DE_GRUPO).find(|(_, r)| r.is_none()).map(|(i, _)| i))
                    .ok_or_else(|| Fallo::no_soportado("más claves de pareja en el chip: están las 50"))?
            }
        };
        self.escribir(d, i, alg, &c.clave, mac.as_ref().filter(|_| c.estacion.is_some()));
        if let Some(r) = self.ranuras.get_mut(i) {
            *r = Some(Ranura { interfaz: c.interfaz, estacion: c.estacion, indice: c.indice, cifrado: c.cifrado });
        }
        // Con WEP el microcódigo busca las claves por su índice.
        d.bandera(anfitrion::CLAVES_POR_OMISION, matches!(c.cifrado, Cifrado::Wep40 | Cifrado::Wep104));
        Ok(UsoClave { cabecera: CabeceraClave::Equipo, hueco_final: false, michael_equipo: false, gestion_equipo: true })
    }

    /// `estacion`: sus claves de pareja; sin ella, la de grupo `indice`.
    pub fn quitar(&mut self, d: &D11, interfaz: u8, estacion: Option<u16>, indice: u8) {
        for i in 0..TOTAL {
            let toca = self.ranuras[i].is_some_and(|r| {
                r.estacion == estacion && (estacion.is_some() || (r.interfaz == interfaz && r.indice == indice))
            });
            if toca {
                self.escribir(d, i, 0, &[], None);
                self.ranuras[i] = None;
            }
        }
    }

    pub fn quitar_de_interfaz(&mut self, d: &D11, interfaz: u8) {
        for i in 0..TOTAL {
            if self.ranuras[i].is_some_and(|r| r.interfaz == interfaz) {
                self.escribir(d, i, 0, &[], None);
                self.ranuras[i] = None;
            }
        }
    }

    pub fn para_envio(&self, interfaz: u8, estacion: Option<u16>, indice: u8, de_pareja: bool) -> Option<ClaveDeEnvio> {
        let (i, r) = self.ranuras.iter().enumerate().find_map(|(i, r)| {
            let r = (*r)?;
            let es = if de_pareja {
                estacion.is_some() && r.estacion == estacion && r.indice == indice
            } else {
                r.estacion.is_none() && r.interfaz == interfaz && r.indice == indice
            };
            es.then_some((i, r))
        })?;
        let (iv, final_) = medidas(r.cifrado);
        Some(ClaveDeEnvio { indice: i as u8, algoritmo: algoritmo(r.cifrado)?, iv, final_ })
    }

    /// El índice con que el servicio conoce la clave de la ranura `i`.
    pub fn recibida_con(&self, i: u8) -> Option<u8> {
        self.ranuras.get(usize::from(i)).copied().flatten().map(|r| r.indice)
    }
}
