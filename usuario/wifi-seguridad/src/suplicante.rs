//! El saludo de 4 vías y el de grupo por el lado de la estación (IEEE 802.11,
//! 12.7.6 y 12.7.7), en WPA, WPA2, WPA3, OWE y FT, con uno o varios enlaces.

use alloc::vec::Vec;

use crate::derivar::{Forma, Ptk, pmkid, pmkid_192};
use crate::ft::Jerarquia;
use crate::llave::{self, Armar, ClaveGrupo, EnlaceMlo, Llave, Trozos, info};
use crate::rsn::Rsn;
use crate::{Akm, Cifrado, Mac, Seguridad, azar};

/// Lo que hay que hacer tras una trama, en ese orden.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Accion {
    /// Mandar esta trama 802.1X (EtherType 0x888e), con la clave de pareja que
    /// haya puesta en ese momento.
    Enviar(Vec<u8>),
    /// Poner la clave de pareja: índice 0, desde el paquete 0.
    PonerPareja { cifrado: Cifrado, clave: Vec<u8> },
    PonerGrupo { cifrado: Cifrado, clave: ClaveGrupo },
    /// Ya pueden pasar los datos.
    Lista,
    /// No se puede seguir: hay que desconectarse.
    Fallo(Fallo),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fallo {
    /// Los elementos de seguridad del punto no son los de su baliza: alguien los
    /// cambió por el camino.
    ElementosDistintos,
    /// El punto usa una PMK que no es la que se tiene.
    OtraPmk,
    /// El tercer mensaje no trae las claves que tenía que traer.
    SinClaves,
    SinAzar,
}

impl Fallo {
    pub fn texto(self) -> &'static str {
        match self {
            Fallo::ElementosDistintos => "la seguridad que dice el punto en el saludo no es la de su baliza",
            Fallo::OtraPmk => "el punto usa una clave maestra distinta",
            Fallo::SinClaves => "el punto no mandó todas las claves de grupo",
            Fallo::SinAzar => "el sistema no dio números al azar",
        }
    }

    /// El motivo de desconexión de 802.11 que le corresponde.
    pub fn motivo(self) -> u16 {
        match self {
            // «Los elementos del saludo son distintos».
            Fallo::ElementosDistintos => 17,
            Fallo::OtraPmk | Fallo::SinClaves | Fallo::SinAzar => 1,
        }
    }
}

/// Con qué se entra al saludo. En WPA, `rsne_propio` y `rsne_punto` son los
/// elementos de Microsoft.
#[derive(Clone, Default)]
pub struct Config {
    /// Las direcciones de los dos: las de los MLD si hay varios enlaces.
    pub propia: Mac,
    pub punto: Mac,
    pub seguridad: Seguridad,
    pub pmk: Vec<u8>,
    /// Los elementos enteros: los mandados al asociarse y los de la baliza.
    pub rsne_propio: Vec<u8>,
    pub rsnxe_propio: Vec<u8>,
    pub rsne_punto: Vec<u8>,
    pub rsnxe_punto: Vec<u8>,
    /// Con FT: la jerarquía ya calculada y los MDE y FTE de la respuesta a la
    /// asociación.
    pub ft: Option<Jerarquia>,
    pub mde: Vec<u8>,
    pub fte: Vec<u8>,
    /// Con varios enlaces: los propios (sin elementos) y los del punto (con los de
    /// la baliza de cada uno).
    pub enlaces_propios: Vec<EnlaceMlo>,
    pub enlaces_punto: Vec<EnlaceMlo>,
}

pub struct Suplicante {
    c: Config,
    akm: Akm,
    pareja: Cifrado,
    forma: Forma,
    anonce: Option<[u8; 32]>,
    snonce: [u8; 32],
    /// La que se está acordando y la que ya vale.
    nueva: Option<Ptk>,
    vigente: Option<Ptk>,
    /// El último contador con firma buena.
    contador: Option<u64>,
    /// Las claves de grupo puestas: volver a poner la misma repetiría números de
    /// paquete.
    puestas: Vec<ClaveGrupo>,
    lista: bool,
}

impl Suplicante {
    /// `None` si la seguridad no lleva saludo de claves.
    pub fn nuevo(c: Config) -> Option<Suplicante> {
        let (akm, pareja) = (c.seguridad.akm?, c.seguridad.pareja?);
        let forma = Forma::de(akm, pareja, c.pmk.len());
        Some(Suplicante {
            c,
            akm,
            pareja,
            forma,
            anonce: None,
            snonce: [0; 32],
            nueva: None,
            vigente: None,
            contador: None,
            puestas: Vec::new(),
            lista: false,
        })
    }

    /// Empieza ya con la clave acordada por FT.
    pub fn con_clave(mut self, ptk: Ptk, grupo: Vec<ClaveGrupo>) -> Suplicante {
        self.vigente = Some(ptk);
        self.puestas = grupo;
        self.lista = true;
        self
    }

    pub fn lista(&self) -> bool {
        self.lista
    }

    /// KEK, KCK y contador, para que el chip conteste mientras el equipo duerme.
    pub fn para_dormir(&self) -> Option<(Vec<u8>, Vec<u8>, u64)> {
        let p = self.vigente.as_ref()?;
        Some((p.kek.clone(), p.kck.clone(), self.contador.unwrap_or(0)))
    }

    /// La PMKID de la suite de 192 bits, que sale de la KCK.
    pub fn pmkid_192(&self) -> Option<[u8; 16]> {
        let p = self.vigente.as_ref()?;
        (self.akm == Akm::SuiteB192).then(|| pmkid_192(&p.kck, &self.c.punto, &self.c.propia))
    }

    /// Atiende una trama 802.1X de clave. Lo que no es para este momento, o no
    /// trae una firma buena, se ignora sin decir nada.
    pub fn recibir(&mut self, trama: &[u8]) -> Vec<Accion> {
        let Some(l) = Llave::leer(trama, self.forma.mic) else { return Vec::new() };
        if l.wpa1 != self.c.seguridad.wpa1 || l.info & info::VERSION != self.forma.version || !l.tiene(info::ACUSAR) || l.tiene(info::PIDE) {
            return Vec::new();
        }
        if self.contador.is_some_and(|c| l.contador <= c) {
            return Vec::new();
        }
        match (l.tiene(info::PAREJA), l.tiene(info::MIC)) {
            (true, false) => self.primero(&l),
            (true, true) => self.tercero(&l),
            (false, true) => self.grupo(&l),
            (false, false) => Vec::new(),
        }
    }

    fn primero(&mut self, l: &Llave<'_>) -> Vec<Accion> {
        let t = Trozos::leer(l.datos, 0);
        // Con qué PMK viene el punto, si lo dice y se sabe la propia.
        if let (Some(suya), Some(nuestra)) = (t.pmkid, pmkid(self.akm, &self.c.pmk, &self.c.punto, &self.c.propia)) {
            if suya != nuestra && self.akm.es_dot1x() {
                return alloc::vec![Accion::Fallo(Fallo::OtraPmk)];
            }
        }
        // El mismo saludo repetido conserva el nonce propio.
        if self.anonce != Some(l.nonce) || self.nueva.is_none() {
            let Some(n) = azar::<32>() else { return alloc::vec![Accion::Fallo(Fallo::SinAzar)] };
            self.snonce = n;
            self.anonce = Some(l.nonce);
            self.nueva = Some(match &self.c.ft {
                Some(j) => j.ptk(&self.forma, self.pareja, &self.c.punto, &self.c.propia, &l.nonce, &n),
                None => Ptk::derivar(&self.forma, self.pareja, &self.c.pmk, &self.c.punto, &self.c.propia, &l.nonce, &n),
            });
        }
        let Some(ptk) = &self.nueva else { return Vec::new() };
        let mut datos = self.rsne_del_saludo();
        datos.extend_from_slice(&self.c.rsnxe_propio);
        if self.c.ft.is_some() {
            datos.extend_from_slice(&self.c.mde);
            datos.extend_from_slice(&self.c.fte);
        }
        if !self.c.enlaces_propios.is_empty() {
            llave::poner_mac(&mut datos, &self.c.propia);
            for e in &self.c.enlaces_propios {
                llave::poner_enlace(&mut datos, e);
            }
        }
        let m = Armar {
            wpa1: self.c.seguridad.wpa1,
            info: info::PAREJA,
            contador: l.contador,
            nonce: self.snonce,
            datos,
            ..Armar::default()
        };
        m.hacer(&self.forma, Some(&ptk.kck), None).map(Accion::Enviar).into_iter().collect()
    }

    /// El RSNE del segundo mensaje: con FT lleva el nombre de la PMK-R1.
    fn rsne_del_saludo(&self) -> Vec<u8> {
        let propio = &self.c.rsne_propio;
        let Some(j) = &self.c.ft else { return propio.clone() };
        match propio.get(2..).and_then(Rsn::leer) {
            Some(mut r) => {
                r.pmkids = alloc::vec![j.r1_nombre];
                r.escribir()
            }
            None => propio.clone(),
        }
    }

    fn tercero(&mut self, l: &Llave<'_>) -> Vec<Accion> {
        // Solo el nonce del primer mensaje vale: si no, es de otro saludo.
        if self.anonce != Some(l.nonce) {
            return Vec::new();
        }
        let Some(ptk) = self.nueva.clone().or_else(|| self.vigente.clone()) else { return Vec::new() };
        if !l.firma_buena(&self.forma, &ptk.kck) {
            return Vec::new();
        }
        self.contador = Some(l.contador);
        let Some(datos) = l.abrir(&ptk.kek) else { return Vec::new() };
        let t = Trozos::leer(&datos, l.rsc);
        if !self.elementos_iguales(&t) {
            return alloc::vec![Accion::Fallo(Fallo::ElementosDistintos)];
        }
        if !self.c.seguridad.wpa1 && !self.trae_todo(&t) {
            return alloc::vec![Accion::Fallo(Fallo::SinClaves)];
        }

        let mut acciones = Vec::new();
        let mut datos = Vec::new();
        if !self.c.enlaces_propios.is_empty() {
            llave::poner_mac(&mut datos, &self.c.propia);
        }
        let m = Armar {
            wpa1: self.c.seguridad.wpa1,
            info: info::PAREJA | (l.info & info::SEGURA),
            contador: l.contador,
            datos,
            ..Armar::default()
        };
        acciones.extend(m.hacer(&self.forma, Some(&ptk.kck), None).map(Accion::Enviar));
        // Un tercer mensaje repetido solo se vuelve a contestar: poner otra vez la
        // misma clave reiniciaría los números de paquete.
        if let Some(nueva) = self.nueva.take() {
            if self.vigente.as_ref() != Some(&nueva) {
                acciones.push(Accion::PonerPareja { cifrado: self.pareja, clave: nueva.tk.clone() });
            }
            self.vigente = Some(nueva);
        }
        self.poner_grupo(t.claves, &mut acciones);
        // En WPA la clave de grupo llega aparte.
        if !self.c.seguridad.wpa1 && !self.lista {
            self.lista = true;
            acciones.push(Accion::Lista);
        }
        acciones
    }

    fn elementos_iguales(&self, t: &Trozos) -> bool {
        let c = &self.c;
        if c.seguridad.wpa1 {
            return c.rsne_punto.is_empty() || t.wpa == c.rsne_punto;
        }
        if !c.enlaces_punto.is_empty() {
            return t.mac == Some(c.punto)
                && c.enlaces_punto.iter().all(|e| {
                    t.enlaces.iter().any(|x| x.id == e.id && x.mac == e.mac && x.rsne == e.rsne && x.rsnxe == e.rsnxe)
                });
        }
        let Some(rsne) = t.rsne.first() else { return false };
        if t.rsnxe != c.rsnxe_punto {
            return false;
        }
        match &c.ft {
            // Con FT el elemento lleva de más el nombre de la PMK-R1.
            Some(j) => {
                let (Some(mut a), Some(mut b)) = (rsne.get(2..).and_then(Rsn::leer), c.rsne_punto.get(2..).and_then(Rsn::leer)) else {
                    return false;
                };
                let nombre = a.pmkids.contains(&j.r1_nombre);
                a.pmkids.clear();
                b.pmkids.clear();
                nombre && a == b && t.mde == c.mde && crate::ft::mismos_duenos(&t.fte, &c.fte)
            }
            None => *rsne == c.rsne_punto,
        }
    }

    /// Las de datos y, con la gestión protegida, las de gestión de cada enlace.
    fn trae_todo(&self, t: &Trozos) -> bool {
        let hay = |enlace: u8, indices: core::ops::RangeInclusive<u8>| {
            t.claves.iter().any(|c| c.enlace == enlace && indices.contains(&c.indice))
        };
        let completo = |enlace| hay(enlace, 0..=3) && (!self.c.seguridad.gestion_protegida || hay(enlace, 4..=5));
        if self.c.enlaces_punto.is_empty() { completo(0) } else { self.c.enlaces_punto.iter().all(|e| completo(e.id)) }
    }

    fn poner_grupo(&mut self, claves: Vec<ClaveGrupo>, acciones: &mut Vec<Accion>) {
        for c in claves {
            let s = &self.c.seguridad;
            let Some(cifrado) = llave::cifrado_de(c.indice, s.grupo, s.gestion_grupo) else { continue };
            if c.clave.len() != cifrado.largo_clave() {
                continue;
            }
            let igual = |p: &ClaveGrupo| p.enlace == c.enlace && p.indice == c.indice;
            if self.puestas.iter().any(|p| igual(p) && p.clave == c.clave) {
                continue;
            }
            self.puestas.retain(|p| !igual(p));
            self.puestas.push(c.clone());
            acciones.push(Accion::PonerGrupo { cifrado, clave: c });
        }
    }

    fn grupo(&mut self, l: &Llave<'_>) -> Vec<Accion> {
        let Some(ptk) = self.vigente.clone() else { return Vec::new() };
        if !l.firma_buena(&self.forma, &ptk.kck) {
            return Vec::new();
        }
        self.contador = Some(l.contador);
        let Some(datos) = l.abrir(&ptk.kek) else { return Vec::new() };
        let claves = if self.c.seguridad.wpa1 {
            // Los datos son la clave misma y su índice va en la cabecera.
            let largo = usize::from(l.largo_clave);
            let Some(clave) = datos.get(..largo) else { return Vec::new() };
            alloc::vec![ClaveGrupo {
                enlace: 0,
                indice: ((l.info & info::INDICE) >> 4) as u8,
                clave: clave.to_vec(),
                rsc: l.rsc,
                transmite: l.tiene(info::INSTALAR),
            }]
        } else {
            Trozos::leer(&datos, l.rsc).claves
        };
        if claves.is_empty() {
            return Vec::new();
        }
        let mut acciones = Vec::new();
        let mut datos = Vec::new();
        if !self.c.enlaces_propios.is_empty() {
            llave::poner_mac(&mut datos, &self.c.propia);
        }
        let m = Armar {
            wpa1: self.c.seguridad.wpa1,
            info: info::SEGURA | (l.info & info::INDICE),
            contador: l.contador,
            datos,
            ..Armar::default()
        };
        acciones.extend(m.hacer(&self.forma, Some(&ptk.kck), None).map(Accion::Enviar));
        self.poner_grupo(claves, &mut acciones);
        if !self.lista {
            self.lista = true;
            acciones.push(Accion::Lista);
        }
        acciones
    }

    /// Le avisa al punto de un MIC de Michael malo (TKIP). Dos en un minuto obligan
    /// a desconectarse: eso lo lleva quien llama.
    pub fn avisar_michael(&self, grupo: bool) -> Option<Vec<u8>> {
        let ptk = self.vigente.as_ref()?;
        let m = Armar {
            wpa1: self.c.seguridad.wpa1,
            info: info::PIDE | info::ERROR | info::SEGURA | if grupo { 0 } else { info::PAREJA },
            contador: self.contador.map_or(0, |c| c.wrapping_add(1)),
            ..Armar::default()
        };
        m.hacer(&self.forma, Some(&ptk.kck), None)
    }
}
