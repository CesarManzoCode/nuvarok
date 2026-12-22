//! Lo que el árbol de texto dice del grupo, ya interpretado.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::ErrorVolumenes;
use crate::texto::{Nodo, Seccion, Valor};

/// Una zona de una franja o una pata: el nombre de un físico (`pv0`) o de un
/// volumen, y la extensión donde empieza.
pub type Area = (String, u64);

#[derive(Clone, Debug)]
pub enum Clase {
    Franjas { franja_sectores: u64, areas: Vec<Area> },
    Espejo { patas: Vec<Area>, diario: Option<String>, region_sectores: u64 },
    Instantanea { origen: String, excepciones: String, bloque_sectores: u64, uniendo: bool },
    Deposito { metadatos: String, datos: String, transaccion: u64, bloque_sectores: u64 },
    Delgado { deposito: String, aparato: u64, origen_externo: bool },
    Cero,
    Error,
    Raro(String),
}

#[derive(Clone, Debug)]
pub struct Segmento {
    /// Primera extensión del volumen que cubre.
    pub inicio: u64,
    pub cuantas: u64,
    pub clase: Clase,
}

#[derive(Clone, Debug)]
pub struct Logico {
    pub nombre: String,
    /// Identificador con guiones.
    pub id: String,
    pub visible: bool,
    pub escribible: bool,
    /// `pvmove` de LVM2 a medias, o bloqueado por él.
    pub bloqueado: bool,
    pub segmentos: Vec<Segmento>,
}

impl Logico {
    pub fn extensiones(&self) -> u64 {
        self.segmentos.last().map_or(0, |s| s.inicio + s.cuantas)
    }
}

#[derive(Clone, Debug)]
pub struct Fisico {
    /// Nombre dentro del grupo (`pv0`…).
    pub nombre: String,
    pub id: String,
    /// Sector donde empieza la extensión 0.
    pub inicio_sector: u64,
    pub extensiones: u64,
    pub asignable: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Modelo {
    pub extension_sectores: u64,
    pub secuencia: u64,
    pub id: String,
    pub fisicos: Vec<Fisico>,
    pub logicos: Vec<Logico>,
    por_nombre: BTreeMap<String, usize>,
}

fn falta(que: &str, donde: &str) -> ErrorVolumenes {
    ErrorVolumenes::Formato(format!("los metadatos no dan «{}» en {}", que, donde))
}

fn areas(s: &Seccion, clave: &str, donde: &str) -> Result<Vec<Area>, ErrorVolumenes> {
    let l = s.lista(clave).ok_or_else(|| falta(clave, donde))?;
    let mut v = Vec::new();
    for par in l.chunks(2) {
        match par {
            [Valor::Cadena(n), Valor::Numero(e)] if *e >= 0 => v.push((n.clone(), *e as u64)),
            _ => return Err(falta(clave, donde)),
        }
    }
    if v.is_empty() {
        return Err(falta(clave, donde));
    }
    Ok(v)
}

fn clase(s: &Seccion, donde: &str) -> Result<Clase, ErrorVolumenes> {
    let tipo = s.cadena("type").ok_or_else(|| falta("type", donde))?;
    let numero = |c: &str| s.numero(c).ok_or_else(|| falta(c, donde));
    let cadena = |c: &str| s.cadena(c).map(ToString::to_string).ok_or_else(|| falta(c, donde));
    Ok(match tipo {
        "striped" => {
            let areas = areas(s, "stripes", donde)?;
            let franja = if areas.len() > 1 { numero("stripe_size")? } else { 0 };
            if areas.len() > 1 && franja == 0 {
                return Err(falta("stripe_size", donde));
            }
            Clase::Franjas { franja_sectores: franja, areas }
        }
        "mirror" => Clase::Espejo {
            patas: areas(s, "mirrors", donde)?,
            diario: s.cadena("mirror_log").map(ToString::to_string),
            region_sectores: s.numero("region_size").unwrap_or(4096).max(8),
        },
        "snapshot" => {
            let uniendo = s.cadena("merging_store").is_some();
            Clase::Instantanea {
                origen: cadena("origin")?,
                excepciones: cadena(if uniendo { "merging_store" } else { "cow_store" })?,
                bloque_sectores: numero("chunk_size")?.max(1),
                uniendo,
            }
        }
        "thin-pool" => Clase::Deposito {
            metadatos: cadena("metadata")?,
            datos: cadena("pool")?,
            transaccion: numero("transaction_id")?,
            bloque_sectores: numero("chunk_size")?.max(1),
        },
        "thin" => Clase::Delgado {
            deposito: cadena("thin_pool")?,
            aparato: numero("device_id")?,
            origen_externo: s.cadena("external_origin").is_some(),
        },
        "zero" => Clase::Cero,
        "error" => Clase::Error,
        otro => Clase::Raro(otro.to_string()),
    })
}

impl Modelo {
    pub fn de(g: &Seccion) -> Result<Modelo, ErrorVolumenes> {
        let mut m = Modelo {
            extension_sectores: g.numero("extent_size").ok_or_else(|| falta("extent_size", "el grupo"))?,
            secuencia: g.numero("seqno").ok_or_else(|| falta("seqno", "el grupo"))?,
            id: g.cadena("id").ok_or_else(|| falta("id", "el grupo"))?.to_string(),
            ..Modelo::default()
        };
        if m.extension_sectores == 0 || m.extension_sectores > 1 << 25 {
            return Err(ErrorVolumenes::Formato(format!("extensión de {} sectores", m.extension_sectores)));
        }
        let pvs = g.seccion("physical_volumes").ok_or_else(|| falta("physical_volumes", "el grupo"))?;
        for (nombre, s) in pvs.secciones() {
            m.fisicos.push(Fisico {
                nombre: nombre.to_string(),
                id: s.cadena("id").ok_or_else(|| falta("id", nombre))?.to_string(),
                inicio_sector: s.numero("pe_start").ok_or_else(|| falta("pe_start", nombre))?,
                extensiones: s.numero("pe_count").ok_or_else(|| falta("pe_count", nombre))?,
                asignable: s.marcado("status", "ALLOCATABLE") && !s.marcado("status", "MISSING") && !s.marcado("flags", "MISSING"),
            });
        }
        let vacia = Seccion::nueva();
        let lvs = g.seccion("logical_volumes").unwrap_or(&vacia);
        for (nombre, nodo) in &lvs.entradas {
            let Nodo::Seccion(s) = nodo else { continue };
            let cuantos = s.numero("segment_count").ok_or_else(|| falta("segment_count", nombre))?;
            let mut segmentos = Vec::new();
            for i in 1..=cuantos {
                let clave = format!("segment{}", i);
                let seg = s.seccion(&clave).ok_or_else(|| falta(&clave, nombre))?;
                let donde = format!("{} de {}", clave, nombre);
                let inicio = seg.numero("start_extent").ok_or_else(|| falta("start_extent", &donde))?;
                let cuantas = seg.numero("extent_count").ok_or_else(|| falta("extent_count", &donde))?;
                let clase = clase(seg, &donde)?;
                if cuantas > 1 << 32 || inicio != segmentos.last().map_or(0, |s: &Segmento| s.inicio + s.cuantas) {
                    return Err(ErrorVolumenes::Formato(format!("{}: empieza en {} y no sigue al anterior", donde, inicio)));
                }
                if let Clase::Franjas { areas, .. } = &clase {
                    if cuantas % areas.len() as u64 != 0 {
                        return Err(ErrorVolumenes::Formato(format!("{}: {} extensiones en {} franjas", donde, cuantas, areas.len())));
                    }
                }
                segmentos.push(Segmento { inicio, cuantas, clase });
            }
            m.por_nombre.insert(nombre.clone(), m.logicos.len());
            m.logicos.push(Logico {
                nombre: nombre.clone(),
                id: s.cadena("id").ok_or_else(|| falta("id", nombre))?.to_string(),
                visible: s.marcado("status", "VISIBLE"),
                escribible: s.marcado("status", "WRITE"),
                bloqueado: s.marcado("status", "LOCKED") || s.marcado("status", "PVMOVE"),
                segmentos,
            });
        }
        Ok(m)
    }

    pub fn logico(&self, nombre: &str) -> Option<&Logico> {
        self.por_nombre.get(nombre).map(|i| &self.logicos[*i])
    }

    pub fn por_id(&self, id: &str) -> Option<&Logico> {
        self.logicos.iter().find(|l| l.id == id)
    }

    pub fn fisico(&self, nombre: &str) -> Option<&Fisico> {
        self.fisicos.iter().find(|p| p.nombre == nombre)
    }

    pub fn extension_bytes(&self) -> u64 {
        self.extension_sectores * 512
    }

    /// La instantánea cuyo almacén de excepciones es `nombre`: su volumen
    /// `snapshotN`, el origen, los sectores por bloque y si se está uniendo.
    pub fn instantanea_de_almacen(&self, nombre: &str) -> Option<(&str, &str, u64, bool)> {
        self.logicos.iter().find_map(|l| match l.segmentos.first().map(|s| &s.clase) {
            Some(Clase::Instantanea { origen, excepciones, bloque_sectores, uniendo }) if excepciones == nombre => {
                Some((l.nombre.as_str(), origen.as_str(), *bloque_sectores, *uniendo))
            }
            _ => None,
        })
    }

    /// Los almacenes de excepciones de las instantáneas de `origen`.
    pub fn instantaneas_de(&self, origen: &str) -> Vec<(String, u64, bool)> {
        self.logicos
            .iter()
            .filter_map(|l| match l.segmentos.first().map(|s| &s.clase) {
                Some(Clase::Instantanea { origen: o, excepciones, bloque_sectores, uniendo }) if o == origen => {
                    Some((excepciones.clone(), *bloque_sectores, *uniendo))
                }
                _ => None,
            })
            .collect()
    }

    /// Los rangos (extensión, cuántas) ocupados de cada físico.
    pub fn ocupadas(&self, fisico: &str) -> Vec<(u64, u64)> {
        let mut v = Vec::new();
        for l in &self.logicos {
            for s in &l.segmentos {
                if let Clase::Franjas { areas, .. } = &s.clase {
                    let cuantas = s.cuantas / areas.len() as u64;
                    v.extend(areas.iter().filter(|a| a.0 == fisico).map(|a| (a.1, cuantas)));
                }
            }
        }
        v.sort_unstable();
        v
    }

    /// Los rangos libres de un físico.
    pub fn libres(&self, fisico: &str) -> Vec<(u64, u64)> {
        let Some(p) = self.fisico(fisico) else { return Vec::new() };
        let mut v = Vec::new();
        let mut desde = 0;
        for (e, n) in self.ocupadas(fisico) {
            if e > desde {
                v.push((desde, e - desde));
            }
            desde = desde.max(e + n);
        }
        if p.extensiones > desde {
            v.push((desde, p.extensiones - desde));
        }
        v
    }
}
