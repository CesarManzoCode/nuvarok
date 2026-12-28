//! Las claves puestas en la caché del chip. Los chips anteriores al AR2414
//! llevan las dos claves MIC de TKIP en entradas separadas; el AR5210 cifra en
//! el servicio (I-096).

use alloc::vec::Vec;

use atheros_hal::claves::{self, tipo};
use controlador::familias::wifi::{CabeceraClave, Cifrado, Clave, Modo, UsoClave};
use controlador::{Causa, Fallo};

use crate::chip::{Chip, Gen, SREV_2414};

/// Distancia a la entrada de la clave MIC.
const MIC: usize = 64;
/// Distancia a la entrada de recepción en los chips de MIC separadas.
const RECEPCION: usize = 32;

struct Escritura {
    entrada: usize,
    mac: Option<[u8; 6]>,
    mic_rx: [u8; 8],
    mic_tx: [u8; 8],
}

struct Puesta {
    interfaz: u8,
    estacion: Option<u16>,
    indice: u8,
    cifrado: u32,
    clave: Vec<u8>,
    /// La primera es la de envío.
    escrituras: Vec<Escritura>,
}

pub struct Llaves {
    usada: [bool; claves::ENTRADAS],
    puestas: Vec<Puesta>,
}

impl Default for Llaves {
    fn default() -> Llaves {
        Llaves { usada: [false; claves::ENTRADAS], puestas: Vec::new() }
    }
}

/// De quién es una clave.
#[derive(Clone, Copy)]
pub struct Duenio {
    pub estacion: Option<u16>,
    pub indice: u8,
}

fn trozo8(d: &[u8], desde: usize) -> [u8; 8] {
    d.get(desde..desde + 8).and_then(|t| t.try_into().ok()).unwrap_or([0; 8])
}

/// Las entradas que ocupa una clave escrita en `n`: en TKIP, también la de su
/// MIC.
fn ocupadas(n: usize, cifrado: u32) -> impl Iterator<Item = usize> {
    let cuantas = if cifrado == tipo::TKIP { 2 } else { 1 };
    [n, n + MIC].into_iter().take(cuantas)
}

impl Llaves {
    /// Deja vacía la caché del chip, que al encender trae basura.
    pub fn limpiar(&mut self, chip: &mut Chip) {
        let entradas = if chip.ver == Gen::Ar5210 { 64 } else { claves::ENTRADAS };
        for n in 0..entradas {
            claves::borrar(&mut chip.r, n);
        }
    }

    /// Vuelve a escribir las claves después de un reinicio.
    pub fn reponer(&mut self, chip: &mut Chip) {
        let junta = chip.srev >= SREV_2414;
        for p in &self.puestas {
            for e in &p.escrituras {
                claves::escribir(&mut chip.r, e.entrada, p.cifrado, &p.clave, e.mac, &e.mic_rx, &e.mic_tx, junta);
            }
        }
    }

    pub fn olvidar(&mut self) {
        *self = Llaves::default();
    }

    /// Busca una entrada libre (de 4 en adelante; las de 0 a 3 son de grupo).
    fn reservar(&self, tkip: bool, doble: bool) -> Option<usize> {
        let libre = |n: usize| self.usada.get(n) == Some(&false);
        // Las de 64 a 67 son las MIC de las claves de grupo.
        let fija = |n: usize| (MIC..MIC + 4).contains(&n);
        match (tkip, doble) {
            (false, _) => (4..claves::ENTRADAS).find(|&n| !fija(n) && libre(n)),
            (true, false) => (4..MIC).find(|&n| libre(n) && libre(n + MIC)),
            (true, true) => (4..RECEPCION)
                .find(|&n| [n, n + RECEPCION, n + MIC, n + RECEPCION + MIC].into_iter().all(libre)),
        }
    }

    /// `propia` es la dirección de la interfaz; `otra`, la de la estación si la
    /// clave es de pareja.
    pub fn poner(
        &mut self,
        chip: &mut Chip,
        c: &Clave,
        modo: Modo,
        propia: [u8; 6],
        otra: Option<[u8; 6]>,
    ) -> Result<UsoClave, Fallo> {
        if chip.ver == Gen::Ar5210 {
            return Err(Fallo::no_soportado("cifrar en el AR5210"));
        }
        let cifrado = match c.cifrado {
            Cifrado::Wep40 => tipo::WEP40,
            Cifrado::Wep104 => tipo::WEP104,
            Cifrado::Tkip => tipo::TKIP,
            Cifrado::Ccmp128 if chip.caps.aes => tipo::CCM,
            _ => return Err(Fallo::no_soportado("ese cifrado en el chip")),
        };
        let esperado = c.cifrado.largo_clave();
        if c.clave.len() < esperado || c.indice > 3 {
            return Err(Fallo::nuevo(Causa::Argumento, "la clave no tiene el largo o el índice que dice"));
        }
        let tkip = cifrado == tipo::TKIP;
        let junta = chip.srev >= SREV_2414;
        let punto = modo == Modo::PuntoAcceso;
        self.quitar(chip, c.interfaz, c.estacion, c.indice);

        // La MAC de la entrada, y si es de grupo en su índice fijo.
        let (mac, fija) = match c.estacion {
            None if !punto => (None, true),
            None => {
                let mut grupo = propia;
                grupo[0] |= 1;
                (Some(grupo), false)
            }
            Some(_) => {
                let otra = otra.ok_or_else(|| Fallo::nuevo(Causa::Argumento, "la clave es de una estación desconocida"))?;
                (Some(otra), c.indice != 0 && !punto)
            }
        };
        // Sin las MIC juntas, TKIP con dirección usa una entrada por sentido.
        let doble = tkip && !junta && mac.is_some() && !fija;
        let entrada = if fija {
            usize::from(c.indice)
        } else {
            self.reservar(tkip, doble)
                .ok_or_else(|| Fallo::nuevo(Causa::Lleno, "la caché de claves del chip está llena"))?
        };

        // En TKIP: la temporal, la MIC del autenticador y la del suplicante.
        let (autenticador, suplicante) = (trozo8(&c.clave, 16), trozo8(&c.clave, 24));
        let (mic_rx, mic_tx) = match (punto, c.estacion) {
            (true, Some(_)) => (suplicante, autenticador),
            (false, Some(_)) => (autenticador, suplicante),
            (_, None) => (autenticador, autenticador),
        };
        let escrituras = if doble {
            // Cada entrada lleva una sola MIC, en el lugar de la de recepción.
            Vec::from([
                Escritura { entrada, mac: None, mic_rx: mic_tx, mic_tx },
                Escritura { entrada: entrada + RECEPCION, mac, mic_rx, mic_tx },
            ])
        } else {
            Vec::from([Escritura { entrada, mac, mic_rx, mic_tx }])
        };
        let clave = c.clave[..esperado.min(16)].to_vec();
        for e in &escrituras {
            for n in ocupadas(e.entrada, cifrado) {
                if let Some(u) = self.usada.get_mut(n) {
                    *u = true;
                }
            }
            claves::escribir(&mut chip.r, e.entrada, cifrado, &clave, e.mac, &e.mic_rx, &e.mic_tx, junta);
        }
        self.puestas.push(Puesta {
            interfaz: c.interfaz,
            estacion: c.estacion,
            indice: c.indice,
            cifrado,
            clave,
            escrituras,
        });
        chip.r.comprobar()?;
        Ok(UsoClave { cabecera: CabeceraClave::Equipo, hueco_final: false, michael_equipo: tkip, gestion_equipo: true })
    }

    pub fn quitar(&mut self, chip: &mut Chip, interfaz: u8, estacion: Option<u16>, indice: u8) {
        self.quitar_si(chip, |p| p.interfaz == interfaz && p.estacion == estacion && p.indice == indice);
    }

    pub fn quitar_de_estacion(&mut self, chip: &mut Chip, estacion: u16) {
        self.quitar_si(chip, |p| p.estacion == Some(estacion));
    }

    pub fn quitar_de_interfaz(&mut self, chip: &mut Chip, interfaz: u8) {
        self.quitar_si(chip, |p| p.interfaz == interfaz);
    }

    fn quitar_si(&mut self, chip: &mut Chip, cual: impl Fn(&Puesta) -> bool) {
        let mut i = 0;
        while i < self.puestas.len() {
            if !cual(&self.puestas[i]) {
                i += 1;
                continue;
            }
            let p = self.puestas.remove(i);
            for e in &p.escrituras {
                claves::borrar(&mut chip.r, e.entrada);
                for n in ocupadas(e.entrada, p.cifrado) {
                    if let Some(u) = self.usada.get_mut(n) {
                        *u = false;
                    }
                }
            }
        }
    }

    /// La entrada con que se cifra un envío y su cifrado.
    pub fn para_enviar(&self, interfaz: u8, estacion: Option<u16>, indice: u8, de_pareja: bool) -> Option<(u8, Cifrado)> {
        let estacion = if de_pareja { estacion } else { None };
        let p = self.puestas.iter().find(|p| p.interfaz == interfaz && p.estacion == estacion && p.indice == indice)?;
        let cifrado = match p.cifrado {
            tipo::WEP40 => Cifrado::Wep40,
            tipo::WEP104 => Cifrado::Wep104,
            tipo::TKIP => Cifrado::Tkip,
            _ => Cifrado::Ccmp128,
        };
        Some((p.escrituras.first()?.entrada as u8, cifrado))
    }

    /// De quién es la entrada con que el chip descifró una trama.
    pub fn duenio(&self, entrada: u8) -> Option<Duenio> {
        self.puestas
            .iter()
            .find(|p| p.escrituras.iter().any(|e| e.entrada == usize::from(entrada)))
            .map(|p| Duenio { estacion: p.estacion, indice: p.indice })
    }
}
