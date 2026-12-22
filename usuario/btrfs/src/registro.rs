//! Registro de árbol (log tree): sincronizar un archivo sin confirmar toda
//! la transacción, y reproducir el registro al montar.
//!
//! Escribir (`sincronizar_nodo`, lo que en Linux es `fsync`): con una
//! transacción abierta, en vez de confirmarla se escribe un registro con el
//! estado actual de los archivos sincronizados en ella. Cada subvolumen con
//! algo registrado tiene su árbol de registro con los ítems del nodo
//! (INODE_ITEM, INODE_REF/EXTREF, XATTR_ITEM, EXTENT_DATA) y las sumas
//! (EXTENT_CSUM) de las extensiones escritas en la transacción; el árbol
//! raíz del registro tiene un ítem raíz `(-6, ROOT_ITEM, subvolumen)` por
//! cada uno. Los bloques son del dueño -6, de la generación de la
//! transacción abierta, y no figuran en el árbol de extensiones: quedan
//! fijados hasta confirmar. Primero se vacían los aparatos (los datos ya
//! están escritos), después se escribe el superbloque vigente (misma
//! generación) con `log_root` y su nivel, y se vuelve a vaciar. Cada
//! sincronización reescribe el registro entero con todo lo sincronizado en la
//! transacción. Al confirmar, el superbloque nuevo lleva `log_root` en 0.
//!
//! Un directorio se registra con sus entradas (DIR_INDEX) y un rango
//! DIR_LOG_INDEX que las cubre todas. Lo registrado se completa para que la
//! reproducción no pierda nada (`cerrar_registro`): los directorios nuevos
//! donde un nodo registrado tiene nombre, los nodos con una entrada nueva
//! en un directorio registrado y los nodos que perdieron una entrada de él
//! y siguen existiendo con otro nombre; cada uno con lo suyo, hasta que no
//! falte ninguno.
//!
//! Se confirma la transacción entera en lugar de registrar (como hace Linux
//! en los casos que no registra) si el subvolumen no existe en lo último
//! confirmado, si en un directorio registrado cambió una entrada de
//! subvolumen, si se crearon o quitaron chunks en la transacción, o si un
//! nodo sincronizado antes ya no existe.
//!
//! Reproducir (al montar con escritura, antes de cualquier otra cosa): se
//! lee todo el registro, se reservan sus bloques y las extensiones de datos
//! nuevas que nombra, y en una sola transacción, por cada subvolumen:
//! - cada nodo registrado queda como en el registro: su ítem, sus
//!   extensiones (lo que había en esos rangos y más allá del tamaño se
//!   quita), sus atributos extendidos y sus nombres (los que no están en el
//!   registro se quitan; los que faltan se agregan, quitando el nombre que
//!   ocupara su lugar);
//! - en los directorios registrados (registros de Linux), las entradas del
//!   registro se agregan y las de los rangos DIR_LOG_INDEX que no están en
//!   el registro se quitan;
//! - las sumas del registro reemplazan a las del rango;
//! - los enlaces de cada nodo tocado se vuelven a contar (sin nombres, queda
//!   huérfano y se libera al montar) y el tamaño de cada directorio tocado
//!   se recalcula de sus entradas.
//!
//! Después se confirma, con `log_root` en 0.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::nodos::{entrada_de_tipo, tipo_de_modo};
use crate::referencias::Backref;
use crate::{AparatoBloques, ErrorArchivos, Nodo, Superbloque, Volumen};
use crate::formato::*;

type R<T> = Result<T, ErrorArchivos>;

/// Un nombre de un nodo: `(directorio, nombre, índice)`.
type Nombre = (u64, Vec<u8>, u64);

/// Las entradas de los ítems DIR_INDEX de un directorio: nombre → a qué
/// apunta.
fn entradas_de_items(items: &[(Clave, Vec<u8>)]) -> BTreeMap<Vec<u8>, Clave> {
    let mut m = BTreeMap::new();
    for (k, d) in items {
        if k.tipo != tipo::DIR_INDICE {
            continue;
        }
        if let Some(es) = entradas(d) {
            for e in es {
                m.insert(e.nombre.to_vec(), e.ubicacion);
            }
        }
    }
    m
}

fn nombres_de_items(items: &[(Clave, Vec<u8>)]) -> Vec<Nombre> {
    let mut v = Vec::new();
    for (k, d) in items {
        if k.tipo == tipo::REF_INODO {
            if let Some(rs) = refs_nodo(d, k.desp) {
                for r in rs {
                    v.push((k.desp, r.nombre.to_vec(), r.indice));
                }
            }
        } else if k.tipo == tipo::REF_INODO_EXT {
            if let Some(rs) = refs_nodo_ext(d) {
                for r in rs {
                    v.push((r.padre, r.nombre.to_vec(), r.indice));
                }
            }
        }
    }
    v
}

impl<B: AparatoBloques> Volumen<B> {
    /// Deja en el medio permanente lo escrito en un nodo (y lo sincronizado
    /// antes en la misma transacción) con un registro de árbol, o
    /// confirmando la transacción cuando no se registra.
    pub fn sincronizar_nodo(&mut self, nodo: Nodo) -> Result<(), ErrorArchivos> {
        if self.solo_lectura || self.trans == 0 {
            return Ok(());
        }
        let (s, ino) = self.ubicar(nodo)?;
        if ino == objeto::DIR_SUBVOL_VACIO || self.chunks_cambiados {
            return self.confirmar();
        }
        self.leer_inodo(s, ino)?;
        let existe_subvol = self.con_vista_confirmada(&mut |v| v.cargar_raiz(s))?;
        if !existe_subvol {
            return self.confirmar();
        }
        self.registrados.insert((s, ino));
        match self.escribir_registro() {
            Ok(true) => Ok(()),
            Ok(false) => self.confirmar(),
            Err(ErrorArchivos::SinEspacio) => self.confirmar(),
            Err(e) => Err(e),
        }
    }

    /// Los ítems de un nodo que van al registro. De un directorio van
    /// también sus entradas (DIR_INDEX) y un rango DIR_LOG_INDEX que las
    /// cubre todas: al reproducir, el directorio queda con esas entradas.
    fn items_de_nodo(&mut self, s: u64, ino: u64, v: &mut Vec<(Clave, Vec<u8>)>) -> R<()> {
        let mut es_dir = false;
        self.recorrer(s, Clave::nueva(ino, 0, 0), &mut |k, d| {
            if k.objeto != ino {
                return false;
            }
            if k.tipo == tipo::INODO && d.len() >= TAMANO_INODO {
                es_dir = Inodo::leer(d).es_directorio();
            }
            if matches!(k.tipo, tipo::INODO | tipo::REF_INODO | tipo::REF_INODO_EXT | tipo::ATRIBUTO_EXT | tipo::DATOS | tipo::DIR_INDICE) {
                v.push((*k, d.to_vec()));
            }
            true
        })?;
        if es_dir {
            v.push((Clave::nueva(ino, tipo::DIR_LOG_INDICE, 0), u64::MAX.to_le_bytes().to_vec()));
        }
        Ok(())
    }

    /// Completa lo registrado para que la reproducción no pierda nada:
    /// - un directorio de nombre nuevo de un nodo registrado (que no existe
    ///   en lo último confirmado) se registra también;
    /// - de un directorio registrado, se registra cada nodo con una entrada
    ///   nueva en él (para que exista y tenga todos sus nombres) y cada nodo
    ///   que tenía una entrada que ya no está y sigue existiendo (para que
    ///   se le agregue el nombre que tiene ahora en otro lado).
    ///
    /// `Ok(false)` si hay que confirmar en su lugar: un nodo registrado ya no
    /// existe, o en un directorio registrado cambió una entrada de
    /// subvolumen.
    fn cerrar_registro(&mut self) -> R<bool> {
        let mut hechos: BTreeSet<(u64, u64)> = BTreeSet::new();
        loop {
            let pendientes: Vec<(u64, u64)> = self.registrados.iter().copied().filter(|x| !hechos.contains(x)).collect();
            if pendientes.is_empty() {
                return Ok(true);
            }
            for (s, ino) in pendientes {
                hechos.insert((s, ino));
                let mut its = Vec::new();
                self.recorrer(s, Clave::nueva(ino, 0, 0), &mut |k, d| {
                    if k.objeto != ino {
                        return false;
                    }
                    if matches!(k.tipo, tipo::INODO | tipo::REF_INODO | tipo::REF_INODO_EXT | tipo::DIR_INDICE) {
                        its.push((*k, d.to_vec()));
                    }
                    true
                })?;
                let inodo = match its.iter().find(|(k, _)| k.tipo == tipo::INODO) {
                    Some((_, d)) if d.len() >= TAMANO_INODO => Inodo::leer(d),
                    _ => return Ok(false),
                };
                let padres: Vec<u64> = nombres_de_items(&its).iter().map(|n| n.0).filter(|&p| p != ino).collect();
                let actuales: BTreeMap<Vec<u8>, Clave> = if inodo.es_directorio() { entradas_de_items(&its) } else { BTreeMap::new() };
                // Lo último confirmado: qué padres existen y qué entradas
                // tenía el directorio.
                let es_dir = inodo.es_directorio();
                let (padres_nuevos, previas) = self.con_vista_confirmada(&mut |v| {
                    v.cargar_raiz(s)?;
                    let mut faltan = Vec::new();
                    for &p in &padres {
                        if v.item(s, Clave::nueva(p, tipo::INODO, 0))?.is_none() {
                            faltan.push(p);
                        }
                    }
                    let mut previas = BTreeMap::new();
                    if es_dir {
                        let mut its = Vec::new();
                        v.recorrer(s, Clave::nueva(ino, tipo::DIR_INDICE, 0), &mut |k, d| {
                            if k.objeto != ino || k.tipo != tipo::DIR_INDICE {
                                return false;
                            }
                            its.push((*k, d.to_vec()));
                            true
                        })?;
                        previas = entradas_de_items(&its);
                    }
                    Ok((faltan, previas))
                })?;
                for p in padres_nuevos {
                    self.registrados.insert((s, p));
                }
                for (nombre, u) in &actuales {
                    if previas.get(nombre) == Some(u) {
                        continue;
                    }
                    if u.tipo != tipo::INODO {
                        return Ok(false);
                    }
                    self.registrados.insert((s, u.objeto));
                }
                for (nombre, u) in &previas {
                    if actuales.get(nombre) == Some(u) {
                        continue;
                    }
                    if u.tipo != tipo::INODO {
                        return Ok(false);
                    }
                    if self.item(s, Clave::nueva(u.objeto, tipo::INODO, 0))?.is_some() {
                        self.registrados.insert((s, u.objeto));
                    }
                }
            }
        }
    }

    /// Escribe el registro entero. `Ok(false)` si hay que confirmar en su
    /// lugar.
    fn escribir_registro(&mut self) -> R<bool> {
        if !self.cerrar_registro()? {
            return Ok(false);
        }
        let t = self.trans;
        let sector = self.sector;
        let mut por_subvol: BTreeMap<u64, BTreeMap<Clave, Vec<u8>>> = BTreeMap::new();
        let registrados: Vec<(u64, u64)> = self.registrados.iter().copied().collect();
        for (s, ino) in registrados {
            if !self.cargar_raiz(s)? {
                return Ok(false);
            }
            let mut items = Vec::new();
            self.items_de_nodo(s, ino, &mut items)?;
            if !items.iter().any(|(k, _)| k.tipo == tipo::INODO) {
                return Ok(false);
            }
            let mut sumas: Vec<(u64, u64)> = Vec::new();
            for (k, d) in &items {
                if k.tipo == tipo::DATOS {
                    if let Some(e) = ExtensionArchivo::leer(d) {
                        if e.tiene_disco() && e.generacion >= t {
                            sumas.push((e.disco, e.bytes_disco));
                        }
                    }
                }
            }
            let m = por_subvol.entry(s).or_default();
            for (k, d) in items {
                m.insert(k, d);
            }
            // Las sumas de lo escrito en esta transacción.
            let tam = self.suma.tamano();
            let por_item = (self.max_item() / tam).max(1);
            for (disco, largo) in sumas {
                let ss = self.sumas_de(disco, largo)?;
                let mut i = 0usize;
                while i < ss.len() {
                    if ss[i].is_none() {
                        i += 1;
                        continue;
                    }
                    let desde = i;
                    let mut d = Vec::new();
                    while i < ss.len() && i - desde < por_item {
                        match &ss[i] {
                            Some(x) => d.extend_from_slice(x),
                            None => break,
                        }
                        i += 1;
                    }
                    m.insert(Clave::nueva(objeto::SUMAS, tipo::SUMA, disco + desde as u64 * sector), d);
                }
            }
        }
        // Las sumas de extensiones distintas no se pisan; si una quedara
        // dentro de otra (la misma extensión vista desde dos nodos), sobra.
        for m in por_subvol.values_mut() {
            let claves: Vec<Clave> = m.keys().copied().filter(|k| k.objeto == objeto::SUMAS).collect();
            let tam = self.suma.tamano() as u64;
            let mut fin_previo = 0u64;
            for k in claves {
                let n = m[&k].len() as u64 / tam;
                if k.desp < fin_previo {
                    m.remove(&k);
                    continue;
                }
                fin_previo = k.desp + n * sector;
            }
        }
        let mut raices_log: Vec<(Clave, Vec<u8>)> = Vec::new();
        for (s, m) in por_subvol {
            let items: Vec<(Clave, Vec<u8>)> = m.into_iter().collect();
            let (b, n) = self.construir_arbol_registro(&items)?;
            let mut r = vec![0u8; raiz::TAMANO];
            poner_u64(&mut r, raiz::GENERACION, t);
            poner_u64(&mut r, raiz::BYTENR, b);
            poner_u32(&mut r, raiz::REFS, 1);
            r[raiz::NIVEL] = n;
            poner_u64(&mut r, raiz::GENERACION_V2, t);
            raices_log.push((Clave::nueva(objeto::ARBOL_LOG, tipo::RAIZ, s), r));
        }
        let (rb, rn) = self.construir_arbol_registro(&raices_log)?;
        // Los datos y el registro en el medio antes del superbloque.
        self.vaciar_aparatos()?;
        let mut b = self.sb.bytes.clone();
        // Lo que el registro nombra puede usar características que la
        // transacción abierta agrega (una extensión LZO o ZSTD): van ya en
        // este superbloque. Las que se dejan de usar siguen hasta confirmar,
        // porque los árboles confirmados todavía las usan.
        poner_u64(&mut b, sb::INCOMPAT, self.sb.incompat() | self.incompat_nuevas);
        poner_u64(&mut b, sb::RAIZ_LOG, rb);
        b[sb::NIVEL_LOG] = rn;
        self.escribir_superbloques(&Superbloque::nuevo(b))?;
        self.vaciar_aparatos()?;
        Ok(true)
    }

    /// Arma un árbol de registro con ítems ordenados y lo escribe. Devuelve
    /// su raíz y su nivel.
    fn construir_arbol_registro(&mut self, items: &[(Clave, Vec<u8>)]) -> R<(u64, u8)> {
        let nodo = self.nodo;
        let mut nivel_actual: Vec<(Clave, u64)> = Vec::new();
        let mut i = 0usize;
        loop {
            let mut b = self.bloque_registro(0);
            let mut n = 0usize;
            let mut usado = 0usize;
            while i < items.len() {
                let (k, d) = &items[i];
                if CABECERA + (n + 1) * ITEM + usado + d.len() > nodo {
                    break;
                }
                usado += d.len();
                let desp = nodo - CABECERA - usado;
                let o = CABECERA + n * ITEM;
                k.escribir(&mut b, o);
                poner_u32(&mut b, o + CLAVE, desp as u32);
                poner_u32(&mut b, o + CLAVE + 4, d.len() as u32);
                b[CABECERA + desp..CABECERA + desp + d.len()].copy_from_slice(d);
                n += 1;
                i += 1;
            }
            if n == 0 && i < items.len() {
                return Err(ErrorArchivos::Corrupto { texto: "ítem que no cabe en una hoja del registro", numero: items[i].1.len() as u64 });
            }
            poner_u32(&mut b, cab::ITEMS, n as u32);
            let primera = if n > 0 { items[i - n].0 } else { Clave::MINIMA };
            let bytenr = self.guardar_bloque_registro(b)?;
            nivel_actual.push((primera, bytenr));
            if i >= items.len() {
                break;
            }
        }
        let por_nodo = (nodo - CABECERA) / PUNTERO;
        let t = self.trans;
        let mut nivel = 0u8;
        while nivel_actual.len() > 1 {
            nivel += 1;
            let mut siguiente = Vec::new();
            for grupo in nivel_actual.chunks(por_nodo) {
                let mut b = self.bloque_registro(nivel);
                for (j, (k, p)) in grupo.iter().enumerate() {
                    let o = CABECERA + j * PUNTERO;
                    k.escribir(&mut b, o);
                    poner_u64(&mut b, o + CLAVE, *p);
                    poner_u64(&mut b, o + CLAVE + 8, t);
                }
                poner_u32(&mut b, cab::ITEMS, grupo.len() as u32);
                let bytenr = self.guardar_bloque_registro(b)?;
                siguiente.push((grupo[0].0, bytenr));
            }
            nivel_actual = siguiente;
        }
        Ok((nivel_actual[0].1, nivel))
    }

    fn bloque_registro(&self, nivel: u8) -> Vec<u8> {
        let mut b = vec![0u8; self.nodo];
        b[cab::FSID..cab::FSID + 16].copy_from_slice(&self.fsid_bloques);
        poner_u64(&mut b, cab::BANDERAS, (REVISION_MIXTA << 56) | CABECERA_ESCRITO);
        b[cab::UUID_CHUNKS..cab::UUID_CHUNKS + 16].copy_from_slice(&self.uuid_chunks);
        poner_u64(&mut b, cab::GENERACION, self.trans);
        poner_u64(&mut b, cab::DUENO, objeto::ARBOL_LOG);
        b[cab::NIVEL] = nivel;
        b
    }

    /// Le da lugar a un bloque del registro (fijado hasta confirmar, sin
    /// ítem de extensión), le pone su suma y lo escribe.
    fn guardar_bloque_registro(&mut self, mut b: Vec<u8>) -> R<u64> {
        let n = self.nodo as u64;
        let (bytenr, _) = self.asignar(grupo::METADATOS, n, n.min(LARGO_FRANJA), n)?;
        self.fijar(bytenr, n);
        self.cache.remove(&bytenr);
        poner_u64(&mut b, cab::BYTENR, bytenr);
        let suma = self.suma.calcular(&b[32..]);
        let tam = self.suma.tamano();
        b[..32].fill(0);
        b[..tam].copy_from_slice(&suma[..tam]);
        self.escribir_logico(bytenr, &b)?;
        Ok(bytenr)
    }

    // -----------------------------------------------------------------------
    // Reproducir
    // -----------------------------------------------------------------------

    /// Todos los ítems de un árbol de registro, y sus bloques.
    fn leer_arbol_registro(&mut self, raiz: u64, nivel: u8, generacion: u64, bloques: &mut Vec<u64>) -> R<Vec<(Clave, Vec<u8>)>> {
        let mut items = Vec::new();
        let mut pila = vec![(raiz, nivel, generacion)];
        while let Some((b, n, g)) = pila.pop() {
            bloques.push(b);
            let bloque = self.bloque(b, Some(n), Some(g))?;
            if n > 0 {
                for i in (0..cab_items(&bloque)).rev() {
                    pila.push((nodo_ptr(&bloque, i), n - 1, nodo_gen(&bloque, i)));
                }
            } else {
                for i in 0..cab_items(&bloque) {
                    items.push((hoja_clave(&bloque, i), hoja_datos(&bloque, i).to_vec()));
                }
            }
        }
        Ok(items)
    }

    /// Reproduce el registro del superbloque y confirma.
    pub(crate) fn reproducir_registro(&mut self) -> R<()> {
        let raiz = self.sb.raiz_log();
        let nivel = self.sb.bytes[sb::NIVEL_LOG];
        let generacion = self.sb.generacion() + 1;
        let mut bloques = Vec::new();
        let raices = self.leer_arbol_registro(raiz, nivel, generacion, &mut bloques)?;
        let mut arboles: Vec<(u64, Vec<(Clave, Vec<u8>)>)> = Vec::new();
        for (k, d) in &raices {
            if k.objeto != objeto::ARBOL_LOG || k.tipo != tipo::RAIZ || d.len() < raiz::TAMANO_VIEJO {
                continue;
            }
            let items = self.leer_arbol_registro(u64_en(d, raiz::BYTENR), d[raiz::NIVEL], u64_en(d, raiz::GENERACION), &mut bloques)?;
            arboles.push((k.desp, items));
        }
        if !self.mapas_listos {
            self.cargar_mapas()?;
        }
        self.empezar()?;
        let r = self.reproducir_adentro(&bloques, &arboles);
        if let Err(e) = r {
            let detalle = self.dano.clone().unwrap_or_else(|| format!("{}", e));
            self.abortar(format!("no se pudo reproducir el registro de árbol: {}", detalle));
            return Err(e);
        }
        self.confirmar()?;
        self.avisos.push(format!("se reprodujo el registro de árbol ({} subvolúmenes, {} bloques)", arboles.len(), bloques.len()));
        Ok(())
    }

    fn reproducir_adentro(&mut self, bloques: &[u64], arboles: &[(u64, Vec<(Clave, Vec<u8>)>)]) -> R<()> {
        let nodo = self.nodo as u64;
        // Los bloques del registro no se pisan hasta confirmar.
        for &b in bloques {
            self.tomar(b, nodo, grupo::METADATOS);
            self.fijar(b, nodo);
        }
        // Extensiones de datos que el registro nombra y el árbol de
        // extensiones no tiene: se reservan y serán nuevas.
        let mut nuevas: BTreeSet<u64> = BTreeSet::new();
        for (_, items) in arboles {
            for (k, d) in items {
                if k.tipo != tipo::DATOS {
                    continue;
                }
                if let Some(e) = ExtensionArchivo::leer(d) {
                    if e.tiene_disco() && !nuevas.contains(&e.disco) && self.buscar_item_extension(e.disco, false, 0, e.bytes_disco)?.is_none() {
                        self.tomar(e.disco, e.bytes_disco, grupo::DATOS);
                        nuevas.insert(e.disco);
                    }
                }
            }
        }
        let mut usadas: BTreeSet<u64> = BTreeSet::new();
        for (s, items) in arboles {
            let s = *s;
            if !self.cargar_raiz(s)? {
                self.avisos.push(format!("el registro tiene cambios del subvolumen {}, que ya no existe; se descartan", s));
                continue;
            }
            self.reproducir_subvol(s, items, &nuevas, &mut usadas)?;
            self.proximo_nodo.remove(&s);
            self.proximo_indice.retain(|(x, _), _| *x != s);
            self.subdirs.retain(|(x, _), _| *x != s);
        }
        Ok(())
    }

    fn reproducir_subvol(&mut self, s: u64, items: &[(Clave, Vec<u8>)], nuevas: &BTreeSet<u64>, usadas: &mut BTreeSet<u64>) -> R<()> {
        let sector = self.sector;
        let mut por_nodo: BTreeMap<u64, Vec<(Clave, Vec<u8>)>> = BTreeMap::new();
        let mut sumas: Vec<(Clave, Vec<u8>)> = Vec::new();
        let mut rangos_dir: BTreeMap<u64, Vec<(u64, u64)>> = BTreeMap::new();
        let mut indices_dir: BTreeMap<u64, Vec<(u64, Vec<u8>)>> = BTreeMap::new();
        for (k, d) in items {
            match k.tipo {
                tipo::SUMA if k.objeto == objeto::SUMAS => sumas.push((*k, d.clone())),
                tipo::DIR_LOG_INDICE if d.len() >= 8 => rangos_dir.entry(k.objeto).or_default().push((k.desp, u64_en(d, 0))),
                tipo::DIR_INDICE => indices_dir.entry(k.objeto).or_default().push((k.desp, d.clone())),
                tipo::INODO | tipo::REF_INODO | tipo::REF_INODO_EXT | tipo::ATRIBUTO_EXT | tipo::DATOS => {
                    por_nodo.entry(k.objeto).or_default().push((*k, d.clone()));
                }
                _ => {}
            }
        }
        let mut contar: BTreeSet<u64> = BTreeSet::new();
        let mut dirs: BTreeSet<u64> = BTreeSet::new();
        // Las horas de los directorios que se tocan quedan como estaban (o
        // como dice el registro): agregar y quitar entradas aquí no es un
        // cambio nuevo.
        let mut horas: BTreeMap<u64, ((u64, u32), (u64, u32))> = BTreeMap::new();
        for (k, d) in items {
            if k.tipo == tipo::INODO && d.len() >= TAMANO_INODO {
                let i = Inodo::leer(d);
                horas.insert(k.objeto, (i.cambio, i.modificacion));
            }
        }
        let mut dirs_previos: Vec<u64> = Vec::new();
        for (k, d) in items {
            match k.tipo {
                tipo::REF_INODO => dirs_previos.push(k.desp),
                tipo::REF_INODO_EXT => {
                    if let Some(rs) = refs_nodo_ext(d) {
                        dirs_previos.extend(rs.iter().map(|r| r.padre));
                    }
                }
                tipo::DIR_INDICE | tipo::DIR_LOG_INDICE => dirs_previos.push(k.objeto),
                _ => {}
            }
        }
        for dir in dirs_previos {
            if horas.contains_key(&dir) {
                continue;
            }
            if let Some(d) = self.item(s, Clave::nueva(dir, tipo::INODO, 0))? {
                if d.len() >= TAMANO_INODO {
                    let i = Inodo::leer(&d);
                    horas.insert(dir, (i.cambio, i.modificacion));
                }
            }
        }
        // 1. Nodos. Primero existen todos (un directorio nuevo puede tener
        // un número mayor que lo que contiene).
        for (&ino, its) in &por_nodo {
            if let Some((_, d)) = its.iter().find(|(k, _)| k.tipo == tipo::INODO) {
                if self.item(s, Clave::nueva(ino, tipo::INODO, 0))?.is_none() {
                    self.insertar_item(s, Clave::nueva(ino, tipo::INODO, 0), d)?;
                }
            }
        }
        for (&ino, its) in &por_nodo {
            let nodo_item = match its.iter().find(|(k, _)| k.tipo == tipo::INODO) {
                Some((_, d)) => d.clone(),
                None => continue,
            };
            let inodo = Inodo::leer(&nodo_item);
            self.poner_item(s, Clave::nueva(ino, tipo::INODO, 0), &nodo_item)?;
            // Extensiones.
            if !inodo.es_directorio() {
                let corte = inodo.tamano.div_ceil(sector) * sector;
                self.quitar_tramos(s, ino, corte, u64::MAX)?;
                for (k, d) in its.iter().filter(|(k, _)| k.tipo == tipo::DATOS) {
                    let e = match ExtensionArchivo::leer(d) {
                        Some(e) => e,
                        None => continue,
                    };
                    let largo = if e.tipo == tipo_extension::EN_LINEA { e.bytes_ram } else { e.bytes };
                    self.quitar_tramos(s, ino, k.desp, k.desp.saturating_add(largo.max(1)))?;
                    if e.tiene_disco() {
                        let primera = nuevas.contains(&e.disco) && usadas.insert(e.disco);
                        self.ref_cambiar(e.disco, e.bytes_disco, false, 0, Backref::Datos(s, ino, k.desp.wrapping_sub(e.desplazamiento)), 1, primera);
                    }
                    self.poner_item(s, *k, d)?;
                }
            } else {
                dirs.insert(ino);
            }
            // Atributos extendidos.
            let viejos = self.claves_entre(s, Clave::nueva(ino, tipo::ATRIBUTO_EXT, 0), Clave::nueva(ino, tipo::ATRIBUTO_EXT, u64::MAX))?;
            for k in viejos {
                self.borrar_item(s, &k)?;
            }
            for (k, d) in its.iter().filter(|(k, _)| k.tipo == tipo::ATRIBUTO_EXT) {
                self.poner_item(s, *k, d)?;
            }
            // Nombres.
            let del_registro = nombres_de_items(its);
            let mut actuales_items = Vec::new();
            self.recorrer(s, Clave::nueva(ino, tipo::REF_INODO, 0), &mut |k, d| {
                if k.objeto != ino || k.tipo > tipo::REF_INODO_EXT {
                    return false;
                }
                actuales_items.push((*k, d.to_vec()));
                true
            })?;
            let actuales = nombres_de_items(&actuales_items);
            for (p, n, _) in &actuales {
                if !del_registro.iter().any(|(rp, rn, _)| rp == p && rn == n) {
                    if !horas.contains_key(p) {
                        if let Some(d) = self.item(s, Clave::nueva(*p, tipo::INODO, 0))? {
                            if d.len() >= TAMANO_INODO {
                                let i = Inodo::leer(&d);
                                horas.insert(*p, (i.cambio, i.modificacion));
                            }
                        }
                    }
                    if let Some((u, _)) = self.buscar_entrada(s, *p, n)? {
                        if u.tipo == tipo::INODO && u.objeto == ino {
                            self.quitar_entrada(s, *p, n)?;
                        }
                    }
                    self.quitar_ref_nodo(s, ino, *p, n)?;
                    dirs.insert(*p);
                }
            }
            let tipo_entrada = entrada_de_tipo(tipo_de_modo(inodo.modo));
            for (p, n, indice) in &del_registro {
                if actuales.iter().any(|(ap, an, _)| ap == p && an == n) {
                    continue;
                }
                if self.item(s, Clave::nueva(*p, tipo::INODO, 0))?.is_none() {
                    self.avisos.push(format!(
                        "registro: el nombre «{}» del nodo {} está en el directorio {}, que no existe; se descarta",
                        String::from_utf8_lossy(n),
                        ino,
                        p
                    ));
                    continue;
                }
                self.liberar_nombre(s, *p, n, &mut contar)?;
                self.agregar_entrada(s, *p, n, Clave::nueva(ino, tipo::INODO, 0), tipo_entrada, *indice)?;
                self.agregar_ref_nodo(s, ino, *p, *indice, n)?;
                dirs.insert(*p);
            }
            contar.insert(ino);
        }
        // 2. Directorios registrados por entradas.
        for (&dir, rangos) in &rangos_dir {
            let en_registro: BTreeSet<u64> = indices_dir.get(&dir).map(|v| v.iter().map(|(i, _)| *i).collect()).unwrap_or_default();
            for &(a, b) in rangos {
                let mut quitar: Vec<(Vec<u8>, Clave)> = Vec::new();
                self.recorrer(s, Clave::nueva(dir, tipo::DIR_INDICE, a), &mut |k, d| {
                    if k.objeto != dir || k.tipo != tipo::DIR_INDICE || k.desp > b {
                        return false;
                    }
                    if !en_registro.contains(&k.desp) {
                        if let Some(es) = entradas(d) {
                            for e in es {
                                quitar.push((e.nombre.to_vec(), e.ubicacion));
                            }
                        }
                    }
                    true
                })?;
                for (n, u) in quitar {
                    if u.tipo != tipo::INODO {
                        self.avisos.push(format!(
                            "registro: la entrada «{}» del directorio {} es un subvolumen y no se quita",
                            String::from_utf8_lossy(&n),
                            dir
                        ));
                        continue;
                    }
                    self.quitar_entrada(s, dir, &n)?;
                    if self.indice_de_ref(s, u.objeto, dir, &n)?.is_some() {
                        self.quitar_ref_nodo(s, u.objeto, dir, &n)?;
                    }
                    contar.insert(u.objeto);
                }
            }
            dirs.insert(dir);
        }
        for (&dir, entradas_log) in &indices_dir {
            if self.item(s, Clave::nueva(dir, tipo::INODO, 0))?.is_none() {
                continue;
            }
            for (indice, d) in entradas_log {
                let es = match entradas(d) {
                    Some(es) => es,
                    None => continue,
                };
                for e in es {
                    if e.ubicacion.tipo != tipo::INODO || self.item(s, Clave::nueva(e.ubicacion.objeto, tipo::INODO, 0))?.is_none() {
                        continue;
                    }
                    if let Some((u, _)) = self.buscar_entrada(s, dir, e.nombre)? {
                        if u == e.ubicacion {
                            continue;
                        }
                    }
                    let nombre = e.nombre.to_vec();
                    self.liberar_nombre(s, dir, &nombre, &mut contar)?;
                    self.agregar_entrada(s, dir, &nombre, e.ubicacion, e.tipo, *indice)?;
                    if self.indice_de_ref(s, e.ubicacion.objeto, dir, &nombre)?.is_none() {
                        self.agregar_ref_nodo(s, e.ubicacion.objeto, dir, *indice, &nombre)?;
                    }
                    contar.insert(e.ubicacion.objeto);
                }
            }
            dirs.insert(dir);
        }
        // 3. Sumas.
        let tam = self.suma.tamano() as u64;
        for (k, d) in sumas {
            let n = d.len() as u64 / tam;
            self.borrar_sumas(k.desp, n * sector)?;
            self.poner_item(objeto::ARBOL_SUMAS, k, &d)?;
        }
        // 4. Enlaces y tamaños.
        for ino in contar {
            let mut i = match self.item(s, Clave::nueva(ino, tipo::INODO, 0))? {
                Some(d) if d.len() >= TAMANO_INODO => Inodo::leer(&d),
                _ => continue,
            };
            let mut its = Vec::new();
            self.recorrer(s, Clave::nueva(ino, tipo::REF_INODO, 0), &mut |k, d| {
                if k.objeto != ino || k.tipo > tipo::REF_INODO_EXT {
                    return false;
                }
                its.push((*k, d.to_vec()));
                true
            })?;
            let n = nombres_de_items(&its).len() as u32;
            i.enlaces = if i.es_directorio() { n.min(1) } else { n };
            self.guardar_inodo(s, ino, &i)?;
            if n == 0 {
                self.dejar_huerfano(s, ino)?;
            }
            if i.es_directorio() {
                dirs.insert(ino);
            }
        }
        for dir in dirs {
            let mut i = match self.item(s, Clave::nueva(dir, tipo::INODO, 0))? {
                Some(d) if d.len() >= TAMANO_INODO => Inodo::leer(&d),
                _ => continue,
            };
            if !i.es_directorio() {
                continue;
            }
            let mut tamano = 0u64;
            self.recorrer(s, Clave::nueva(dir, tipo::DIR_INDICE, 0), &mut |k, d| {
                if k.objeto != dir || k.tipo != tipo::DIR_INDICE {
                    return false;
                }
                if let Some(es) = entradas(d) {
                    for e in es {
                        tamano += 2 * e.nombre.len() as u64;
                    }
                }
                true
            })?;
            let (cambio, modificacion) = horas.get(&dir).copied().unwrap_or((i.cambio, i.modificacion));
            if i.tamano != tamano || i.cambio != cambio || i.modificacion != modificacion {
                i.tamano = tamano;
                i.cambio = cambio;
                i.modificacion = modificacion;
                self.guardar_inodo(s, dir, &i)?;
            }
        }
        Ok(())
    }

    /// Quita el nombre `(dir, nombre)` si está ocupado por un nodo (para
    /// poner otro en su lugar); el nodo que lo tenía se vuelve a contar.
    fn liberar_nombre(&mut self, s: u64, dir: u64, nombre: &[u8], contar: &mut BTreeSet<u64>) -> R<()> {
        if let Some((u, _)) = self.buscar_entrada(s, dir, nombre)? {
            self.quitar_entrada(s, dir, nombre)?;
            if u.tipo == tipo::INODO {
                if self.indice_de_ref(s, u.objeto, dir, nombre)?.is_some() {
                    self.quitar_ref_nodo(s, u.objeto, dir, nombre)?;
                }
                contar.insert(u.objeto);
            }
        }
        Ok(())
    }
}
