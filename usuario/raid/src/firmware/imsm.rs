//! Los metadatos de Intel RST (IMSM). El bloque principal está en el penúltimo
//! bloque del disco y lo que no cabe, justo antes. Todo en little endian; los
//! sectores, en bloques del disco.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use comun::bloques::AparatoBloques;

use super::{Campos, Disco, Formato, Puesto, Volumen, leer, mal};
use crate::superbloque as sbq;
use crate::{ErrorRaid, Nivel};

const FIRMA: &[u8] = b"Intel Raid ISM Cfg Sig. ";
const MAXIMO_BLOQUES: usize = 2210;
const CABECERA: usize = 0xd8;
const LARGO_DISCO: usize = 48;
const LARGO_SERIE: usize = 16;
/// Dentro de un volumen, dónde empieza su primer mapa; y en el mapa, su tabla.
const MAPA: usize = 112;
const TABLA: usize = 48;

const ATRIBUTO_DISCO_2TB: u32 = 0x0400_0000;
/// Suma, 2 TB, RAID 0, 1, 10 y 5, franjas grandes, RAID 10 ampliado, bloques
/// malos y el bit que no quiere decir nada. Lo demás (CnG, caché en NVM, RAID 1E)
/// cambia dónde están los datos.
const ATRIBUTOS: u32 = 0x8000_0000 | 0x2000_0000 | ATRIBUTO_DISCO_2TB | 0x0800_0000 | 0x4000_0000 | 0xd7;

const DISCO_FALLIDO: u32 = 4;
const MAPA_SIN_INICIAR: u8 = 1;
const MIGRA_FORMA: u8 = 3;
const MIGRA_ESTADO: u8 = 4;
const SUCIO: u8 = 1;
const EN_RECONSTRUCCION: u32 = 1 << 24;
const FIRMA_MALOS: u32 = 0xabad_b10c;

pub fn reconocer<D: AparatoBloques + ?Sized>(ap: &mut D) -> Result<bool, ErrorRaid> {
    let unidad = ap.tamano_bloque() / 512;
    let Some(en) = ancla(ap) else { return Ok(false) };
    Ok(leer(ap, 0, en, unidad)?.starts_with(FIRMA))
}

fn ancla<D: AparatoBloques + ?Sized>(ap: &D) -> Option<u64> {
    sbq::sectores(ap).checked_sub(2 * (ap.tamano_bloque() as u64 / 512))
}

/// La imagen entera, comprobada.
fn cargar<D: AparatoBloques + ?Sized>(ap: &mut D, disco: usize) -> Result<Vec<u8>, ErrorRaid> {
    let bs = ap.tamano_bloque();
    let en = ancla(ap).ok_or_else(|| mal(disco, String::from("el disco es muy chico")))?;
    let mut imagen = leer(ap, disco, en, bs / 512)?;
    let largo = Campos(&imagen).u32(0x24) as usize;
    if largo < CABECERA + LARGO_DISCO || largo > MAXIMO_BLOQUES * bs || largo % 4 != 0 {
        return Err(mal(disco, format!("los metadatos de Intel dicen medir {} bytes", largo)));
    }
    let resto = largo.div_ceil(bs) - 1;
    if resto > 0 {
        let sectores = resto * (bs / 512);
        let desde = en.checked_sub(sectores as u64).ok_or_else(|| mal(disco, String::from("los metadatos no caben en el disco")))?;
        imagen.extend(leer(ap, disco, desde, sectores)?);
    }
    imagen.truncate(largo);
    let c = Campos(&imagen);
    let suma = (0..largo / 4).fold(0u32, |s, i| s.wrapping_add(c.u32(i * 4))).wrapping_sub(c.u32(0x20));
    if suma != c.u32(0x20) {
        return Err(mal(disco, format!("la suma de los metadatos de Intel es {:#010x} y dicen {:#010x}", suma, c.u32(0x20))));
    }
    Ok(imagen)
}

/// Como la guarda el firmware: sin espacios, con `;` en vez de `:`, y los últimos
/// dieciséis.
fn serie_guardada(serie: &str) -> [u8; LARGO_SERIE] {
    let limpia: Vec<u8> = serie.bytes().filter(|b| (0x21..0x7f).contains(b)).map(|b| if b == b':' { b';' } else { b }).collect();
    let cola = &limpia[limpia.len().saturating_sub(LARGO_SERIE)..];
    let mut s = [0u8; LARGO_SERIE];
    s[..cola.len()].copy_from_slice(cola);
    s
}

struct Mapa<'a> {
    c: Campos<'a>,
    miembros: usize,
}

impl<'a> Mapa<'a> {
    fn en(imagen: &'a [u8], desde: usize) -> Option<Mapa<'a>> {
        let b = imagen.get(desde..)?;
        let miembros = usize::from(*b.get(16)?);
        Some(Mapa { c: Campos(b.get(..TABLA + 4 * miembros)?), miembros })
    }

    fn largo(&self) -> usize {
        TABLA + 4 * self.miembros
    }
}

pub fn volumenes<D: AparatoBloques + ?Sized>(discos: &mut [Disco<D>]) -> Result<Vec<Volumen>, ErrorRaid> {
    let mut imagenes = Vec::new();
    for (i, d) in discos.iter_mut().enumerate() {
        imagenes.push(cargar(&mut *d.ap, i)?);
    }
    let familia = |b: &[u8]| Campos(b).u32(0x28);
    let generacion = |b: &[u8]| Campos(b).u32(0x2c);
    let Some(manda) = imagenes.iter().max_by_key(|b| generacion(b)) else { return Ok(Vec::new()) };
    if let Some(i) = imagenes.iter().position(|b| familia(b) != familia(manda)) {
        return Err(ErrorRaid::NoArma(format!("el disco {} es de la familia {:#010x} y los demás de la {:#010x}", i, familia(&imagenes[i]), familia(manda))));
    }
    let bs = discos.first().map_or(512, |d| d.ap.tamano_bloque());
    if discos.iter().any(|d| d.ap.tamano_bloque() != bs) {
        return Err(ErrorRaid::NoSoportado(String::from("un conjunto de Intel con discos de distinto tamaño de bloque")));
    }
    let unidad = bs as u64 / 512;
    let c = Campos(manda);
    let raros = c.u32(0x34) & !ATRIBUTOS;
    if raros != 0 {
        return Err(ErrorRaid::NoSoportado(format!("el conjunto de Intel usa los atributos {:#010x}", raros)));
    }
    let cuantos_discos = usize::from(c.u8(0x38));

    // Quién es cada disco de la tabla: el dado, o por qué no hay.
    let mut quien: Vec<Result<usize, String>> = Vec::new();
    for k in 0..cuantos_discos {
        let en = CABECERA + k * LARGO_DISCO;
        let serie: [u8; LARGO_SERIE] = c.bytes(en);
        let texto = c.texto(en, LARGO_SERIE);
        quien.push(match discos.iter().position(|d| !d.serie.trim().is_empty() && serie_guardada(&d.serie) == serie) {
            None => Err(format!("no se dio el disco de serie «{}»", texto)),
            Some(_) if c.u32(en + 24) & DISCO_FALLIDO != 0 => Err(format!("el firmware dio por fallido el disco «{}»", texto)),
            Some(i) if generacion(&imagenes[i]) != generacion(manda) => {
                Err(format!("el disco «{}» está atrasado: va en {} y el conjunto en {}", texto, generacion(&imagenes[i]), generacion(manda)))
            }
            Some(i) => Ok(i),
        });
    }
    let malos = leer_malos(manda, unidad)?;

    let mut hay = Vec::new();
    let mut desde = CABECERA + cuantos_discos * LARGO_DISCO;
    let corto = || ErrorRaid::NoArma(String::from("los metadatos de Intel terminan a mitad de un volumen"));
    for indice in 0..c.u8(0x39) {
        let v = Campos(manda.get(desde..).ok_or_else(corto)?);
        let mapa = Mapa::en(v.0, MAPA).ok_or_else(corto)?;
        let mut fin = MAPA + mapa.largo();
        let (migrando, migra) = (v.u8(88) != 0, v.u8(89));
        let segundo = if migrando {
            let m = Mapa::en(v.0, fin).ok_or_else(corto)?;
            fin += m.largo();
            Some(m)
        } else {
            None
        };
        desde += fin;
        let nombre = v.texto(0, LARGO_SERIE);
        if migrando && matches!(migra, MIGRA_FORMA | MIGRA_ESTADO) {
            return Err(ErrorRaid::NoSoportado(format!("«{}» está a mitad de un cambio de forma", nombre)));
        }

        let m = &mapa.c;
        let n = mapa.miembros as u64;
        let (nivel, disposicion, con_datos) = match (m.u8(15), n) {
            (0, 1..) => (Nivel::Raid0, 0, n),
            (1, 2) => (Nivel::Raid1, 0, 1),
            (1 | 10, 4..) if n % 2 == 0 => (Nivel::Raid10, 0x102, n / 2),
            // Izquierda asimétrica.
            (5, 3..) => (Nivel::Raid5, 0, n - 1),
            (otro, _) => return Err(ErrorRaid::NoSoportado(format!("«{}» es de nivel {} con {} discos", nombre, otro, n))),
        };
        let alto = |bajo: usize, en: usize| if c.u32(0x34) & ATRIBUTO_DISCO_2TB != 0 { m.partido(bajo, en) } else { u64::from(m.u32(bajo)) };
        let franja = u64::from(m.u16(12)) * unidad;
        let en_disco = alto(0, 20).saturating_mul(unidad);
        let sectores = v.partido(16, 20).saturating_mul(unidad);
        // Lo que usa cada disco sale del tamaño del volumen, en franjas enteras.
        let por_disco = sectores.div_ceil(con_datos);
        let por_disco = if nivel == Nivel::Raid1 { por_disco } else { por_disco.checked_next_multiple_of(franja.max(1)).unwrap_or(u64::MAX) };
        if por_disco > alto(4, 24).saturating_mul(unidad) {
            return Err(ErrorRaid::NoArma(format!("«{}» necesita {} sectores por disco y tiene reservados {}", nombre, por_disco, alto(4, 24).saturating_mul(unidad))));
        }

        let puestos = (0..mapa.miembros)
            .map(|l| {
                let orden = m.u32(TABLA + 4 * l);
                let en_el_otro = segundo.as_ref().filter(|s| l < s.miembros).map_or(0, |s| s.c.u32(TABLA + 4 * l));
                let cual = (orden & 0x00ff_ffff) as usize;
                let disco = match quien.get(cual) {
                    None => Err(format!("el mapa nombra el disco {}, que no está en la tabla", cual)),
                    Some(Ok(_)) if (orden | en_el_otro) & EN_RECONSTRUCCION != 0 => Err(String::from("se estaba reconstruyendo")),
                    Some(q) => q.clone(),
                };
                let suyos = malos.iter().filter(|x| x.0 == cual && x.1 < en_disco.saturating_add(por_disco) && en_disco < x.1.saturating_add(x.2));
                Puesto {
                    malos: suyos.map(|x| (x.1, x.2)).collect(),
                    falta: disco.as_ref().err().cloned().unwrap_or_default(),
                    disco: disco.ok(),
                    desde: en_disco,
                    sectores: por_disco,
                }
            })
            .collect();
        let mut uuid = [0u8; 16];
        uuid[..4].copy_from_slice(&c.u32(0x40).to_le_bytes());
        uuid[4] = indice;
        uuid[5..7].copy_from_slice(&v.u16(40).to_le_bytes());
        uuid[8..12].copy_from_slice(b"IMSM");
        hay.push(Volumen {
            formato: Formato::Imsm,
            nombre,
            uuid,
            nivel,
            disposicion,
            trozo: if nivel == Nivel::Raid1 { 0 } else { franja },
            sectores,
            sucio: v.u8(90) & SUCIO != 0 || migrando || m.u8(14) == MAPA_SIN_INICIAR,
            puestos,
        });
    }
    Ok(hay)
}

/// Los rangos malos anotados: disco de la tabla, sector y cuántos.
fn leer_malos(imagen: &[u8], unidad: u64) -> Result<Vec<(usize, u64, u64)>, ErrorRaid> {
    let largo = Campos(imagen).u32(0x48) as usize;
    if largo == 0 {
        return Ok(Vec::new());
    }
    let roto = || ErrorRaid::NoArma(String::from("la lista de bloques malos de Intel no es válida"));
    let c = Campos(imagen.get(imagen.len().checked_sub(largo).ok_or_else(roto)?..).ok_or_else(roto)?);
    let cuantas = c.u32(4) as usize;
    if c.u32(0) != FIRMA_MALOS || cuantas > (largo.saturating_sub(8)) / 8 {
        return Err(roto());
    }
    Ok((0..cuantas)
        .map(|i| {
            let en = 8 + i * 8;
            let sector = u64::from(c.u16(en + 2)) | u64::from(c.u32(en + 4)) << 16;
            (usize::from(c.u8(en + 1)), sector * unidad, (u64::from(c.u8(en)) + 1) * unidad)
        })
        .collect())
}
