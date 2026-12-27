//! Los volúmenes RAID que hizo el firmware de la máquina: Intel RST (IMSM), DDF
//! de SNIA y Promise, que es también el de los chips AMD y ATI anteriores a
//! RAIDXpert2. Cada formato se lee a un `Volumen` común, que se arma como un
//! `Conjunto` (I-129).
//!
//! Los metadatos del firmware no se escriben nunca. Un volumen con redundancia
//! hay que marcarlo antes de escribir en él, así que se arma de solo lectura; uno
//! sin redundancia no lleva estado y se puede escribir.

mod ddf;
mod imsm;
mod promise;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use comun::bloques::AparatoBloques;

use crate::conjunto::Conjunto;
use crate::geometria::Geometria;
use crate::miembro::Miembro;
use crate::superbloque::{self as sbq, Super};
use crate::{ErrorRaid, Nivel, OpcionesArmar, Version};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Formato {
    Imsm,
    Ddf,
    Promise,
}

/// Un disco donde buscar volúmenes.
pub struct Disco<D: AparatoBloques + ?Sized> {
    pub ap: Box<D>,
    /// El número de serie del aparato: IMSM no dice de otro modo cuál es cada uno.
    pub serie: String,
}

/// Lo que ocupa un lugar de un volumen.
#[derive(Clone, Debug)]
pub struct Puesto {
    /// Cuál de los discos dados, si está y sus datos valen.
    pub disco: Option<usize>,
    /// Por qué no hay ninguno.
    pub falta: String,
    /// Sector del disco donde empiezan los datos, y cuántos son.
    pub desde: u64,
    pub sectores: u64,
    /// Rangos que el firmware anotó como malos: sector del disco y cuántos.
    pub malos: Vec<(u64, u64)>,
}

#[derive(Clone, Debug)]
pub struct Volumen {
    pub formato: Formato,
    pub nombre: String,
    pub uuid: [u8; 16],
    pub nivel: Nivel,
    /// Como la dice el superbloque md.
    disposicion: u32,
    /// Sectores de franja; 0 donde no hay.
    trozo: u64,
    /// Sectores del volumen.
    pub sectores: u64,
    /// Las copias o la paridad pueden no coincidir.
    pub sucio: bool,
    pub puestos: Vec<Puesto>,
}

/// Lee `cuantos` sectores desde `sector`, que van alineados al bloque.
fn leer<D: AparatoBloques + ?Sized>(ap: &mut D, disco: usize, sector: u64, cuantos: usize) -> Result<Vec<u8>, ErrorRaid> {
    let mut b = vec![0u8; cuantos * 512];
    sbq::leer_sectores(ap, sector, &mut b).map_err(|causa| ErrorRaid::Miembro { miembro: disco, sector, operacion: "leer los metadatos", causa })?;
    Ok(b)
}

fn mal(disco: usize, causa: String) -> ErrorRaid {
    ErrorRaid::Superbloque { miembro: disco, causa }
}

/// Enteros de una imagen que ya se sabe que alcanza. Fuera de ella dan cero.
struct Campos<'a>(&'a [u8]);

impl Campos<'_> {
    fn bytes<const N: usize>(&self, en: usize) -> [u8; N] {
        self.0.get(en..en.saturating_add(N)).and_then(|b| b.try_into().ok()).unwrap_or([0; N])
    }
    fn u8(&self, en: usize) -> u8 {
        self.bytes::<1>(en)[0]
    }
    fn u16(&self, en: usize) -> u16 {
        u16::from_le_bytes(self.bytes(en))
    }
    fn u32(&self, en: usize) -> u32 {
        u32::from_le_bytes(self.bytes(en))
    }
    fn u64(&self, en: usize) -> u64 {
        u64::from_le_bytes(self.bytes(en))
    }
    fn b16(&self, en: usize) -> u16 {
        u16::from_be_bytes(self.bytes(en))
    }
    fn b32(&self, en: usize) -> u32 {
        u32::from_be_bytes(self.bytes(en))
    }
    fn b64(&self, en: usize) -> u64 {
        u64::from_be_bytes(self.bytes(en))
    }
    /// Los dos medios que IMSM guarda separados.
    fn partido(&self, bajo: usize, alto: usize) -> u64 {
        u64::from(self.u32(bajo)) | u64::from(self.u32(alto)) << 32
    }
    fn texto(&self, en: usize, largo: usize) -> String {
        let b = self.0.get(en..en.saturating_add(largo)).unwrap_or(&[]);
        let fin = b.iter().position(|c| *c == 0).unwrap_or(b.len());
        String::from(String::from_utf8_lossy(&b[..fin]).trim())
    }
}

/// Qué formato tiene el disco, si alguno.
pub fn reconocer<D: AparatoBloques + ?Sized>(ap: &mut D) -> Result<Option<Formato>, ErrorRaid> {
    sbq::comprobar_aparato(ap, 0)?;
    Ok(if imsm::reconocer(ap)? {
        Some(Formato::Imsm)
    } else if ddf::reconocer(ap)? {
        Some(Formato::Ddf)
    } else if promise::reconocer(ap)? {
        Some(Formato::Promise)
    } else {
        None
    })
}

/// Los volúmenes que hay en estos discos. Van todos los que se tengan, en
/// cualquier orden: con uno de menos, su volumen sale incompleto.
pub fn volumenes<D: AparatoBloques + ?Sized>(discos: &mut [Disco<D>]) -> Result<Vec<Volumen>, ErrorRaid> {
    let mut formato = None;
    for (i, d) in discos.iter_mut().enumerate() {
        sbq::comprobar_aparato(&*d.ap, i)?;
        match (reconocer(&mut *d.ap)?, formato) {
            (None, _) => return Err(mal(i, String::from("no tiene metadatos de RAID por firmware"))),
            (Some(f), None) => formato = Some(f),
            (Some(f), Some(antes)) if f != antes => return Err(ErrorRaid::NoArma(format!("hay discos de {:?} y de {:?}", antes, f))),
            _ => {}
        }
    }
    let hay = match formato {
        Some(Formato::Imsm) => imsm::volumenes(discos)?,
        Some(Formato::Ddf) => ddf::volumenes(discos)?,
        Some(Formato::Promise) => promise::volumenes(discos)?,
        None => return Err(ErrorRaid::NoArma(String::from("no se dio ningún disco"))),
    };
    comprobar_lugares(discos, &hay)?;
    Ok(hay)
}

/// Ningún volumen se sale de su disco ni pisa a otro.
fn comprobar_lugares<D: AparatoBloques + ?Sized>(discos: &[Disco<D>], hay: &[Volumen]) -> Result<(), ErrorRaid> {
    let mut usados: Vec<(usize, u64, u64)> = Vec::new();
    for v in hay {
        for p in &v.puestos {
            let Some(disco) = p.disco else { continue };
            let total = discos.get(disco).map_or(0, |d| sbq::sectores(&*d.ap));
            let Some(fin) = p.desde.checked_add(p.sectores).filter(|f| *f <= total) else {
                return Err(mal(disco, format!("«{}» ocupa {} sectores desde el {} y el disco tiene {}", v.nombre, p.sectores, p.desde, total)));
            };
            if usados.iter().any(|&(d, a, b)| d == disco && p.desde < b && a < fin) {
                return Err(mal(disco, format!("«{}» pisa a otro volumen, o el disco ocupa dos lugares", v.nombre)));
            }
            usados.push((disco, p.desde, fin));
        }
    }
    Ok(())
}

/// Arma un volumen. `tomar` da el aparato de cada disco por su número: con varios
/// volúmenes en los mismos discos, cada uno recibe el suyo.
pub fn armar<D: AparatoBloques + ?Sized>(
    v: &Volumen,
    mut tomar: impl FnMut(usize) -> Result<Box<D>, ErrorRaid>,
    opciones: &OpcionesArmar,
) -> Result<Conjunto<D>, ErrorRaid> {
    let lugares = u32::try_from(v.puestos.len()).unwrap_or(u32::MAX);
    let areas: Vec<u64> = v.puestos.iter().map(|p| p.sectores).collect();
    let tamano = areas.iter().copied().min().unwrap_or(0);
    let mut geo = Geometria::nueva(v.nivel, v.disposicion, v.trozo, lugares, tamano, &areas).map_err(ErrorRaid::NoArma)?;
    if v.sectores == 0 || v.sectores > geo.total {
        return Err(ErrorRaid::NoArma(format!("«{}» dice tener {} sectores y en sus discos caben {}", v.nombre, v.sectores, geo.total)));
    }
    geo.total = v.sectores;

    let faltan: Vec<u32> = (0..lugares).filter(|&l| v.puestos[l as usize].disco.is_none()).collect();
    let vacios: Vec<bool> = v.puestos.iter().map(|p| p.disco.is_none()).collect();
    if !geo.recuperable(&vacios) {
        let causas: String = v.puestos.iter().enumerate().filter(|(_, p)| p.disco.is_none()).map(|(l, p)| format!("; lugar {}: {}", l, p.falta)).collect();
        return Err(ErrorRaid::NoArma(format!("los discos que hay no alcanzan para leer «{}»{}", v.nombre, causas)));
    }
    if !faltan.is_empty() && !opciones.degradado {
        return Err(ErrorRaid::Degradado { faltan });
    }
    if v.sucio && geo.hay_hueco(&vacios) && !opciones.forzar_sucio {
        return Err(ErrorRaid::SucioDegradado { faltan });
    }

    let mut miembros = Vec::new();
    let mut bs = 512;
    let mut solo_lectura = opciones.solo_lectura || v.nivel.redundante();
    for (l, p) in v.puestos.iter().enumerate() {
        let Some(disco) = p.disco else { continue };
        let ap = tomar(disco)?;
        bs = bs.max(ap.tamano_bloque());
        // Lo que el firmware anotó como malo se lo tendría que borrar él.
        solo_lectura |= ap.solo_lectura() || !p.malos.is_empty();
        let mut sb = Super::vacio();
        for (a, b) in sb.0[sbq::NOMBRE..sbq::NOMBRE + 32].iter_mut().zip(v.nombre.bytes()) {
            *a = b;
        }
        sb.poner32(sbq::TROZO, v.trozo as u32);
        // Con copias que pueden no coincidir se lee siempre de la misma.
        sb.0[sbq::BANDERAS] = u8::from(v.sucio && !miembros.is_empty());
        miembros.push(Some(Miembro {
            ap,
            sb,
            version: Version::V1_0,
            numero: l as u32,
            lugar: Some(l as u32),
            hasta: None,
            fallido: None,
            super_sector: 0,
            datos_desde: p.desde,
            datos_sectores: p.sectores,
            malos: p.malos.clone(),
            malos_sucios: false,
            corregidas: 0,
        }));
    }
    let bsec = bs as u64 / 512;
    if v.puestos.iter().any(|p| p.disco.is_some() && p.desde % bsec != 0) || (v.trozo != 0 && v.trozo % bsec != 0) {
        return Err(ErrorRaid::NoArma(format!("«{}» no está alineado a los bloques de {} bytes de sus discos", v.nombre, bs)));
    }
    let mut c = Conjunto {
        miembros,
        geo,
        uuid: v.uuid,
        tamano,
        eventos: 0,
        bsec,
        solo_lectura,
        externo: true,
        sucio: false,
        pendiente: (v.sucio && v.nivel.redundante()).then_some(0),
        mapa: None,
        por_sincronizar: None,
        comprobacion: None,
        meta_pendiente: false,
        sin_guardar: 0,
        avisos: Vec::new(),
        ultimo_error: None,
    };
    for (l, p) in v.puestos.iter().enumerate().filter(|(_, p)| p.disco.is_none()) {
        c.avisar(format!("el lugar {} está vacío: {}", l, p.falta));
    }
    if v.nivel.redundante() && !opciones.solo_lectura {
        c.avisar(String::from("de solo lectura: no se escriben los metadatos del firmware, y sin eso las copias pueden quedar distintas"));
    }
    Ok(c)
}
