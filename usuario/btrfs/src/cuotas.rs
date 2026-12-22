//! Cuotas por grupos (qgroups): cuentas al día en cada confirmación.
//!
//! Cada extensión (bloque de árbol o extensión de datos) pertenece a los
//! subvolúmenes cuyos árboles la alcanzan: sus «raíces». Un grupo de cuota
//! de nivel 0 es un subvolumen; los de nivel mayor reúnen a otros por
//! relaciones. Para cada grupo `Q`, con `M(Q)` los subvolúmenes que
//! contiene:
//! - referido (`rfer`): suma de las extensiones con alguna raíz en `M(Q)`;
//! - exclusivo (`excl`): suma de las extensiones con todas sus raíces en
//!   `M(Q)`.
//!
//! En cada confirmación se toman las extensiones que la transacción tocó
//! (todas las que cambiaron de referencias, más los subárboles enteros
//! cuyo alcance cambia sin que cambien sus cuentas: el del original al hacer
//! una instantánea y el que queda compartido al soltar un subvolumen
//! muerto). Para cada una se calculan las raíces de antes, en lo último
//! confirmado (el superbloque vigente y sus árboles, que siguen intactos
//! porque lo liberado no se reusa hasta confirmar), y las de después, en lo
//! que se confirma; la diferencia se suma a cada grupo. Las raíces se
//! encuentran subiendo por las referencias inversas: una referencia
//! compartida lleva al padre; una con nombre de árbol se resuelve buscando
//! el bloque (o el ítem de datos) en ese árbol (I-034).
//!
//! Si las cuotas están marcadas inconsistentes o con un recuento a medias,
//! o se pide con `recontar_cuotas`, se cuentan de cero recorriendo todo el
//! árbol de extensiones, y se quita la marca.
//!
//! Los límites se guardan tal como están; las cuotas simples (squota) solo
//! se leen (el volumen se monta de solo lectura, como cualquier
//! característica que esta pieza no escribe).

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::vec;
use alloc::vec::Vec;

use crate::referencias::{es_arbol_fs, Backref, ItemExtension};
use crate::{AparatoBloques, ErrorArchivos, Raiz, Volumen};
use crate::formato::*;

type R<T> = Result<T, ErrorArchivos>;

/// Banderas del estado de las cuotas.
const ACTIVAS: u64 = 1 << 0;
const RECONTANDO: u64 = 1 << 1;

/// Bytes de un ítem de información de un grupo de cuota.
const INFO: usize = 40;
/// Bytes de un ítem de límites.
const LIMITE: usize = 40;

/// Una extensión tocada: `(es de árbol, nivel, largo)`.
pub(crate) type Tocada = (bool, u8, u64);

impl<B: AparatoBloques> Volumen<B> {
    /// Al cargar el estado: si hay cuotas activas y si hay que recontarlas.
    pub(crate) fn cargar_cuotas(&mut self) -> R<()> {
        self.cuotas_activas = false;
        self.cuotas_recontar = false;
        self.cuotas_tocadas.clear();
        if !self.raices.contains_key(&objeto::ARBOL_CUOTAS) {
            return Ok(());
        }
        if let Some(d) = self.item(objeto::ARBOL_CUOTAS, Clave::nueva(0, tipo::CUOTA_ESTADO, 0))? {
            if d.len() >= ESTADO_CUOTAS_BANDERAS + 8 {
                let f = u64_en(&d, ESTADO_CUOTAS_BANDERAS);
                let generacion = u64_en(&d, 8);
                self.cuotas_activas = f & ACTIVAS != 0;
                self.cuotas_recontar = f & (cuota::INCONSISTENTE | RECONTANDO) != 0 || generacion != self.sb.generacion();
            }
        }
        Ok(())
    }

    /// Anota una extensión cuyas referencias cambian, si puede contar para
    /// las cuotas.
    pub(crate) fn tocar_cuota(&mut self, bytenr: u64, arbol: bool, nivel: u8, largo: u64, b: &Backref) {
        if !self.cuotas_activas {
            return;
        }
        let cuenta = match b {
            Backref::Arbol(r) | Backref::Datos(r, _, _) => es_arbol_fs(*r),
            Backref::ArbolCompartido(_) | Backref::DatosCompartido(_) => true,
        };
        if cuenta {
            self.cuotas_tocadas.entry(bytenr).or_insert((arbol, nivel, largo));
        }
    }

    /// Anota todo lo que alcanza el subárbol de `bytenr`: bloques y
    /// extensiones de datos.
    pub(crate) fn marcar_subarbol_cuotas(&mut self, bytenr: u64, nivel: u8) -> R<()> {
        if !self.cuotas_activas {
            return Ok(());
        }
        let nodo = self.nodo as u64;
        let mut pila = vec![(bytenr, nivel)];
        let mut vistos = BTreeSet::new();
        while let Some((b, n)) = pila.pop() {
            if !vistos.insert(b) {
                continue;
            }
            self.cuotas_tocadas.entry(b).or_insert((true, n, nodo));
            let bloque = self.bloque(b, Some(n), None)?;
            if n > 0 {
                for i in 0..cab_items(&bloque) {
                    pila.push((nodo_ptr(&bloque, i), n - 1));
                }
                continue;
            }
            for i in 0..cab_items(&bloque) {
                if hoja_clave(&bloque, i).tipo != tipo::DATOS {
                    continue;
                }
                if let Some(e) = ExtensionArchivo::leer(hoja_datos(&bloque, i)) {
                    if e.tiene_disco() {
                        self.cuotas_tocadas.entry(e.disco).or_insert((false, 0, e.bytes_disco));
                    }
                }
            }
        }
        Ok(())
    }

    /// Corre `f` viendo lo último confirmado: los árboles salen del árbol
    /// raíz del superbloque vigente. `f` solo lee.
    pub(crate) fn con_vista_confirmada<T>(&mut self, f: &mut dyn FnMut(&mut Self) -> R<T>) -> R<T> {
        let mut vista = BTreeMap::new();
        vista.insert(
            objeto::ARBOL_RAIZ,
            Raiz {
                id: objeto::ARBOL_RAIZ,
                bytenr: self.sb.raiz(),
                nivel: self.sb.nivel_raiz(),
                clave_item: Clave::nueva(objeto::ARBOL_RAIZ, tipo::RAIZ, 0),
                item: Vec::new(),
                sucia: false,
            },
        );
        let actuales = core::mem::replace(&mut self.raices, vista);
        let r = match self.cargar_raiz(objeto::ARBOL_EXTENSIONES) {
            Ok(_) => f(self),
            Err(e) => Err(e),
        };
        self.raices = actuales;
        r
    }

    /// Las referencias inversas de una extensión (en el árbol de
    /// extensiones de la vista actual), y su nivel si es de árbol.
    fn refs_de(&mut self, bytenr: u64, arbol: bool, nivel: u8, largo: u64) -> R<Option<(Vec<Backref>, u8)>> {
        let (clave, d) = match self.buscar_item_extension(bytenr, arbol, nivel, largo)? {
            Some(x) => x,
            None => return Ok(None),
        };
        let item = match ItemExtension::leer(&clave, &d) {
            Some(i) => i,
            None => return Ok(None),
        };
        let nivel = if clave.tipo == tipo::METADATOS {
            clave.desp as u8
        } else {
            item.info_arbol.map(|(_, n)| n).unwrap_or(nivel)
        };
        let mut v: Vec<Backref> = item.en_linea.iter().map(|(b, _)| *b).collect();
        self.recorrer(objeto::ARBOL_EXTENSIONES, Clave::nueva(bytenr, tipo::REF_ARBOL, 0), &mut |k, d| {
            if k.objeto != bytenr || !(tipo::REF_ARBOL..=tipo::REF_DATOS_COMPARTIDA).contains(&k.tipo) {
                return false;
            }
            match k.tipo {
                tipo::REF_ARBOL => v.push(Backref::Arbol(k.desp)),
                tipo::REF_ARBOL_COMPARTIDA => v.push(Backref::ArbolCompartido(k.desp)),
                tipo::REF_DATOS if d.len() >= 28 => v.push(Backref::Datos(u64_en(d, 0), u64_en(d, 8), u64_en(d, 16))),
                tipo::REF_DATOS_COMPARTIDA => v.push(Backref::DatosCompartido(k.desp)),
                _ => {}
            }
            true
        })?;
        Ok(Some((v, nivel)))
    }

    /// Los subvolúmenes cuyos árboles alcanzan la extensión, en la vista
    /// actual.
    fn raices_de(&mut self, bytenr: u64, t: Tocada, memo: &mut BTreeMap<u64, BTreeSet<u64>>, prof: u32) -> R<BTreeSet<u64>> {
        if let Some(r) = memo.get(&bytenr) {
            return Ok(r.clone());
        }
        let mut out = BTreeSet::new();
        if prof > 2 * NIVELES_MAXIMOS as u32 {
            return Err(self.danado(
                "las referencias inversas no terminan",
                bytenr,
                format!("al buscar a qué subvolúmenes pertenece la extensión {:#x} se subieron más de {} niveles", bytenr, prof),
            ));
        }
        let (arbol, nivel, largo) = t;
        let (refs, nivel) = match self.refs_de(bytenr, arbol, nivel, largo)? {
            Some(x) => x,
            None => {
                memo.insert(bytenr, out.clone());
                return Ok(out);
            }
        };
        let nodo = self.nodo as u64;
        for b in refs {
            match b {
                Backref::ArbolCompartido(p) | Backref::DatosCompartido(p) => {
                    let np = if arbol { nivel + 1 } else { 0 };
                    let r = self.raices_de(p, (true, np, nodo), memo, prof + 1)?;
                    out.extend(r);
                }
                Backref::Arbol(r) => {
                    if !es_arbol_fs(r) || !self.cargar_raiz(r)? {
                        continue;
                    }
                    let (rb, rn) = self.raiz_de(r)?;
                    if rb == bytenr {
                        out.insert(r);
                        continue;
                    }
                    if rn <= nivel {
                        continue;
                    }
                    let b = self.bloque(bytenr, Some(nivel), None)?;
                    if cab_items(&b) == 0 {
                        continue;
                    }
                    let k = if nivel == 0 { hoja_clave(&b, 0) } else { nodo_clave(&b, 0) };
                    drop(b);
                    let (camino, _) = self.buscar_hasta(r, &k, false, nivel + 1)?;
                    let p = camino.pasos[nivel as usize + 1];
                    let pb = self.bloque(p.bytenr, Some(nivel + 1), None)?;
                    if p.slot < cab_items(&pb) && nodo_ptr(&pb, p.slot) == bytenr {
                        drop(pb);
                        let r = self.raices_de(p.bytenr, (true, nivel + 1, nodo), memo, prof + 1)?;
                        out.extend(r);
                    }
                }
                Backref::Datos(r, ino, off) => {
                    if !es_arbol_fs(r) || !self.cargar_raiz(r)? {
                        continue;
                    }
                    let tope = off.saturating_add(largo.max(128 * 1024));
                    let mut claves: Vec<Clave> = Vec::new();
                    self.recorrer(r, Clave::nueva(ino, tipo::DATOS, off), &mut |k, d| {
                        if k.objeto != ino || k.tipo != tipo::DATOS || k.desp > tope {
                            return false;
                        }
                        if let Some(e) = ExtensionArchivo::leer(d) {
                            if e.tiene_disco() && e.disco == bytenr && k.desp.wrapping_sub(e.desplazamiento) == off {
                                claves.push(*k);
                            }
                        }
                        true
                    })?;
                    let mut hojas = BTreeSet::new();
                    for k in claves {
                        let (camino, _) = self.buscar_hasta(r, &k, false, 0)?;
                        hojas.insert(camino.pasos[0].bytenr);
                    }
                    for h in hojas {
                        let r = self.raices_de(h, (true, 0, nodo), memo, prof + 1)?;
                        out.extend(r);
                    }
                }
            }
        }
        memo.insert(bytenr, out.clone());
        Ok(out)
    }

    /// Antes de confirmar: las raíces de antes de cada extensión tocada.
    pub(crate) fn cuotas_antes(&mut self) -> R<BTreeMap<u64, BTreeSet<u64>>> {
        if !self.cuotas_activas || self.cuotas_recontar {
            return Ok(BTreeMap::new());
        }
        let tocadas: Vec<(u64, Tocada)> = self.cuotas_tocadas.iter().map(|(&b, &t)| (b, t)).collect();
        self.con_vista_confirmada(&mut |v| {
            let mut memo = BTreeMap::new();
            let mut viejas = BTreeMap::new();
            for &(b, t) in &tocadas {
                let r = v.raices_de(b, t, &mut memo, 0)?;
                viejas.insert(b, r);
            }
            Ok(viejas)
        })
    }

    /// Después de confirmar los cambios (antes del superbloque): suma las
    /// diferencias a cada grupo de cuota y escribe sus ítems y el estado.
    pub(crate) fn cuotas_despues(&mut self, viejas: BTreeMap<u64, BTreeSet<u64>>) -> R<()> {
        if !self.cuotas_activas {
            self.cuotas_tocadas.clear();
            return Ok(());
        }
        let t = self.trans;
        // Grupos de cuota, sus relaciones y los subvolúmenes que existen.
        let mut grupos: BTreeMap<u64, [u64; 4]> = BTreeMap::new();
        let mut padres: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
        self.recorrer(objeto::ARBOL_CUOTAS, Clave::MINIMA, &mut |k, d| {
            match k.tipo {
                tipo::CUOTA_INFO if d.len() >= INFO => {
                    grupos.insert(k.desp, [u64_en(d, 8), u64_en(d, 16), u64_en(d, 24), u64_en(d, 32)]);
                }
                tipo::CUOTA_RELACION if k.desp >> 48 > k.objeto >> 48 => {
                    padres.entry(k.objeto).or_default().push(k.desp);
                }
                _ => {}
            }
            true
        })?;
        let mut subvols: Vec<u64> = Vec::new();
        self.recorrer(objeto::ARBOL_RAIZ, Clave::MINIMA, &mut |k, _| {
            if k.tipo == tipo::RAIZ && es_arbol_fs(k.objeto) && k.objeto != objeto::REUBICACION_DATOS {
                subvols.push(k.objeto);
            }
            true
        })?;
        // Cada subvolumen tiene su grupo de nivel 0, como lo crea Linux.
        let mut nuevos: Vec<u64> = Vec::new();
        for s in subvols {
            if !grupos.contains_key(&s) {
                grupos.insert(s, [0; 4]);
                nuevos.push(s);
            }
        }
        let antes = grupos.clone();
        // Ancestros de cada grupo (incluido él).
        let mut ancestros_memo: BTreeMap<u64, BTreeSet<u64>> = BTreeMap::new();
        let mut ancestros = |q: u64| -> BTreeSet<u64> {
            if let Some(a) = ancestros_memo.get(&q) {
                return a.clone();
            }
            let mut a = BTreeSet::new();
            let mut pila = vec![q];
            while let Some(x) = pila.pop() {
                if a.insert(x) {
                    if let Some(ps) = padres.get(&x) {
                        pila.extend(ps.iter().copied());
                    }
                }
            }
            ancestros_memo.insert(q, a.clone());
            a
        };
        let recontar = self.cuotas_recontar;
        let tocadas: Vec<(u64, Tocada)> = if recontar {
            for g in grupos.values_mut() {
                *g = [0; 4];
            }
            let mut todas = Vec::new();
            let nodo = self.nodo as u64;
            self.recorrer(objeto::ARBOL_EXTENSIONES, Clave::MINIMA, &mut |k, _| {
                match k.tipo {
                    tipo::METADATOS => todas.push((k.objeto, (true, k.desp as u8, nodo))),
                    tipo::EXTENSION => todas.push((k.objeto, (false, 0, k.desp))),
                    _ => {}
                }
                true
            })?;
            // Los bloques de árbol con ítem no flaco se reconocen al leer
            // sus referencias (el ítem dice que es de árbol).
            let mut v = Vec::with_capacity(todas.len());
            for (b, (arbol, n, l)) in todas {
                if !arbol && l == self.nodo as u64 {
                    if let Some((k, d)) = self.buscar_item_extension(b, false, 0, l)? {
                        if let Some(i) = ItemExtension::leer(&k, &d) {
                            if i.banderas & extension::ARBOL != 0 {
                                v.push((b, (true, i.info_arbol.map(|x| x.1).unwrap_or(0), l)));
                                continue;
                            }
                        }
                    }
                }
                v.push((b, (arbol, n, l)));
            }
            v
        } else {
            self.cuotas_tocadas.iter().map(|(&b, &t)| (b, t)).collect()
        };
        let mut memo = BTreeMap::new();
        let vacio = BTreeSet::new();
        for (b, tt) in tocadas {
            let nuevas = self.raices_de(b, tt, &mut memo, 0)?;
            let previas = if recontar { &vacio } else { viejas.get(&b).unwrap_or(&vacio) };
            if &nuevas == previas {
                continue;
            }
            // El largo que cuenta: el del ítem (el anotado puede ser de un
            // ítem de árbol).
            let largo = if tt.0 { self.nodo as u64 } else { tt.2 };
            let mut afectados = BTreeSet::new();
            let mut anc_previas: Vec<BTreeSet<u64>> = Vec::new();
            let mut anc_nuevas: Vec<BTreeSet<u64>> = Vec::new();
            for &r in previas {
                let a = ancestros(r);
                afectados.extend(a.iter().copied());
                anc_previas.push(a);
            }
            for &r in &nuevas {
                let a = ancestros(r);
                afectados.extend(a.iter().copied());
                anc_nuevas.push(a);
            }
            for q in afectados {
                let g = match grupos.get_mut(&q) {
                    Some(g) => g,
                    None => continue,
                };
                let rfer_antes = anc_previas.iter().any(|a| a.contains(&q));
                let rfer_despues = anc_nuevas.iter().any(|a| a.contains(&q));
                let excl_antes = !anc_previas.is_empty() && anc_previas.iter().all(|a| a.contains(&q));
                let excl_despues = !anc_nuevas.is_empty() && anc_nuevas.iter().all(|a| a.contains(&q));
                let ajustar = |x: &mut u64, antes: bool, despues: bool| {
                    if despues && !antes {
                        *x = x.wrapping_add(largo);
                    } else if antes && !despues {
                        *x = x.wrapping_sub(largo);
                    }
                };
                ajustar(&mut g[0], rfer_antes, rfer_despues);
                ajustar(&mut g[1], rfer_antes, rfer_despues);
                ajustar(&mut g[2], excl_antes, excl_despues);
                ajustar(&mut g[3], excl_antes, excl_despues);
            }
        }
        self.cuotas_tocadas.clear();
        // Ítems.
        for (&q, g) in &grupos {
            let es_nuevo = nuevos.contains(&q);
            if !es_nuevo && antes.get(&q) == Some(g) {
                continue;
            }
            let mut d = vec![0u8; INFO];
            poner_u64(&mut d, 0, t);
            poner_u64(&mut d, 8, g[0]);
            poner_u64(&mut d, 16, g[1]);
            poner_u64(&mut d, 24, g[2]);
            poner_u64(&mut d, 32, g[3]);
            self.poner_item(objeto::ARBOL_CUOTAS, Clave::nueva(0, tipo::CUOTA_INFO, q), &d)?;
            if es_nuevo && self.item(objeto::ARBOL_CUOTAS, Clave::nueva(0, tipo::CUOTA_LIMITE, q))?.is_none() {
                self.insertar_item(objeto::ARBOL_CUOTAS, Clave::nueva(0, tipo::CUOTA_LIMITE, q), &[0u8; LIMITE])?;
            }
        }
        self.modificar_item(objeto::ARBOL_CUOTAS, Clave::nueva(0, tipo::CUOTA_ESTADO, 0), &mut |d| {
            if d.len() >= 32 {
                poner_u64(d, 8, t);
                if recontar {
                    let f = u64_en(d, ESTADO_CUOTAS_BANDERAS) & !(cuota::INCONSISTENTE | RECONTANDO);
                    poner_u64(d, ESTADO_CUOTAS_BANDERAS, f);
                    poner_u64(d, 24, 0);
                }
            }
        })?;
        self.cuotas_recontar = false;
        Ok(())
    }

    /// Vuelve a contar las cuotas de cero y confirma.
    pub fn recontar_cuotas(&mut self) -> Result<(), ErrorArchivos> {
        self.comprobar_escritura()?;
        if !self.cuotas_activas {
            return Err(ErrorArchivos::NoSoportado);
        }
        self.operacion(&mut |v| {
            v.empezar()?;
            v.cuotas_recontar = true;
            Ok(())
        })?;
        self.confirmar()
    }

    /// Los grupos de cuota: `(id, referido, exclusivo)`; el id lleva el
    /// nivel en los 16 bits altos.
    pub fn cuotas(&mut self) -> Result<Vec<(u64, u64, u64)>, ErrorArchivos> {
        let mut v = Vec::new();
        if !self.raices.contains_key(&objeto::ARBOL_CUOTAS) {
            return Ok(v);
        }
        self.recorrer(objeto::ARBOL_CUOTAS, Clave::MINIMA, &mut |k, d| {
            if k.tipo == tipo::CUOTA_INFO && d.len() >= INFO {
                v.push((k.desp, u64_en(d, 8), u64_en(d, 24)));
            }
            true
        })?;
        Ok(v)
    }

    /// Si las cuotas están activas y al día (sin marca de inconsistentes).
    pub fn cuotas_al_dia(&mut self) -> Result<bool, ErrorArchivos> {
        if !self.cuotas_activas {
            return Ok(false);
        }
        match self.item(objeto::ARBOL_CUOTAS, Clave::nueva(0, tipo::CUOTA_ESTADO, 0))? {
            Some(d) if d.len() >= 32 => Ok(u64_en(&d, ESTADO_CUOTAS_BANDERAS) & (cuota::INCONSISTENTE | RECONTANDO) == 0 && u64_en(&d, 8) == self.sb.generacion()),
            _ => Ok(false),
        }
    }
}
