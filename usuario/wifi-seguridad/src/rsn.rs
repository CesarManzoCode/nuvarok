//! Los elementos con que una red dice su seguridad y una estación la que eligió:
//! RSN (48), el WPA de Microsoft (221, `00-50-f2:1`) y RSNXE (244).

use alloc::vec;
use alloc::vec::Vec;

use crate::{Akm, Cifrado, Elementos, Seguridad};

/// Bits de `Rsn::capacidades`.
pub mod capacidad {
    pub const PREAUTENTICACION: u16 = 1 << 0;
    pub const GESTION_EXIGIDA: u16 = 1 << 6;
    pub const GESTION_PROTEGIDA: u16 = 1 << 7;
}

/// Bits de RSNXE, contando desde el bit 0 de su primer byte.
pub mod extendida {
    /// SAE con hash-to-element.
    pub const SAE_H2E: u32 = 1 << 5;
}

/// El selector «el mismo que el de grupo» y «tráfico de grupo no permitido».
const USAR_GRUPO: u32 = 0x000f_ac00;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Rsn {
    pub wpa1: bool,
    /// `None`: uno que no se conoce (la red no se puede usar) o prohibido.
    pub grupo: Option<Cifrado>,
    pub parejas: Vec<Cifrado>,
    pub akms: Vec<Akm>,
    pub capacidades: u16,
    pub pmkids: Vec<[u8; 16]>,
    pub gestion_grupo: Option<Cifrado>,
}

struct Lector<'a>(&'a [u8]);

impl<'a> Lector<'a> {
    fn u16(&mut self) -> Option<u16> {
        let (a, r) = self.0.split_first_chunk::<2>()?;
        self.0 = r;
        Some(u16::from_le_bytes(*a))
    }

    fn selector(&mut self) -> Option<u32> {
        let (a, r) = self.0.split_first_chunk::<4>()?;
        self.0 = r;
        Some(u32::from_be_bytes(*a))
    }

    /// Una lista con su cuenta de dos bytes delante. `Err` si se corta a medias.
    fn lista(&mut self) -> Result<Vec<u32>, ()> {
        let n = self.u16().ok_or(())?;
        (0..n).map(|_| self.selector().ok_or(())).collect()
    }
}

fn cifrado_de(selector: u32, wpa1: bool) -> Option<Cifrado> {
    if !wpa1 {
        return Cifrado::de_selector(selector);
    }
    match selector {
        0x0050_f201 => Some(Cifrado::Wep40),
        0x0050_f202 => Some(Cifrado::Tkip),
        0x0050_f204 => Some(Cifrado::Ccmp128),
        0x0050_f205 => Some(Cifrado::Wep104),
        _ => None,
    }
}

fn selector_de(c: Cifrado, wpa1: bool) -> u32 {
    if wpa1 { 0x0050_f200 | (c.selector() & 0xff) } else { c.selector() }
}

impl Rsn {
    /// Lo que vale cuando el elemento se corta tras la versión.
    fn supuesto(wpa1: bool) -> Rsn {
        let c = if wpa1 { Cifrado::Tkip } else { Cifrado::Ccmp128 };
        Rsn {
            wpa1,
            grupo: Some(c),
            parejas: vec![c],
            akms: vec![if wpa1 { Akm::WpaDot1x } else { Akm::Dot1x }],
            capacidades: 0,
            pmkids: Vec::new(),
            gestion_grupo: None,
        }
    }

    /// Del cuerpo del elemento RSN.
    pub fn leer(cuerpo: &[u8]) -> Option<Rsn> {
        Rsn::campos(cuerpo, false)
    }

    /// Del cuerpo del elemento de Microsoft, si es el de WPA.
    pub fn leer_wpa(cuerpo: &[u8]) -> Option<Rsn> {
        Rsn::campos(cuerpo.strip_prefix(&[0x00, 0x50, 0xf2, 0x01])?, true)
    }

    fn campos(cuerpo: &[u8], wpa1: bool) -> Option<Rsn> {
        let mut l = Lector(cuerpo);
        if l.u16()? != 1 {
            return None;
        }
        let mut r = Rsn::supuesto(wpa1);
        if l.0.is_empty() {
            return Some(r);
        }
        r.grupo = cifrado_de(l.selector()?, wpa1);
        if l.0.is_empty() {
            return Some(r);
        }
        let parejas = l.lista().ok()?;
        r.parejas = parejas
            .into_iter()
            .filter_map(|s| if s == USAR_GRUPO { r.grupo } else { cifrado_de(s, wpa1) })
            .filter(|c| !c.es_de_integridad())
            .collect();
        if l.0.is_empty() {
            return Some(r);
        }
        r.akms = l.lista().ok()?.into_iter().filter_map(Akm::de_selector).collect();
        if l.0.is_empty() {
            return Some(r);
        }
        r.capacidades = l.u16()?;
        if wpa1 {
            // Ese campo en WPA no lleva nada de la gestión.
            r.capacidades = 0;
            return Some(r);
        }
        if r.capacidades & capacidad::GESTION_PROTEGIDA != 0 {
            r.gestion_grupo = Some(Cifrado::BipCmac128);
        }
        if l.0.is_empty() {
            return Some(r);
        }
        for _ in 0..l.u16()? {
            let (p, resto) = l.0.split_first_chunk::<16>()?;
            r.pmkids.push(*p);
            l.0 = resto;
        }
        if let Some(s) = l.selector() {
            r.gestion_grupo = Cifrado::de_selector(s).filter(|c| c.es_de_integridad());
        }
        Some(r)
    }

    /// El elemento entero, con su id y su largo.
    pub fn escribir(&self) -> Vec<u8> {
        let mut c = Vec::new();
        if self.wpa1 {
            c.extend_from_slice(&[0x00, 0x50, 0xf2, 0x01]);
        }
        c.extend_from_slice(&[1, 0]);
        // Sin cifrado de grupo se dice que no se permite ese tráfico.
        let grupo = self.grupo.map_or(0x000f_ac07, |g| selector_de(g, self.wpa1));
        c.extend_from_slice(&grupo.to_be_bytes());
        c.extend_from_slice(&(self.parejas.len() as u16).to_le_bytes());
        for p in &self.parejas {
            c.extend_from_slice(&selector_de(*p, self.wpa1).to_be_bytes());
        }
        c.extend_from_slice(&(self.akms.len() as u16).to_le_bytes());
        for a in &self.akms {
            c.extend_from_slice(&a.selector().to_be_bytes());
        }
        if !self.wpa1 {
            c.extend_from_slice(&self.capacidades.to_le_bytes());
            if !self.pmkids.is_empty() || self.gestion_grupo.is_some() {
                c.extend_from_slice(&(self.pmkids.len() as u16).to_le_bytes());
                for p in &self.pmkids {
                    c.extend_from_slice(p);
                }
            }
            if let Some(g) = self.gestion_grupo {
                c.extend_from_slice(&g.selector().to_be_bytes());
            }
        }
        let mut e = Vec::new();
        crate::poner_elemento(&mut e, if self.wpa1 { 221 } else { 48 }, &c);
        e
    }

    /// El que manda una estación con lo que eligió.
    pub fn de_seguridad(s: &Seguridad, pmkids: &[[u8; 16]]) -> Option<Rsn> {
        let mut capacidades = 0;
        if s.gestion_protegida {
            capacidades |= capacidad::GESTION_PROTEGIDA;
        }
        if s.gestion_exigida {
            capacidades |= capacidad::GESTION_EXIGIDA;
        }
        Some(Rsn {
            wpa1: s.wpa1,
            grupo: s.grupo,
            parejas: vec![s.pareja?],
            akms: vec![s.akm?],
            capacidades,
            pmkids: pmkids.to_vec(),
            gestion_grupo: if s.gestion_protegida { s.gestion_grupo } else { None },
        })
    }
}

/// Los bits de un RSNXE (hasta 32).
pub fn leer_rsnxe(cuerpo: &[u8]) -> u32 {
    cuerpo.iter().take(4).enumerate().fold(0, |r, (i, &b)| r | (u32::from(if i == 0 { b & 0xf0 } else { b }) << (8 * i)))
}

/// El RSNXE entero con esos bits; vacío si no hay ninguno.
pub fn escribir_rsnxe(bits: u32) -> Vec<u8> {
    if bits == 0 {
        return Vec::new();
    }
    let mut b = bits.to_le_bytes().to_vec();
    while b.last() == Some(&0) {
        b.pop();
    }
    // Los cuatro bits bajos dicen el largo menos uno.
    b[0] = (b[0] & 0xf0) | (b.len() as u8 - 1);
    let mut e = Vec::new();
    crate::poner_elemento(&mut e, 244, &b);
    e
}

/// La seguridad que anuncia una red, de los elementos de su baliza.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Anunciada {
    /// Pide cifrar (el bit `Privacy`): sin RSN ni WPA, es WEP.
    pub privada: bool,
    pub rsn: Option<Rsn>,
    pub wpa: Option<Rsn>,
    pub rsnxe: u32,
    /// Los elementos enteros: el saludo de 4 vías los compara.
    pub rsne_crudo: Vec<u8>,
    pub rsnxe_crudo: Vec<u8>,
    pub wpa_crudo: Vec<u8>,
    /// La gemela cifrada de una red abierta (modo de transición de OWE).
    pub owe_gemela: Option<([u8; 6], Vec<u8>)>,
}

impl Anunciada {
    pub fn leer(elementos: &[u8], privada: bool) -> Anunciada {
        let mut a = Anunciada { privada, ..Anunciada::default() };
        for (id, cuerpo, entero) in Elementos(elementos) {
            match id {
                48 if a.rsn.is_none() => {
                    a.rsn = Rsn::leer(cuerpo);
                    a.rsne_crudo = entero.to_vec();
                }
                244 if a.rsnxe_crudo.is_empty() => {
                    a.rsnxe = leer_rsnxe(cuerpo);
                    a.rsnxe_crudo = entero.to_vec();
                }
                221 => {
                    if let (None, Some(w)) = (&a.wpa, Rsn::leer_wpa(cuerpo)) {
                        a.wpa = Some(w);
                        a.wpa_crudo = entero.to_vec();
                    } else if let Some(r) = cuerpo.strip_prefix(&[0x50, 0x6f, 0x9a, 0x1c]) {
                        if let Some((bssid, r)) = r.split_first_chunk::<6>() {
                            let ssid = r.first().and_then(|&n| r.get(1..1 + usize::from(n)));
                            a.owe_gemela = ssid.filter(|s| s.len() <= 32).map(|s| (*bssid, s.to_vec()));
                        }
                    }
                }
                _ => {}
            }
        }
        a
    }

    /// Un resumen para la persona.
    pub fn texto(&self) -> &'static str {
        let tiene = |f: fn(Akm) -> bool| self.rsn.as_ref().is_some_and(|r| r.akms.iter().copied().any(f));
        let psk = |a| matches!(a, Akm::Psk | Akm::PskSha256 | Akm::FtPsk);
        if tiene(Akm::es_sae) {
            if tiene(psk) { "WPA2/WPA3" } else { "WPA3" }
        } else if tiene(|a| a == Akm::SuiteB192) {
            "WPA3 de empresa (192 bits)"
        } else if tiene(Akm::es_dot1x) {
            "WPA2 de empresa"
        } else if tiene(|a| a == Akm::Owe) {
            "abierta y cifrada (OWE)"
        } else if tiene(psk) {
            if self.wpa.is_some() { "WPA/WPA2" } else { "WPA2" }
        } else if let Some(w) = &self.wpa {
            if w.akms.contains(&Akm::WpaDot1x) { "WPA de empresa" } else { "WPA" }
        } else if self.rsn.is_some() {
            "un método que no se conoce"
        } else if self.privada {
            "WEP"
        } else {
            "abierta"
        }
    }
}

/// Con qué cuenta la persona para entrar a una red.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Credencial {
    Ninguna,
    ClaveWep,
    /// Una contraseña: sirve para WPA, WPA2 y WPA3.
    Contrasena,
    /// La PSK de 256 bits en vez de la contraseña: no sirve para WPA3.
    Psk,
    /// Un usuario o un certificado (802.1X).
    Empresa,
}

/// Por qué no se puede entrar con lo que hay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoSePuede {
    /// La red pide una credencial de otro tipo.
    OtraCredencial(&'static str),
    /// Ningún método o cifrado de los que ofrece se conoce.
    SinComunes,
}

const DE_CONTRASENA: [Akm; 9] = [
    Akm::FtSaeExt,
    Akm::SaeExt,
    Akm::FtSae,
    Akm::Sae,
    Akm::FtPsk,
    Akm::PskSha256,
    Akm::Psk,
    Akm::WpaPsk,
    Akm::Owe,
];
const DE_EMPRESA: [Akm; 6] =
    [Akm::FtDot1xSha384, Akm::SuiteB192, Akm::FtDot1x, Akm::Dot1xSha256, Akm::Dot1x, Akm::WpaDot1x];
/// Del mejor al peor. WEP nunca vale como cifrado de pareja con RSN.
const PAREJAS: [Cifrado; 5] = [Cifrado::Gcmp256, Cifrado::Ccmp256, Cifrado::Gcmp128, Cifrado::Ccmp128, Cifrado::Tkip];

/// Elige lo mejor que ofrece la red para la credencial. `ft`: si se quiere (y la
/// red anuncia) el cambio rápido entre sus puntos.
pub fn elegir(red: &Anunciada, con: Credencial, ft: bool, proteger_gestion: bool) -> Result<Seguridad, NoSePuede> {
    let (Some(rsn), wpa1) = (match (&red.rsn, &red.wpa) {
        (Some(r), _) if !r.akms.is_empty() && !r.parejas.is_empty() => (Some(r), false),
        (_, Some(w)) => (Some(w), true),
        (r, _) => (r.as_ref(), false),
    }) else {
        return match (red.privada, con) {
            (false, _) => Ok(Seguridad::default()),
            // El tamaño lo fija la clave; quien llama lo corrige.
            (true, Credencial::ClaveWep) => {
                Ok(Seguridad { pareja: Some(Cifrado::Wep104), grupo: Some(Cifrado::Wep104), ..Seguridad::default() })
            }
            (true, _) => Err(NoSePuede::OtraCredencial("la red es WEP: pide una clave WEP")),
        };
    };
    let candidatos: Vec<Akm> = match con {
        Credencial::Contrasena => DE_CONTRASENA[..8].to_vec(),
        Credencial::Psk => DE_CONTRASENA[4..8].to_vec(),
        Credencial::Empresa => DE_EMPRESA.to_vec(),
        Credencial::Ninguna => vec![Akm::Owe],
        Credencial::ClaveWep => Vec::new(),
    };
    let protege = rsn.capacidades & capacidad::GESTION_PROTEGIDA != 0;
    let akm = candidatos.iter().copied().find(|a| {
        // SAE y OWE exigen proteger la gestión.
        rsn.akms.contains(a) && (ft || !a.es_ft()) && (protege || !(a.es_sae() || *a == Akm::Owe))
    });
    let Some(akm) = akm else {
        return Err(if rsn.akms.iter().any(|a| a.es_dot1x()) {
            NoSePuede::OtraCredencial("la red es de empresa: pide un usuario o un certificado")
        } else if rsn.akms.iter().any(|a| DE_CONTRASENA[..8].contains(a)) {
            NoSePuede::OtraCredencial("la red pide una contraseña")
        } else {
            NoSePuede::SinComunes
        });
    };
    let pareja = PAREJAS.iter().copied().find(|c| {
        rsn.parejas.contains(c)
            // Suite B solo admite GCMP-256, y SAE y OWE no admiten TKIP.
            && (akm != Akm::SuiteB192 || *c == Cifrado::Gcmp256)
            && !(*c == Cifrado::Tkip && (akm.es_sae() || akm == Akm::Owe))
    });
    let (Some(pareja), Some(grupo)) = (pareja, rsn.grupo) else { return Err(NoSePuede::SinComunes) };
    let exigida = rsn.capacidades & capacidad::GESTION_EXIGIDA != 0;
    let gestion = protege && rsn.gestion_grupo.is_some() && (proteger_gestion || exigida || akm.es_sae() || akm == Akm::Owe);
    if exigida && !gestion {
        return Err(NoSePuede::SinComunes);
    }
    Ok(Seguridad {
        akm: Some(akm),
        pareja: Some(pareja),
        grupo: Some(grupo),
        gestion_grupo: if gestion { rsn.gestion_grupo } else { None },
        wpa1,
        gestion_protegida: gestion,
        gestion_exigida: gestion && (akm == Akm::Owe || akm == Akm::SuiteB192 || (akm.es_sae() && exigida)),
    })
}
