//! Directorios: bloques de entradas, búsqueda, inserción, borrado y lectura
//! en orden. El índice por hash (htree) está en `indice.rs`; aquí está todo lo
//! que sirve tanto a los directorios lineales como a las hojas del índice.
//!
//! # Bloques
//!
//! Un bloque de directorio es una cadena de entradas `(nodo u32, rec_len u16,
//! largo del nombre u8, tipo u8, nombre)`; `rec_len` lleva a la siguiente y las
//! entradas libres tienen nodo cero. Con `metadata_csum` los últimos 12 bytes de
//! cada hoja son una entrada falsa («cola») con la suma del bloque. En un
//! directorio con índice, el bloque 0 es la raíz del índice (las entradas `.` y
//! `..` y, dentro del hueco de `..`, la información del índice) y los demás son
//! hojas o nodos internos del índice; un nodo interno se ve desde el formato
//! lineal como una sola entrada libre del tamaño del bloque.
//!
//! # Posiciones de lectura
//!
//! - Directorio lineal: `(bloque << 32) | desplazamiento` de la entrada. Al
//!   seguir, se toman las entradas cuyo desplazamiento es mayor o igual: borrar
//!   (que funde la entrada con la anterior) o agregar no desordena nada.
//! - Directorio con índice: `.` es 0, `..` es 1, y las demás 2 + `(hash << 32) |
//!   hash menor` de la entrada. Una división de hoja mueve entradas de bloque
//!   pero no cambia su hash, así que la posición sigue valiendo (es el mismo
//!   criterio que usa Linux).
//! - Directorio en línea: se lee como su futuro bloque 0 (ver `enlinea.rs`):
//!   las mismas posiciones `(0 << 32) | desplazamiento` que tendrá después de
//!   expandirse a un bloque, así que una lectura en curso sigue valiendo.

use alloc::vec;
use alloc::vec::Vec;

use comun::archivos::{EntradaDirectorio, ErrorArchivos, LecturaDirectorio, TipoNodo};
use comun::bloques::AparatoBloques;

use crate::crc::crc32c;
use crate::extents::Mapeo;
use crate::formato::*;
use crate::indice::{DX_NODO_CO, DX_RAIZ_CO};
use crate::volumen::{R, Volumen};

/// Una entrada ya interpretada de un bloque.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Ent {
    pub off: usize,
    pub ino: u32,
    pub rec: usize,
    pub nlen: usize,
    pub ft: u8,
}

impl Ent {
    pub fn nombre<'a>(&self, d: &'a [u8]) -> &'a [u8] {
        &d[self.off + 8..self.off + 8 + self.nlen]
    }
}

pub(crate) fn rec_len_leer(raw: u16, tb: usize) -> usize {
    let r = raw as usize;
    if tb < 65536 {
        r
    } else if r == 65535 || r == 0 {
        tb
    } else {
        (r & 65532) | ((r & 3) << 16)
    }
}

pub(crate) fn rec_len_escribir(len: usize, tb: usize) -> u16 {
    if tb < 65536 {
        len as u16
    } else if len == tb {
        65535
    } else {
        ((len & 65532) | ((len >> 16) & 3)) as u16
    }
}

/// Interpreta la entrada que empieza en `off`; `None` si no es válida.
pub(crate) fn ent_en(d: &[u8], off: usize, limite: usize, tb: usize) -> Option<Ent> {
    if off + 8 > limite || off % 4 != 0 {
        return None;
    }
    let rec = rec_len_leer(l16(d, off + 4), tb);
    let nlen = d[off + 6] as usize;
    if rec < 8 || rec % 4 != 0 || off + rec > limite || 8 + nlen > rec {
        return None;
    }
    Some(Ent { off, ino: l32(d, off), rec, nlen, ft: d[off + 7] })
}

pub(crate) fn poner_ent(d: &mut [u8], off: usize, ino: u32, rec: usize, nombre: &[u8], ft: u8, tb: usize) {
    e32(d, off, ino);
    e16(d, off + 4, rec_len_escribir(rec, tb));
    d[off + 6] = nombre.len() as u8;
    d[off + 7] = ft;
    d[off + 8..off + 8 + nombre.len()].copy_from_slice(nombre);
}

/// Busca `nombre` entre las entradas vivas de un bloque: la entrada y el
/// desplazamiento de la anterior. El error es el desplazamiento de una entrada
/// que no es válida.
pub(crate) fn buscar_en_bloque(d: &[u8], limite: usize, tb: usize, nombre: &[u8]) -> Result<Option<(Ent, Option<usize>)>, usize> {
    let mut ant: Option<usize> = None;
    let mut off = 0;
    while off < limite {
        let e = ent_en(d, off, limite, tb).ok_or(off)?;
        if e.ino != 0 && e.nlen == nombre.len() && e.nombre(d) == nombre {
            return Ok(Some((e, ant)));
        }
        ant = Some(off);
        off += e.rec;
    }
    Ok(None)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ClaseBloque {
    Hoja,
    /// Nodo interno del índice.
    Nodo,
    /// Raíz del índice (bloque 0 de un directorio con índice).
    Raiz,
}

/// Dónde está una entrada.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Ubic {
    pub lb: u64,
    pub pb: u64,
    pub off: usize,
    pub ant: Option<usize>,
    pub ino: u32,
    pub ft: u8,
}

/// Una entrada de un directorio en línea.
#[derive(Clone, Debug)]
pub(crate) struct EntLinea {
    pub ino: u32,
    pub ft: u8,
    pub nombre: Vec<u8>,
}

impl<B: AparatoBloques> Volumen<B> {
    /// Hasta dónde llegan las entradas de una hoja.
    pub(crate) fn limite_hoja(&self) -> usize {
        if self.r.csum { self.tb - 12 } else { self.tb }
    }

    pub(crate) fn ft_de(&self, tipo: TipoNodo) -> u8 {
        if self.r.tipo_entrada { ft_desde_tipo(tipo) } else { FT_DESCONOCIDO }
    }

    pub(crate) fn dir_bloques(&self, dir: &Inodo) -> u64 {
        dir.tamano(self.r.dir_grande) / self.tb as u64
    }

    pub(crate) fn dir_pb(&mut self, dir: &Inodo, lb: u64) -> R<u64> {
        match self.mapear(dir, lb, 1)? {
            Mapeo::Mapeado { fisico, .. } => Ok(fisico),
            Mapeo::Hueco { .. } => Err(self.dano("directorio con un hueco", dir.num as u64, lb, 0)),
        }
    }

    fn csum_hoja(&self, dir: &Inodo, d: &[u8]) -> u32 {
        let s = self.semilla_inodo(dir.num, dir.generacion());
        crc32c(s, &d[..self.tb - 12])
    }

    fn tiene_cola(&self, d: &[u8]) -> bool {
        let o = self.tb - 12;
        l32(d, o) == 0 && rec_len_leer(l16(d, o + 4), self.tb) == 12 && d[o + 6] == 0 && d[o + 7] == FT_COLA_CSUM
    }

    /// Lee el bloque `lb` de un directorio, lo clasifica y, si es una hoja con
    /// suma, la comprueba.
    pub(crate) fn dir_leer(&mut self, dir: &Inodo, lb: u64) -> R<(u64, Vec<u8>, ClaseBloque)> {
        let (pb, clase) = self.dir_traer(dir, lb)?;
        Ok((pb, self.ver(pb).to_vec(), clase))
    }

    /// Como `dir_leer`, sin copiar el bloque: queda en memoria para `ver`. Si
    /// hay que ir al aparato, vienen con él los que le siguen en el directorio
    /// y en el medio.
    pub(crate) fn dir_traer(&mut self, dir: &Inodo, lb: u64) -> R<(u64, ClaseBloque)> {
        let pb = self.dir_pb(dir, lb)?;
        self.validar_rango(pb, 1, "bloque de directorio fuera del volumen o sobre el sistema")?;
        let mut seguidos = 1;
        if !self.en_memoria(pb) {
            let max = self.dir_bloques(dir).saturating_sub(lb).min(self.adelanto());
            if max > 1
                && let Ok(Mapeo::Mapeado { cantidad, .. }) = self.mapear(dir, lb, max)
            {
                seguidos = cantidad;
            }
        }
        self.traer_seguidos(pb, seguidos)?;
        let d = self.ver(pb);
        let clase = if lb == 0 && dir.tiene_bandera(FLAG_INDICE) {
            ClaseBloque::Raiz
        } else if l32(d, 0) == 0 && rec_len_leer(l16(d, 4), self.tb) == self.tb {
            ClaseBloque::Nodo
        } else {
            ClaseBloque::Hoja
        };
        if clase == ClaseBloque::Hoja && self.r.csum {
            let (con_cola, marca, h) = (self.tiene_cola(d), d[self.tb - 5], l32(d, self.tb - 4));
            if !con_cola {
                return Err(self.dano("bloque de directorio sin la cola de la suma", pb, FT_COLA_CSUM as u64, marca as u64));
            }
            let s = self.semilla_inodo(dir.num, dir.generacion());
            let c = self.crc_meta(pb, s, self.tb - 12);
            if c != h {
                return Err(self.dano("suma del bloque de directorio", pb, c as u64, h as u64));
            }
        }
        Ok((pb, clase))
    }

    /// Escribe un bloque de directorio en la transacción, con su suma.
    pub(crate) fn dir_guardar(&mut self, dir: &Inodo, pb: u64, mut d: Vec<u8>, clase: ClaseBloque) {
        match clase {
            ClaseBloque::Hoja if self.r.csum => {
                let o = self.tb - 12;
                e32(&mut d, o, 0);
                e16(&mut d, o + 4, rec_len_escribir(12, self.tb));
                d[o + 6] = 0;
                d[o + 7] = FT_COLA_CSUM;
                let c = self.csum_hoja(dir, &d);
                e32(&mut d, self.tb - 4, c);
            }
            ClaseBloque::Raiz => self.dx_poner_csum(dir, &mut d, DX_RAIZ_CO),
            ClaseBloque::Nodo => self.dx_poner_csum(dir, &mut d, DX_NODO_CO),
            ClaseBloque::Hoja => {}
        }
        self.poner_meta(pb, d);
    }

    /// Una hoja vacía: una sola entrada libre que cubre todo.
    pub(crate) fn hoja_vacia(&self) -> Vec<u8> {
        let mut d = vec![0u8; self.tb];
        let lim = self.limite_hoja();
        e16(&mut d, 4, rec_len_escribir(lim, self.tb));
        d
    }

    /// Agrega un bloque al final del directorio y devuelve su número lógico y
    /// su bloque físico.
    pub(crate) fn dir_agregar_bloque(&mut self, dir: &mut Inodo) -> R<(u64, u64)> {
        let lb = self.dir_bloques(dir);
        let (pb, _) = self.asignar_rango(dir, lb, 1)?;
        dir.poner_tamano((lb + 1) * self.tb as u64);
        Ok((lb, pb))
    }

    // -----------------------------------------------------------------------
    // Entradas de un bloque
    // -----------------------------------------------------------------------

    pub(crate) fn entradas_de(&mut self, pb: u64, d: &[u8], limite: usize) -> R<Vec<Ent>> {
        let mut v = Vec::new();
        let mut off = 0;
        while off < limite {
            match ent_en(d, off, limite, self.tb) {
                Some(e) => {
                    off += e.rec;
                    v.push(e);
                }
                None => {
                    return Err(self.dano_texto(
                        "entrada de directorio inválida",
                        pb,
                        alloc::format!("en el bloque {} desplazamiento {}: largo de entrada {}, límite {}", pb, off, rec_len_leer(l16(d, off + 4), self.tb), limite),
                    ));
                }
            }
        }
        Ok(v)
    }

    /// Intenta poner una entrada nueva en un bloque; devuelve si cupo.
    pub(crate) fn colocar_en(&mut self, pb: u64, d: &mut [u8], nombre: &[u8], ino: u32, ft: u8) -> R<bool> {
        let lim = self.limite_hoja();
        self.colocar_en_lim(pb, d, lim, nombre, ino, ft)
    }

    /// Como `colocar_en`, sobre una cadena de entradas que llega hasta `lim`.
    pub(crate) fn colocar_en_lim(&mut self, pb: u64, d: &mut [u8], lim: usize, nombre: &[u8], ino: u32, ft: u8) -> R<bool> {
        let necesario = largo_entrada(nombre.len());
        for e in self.entradas_de(pb, d, lim)? {
            if e.ino == 0 {
                if e.rec >= necesario {
                    if e.rec - necesario >= 12 {
                        poner_ent(d, e.off, ino, necesario, nombre, ft, self.tb);
                        let resto = e.off + necesario;
                        e32(d, resto, 0);
                        e16(d, resto + 4, rec_len_escribir(e.rec - necesario, self.tb));
                        d[resto + 6] = 0;
                        d[resto + 7] = 0;
                    } else {
                        poner_ent(d, e.off, ino, e.rec, nombre, ft, self.tb);
                    }
                    return Ok(true);
                }
            } else {
                let propio = largo_entrada(e.nlen);
                if e.rec >= propio + necesario {
                    let nuevo_off = e.off + propio;
                    e16(d, e.off + 4, rec_len_escribir(propio, self.tb));
                    poner_ent(d, nuevo_off, ino, e.rec - propio, nombre, ft, self.tb);
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    // -----------------------------------------------------------------------
    // Directorios en línea
    // -----------------------------------------------------------------------

    pub(crate) fn en_linea_areas(&mut self, dir: &Inodo) -> R<(u32, Vec<Vec<u8>>)> {
        let padre = l32(dir.bloque(), 0);
        let mut areas = vec![dir.bloque()[4..ino::LARGO_BLOQUE].to_vec()];
        let tam = dir.tamano(false) as usize;
        if tam > ino::LARGO_BLOQUE {
            let atrs = self.atr_leer_en_nodo(dir)?;
            match atrs.into_iter().find(|a| a.indice == 7 && a.nombre == b"data") {
                Some(a) => areas.push(a.valor),
                None => return Err(self.dano("directorio en línea sin su atributo", dir.num as u64, 0, 0)),
            }
        }
        Ok((padre, areas))
    }

    /// Las entradas vivas de un directorio en línea, sin `.` ni `..`.
    pub(crate) fn dir_en_linea_entradas(&mut self, dir: &Inodo) -> R<(u32, Vec<EntLinea>)> {
        let (padre, areas) = self.en_linea_areas(dir)?;
        let mut v = Vec::new();
        for a in &areas {
            let mut off = 0;
            while off < a.len() {
                let e = match ent_en(a, off, a.len(), self.tb) {
                    Some(e) => e,
                    None => return Err(self.dano("entrada de directorio en línea inválida", dir.num as u64, a.len() as u64, off as u64)),
                };
                if e.ino != 0 {
                    v.push(EntLinea { ino: e.ino, ft: e.ft, nombre: e.nombre(a).to_vec() });
                }
                off += e.rec;
            }
        }
        Ok((padre, v))
    }

    /// Pasa un directorio en línea a un bloque normal. Cada entrada queda en
    /// el mismo desplazamiento de su bloque 0 que tenía en el bloque virtual,
    /// así que las posiciones de lectura siguen valiendo.
    pub(crate) fn expandir_directorio_en_linea(&mut self, dir: &mut Inodo) -> R<()> {
        let d = self.dir_bloque_virtual(dir)?;
        self.salir_de_en_linea(dir)?;
        dir.poner_tamano(0);
        let (_lb, pb) = self.dir_agregar_bloque(dir)?;
        self.dir_guardar(dir, pb, d, ClaseBloque::Hoja);
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Búsqueda
    // -----------------------------------------------------------------------

    /// Busca por recorrido de todos los bloques.
    pub(crate) fn dir_localizar_lineal(&mut self, dir: &Inodo, nombre: &[u8]) -> R<Option<Ubic>> {
        let nb = self.dir_bloques(dir);
        for lb in 0..nb {
            let (pb, clase) = self.dir_traer(dir, lb)?;
            if clase == ClaseBloque::Nodo {
                continue;
            }
            let lim = if clase == ClaseBloque::Raiz { self.tb } else { self.limite_hoja() };
            match buscar_en_bloque(self.ver(pb), lim, self.tb, nombre) {
                Ok(Some((e, ant))) => return Ok(Some(Ubic { lb, pb, off: e.off, ant, ino: e.ino, ft: e.ft })),
                Ok(None) => {}
                Err(off) => {
                    return Err(self.dano_texto(
                        "entrada de directorio inválida",
                        pb,
                        alloc::format!("en el bloque {} desplazamiento {}", pb, off),
                    ));
                }
            }
        }
        Ok(None)
    }

    /// Dónde está la entrada `nombre` (no `.` ni `..`); usa el índice si hay.
    pub(crate) fn dir_localizar(&mut self, dir: &Inodo, nombre: &[u8]) -> R<Option<Ubic>> {
        if dir.tiene_bandera(FLAG_INDICE) && self.r.indice_dir {
            self.dx_localizar(dir, nombre)
        } else {
            self.dir_localizar_lineal(dir, nombre)
        }
    }

    /// El padre de un directorio (su entrada `..`).
    pub(crate) fn dir_padre(&mut self, dir: &Inodo) -> R<u32> {
        if self.es_en_linea(dir) {
            return Ok(l32(dir.bloque(), 0));
        }
        let (pb, d, _) = self.dir_leer(dir, 0)?;
        let primera = ent_en(&d, 0, self.tb, self.tb);
        let segunda = primera.and_then(|e| ent_en(&d, e.rec, self.tb, self.tb));
        match (primera, segunda) {
            (Some(a), Some(b)) if a.nlen == 1 && a.nombre(&d) == b"." && b.nlen == 2 && b.nombre(&d) == b".." => Ok(b.ino),
            _ => Err(self.dano("el directorio no empieza con «.» y «..»", pb, 0, 0)),
        }
    }

    /// Cambia la entrada `..` de un directorio.
    pub(crate) fn dir_poner_padre(&mut self, dir: &mut Inodo, padre: u32) -> R<()> {
        if self.es_en_linea(dir) {
            e32(dir.bloque_mut(), 0, padre);
            return Ok(());
        }
        let (pb, mut d, clase) = self.dir_leer(dir, 0)?;
        let primera = ent_en(&d, 0, self.tb, self.tb);
        let segunda = primera.and_then(|e| ent_en(&d, e.rec, self.tb, self.tb));
        match (primera, segunda) {
            (Some(a), Some(b)) if a.nlen == 1 && b.nlen == 2 && b.nombre(&d) == b".." => {
                e32(&mut d, b.off, padre);
                self.dir_guardar(dir, pb, d, clase);
                Ok(())
            }
            _ => Err(self.dano("el directorio no empieza con «.» y «..»", pb, 0, 0)),
        }
    }

    /// Busca `nombre` (con `.` y `..`) y devuelve nodo y tipo de entrada.
    pub(crate) fn dir_buscar(&mut self, dir: &Inodo, nombre: &[u8]) -> R<Option<(u32, u8)>> {
        if nombre == b"." {
            return Ok(Some((dir.num, FT_DIRECTORIO)));
        }
        if nombre == b".." {
            let p = if dir.num == INODO_RAIZ { INODO_RAIZ } else { self.dir_padre(dir)? };
            return Ok(Some((p, FT_DIRECTORIO)));
        }
        if self.es_en_linea(dir) {
            let (_, v) = self.dir_en_linea_entradas(dir)?;
            return Ok(v.into_iter().find(|e| e.nombre == nombre).map(|e| (e.ino, e.ft)));
        }
        Ok(self.dir_localizar(dir, nombre)?.map(|u| (u.ino, u.ft)))
    }

    /// Si el directorio no tiene nada más que `.` y `..`.
    pub(crate) fn dir_esta_vacio(&mut self, dir: &Inodo) -> R<bool> {
        if self.es_en_linea(dir) {
            let (_, v) = self.dir_en_linea_entradas(dir)?;
            return Ok(v.is_empty());
        }
        let nb = self.dir_bloques(dir);
        for lb in 0..nb {
            let (pb, d, clase) = self.dir_leer(dir, lb)?;
            if clase == ClaseBloque::Nodo {
                continue;
            }
            let lim = if clase == ClaseBloque::Raiz { self.tb } else { self.limite_hoja() };
            let mut off = 0;
            while off < lim {
                let e = match ent_en(&d, off, lim, self.tb) {
                    Some(e) => e,
                    None => return Err(self.dano("entrada de directorio inválida", pb, off as u64, 0)),
                };
                if e.ino != 0 {
                    let n = e.nombre(&d);
                    if n != b"." && n != b".." {
                        return Ok(false);
                    }
                }
                off += e.rec;
            }
        }
        Ok(true)
    }

    // -----------------------------------------------------------------------
    // Modificar
    // -----------------------------------------------------------------------

    /// Agrega la entrada `nombre` → `ino`. El directorio ya está preparado
    /// (no está en línea) y el nombre no existe.
    pub(crate) fn dir_agregar(&mut self, dir: &mut Inodo, nombre: &[u8], ino_n: u32, ft: u8) -> R<()> {
        if self.es_en_linea(dir) {
            if self.dir_agregar_en_linea(dir, nombre, ino_n, ft)? {
                return Ok(());
            }
            self.expandir_directorio_en_linea(dir)?;
        }
        if dir.tiene_bandera(FLAG_INDICE) && self.r.indice_dir {
            return self.dx_insertar(dir, nombre, ino_n, ft);
        }
        let nb = self.dir_bloques(dir);
        for lb in 0..nb {
            let (pb, mut d, clase) = self.dir_leer(dir, lb)?;
            if clase != ClaseBloque::Hoja {
                continue;
            }
            if self.colocar_en(pb, &mut d, nombre, ino_n, ft)? {
                self.dir_guardar(dir, pb, d, ClaseBloque::Hoja);
                return Ok(());
            }
        }
        if self.r.indice_dir && nb == 1 {
            self.dx_indexar(dir)?;
            return self.dx_insertar(dir, nombre, ino_n, ft);
        }
        let (_lb, pb) = self.dir_agregar_bloque(dir)?;
        let mut d = self.hoja_vacia();
        let _ = self.colocar_en(pb, &mut d, nombre, ino_n, ft)?;
        self.dir_guardar(dir, pb, d, ClaseBloque::Hoja);
        Ok(())
    }

    /// Quita la entrada `nombre` y devuelve a qué nodo apuntaba.
    pub(crate) fn dir_quitar(&mut self, dir: &mut Inodo, nombre: &[u8]) -> R<(u32, u8)> {
        if self.es_en_linea(dir) {
            return self.dir_quitar_en_linea(dir, nombre);
        }
        let u = match self.dir_localizar(dir, nombre)? {
            Some(u) => u,
            None => return Err(ErrorArchivos::NoExiste),
        };
        let (pb, mut d, clase) = self.dir_leer(dir, u.lb)?;
        let e = match ent_en(&d, u.off, self.limite_hoja(), self.tb) {
            Some(e) => e,
            None => return Err(self.dano("entrada de directorio inválida", pb, u.off as u64, 0)),
        };
        match u.ant {
            Some(a) => {
                let lim = self.limite_hoja();
                let pa = match ent_en(&d, a, lim, self.tb) {
                    Some(p) => p,
                    None => return Err(self.dano("entrada de directorio inválida", pb, a as u64, 0)),
                };
                e16(&mut d, a + 4, rec_len_escribir(pa.rec + e.rec, self.tb));
                // La entrada vieja queda dentro del hueco: se limpia.
                for x in &mut d[e.off..e.off + e.rec] {
                    *x = 0;
                }
            }
            None => {
                e32(&mut d, e.off, 0);
                d[e.off + 6] = 0;
                d[e.off + 7] = 0;
            }
        }
        let hoja_vacia = clase == ClaseBloque::Hoja
            && dir.tiene_bandera(FLAG_INDICE)
            && self.r.indice_dir
            && !self.entradas_de(pb, &d, self.limite_hoja())?.iter().any(|e| e.ino != 0);
        self.dir_guardar(dir, pb, d, clase);
        if hoja_vacia {
            self.dx_hoja_vaciada(dir)?;
        }
        Ok((u.ino, u.ft))
    }

    /// Cambia a qué apunta la entrada `nombre` (reemplazo atómico de un
    /// nombre por otro nodo).
    pub(crate) fn dir_reemplazar(&mut self, dir: &mut Inodo, nombre: &[u8], ino_n: u32, ft: u8) -> R<()> {
        if self.es_en_linea(dir) {
            return self.dir_reemplazar_en_linea(dir, nombre, ino_n, ft);
        }
        let u = match self.dir_localizar(dir, nombre)? {
            Some(u) => u,
            None => return Err(ErrorArchivos::NoExiste),
        };
        let (_pb, mut d, clase) = self.dir_leer(dir, u.lb)?;
        e32(&mut d, u.off, ino_n);
        d[u.off + 7] = ft;
        self.dir_guardar(dir, u.pb, d, clase);
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Lectura en orden
    // -----------------------------------------------------------------------

    fn tipo_de_entrada(&mut self, ino_n: u32, ft: u8) -> R<TipoNodo> {
        if let Some(t) = tipo_desde_ft(ft) {
            return Ok(t);
        }
        if ino_n == 0 || ino_n > self.g.inodos {
            return Err(self.dano("entrada de directorio con un nodo fuera de rango", ino_n as u64, self.g.inodos as u64, ino_n as u64));
        }
        let n = self.leer_inodo_crudo(ino_n)?;
        match n.tipo() {
            Some(t) => Ok(t),
            None => Err(self.dano("entrada de directorio con un nodo de tipo desconocido", ino_n as u64, 0, n.modo() as u64)),
        }
    }

    /// Entrega las entradas vivas de una hoja a partir de `off_min`. Devuelve la
    /// posición de la que no cupo, si la hubo.
    fn leer_hoja_en_orden(
        &mut self,
        pb: u64,
        d: &[u8],
        lb: u64,
        lim: usize,
        off_min: usize,
        entrega: &mut dyn FnMut(EntradaDirectorio<'_>) -> bool,
        entregadas: &mut u32,
    ) -> R<Option<u64>> {
        let mut off = 0;
        while off < lim {
            let e = match ent_en(d, off, lim, self.tb) {
                Some(e) => e,
                None => return Err(self.dano("entrada de directorio inválida", pb, off as u64, 0)),
            };
            if e.off >= off_min && e.ino != 0 {
                if e.ino > self.g.inodos {
                    return Err(self.dano("entrada de directorio con un nodo fuera de rango", pb, self.g.inodos as u64, e.ino as u64));
                }
                let tipo = self.tipo_de_entrada(e.ino, e.ft)?;
                let nombre = e.nombre(d);
                if !entrega(EntradaDirectorio { nodo: e.ino as u64, tipo, nombre }) {
                    return Ok(Some((lb << 32) | e.off as u64));
                }
                *entregadas += 1;
            }
            off += e.rec;
        }
        Ok(None)
    }

    pub(crate) fn dir_leer_orden(
        &mut self,
        dir: &Inodo,
        posicion: u64,
        entrega: &mut dyn FnMut(EntradaDirectorio<'_>) -> bool,
    ) -> R<LecturaDirectorio> {
        if self.es_en_linea(dir) {
            // Un directorio en línea se lee como su futuro bloque 0.
            let mut entregadas = 0u32;
            if posicion >> 32 != 0 {
                return Ok(LecturaDirectorio { siguiente: 1 << 32, termino: true, entregadas });
            }
            let d = self.dir_bloque_virtual(dir)?;
            let lim = self.limite_hoja();
            if let Some(sig) = self.leer_hoja_en_orden(dir.num as u64, &d, 0, lim, posicion as usize, entrega, &mut entregadas)? {
                return Ok(LecturaDirectorio { siguiente: sig, termino: false, entregadas });
            }
            return Ok(LecturaDirectorio { siguiente: 1 << 32, termino: true, entregadas });
        }
        if dir.tiene_bandera(FLAG_INDICE) && self.r.indice_dir {
            return self.dx_leer_orden(dir, posicion, entrega);
        }
        let nb = self.dir_bloques(dir);
        let mut lb = posicion >> 32;
        let mut off_min = (posicion & 0xFFFF_FFFF) as usize;
        let mut entregadas = 0u32;
        while lb < nb {
            let (pb, d, clase) = self.dir_leer(dir, lb)?;
            if clase != ClaseBloque::Nodo {
                let lim = if clase == ClaseBloque::Raiz { self.tb } else { self.limite_hoja() };
                if let Some(sig) = self.leer_hoja_en_orden(pb, &d, lb, lim, off_min, entrega, &mut entregadas)? {
                    return Ok(LecturaDirectorio { siguiente: sig, termino: false, entregadas });
                }
            }
            lb += 1;
            off_min = 0;
        }
        Ok(LecturaDirectorio { siguiente: nb << 32, termino: true, entregadas })
    }
}
