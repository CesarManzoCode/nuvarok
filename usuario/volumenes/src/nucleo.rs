//! El grupo abierto: sus físicos, el árbol de metadatos vigente, cómo se
//! confirma un cambio y cómo se lee y escribe cada volumen.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use comun::bloques::AparatoBloques;

use crate::delgado::Deposito;
use crate::excepciones::{Excepciones, Tramo};
use crate::formato::{Area, Cabecera, Medio, grupo_de, leer_cabecera, le32, pon32, pon64, preparar, uuid_texto};
use crate::modelo::{Clase, Modelo, Segmento};
use crate::texto::{self, Seccion};
use crate::{ErrorVolumenes, OpcionesAbrir};

const MARCA_DIARIO: u32 = 0x4D69_5272;
/// Byte del mapa de bits dentro del diario de un espejo.
const BITS_DIARIO: u64 = 1024;
/// Trozo con que se copia y se rellena.
pub const TROZO: usize = 64 << 10;

pub struct Fisico<'a> {
    pub medio: Medio<'a>,
    pub cabecera: Cabecera,
    pub areas: Vec<Area>,
}

/// El diario de regiones de un espejo: bit puesto, región igual en las patas.
struct Diario {
    region: u64,
    limpias: Vec<u8>,
    volumen: Option<String>,
}

pub struct Nucleo<'a> {
    /// Físicos presentes, por identificador con guiones.
    pub fisicos: BTreeMap<String, Fisico<'a>>,
    pub nombre: String,
    pub raiz: Seccion,
    pub modelo: Modelo,
    pub solo_lectura: bool,
    pub tamano_bloque: usize,
    pub excepciones: BTreeMap<String, Excepciones>,
    pub depositos: BTreeMap<String, Deposito>,
    espejos: BTreeMap<String, Diario>,
    /// Volúmenes abiertos, por identificador.
    pub abiertos: BTreeMap<String, u32>,
    /// Extensiones ya movidas de cada físico que se está vaciando.
    pub mudanzas: BTreeMap<String, u64>,
}

/// Un volumen lógico como rango de bytes.
pub struct TramoLv<'n, 'a> {
    pub n: &'n mut Nucleo<'a>,
    pub lv: String,
}

impl Tramo for TramoLv<'_, '_> {
    fn bytes(&mut self) -> u64 {
        self.n.bytes_de(&self.lv)
    }
    fn leer(&mut self, pos: u64, destino: &mut [u8]) -> Result<(), ErrorVolumenes> {
        self.n.leer_lv(&self.lv, pos, destino)
    }
    fn escribir(&mut self, pos: u64, origen: &[u8]) -> Result<(), ErrorVolumenes> {
        self.n.escribir_lv(&self.lv, pos, origen)
    }
    fn vaciar(&mut self) -> Result<(), ErrorVolumenes> {
        self.n.vaciar_fisicos()
    }
}

fn no_existe(nombre: &str) -> ErrorVolumenes {
    ErrorVolumenes::NoExiste(format!("el volumen {}", nombre))
}

impl<'a> Nucleo<'a> {
    pub fn nuevo(nombre: String, raiz: Seccion, fisicos: BTreeMap<String, Fisico<'a>>, modelo: Modelo, solo_lectura: bool) -> Nucleo<'a> {
        let tamano_bloque = fisicos.values().map(|f| f.medio.ap.tamano_bloque()).max().unwrap_or(512);
        Nucleo {
            fisicos,
            nombre,
            raiz,
            modelo,
            solo_lectura,
            tamano_bloque,
            excepciones: BTreeMap::new(),
            depositos: BTreeMap::new(),
            espejos: BTreeMap::new(),
            abiertos: BTreeMap::new(),
            mudanzas: BTreeMap::new(),
        }
    }

    pub fn abrir(aparatos: Vec<Box<dyn AparatoBloques + 'a>>, opciones: &OpcionesAbrir) -> Result<Nucleo<'a>, ErrorVolumenes> {
        let mut fisicos: BTreeMap<String, Fisico<'a>> = BTreeMap::new();
        let mut propios: BTreeMap<String, String> = BTreeMap::new();
        let mut mejor: Option<(u64, String, Seccion)> = None;
        let mut motivos = Vec::new();
        let mut grupos = Vec::new();
        for (i, mut ap) in aparatos.into_iter().enumerate() {
            let cabecera = leer_cabecera(&mut *ap)?
                .ok_or_else(|| ErrorVolumenes::Formato(format!("el aparato {} no es un volumen físico", i + 1)))?;
            let uuid = uuid_texto(&cabecera.uuid);
            let mut medio = Medio { ap };
            let mut areas = Vec::new();
            for &(pos, largo) in &cabecera.areas {
                let area = match Area::leer(&mut medio, pos, largo) {
                    Ok(a) => a,
                    Err(e) => {
                        motivos.push(format!("{}: {}", uuid, e));
                        areas.push(Area { pos, largo, texto: None });
                        continue;
                    }
                };
                let leida = area.leer_texto(&mut medio).and_then(|t| t.map(|t| texto::leer(&t)).transpose());
                match leida {
                    Ok(Some(raiz)) => {
                        if let Some((nombre, g)) = grupo_de(&raiz) {
                            let id = g.cadena("id").unwrap_or("").to_string();
                            let secuencia = g.numero("seqno").unwrap_or(0);
                            grupos.push(id.clone());
                            propios.insert(uuid.clone(), id);
                            if mejor.as_ref().is_none_or(|m| secuencia > m.0) {
                                mejor = Some((secuencia, nombre.to_string(), raiz.clone()));
                            }
                        }
                    }
                    Ok(None) => {}
                    Err(e) => motivos.push(format!("{}: {}", uuid, e)),
                }
                areas.push(area);
            }
            if fisicos.insert(uuid.clone(), Fisico { medio, cabecera, areas }).is_some() {
                return Err(ErrorVolumenes::Argumento(format!("el físico {} se dio dos veces", uuid)));
            }
        }
        let Some((_, nombre, raiz)) = mejor else {
            return Err(ErrorVolumenes::Formato(format!("ningún área de metadatos se puede leer: {}", motivos.join(" | "))));
        };
        let grupo = raiz.seccion(&nombre).ok_or_else(|| no_existe(&nombre))?;
        let modelo = Modelo::de(grupo)?;
        let mut ajenos = Vec::new();
        for uuid in fisicos.keys() {
            if !modelo.fisicos.iter().any(|p| &p.id == uuid) {
                // Uno que se quitó del grupo y no llegó a enterarse no
                // estorba; uno de otro grupo, sí.
                if propios.get(uuid).is_some_and(|g| *g != modelo.id) {
                    return Err(ErrorVolumenes::Argumento(format!("el físico {} es de otro grupo", uuid)));
                }
                ajenos.push(uuid.clone());
            }
        }
        if let Some(otro) = grupos.iter().find(|g| **g != modelo.id) {
            return Err(ErrorVolumenes::Argumento(format!("se mezclan los grupos {} y {}", modelo.id, otro)));
        }
        let mut sobran: Vec<Fisico<'a>> = ajenos.iter().filter_map(|u| fisicos.remove(u)).collect();
        let faltan: Vec<String> = modelo.fisicos.iter().filter(|p| !fisicos.contains_key(&p.id)).map(|p| p.id.clone()).collect();
        if !faltan.is_empty() && !opciones.parcial {
            return Err(ErrorVolumenes::Falta(faltan));
        }
        for p in &modelo.fisicos {
            if let Some(f) = fisicos.get(&p.id) {
                let fin = (p.inicio_sector + p.extensiones * modelo.extension_sectores) * 512;
                if fin > f.medio.bytes() {
                    return Err(ErrorVolumenes::Formato(format!(
                        "{} necesita {} bytes y el aparato tiene {}",
                        p.nombre,
                        fin,
                        f.medio.bytes()
                    )));
                }
            }
        }
        if !opciones.solo_lectura {
            for f in &mut sobran {
                for a in &mut f.areas {
                    a.confirmar(&mut f.medio, None)?;
                }
                f.medio.vaciar()?;
            }
        }
        let mut n = Nucleo::nuevo(nombre, raiz, fisicos, modelo, opciones.solo_lectura);
        if !n.solo_lectura {
            n.reparar()?;
        }
        Ok(n)
    }

    fn bytes_texto(raiz: &Seccion) -> Vec<u8> {
        let mut t = texto::escribir(raiz).into_bytes();
        t.push(0);
        t
    }

    /// Reescribe las áreas dañadas o atrasadas con el texto vigente.
    fn reparar(&mut self) -> Result<(), ErrorVolumenes> {
        let bueno = Self::bytes_texto(&self.raiz);
        for f in self.fisicos.values_mut() {
            for a in &mut f.areas {
                if a.texto.is_some_and(|c| c.ignorada) {
                    continue;
                }
                let al_dia = a
                    .leer_texto(&mut f.medio)
                    .ok()
                    .flatten()
                    .and_then(|t| texto::leer(&t).ok())
                    .is_some_and(|r| r == self.raiz);
                if !al_dia {
                    let copia = a.escribir_texto(&mut f.medio, &bueno)?;
                    f.medio.vaciar()?;
                    a.confirmar(&mut f.medio, Some(copia))?;
                    f.medio.vaciar()?;
                }
            }
        }
        Ok(())
    }

    /// Confirma un árbol nuevo del grupo en todos los físicos, en dos pasos.
    pub fn confirmar(&mut self, mut raiz: Seccion) -> Result<(), ErrorVolumenes> {
        if self.solo_lectura {
            return Err(ErrorVolumenes::SoloLectura);
        }
        let nombre = self.nombre.clone();
        let anterior = self.raiz.seccion(&nombre).and_then(|g| g.numero("seqno")).unwrap_or(0);
        let g = raiz.seccion_mut(&nombre).ok_or_else(|| no_existe(&nombre))?;
        g.poner_numero("seqno", anterior + 1);
        let modelo = Modelo::de(g)?;
        let bytes = Self::bytes_texto(&raiz);

        let mut copias = Vec::new();
        for (uuid, f) in &mut self.fisicos {
            for (i, a) in f.areas.iter().enumerate() {
                if a.texto.is_some_and(|c| c.ignorada) {
                    continue;
                }
                copias.push((uuid.clone(), i, a.escribir_texto(&mut f.medio, &bytes)?));
            }
        }
        if copias.is_empty() {
            return Err(ErrorVolumenes::Formato(String::from("ningún físico presente tiene área de metadatos")));
        }
        self.vaciar_fisicos()?;
        // Desde la primera cabecera escrita, al abrir gana la secuencia nueva:
        // lo que queda en memoria es ya lo nuevo aunque falle otro físico.
        let mut hechas = 0;
        let mut fallo = None;
        for (uuid, i, copia) in copias {
            let Some(f) = self.fisicos.get_mut(&uuid) else { continue };
            match f.areas[i].confirmar(&mut f.medio, Some(copia)) {
                Ok(()) => hechas += 1,
                Err(e) => fallo = fallo.or(Some(e)),
            }
        }
        if hechas > 0 {
            self.raiz = raiz;
            self.modelo = modelo;
        }
        match fallo {
            Some(e) => Err(e),
            None => self.vaciar_fisicos(),
        }
    }

    /// Usa `raiz` en memoria mientras corre `paso` (para preparar en disco lo
    /// que un cambio va a señalar antes de confirmarlo).
    pub fn con_arbol<T>(&mut self, raiz: &Seccion, paso: impl FnOnce(&mut Self) -> Result<T, ErrorVolumenes>) -> Result<T, ErrorVolumenes> {
        let g = raiz.seccion(&self.nombre).ok_or_else(|| no_existe(&self.nombre))?;
        let nuevo = Modelo::de(g)?;
        let antes = core::mem::replace(&mut self.modelo, nuevo);
        let r = paso(self);
        self.modelo = antes;
        r
    }

    pub fn vaciar_fisicos(&mut self) -> Result<(), ErrorVolumenes> {
        for f in self.fisicos.values_mut() {
            f.medio.vaciar()?;
        }
        Ok(())
    }

    pub fn bytes_de(&self, lv: &str) -> u64 {
        self.modelo.logico(lv).map_or(0, |l| l.extensiones() * self.modelo.extension_bytes())
    }

    /// El segmento que cubre el byte `pos` de `lv`, el byte dentro de él y lo
    /// que queda hasta su final.
    fn segmento(&self, lv: &str, pos: u64) -> Result<(Segmento, u64, u64), ErrorVolumenes> {
        let l = self.modelo.logico(lv).ok_or_else(|| no_existe(lv))?;
        let ext = self.modelo.extension_bytes();
        let e = pos / ext;
        let s = l
            .segmentos
            .iter()
            .find(|s| e >= s.inicio && e < s.inicio + s.cuantas)
            .ok_or_else(|| ErrorVolumenes::Argumento(format!("el byte {} está fuera de {}", pos, lv)))?;
        let dentro = pos - s.inicio * ext;
        Ok((s.clone(), dentro, s.cuantas * ext - dentro))
    }

    /// Dónde cae el byte `dentro` de un segmento en franjas: nombre del área,
    /// byte en ella y lo que sigue seguido.
    fn franja(&self, franja_sectores: u64, areas: &[(String, u64)], dentro: u64) -> (String, u64, u64) {
        let ext = self.modelo.extension_bytes();
        if areas.len() == 1 {
            return (areas[0].0.clone(), areas[0].1 * ext + dentro, u64::MAX);
        }
        let ancho = franja_sectores * 512;
        let trozo = dentro / ancho;
        let a = &areas[(trozo % areas.len() as u64) as usize];
        let en = trozo / areas.len() as u64 * ancho + dentro % ancho;
        (a.0.clone(), a.1 * ext + en, ancho - dentro % ancho)
    }

    /// Lee o escribe en un área: un físico o, si no, otro volumen.
    fn area(&mut self, nombre: &str, pos: u64, buf: &mut [u8], escribir: bool) -> Result<(), ErrorVolumenes> {
        if let Some(p) = self.modelo.fisico(nombre) {
            let real = p.inicio_sector * 512 + pos;
            let f = match self.fisicos.get_mut(&p.id) {
                Some(f) => f,
                None => return Err(ErrorVolumenes::Falta(vec![p.id.clone()])),
            };
            if escribir { f.medio.escribir(real, buf) } else { f.medio.leer(real, buf) }
        } else if escribir {
            self.escribir_lv(nombre, pos, buf)
        } else {
            self.leer_lv(nombre, pos, buf)
        }
    }

    /// Lee un volumen por sus segmentos, sin las reglas de las instantáneas.
    pub fn leer_lv(&mut self, lv: &str, mut pos: u64, mut destino: &mut [u8]) -> Result<(), ErrorVolumenes> {
        while !destino.is_empty() {
            let (s, dentro, resto) = self.segmento(lv, pos)?;
            let mut n = resto.min(destino.len() as u64) as usize;
            match &s.clase {
                Clase::Franjas { franja_sectores, areas } => {
                    let (a, en, seguido) = self.franja(*franja_sectores, areas, dentro);
                    n = seguido.min(n as u64) as usize;
                    self.area(&a, en, &mut destino[..n], false)?;
                }
                Clase::Espejo { patas, .. } => {
                    if !self.solo_lectura {
                        self.preparar_espejo(lv)?;
                    }
                    let ext = self.modelo.extension_bytes();
                    let mut r = Err(ErrorVolumenes::Formato(format!("el espejo {} no tiene patas", lv)));
                    // Si una copia no se puede leer, sirve otra.
                    for (nombre, e) in patas {
                        r = self.area(nombre, e * ext + dentro, &mut destino[..n], false);
                        if r.is_ok() {
                            break;
                        }
                    }
                    r?;
                }
                Clase::Delgado { deposito, aparato, origen_externo: false } => {
                    n = self.delgado(deposito, *aparato, dentro, &mut destino[..n], false)?;
                }
                Clase::Cero => destino[..n].fill(0),
                _ => return Err(self.rechazo(lv)),
            }
            pos += n as u64;
            destino = &mut destino[n..];
        }
        Ok(())
    }

    pub fn escribir_lv(&mut self, lv: &str, mut pos: u64, mut origen: &[u8]) -> Result<(), ErrorVolumenes> {
        while !origen.is_empty() {
            let (s, dentro, resto) = self.segmento(lv, pos)?;
            let mut n = resto.min(origen.len() as u64) as usize;
            match &s.clase {
                Clase::Franjas { franja_sectores, areas } => {
                    let (a, en, seguido) = self.franja(*franja_sectores, areas, dentro);
                    n = seguido.min(n as u64) as usize;
                    let mut copia = origen[..n].to_vec();
                    self.area(&a, en, &mut copia, true)?;
                }
                Clase::Espejo { patas, .. } => {
                    self.preparar_espejo(lv)?;
                    self.ensuciar(lv, pos, n as u64)?;
                    let ext = self.modelo.extension_bytes();
                    let mut copia = origen[..n].to_vec();
                    for (nombre, e) in patas {
                        self.area(nombre, e * ext + dentro, &mut copia, true)?;
                    }
                }
                Clase::Delgado { deposito, aparato, origen_externo: false } => {
                    let mut copia = origen[..n].to_vec();
                    n = self.delgado(deposito, *aparato, dentro, &mut copia, true)?;
                }
                _ => return Err(self.rechazo(lv)),
            }
            pos += n as u64;
            origen = &origen[n..];
        }
        Ok(())
    }

    fn rechazo(&self, lv: &str) -> ErrorVolumenes {
        ErrorVolumenes::NoSoportado(self.impedimento(lv, false).unwrap_or_else(|| format!("{} no se lee ni se escribe así", lv)))
    }

    /// Por qué no se puede abrir un volumen.
    pub fn impedimento(&self, lv: &str, escribir: bool) -> Option<String> {
        self.impide(lv, escribir, 0)
    }

    fn impide(&self, lv: &str, escribir: bool, hondo: u32) -> Option<String> {
        let Some(l) = self.modelo.logico(lv) else { return Some(format!("no existe el volumen {}", lv)) };
        if hondo > 8 {
            return Some(format!("{}: volúmenes anidados sin fin", lv));
        }
        if l.bloqueado {
            return Some(format!("{}: hay un pvmove de LVM2 a medias; hay que terminarlo con LVM2", lv));
        }
        let de = |n: &str| match self.modelo.fisico(n) {
            Some(p) if self.fisicos.contains_key(&p.id) => None,
            Some(p) => Some(format!("{}: falta el físico {} ({})", lv, p.nombre, p.id)),
            None => self.impide(n, false, hondo + 1),
        };
        for s in &l.segmentos {
            let motivo = match &s.clase {
                Clase::Franjas { areas, .. } => areas.iter().find_map(|a| de(&a.0)),
                Clase::Espejo { patas, diario, .. } => patas.iter().map(|a| a.0.as_str()).chain(diario.as_deref()).find_map(de),
                Clase::Delgado { origen_externo: true, .. } => Some(format!("{}: origen externo de reserva delgada no soportado", lv)),
                Clase::Delgado { deposito, .. } => match self.modelo.logico(deposito).and_then(|d| d.segmentos.first()).map(|s| &s.clase) {
                    Some(Clase::Deposito { metadatos, datos, .. }) => de(metadatos).or_else(|| de(datos)),
                    _ => Some(format!("{}: {} no es un depósito delgado", lv, deposito)),
                },
                Clase::Cero => None,
                Clase::Error => Some(format!("{}: segmento «error», sin datos", lv)),
                Clase::Deposito { .. } => Some(format!("{}: un depósito delgado no se abre como volumen", lv)),
                Clase::Instantanea { .. } => Some(format!("{}: volumen interno de una instantánea", lv)),
                Clase::Raro(t) if t.starts_with("raid") => Some(format!("{}: volumen {} de LVM2; los volúmenes RAID los da la pieza raid", lv, t)),
                Clase::Raro(t) => Some(format!("{}: tipo de segmento «{}» no soportado", lv, t)),
            };
            if motivo.is_some() {
                return motivo;
            }
        }
        if hondo == 0 {
            if let Some((_, origen, _, _)) = self.modelo.instantanea_de_almacen(lv) {
                return self.impide(origen, false, hondo + 1);
            }
            if escribir {
                return self.modelo.instantaneas_de(lv).iter().find_map(|(c, _, _)| self.impide(c, false, hondo + 1));
            }
        }
        None
    }

    // ----- espejos -----

    /// La primera vez que se usa un espejo, iguala las patas donde el diario
    /// no asegura que lo estén (todo, si no hay diario en disco).
    pub fn preparar_espejo(&mut self, lv: &str) -> Result<(), ErrorVolumenes> {
        let l = self.modelo.logico(lv).ok_or_else(|| no_existe(lv))?;
        let id = l.id.clone();
        if self.espejos.contains_key(&id) {
            return Ok(());
        }
        let ext = self.modelo.extension_bytes();
        let segmentos = l.segmentos.clone();
        let Some(Clase::Espejo { diario, region_sectores, .. }) = segmentos.first().map(|s| s.clase.clone()) else {
            return Ok(());
        };
        let region = region_sectores * 512;
        let total = self.bytes_de(lv);
        let regiones = total.div_ceil(region);
        let mut limpias = vec![0u8; (regiones.div_ceil(32) * 4) as usize];
        if let Some(d) = &diario {
            let mut c = [0u8; 16];
            self.leer_lv(d, 0, &mut c)?;
            if le32(&c, 0) == MARCA_DIARIO && le32(&c, 4) == 2 {
                let anotadas = crate::formato::le64(&c, 8);
                let mut bits = vec![0u8; limpias.len()];
                self.leer_lv(d, BITS_DIARIO, &mut bits)?;
                for r in 0..regiones.min(anotadas) {
                    limpias[(r / 8) as usize] |= bits[(r / 8) as usize] & (1 << (r % 8));
                }
            }
        }
        let mut buf = vec![0u8; TROZO];
        for r in 0..regiones {
            if limpias[(r / 8) as usize] & (1 << (r % 8)) != 0 {
                continue;
            }
            let mut pos = r * region;
            let fin = total.min(pos + region);
            while pos < fin {
                let (s, dentro, resto) = self.segmento(lv, pos)?;
                let n = resto.min(fin - pos).min(TROZO as u64) as usize;
                if let Clase::Espejo { patas, .. } = &s.clase {
                    self.area(&patas[0].0, patas[0].1 * ext + dentro, &mut buf[..n], false)?;
                    for (nombre, e) in &patas[1..] {
                        self.area(nombre, e * ext + dentro, &mut buf[..n], true)?;
                    }
                }
                pos += n as u64;
            }
            limpias[(r / 8) as usize] |= 1 << (r % 8);
        }
        self.vaciar_fisicos()?;
        self.espejos.insert(id.clone(), Diario { region, limpias, volumen: diario });
        self.escribir_diario(&id)
    }

    fn escribir_diario(&mut self, id: &str) -> Result<(), ErrorVolumenes> {
        let Some(d) = self.espejos.get(id) else { return Ok(()) };
        let Some(volumen) = d.volumen.clone() else { return Ok(()) };
        let region = d.region;
        let bits = d.limpias.clone();
        let total = self.modelo.por_id(id).map_or(0, |l| l.extensiones()) * self.modelo.extension_bytes();
        self.escribir_bits(&volumen, total.div_ceil(region), &bits)
    }

    /// Escribe cabecera y mapa de bits de un diario de espejo.
    pub fn escribir_bits(&mut self, diario: &str, regiones: u64, bits: &[u8]) -> Result<(), ErrorVolumenes> {
        let mut c = [0u8; 16];
        pon32(&mut c, 0, MARCA_DIARIO);
        pon32(&mut c, 4, 2);
        pon64(&mut c, 8, regiones);
        self.escribir_lv(diario, BITS_DIARIO, bits)?;
        self.escribir_lv(diario, 0, &c)?;
        self.vaciar_fisicos()
    }

    /// Antes de escribir en las patas, las regiones tocadas quedan anotadas
    /// como posiblemente distintas.
    fn ensuciar(&mut self, lv: &str, pos: u64, largo: u64) -> Result<(), ErrorVolumenes> {
        let id = self.modelo.logico(lv).ok_or_else(|| no_existe(lv))?.id.clone();
        let Some(d) = self.espejos.get_mut(&id) else { return Ok(()) };
        let mut cambio = false;
        for r in pos / d.region..=(pos + largo - 1) / d.region {
            if let Some(b) = d.limpias.get_mut((r / 8) as usize) {
                cambio |= *b & (1 << (r % 8)) != 0;
                *b &= !(1 << (r % 8));
            }
        }
        if cambio { self.escribir_diario(&id) } else { Ok(()) }
    }

    /// Con todo en el medio, las patas son iguales: el diario lo anota.
    fn limpiar_espejos(&mut self) -> Result<(), ErrorVolumenes> {
        let ids: Vec<String> = self.espejos.keys().cloned().collect();
        for id in ids {
            let Some(d) = self.espejos.get_mut(&id) else { continue };
            if d.limpias.iter().any(|b| *b != 0xFF) {
                d.limpias.fill(0xFF);
                self.escribir_diario(&id)?;
            }
        }
        Ok(())
    }

    /// Olvida lo que se sabe de un espejo (cambió su tamaño o ya no existe).
    pub fn olvidar(&mut self, id: &str) {
        self.espejos.remove(id);
        self.excepciones.remove(id);
        self.depositos.remove(id);
    }

    // ----- reserva delgada -----

    /// Carga (una vez) el depósito `nombre` y devuelve su identificador, el
    /// volumen de metadatos, el de datos y los bytes por bloque.
    pub fn deposito(&mut self, nombre: &str) -> Result<(String, String, String, u64), ErrorVolumenes> {
        let l = self.modelo.logico(nombre).ok_or_else(|| no_existe(nombre))?;
        let Some(Clase::Deposito { metadatos, datos, transaccion, bloque_sectores, .. }) = l.segmentos.first().map(|s| s.clase.clone())
        else {
            return Err(ErrorVolumenes::Argumento(format!("{} no es un depósito delgado", nombre)));
        };
        let id = l.id.clone();
        let bloque = bloque_sectores * 512;
        if !self.depositos.contains_key(&id) {
            let cuantos = self.bytes_de(&datos) / bloque;
            let d = Deposito::cargar(&mut TramoLv { n: self, lv: metadatos.clone() }, cuantos)?;
            // Con un mensaje pendiente la reserva va una transacción atrás.
            let pendiente = self.mensajes(nombre).is_some() && d.transaccion + 1 == transaccion;
            if d.bloque_sectores != bloque_sectores || (d.transaccion != transaccion && !pendiente) {
                return Err(ErrorVolumenes::Formato(format!(
                    "{}: la reserva dice transacción {} y bloques de {} sectores; el grupo, {} y {}",
                    nombre, d.transaccion, d.bloque_sectores, transaccion, bloque_sectores
                )));
            }
            self.depositos.insert(id.clone(), d);
        }
        Ok((id, metadatos, datos, bloque))
    }

    /// Los mensajes pendientes del depósito (`message1`…).
    pub fn mensajes(&self, deposito: &str) -> Option<Vec<Seccion>> {
        let seg = self.raiz.seccion(&self.nombre)?.seccion("logical_volumes")?.seccion(deposito)?.seccion("segment1")?;
        let v: Vec<Seccion> = seg.secciones().filter(|(c, _)| c.starts_with("message")).map(|(_, s)| s.clone()).collect();
        (!v.is_empty()).then_some(v)
    }

    pub fn confirmar_deposito(&mut self, id: &str, metadatos: &str) -> Result<(), ErrorVolumenes> {
        let Some(mut d) = self.depositos.remove(id) else { return Ok(()) };
        let r = self.vaciar_fisicos().and_then(|()| d.confirmar(&mut TramoLv { n: self, lv: metadatos.to_string() }));
        self.depositos.insert(id.to_string(), d);
        r
    }

    fn delgado(&mut self, deposito: &str, aparato: u64, pos: u64, buf: &mut [u8], escribir: bool) -> Result<usize, ErrorVolumenes> {
        let (id, _, datos, bloque) = self.deposito(deposito)?;
        let virtual_ = pos / bloque;
        let en = pos % bloque;
        let n = (bloque - en).min(buf.len() as u64) as usize;
        let buf = &mut buf[..n];
        let d = self.depositos.get_mut(&id).ok_or_else(|| no_existe(deposito))?;
        let hay = d.buscar(aparato, virtual_)?;
        if !escribir {
            match hay {
                Some((b, _)) => self.leer_lv(&datos, b * bloque + en, buf)?,
                None => buf.fill(0),
            }
            return Ok(n);
        }
        if let Some((b, true)) = hay {
            self.escribir_lv(&datos, b * bloque + en, buf)?;
            return Ok(n);
        }
        // Bloque nuevo (o compartido): se escribe entero.
        let nuevo = d.libre()?;
        let mut entero = vec![0u8; bloque as usize];
        if let Some((viejo, _)) = hay {
            if n as u64 != bloque {
                self.leer_lv(&datos, viejo * bloque, &mut entero)?;
            }
        }
        entero[en as usize..en as usize + n].copy_from_slice(buf);
        self.escribir_lv(&datos, nuevo * bloque, &entero)?;
        self.depositos.get_mut(&id).ok_or_else(|| no_existe(deposito))?.mapear(aparato, virtual_, nuevo)?;
        Ok(n)
    }

    // ----- instantáneas y volúmenes abiertos -----

    /// Carga (una vez) las excepciones del almacén `cow`.
    pub fn cargar_excepciones(&mut self, cow: &str, sectores: u64) -> Result<String, ErrorVolumenes> {
        let id = self.modelo.logico(cow).ok_or_else(|| no_existe(cow))?.id.clone();
        if !self.excepciones.contains_key(&id) {
            let e = Excepciones::cargar(&mut TramoLv { n: self, lv: cow.to_string() }, sectores * 512)?;
            self.excepciones.insert(id.clone(), e);
        }
        Ok(id)
    }

    /// Bytes que se ven al abrir `lv`.
    pub fn bytes_volumen(&self, lv: &str) -> u64 {
        match self.modelo.instantanea_de_almacen(lv) {
            Some((_, origen, _, _)) => self.bytes_de(origen),
            None => self.bytes_de(lv),
        }
    }

    /// Lee `lv` tal como se ve: una instantánea, o un volumen.
    pub fn leer_volumen(&mut self, lv: &str, mut pos: u64, mut destino: &mut [u8]) -> Result<(), ErrorVolumenes> {
        let (almacen, fuente, sectores, instantanea) = match self.modelo.instantanea_de_almacen(lv) {
            Some((_, origen, bloque, _)) => (lv.to_string(), origen.to_string(), bloque, true),
            // Un origen con una unión a medias (solo lectura) se ve ya unido.
            None => match self.modelo.instantaneas_de(lv).into_iter().find(|s| s.2) {
                Some((cow, bloque, _)) => (cow, lv.to_string(), bloque, false),
                None => return self.leer_lv(lv, pos, destino),
            },
        };
        let id = self.cargar_excepciones(&almacen, sectores)?;
        let e = self.excepciones.get(&id).ok_or_else(|| no_existe(&almacen))?;
        if instantanea && !e.valida {
            return Err(Excepciones::motivo(lv));
        }
        let bloque = e.bloque;
        while !destino.is_empty() {
            let en = pos % bloque;
            let n = (bloque - en).min(destino.len() as u64) as usize;
            match self.excepciones.get(&id).and_then(|e| e.mapa.get(&(pos / bloque)).copied()) {
                Some(b) => self.leer_lv(&almacen, b * bloque + en, &mut destino[..n])?,
                None => self.leer_lv(&fuente, pos, &mut destino[..n])?,
            }
            pos += n as u64;
            destino = &mut destino[n..];
        }
        Ok(())
    }

    pub fn escribir_volumen(&mut self, lv: &str, pos: u64, origen: &[u8]) -> Result<(), ErrorVolumenes> {
        if self.solo_lectura {
            return Err(ErrorVolumenes::SoloLectura);
        }
        if let Some((_, o, bloque, _)) = self.modelo.instantanea_de_almacen(lv) {
            let o = o.to_string();
            return self.escribir_instantanea(lv, &o, bloque, pos, origen);
        }
        for (cow, bloque, uniendo) in self.modelo.instantaneas_de(lv) {
            if !uniendo {
                self.preservar(lv, &cow, bloque, pos, origen.len() as u64)?;
            }
        }
        self.escribir_lv(lv, pos, origen)
    }

    /// Guarda en el almacén lo que `origen` va a perder en ese rango.
    fn preservar(&mut self, origen: &str, cow: &str, sectores: u64, pos: u64, largo: u64) -> Result<(), ErrorVolumenes> {
        let id = self.cargar_excepciones(cow, sectores)?;
        let bloque = sectores * 512;
        let total = self.bytes_de(origen);
        for b in pos / bloque..(pos + largo).div_ceil(bloque) {
            let Some(e) = self.excepciones.get_mut(&id) else { break };
            if !e.valida {
                break;
            }
            if e.mapa.contains_key(&b) {
                continue;
            }
            let Some(nuevo) = e.reservar() else {
                self.con_excepciones(&id, cow, |e, t| e.invalidar(t))?;
                break;
            };
            let mut v = vec![0u8; bloque.min(total - b * bloque) as usize];
            self.leer_lv(origen, b * bloque, &mut v)?;
            self.escribir_lv(cow, nuevo * bloque, &v)?;
            self.vaciar_fisicos()?;
            self.con_excepciones(&id, cow, |e, t| e.anotar(t, b, nuevo))?;
        }
        Ok(())
    }

    /// Corre `paso` con las excepciones y su almacén a la vez.
    pub fn con_excepciones<T>(
        &mut self,
        id: &str,
        cow: &str,
        paso: impl FnOnce(&mut Excepciones, &mut dyn Tramo) -> Result<T, ErrorVolumenes>,
    ) -> Result<T, ErrorVolumenes> {
        let mut e = self.excepciones.remove(id).ok_or_else(|| no_existe(cow))?;
        let r = paso(&mut e, &mut TramoLv { n: self, lv: cow.to_string() });
        self.excepciones.insert(id.to_string(), e);
        r
    }

    fn escribir_instantanea(&mut self, cow: &str, origen: &str, sectores: u64, mut pos: u64, mut datos: &[u8]) -> Result<(), ErrorVolumenes> {
        let id = self.cargar_excepciones(cow, sectores)?;
        let bloque = sectores * 512;
        let total = self.bytes_de(origen);
        while !datos.is_empty() {
            let (b, en) = (pos / bloque, pos % bloque);
            let n = (bloque - en).min(datos.len() as u64) as usize;
            let e = self.excepciones.get_mut(&id).ok_or_else(|| no_existe(cow))?;
            if !e.valida {
                return Err(Excepciones::motivo(cow));
            }
            match e.mapa.get(&b).copied() {
                Some(d) => self.escribir_lv(cow, d * bloque + en, &datos[..n])?,
                None => {
                    let Some(nuevo) = e.reservar() else {
                        self.con_excepciones(&id, cow, |e, t| e.invalidar(t))?;
                        return Err(Excepciones::motivo(cow));
                    };
                    let mut v = vec![0u8; bloque.min(total - b * bloque) as usize];
                    self.leer_lv(origen, b * bloque, &mut v)?;
                    v[en as usize..en as usize + n].copy_from_slice(&datos[..n]);
                    self.escribir_lv(cow, nuevo * bloque, &v)?;
                    self.vaciar_fisicos()?;
                    self.con_excepciones(&id, cow, |e, t| e.anotar(t, b, nuevo))?;
                }
            }
            pos += n as u64;
            datos = &datos[n..];
        }
        Ok(())
    }

    /// Lleva todo al medio y deja espejos y depósitos al día.
    pub fn sincronizar(&mut self) -> Result<(), ErrorVolumenes> {
        if self.solo_lectura {
            return Ok(());
        }
        self.vaciar_fisicos()?;
        let depositos: Vec<(String, String)> = self
            .modelo
            .logicos
            .iter()
            .filter_map(|l| match l.segmentos.first().map(|s| &s.clase) {
                Some(Clase::Deposito { metadatos, .. }) => Some((l.id.clone(), metadatos.clone())),
                _ => None,
            })
            .collect();
        for (id, meta) in depositos {
            self.confirmar_deposito(&id, &meta)?;
        }
        self.limpiar_espejos()
    }

    /// Prepara un aparato como físico nuevo y devuelve su identificador y él.
    pub fn preparar_fisico(mut ap: Box<dyn AparatoBloques + 'a>, uuid: [u8; 32], extension: u64) -> Result<(String, Fisico<'a>), ErrorVolumenes> {
        if let Some(i) = crate::formato::reconocer(&mut *ap)? {
            if let Some(g) = i.grupo {
                return Err(ErrorVolumenes::YaExiste(format!("el aparato ya es el físico {} del grupo {}", i.uuid, g)));
            }
        }
        if ap.solo_lectura() {
            return Err(ErrorVolumenes::SoloLectura);
        }
        let mut medio = Medio { ap };
        if medio.bytes() < crate::formato::INICIO_DATOS + extension {
            return Err(ErrorVolumenes::SinEspacio(format!(
                "un físico necesita al menos {} bytes y el aparato tiene {}",
                crate::formato::INICIO_DATOS + extension,
                medio.bytes()
            )));
        }
        let cabecera = crate::formato::cabecera_nueva(uuid, medio.bytes());
        preparar(&mut medio, &cabecera)?;
        let areas = cabecera.areas.iter().map(|&(pos, largo)| Area { pos, largo, texto: None }).collect();
        Ok((uuid_texto(&uuid), Fisico { medio, cabecera, areas }))
    }
}
