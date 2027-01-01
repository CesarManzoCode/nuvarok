//! Nodos, directorios y nombres: la interfaz general (`SistemaArchivos`)
//! sobre los árboles de los subvolúmenes, los nodos huérfanos y los
//! atributos extendidos.

use alloc::format;
use alloc::vec::Vec;

use crate::formato::*;
use crate::sumas::{hash_nombre, hash_ref_ext};
use crate::*;

/// Número del directorio raíz de un subvolumen.
pub(crate) const DIR_SUBVOL: u64 = 256;
/// Bytes que se escriben por operación al escribir mucho (cada pedazo es
/// una operación: si se acaba el espacio, lo escrito antes queda).
const PEDAZO_ESCRITURA: usize = 1024 * 1024;
/// Tamaño máximo de un archivo (el de Linux para Btrfs).
const TAMANO_MAXIMO: u64 = i64::MAX as u64;

pub(crate) fn tipo_de_modo(modo: u32) -> TipoNodo {
    match modo & modo::TIPO {
        modo::DIRECTORIO => TipoNodo::Directorio,
        modo::SIMBOLICO => TipoNodo::EnlaceSimbolico,
        modo::BLOQUES => TipoNodo::AparatoBloques,
        modo::CARACTERES => TipoNodo::AparatoCaracteres,
        modo::TUBERIA => TipoNodo::Tuberia,
        modo::ENCHUFE => TipoNodo::Enchufe,
        _ => TipoNodo::Archivo,
    }
}

fn modo_de_tipo(t: TipoNodo) -> u32 {
    match t {
        TipoNodo::Archivo => modo::ARCHIVO,
        TipoNodo::Directorio => modo::DIRECTORIO,
        TipoNodo::EnlaceSimbolico => modo::SIMBOLICO,
        TipoNodo::AparatoBloques => modo::BLOQUES,
        TipoNodo::AparatoCaracteres => modo::CARACTERES,
        TipoNodo::Tuberia => modo::TUBERIA,
        TipoNodo::Enchufe => modo::ENCHUFE,
    }
}

pub(crate) fn tipo_de_entrada(t: u8) -> TipoNodo {
    match t {
        tipo_entrada::DIRECTORIO => TipoNodo::Directorio,
        tipo_entrada::SIMBOLICO => TipoNodo::EnlaceSimbolico,
        tipo_entrada::BLOQUES => TipoNodo::AparatoBloques,
        tipo_entrada::CARACTERES => TipoNodo::AparatoCaracteres,
        tipo_entrada::TUBERIA => TipoNodo::Tuberia,
        tipo_entrada::ENCHUFE => TipoNodo::Enchufe,
        _ => TipoNodo::Archivo,
    }
}

pub(crate) fn entrada_de_tipo(t: TipoNodo) -> u8 {
    match t {
        TipoNodo::Archivo => tipo_entrada::ARCHIVO,
        TipoNodo::Directorio => tipo_entrada::DIRECTORIO,
        TipoNodo::EnlaceSimbolico => tipo_entrada::SIMBOLICO,
        TipoNodo::AparatoBloques => tipo_entrada::BLOQUES,
        TipoNodo::AparatoCaracteres => tipo_entrada::CARACTERES,
        TipoNodo::Tuberia => tipo_entrada::TUBERIA,
        TipoNodo::Enchufe => tipo_entrada::ENCHUFE,
    }
}

pub(crate) fn tiempo_de(t: (u64, u32)) -> Tiempo {
    Tiempo::nuevo(t.0 as i64, t.1.min(999_999_999))
}

pub(crate) fn tiempo_a(t: Tiempo) -> (u64, u32) {
    (t.segundos as u64, t.nanosegundos)
}

/// Número de aparato como lo guarda Linux (`new_encode_dev`).
fn codificar_aparato(a: Aparato) -> u64 {
    let (ma, mi) = (a.mayor as u64, a.menor as u64);
    (mi & 0xff) | (ma << 8) | ((mi & !0xff) << 12)
}

fn decodificar_aparato(d: u64) -> Aparato {
    Aparato { mayor: ((d & 0xfff00) >> 8) as u32, menor: ((d & 0xff) | ((d >> 12) & 0xfff00)) as u32 }
}

fn comprobar_nombre_btrfs(nombre: &[u8]) -> R<()> {
    comprobar_nombre(nombre)?;
    if nombre.len() > NOMBRE_MAXIMO {
        return Err(ErrorArchivos::NombreLargo);
    }
    Ok(())
}

/// El nodo de un directorio vacío en lugar de un subvolumen.
fn inodo_vacio() -> Inodo {
    Inodo { enlaces: 1, modo: modo::DIRECTORIO | 0o755, ..Inodo::default() }
}

impl<B: AparatoBloques> Volumen<B> {
    // -----------------------------------------------------------------------
    // Nodos
    // -----------------------------------------------------------------------

    /// El subvolumen y el nodo, con el árbol del subvolumen cargado.
    pub(crate) fn ubicar(&mut self, nodo: Nodo) -> R<(u64, u64)> {
        let (s, ino) = self.de_nodo(nodo)?;
        if ino == objeto::DIR_SUBVOL_VACIO {
            return Ok((s, ino));
        }
        if !self.cargar_raiz(s)? {
            return Err(ErrorArchivos::NodoInvalido);
        }
        Ok((s, ino))
    }

    pub(crate) fn leer_inodo(&mut self, s: u64, ino: u64) -> R<Inodo> {
        if ino == objeto::DIR_SUBVOL_VACIO {
            return Ok(inodo_vacio());
        }
        match self.item(s, Clave::nueva(ino, tipo::INODO, 0))? {
            Some(d) if d.len() >= TAMANO_INODO => Ok(Inodo::leer(&d)),
            Some(d) => Err(self.danado(
                "ítem de nodo demasiado corto",
                ino,
                format!("el nodo {} del subvolumen {} mide {} bytes y deben ser {}", ino, s, d.len(), TAMANO_INODO),
            )),
            None => Err(ErrorArchivos::NodoInvalido),
        }
    }

    pub(crate) fn guardar_inodo(&mut self, s: u64, ino: u64, i: &Inodo) -> R<()> {
        self.poner_item(s, Clave::nueva(ino, tipo::INODO, 0), &i.a_bytes())
    }

    /// Marca un cambio del nodo con la hora actual (y la modificación si
    /// `modificacion`).
    pub(crate) fn marcar_cambio(&self, i: &mut Inodo, modificacion: bool) {
        let t = tiempo_a(self.ahora);
        i.cambio = t;
        if modificacion {
            i.modificacion = t;
        }
        i.transid = self.trans;
        i.secuencia = i.secuencia.wrapping_add(1);
    }

    /// El subvolumen admite escritura (no es una instantánea de solo
    /// lectura).
    pub(crate) fn comprobar_subvol(&mut self, s: u64) -> R<()> {
        self.comprobar_escritura()?;
        match self.raices.get(&s) {
            Some(r) if r.banderas() & bandera_raiz::SOLO_LECTURA != 0 => Err(ErrorArchivos::SoloLectura),
            _ => Ok(()),
        }
    }

    fn nuevo_ino(&mut self, s: u64) -> R<u64> {
        let siguiente = match self.proximo_nodo.get(&s) {
            Some(&n) => n,
            None => {
                let mut n = DIR_SUBVOL + 1;
                if let Some((k, _)) = self.anterior_o_igual(s, Clave::nueva(objeto::ULTIMO_LIBRE, u8::MAX, u64::MAX))? {
                    if k.objeto >= DIR_SUBVOL {
                        n = n.max(k.objeto + 1);
                    }
                }
                n
            }
        };
        if siguiente > objeto::ULTIMO_LIBRE || siguiente > MASCARA_NODO {
            return Err(ErrorArchivos::SinNodos);
        }
        self.proximo_nodo.insert(s, siguiente + 1);
        Ok(siguiente)
    }

    pub(crate) fn nuevo_indice(&mut self, s: u64, dir: u64) -> R<u64> {
        let siguiente = match self.proximo_indice.get(&(s, dir)) {
            Some(&n) => n,
            None => {
                let mut n = 2;
                if let Some((k, _)) = self.anterior_o_igual(s, Clave::nueva(dir, tipo::DIR_INDICE, u64::MAX))? {
                    if k.objeto == dir && k.tipo == tipo::DIR_INDICE {
                        n = n.max(k.desp + 1);
                    }
                }
                n
            }
        };
        self.proximo_indice.insert((s, dir), siguiente + 1);
        Ok(siguiente)
    }

    /// Cuántos subdirectorios tiene un directorio (con una de memoria).
    pub(crate) fn subdirectorios(&mut self, s: u64, dir: u64) -> R<u32> {
        if let Some(&n) = self.subdirs.get(&(s, dir)) {
            return Ok(n);
        }
        if dir == objeto::DIR_SUBVOL_VACIO {
            return Ok(0);
        }
        let mut n = 0u32;
        self.recorrer(s, Clave::nueva(dir, tipo::DIR_INDICE, 0), &mut |k, d| {
            if k.objeto != dir || k.tipo != tipo::DIR_INDICE {
                return false;
            }
            if d.len() > 29 && d[29] == tipo_entrada::DIRECTORIO {
                n += 1;
            }
            true
        })?;
        self.subdirs.insert((s, dir), n);
        Ok(n)
    }

    fn sumar_subdirs(&mut self, s: u64, dir: u64, delta: i32) {
        if let Some(n) = self.subdirs.get_mut(&(s, dir)) {
            *n = (*n as i32 + delta).max(0) as u32;
        }
    }

    fn atributos_de(&mut self, nodo: Nodo, s: u64, ino: u64, i: &Inodo) -> R<Atributos> {
        let tipo = tipo_de_modo(i.modo);
        let enlaces = if tipo == TipoNodo::Directorio { 2 + self.subdirectorios(s, ino)? } else { i.enlaces };
        Ok(Atributos {
            nodo,
            tipo,
            permisos: Permisos::desde_bits((i.modo & 0o7777) as u16),
            dueno: i.uid,
            grupo: i.gid,
            tamano: i.tamano,
            enlaces,
            bloques: i.nbytes.div_ceil(512),
            aparato: if tipo.es_aparato() { Some(decodificar_aparato(i.rdev)) } else { None },
            acceso: tiempo_de(i.acceso),
            modificacion: tiempo_de(i.modificacion),
            cambio: tiempo_de(i.cambio),
            creacion: tiempo_de(i.creacion),
        })
    }

    // -----------------------------------------------------------------------
    // Entradas de directorio
    // -----------------------------------------------------------------------

    pub(crate) fn buscar_entrada(&mut self, s: u64, dir: u64, nombre: &[u8]) -> R<Option<(Clave, u8)>> {
        if dir == objeto::DIR_SUBVOL_VACIO {
            return Ok(None);
        }
        let k = Clave::nueva(dir, tipo::DIR, hash_nombre(nombre));
        let item = match self.item(s, k)? {
            Some(i) => i,
            None => return Ok(None),
        };
        let es = match entradas(&item) {
            Some(e) => e,
            None => {
                return Err(self.danado(
                    "ítem de directorio mal formado",
                    dir,
                    format!("el ítem {:?} del subvolumen {} ({} bytes) no se puede leer", k, s, item.len()),
                ));
            }
        };
        Ok(es.iter().find(|e| e.nombre == nombre).map(|e| (e.ubicacion, e.tipo)))
    }

    /// Si el subvolumen `hijo` está enlazado en `(s, dir)` y vivo.
    pub(crate) fn subvol_enlazado(&mut self, s: u64, dir: u64, hijo: u64) -> R<bool> {
        let enlazado = match self.item(objeto::ARBOL_RAIZ, Clave::nueva(s, tipo::RAIZ_REF, hijo))? {
            Some(d) => leer_ref_raiz(&d).map(|(dd, _, _)| dd == dir).unwrap_or(false),
            None => false,
        };
        if !enlazado || !self.cargar_raiz(hijo)? {
            return Ok(false);
        }
        Ok(self.raices.get(&hijo).map(|r| r.refs() > 0).unwrap_or(false))
    }

    pub(crate) fn nodo_de_entrada(&mut self, s: u64, dir: u64, ubic: Clave) -> R<Nodo> {
        if ubic.tipo == tipo::RAIZ {
            let hijo = ubic.objeto;
            if self.subvol_enlazado(s, dir, hijo)? {
                let d = self.raices.get(&hijo).map(|r| r.dir_raiz()).unwrap_or(DIR_SUBVOL);
                return self.nodo_de(hijo, if d == 0 { DIR_SUBVOL } else { d });
            }
            let virtual_ = self.vacio_virtual(s, dir, hijo);
            return self.nodo_de(virtual_, objeto::DIR_SUBVOL_VACIO);
        }
        self.nodo_de(s, ubic.objeto)
    }

    /// El subvolumen virtual del directorio vacío que está en `(s, dir)` en
    /// lugar del subvolumen `hijo`.
    pub(crate) fn vacio_virtual(&mut self, s: u64, dir: u64, hijo: u64) -> u64 {
        if let Some(&v) = self.vacio_de.get(&(s, dir, hijo)) {
            return v;
        }
        let v = (1u64 << 63) | self.vacios.len() as u64;
        self.vacios.insert(v, (hijo, s, dir));
        self.vacio_de.insert((s, dir, hijo), v);
        v
    }

    /// El directorio de arriba.
    pub(crate) fn padre_de(&mut self, s: u64, ino: u64) -> R<Nodo> {
        if (s, ino) == self.raiz_montaje {
            return self.nodo_de(s, ino);
        }
        if ino == objeto::DIR_SUBVOL_VACIO {
            let (ps, pd) = match self.vacios.get(&s) {
                Some(&(_, ps, pd)) => (ps, pd),
                None => self.raiz_montaje,
            };
            return self.nodo_de(ps, pd);
        }
        let dir_raiz = self.raices.get(&s).map(|r| r.dir_raiz()).unwrap_or(DIR_SUBVOL);
        if ino == dir_raiz || ino == DIR_SUBVOL && dir_raiz == 0 {
            let mut r: Option<(u64, u64)> = None;
            self.recorrer(objeto::ARBOL_RAIZ, Clave::nueva(s, tipo::RAIZ_REF_INVERSA, 0), &mut |k, d| {
                if k.objeto == s && k.tipo == tipo::RAIZ_REF_INVERSA {
                    if let Some((dd, _, _)) = leer_ref_raiz(d) {
                        r = Some((k.desp, dd));
                    }
                }
                false
            })?;
            return match r {
                Some((ps, pd)) if self.cargar_raiz(ps)? => self.nodo_de(ps, pd),
                _ => {
                    let (ms, md) = self.raiz_montaje;
                    self.nodo_de(ms, md)
                }
            };
        }
        let mut p: Option<u64> = None;
        let mut malo = false;
        self.recorrer(s, Clave::nueva(ino, tipo::REF_INODO, 0), &mut |k, d| {
            if k.objeto != ino || k.tipo > tipo::REF_INODO_EXT {
                return false;
            }
            if k.tipo == tipo::REF_INODO {
                p = Some(k.desp);
            } else {
                match refs_nodo_ext(d) {
                    Some(v) if !v.is_empty() => p = Some(v[0].padre),
                    _ => malo = true,
                }
            }
            false
        })?;
        if malo {
            return Err(self.danado("referencia de nodo extendida mal formada", ino, format!("nodo {} del subvolumen {}", ino, s)));
        }
        match p {
            Some(p) => self.nodo_de(s, p),
            None => Err(ErrorArchivos::NoExiste),
        }
    }

    /// Agrega la entrada `nombre` → `ubic` a `(s, dir)` con índice `indice`
    /// y actualiza el directorio.
    pub(crate) fn agregar_entrada(&mut self, s: u64, dir: u64, nombre: &[u8], ubic: Clave, t: u8, indice: u64) -> R<()> {
        let e = entrada_bytes(&ubic, self.trans, t, nombre, &[]);
        let k = Clave::nueva(dir, tipo::DIR, hash_nombre(nombre));
        match self.item(s, k)? {
            Some(mut v) => {
                v.extend_from_slice(&e);
                if v.len() > self.max_item() {
                    return Err(ErrorArchivos::SinEspacio);
                }
                self.poner_item(s, k, &v)?;
            }
            None => self.insertar_item(s, k, &e)?,
        }
        self.insertar_item(s, Clave::nueva(dir, tipo::DIR_INDICE, indice), &e)?;
        let mut d = self.leer_inodo(s, dir)?;
        d.tamano += 2 * nombre.len() as u64;
        self.marcar_cambio(&mut d, true);
        self.guardar_inodo(s, dir, &d)
    }

    /// Quita la entrada `nombre` de `(s, dir)`. Devuelve a dónde apuntaba y
    /// su tipo.
    pub(crate) fn quitar_entrada(&mut self, s: u64, dir: u64, nombre: &[u8]) -> R<(Clave, u8)> {
        let k = Clave::nueva(dir, tipo::DIR, hash_nombre(nombre));
        let item = match self.item(s, k)? {
            Some(i) => i,
            None => return Err(ErrorArchivos::NoExiste),
        };
        let (ubic, t, ini, fin) = match entradas(&item).and_then(|es| es.iter().find(|e| e.nombre == nombre).map(|e| (e.ubicacion, e.tipo, e.inicio, e.fin))) {
            Some(x) => x,
            None => return Err(ErrorArchivos::NoExiste),
        };
        if ini == 0 && fin == item.len() {
            self.borrar_item(s, &k)?;
        } else {
            let mut v = item[..ini].to_vec();
            v.extend_from_slice(&item[fin..]);
            self.poner_item(s, k, &v)?;
        }
        // El índice: por la referencia del nodo o del subvolumen, y si no,
        // buscándolo.
        let mut indice: Option<u64> = None;
        if ubic.tipo == tipo::INODO {
            indice = self.indice_de_ref(s, ubic.objeto, dir, nombre)?;
        } else if ubic.tipo == tipo::RAIZ {
            if let Some(d) = self.item(objeto::ARBOL_RAIZ, Clave::nueva(s, tipo::RAIZ_REF, ubic.objeto))? {
                if let Some((dd, sec, n)) = leer_ref_raiz(&d) {
                    if dd == dir && n == nombre {
                        indice = Some(sec);
                    }
                }
            }
        }
        let indice_ok = match indice {
            Some(i) => self.item(s, Clave::nueva(dir, tipo::DIR_INDICE, i))?.map(|d| entradas(&d).map(|es| es.iter().any(|e| e.nombre == nombre)).unwrap_or(false)).unwrap_or(false),
            None => false,
        };
        if !indice_ok {
            indice = None;
            self.recorrer(s, Clave::nueva(dir, tipo::DIR_INDICE, 0), &mut |kk, d| {
                if kk.objeto != dir || kk.tipo != tipo::DIR_INDICE {
                    return false;
                }
                if let Some(es) = entradas(d) {
                    if es.iter().any(|e| e.nombre == nombre) {
                        indice = Some(kk.desp);
                        return false;
                    }
                }
                true
            })?;
        }
        match indice {
            Some(i) => {
                self.borrar_item(s, &Clave::nueva(dir, tipo::DIR_INDICE, i))?;
            }
            None => {
                return Err(self.danado(
                    "entrada de directorio sin su índice",
                    dir,
                    format!("la entrada «{}» del directorio {} del subvolumen {} no tiene ítem DIR_INDEX", String::from_utf8_lossy(nombre), dir, s),
                ));
            }
        }
        let mut d = self.leer_inodo(s, dir)?;
        d.tamano = d.tamano.saturating_sub(2 * nombre.len() as u64);
        self.marcar_cambio(&mut d, true);
        self.guardar_inodo(s, dir, &d)?;
        Ok((ubic, t))
    }

    pub(crate) fn indice_de_ref(&mut self, s: u64, ino: u64, padre: u64, nombre: &[u8]) -> R<Option<u64>> {
        if let Some(d) = self.item(s, Clave::nueva(ino, tipo::REF_INODO, padre))? {
            if let Some(v) = refs_nodo(&d, padre) {
                if let Some(r) = v.iter().find(|r| r.nombre == nombre) {
                    return Ok(Some(r.indice));
                }
            }
        }
        if let Some(d) = self.item(s, Clave::nueva(ino, tipo::REF_INODO_EXT, hash_ref_ext(padre, nombre)))? {
            if let Some(v) = refs_nodo_ext(&d) {
                if let Some(r) = v.iter().find(|r| r.padre == padre && r.nombre == nombre) {
                    return Ok(Some(r.indice));
                }
            }
        }
        Ok(None)
    }

    pub(crate) fn agregar_ref_nodo(&mut self, s: u64, ino: u64, padre: u64, indice: u64, nombre: &[u8]) -> R<()> {
        let k = Clave::nueva(ino, tipo::REF_INODO, padre);
        let nuevo = ref_nodo_bytes(indice, nombre);
        match self.item(s, k)? {
            None => return self.insertar_item(s, k, &nuevo),
            Some(mut v) => {
                if v.len() + nuevo.len() <= self.max_item() {
                    v.extend_from_slice(&nuevo);
                    return self.poner_item(s, k, &v);
                }
            }
        }
        // No cabe: referencia extendida.
        if self.sb.incompat() & incompatible::REF_INODO_EXT == 0 {
            return Err(ErrorArchivos::DemasiadosEnlaces);
        }
        let k = Clave::nueva(ino, tipo::REF_INODO_EXT, hash_ref_ext(padre, nombre));
        let nuevo = ref_nodo_ext_bytes(padre, indice, nombre);
        match self.item(s, k)? {
            None => self.insertar_item(s, k, &nuevo),
            Some(mut v) => {
                if v.len() + nuevo.len() > self.max_item() {
                    return Err(ErrorArchivos::DemasiadosEnlaces);
                }
                v.extend_from_slice(&nuevo);
                self.poner_item(s, k, &v)
            }
        }
    }

    pub(crate) fn quitar_ref_nodo(&mut self, s: u64, ino: u64, padre: u64, nombre: &[u8]) -> R<u64> {
        let k = Clave::nueva(ino, tipo::REF_INODO, padre);
        if let Some(d) = self.item(s, k)? {
            if let Some(r) = refs_nodo(&d, padre).and_then(|v| v.iter().find(|r| r.nombre == nombre).map(|r| (r.indice, r.inicio, r.fin))) {
                let (indice, ini, fin) = r;
                if ini == 0 && fin == d.len() {
                    self.borrar_item(s, &k)?;
                } else {
                    let mut v = d[..ini].to_vec();
                    v.extend_from_slice(&d[fin..]);
                    self.poner_item(s, k, &v)?;
                }
                return Ok(indice);
            }
        }
        let k = Clave::nueva(ino, tipo::REF_INODO_EXT, hash_ref_ext(padre, nombre));
        if let Some(d) = self.item(s, k)? {
            if let Some(r) = refs_nodo_ext(&d).and_then(|v| v.iter().find(|r| r.padre == padre && r.nombre == nombre).map(|r| (r.indice, r.inicio, r.fin))) {
                let (indice, ini, fin) = r;
                if ini == 0 && fin == d.len() {
                    self.borrar_item(s, &k)?;
                } else {
                    let mut v = d[..ini].to_vec();
                    v.extend_from_slice(&d[fin..]);
                    self.poner_item(s, k, &v)?;
                }
                return Ok(indice);
            }
        }
        Err(self.danado(
            "falta la referencia de un nodo a su nombre",
            ino,
            format!(
                "el nodo {} del subvolumen {} no tiene INODE_REF ni INODE_EXTREF para «{}» en el directorio {}",
                ino,
                s,
                String::from_utf8_lossy(nombre),
                padre
            ),
        ))
    }

    fn clave_huerfano(ino: u64) -> Clave {
        Clave::nueva(objeto::HUERFANO, tipo::HUERFANO, ino)
    }

    fn directorio_vacio(&mut self, s: u64, dir: u64) -> R<bool> {
        let mut vacio = true;
        self.recorrer(s, Clave::nueva(dir, tipo::DIR_INDICE, 0), &mut |k, _| {
            if k.objeto == dir && k.tipo == tipo::DIR_INDICE {
                vacio = false;
            }
            false
        })?;
        Ok(vacio)
    }

    // -----------------------------------------------------------------------
    // Crear y quitar
    // -----------------------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    fn crear_adentro(&mut self, s: u64, dir: u64, nombre: &[u8], modo_nodo: u32, uid: u32, gid: u32, rdev: u64, simbolico: Option<&[u8]>) -> R<Nodo> {
        self.empezar()?;
        self.reservar_cuota(s, self.nodo as u64)?;
        let padre = self.leer_inodo(s, dir)?;
        let ino = self.nuevo_ino(s)?;
        let indice = self.nuevo_indice(s, dir)?;
        let t = tiempo_a(self.ahora);
        let tipo = tipo_de_modo(modo_nodo);
        let mut banderas = 0;
        if matches!(tipo, TipoNodo::Archivo | TipoNodo::Directorio) {
            banderas = padre.banderas & (bandera_nodo::SIN_COW | bandera_nodo::SIN_COMPRIMIR | bandera_nodo::COMPRIMIR);
            if banderas & bandera_nodo::SIN_COW != 0 && tipo == TipoNodo::Archivo {
                banderas |= bandera_nodo::SIN_SUMA;
            }
        }
        let mut i = Inodo {
            generacion: self.trans,
            transid: self.trans,
            tamano: 0,
            nbytes: 0,
            grupo_bloques: 0,
            enlaces: 1,
            uid,
            gid,
            modo: modo_nodo,
            rdev,
            banderas,
            secuencia: 1,
            acceso: t,
            cambio: t,
            modificacion: t,
            creacion: t,
        };
        if let Some(destino) = simbolico {
            let item = extension_en_linea(self.trans, destino);
            self.insertar_item(s, Clave::nueva(ino, tipo::DATOS, 0), &item)?;
            i.tamano = destino.len() as u64;
            i.nbytes = destino.len() as u64;
        }
        self.guardar_inodo(s, ino, &i)?;
        self.agregar_ref_nodo(s, ino, dir, indice, nombre)?;
        self.agregar_entrada(s, dir, nombre, Clave::nueva(ino, tipo::INODO, 0), entrada_de_tipo(tipo), indice)?;
        if tipo == TipoNodo::Directorio {
            self.sumar_subdirs(s, dir, 1);
            self.subdirs.insert((s, ino), 0);
        }
        self.nodo_de(s, ino)
    }

    /// Comprobaciones comunes de las operaciones que agregan o quitan un
    /// nombre en un directorio. Devuelve `(s, dir)`.
    fn preparar_nombre(&mut self, directorio: Nodo, nombre: &[u8]) -> R<(u64, u64)> {
        let (s, dir) = self.ubicar(directorio)?;
        self.comprobar_escritura()?;
        if dir == objeto::DIR_SUBVOL_VACIO {
            return Err(ErrorArchivos::NoSoportado);
        }
        self.comprobar_subvol(s)?;
        comprobar_nombre_btrfs(nombre)?;
        let d = self.leer_inodo(s, dir)?;
        if !d.es_directorio() {
            return Err(ErrorArchivos::NoEsDirectorio);
        }
        if d.enlaces == 0 {
            return Err(ErrorArchivos::NoExiste);
        }
        Ok((s, dir))
    }

    /// Un nodo que quedó sin enlaces: se marca huérfano.
    pub(crate) fn dejar_huerfano(&mut self, s: u64, ino: u64) -> R<()> {
        self.poner_item(s, Self::clave_huerfano(ino), &[])
    }

    /// Quita un nombre que apunta a un nodo (no a un subvolumen) y baja sus
    /// enlaces. `directorio` dice si se espera un directorio vacío.
    fn quitar_nombre_de_nodo(&mut self, s: u64, dir: u64, nombre: &[u8], ino: u64, directorio: bool) -> R<Desenlace> {
        self.quitar_entrada(s, dir, nombre)?;
        self.quitar_ref_nodo(s, ino, dir, nombre)?;
        let mut i = self.leer_inodo(s, ino)?;
        if directorio {
            i.enlaces = 0;
            i.tamano = 0;
            self.sumar_subdirs(s, dir, -1);
        } else {
            i.enlaces = i.enlaces.saturating_sub(1);
        }
        self.marcar_cambio(&mut i, false);
        self.guardar_inodo(s, ino, &i)?;
        if i.enlaces == 0 {
            self.dejar_huerfano(s, ino)?;
        }
        Ok(Desenlace { nodo: self.nodo_de(s, ino)?, enlaces_restantes: i.enlaces })
    }

    /// Libera de verdad un nodo sin enlaces: sus datos, sus ítems y su marca
    /// de huérfano.
    pub(crate) fn liberar_nodo(&mut self, s: u64, ino: u64) -> R<()> {
        self.empezar()?;
        self.quitar_tramos(s, ino, 0, u64::MAX)?;
        self.borrar_entre(s, Clave::nueva(ino, 0, 0), Clave::nueva(ino, u8::MAX, u64::MAX))?;
        self.borrar_item(s, &Self::clave_huerfano(ino))?;
        self.subdirs.remove(&(s, ino));
        Ok(())
    }

    /// Los huérfanos que quedaron de un montaje anterior: los nodos sin
    /// enlaces se liberan, los que tienen enlaces terminan su truncado, y los
    /// subvolúmenes borrados se sueltan.
    pub(crate) fn recoger_huerfanos_al_montar(&mut self) -> R<()> {
        let mut raices: Vec<u64> = Vec::new();
        let mut muertas: Vec<u64> = Vec::new();
        self.recorrer(objeto::ARBOL_RAIZ, Clave::MINIMA, &mut |k, _| {
            if k.tipo == tipo::RAIZ && crate::referencias::es_arbol_fs(k.objeto) && !raices.contains(&k.objeto) {
                raices.push(k.objeto);
            }
            if k.objeto == objeto::HUERFANO && k.tipo == tipo::HUERFANO {
                muertas.push(k.desp);
            }
            true
        })?;
        let mut hubo = false;
        for id in muertas {
            hubo = true;
            self.operacion(&mut |v| v.soltar_subvolumen(id))?;
            raices.retain(|&r| r != id);
        }
        for s in raices {
            if !self.cargar_raiz(s)? {
                continue;
            }
            if self.raices.get(&s).map(|r| r.refs() == 0).unwrap_or(true) {
                continue;
            }
            let mut huerfanos: Vec<u64> = Vec::new();
            self.recorrer(s, Self::clave_huerfano(0), &mut |k, _| {
                if k.objeto != objeto::HUERFANO || k.tipo != tipo::HUERFANO {
                    return false;
                }
                huerfanos.push(k.desp);
                true
            })?;
            for ino in huerfanos {
                hubo = true;
                self.operacion(&mut |v| {
                    v.empezar()?;
                    match v.item(s, Clave::nueva(ino, tipo::INODO, 0))? {
                        None => {
                            v.borrar_item(s, &Self::clave_huerfano(ino))?;
                        }
                        Some(d) => {
                            let mut i = Inodo::leer(&d);
                            if i.enlaces == 0 {
                                v.liberar_nodo(s, ino)?;
                            } else {
                                // Truncado a medias: se termina.
                                let t = i.tamano;
                                let delta = v.quitar_tramos(s, ino, t.div_ceil(v.sector) * v.sector, u64::MAX)?;
                                i.nbytes = (i.nbytes as i64 + delta).max(0) as u64;
                                v.guardar_inodo(s, ino, &i)?;
                                v.borrar_item(s, &Self::clave_huerfano(ino))?;
                            }
                        }
                    }
                    Ok(())
                })?;
            }
        }
        if hubo {
            self.confirmar()?;
        }
        Ok(())
    }

    /// Actualiza el tiempo de acceso al leer (como `relatime`).
    fn tocar_acceso(&mut self, s: u64, ino: u64, i: &Inodo) {
        if self.no_acceso || self.solo_lectura || ino == objeto::DIR_SUBVOL_VACIO {
            return;
        }
        if self.raices.get(&s).map(|r| r.banderas() & bandera_raiz::SOLO_LECTURA != 0).unwrap_or(true) {
            return;
        }
        let ahora = tiempo_a(self.ahora);
        let viejo = i.acceso;
        let hace_falta = viejo <= i.modificacion || viejo <= i.cambio || ahora.0 >= viejo.0.saturating_add(24 * 3600);
        if !hace_falta || ahora == viejo {
            return;
        }
        let _ = self.operacion(&mut |v| {
            v.empezar()?;
            let mut i = v.leer_inodo(s, ino)?;
            i.acceso = ahora;
            v.guardar_inodo(s, ino, &i)
        });
    }

    // -----------------------------------------------------------------------
    // Atributos extendidos
    // -----------------------------------------------------------------------

    fn ubicar_para_atributo(&mut self, nodo: Nodo) -> R<(u64, u64)> {
        let (s, ino) = self.ubicar(nodo)?;
        if ino == objeto::DIR_SUBVOL_VACIO {
            return Err(ErrorArchivos::NoSoportado);
        }
        self.leer_inodo(s, ino)?;
        Ok((s, ino))
    }

    /// Los nombres de los atributos extendidos de un nodo.
    pub fn atributos_extendidos(&mut self, nodo: Nodo) -> Result<Vec<Vec<u8>>, ErrorArchivos> {
        let (s, ino) = self.ubicar_para_atributo(nodo)?;
        let mut nombres = Vec::new();
        let mut malo = false;
        self.recorrer(s, Clave::nueva(ino, tipo::ATRIBUTO_EXT, 0), &mut |k, d| {
            if k.objeto != ino || k.tipo != tipo::ATRIBUTO_EXT {
                return false;
            }
            match entradas(d) {
                Some(es) => nombres.extend(es.iter().map(|e| e.nombre.to_vec())),
                None => malo = true,
            }
            true
        })?;
        if malo {
            return Err(self.danado("atributo extendido mal formado", ino, format!("nodo {} del subvolumen {}", ino, s)));
        }
        Ok(nombres)
    }

    /// El valor de un atributo extendido.
    pub fn leer_atributo_extendido(&mut self, nodo: Nodo, nombre: &[u8]) -> Result<Option<Vec<u8>>, ErrorArchivos> {
        let (s, ino) = self.ubicar_para_atributo(nodo)?;
        let k = Clave::nueva(ino, tipo::ATRIBUTO_EXT, hash_nombre(nombre));
        Ok(self.item(s, k)?.and_then(|d| entradas(&d).and_then(|es| es.iter().find(|e| e.nombre == nombre).map(|e| e.datos.to_vec()))))
    }

    /// Pone (crea o reemplaza) un atributo extendido.
    pub fn poner_atributo_extendido(&mut self, nodo: Nodo, nombre: &[u8], valor: &[u8]) -> Result<(), ErrorArchivos> {
        let (s, ino) = self.ubicar_para_atributo(nodo)?;
        self.comprobar_subvol(s)?;
        if nombre.is_empty() || nombre.len() > NOMBRE_MAXIMO {
            return Err(ErrorArchivos::NombreInvalido);
        }
        if CABECERA_ENTRADA + nombre.len() + valor.len() > self.max_item() - ITEM {
            return Err(ErrorArchivos::ArgumentoInvalido);
        }
        let nombre = nombre.to_vec();
        let valor = valor.to_vec();
        self.operacion(&mut |v| {
            v.empezar()?;
            v.reservar_cuota(s, v.nodo as u64)?;
            let k = Clave::nueva(ino, tipo::ATRIBUTO_EXT, hash_nombre(&nombre));
            let mut item = v.item(s, k)?.unwrap_or_default();
            if let Some((ini, fin)) = entradas(&item).and_then(|es| es.iter().find(|e| e.nombre == &nombre[..]).map(|e| (e.inicio, e.fin))) {
                item.drain(ini..fin);
            }
            item.extend_from_slice(&entrada_bytes(&Clave::MINIMA, v.trans, tipo_entrada::ATRIBUTO, &nombre, &valor));
            if item.len() > v.max_item() {
                return Err(ErrorArchivos::SinEspacio);
            }
            v.poner_item(s, k, &item)?;
            let mut i = v.leer_inodo(s, ino)?;
            v.marcar_cambio(&mut i, false);
            v.guardar_inodo(s, ino, &i)
        })
    }

    /// Quita un atributo extendido; `false` si no existía.
    pub fn quitar_atributo_extendido(&mut self, nodo: Nodo, nombre: &[u8]) -> Result<bool, ErrorArchivos> {
        let (s, ino) = self.ubicar_para_atributo(nodo)?;
        self.comprobar_subvol(s)?;
        let nombre = nombre.to_vec();
        self.operacion(&mut |v| {
            let k = Clave::nueva(ino, tipo::ATRIBUTO_EXT, hash_nombre(&nombre));
            let item = match v.item(s, k)? {
                Some(i) => i,
                None => return Ok(false),
            };
            let (ini, fin) = match entradas(&item).and_then(|es| es.iter().find(|e| e.nombre == &nombre[..]).map(|e| (e.inicio, e.fin))) {
                Some(x) => x,
                None => return Ok(false),
            };
            v.empezar()?;
            if ini == 0 && fin == item.len() {
                v.borrar_item(s, &k)?;
            } else {
                let mut nuevo = item[..ini].to_vec();
                nuevo.extend_from_slice(&item[fin..]);
                v.poner_item(s, k, &nuevo)?;
            }
            let mut i = v.leer_inodo(s, ino)?;
            v.marcar_cambio(&mut i, false);
            v.guardar_inodo(s, ino, &i)?;
            Ok(true)
        })
    }

    /// Las banderas de Btrfs de un nodo (`BTRFS_INODE_*`), para mostrarlas.
    pub fn banderas_nodo(&mut self, nodo: Nodo) -> Result<u64, ErrorArchivos> {
        let (s, ino) = self.ubicar(nodo)?;
        Ok(self.leer_inodo(s, ino)?.banderas)
    }

    /// Enciende las banderas `poner` y apaga las `quitar` de un nodo (como
    /// `chattr`): por ejemplo `COMPRIMIR` o `SIN_COMPRIMIR`. Solo se aceptan
    /// las que no cambian el formato de lo que ya está escrito.
    pub fn poner_banderas_nodo(&mut self, nodo: Nodo, poner: u64, quitar: u64) -> Result<(), ErrorArchivos> {
        let (s, ino) = self.ubicar(nodo)?;
        self.comprobar_escritura()?;
        if ino == objeto::DIR_SUBVOL_VACIO {
            return Err(ErrorArchivos::NoSoportado);
        }
        self.comprobar_subvol(s)?;
        let permitidas = bandera_nodo::COMPRIMIR
            | bandera_nodo::SIN_COMPRIMIR
            | bandera_nodo::SIN_ACCESO
            | bandera_nodo::INMUTABLE
            | bandera_nodo::SOLO_AGREGAR;
        if (poner | quitar) & !permitidas != 0 {
            return Err(ErrorArchivos::ArgumentoInvalido);
        }
        self.operacion(&mut |v| {
            v.empezar()?;
            let mut i = v.leer_inodo(s, ino)?;
            i.banderas = (i.banderas | poner) & !quitar;
            v.marcar_cambio(&mut i, false);
            v.guardar_inodo(s, ino, &i)
        })
    }
}

// ---------------------------------------------------------------------------
// La interfaz general
// ---------------------------------------------------------------------------

impl<B: AparatoBloques> SistemaArchivos for Volumen<B> {
    fn raiz(&self) -> Nodo {
        let (s, d) = self.raiz_montaje;
        let indice = self.indice_subvol.get(&s).copied().unwrap_or(1);
        (indice << BITS_NODO) | d
    }

    fn capacidades(&self) -> Capacidades {
        Capacidades::ENLACES_DUROS
            | Capacidades::ENLACES_SIMBOLICOS
            | Capacidades::PERMISOS
            | Capacidades::DUENOS
            | Capacidades::MAYUSCULAS
            | Capacidades::TIEMPO_CREACION
            | Capacidades::TIEMPO_ACCESO
            | Capacidades::TIEMPOS_FINOS
            | Capacidades::APARATOS
            | Capacidades::TUBERIAS
            | Capacidades::ENCHUFES
            | Capacidades::BORRAR_ABIERTOS
            | Capacidades::REVIVIR_HUERFANOS
            | Capacidades::HUECOS
            | Capacidades::RENOMBRAR_ATOMICO
            | Capacidades::PRESERVA_MAYUSCULAS
            | Capacidades::BITS_ESPECIALES
            | Capacidades::REGISTRO
    }

    fn info_volumen(&mut self) -> Result<InfoVolumen, ErrorArchivos> {
        let total = self.total_bytes;
        let libres = self.libres_para_datos().min(total);
        let sector = self.sector;
        let et = self.sb.etiqueta();
        let largo = et.iter().position(|&b| b == 0).unwrap_or(et.len());
        let etiqueta = if largo > 0 { Some(Etiqueta::nueva(&et[..largo])) } else { None };
        Ok(InfoVolumen {
            formato: "btrfs",
            tamano_bloque: sector as u32,
            bloques_totales: total / sector,
            bloques_libres: libres / sector,
            bloques_disponibles: libres / sector,
            nodos_totales: 0,
            nodos_libres: 0,
            nombre_maximo: NOMBRE_MAXIMO as u32,
            tamano_maximo_archivo: TAMANO_MAXIMO,
            solo_lectura: self.solo_lectura,
            identificador: Some(self.sb.fsid()),
            etiqueta,
        })
    }

    fn solo_lectura(&self) -> bool {
        self.solo_lectura
    }

    fn poner_hora(&mut self, ahora: Tiempo) {
        self.ahora = ahora;
    }

    fn vaciar(&mut self) -> Result<(), ErrorArchivos> {
        if self.solo_lectura {
            return Ok(());
        }
        self.confirmar()
    }

    fn buscar(&mut self, directorio: Nodo, nombre: &[u8]) -> Result<Nodo, ErrorArchivos> {
        let (s, dir) = self.ubicar(directorio)?;
        let d = self.leer_inodo(s, dir)?;
        if !d.es_directorio() {
            return Err(ErrorArchivos::NoEsDirectorio);
        }
        if nombre == b"." {
            return Ok(directorio);
        }
        if nombre == b".." {
            return self.padre_de(s, dir);
        }
        if nombre.is_empty() || nombre.len() > NOMBRE_MAXIMO {
            return Err(ErrorArchivos::NoExiste);
        }
        match self.buscar_entrada(s, dir, nombre)? {
            Some((ubic, _)) => self.nodo_de_entrada(s, dir, ubic),
            None => Err(ErrorArchivos::NoExiste),
        }
    }

    fn atributos(&mut self, nodo: Nodo) -> Result<Atributos, ErrorArchivos> {
        let (s, ino) = self.ubicar(nodo)?;
        let i = self.leer_inodo(s, ino)?;
        self.atributos_de(nodo, s, ino, &i)
    }

    fn leer_simbolico(&mut self, nodo: Nodo, destino: &mut [u8]) -> Result<usize, ErrorArchivos> {
        let (s, ino) = self.ubicar(nodo)?;
        let i = self.leer_inodo(s, ino)?;
        if !i.es_simbolico() {
            return Err(ErrorArchivos::ArgumentoInvalido);
        }
        let mut contenido = alloc::vec![0u8; i.tamano as usize];
        let n = self.leer_contenido(s, ino, &i, 0, &mut contenido)?;
        contenido.truncate(n);
        let c = contenido.len().min(destino.len());
        destino[..c].copy_from_slice(&contenido[..c]);
        Ok(contenido.len())
    }

    fn leer_directorio(
        &mut self,
        directorio: Nodo,
        posicion: u64,
        entrega: &mut dyn FnMut(EntradaDirectorio<'_>) -> bool,
    ) -> Result<LecturaDirectorio, ErrorArchivos> {
        let (s, dir) = self.ubicar(directorio)?;
        let d = self.leer_inodo(s, dir)?;
        if !d.es_directorio() {
            return Err(ErrorArchivos::NoEsDirectorio);
        }
        let mut pos = posicion;
        let mut entregadas = 0u32;
        if pos == 0 {
            if !entrega(EntradaDirectorio { nodo: directorio, tipo: TipoNodo::Directorio, nombre: b"." }) {
                return Ok(LecturaDirectorio { siguiente: 0, termino: false, entregadas });
            }
            entregadas += 1;
            pos = 1;
        }
        if pos == 1 {
            let padre = match self.padre_de(s, dir) {
                Ok(p) => p,
                Err(ErrorArchivos::NoExiste) => directorio,
                Err(e) => return Err(e),
            };
            if !entrega(EntradaDirectorio { nodo: padre, tipo: TipoNodo::Directorio, nombre: b".." }) {
                return Ok(LecturaDirectorio { siguiente: 1, termino: false, entregadas });
            }
            entregadas += 1;
            pos = 2;
        }
        if dir != objeto::DIR_SUBVOL_VACIO {
            loop {
                // De a tandas, para no juntar directorios enormes en memoria.
                let mut tanda: Vec<(u64, Clave, u8, Vec<u8>)> = Vec::new();
                let mut malo: Option<u64> = None;
                self.recorrer(s, Clave::nueva(dir, tipo::DIR_INDICE, pos), &mut |k, datos| {
                    if k.objeto != dir || k.tipo != tipo::DIR_INDICE {
                        return false;
                    }
                    match entradas(datos) {
                        Some(es) if es.len() == 1 => tanda.push((k.desp, es[0].ubicacion, es[0].tipo, es[0].nombre.to_vec())),
                        _ => {
                            malo = Some(k.desp);
                            return false;
                        }
                    }
                    tanda.len() < 128
                })?;
                if let Some(i) = malo {
                    return Err(self.danado(
                        "índice de directorio mal formado",
                        dir,
                        format!("el ítem DIR_INDEX {} del directorio {} del subvolumen {} no tiene exactamente una entrada", i, dir, s),
                    ));
                }
                if tanda.is_empty() {
                    break;
                }
                for (indice, ubic, t, nombre) in tanda {
                    let nodo = self.nodo_de_entrada(s, dir, ubic)?;
                    if !entrega(EntradaDirectorio { nodo, tipo: tipo_de_entrada(t), nombre: &nombre }) {
                        return Ok(LecturaDirectorio { siguiente: indice, termino: false, entregadas });
                    }
                    entregadas += 1;
                    pos = indice + 1;
                }
                if pos == 0 {
                    break;
                }
            }
        }
        self.tocar_acceso(s, dir, &d);
        Ok(LecturaDirectorio { siguiente: pos, termino: true, entregadas })
    }

    fn leer(&mut self, nodo: Nodo, posicion: u64, destino: &mut [u8]) -> Result<usize, ErrorArchivos> {
        let (s, ino) = self.ubicar(nodo)?;
        let i = self.leer_inodo(s, ino)?;
        if i.es_directorio() {
            return Err(ErrorArchivos::EsDirectorio);
        }
        let n = self.leer_contenido(s, ino, &i, posicion, destino)?;
        self.tocar_acceso(s, ino, &i);
        Ok(n)
    }

    fn datos_desde(&mut self, nodo: Nodo, desde: u64) -> Result<Option<(u64, u64)>, ErrorArchivos> {
        let (s, ino) = self.ubicar(nodo)?;
        let i = self.leer_inodo(s, ino)?;
        if i.es_directorio() {
            return Err(ErrorArchivos::EsDirectorio);
        }
        self.tramo_de_datos(s, ino, desde, i.tamano)
    }

    fn escribir(&mut self, nodo: Nodo, posicion: u64, origen: &[u8]) -> Result<usize, ErrorArchivos> {
        let (s, ino) = self.ubicar(nodo)?;
        self.comprobar_escritura()?;
        if ino == objeto::DIR_SUBVOL_VACIO {
            return Err(ErrorArchivos::EsDirectorio);
        }
        self.comprobar_subvol(s)?;
        let i = self.leer_inodo(s, ino)?;
        if i.es_directorio() {
            return Err(ErrorArchivos::EsDirectorio);
        }
        if !i.es_archivo() {
            return Err(ErrorArchivos::ArgumentoInvalido);
        }
        match posicion.checked_add(origen.len() as u64) {
            Some(f) if f <= TAMANO_MAXIMO => {}
            _ => return Err(ErrorArchivos::ArchivoGrande),
        }
        let mut hecho = 0usize;
        while hecho < origen.len() {
            let n = PEDAZO_ESCRITURA.min(origen.len() - hecho);
            let pedazo = &origen[hecho..hecho + n];
            let pos = posicion + hecho as u64;
            let r = self.operacion(&mut |v| {
                v.empezar()?;
                v.reservar_cuota(s, v.nodo as u64)?;
                let mut i = v.leer_inodo(s, ino)?;
                v.escribir_contenido(s, ino, &mut i, pos, pedazo)?;
                v.marcar_cambio(&mut i, true);
                v.guardar_inodo(s, ino, &i)
            });
            match r {
                Ok(()) => hecho += n,
                Err(ErrorArchivos::SinEspacio | ErrorArchivos::CuotaExcedida { .. }) if hecho > 0 => return Ok(hecho),
                Err(e) => return Err(e),
            }
        }
        Ok(hecho)
    }

    fn truncar(&mut self, nodo: Nodo, tamano: u64) -> Result<(), ErrorArchivos> {
        let c = Cambios { tamano: Some(tamano), ..Cambios::NINGUNO };
        self.cambiar_atributos(nodo, &c).map(|_| ())
    }

    fn cambiar_atributos(&mut self, nodo: Nodo, cambios: &Cambios) -> Result<Atributos, ErrorArchivos> {
        let (s, ino) = self.ubicar(nodo)?;
        self.comprobar_escritura()?;
        if ino == objeto::DIR_SUBVOL_VACIO {
            return Err(ErrorArchivos::NoSoportado);
        }
        self.comprobar_subvol(s)?;
        let i = self.leer_inodo(s, ino)?;
        if let Some(t) = cambios.tamano {
            if i.es_directorio() {
                return Err(ErrorArchivos::EsDirectorio);
            }
            if !i.es_archivo() {
                return Err(ErrorArchivos::ArgumentoInvalido);
            }
            if t > TAMANO_MAXIMO {
                return Err(ErrorArchivos::ArchivoGrande);
            }
        }
        for t in [cambios.acceso, cambios.modificacion, cambios.cambio, cambios.creacion].iter().flatten() {
            if !t.es_valido() {
                return Err(ErrorArchivos::ArgumentoInvalido);
            }
        }
        let c = *cambios;
        self.operacion(&mut |v| {
            v.empezar()?;
            let mut i = v.leer_inodo(s, ino)?;
            if let Some(t) = c.tamano {
                v.truncar_contenido(s, ino, &mut i, t)?;
                i.modificacion = tiempo_a(v.ahora);
            }
            if let Some(p) = c.permisos {
                i.modo = (i.modo & modo::TIPO) | (p.bits() as u32 & 0o7777);
            }
            if let Some(d) = c.dueno {
                i.uid = d;
            }
            if let Some(g) = c.grupo {
                i.gid = g;
            }
            if let Some(t) = c.acceso {
                i.acceso = tiempo_a(t);
            }
            if let Some(t) = c.modificacion {
                i.modificacion = tiempo_a(t);
            }
            if let Some(t) = c.creacion {
                i.creacion = tiempo_a(t);
            }
            i.cambio = tiempo_a(c.cambio.unwrap_or(v.ahora));
            i.transid = v.trans;
            i.secuencia = i.secuencia.wrapping_add(1);
            v.guardar_inodo(s, ino, &i)
        })?;
        self.atributos(nodo)
    }

    fn crear(&mut self, directorio: Nodo, nombre: &[u8], nuevo: &NodoNuevo) -> Result<Nodo, ErrorArchivos> {
        let (s, dir) = self.preparar_nombre(directorio, nombre)?;
        if nuevo.tipo == TipoNodo::EnlaceSimbolico {
            return Err(ErrorArchivos::ArgumentoInvalido);
        }
        let rdev = if nuevo.tipo.es_aparato() {
            match nuevo.aparato {
                Some(a) => codificar_aparato(a),
                None => return Err(ErrorArchivos::ArgumentoInvalido),
            }
        } else {
            0
        };
        if self.buscar_entrada(s, dir, nombre)?.is_some() {
            return Err(ErrorArchivos::YaExiste);
        }
        let modo_nodo = modo_de_tipo(nuevo.tipo) | (nuevo.permisos.bits() as u32 & 0o7777);
        let (uid, gid) = (nuevo.dueno, nuevo.grupo);
        self.operacion(&mut |v| v.crear_adentro(s, dir, nombre, modo_nodo, uid, gid, rdev, None))
    }

    fn crear_simbolico(&mut self, directorio: Nodo, nombre: &[u8], destino: &[u8], dueno: u32, grupo: u32) -> Result<Nodo, ErrorArchivos> {
        let (s, dir) = self.preparar_nombre(directorio, nombre)?;
        if destino.is_empty() {
            return Err(ErrorArchivos::ArgumentoInvalido);
        }
        let maximo = (MAX_ENLACE_SIMBOLICO - 1).min(self.max_item() - EXTENSION_ARCHIVO_LINEA);
        if destino.len() > maximo {
            return Err(ErrorArchivos::EnlaceLargo);
        }
        if self.buscar_entrada(s, dir, nombre)?.is_some() {
            return Err(ErrorArchivos::YaExiste);
        }
        self.operacion(&mut |v| v.crear_adentro(s, dir, nombre, modo::SIMBOLICO | 0o777, dueno, grupo, 0, Some(destino)))
    }

    fn enlazar(&mut self, directorio: Nodo, nombre: &[u8], nodo: Nodo) -> Result<(), ErrorArchivos> {
        let (s2, ino) = self.ubicar(nodo)?;
        let (s, dir) = self.preparar_nombre(directorio, nombre)?;
        if s != s2 {
            return Err(ErrorArchivos::CruceDeVolumenes);
        }
        if ino == objeto::DIR_SUBVOL_VACIO {
            return Err(ErrorArchivos::EsDirectorio);
        }
        let i = self.leer_inodo(s, ino)?;
        if i.es_directorio() {
            return Err(ErrorArchivos::EsDirectorio);
        }
        // Un huérfano conservado puede volver a tener nombre.
        let huerfano = i.enlaces == 0;
        if huerfano && self.item(s, Self::clave_huerfano(ino))?.is_none() {
            return Err(ErrorArchivos::NoExiste);
        }
        if i.enlaces >= ENLACES_MAXIMOS {
            return Err(ErrorArchivos::DemasiadosEnlaces);
        }
        if self.buscar_entrada(s, dir, nombre)?.is_some() {
            return Err(ErrorArchivos::YaExiste);
        }
        self.operacion(&mut |v| {
            v.empezar()?;
            v.reservar_cuota(s, v.nodo as u64)?;
            let indice = v.nuevo_indice(s, dir)?;
            v.agregar_ref_nodo(s, ino, dir, indice, nombre)?;
            let mut i = v.leer_inodo(s, ino)?;
            v.agregar_entrada(s, dir, nombre, Clave::nueva(ino, tipo::INODO, 0), entrada_de_tipo(tipo_de_modo(i.modo)), indice)?;
            if huerfano {
                v.borrar_item(s, &Self::clave_huerfano(ino))?;
            }
            i.enlaces += 1;
            v.marcar_cambio(&mut i, false);
            v.guardar_inodo(s, ino, &i)
        })
    }

    fn desenlazar(&mut self, directorio: Nodo, nombre: &[u8]) -> Result<Desenlace, ErrorArchivos> {
        let (s, dir) = self.preparar_nombre(directorio, nombre)?;
        let (ubic, t) = self.buscar_entrada(s, dir, nombre)?.ok_or(ErrorArchivos::NoExiste)?;
        if ubic.tipo != tipo::INODO || t == tipo_entrada::DIRECTORIO {
            return Err(ErrorArchivos::EsDirectorio);
        }
        self.operacion(&mut |v| {
            v.empezar()?;
            v.quitar_nombre_de_nodo(s, dir, nombre, ubic.objeto, false)
        })
    }

    fn quitar_directorio(&mut self, directorio: Nodo, nombre: &[u8]) -> Result<Desenlace, ErrorArchivos> {
        let (s, dir) = self.preparar_nombre(directorio, nombre)?;
        let (ubic, t) = self.buscar_entrada(s, dir, nombre)?.ok_or(ErrorArchivos::NoExiste)?;
        if t != tipo_entrada::DIRECTORIO {
            return Err(ErrorArchivos::NoEsDirectorio);
        }
        if ubic.tipo == tipo::RAIZ {
            let hijo = ubic.objeto;
            if !self.subvol_enlazado(s, dir, hijo)? {
                // Directorio vacío en lugar de un subvolumen: solo el nombre.
                return self.operacion(&mut |v| {
                    v.empezar()?;
                    v.quitar_entrada(s, dir, nombre)?;
                    v.sumar_subdirs(s, dir, -1);
                    let virtual_ = v.vacio_virtual(s, dir, hijo);
                    Ok(Desenlace { nodo: v.nodo_de(virtual_, objeto::DIR_SUBVOL_VACIO)?, enlaces_restantes: 0 })
                });
            }
            self.comprobar_subvol_quitable(hijo, false)?;
            return self.operacion(&mut |v| {
                v.empezar()?;
                v.desligar_subvolumen(s, dir, nombre, hijo)?;
                let d = v.raices.get(&hijo).map(|r| r.dir_raiz()).unwrap_or(DIR_SUBVOL);
                Ok(Desenlace { nodo: v.nodo_de(hijo, d)?, enlaces_restantes: 0 })
            });
        }
        let ino = ubic.objeto;
        if !self.directorio_vacio(s, ino)? {
            return Err(ErrorArchivos::DirectorioNoVacio);
        }
        if (s, ino) == self.raiz_montaje {
            return Err(ErrorArchivos::Ocupado);
        }
        self.operacion(&mut |v| {
            v.empezar()?;
            v.quitar_nombre_de_nodo(s, dir, nombre, ino, true)
        })
    }

    fn renombrar(&mut self, directorio_origen: Nodo, nombre_origen: &[u8], directorio_destino: Nodo, nombre_destino: &[u8]) -> Result<Option<Desenlace>, ErrorArchivos> {
        let (s1, d1) = self.ubicar(directorio_origen)?;
        let (s2, d2) = self.ubicar(directorio_destino)?;
        self.comprobar_escritura()?;
        if d1 == objeto::DIR_SUBVOL_VACIO || d2 == objeto::DIR_SUBVOL_VACIO {
            return Err(ErrorArchivos::NoSoportado);
        }
        self.comprobar_subvol(s1)?;
        self.comprobar_subvol(s2)?;
        comprobar_nombre_btrfs(nombre_origen)?;
        comprobar_nombre_btrfs(nombre_destino)?;
        for (s, d) in [(s1, d1), (s2, d2)] {
            let i = self.leer_inodo(s, d)?;
            if !i.es_directorio() {
                return Err(ErrorArchivos::NoEsDirectorio);
            }
        }
        let (u1, t1) = self.buscar_entrada(s1, d1, nombre_origen)?.ok_or(ErrorArchivos::NoExiste)?;
        if s1 != s2 {
            return Err(ErrorArchivos::CruceDeVolumenes);
        }
        let s = s1;
        let destino = self.buscar_entrada(s, d2, nombre_destino)?;
        let origen_dir = t1 == tipo_entrada::DIRECTORIO;
        if let Some((u2, t2)) = destino {
            if u2 == u1 {
                return Ok(None);
            }
            let destino_dir = t2 == tipo_entrada::DIRECTORIO;
            if origen_dir && !destino_dir {
                return Err(ErrorArchivos::NoEsDirectorio);
            }
            if !origen_dir && destino_dir {
                return Err(ErrorArchivos::EsDirectorio);
            }
            if destino_dir {
                if u2.tipo == tipo::RAIZ {
                    return Err(ErrorArchivos::Ocupado);
                }
                if !self.directorio_vacio(s, u2.objeto)? {
                    return Err(ErrorArchivos::DirectorioNoVacio);
                }
            }
        }
        if origen_dir && u1.tipo == tipo::INODO && d1 != d2 {
            // No se mete un directorio dentro de sí mismo.
            let mut actual = d2;
            let tope = self.raices.get(&s).map(|r| r.dir_raiz()).unwrap_or(DIR_SUBVOL);
            let mut pasos = 0;
            loop {
                if actual == u1.objeto {
                    return Err(ErrorArchivos::ArgumentoInvalido);
                }
                if actual == tope || pasos > 4096 {
                    break;
                }
                let p = self.padre_de(s, actual)?;
                let (ps, pi) = self.de_nodo(p)?;
                if ps != s || pi == actual {
                    break;
                }
                actual = pi;
                pasos += 1;
            }
        }
        self.operacion(&mut |v| {
            v.empezar()?;
            v.reservar_cuota(s, v.nodo as u64)?;
            let mut reemplazado = None;
            if let Some((u2, t2)) = destino {
                let es_dir = t2 == tipo_entrada::DIRECTORIO;
                reemplazado = Some(v.quitar_nombre_de_nodo(s, d2, nombre_destino, u2.objeto, es_dir)?);
            }
            v.quitar_entrada(s, d1, nombre_origen)?;
            let indice = v.nuevo_indice(s, d2)?;
            if u1.tipo == tipo::INODO {
                v.quitar_ref_nodo(s, u1.objeto, d1, nombre_origen)?;
                v.agregar_ref_nodo(s, u1.objeto, d2, indice, nombre_destino)?;
                let mut i = v.leer_inodo(s, u1.objeto)?;
                v.marcar_cambio(&mut i, false);
                v.guardar_inodo(s, u1.objeto, &i)?;
            } else {
                v.mover_ref_subvolumen(s, u1.objeto, d2, indice, nombre_destino)?;
            }
            v.agregar_entrada(s, d2, nombre_destino, u1, t1, indice)?;
            if origen_dir && d1 != d2 {
                v.sumar_subdirs(s, d1, -1);
                v.sumar_subdirs(s, d2, 1);
            }
            Ok(reemplazado)
        })
    }

    fn liberar(&mut self, nodo: Nodo) -> Result<(), ErrorArchivos> {
        let (s, ino) = self.de_nodo(nodo)?;
        if ino == objeto::DIR_SUBVOL_VACIO {
            return Ok(());
        }
        self.comprobar_escritura()?;
        if self.subvols_borrados.contains(&s) {
            let d = self.raices.get(&s).map(|r| r.dir_raiz()).unwrap_or(DIR_SUBVOL);
            if ino == d {
                return self.operacion(&mut |v| v.soltar_subvolumen(s));
            }
        }
        if !self.cargar_raiz(s)? {
            return Err(ErrorArchivos::NodoInvalido);
        }
        let i = self.leer_inodo(s, ino)?;
        if i.enlaces > 0 {
            return Err(ErrorArchivos::ArgumentoInvalido);
        }
        if self.item(s, Self::clave_huerfano(ino))?.is_none() {
            return Err(ErrorArchivos::NodoInvalido);
        }
        self.operacion(&mut |v| v.liberar_nodo(s, ino))
    }

    fn listar_extendidos(&mut self, nodo: Nodo, entrega: &mut dyn FnMut(&[u8])) -> Result<(), ErrorArchivos> {
        for nombre in self.atributos_extendidos(nodo)? {
            entrega(&nombre);
        }
        Ok(())
    }

    fn leer_extendido(&mut self, nodo: Nodo, nombre: &[u8], destino: &mut [u8]) -> Result<Option<usize>, ErrorArchivos> {
        Ok(self.leer_atributo_extendido(nodo, nombre)?.map(|v| {
            let cabe = v.len().min(destino.len());
            destino[..cabe].copy_from_slice(&v[..cabe]);
            v.len()
        }))
    }

    fn fijar_extendido(&mut self, nodo: Nodo, nombre: &[u8], valor: Option<&[u8]>) -> Result<(), ErrorArchivos> {
        match valor {
            Some(v) => self.poner_atributo_extendido(nodo, nombre, v),
            None => match self.quitar_atributo_extendido(nodo, nombre)? {
                true => Ok(()),
                false => Err(ErrorArchivos::NoExiste),
            },
        }
    }
}
