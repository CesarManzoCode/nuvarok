//! Directorios con índice por hash (htree).
//!
//! El bloque 0 del directorio es la raíz del índice; debajo hay uno o dos
//! niveles de nodos internos (tres con `large_dir`) y al final las hojas, que
//! son bloques de entradas comunes. Cada nodo tiene una lista ordenada de
//! `(hash mínimo, bloque)`: la primera entrada no lleva hash (cubre desde
//! cero) y ese lugar guarda el límite y la cantidad de entradas del nodo.
//!
//! ```text
//! raíz:  [. 12 bytes][.. hasta el final del bloque con:
//!         reservado u32 | versión u8 | largo_info u8 (8) | niveles u8 | banderas u8
//!         límite u16 | cantidad u16 | bloque0 u32 | (hash u32, bloque u32)… | cola]
//! nodo:  [entrada falsa de nodo 0, largo = bloque | límite u16 | cantidad u16 |
//!         bloque0 u32 | (hash, bloque)… | cola]
//! ```
//!
//! Con `metadata_csum`, cada raíz y nodo termina en una cola de 8 bytes
//! (reservado, suma). El bit 0 de un hash del índice dice «continúa»: hay
//! entradas con el mismo hash que la hoja anterior, y la búsqueda sigue en la
//! hoja siguiente.
//!
//! Esta pieza agrega entradas manteniendo el índice: divide la hoja que se
//! llena a la mitad por hash, inserta la hoja nueva en el nodo de arriba y, si
//! ese nodo también está lleno, lo divide o hace crecer la raíz un nivel. Un
//! directorio sin índice que se llena en su primer bloque se convierte en
//! índice, como hace Linux.

use alloc::vec;
use alloc::vec::Vec;

use comun::archivos::{EntradaDirectorio, ErrorArchivos, LecturaDirectorio, TipoNodo};
use comun::bloques::AparatoBloques;

use crate::crc::crc32c;
use crate::directorio::{buscar_en_bloque, ent_en, poner_ent, rec_len_escribir, ClaseBloque, Ent, Ubic};
use crate::formato::*;
use crate::hash;
use crate::volumen::{R, Volumen};

/// Desplazamiento de la cantidad/límite en la raíz y en un nodo interno.
pub(crate) const DX_RAIZ_CO: usize = 32;
pub(crate) const DX_NODO_CO: usize = 8;

fn lim(d: &[u8], co: usize) -> usize {
    l16(d, co) as usize
}
fn cant(d: &[u8], co: usize) -> usize {
    l16(d, co + 2) as usize
}
fn hash_de(d: &[u8], co: usize, i: usize) -> u32 {
    if i == 0 { 0 } else { l32(d, co + 8 * i) }
}
fn bloque_de(d: &[u8], co: usize, i: usize) -> u64 {
    (l32(d, co + 8 * i + 4) & 0x0FFF_FFFF) as u64
}

struct Nivel {
    lb: u64,
    pb: u64,
    d: Vec<u8>,
    co: usize,
    clase: ClaseBloque,
    idx: usize,
}

struct Ruta {
    niveles: Vec<Nivel>,
    version: u8,
    /// Niveles de índice por debajo de la raíz (`indirect_levels`).
    profundidad: u8,
}

impl Ruta {
    fn hoja(&self) -> u64 {
        let n = self.niveles.last().unwrap();
        bloque_de(&n.d, n.co, n.idx)
    }
}

impl<B: AparatoBloques> Volumen<B> {
    fn dx_limite_esperado(&self, co: usize) -> usize {
        (self.tb - co - if self.r.csum { 8 } else { 0 }) / 8
    }

    fn dx_semilla(&self) -> [u32; 4] {
        [
            l32(&self.sb, sb::SEMILLA_HASH),
            l32(&self.sb, sb::SEMILLA_HASH + 4),
            l32(&self.sb, sb::SEMILLA_HASH + 8),
            l32(&self.sb, sb::SEMILLA_HASH + 12),
        ]
    }

    fn dx_hash(&self, version: u8, nombre: &[u8]) -> hash::ResultadoHash {
        let sin_signo = l32(&self.sb, sb::BANDERAS) & BANDERA_HASH_SIN_SIGNO != 0;
        hash::calcular(hash::version_efectiva(version, sin_signo), &self.dx_semilla(), nombre)
    }

    /// Pone la suma de un nodo o raíz del índice.
    pub(crate) fn dx_poner_csum(&self, dir: &Inodo, d: &mut [u8], co: usize) {
        if !self.r.csum {
            return;
        }
        let limite = lim(d, co);
        let n = cant(d, co);
        let cola = co + limite * 8;
        if cola + 8 > self.tb || co + n * 8 > self.tb {
            return;
        }
        let s = self.semilla_inodo(dir.num, dir.generacion());
        let mut c = crc32c(s, &d[..co + n * 8]);
        c = crc32c(c, &d[cola..cola + 4]);
        c = crc32c(c, &[0, 0, 0, 0]);
        e32(d, cola + 4, c);
    }

    fn dx_verificar(&mut self, dir: &Inodo, pb: u64, d: &[u8], co: usize) -> R<()> {
        let esperado = self.dx_limite_esperado(co);
        let limite = lim(d, co);
        let n = cant(d, co);
        if limite != esperado {
            return Err(self.dano("límite de un nodo del índice", pb, esperado as u64, limite as u64));
        }
        if n == 0 || n > limite {
            return Err(self.dano("cantidad de entradas de un nodo del índice", pb, limite as u64, n as u64));
        }
        if self.r.csum {
            let cola = co + limite * 8;
            let s = self.semilla_inodo(dir.num, dir.generacion());
            let mut c = crc32c(s, &d[..co + n * 8]);
            c = crc32c(c, &d[cola..cola + 4]);
            c = crc32c(c, &[0, 0, 0, 0]);
            let h = l32(d, cola + 4);
            if c != h {
                return Err(self.dano("suma de un nodo del índice", pb, c as u64, h as u64));
            }
        }
        Ok(())
    }

    fn dx_max_niveles(&self) -> u8 {
        if self.r.dir_grande { 3 } else { 2 }
    }

    /// Lee y valida la raíz. Devuelve (bloque, datos, versión de hash, niveles).
    fn dx_raiz(&mut self, dir: &Inodo) -> R<(u64, Vec<u8>, u8, u8)> {
        let (pb, d, clase) = self.dir_leer(dir, 0)?;
        if clase != ClaseBloque::Raiz {
            return Err(self.dano("raíz del índice del directorio", pb, 0, 0));
        }
        let p = ent_en(&d, 0, self.tb, self.tb);
        let q = p.and_then(|e| ent_en(&d, e.rec, self.tb, self.tb));
        match (p, q) {
            (Some(a), Some(b)) if a.nlen == 1 && b.nlen == 2 && b.off == 12 && b.off + b.rec == self.tb => {}
            _ => return Err(self.dano("la raíz del índice no empieza con «.» y «..»", pb, 0, 0)),
        }
        if d[29] != 8 {
            return Err(self.dano("largo de la información del índice", pb, 8, d[29] as u64));
        }
        let version = d[28];
        let niveles = d[30];
        if niveles > self.dx_max_niveles() {
            return Err(self.dano("niveles del índice", pb, self.dx_max_niveles() as u64, niveles as u64));
        }
        self.dx_verificar(dir, pb, &d, DX_RAIZ_CO)?;
        Ok((pb, d, version, niveles))
    }

    fn dx_descender(&mut self, dir: &Inodo, hash: u32) -> R<Ruta> {
        let (pb, d, version, profundidad) = self.dx_raiz(dir)?;
        if !hash::version_conocida(version) {
            return Err(ErrorArchivos::NoSoportado);
        }
        let nb = self.dir_bloques(dir);
        let mut niveles = vec![Nivel { lb: 0, pb, d, co: DX_RAIZ_CO, clase: ClaseBloque::Raiz, idx: 0 }];
        for nivel in 0..=profundidad {
            let actual = niveles.last_mut().unwrap();
            let n = cant(&actual.d, actual.co);
            let mut idx = 0;
            for i in 1..n {
                if hash_de(&actual.d, actual.co, i) <= hash {
                    idx = i;
                } else {
                    break;
                }
            }
            actual.idx = idx;
            let blk = bloque_de(&actual.d, actual.co, idx);
            let pbq = actual.pb;
            if blk >= nb || blk == 0 {
                return Err(self.dano("bloque del índice fuera del directorio", pbq, nb, blk));
            }
            if nivel == profundidad {
                break;
            }
            let (pb2, d2, clase2) = self.dir_leer(dir, blk)?;
            if clase2 != ClaseBloque::Nodo {
                return Err(self.dano("se esperaba un nodo interno del índice", pb2, 1, 0));
            }
            self.dx_verificar(dir, pb2, &d2, DX_NODO_CO)?;
            niveles.push(Nivel { lb: blk, pb: pb2, d: d2, co: DX_NODO_CO, clase: ClaseBloque::Nodo, idx: 0 });
        }
        Ok(Ruta { niveles, version, profundidad })
    }

    /// El hash de la entrada que sigue a la actual (en cualquier nivel).
    fn dx_hash_siguiente(&self, ruta: &Ruta) -> Option<u32> {
        for n in ruta.niveles.iter().rev() {
            if n.idx + 1 < cant(&n.d, n.co) {
                return Some(hash_de(&n.d, n.co, n.idx + 1));
            }
        }
        None
    }

    /// Pasa a la hoja siguiente. `false` si no hay.
    fn dx_siguiente(&mut self, dir: &Inodo, ruta: &mut Ruta) -> R<bool> {
        let mut k = ruta.niveles.len();
        loop {
            if k == 0 {
                return Ok(false);
            }
            let n = &mut ruta.niveles[k - 1];
            if n.idx + 1 < cant(&n.d, n.co) {
                n.idx += 1;
                break;
            }
            k -= 1;
        }
        let nb = self.dir_bloques(dir);
        // Bajar por la izquierda hasta la hoja.
        let total = ruta.niveles.len();
        ruta.niveles.truncate(k);
        let mut nivel_actual = k - 1;
        while ruta.niveles.len() < total {
            let (blk, pbq) = {
                let n = &ruta.niveles[nivel_actual];
                (bloque_de(&n.d, n.co, n.idx), n.pb)
            };
            if blk >= nb || blk == 0 {
                return Err(self.dano("bloque del índice fuera del directorio", pbq, nb, blk));
            }
            let (pb2, d2, clase2) = self.dir_leer(dir, blk)?;
            if clase2 != ClaseBloque::Nodo {
                return Err(self.dano("se esperaba un nodo interno del índice", pb2, 1, 0));
            }
            self.dx_verificar(dir, pb2, &d2, DX_NODO_CO)?;
            ruta.niveles.push(Nivel { lb: blk, pb: pb2, d: d2, co: DX_NODO_CO, clase: ClaseBloque::Nodo, idx: 0 });
            nivel_actual += 1;
        }
        let ultimo = ruta.niveles.last().unwrap();
        let blk = bloque_de(&ultimo.d, ultimo.co, ultimo.idx);
        if blk >= nb || blk == 0 {
            return Err(self.dano("bloque del índice fuera del directorio", ultimo.pb, nb, blk));
        }
        Ok(true)
    }

    fn dx_leer_hoja(&mut self, dir: &Inodo, lb: u64) -> R<(u64, Vec<u8>)> {
        let (pb, d, clase) = self.dir_leer(dir, lb)?;
        if clase != ClaseBloque::Hoja {
            return Err(self.dano("se esperaba una hoja del índice", pb, 0, 0));
        }
        Ok((pb, d))
    }

    // -----------------------------------------------------------------------
    // Búsqueda
    // -----------------------------------------------------------------------

    pub(crate) fn dx_localizar(&mut self, dir: &Inodo, nombre: &[u8]) -> R<Option<Ubic>> {
        let (_, _, version, _) = self.dx_raiz(dir)?;
        if !hash::version_conocida(version) {
            return self.dir_localizar_lineal(dir, nombre);
        }
        let h = self.dx_hash(version, nombre).hash;
        let mut ruta = self.dx_descender(dir, h)?;
        loop {
            let lb = ruta.hoja();
            let (pb, clase) = self.dir_traer(dir, lb)?;
            if clase != ClaseBloque::Hoja {
                return Err(self.dano("se esperaba una hoja del índice", pb, 0, 0));
            }
            match buscar_en_bloque(self.ver(pb), self.limite_hoja(), self.tb, nombre) {
                Ok(Some((e, ant))) => return Ok(Some(Ubic { lb, pb, off: e.off, ant, ino: e.ino, ft: e.ft })),
                Ok(None) => {}
                Err(off) => return Err(self.dano("entrada de directorio inválida", pb, off as u64, 0)),
            }
            match self.dx_hash_siguiente(&ruta) {
                Some(hs) if hs & !1 == h => {
                    if !self.dx_siguiente(dir, &mut ruta)? {
                        break;
                    }
                }
                _ => break,
            }
        }
        Ok(None)
    }

    // -----------------------------------------------------------------------
    // Lectura en orden de hash
    // -----------------------------------------------------------------------

    pub(crate) fn dx_leer_orden(
        &mut self,
        dir: &Inodo,
        posicion: u64,
        entrega: &mut dyn FnMut(EntradaDirectorio<'_>) -> bool,
    ) -> R<LecturaDirectorio> {
        let mut entregadas = 0u32;
        if posicion == 0 {
            if !entrega(EntradaDirectorio { nodo: dir.num as u64, tipo: TipoNodo::Directorio, nombre: b"." }) {
                return Ok(LecturaDirectorio { siguiente: 0, termino: false, entregadas });
            }
            entregadas += 1;
        }
        if posicion <= 1 {
            let p = if dir.num == INODO_RAIZ { INODO_RAIZ } else { self.dir_padre(dir)? };
            if !entrega(EntradaDirectorio { nodo: p as u64, tipo: TipoNodo::Directorio, nombre: b".." }) {
                return Ok(LecturaDirectorio { siguiente: 1, termino: false, entregadas });
            }
            entregadas += 1;
        }
        let clave = posicion.saturating_sub(2);
        let hash0 = (clave >> 32) as u32;
        let mut ruta = self.dx_descender(dir, hash0)?;
        let version = ruta.version;
        loop {
            let lb = ruta.hoja();
            let (pb, d) = self.dx_leer_hoja(dir, lb)?;
            let limite = self.limite_hoja();
            let mut v: Vec<(u64, Ent)> = Vec::new();
            let mut off = 0;
            while off < limite {
                let e = match ent_en(&d, off, limite, self.tb) {
                    Some(e) => e,
                    None => return Err(self.dano("entrada de directorio inválida", pb, off as u64, 0)),
                };
                if e.ino != 0 {
                    let r = self.dx_hash(version, e.nombre(&d));
                    let k = ((r.hash as u64) << 32) | r.menor as u64;
                    if k >= clave {
                        v.push((k, e));
                    }
                }
                off += e.rec;
            }
            v.sort_by_key(|&(k, e)| (k, e.off));
            for (k, e) in v {
                if e.ino > self.g.inodos {
                    return Err(self.dano("entrada de directorio con un nodo fuera de rango", pb, self.g.inodos as u64, e.ino as u64));
                }
                let tipo = match tipo_desde_ft(e.ft) {
                    Some(t) => t,
                    None => {
                        let n = self.leer_inodo_crudo(e.ino)?;
                        match n.tipo() {
                            Some(t) => t,
                            None => return Err(self.dano("entrada de directorio con un nodo de tipo desconocido", e.ino as u64, 0, n.modo() as u64)),
                        }
                    }
                };
                let nombre = e.nombre(&d);
                if !entrega(EntradaDirectorio { nodo: e.ino as u64, tipo, nombre }) {
                    return Ok(LecturaDirectorio { siguiente: 2 + k, termino: false, entregadas });
                }
                entregadas += 1;
            }
            if !self.dx_siguiente(dir, &mut ruta)? {
                break;
            }
        }
        Ok(LecturaDirectorio { siguiente: u64::MAX, termino: true, entregadas })
    }

    // -----------------------------------------------------------------------
    // Inserción
    // -----------------------------------------------------------------------

    pub(crate) fn dx_insertar(&mut self, dir: &mut Inodo, nombre: &[u8], ino_n: u32, ft: u8) -> R<()> {
        let (_, _, version, _) = self.dx_raiz(dir)?;
        if !hash::version_conocida(version) {
            return Err(ErrorArchivos::NoSoportado);
        }
        let h = self.dx_hash(version, nombre).hash;
        for _ in 0..128 {
            let ruta = self.dx_descender(dir, h)?;
            let lb = ruta.hoja();
            let (pb, mut d) = self.dx_leer_hoja(dir, lb)?;
            if self.colocar_en(pb, &mut d, nombre, ino_n, ft)? {
                self.dir_guardar(dir, pb, d, ClaseBloque::Hoja);
                return Ok(());
            }
            let n = ruta.niveles.len();
            let lleno = |i: usize| {
                let x = &ruta.niveles[i];
                cant(&x.d, x.co) >= lim(&x.d, x.co)
            };
            if !lleno(n - 1) {
                self.dx_dividir_hoja(dir, &ruta)?;
                continue;
            }
            let mut k = n - 1;
            while k > 0 && lleno(k - 1) {
                k -= 1;
            }
            self.dx_dividir_nodo(dir, &ruta, k)?;
        }
        Err(self.dano("no se pudo hacer lugar en el índice del directorio", dir.num as u64, 0, 0))
    }

    /// Inserta `(hash, bloque)` después de la posición `despues` de un nodo.
    fn dx_meter(d: &mut [u8], co: usize, despues: usize, hash: u32, blk: u64) {
        let n = cant(d, co);
        let ini = co + 8 * (despues + 1);
        let fin = co + 8 * n;
        d.copy_within(ini..fin, ini + 8);
        e32(d, ini, hash);
        e32(d, ini + 4, blk as u32);
        e16(d, co + 2, (n + 1) as u16);
    }

    fn dx_dividir_hoja(&mut self, dir: &mut Inodo, ruta: &Ruta) -> R<()> {
        let lb = ruta.hoja();
        let (pb, d) = self.dx_leer_hoja(dir, lb)?;
        let limite = self.limite_hoja();
        let entradas = self.entradas_de(pb, &d, limite)?;
        let mut vivas: Vec<(u32, u32, Ent)> = Vec::new();
        for e in entradas {
            if e.ino != 0 {
                let r = self.dx_hash(ruta.version, e.nombre(&d));
                vivas.push((r.hash, r.menor, e));
            }
        }
        if vivas.len() < 2 {
            return Err(self.dano("hoja del índice con una sola entrada y sin lugar", pb, 2, vivas.len() as u64));
        }
        let mut orden = vivas.clone();
        orden.sort_by_key(|&(h, m, e)| (h, m, e.off));
        let total: usize = orden.iter().map(|x| largo_entrada(x.2.nlen)).sum();
        let mut s = orden.len();
        let mut movido = 0usize;
        while s > 1 && movido + largo_entrada(orden[s - 1].2.nlen) / 2 <= total / 2 {
            s -= 1;
            movido += largo_entrada(orden[s].2.nlen);
        }
        if s == orden.len() {
            s = orden.len() - 1;
        }
        let hash2 = orden[s].0;
        let continua = hash2 == orden[s - 1].0;
        let (nuevo_lb, nuevo_pb) = self.dir_agregar_bloque(dir)?;
        // Hoja nueva: las entradas movidas en orden de hash.
        let mut nueva = vec![0u8; self.tb];
        let mut off = 0usize;
        let movidas = &orden[s..];
        for (i, (_, _, e)) in movidas.iter().enumerate() {
            let rec = if i + 1 == movidas.len() { limite - off } else { largo_entrada(e.nlen) };
            let nombre = d[e.off + 8..e.off + 8 + e.nlen].to_vec();
            poner_ent(&mut nueva, off, e.ino, rec, &nombre, e.ft, self.tb);
            off += rec;
        }
        // Hoja vieja: las que se quedan, en su orden, apretadas.
        let quedan: Vec<Ent> = {
            let mut q: Vec<Ent> = orden[..s].iter().map(|x| x.2).collect();
            q.sort_by_key(|e| e.off);
            q
        };
        let mut vieja = vec![0u8; self.tb];
        let mut off = 0usize;
        for (i, e) in quedan.iter().enumerate() {
            let rec = if i + 1 == quedan.len() { limite - off } else { largo_entrada(e.nlen) };
            let nombre = d[e.off + 8..e.off + 8 + e.nlen].to_vec();
            poner_ent(&mut vieja, off, e.ino, rec, &nombre, e.ft, self.tb);
            off += rec;
        }
        self.dir_guardar(dir, pb, vieja, ClaseBloque::Hoja);
        self.dir_guardar(dir, nuevo_pb, nueva, ClaseBloque::Hoja);
        // Entrada nueva en el nodo de arriba.
        let padre = ruta.niveles.last().unwrap();
        let mut dp = padre.d.clone();
        Self::dx_meter(&mut dp, padre.co, padre.idx, hash2 | continua as u32, nuevo_lb);
        let (ppb, pclase) = (padre.pb, padre.clase);
        self.dir_guardar(dir, ppb, dp, pclase);
        Ok(())
    }

    fn dx_dividir_nodo(&mut self, dir: &mut Inodo, ruta: &Ruta, k: usize) -> R<()> {
        let nodo = &ruta.niveles[k];
        let n = cant(&nodo.d, nodo.co);
        if k == 0 {
            if ruta.profundidad >= self.dx_max_niveles() {
                return Err(ErrorArchivos::SinEspacio);
            }
            // La raíz crece: sus entradas pasan a un nodo nuevo.
            let (nuevo_lb, nuevo_pb) = self.dir_agregar_bloque(dir)?;
            let mut nd = vec![0u8; self.tb];
            e16(&mut nd, 4, rec_len_escribir(self.tb, self.tb));
            nd[DX_NODO_CO..DX_NODO_CO + 8 * n].copy_from_slice(&nodo.d[DX_RAIZ_CO..DX_RAIZ_CO + 8 * n]);
            e16(&mut nd, DX_NODO_CO, self.dx_limite_esperado(DX_NODO_CO) as u16);
            e16(&mut nd, DX_NODO_CO + 2, n as u16);
            let mut raiz = nodo.d.clone();
            for x in &mut raiz[DX_RAIZ_CO + 8..DX_RAIZ_CO + 8 * n] {
                *x = 0;
            }
            e32(&mut raiz, DX_RAIZ_CO + 4, nuevo_lb as u32);
            e16(&mut raiz, DX_RAIZ_CO + 2, 1);
            raiz[30] += 1;
            self.dir_guardar(dir, nuevo_pb, nd, ClaseBloque::Nodo);
            let (rpb, rclase) = (nodo.pb, nodo.clase);
            self.dir_guardar(dir, rpb, raiz, rclase);
            return Ok(());
        }
        // Nodo interno lleno con lugar arriba: se divide por la mitad.
        let mitad = n / 2;
        let sep = hash_de(&nodo.d, nodo.co, mitad);
        let (nuevo_lb, nuevo_pb) = self.dir_agregar_bloque(dir)?;
        let mut nd = vec![0u8; self.tb];
        e16(&mut nd, 4, rec_len_escribir(self.tb, self.tb));
        let movidas = n - mitad;
        nd[DX_NODO_CO..DX_NODO_CO + 8 * movidas].copy_from_slice(&nodo.d[nodo.co + 8 * mitad..nodo.co + 8 * n]);
        // La primera entrada del nodo nuevo pierde su hash (ese lugar es el límite/cantidad).
        let blk0 = bloque_de(&nodo.d, nodo.co, mitad);
        e32(&mut nd, DX_NODO_CO + 4, blk0 as u32);
        e16(&mut nd, DX_NODO_CO, self.dx_limite_esperado(DX_NODO_CO) as u16);
        e16(&mut nd, DX_NODO_CO + 2, movidas as u16);
        let mut viejo = nodo.d.clone();
        for x in &mut viejo[nodo.co + 8 * mitad..nodo.co + 8 * n] {
            *x = 0;
        }
        e16(&mut viejo, nodo.co + 2, mitad as u16);
        let padre = &ruta.niveles[k - 1];
        let mut dp = padre.d.clone();
        Self::dx_meter(&mut dp, padre.co, padre.idx, sep, nuevo_lb);
        let (vpb, vclase) = (nodo.pb, nodo.clase);
        let (ppb, pclase) = (padre.pb, padre.clase);
        self.dir_guardar(dir, nuevo_pb, nd, ClaseBloque::Nodo);
        self.dir_guardar(dir, vpb, viejo, vclase);
        self.dir_guardar(dir, ppb, dp, pclase);
        Ok(())
    }

    /// Convierte un directorio de un solo bloque, lleno, en uno con índice.
    pub(crate) fn dx_indexar(&mut self, dir: &mut Inodo) -> R<()> {
        let (pb0, d0, clase) = self.dir_leer(dir, 0)?;
        if clase != ClaseBloque::Hoja {
            return Err(self.dano("el directorio ya tiene índice", pb0, 0, 0));
        }
        let limite = self.limite_hoja();
        let entradas = self.entradas_de(pb0, &d0, limite)?;
        let vivas: Vec<Ent> = entradas.into_iter().filter(|e| e.ino != 0).collect();
        if vivas.len() < 2 || vivas[0].nombre(&d0) != b"." || vivas[1].nombre(&d0) != b".." {
            return Err(self.dano("el directorio no empieza con «.» y «..»", pb0, 0, 0));
        }
        let padre = vivas[1].ino;
        let (_lb1, pb1) = self.dir_agregar_bloque(dir)?;
        let mut hoja = self.hoja_vacia();
        for e in &vivas[2..] {
            let nombre = d0[e.off + 8..e.off + 8 + e.nlen].to_vec();
            if !self.colocar_en(pb1, &mut hoja, &nombre, e.ino, e.ft)? {
                return Err(self.dano("las entradas no caben en la hoja del índice", pb1, 0, 0));
            }
        }
        let mut raiz = vec![0u8; self.tb];
        poner_ent(&mut raiz, 0, dir.num, 12, b".", FT_DIRECTORIO, self.tb);
        poner_ent(&mut raiz, 12, padre, self.tb - 12, b"..", FT_DIRECTORIO, self.tb);
        let version = {
            let v = self.sb[sb::HASH_DEFECTO];
            if v <= hash::HASH_TEA { v } else { hash::HASH_MEDIO_MD4 }
        };
        raiz[28] = version;
        raiz[29] = 8;
        raiz[30] = 0;
        e16(&mut raiz, DX_RAIZ_CO, self.dx_limite_esperado(DX_RAIZ_CO) as u16);
        e16(&mut raiz, DX_RAIZ_CO + 2, 1);
        e32(&mut raiz, DX_RAIZ_CO + 4, 1);
        dir.poner_banderas(dir.banderas() | FLAG_INDICE);
        self.dir_guardar(dir, pb1, hoja, ClaseBloque::Hoja);
        self.dir_guardar(dir, pb0, raiz, ClaseBloque::Raiz);
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Compactar
    // -----------------------------------------------------------------------

    /// Una hoja del índice acaba de quedar sin entradas: cuenta el hecho y, si
    /// ya vale la pena, compacta el directorio.
    pub(crate) fn dx_hoja_vaciada(&mut self, dir: &mut Inodo) -> R<()> {
        let nb = self.dir_bloques(dir);
        if self.dir_vacios.0 == dir.num {
            self.dir_vacios.1 += 1;
        } else {
            self.dir_vacios = (dir.num, 1);
        }
        if nb <= 4 || self.dir_vacios.1 as u64 * 2 >= nb {
            if self.dx_compactar(dir)? {
                self.dir_vacios = (0, 0);
            } else {
                // No alcanzó: se vuelve a mirar cuando haya el doble de hojas vacías.
                self.dir_vacios.1 = 0;
            }
        }
        Ok(())
    }

    /// Rearma el índice con las entradas apretadas si así el directorio ocupa
    /// la mitad de bloques o menos; si quedó vacío, vuelve a ser un directorio
    /// lineal de un bloque. Devuelve si cambió algo. Las posiciones de lectura
    /// siguen valiendo: el orden es el del hash, que no cambia.
    pub(crate) fn dx_compactar(&mut self, dir: &mut Inodo) -> R<bool> {
        let (pb0, raiz, version, _niveles) = self.dx_raiz(dir)?;
        if !hash::version_conocida(version) {
            return Ok(false);
        }
        let nb = self.dir_bloques(dir);
        let limite = self.limite_hoja();
        // Todas las entradas vivas de las hojas.
        let mut vivas: Vec<(u32, u32, Vec<u8>, u32, u8)> = Vec::new();
        for lb in 1..nb {
            let (pb, d, clase) = self.dir_leer(dir, lb)?;
            if clase != ClaseBloque::Hoja {
                continue;
            }
            for e in self.entradas_de(pb, &d, limite)? {
                if e.ino != 0 {
                    let nombre = e.nombre(&d).to_vec();
                    let r = self.dx_hash(version, &nombre);
                    vivas.push((r.hash, r.menor, nombre, e.ino, e.ft));
                }
            }
        }
        let padre = l32(&raiz, 12);
        if vivas.is_empty() {
            // Vacío: vuelve a ser lineal, de un solo bloque.
            let mut d = self.hoja_vacia();
            poner_ent(&mut d, 0, dir.num, 12, b".", FT_DIRECTORIO, self.tb);
            poner_ent(&mut d, 12, padre, limite - 12, b"..", FT_DIRECTORIO, self.tb);
            dir.poner_banderas(dir.banderas() & !FLAG_INDICE);
            dir.poner_tamano(self.tb as u64);
            self.dir_guardar(dir, pb0, d, ClaseBloque::Hoja);
            self.dir_liberar_cola(dir, 1)?;
            return Ok(true);
        }
        vivas.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));
        // Repartir en hojas llenas hasta tres cuartos.
        let tope = limite * 3 / 4;
        let mut hojas: Vec<Vec<usize>> = Vec::new();
        let mut actual: Vec<usize> = Vec::new();
        let mut usado = 0usize;
        for (i, v) in vivas.iter().enumerate() {
            let l = largo_entrada(v.2.len());
            if !actual.is_empty() && usado + l > tope {
                hojas.push(core::mem::take(&mut actual));
                usado = 0;
            }
            actual.push(i);
            usado += l;
        }
        if !actual.is_empty() {
            hojas.push(actual);
        }
        // Niveles de nodos internos.
        let cap_raiz = self.dx_limite_esperado(DX_RAIZ_CO);
        let cap_nodo = self.dx_limite_esperado(DX_NODO_CO);
        let mut por_nivel: Vec<usize> = Vec::new(); // nodos de cada nivel, de abajo hacia arriba
        let mut hijos = hojas.len();
        while hijos > cap_raiz {
            let nodos = hijos.div_ceil(cap_nodo);
            por_nivel.push(nodos);
            hijos = nodos;
        }
        if por_nivel.len() as u8 > self.dx_max_niveles() {
            return Ok(false);
        }
        let total_nuevo: u64 = 1 + hojas.len() as u64 + por_nivel.iter().sum::<usize>() as u64;
        // Se reescribe en una sola transacción, que tiene que caber en el diario.
        if total_nuevo * 2 > nb || total_nuevo > self.umbral as u64 {
            return Ok(false);
        }
        // Bloques lógicos: 0 raíz, 1.. hojas, después los nodos de abajo hacia arriba.
        let mut hijos_de_abajo: Vec<(u32, u64)> = Vec::new(); // (hash de entrada, bloque lógico)
        for (i, h) in hojas.iter().enumerate() {
            let lb = 1 + i as u64;
            let mut d = vec![0u8; self.tb];
            let mut off = 0usize;
            for (k, &idx) in h.iter().enumerate() {
                let v = &vivas[idx];
                let rec = if k + 1 == h.len() { limite - off } else { largo_entrada(v.2.len()) };
                poner_ent(&mut d, off, v.3, rec, &v.2, v.4, self.tb);
                off += rec;
            }
            let pb = self.dir_pb(dir, lb)?;
            self.dir_guardar(dir, pb, d, ClaseBloque::Hoja);
            let primera = &vivas[h[0]];
            let hash_entrada = if i == 0 {
                0
            } else {
                let previa = &vivas[*hojas[i - 1].last().unwrap()];
                primera.0 | (primera.0 == previa.0) as u32
            };
            hijos_de_abajo.push((hash_entrada, lb));
        }
        let mut siguiente_lb = 1 + hojas.len() as u64;
        for &nodos in &por_nivel {
            let mut nuevos: Vec<(u32, u64)> = Vec::new();
            for g in 0..nodos {
                let ini = g * cap_nodo;
                let fin = ((g + 1) * cap_nodo).min(hijos_de_abajo.len());
                let grupo = &hijos_de_abajo[ini..fin];
                let lb = siguiente_lb;
                siguiente_lb += 1;
                let mut d = vec![0u8; self.tb];
                e16(&mut d, 4, rec_len_escribir(self.tb, self.tb));
                Self::dx_llenar(&mut d, DX_NODO_CO, self.dx_limite_esperado(DX_NODO_CO), grupo);
                let pb = self.dir_pb(dir, lb)?;
                self.dir_guardar(dir, pb, d, ClaseBloque::Nodo);
                nuevos.push((grupo[0].0, lb));
            }
            // El primer hijo de un nodo cubre desde cero: su hash propio vale cero.
            hijos_de_abajo = nuevos;
        }
        // La raíz.
        let mut r = vec![0u8; self.tb];
        poner_ent(&mut r, 0, dir.num, 12, b".", FT_DIRECTORIO, self.tb);
        poner_ent(&mut r, 12, padre, self.tb - 12, b"..", FT_DIRECTORIO, self.tb);
        r[28] = version;
        r[29] = 8;
        r[30] = por_nivel.len() as u8;
        Self::dx_llenar(&mut r, DX_RAIZ_CO, self.dx_limite_esperado(DX_RAIZ_CO), &hijos_de_abajo);
        self.dir_guardar(dir, pb0, r, ClaseBloque::Raiz);
        dir.poner_tamano(total_nuevo * self.tb as u64);
        self.dir_liberar_cola(dir, total_nuevo)?;
        Ok(true)
    }

    /// Escribe la lista `(hash, bloque)` en un nodo o raíz del índice: la
    /// primera entrada no lleva hash (ese lugar guarda límite y cantidad).
    fn dx_llenar(d: &mut [u8], co: usize, limite: usize, lista: &[(u32, u64)]) {
        e16(d, co, limite as u16);
        e16(d, co + 2, lista.len() as u16);
        e32(d, co + 4, lista[0].1 as u32);
        for (i, &(h, lb)) in lista.iter().enumerate().skip(1) {
            e32(d, co + 8 * i, h);
            e32(d, co + 8 * i + 4, lb as u32);
        }
    }

    /// Libera los bloques de un directorio desde el bloque lógico `desde`, que
    /// ya es su tamaño. Corre en medio de otra operación, así que nunca
    /// confirma: si son muchos, el directorio queda de huérfano en esta misma
    /// transacción y `atomico` libera el resto cuando la operación terminó.
    /// Una reproducción se confirma entera: ahí se libera todo de una vez.
    pub(crate) fn dir_liberar_cola(&mut self, dir: &mut Inodo, desde: u64) -> R<()> {
        loop {
            let mut presup = 1024i64;
            if self.liberar_desde(dir, desde, &mut presup)? {
                return Ok(());
            }
            if !self.uso_interno {
                self.huerfano_agregar(dir)?;
                self.cola_pendiente = Some(dir.num);
                return Ok(());
            }
        }
    }
}
