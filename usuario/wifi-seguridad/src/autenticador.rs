//! El saludo de 4 vías y el de grupo por el lado del punto de acceso, para una
//! estación. Sin FT ni varios enlaces: el punto propio no los ofrece.

use alloc::vec::Vec;

use crate::derivar::{Forma, Ptk, pmkid};
use crate::llave::{self, Armar, ClaveGrupo, Llave, Trozos, info};
use crate::suplicante::Accion;
use crate::{Cifrado, Mac, Seguridad, azar};

/// Cada cuánto se repite un mensaje sin respuesta y cuántas veces.
pub const ESPERA_MS: u64 = 1000;
const INTENTOS: u8 = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fase {
    /// Se mandó el primero y se espera el segundo.
    Primero,
    Tercero,
    Lista,
    /// Se mandó la de grupo nueva.
    Grupo,
}

/// Qué pasó con la estación.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fin {
    /// No contestó tras todos los intentos.
    SinRespuesta,
    /// Sus elementos no son los que mandó al asociarse.
    ElementosDistintos,
}

pub struct Autenticador {
    propia: Mac,
    estacion: Mac,
    seguridad: Seguridad,
    pareja: Cifrado,
    forma: Forma,
    pmk: Vec<u8>,
    pmkid: Option<[u8; 16]>,
    /// Los de la baliza propia (WPA o RSN, y RSNXE) y los de la estación.
    elementos: Vec<u8>,
    de_estacion: Vec<u8>,
    grupo: Vec<ClaveGrupo>,
    anonce: [u8; 32],
    ptk: Option<Ptk>,
    contador: u64,
    fase: Fase,
    intentos: u8,
    /// Una contraseña equivocada se nota en que la firma del segundo no cuadra.
    firmas_malas: u8,
}

impl Autenticador {
    /// `elementos`: el RSNE (o el de WPA) y el RSNXE de la baliza; `de_estacion`:
    /// el RSNE y el RSNXE de su petición de asociación.
    #[allow(clippy::too_many_arguments)]
    pub fn nuevo(
        propia: Mac,
        estacion: Mac,
        seguridad: Seguridad,
        pmk: Vec<u8>,
        pmkid_dada: Option<[u8; 16]>,
        elementos: Vec<u8>,
        de_estacion: Vec<u8>,
        grupo: Vec<ClaveGrupo>,
    ) -> Option<Autenticador> {
        let (akm, pareja) = (seguridad.akm?, seguridad.pareja?);
        let forma = Forma::de(akm, pareja, pmk.len());
        let pmkid = pmkid_dada.or_else(|| pmkid(akm, &pmk, &propia, &estacion));
        Some(Autenticador {
            propia,
            estacion,
            seguridad,
            pareja,
            forma,
            pmk,
            pmkid,
            elementos,
            de_estacion,
            grupo,
            anonce: azar()?,
            ptk: None,
            contador: 0,
            fase: Fase::Primero,
            intentos: 0,
            firmas_malas: 0,
        })
    }

    pub fn lista(&self) -> bool {
        matches!(self.fase, Fase::Lista | Fase::Grupo)
    }

    /// Hubo un segundo mensaje con la firma mal: casi siempre es otra contraseña.
    pub fn clave_mala(&self) -> bool {
        self.firmas_malas > 0 && !self.lista()
    }

    /// El primer mensaje.
    pub fn empezar(&mut self) -> Option<Vec<u8>> {
        self.fase = Fase::Primero;
        self.intentos = 1;
        self.mandar()
    }

    fn largo_clave(&self) -> u16 {
        self.pareja.largo_clave() as u16
    }

    /// El mensaje de la fase en que se está, con un contador nuevo.
    fn mandar(&mut self) -> Option<Vec<u8>> {
        self.contador = self.contador.wrapping_add(1);
        let wpa1 = self.seguridad.wpa1;
        let base = Armar { wpa1, contador: self.contador, largo_clave: self.largo_clave(), ..Armar::default() };
        match self.fase {
            Fase::Primero => {
                let mut datos = Vec::new();
                if let Some(p) = self.pmkid.filter(|_| !wpa1) {
                    llave::poner_pmkid(&mut datos, &p);
                }
                Armar { info: info::PAREJA | info::ACUSAR, nonce: self.anonce, datos, ..base }.hacer(&self.forma, None, None)
            }
            Fase::Tercero => {
                let ptk = self.ptk.as_ref()?;
                let mut datos = self.elementos.clone();
                let marcas = info::PAREJA | info::ACUSAR | info::INSTALAR;
                if wpa1 {
                    return Armar { info: marcas, nonce: self.anonce, datos, ..base }.hacer(&self.forma, Some(&ptk.kck), None);
                }
                for c in &self.grupo {
                    llave::poner_clave(&mut datos, c);
                }
                let rsc = self.rsc();
                Armar { info: marcas | info::SEGURA, nonce: self.anonce, datos, rsc, ..base }
                    .hacer(&self.forma, Some(&ptk.kck), Some((&ptk.kek[..], azar()?)))
            }
            Fase::Grupo => {
                let ptk = self.ptk.as_ref()?;
                let marcas = info::ACUSAR | info::SEGURA;
                let rsc = self.rsc();
                if wpa1 {
                    let c = self.grupo.iter().find(|c| c.indice < 4)?;
                    let marcas = marcas | (u16::from(c.indice) << 4) | if c.transmite { info::INSTALAR } else { 0 };
                    let largo_clave = c.clave.len() as u16;
                    return Armar { info: marcas, datos: c.clave.clone(), rsc, nonce: azar()?, largo_clave, ..base }
                        .hacer(&self.forma, Some(&ptk.kck), Some((&ptk.kek[..], azar()?)));
                }
                let mut datos = Vec::new();
                for c in &self.grupo {
                    llave::poner_clave(&mut datos, c);
                }
                Armar { info: marcas, datos, rsc, largo_clave: 0, ..base }.hacer(&self.forma, Some(&ptk.kck), Some((&ptk.kek[..], azar()?)))
            }
            Fase::Lista => None,
        }
    }

    fn rsc(&self) -> u64 {
        self.grupo.iter().find(|c| c.indice < 4).map_or(0, |c| c.rsc)
    }

    /// Pasó `ESPERA_MS` sin que llegara lo que se esperaba: repite o se rinde.
    pub fn vencer(&mut self) -> Result<Option<Vec<u8>>, Fin> {
        if self.fase == Fase::Lista {
            return Ok(None);
        }
        if self.intentos >= INTENTOS {
            return Err(Fin::SinRespuesta);
        }
        self.intentos += 1;
        Ok(self.mandar())
    }

    /// Reparte claves de grupo nuevas.
    pub fn cambiar_grupo(&mut self, grupo: Vec<ClaveGrupo>) -> Option<Vec<u8>> {
        self.grupo = grupo;
        if !self.lista() {
            // Las lleva el tercer mensaje.
            return None;
        }
        self.fase = Fase::Grupo;
        self.intentos = 1;
        self.mandar()
    }

    pub fn recibir(&mut self, trama: &[u8]) -> Result<Vec<Accion>, Fin> {
        let Some(l) = Llave::leer(trama, self.forma.mic) else { return Ok(Vec::new()) };
        // Se admite la respuesta a un intento anterior del mismo mensaje.
        let reciente = l.contador <= self.contador && l.contador.saturating_add(u64::from(self.intentos)) > self.contador;
        if l.wpa1 != self.seguridad.wpa1 || l.tiene(info::ACUSAR) || l.tiene(info::PIDE) || !reciente {
            return Ok(Vec::new());
        }
        match (self.fase, l.tiene(info::PAREJA)) {
            (Fase::Primero, true) => self.segundo(&l),
            (Fase::Tercero, true) => Ok(self.cuarto(&l)),
            (Fase::Grupo, false) => {
                if self.ptk.as_ref().is_some_and(|p| l.firma_buena(&self.forma, &p.kck)) {
                    self.fase = Fase::Lista;
                    self.intentos = 0;
                }
                Ok(Vec::new())
            }
            _ => Ok(Vec::new()),
        }
    }

    fn segundo(&mut self, l: &Llave<'_>) -> Result<Vec<Accion>, Fin> {
        let ptk = Ptk::derivar(&self.forma, self.pareja, &self.pmk, &self.propia, &self.estacion, &self.anonce, &l.nonce);
        if !l.firma_buena(&self.forma, &ptk.kck) {
            self.firmas_malas = self.firmas_malas.saturating_add(1);
            return Ok(Vec::new());
        }
        let t = Trozos::leer(l.datos, 0);
        let suyos = if self.seguridad.wpa1 { t.wpa } else { [t.rsne.concat(), t.rsnxe].concat() };
        if suyos != self.de_estacion {
            return Err(Fin::ElementosDistintos);
        }
        self.ptk = Some(ptk);
        self.fase = Fase::Tercero;
        self.intentos = 1;
        Ok(self.mandar().map(Accion::Enviar).into_iter().collect())
    }

    fn cuarto(&mut self, l: &Llave<'_>) -> Vec<Accion> {
        let Some(ptk) = &self.ptk else { return Vec::new() };
        if !l.firma_buena(&self.forma, &ptk.kck) {
            return Vec::new();
        }
        let mut a = alloc::vec![Accion::PonerPareja { cifrado: self.pareja, clave: ptk.tk.clone() }, Accion::Lista];
        self.fase = Fase::Lista;
        self.intentos = 0;
        if self.seguridad.wpa1 {
            // En WPA la de grupo va en su propio saludo, ya cifrado.
            self.fase = Fase::Grupo;
            self.intentos = 1;
            a.extend(self.mandar().map(Accion::Enviar));
        }
        a
    }
}

impl Drop for Autenticador {
    fn drop(&mut self) {
        cripto::borrar(&mut self.pmk);
    }
}
