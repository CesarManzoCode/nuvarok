//! Los paquetes de OpenPGP: cabeceras viejas y nuevas, claves y firmas.

use alloc::vec::Vec;

use cripto::ec::{self, Curva};
use cripto::hash::{Hash, Resumidor};
use cripto::{ed25519, rsa};

use super::{Huella, Motivo};

const CORTADO: Motivo = Motivo::Formato("paquete OpenPGP cortado");

const OID_ED25519: &[u8] = &[0x2b, 0x06, 0x01, 0x04, 0x01, 0xda, 0x47, 0x0f, 0x01];
const OID_P256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
const OID_P384: &[u8] = &[0x2b, 0x81, 0x04, 0x00, 0x22];

struct Lector<'a>(&'a [u8]);

impl<'a> Lector<'a> {
    fn tomar(&mut self, n: usize) -> Result<&'a [u8], Motivo> {
        let (a, b) = self.0.split_at_checked(n).ok_or(CORTADO)?;
        self.0 = b;
        Ok(a)
    }

    fn u8(&mut self) -> Result<u8, Motivo> {
        Ok(self.tomar(1)?[0])
    }

    /// Un entero de `n` bytes en orden de red.
    fn entero(&mut self, n: usize) -> Result<u32, Motivo> {
        Ok(self.tomar(n)?.iter().fold(0, |a, &b| (a << 8) | u32::from(b)))
    }

    fn mpi(&mut self) -> Result<&'a [u8], Motivo> {
        let bits = self.entero(2)? as usize;
        self.tomar(bits.div_ceil(8))
    }
}

pub(super) struct Paquete<'a> {
    pub etiqueta: u8,
    pub cuerpo: &'a [u8],
}

/// El paquete que sigue en `d`; `None` al final.
pub(super) fn paquete<'a>(d: &mut &'a [u8]) -> Result<Option<Paquete<'a>>, Motivo> {
    if d.is_empty() {
        return Ok(None);
    }
    let mut l = Lector(d);
    let c = l.u8()?;
    if c & 0x80 == 0 {
        return Err(Motivo::Formato("esto no es un paquete OpenPGP"));
    }
    let (etiqueta, largo) = if c & 0x40 == 0 {
        let largo = match c & 3 {
            3 => l.0.len(),
            t => l.entero(1 << t)? as usize,
        };
        ((c >> 2) & 15, largo)
    } else {
        let a = l.u8()?;
        let largo = match a {
            0..192 => usize::from(a),
            192..224 => ((usize::from(a) - 192) << 8) + usize::from(l.u8()?) + 192,
            255 => l.entero(4)? as usize,
            _ => return Err(Motivo::Formato("paquete OpenPGP en trozos, que aquí no cabe")),
        };
        (c & 63, largo)
    };
    let cuerpo = l.tomar(largo)?;
    *d = l.0;
    Ok(Some(Paquete { etiqueta, cuerpo }))
}

enum Publica {
    Rsa(rsa::Publica),
    /// EdDSA sobre Ed25519 en su forma vieja (algoritmo 22).
    EdDsa([u8; 32]),
    Ed25519([u8; 32]),
    Ecdsa(Curva, Vec<u8>),
    NoAdmitida,
}

pub(super) struct Clave {
    pub version: u8,
    pub creada: u64,
    pub huella: Huella,
    /// El cuerpo del paquete, que es lo que se resume.
    pub cuerpo: Vec<u8>,
    publica: Publica,
}

fn material_publico(algoritmo: u8, l: &mut Lector<'_>) -> Result<Publica, Motivo> {
    Ok(match algoritmo {
        1 | 3 => {
            let (n, e) = (l.mpi()?, l.mpi()?);
            match rsa::Publica::nueva(n, e) {
                Some(p) if p.bits() >= 2048 => Publica::Rsa(p),
                _ => Publica::NoAdmitida,
            }
        }
        19 => {
            let n = usize::from(l.u8()?);
            let curva = match l.tomar(n)? {
                OID_P256 => Some(Curva::P256),
                OID_P384 => Some(Curva::P384),
                _ => None,
            };
            let punto = l.mpi()?;
            curva.map_or(Publica::NoAdmitida, |c| Publica::Ecdsa(c, punto.to_vec()))
        }
        22 => {
            let n = usize::from(l.u8()?);
            let oid = l.tomar(n)?;
            match l.mpi()? {
                [0x40, p @ ..] if oid == OID_ED25519 => p.try_into().map_or(Publica::NoAdmitida, Publica::EdDsa),
                _ => Publica::NoAdmitida,
            }
        }
        27 => l.tomar(32)?.try_into().map_or(Publica::NoAdmitida, Publica::Ed25519),
        _ => Publica::NoAdmitida,
    })
}

impl Clave {
    /// `None` para las versiones que no se admiten (v3 y anteriores).
    pub fn leer(cuerpo: &[u8]) -> Result<Option<Clave>, Motivo> {
        let mut l = Lector(cuerpo);
        let version = l.u8()?;
        if version != 4 && version != 6 {
            return Ok(None);
        }
        let creada = u64::from(l.entero(4)?);
        let algoritmo = l.u8()?;
        if version == 6 {
            let n = l.entero(4)? as usize;
            if n != l.0.len() {
                return Err(CORTADO);
            }
        }
        let publica = material_publico(algoritmo, &mut l)?;
        let resumen = if version == 4 {
            let n = u16::try_from(cuerpo.len()).map_err(|_| Motivo::Formato("clave demasiado larga"))?;
            Hash::Sha1.resumir(&[&[0x99], &n.to_be_bytes(), cuerpo])
        } else {
            Hash::Sha256.resumir(&[&[0x9b], &(cuerpo.len() as u32).to_be_bytes(), cuerpo])
        };
        let huella = Huella::de_bytes(&resumen).ok_or(CORTADO)?;
        Ok(Some(Clave { version, creada, huella, cuerpo: cuerpo.to_vec(), publica }))
    }

    /// Cómo entra la clave en el resumen de las firmas sobre ella.
    pub fn resumir(&self, r: &mut Resumidor) {
        if self.version == 4 {
            r.agregar(&[0x99]);
            r.agregar(&(self.cuerpo.len() as u16).to_be_bytes());
        } else {
            r.agregar(&[0x9b]);
            r.agregar(&(self.cuerpo.len() as u32).to_be_bytes());
        }
        r.agregar(&self.cuerpo);
    }

    /// El identificador corto: el final de la huella v4, el principio de la v6.
    fn identificador(&self) -> &[u8] {
        let h = self.huella.bytes();
        if self.version == 4 { &h[h.len() - 8..] } else { &h[..8] }
    }
}

pub(super) struct Firma {
    pub version: u8,
    pub tipo: u8,
    algoritmo: u8,
    pub resumen: Option<Hash>,
    pub creada: Option<u64>,
    /// Segundos después de `creada` en que la firma deja de valer.
    expira: u32,
    /// Segundos después de creada la clave en que deja de valer.
    pub expira_clave: u32,
    emisor_huella: Option<Huella>,
    emisor: Option<[u8; 8]>,
    pub usos: Option<u8>,
    pub identidad_principal: bool,
    pub critica_desconocida: bool,
    /// La firma cruzada de una subclave.
    pub incrustada: Option<Vec<u8>>,
    /// Desde la versión hasta el final de los subpaquetes resumidos.
    cubierto: Vec<u8>,
    izquierda: [u8; 2],
    sal: Vec<u8>,
    material: Vec<u8>,
}

impl Firma {
    /// `None` para las versiones que no se admiten.
    pub fn leer(cuerpo: &[u8]) -> Result<Option<Firma>, Motivo> {
        let mut l = Lector(cuerpo);
        let version = l.u8()?;
        if version != 4 && version != 6 {
            return Ok(None);
        }
        let ancho = if version == 6 { 4 } else { 2 };
        let tipo = l.u8()?;
        let algoritmo = l.u8()?;
        let resumen = match l.u8()? {
            2 => Some(Hash::Sha1),
            8 => Some(Hash::Sha256),
            9 => Some(Hash::Sha384),
            10 => Some(Hash::Sha512),
            11 => Some(Hash::Sha224),
            _ => None,
        };
        let n = l.entero(ancho)? as usize;
        let resumidos = l.tomar(n)?;
        let cubierto = cuerpo[..cuerpo.len() - l.0.len()].to_vec();
        let n = l.entero(ancho)? as usize;
        let sueltos = l.tomar(n)?;
        let izquierda = [l.u8()?, l.u8()?];
        let sal = if version == 6 {
            let n = usize::from(l.u8()?);
            l.tomar(n)?.to_vec()
        } else {
            Vec::new()
        };
        let mut f = Firma {
            version,
            tipo,
            algoritmo,
            resumen,
            creada: None,
            expira: 0,
            expira_clave: 0,
            emisor_huella: None,
            emisor: None,
            usos: None,
            identidad_principal: false,
            critica_desconocida: false,
            incrustada: None,
            cubierto,
            izquierda,
            sal,
            material: l.0.to_vec(),
        };
        f.subpaquetes(resumidos, true)?;
        f.subpaquetes(sueltos, false)?;
        Ok(Some(f))
    }

    /// De los no resumidos solo se toma lo que se comprueba por sí mismo:
    /// quién firma y la firma cruzada.
    fn subpaquetes(&mut self, d: &[u8], resumidos: bool) -> Result<(), Motivo> {
        let mut l = Lector(d);
        while !l.0.is_empty() {
            let a = l.u8()?;
            let largo = match a {
                0..192 => usize::from(a),
                192..255 => ((usize::from(a) - 192) << 8) + usize::from(l.u8()?) + 192,
                255 => l.entero(4)? as usize,
            };
            let todo = l.tomar(largo)?;
            let (&clase, v) = todo.split_first().ok_or(CORTADO)?;
            let cuatro = || v.try_into().map(u32::from_be_bytes).map_err(|_| CORTADO);
            match (clase & 0x7f, resumidos) {
                (2, true) => self.creada = Some(u64::from(cuatro()?)),
                (3, true) => self.expira = cuatro()?,
                (9, true) => self.expira_clave = cuatro()?,
                (16, _) => {
                    let id = v.try_into().map_err(|_| CORTADO)?;
                    self.emisor = self.emisor.or(Some(id));
                }
                (25, true) => self.identidad_principal = v.first().is_some_and(|&b| b != 0),
                (27, true) => self.usos = Some(v.first().copied().unwrap_or(0)),
                (32, _) => {
                    if self.incrustada.is_none() {
                        self.incrustada = Some(v.to_vec());
                    }
                }
                (33, _) => {
                    let h = v.get(1..).and_then(Huella::de_bytes);
                    self.emisor_huella = self.emisor_huella.or(h);
                }
                // Preferencias y datos que no cambian si la firma vale.
                (4..=7 | 11 | 12 | 21..=24 | 26 | 28..=31 | 34..=39, _) => {}
                _ => self.critica_desconocida |= resumidos && clase & 0x80 != 0,
            }
        }
        Ok(())
    }

    /// Si por lo que dice de su emisor puede ser de `clave`.
    pub fn puede_ser_de(&self, clave: &Clave) -> bool {
        if self.version != clave.version {
            return false;
        }
        match (self.emisor_huella, self.emisor) {
            (Some(h), _) => h == clave.huella,
            (None, Some(id)) => id == clave.identificador(),
            (None, None) => true,
        }
    }

    pub fn caducada(&self, ahora: u64) -> bool {
        self.expira != 0 && self.creada.is_none_or(|c| ahora >= c.saturating_add(u64::from(self.expira)))
    }

    /// El resumen con la sal ya puesta.
    pub fn resumidor(&self) -> Option<Resumidor> {
        let h = self.resumen?;
        if self.version == 6 {
            let sal = match h {
                Hash::Sha224 | Hash::Sha256 => 16,
                Hash::Sha384 => 24,
                Hash::Sha512 => 32,
                Hash::Sha1 => return None,
            };
            if self.sal.len() != sal {
                return None;
            }
        }
        let mut r = h.resumidor();
        r.agregar(&self.sal);
        Some(r)
    }

    /// El de una firma sobre datos, si sirve para eso.
    pub fn resumidor_de_datos(&self) -> Result<Resumidor, Motivo> {
        if self.tipo > 1 {
            return Err(Motivo::Formato("la firma no es de datos"));
        }
        if self.critica_desconocida {
            return Err(Motivo::Formato("la firma exige algo que no se entiende"));
        }
        if self.resumen == Some(Hash::Sha1) {
            return Err(Motivo::ResumenDebil);
        }
        self.resumidor().ok_or(Motivo::ResumenDebil)
    }

    /// Cierra el resumen `r` (ya con los datos) y comprueba la firma.
    pub fn comprobar(&self, clave: &Clave, mut r: Resumidor) -> bool {
        let Some(h) = self.resumen else { return false };
        if self.version != clave.version {
            return false;
        }
        r.agregar(&self.cubierto);
        r.agregar(&[self.version, 0xff]);
        r.agregar(&(self.cubierto.len() as u32).to_be_bytes());
        let resumen = r.terminar();
        if resumen[..2] != self.izquierda {
            return false;
        }
        let mut l = Lector(&self.material);
        match (&clave.publica, self.algoritmo) {
            (Publica::Rsa(p), 1 | 3) => l.mpi().is_ok_and(|s| p.verificar_pkcs1(h, &resumen, s)),
            (Publica::Ecdsa(curva, punto), 19) => match (l.mpi(), l.mpi()) {
                (Ok(a), Ok(b)) => ec::verificar(*curva, punto, &resumen, a, b),
                _ => false,
            },
            (Publica::EdDsa(p), 22) => {
                // Los dos MPI pierden sus ceros de adelante.
                let mut firma = [0u8; 64];
                for mitad in firma.chunks_mut(32) {
                    let Ok(v) = l.mpi() else { return false };
                    let Some(desde) = 32usize.checked_sub(v.len()) else { return false };
                    mitad[desde..].copy_from_slice(v);
                }
                ed25519::verificar(p, &resumen, &firma)
            }
            (Publica::Ed25519(p), 27) => ed25519::verificar(p, &resumen, &self.material),
            _ => false,
        }
    }
}
