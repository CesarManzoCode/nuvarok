//! Un certificado (clave primaria, identidades y subclaves con sus firmas) y
//! si una de sus claves puede firmar datos en un momento dado. Solo cuentan
//! las firmas propias: las de terceros se descartan al leer.

use alloc::vec::Vec;

use cripto::hash::Hash;

use super::formato::{self, Clave, Firma};
use super::{Huella, MARGEN, Motivo};

/// Desde esta fecha (2019-01-19) una firma sobre una clave ya no puede ser
/// SHA-1. Las revocaciones valen siempre.
const FIN_DE_SHA1: u64 = 1_547_856_000;
const CERTIFICADOS_MAXIMOS: usize = 20_000;
const FIRMAS_MAXIMAS: usize = 4096;

struct Identidad {
    /// Con el prefijo que se resume (0xB4 o 0xD1 y el largo).
    dato: Vec<u8>,
    firmas: Vec<Firma>,
}

struct Subclave {
    clave: Clave,
    firmas: Vec<Firma>,
}

pub(super) struct Certificado {
    primaria: Clave,
    directas: Vec<Firma>,
    identidades: Vec<Identidad>,
    subclaves: Vec<Subclave>,
}

/// A qué parte van las firmas que se están leyendo.
#[derive(Clone, Copy)]
enum Destino {
    Ninguno,
    Primaria(usize),
    Identidad(usize, usize),
    Subclave(usize, usize),
}

fn empujar(v: &mut Vec<Firma>, f: Firma) {
    if v.len() < FIRMAS_MAXIMAS {
        v.push(f);
    }
}

pub(super) fn leer(mut d: &[u8], certificados: &mut Vec<Certificado>) -> Result<(), Motivo> {
    let mut destino = Destino::Ninguno;
    let mut actual = None;
    while let Some(p) = formato::paquete(&mut d)? {
        match p.etiqueta {
            2 => {
                let Some(f) = Firma::leer(p.cuerpo)? else { continue };
                let c: Option<&mut Certificado> = match destino {
                    Destino::Primaria(c) | Destino::Identidad(c, _) | Destino::Subclave(c, _) => certificados.get_mut(c),
                    Destino::Ninguno => None,
                };
                let Some(c) = c else { continue };
                if !f.puede_ser_de(&c.primaria) {
                    continue;
                }
                match destino {
                    Destino::Primaria(_) => empujar(&mut c.directas, f),
                    Destino::Identidad(_, i) => {
                        if let Some(x) = c.identidades.get_mut(i) {
                            empujar(&mut x.firmas, f);
                        }
                    }
                    Destino::Subclave(_, i) => {
                        if let Some(x) = c.subclaves.get_mut(i) {
                            empujar(&mut x.firmas, f);
                        }
                    }
                    Destino::Ninguno => {}
                }
            }
            6 => {
                (actual, destino) = (None, Destino::Ninguno);
                let Some(primaria) = Clave::leer(p.cuerpo)? else { continue };
                let i = match certificados.iter().position(|c| c.primaria.huella == primaria.huella) {
                    Some(i) => i,
                    None => {
                        if certificados.len() >= CERTIFICADOS_MAXIMOS {
                            return Err(Motivo::Formato("llavero con demasiadas claves"));
                        }
                        certificados.push(Certificado {
                            primaria,
                            directas: Vec::new(),
                            identidades: Vec::new(),
                            subclaves: Vec::new(),
                        });
                        certificados.len() - 1
                    }
                };
                (actual, destino) = (Some(i), Destino::Primaria(i));
            }
            13 | 17 => {
                destino = Destino::Ninguno;
                let Some((i, c)) = actual.and_then(|i: usize| Some((i, certificados.get_mut(i)?))) else { continue };
                let mut dato = Vec::with_capacity(5 + p.cuerpo.len());
                dato.push(if p.etiqueta == 13 { 0xb4 } else { 0xd1 });
                dato.extend_from_slice(&(p.cuerpo.len() as u32).to_be_bytes());
                dato.extend_from_slice(p.cuerpo);
                let j = match c.identidades.iter().position(|x| x.dato == dato) {
                    Some(j) => j,
                    None if c.identidades.len() < 256 => {
                        c.identidades.push(Identidad { dato, firmas: Vec::new() });
                        c.identidades.len() - 1
                    }
                    None => continue,
                };
                destino = Destino::Identidad(i, j);
            }
            14 => {
                destino = Destino::Ninguno;
                let Some((i, c)) = actual.and_then(|i: usize| Some((i, certificados.get_mut(i)?))) else { continue };
                let Some(clave) = Clave::leer(p.cuerpo)? else { continue };
                let j = match c.subclaves.iter().position(|x| x.clave.huella == clave.huella) {
                    Some(j) => j,
                    None if c.subclaves.len() < 256 => {
                        c.subclaves.push(Subclave { clave, firmas: Vec::new() });
                        c.subclaves.len() - 1
                    }
                    None => continue,
                };
                destino = Destino::Subclave(i, j);
            }
            5 | 7 => return Err(Motivo::Formato("un llavero no lleva claves secretas")),
            // Confianza local, marcadores, relleno y lo que no se conozca.
            _ => {}
        }
    }
    Ok(())
}

/// Las firmas de esos tipos, de la más nueva a la más vieja.
fn recientes<'a>(firmas: &'a [Firma], tipos: core::ops::RangeInclusive<u8>) -> Vec<&'a Firma> {
    let mut v: Vec<&Firma> = firmas.iter().filter(|f| tipos.contains(&f.tipo)).collect();
    v.sort_by_key(|f| core::cmp::Reverse(f.creada));
    v
}

impl Certificado {
    pub fn huella(&self) -> Huella {
        self.primaria.huella
    }

    /// La primaria (`None`) y las subclaves.
    pub fn claves(&self) -> impl Iterator<Item = (Option<usize>, &Clave)> {
        core::iter::once((None, &self.primaria))
            .chain(self.subclaves.iter().enumerate().map(|(i, s)| (Some(i), &s.clave)))
    }

    /// Si `f`, hecha por `firmante` sobre la primaria y lo que se diga, es
    /// criptográficamente buena.
    fn firma_buena(&self, f: &Firma, firmante: &Clave, identidad: &[u8], subclave: Option<&Clave>) -> bool {
        let Some(mut r) = f.resumidor() else { return false };
        self.primaria.resumir(&mut r);
        r.agregar(identidad);
        if let Some(s) = subclave {
            s.resumir(&mut r);
        }
        f.puede_ser_de(firmante) && f.comprobar(firmante, r)
    }

    /// Si además vale en `ahora`.
    fn vigente(&self, f: &Firma, ahora: u64) -> bool {
        let Some(creada) = f.creada else { return false };
        creada <= ahora.saturating_add(MARGEN)
            && !f.caducada(ahora)
            && !f.critica_desconocida
            && (f.resumen != Some(Hash::Sha1) || creada < FIN_DE_SHA1)
    }

    /// La más reciente de las firmas de la primaria que valga.
    fn propia<'a>(
        &self,
        firmas: &'a [Firma],
        tipos: core::ops::RangeInclusive<u8>,
        identidad: &[u8],
        subclave: Option<&Clave>,
        ahora: u64,
    ) -> Option<&'a Firma> {
        recientes(firmas, tipos)
            .into_iter()
            .take(64)
            .find(|f| self.vigente(f, ahora) && self.firma_buena(f, &self.primaria, identidad, subclave))
    }

    /// Las revocaciones no caducan ni se descartan por su resumen.
    fn revocada(&self, firmas: &[Firma], tipo: u8, subclave: Option<&Clave>) -> bool {
        recientes(firmas, tipo..=tipo)
            .into_iter()
            .take(64)
            .any(|f| self.firma_buena(f, &self.primaria, &[], subclave))
    }

    /// Si la primaria (`None`) o una subclave puede firmar datos en `ahora`.
    pub fn puede_firmar(&self, subclave: Option<usize>, ahora: u64) -> Result<(), Motivo> {
        if self.revocada(&self.directas, 0x20, None) {
            return Err(Motivo::Revocada);
        }
        let directa = self.propia(&self.directas, 0x1f..=0x1f, &[], None, ahora);
        // La identidad principal (o la de firma más nueva) que no esté retirada.
        let mut identidad: Option<&Firma> = None;
        for i in &self.identidades {
            let Some(f) = self.propia(&i.firmas, 0x10..=0x13, &i.dato, None, ahora) else { continue };
            let retirada = recientes(&i.firmas, 0x30..=0x30)
                .into_iter()
                .take(16)
                .any(|r| r.creada >= f.creada && self.firma_buena(r, &self.primaria, &i.dato, None));
            if !retirada && identidad.is_none_or(|x| (f.identidad_principal, f.creada) > (x.identidad_principal, x.creada)) {
                identidad = Some(f);
            }
        }
        if directa.is_none() && identidad.is_none() {
            return Err(Motivo::SinFirmaPropia);
        }
        let caducada = |creada: u64, expira: u32| expira != 0 && ahora >= creada.saturating_add(u64::from(expira));
        let expira = [directa, identidad].into_iter().flatten().map(|f| f.expira_clave).find(|&e| e != 0).unwrap_or(0);
        if caducada(self.primaria.creada, expira) {
            return Err(Motivo::ClaveCaducada);
        }
        let Some(n) = subclave else {
            let usos = [directa, identidad].into_iter().flatten().find_map(|f| f.usos);
            return if usos.is_some_and(|u| u & 2 == 0) { Err(Motivo::SinPermiso) } else { Ok(()) };
        };
        let s = self.subclaves.get(n).ok_or(Motivo::SinVinculo)?;
        if self.revocada(&s.firmas, 0x28, Some(&s.clave)) {
            return Err(Motivo::Revocada);
        }
        let vinculo =
            self.propia(&s.firmas, 0x18..=0x18, &[], Some(&s.clave), ahora).ok_or(Motivo::SinVinculo)?;
        if vinculo.usos.is_none_or(|u| u & 2 == 0) {
            return Err(Motivo::SinPermiso);
        }
        if caducada(s.clave.creada, vinculo.expira_clave) {
            return Err(Motivo::ClaveCaducada);
        }
        // La firma cruzada: la subclave reconoce a su primaria.
        let cruzada = vinculo.incrustada.as_deref().and_then(|c| Firma::leer(c).ok().flatten());
        match cruzada {
            Some(c) if c.tipo == 0x19 && self.vigente(&c, ahora) && self.firma_buena(&c, &s.clave, &[], Some(&s.clave)) => {
                Ok(())
            }
            _ => Err(Motivo::SinVinculo),
        }
    }
}
