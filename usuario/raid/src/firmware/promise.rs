//! Los metadatos de Promise, que usan también los chips AMD y ATI anteriores a
//! RAIDXpert2. Cada disco lleva hasta dos registros de 2 KiB cerca del final, uno
//! por volumen, con todos los discos del volumen. Little endian.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use comun::bloques::AparatoBloques;

use super::{Campos, Formato, Metadatos, Paso, Plaza, Puesto, Salud, Situacion, Volumen, azar, leer, poner, poner32};
use crate::superbloque as sbq;
use crate::{ErrorRaid, Nivel};

const FIRMA: &[u8] = b"Promise Technology, Inc.";
const SECTORES: usize = 4;
/// Sectores desde el final hasta el primer registro, y de uno al otro.
const DESDE_EL_FINAL: u64 = 63;
const PASO: u64 = 14;
const REGISTROS: u64 = 2;
const MAXIMO_DISCOS: usize = 8;
const DISCOS: usize = 564;
const LARGO_DISCO: usize = 12;

const INTEGRO: u32 = 0x80;
const DISCO_EN_LINEA: u8 = 0x02;
const DISCO_VALIDO: u8 = 0x01;
const DISCO_ASIGNADO: u8 = 0x04;
const DISCO_REPUESTO: u8 = 0x08;
const DISCO_REHACIENDO: u8 = 0x20;
const DISCO_CAIDO: u8 = 0x40;
/// Válido, en línea, iniciado y listo.
const VOLUMEN_BUENO: u8 = 0x0f;
const VOLUMEN_DEGRADADO: u8 = 0x10;
/// Con escrituras a medias. FreeBSD lo usa así; no consta que el firmware lo mire.
const VOLUMEN_MARCADO: u8 = 0x20;
const VOLUMEN_MIGRANDO: u8 = 0x40;

/// Dentro de un registro: el disco en que está, su parte, por dónde va rehecha.
const PROPIO: usize = 516;
const DESDE: usize = 528;
const LARGO: usize = 532;
const REHECHO: usize = 536;
const GENERACION: usize = 540;
const ESTADO: usize = 542;
/// Las mitades altas de esos tres.
const DESDE_ALTO: usize = 882;
const LARGO_ALTO: usize = 886;
const REHECHO_ALTO: usize = 890;
/// Qué se rehace, por dónde va en el volumen, y lo que FreeBSD pone al lado.
const TRABAJO: usize = 724;
const TRABAJO_LBA: usize = 728;
const TRABAJO_FIN: usize = 736;
const T_NADA: u32 = 0x0300_0000;
const T_IGUALAR: u32 = 0x0304_0008;
const T_REHACER: u32 = 0x0304_0010;
const T_CIERRE: u32 = 0x0401_0101;
/// Sectores que se dejan al final de un disco.
const RESERVA: u64 = 131_072;

/// Los registros válidos de un disco.
fn cargar<D: AparatoBloques + ?Sized>(ap: &mut D, disco: usize) -> Result<Vec<Vec<u8>>, ErrorRaid> {
    let mut hay = Vec::new();
    let Some(base) = sbq::sectores(ap).checked_sub(DESDE_EL_FINAL).filter(|_| ap.tamano_bloque() == 512) else { return Ok(hay) };
    for k in 0..REGISTROS {
        let b = leer(ap, disco, base + k * PASO, SECTORES)?;
        let c = Campos(&b);
        let suma = (0..511).fold(0u32, |s, i| s.wrapping_add(c.u32(i * 4)));
        if !b.starts_with(FIRMA) || suma != c.u32(2044) || c.u32(512) & INTEGRO == 0 {
            break;
        }
        hay.push(b);
    }
    Ok(hay)
}

pub fn reconocer<D: AparatoBloques + ?Sized>(ap: &mut D) -> Result<bool, ErrorRaid> {
    Ok(!cargar(ap, 0)?.is_empty())
}

/// La mitad alta de un sector, que los registros viejos traen con un relleno.
pub fn claves<D: AparatoBloques + ?Sized>(ap: &mut D) -> Result<Vec<Vec<u8>>, ErrorRaid> {
    let suyos = cargar(ap, 0)?;
    Ok(suyos.iter().filter(|b| b[PROPIO] & DISCO_ASIGNADO != 0).map(|b| id_de(b).to_le_bytes().to_vec()).collect())
}

fn alto(c: &Campos<'_>, en: usize) -> u64 {
    let viejo = c.u32(882) == 0x8b8c_8d8e && c.u32(886) == 0x8788_898a && c.u32(890) == 0x8384_8586;
    if viejo { 0 } else { u64::from(c.u32(en)) << 32 }
}

/// Un volumen, como lo cuentan sus registros.
struct Vol {
    id: u64,
    /// El registro más nuevo: vale para todos los discos salvo su parte.
    manda: Vec<u8>,
    /// Lo que se escribe en cada disco: disco dado, sitio y registro.
    propios: Vec<(usize, usize, Vec<u8>)>,
    dudoso: bool,
    /// Discos que se perdieron escrituras.
    atrasados: Vec<usize>,
}

pub struct Promise {
    vols: Vec<Vol>,
    /// Los registros de cada disco, por sitio.
    discos: Vec<Vec<Vec<u8>>>,
    totales: Vec<u64>,
}

fn generacion(b: &[u8]) -> u16 {
    Campos(b).u16(GENERACION)
}

fn id_de(b: &[u8]) -> u64 {
    Campos(b).u64(556)
}

fn area(b: &[u8]) -> (u64, u64) {
    let c = Campos(b);
    (u64::from(c.u32(DESDE)) | alto(&c, DESDE_ALTO), u64::from(c.u32(LARGO)) | alto(&c, LARGO_ALTO))
}

fn poner_area(b: &mut [u8], desde: u64, largo: u64, rehecho: u64) {
    for (bajo, arriba, v) in [(DESDE, DESDE_ALTO, desde), (LARGO, LARGO_ALTO, largo), (REHECHO, REHECHO_ALTO, rehecho)] {
        poner32(b, bajo, v as u32);
        poner32(b, arriba, (v >> 32) as u32);
    }
}

fn sellar(b: &mut [u8]) {
    let c = Campos(b);
    let suma = (0..511).fold(0u32, |s, i| s.wrapping_add(c.u32(i * 4)));
    poner32(b, 2044, suma);
}

/// En un espejo en franjas las dos mitades van una tras otra; en md, cada par
/// junto. Con cuatro discos el cambio es el mismo de ida y de vuelta.
fn cruzar(nivel: Nivel, k: usize) -> usize {
    if nivel == Nivel::Raid10 { k / 2 + k % 2 * 2 } else { k }
}

fn forma(c: &Campos<'_>, nombre: &str) -> Result<(Nivel, u32, usize), ErrorRaid> {
    let (tipo, n) = (c.u8(543), usize::from(c.u8(544)));
    if n == 0 || n > MAXIMO_DISCOS {
        return Err(ErrorRaid::NoArma(format!("«{}» dice tener {} discos", nombre, n)));
    }
    let (nivel, disposicion) = match (tipo, c.u8(546), n) {
        (0x00, _, _) => (Nivel::Raid0, 0),
        (0x01, 1, _) => (Nivel::Raid1, 0),
        (0x01, 2, 4) => (Nivel::Raid10, 0x102),
        // Izquierda asimétrica.
        (0x04, _, 3..) => (Nivel::Raid5, 0),
        (0x08, _, _) | (0x10, _, 1) => (Nivel::Lineal, 0),
        (t, ancho, _) => return Err(ErrorRaid::NoSoportado(format!("«{}» es de tipo {:#04x} con {} discos y {} franjas", nombre, t, n, ancho))),
    };
    Ok((nivel, disposicion, n))
}

impl Promise {
    pub fn abrir<D: AparatoBloques + ?Sized>(dados: &mut [(&str, &mut D)]) -> Result<Promise, ErrorRaid> {
        let mut discos = Vec::new();
        let mut totales = Vec::new();
        for (i, (_, ap)) in dados.iter_mut().enumerate() {
            discos.push(cargar(&mut **ap, i)?);
            totales.push(sbq::sectores(&**ap));
        }
        let mut vols: Vec<Vol> = Vec::new();
        for (i, registros) in discos.iter().enumerate() {
            // Los que no están asignados son de un repuesto o de sitio libre.
            for (sitio, b) in registros.iter().enumerate().filter(|(_, b)| b[PROPIO] & DISCO_ASIGNADO != 0) {
                let id = id_de(b);
                match vols.iter_mut().find(|v| v.id == id) {
                    Some(v) => {
                        if (generacion(b).wrapping_sub(generacion(&v.manda)) as i16) > 0 {
                            v.manda = b.clone();
                        }
                        v.propios.push((i, sitio, b.clone()));
                    }
                    None => vols.push(Vol { id, manda: b.clone(), propios: alloc::vec![(i, sitio, b.clone())], dudoso: false, atrasados: Vec::new() }),
                }
            }
        }
        vols.sort_by_key(|v| v.id);
        for v in &mut vols {
            for (d, _, b) in &v.propios {
                match generacion(&v.manda).wrapping_sub(generacion(b)) {
                    0 => {}
                    // Un corte a la mitad de escribirlos.
                    1 => v.dudoso = true,
                    _ => v.atrasados.push(*d),
                }
            }
            // Quien volvió atrasado después de que otro tomara su lugar ya no es de
            // este volumen.
            let atrasados = v.atrasados.clone();
            let vigentes: Vec<u64> = v.propios.iter().filter(|p| !atrasados.contains(&p.0)).map(|p| Campos(&p.2).u64(PROPIO + 4)).collect();
            v.propios.retain(|p| !atrasados.contains(&p.0) || !vigentes.contains(&Campos(&p.2).u64(PROPIO + 4)));
        }
        Ok(Promise { vols, discos, totales })
    }

    fn volumen(&self, v: &Vol) -> Result<Volumen, ErrorRaid> {
        let c = Campos(&v.manda);
        let nombre = c.texto(660, 32);
        let estado = c.u8(ESTADO);
        // El byte dice de cuántos sectores es el bloque; fuera de 1 a 8 no dice nada.
        if estado & VOLUMEN_MIGRANDO != 0 || (2..=8).contains(&c.u8(749)) {
            return Err(ErrorRaid::NoSoportado(format!("«{}» está cambiando de forma o usa bloques de más de 512 bytes", nombre)));
        }
        let (nivel, disposicion, n) = forma(&c, &nombre)?;
        let mut puestos: Vec<Puesto> = (0..n)
            .map(|_| Puesto { disco: None, rehacer: None, falta: String::from("no se dio su disco"), desde: 0, sectores: area(&v.manda).1, malos: Vec::new() })
            .collect();
        for (d, _, b) in &v.propios {
            let propio = Campos(b).u64(PROPIO + 4);
            let Some(k) = (0..n).find(|k| c.u64(DISCOS + k * LARGO_DISCO + 4) == propio) else { continue };
            let lugar = cruzar(nivel, k);
            let marcas = c.u8(DISCOS + k * LARGO_DISCO);
            let Some(p) = puestos.get_mut(lugar) else { continue };
            if p.disco.is_some() {
                return Err(ErrorRaid::NoArma(format!("«{}»: dos discos dicen ocupar el lugar {}", nombre, lugar)));
            }
            if marcas & DISCO_CAIDO != 0 || marcas & DISCO_EN_LINEA == 0 {
                p.falta = format!("el firmware da el disco {} por caído (marcas {:#04x})", d, marcas);
                continue;
            }
            (p.desde, p.sectores) = area(b);
            let atrasado = v.atrasados.contains(d);
            if nivel.redundante() && atrasado {
                p.falta = format!("el disco {} se perdió escrituras del conjunto", d);
                p.rehacer = Some(0);
            } else if nivel.redundante() && marcas & DISCO_REHACIENDO != 0 {
                // Por dónde iba solo vale si lo anotó la última escritura.
                let iba = if v.dudoso { 0 } else { u64::from(Campos(b).u32(REHECHO)) | alto(&Campos(b), REHECHO_ALTO) };
                p.falta = format!("el disco {} se estaba reconstruyendo", d);
                p.rehacer = Some(if iba <= p.sectores { iba } else { 0 });
            } else {
                p.falta = String::new();
            }
            p.disco = Some(*d);
        }
        let total_alto = c.u32(744);
        let sectores = u64::from(c.u32(548)) | if total_alto < 256 { u64::from(total_alto) << 32 } else { 0 };
        let mut uuid = [0u8; 16];
        uuid[..8].copy_from_slice(&v.id.to_le_bytes());
        uuid[8..16].copy_from_slice(b"PROMISE\0");
        Ok(Volumen {
            formato: Formato::Promise,
            nombre,
            uuid,
            nivel,
            disposicion,
            trozo: if matches!(nivel, Nivel::Raid1 | Nivel::Lineal) { 0 } else { 1u64.checked_shl(u32::from(c.u8(545))).unwrap_or(0) },
            sectores,
            sucio: estado & VOLUMEN_MARCADO != 0 || v.dudoso,
            puestos,
            solo_lectura: None,
        })
    }

    /// Las partes ocupadas de un disco: sector y cuántos.
    fn usado(&self, disco: usize) -> Vec<(u64, u64)> {
        let mut u: Vec<(u64, u64)> = self.vols.iter().flat_map(|v| &v.propios).filter(|p| p.0 == disco).map(|p| area(&p.2)).collect();
        u.sort_unstable();
        u
    }

    /// El primer sitio del disco sin el registro de un volumen.
    fn sitio_libre(&self, disco: usize) -> Option<usize> {
        (0..REGISTROS as usize).find(|s| !self.vols.iter().flat_map(|v| &v.propios).any(|p| p.0 == disco && p.1 == *s))
    }
}

impl Metadatos for Promise {
    fn volumenes(&self) -> Result<Vec<Volumen>, ErrorRaid> {
        self.vols.iter().map(|v| self.volumen(v)).collect()
    }

    fn generacion(&self, v: usize) -> u64 {
        self.vols.get(v).map_or(0, |v| u64::from(generacion(&v.manda)))
    }

    fn generacion_comun(&self) -> bool {
        false
    }

    fn anotar(&mut self, v: usize, s: &Situacion, _rehaciendo: &dyn Fn(usize) -> bool) -> Result<bool, ErrorRaid> {
        if !s.redundante {
            return Ok(false);
        }
        // El sitio de cada disco que entra se busca antes de tocar el volumen.
        let mut sitios = Vec::new();
        for d in s.plazas.iter().filter_map(|p| p.disco()) {
            sitios.push((d, self.sitio_libre(d)));
        }
        let Some(vol) = self.vols.get_mut(v) else { return Err(ErrorRaid::Argumento(format!("no hay un volumen {}", v))) };
        let mut meta = vol.manda.clone();
        let (nivel, _, n) = forma(&Campos(&meta), "el volumen")?;
        let estado = Campos(&meta).u8(ESTADO) & !(VOLUMEN_DEGRADADO | VOLUMEN_MARCADO) | VOLUMEN_BUENO;
        let degradado = if s.hoy == Salud::Entera { 0 } else { VOLUMEN_DEGRADADO };
        let marcado = if s.con_diferencias() { VOLUMEN_MARCADO } else { 0 };
        poner(&mut meta, ESTADO, &[estado | degradado | marcado]);

        let rehecho = s.plazas.iter().filter_map(|p| if let Plaza::Rehaciendo(_, h) = p { Some(*h) } else { None }).min();
        for (l, p) in s.plazas.iter().enumerate().take(n) {
            let k = cruzar(nivel, l);
            let marcas = DISCO_VALIDO
                | DISCO_ASIGNADO
                | match p {
                    Plaza::AlDia(_) => DISCO_EN_LINEA,
                    Plaza::Rehaciendo(..) => DISCO_EN_LINEA | DISCO_REHACIENDO,
                    Plaza::Fuera(Some(_)) => DISCO_CAIDO | DISCO_REHACIENDO,
                    Plaza::Fuera(None) => 0,
                };
            poner(&mut meta, DISCOS + k * LARGO_DISCO, &[marcas]);
        }
        // Por dónde va, contado en el volumen y no en el disco.
        let por_disco = match nivel {
            Nivel::Raid5 => n as u64 - 1,
            Nivel::Raid10 => n as u64 / 2,
            _ => 1,
        };
        let (trabajo, lba) = match (rehecho, s.pendiente) {
            (Some(h), _) => (T_REHACER, h.saturating_mul(por_disco)),
            (None, Some(h)) => (T_IGUALAR, h.saturating_mul(if nivel == Nivel::Raid10 { 1 } else { por_disco })),
            (None, None) => (T_NADA, u64::MAX),
        };
        poner32(&mut meta, TRABAJO, trabajo);
        poner(&mut meta, TRABAJO_LBA, &lba.to_le_bytes());
        poner32(&mut meta, TRABAJO_FIN, T_CIERRE);

        let mut propios = Vec::new();
        for (l, p) in s.plazas.iter().enumerate().take(n) {
            let Some(d) = p.disco() else { continue };
            let k = cruzar(nivel, l);
            let viejo = vol.propios.iter().find(|x| x.0 == d);
            let sitio = viejo.map(|x| x.1).or_else(|| sitios.iter().find(|x| x.0 == d).and_then(|x| x.1));
            let sitio = sitio.ok_or_else(|| ErrorRaid::NoSoportado(format!("el disco {} ya tiene los volúmenes que admite el formato", d)))?;
            let (desde, largo) = viejo.map_or((s.desde.get(l).copied().unwrap_or(0), s.dev), |x| area(&x.2));
            let mut b = meta.clone();
            let ficha: [u8; LARGO_DISCO] = Campos(&meta).bytes(DISCOS + k * LARGO_DISCO);
            poner(&mut b, PROPIO, &ficha);
            poner(&mut b, PROPIO + 1, &[k as u8]);
            poner_area(&mut b, desde, largo, if let Plaza::Rehaciendo(_, h) = p { *h } else { u64::MAX });
            propios.push((d, sitio, b));
        }
        let cambia = meta != vol.manda || propios.iter().any(|p| !vol.propios.contains(p)) || propios.len() != vol.propios.len();
        vol.manda = meta;
        vol.propios = propios;
        vol.atrasados.clear();
        Ok(cambia)
    }

    fn subir(&mut self, v: usize) {
        let Some(vol) = self.vols.get_mut(v) else { return };
        let g = generacion(&vol.manda).wrapping_add(1).to_le_bytes();
        poner(&mut vol.manda, GENERACION, &g);
        for p in &mut vol.propios {
            poner(&mut p.2, GENERACION, &g);
        }
        vol.dudoso = false;
    }

    fn pasos(&self, v: usize, disco: usize) -> Vec<Paso> {
        let Some(base) = self.totales.get(disco).and_then(|t| t.checked_sub(DESDE_EL_FINAL)) else { return Vec::new() };
        let suyos = self.vols.get(v).into_iter().flat_map(|x| &x.propios).filter(|p| p.0 == disco);
        suyos
            .map(|(_, sitio, b)| {
                let mut b = b.clone();
                sellar(&mut b);
                Paso { sector: base + *sitio as u64 * PASO, bytes: b, aparte: false }
            })
            .collect()
    }

    fn repuestos(&self) -> Vec<usize> {
        (0..self.discos.len())
            .filter(|&d| self.discos[d].first().is_some_and(|b| b[PROPIO] & DISCO_REPUESTO != 0) && self.usado(d).is_empty())
            .collect()
    }

    fn repuesto(&self, v: usize, dev: u64, sirve: &dyn Fn(usize) -> bool) -> Option<(usize, u64)> {
        let vol = self.vols.get(v)?;
        (0..self.discos.len()).find_map(|d| {
            let usado = self.usado(d);
            // Un repuesto, o el que ya tiene un solo volumen y es de este grupo.
            let vale = sirve(d) && (!usado.is_empty() || self.discos[d].first().is_some_and(|b| b[PROPIO] & DISCO_REPUESTO != 0));
            if !vale || vol.propios.iter().any(|p| p.0 == d) || self.sitio_libre(d).is_none() {
                return None;
            }
            let tope = self.totales.get(d)?.checked_sub(RESERVA)?;
            let mut en = 0u64;
            for (a, n) in usado {
                if a.saturating_sub(en) >= dev {
                    break;
                }
                en = en.max(a.saturating_add(n));
            }
            (en.checked_add(dev)? <= tope).then_some((d, en))
        })
    }

    fn agregar(&mut self, disco: usize, _serie: &str, sectores: u64) -> Result<Vec<Paso>, ErrorRaid> {
        let (Some(largo), Some(base)) = (sectores.checked_sub(RESERVA), sectores.checked_sub(DESDE_EL_FINAL)) else {
            return Err(ErrorRaid::Argumento(format!("en un disco de {} sectores no cabe la reserva de Promise", sectores)));
        };
        let mut b = alloc::vec![0u8; SECTORES * 512];
        poner(&mut b, 0, FIRMA);
        poner32(&mut b, 24, 0x0002_0000);
        poner32(&mut b, 512, INTEGRO);
        poner(&mut b, PROPIO, &[DISCO_REPUESTO | DISCO_EN_LINEA | DISCO_VALIDO, 0xff]);
        poner(&mut b, PROPIO + 4, &azar::<8>()?);
        poner_area(&mut b, 0, largo, u64::MAX);
        sellar(&mut b);
        if self.discos.len() != disco {
            return Err(ErrorRaid::Argumento(String::from("el disco no lleva el número que sigue")));
        }
        self.discos.push(alloc::vec![b.clone()]);
        self.totales.push(sectores);
        let vacio = Paso { sector: base + PASO, bytes: alloc::vec![0u8; SECTORES * 512], aparte: false };
        Ok(alloc::vec![vacio, Paso { sector: base, bytes: b, aparte: false }])
    }
}
