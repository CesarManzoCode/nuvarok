//! Datos en línea (`inline_data`): archivos y directorios chicos que viven
//! dentro del propio nodo.
//!
//! # Dónde están
//!
//! - **Archivo**: los primeros 60 bytes en `i_block`; si no caben, el resto
//!   en el valor del atributo `system.data`, que tiene que quedar dentro del
//!   nodo (nunca en un bloque aparte). `i_size` es el largo total.
//! - **Directorio**: los primeros 4 bytes de `i_block` son el nodo padre; los
//!   56 siguientes son la primera área de entradas y el valor de `system.data`
//!   es la segunda. Cada área es una cadena de entradas comunes que termina
//!   justo donde termina el área. `i_size` es 60 más el largo de la segunda.
//!
//! # Cuánto cabe
//!
//! Lo que sobra dentro del nodo después de los campos extra y de los demás
//! atributos que ya viven ahí (`capacidad_en_linea`). Un nodo de 256 bytes con
//! 32 de campos extra guarda hasta unos 128 bytes.
//!
//! # Crecer
//!
//! Escribir, truncar o agregar entradas dentro de la capacidad se queda en
//! línea. Cuando ya no cabe, el contenido pasa a bloques de una vez
//! (`expandir_*`). Las posiciones de lectura de un directorio se mantienen
//! al expandir: un directorio en línea se lee como si fuera su bloque 0
//! (`.` en 0, `..` en 12, las áreas desde 24) y al expandir cada entrada
//! queda exactamente en ese mismo desplazamiento del bloque.

use alloc::vec;
use alloc::vec::Vec;

use comun::archivos::ErrorArchivos;
use comun::bloques::AparatoBloques;

use crate::atributos::{largo_entrada_attr, largo_valor, Atributo};
use crate::directorio::{ent_en, poner_ent, rec_len_escribir};
use crate::formato::*;
use crate::volumen::{R, Volumen};

/// Dónde empieza la primera área de entradas de un directorio en línea, en
/// el bloque virtual: después de `.` y `..` (12 bytes cada una).
pub(crate) const INICIO_AREAS_VIRTUAL: usize = 24;
/// Largo de la primera área de un directorio en línea.
const AREA_UNO: usize = ino::LARGO_BLOQUE - 4;

impl<B: AparatoBloques> Volumen<B> {
    /// Si un nodo nuevo de este tipo puede nacer en línea.
    pub(crate) fn puede_nacer_en_linea(&self, ino: &Inodo) -> bool {
        self.r.datos_en_linea && self.atr_area_nodo(ino).is_some_and(|(a, z)| z - a >= 4 + 20 + 4)
    }

    /// Cuántos bytes de contenido caben hoy en línea en este nodo.
    pub(crate) fn capacidad_en_linea(&mut self, ino: &Inodo) -> R<usize> {
        let (ini, fin) = match self.atr_area_nodo(ino) {
            Some(x) => x,
            None => return Ok(0),
        };
        let cabida = fin - ini - 4;
        let otros = self.atr_leer_en_nodo(ino)?;
        let mut usado = 4usize;
        for a in otros.iter().filter(|a| !(a.indice == 7 && a.nombre == b"data")) {
            usado += largo_entrada_attr(a.nombre.len()) + if a.nodo_valor == 0 { largo_valor(a.valor.len()) } else { 0 };
        }
        let libre = cabida.saturating_sub(usado + largo_entrada_attr(4));
        Ok(ino::LARGO_BLOQUE + (libre & !3))
    }

    /// Deja `resto` como valor del atributo `system.data` del nodo (el atributo
    /// existe siempre mientras el nodo esté en línea, aunque esté vacío).
    pub(crate) fn datos_en_linea_guardar(&mut self, ino: &mut Inodo, resto: &[u8]) -> R<()> {
        let mut todos = self.atr_leer_todos(ino)?;
        todos.retain(|a| !(a.indice == 7 && a.nombre == b"data"));
        todos.push(Atributo { indice: 7, nombre: b"data".to_vec(), valor: resto.to_vec(), nodo_valor: 0 });
        self.atr_guardar(ino, &todos)
    }

    /// Guarda todo el contenido de un archivo en línea (`c.len()` es el
    /// tamaño nuevo) y lo ajusta en el nodo.
    pub(crate) fn guardar_contenido_en_linea(&mut self, ino: &mut Inodo, c: &[u8]) -> R<()> {
        let primeros = c.len().min(ino::LARGO_BLOQUE);
        {
            let b = ino.bloque_mut();
            for x in b.iter_mut() {
                *x = 0;
            }
            b[..primeros].copy_from_slice(&c[..primeros]);
        }
        let resto: &[u8] = if c.len() > ino::LARGO_BLOQUE { &c[ino::LARGO_BLOQUE..] } else { &[] };
        self.datos_en_linea_guardar(ino, resto)?;
        ino.poner_tamano(c.len() as u64);
        Ok(())
    }

    /// Escribe en un archivo en línea si cabe. Devuelve `false` si no cabe
    /// (hay que expandirlo).
    pub(crate) fn escribir_en_linea(&mut self, ino: &mut Inodo, pos: u64, datos: &[u8]) -> R<bool> {
        let cap = self.capacidad_en_linea(ino)? as u64;
        let fin = match pos.checked_add(datos.len() as u64) {
            Some(f) => f,
            None => return Ok(false),
        };
        if fin > cap {
            return Ok(false);
        }
        let mut c = self.contenido_en_linea(ino)?;
        if (c.len() as u64) < fin {
            c.resize(fin as usize, 0);
        }
        c[pos as usize..fin as usize].copy_from_slice(datos);
        self.guardar_contenido_en_linea(ino, &c)?;
        Ok(true)
    }

    /// Cambia el tamaño de un archivo en línea si el nuevo cabe. Devuelve
    /// `false` si no cabe (hay que expandirlo).
    pub(crate) fn truncar_en_linea(&mut self, ino: &mut Inodo, nuevo: u64) -> R<bool> {
        let cap = self.capacidad_en_linea(ino)? as u64;
        if nuevo > cap {
            return Ok(false);
        }
        let mut c = self.contenido_en_linea(ino)?;
        c.resize(nuevo as usize, 0);
        self.guardar_contenido_en_linea(ino, &c)?;
        Ok(true)
    }

    /// Deja un nodo recién creado como archivo en línea, vacío.
    pub(crate) fn iniciar_archivo_en_linea(&mut self, ino: &mut Inodo) -> R<()> {
        ino.poner_banderas(ino.banderas() | FLAG_DATOS_EN_LINEA);
        for x in ino.bloque_mut().iter_mut() {
            *x = 0;
        }
        self.datos_en_linea_guardar(ino, &[])?;
        ino.poner_tamano(0);
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Directorios en línea
    // -----------------------------------------------------------------------

    /// Comprueba que un área sea una cadena de entradas que termina donde ella.
    fn validar_area(&mut self, dir: &Inodo, a: &[u8]) -> R<()> {
        let mut off = 0;
        while off < a.len() {
            match ent_en(a, off, a.len(), self.tb) {
                Some(e) => off += e.rec,
                None => {
                    return Err(self.dano("entrada de directorio en línea inválida", dir.num as u64, a.len() as u64, off as u64));
                }
            }
        }
        Ok(())
    }

    /// Las dos áreas de un directorio en línea y su padre.
    pub(crate) fn dir_areas(&mut self, dir: &Inodo) -> R<(u32, Vec<u8>, Vec<u8>)> {
        let (padre, mut areas) = self.en_linea_areas(dir)?;
        let dos = if areas.len() > 1 { areas.remove(1) } else { Vec::new() };
        let uno = areas.remove(0);
        self.validar_area(dir, &uno)?;
        self.validar_area(dir, &dos)?;
        Ok((padre, uno, dos))
    }

    /// Guarda las dos áreas de un directorio en línea y su padre.
    pub(crate) fn dir_guardar_areas(&mut self, dir: &mut Inodo, padre: u32, uno: &[u8], dos: &[u8]) -> R<()> {
        debug_assert_eq!(uno.len(), AREA_UNO);
        {
            let b = dir.bloque_mut();
            e32(b, 0, padre);
            b[4..ino::LARGO_BLOQUE].copy_from_slice(uno);
        }
        self.datos_en_linea_guardar(dir, dos)?;
        dir.poner_tamano((ino::LARGO_BLOQUE + dos.len()) as u64);
        Ok(())
    }

    /// Un directorio nuevo en línea: sin entradas.
    pub(crate) fn dir_iniciar_en_linea(&mut self, dir: &mut Inodo, padre: u32) -> R<()> {
        let mut uno = vec![0u8; AREA_UNO];
        e16(&mut uno, 4, rec_len_escribir(AREA_UNO, self.tb));
        self.dir_guardar_areas(dir, padre, &uno, &[])
    }

    /// El directorio en línea visto como su bloque 0: `.`, `..`, las dos áreas
    /// y una entrada libre hasta el final. Cada entrada queda en el
    /// desplazamiento que tendrá cuando el directorio se expanda.
    pub(crate) fn dir_bloque_virtual(&mut self, dir: &Inodo) -> R<Vec<u8>> {
        let (padre, uno, dos) = self.dir_areas(dir)?;
        let lim = self.limite_hoja();
        let mut d = vec![0u8; self.tb];
        poner_ent(&mut d, 0, dir.num, 12, b".", FT_DIRECTORIO, self.tb);
        poner_ent(&mut d, 12, padre, 12, b"..", FT_DIRECTORIO, self.tb);
        let mut off = INICIO_AREAS_VIRTUAL;
        d[off..off + uno.len()].copy_from_slice(&uno);
        off += uno.len();
        d[off..off + dos.len()].copy_from_slice(&dos);
        off += dos.len();
        if off + 12 > lim {
            return Err(self.dano("directorio en línea más grande que un bloque", dir.num as u64, lim as u64, off as u64));
        }
        e16(&mut d, off + 4, rec_len_escribir(lim - off, self.tb));
        Ok(d)
    }

    /// Agrega una entrada a un directorio en línea. `false` si no cabe.
    pub(crate) fn dir_agregar_en_linea(&mut self, dir: &mut Inodo, nombre: &[u8], ino_n: u32, ft: u8) -> R<bool> {
        let (padre, mut uno, mut dos) = self.dir_areas(dir)?;
        let n1 = uno.len();
        if self.colocar_en_lim(dir.num as u64, &mut uno, n1, nombre, ino_n, ft)? {
            self.dir_guardar_areas(dir, padre, &uno, &dos)?;
            return Ok(true);
        }
        let n2 = dos.len();
        if n2 > 0 && self.colocar_en_lim(dir.num as u64, &mut dos, n2, nombre, ino_n, ft)? {
            self.dir_guardar_areas(dir, padre, &uno, &dos)?;
            return Ok(true);
        }
        // Agrandar la segunda área con una entrada nueva al final.
        let necesario = largo_entrada(nombre.len());
        let cap = self.capacidad_en_linea(dir)?;
        if ino::LARGO_BLOQUE + n2 + necesario > cap {
            return Ok(false);
        }
        let mut nueva = vec![0u8; necesario];
        poner_ent(&mut nueva, 0, ino_n, necesario, nombre, ft, self.tb);
        dos.extend_from_slice(&nueva);
        self.dir_guardar_areas(dir, padre, &uno, &dos)?;
        Ok(true)
    }

    /// Dónde está `nombre` en las áreas: (área, desplazamiento, anterior).
    fn dir_buscar_en_areas(&mut self, areas: [&[u8]; 2], nombre: &[u8]) -> Option<(usize, usize, Option<usize>)> {
        for (k, a) in areas.iter().enumerate() {
            let mut ant: Option<usize> = None;
            let mut off = 0;
            while off < a.len() {
                let e = ent_en(a, off, a.len(), self.tb)?;
                if e.ino != 0 && e.nlen == nombre.len() && e.nombre(a) == nombre {
                    return Some((k, off, ant));
                }
                ant = Some(off);
                off += e.rec;
            }
        }
        None
    }

    /// Quita una entrada de un directorio en línea; devuelve nodo y tipo.
    pub(crate) fn dir_quitar_en_linea(&mut self, dir: &mut Inodo, nombre: &[u8]) -> R<(u32, u8)> {
        let (padre, mut uno, mut dos) = self.dir_areas(dir)?;
        let (k, off, ant) = match self.dir_buscar_en_areas([&uno, &dos], nombre) {
            Some(x) => x,
            None => return Err(ErrorArchivos::NoExiste),
        };
        let tb = self.tb;
        let area = if k == 0 { &mut uno } else { &mut dos };
        let e = ent_en(area, off, area.len(), tb).ok_or(ErrorArchivos::NoExiste)?;
        let (ino_n, ft) = (e.ino, e.ft);
        match ant {
            Some(a) => {
                let pa = ent_en(area, a, area.len(), tb).ok_or(ErrorArchivos::NoExiste)?;
                e16(area, a + 4, rec_len_escribir(pa.rec + e.rec, tb));
                for x in &mut area[e.off..e.off + e.rec] {
                    *x = 0;
                }
            }
            None => {
                e32(area, e.off, 0);
                area[e.off + 6] = 0;
                area[e.off + 7] = 0;
            }
        }
        self.dir_guardar_areas(dir, padre, &uno, &dos)?;
        Ok((ino_n, ft))
    }

    /// Cambia a qué nodo apunta una entrada de un directorio en línea.
    pub(crate) fn dir_reemplazar_en_linea(&mut self, dir: &mut Inodo, nombre: &[u8], ino_n: u32, ft: u8) -> R<()> {
        let (padre, mut uno, mut dos) = self.dir_areas(dir)?;
        let (k, off, _) = match self.dir_buscar_en_areas([&uno, &dos], nombre) {
            Some(x) => x,
            None => return Err(ErrorArchivos::NoExiste),
        };
        let area = if k == 0 { &mut uno } else { &mut dos };
        e32(area, off, ino_n);
        area[off + 7] = ft;
        self.dir_guardar_areas(dir, padre, &uno, &dos)
    }
}
