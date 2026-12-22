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
//! Cuotas simples (squota, bandera SIMPLE_MODE del estado y característica
//! SIMPLE_QUOTA): cada extensión cuenta para un solo subvolumen, su dueño, y
//! solo si es de la generación en que se activaron o posterior. El dueño de
//! una extensión de datos queda escrito en su ítem (referencia en línea
//! OWNER_REF, la primera); el de un bloque de árbol es el dueño de su
//! cabecera. Al crearse el ítem de una extensión se suma su largo al grupo
//! de su dueño y a sus ancestros (referido y exclusivo por igual), y al
//! quitarse se resta; nada se recorre. Una extensión de datos reubicada por
//! el balance conserva su dueño y su generación, así que la cuenta no
//! cambia. Los grupos de nivel mayor que 0 suman a sus miembros de nivel 0;
//! al cambiar las relaciones se vuelven a sumar.
//!
//! Límites (ítem QGROUP_LIMIT, banderas MAX_RFER y MAX_EXCL): lo que agrega
//! espacio a un subvolumen (escribir datos, crear nodos, nombres o
//! atributos) reserva lo que va a ocupar en su grupo de nivel 0 y en todos
//! sus ancestros: los datos que se asignan y un bloque de árbol por
//! operación. Si con lo reservado en la transacción el referido o el
//! exclusivo de alguno pasara de su límite, la operación falla con
//! `CuotaExcedida` (el grupo que no alcanza) y no deja rastro. Lo reservado
//! se suelta al confirmar, cuando las cuentas ya dicen lo ocupado. Quitar
//! nunca falla por cuota.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::vec;
use alloc::vec::Vec;

use crate::referencias::{es_arbol_fs, Backref, ItemExtension};
use crate::{AparatoBloques, ErrorArchivos, Raiz, Volumen};
use crate::formato::*;

type R<T> = Result<T, ErrorArchivos>;

/// Los grupos que contienen a `q` (incluido él) según el mapa de padres.
fn ancestros_de(padres: &BTreeMap<u64, Vec<u64>>, q: u64) -> BTreeSet<u64> {
    let mut a = BTreeSet::new();
    let mut pila = vec![q];
    while let Some(x) = pila.pop() {
        if a.insert(x) {
            if let Some(ps) = padres.get(&x) {
                pila.extend(ps.iter().copied());
            }
        }
    }
    a
}

/// Cuotas simples: cada grupo de nivel mayor que 0 es la suma de sus
/// miembros de nivel 0 (cada uno una vez, aunque llegue por varios caminos).
pub(crate) fn sumar_superiores(grupos: &mut BTreeMap<u64, [u64; 4]>, padres: &BTreeMap<u64, Vec<u64>>) {
    for (&q, g) in grupos.iter_mut() {
        if q >> 48 != 0 {
            *g = [0; 4];
        }
    }
    let base: Vec<(u64, [u64; 4])> = grupos.iter().filter(|(q, _)| *q >> 48 == 0).map(|(&q, &g)| (q, g)).collect();
    for (q, g) in base {
        for a in ancestros_de(padres, q) {
            if a == q {
                continue;
            }
            if let Some(s) = grupos.get_mut(&a) {
                for i in 0..4 {
                    s[i] = s[i].wrapping_add(g[i]);
                }
            }
        }
    }
}

/// Banderas del estado de las cuotas.
const ACTIVAS: u64 = 1 << 0;
const RECONTANDO: u64 = 1 << 1;
const MODO_SIMPLE: u64 = 1 << 3;

/// Banderas de un ítem de límites.
const LIMITE_REFERIDO: u64 = 1 << 0;
const LIMITE_EXCLUSIVO: u64 = 1 << 1;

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
        self.cuotas_simples = None;
        self.cuotas_tocadas.clear();
        self.cuotas_deltas.clear();
        self.cuotas_reservadas.clear();
        if !self.raices.contains_key(&objeto::ARBOL_CUOTAS) {
            return Ok(());
        }
        if let Some(d) = self.item(objeto::ARBOL_CUOTAS, Clave::nueva(0, tipo::CUOTA_ESTADO, 0))? {
            if d.len() >= ESTADO_CUOTAS_BANDERAS + 8 {
                let f = u64_en(&d, ESTADO_CUOTAS_BANDERAS);
                let generacion = u64_en(&d, 8);
                self.cuotas_activas = f & ACTIVAS != 0;
                if f & MODO_SIMPLE != 0 && self.sb.incompat() & incompatible::CUOTAS_SIMPLES != 0 {
                    if d.len() < 40 {
                        return Err(self.danado(
                            "estado de cuotas simples sin generación de activación",
                            d.len() as u64,
                            format!("el ítem de estado de las cuotas mide {} bytes y con cuotas simples son 40", d.len()),
                        ));
                    }
                    self.cuotas_simples = Some(u64_en(&d, 32));
                } else {
                    self.cuotas_recontar = f & (cuota::INCONSISTENTE | RECONTANDO) != 0 || generacion != self.sb.generacion();
                }
            }
        }
        Ok(())
    }

    /// Si un árbol cuenta para las cuotas (subvolúmenes e instantáneas; no el
    /// de reubicación de datos).
    pub(crate) fn cuenta_para_cuotas(id: u64) -> bool {
        es_arbol_fs(id) && id != objeto::REUBICACION_DATOS && id >> 48 == 0
    }

    /// Cuotas simples: una extensión con dueño `dueno` y generación
    /// `generacion` entra (`bytes` > 0) o sale (< 0) del volumen.
    pub(crate) fn delta_cuota_simple(&mut self, dueno: u64, generacion: u64, bytes: i64) {
        let desde = match self.cuotas_simples {
            Some(g) if self.cuotas_activas => g,
            _ => return,
        };
        if Self::cuenta_para_cuotas(dueno) && generacion >= desde {
            *self.cuotas_deltas.entry(dueno).or_insert(0) += bytes;
        }
    }

    /// Los grupos que contienen al grupo `q` (incluido él), por las
    /// relaciones del árbol de cuotas.
    fn ancestros_cuota(&mut self, q: u64) -> R<Vec<u64>> {
        let mut out = Vec::new();
        let mut pila = vec![q];
        let mut vistos = BTreeSet::new();
        while let Some(x) = pila.pop() {
            if !vistos.insert(x) {
                continue;
            }
            out.push(x);
            self.recorrer(objeto::ARBOL_CUOTAS, Clave::nueva(x, tipo::CUOTA_RELACION, 0), &mut |k, _| {
                if k.objeto != x || k.tipo != tipo::CUOTA_RELACION {
                    return false;
                }
                if k.desp >> 48 > x >> 48 {
                    pila.push(k.desp);
                }
                true
            })?;
        }
        Ok(out)
    }

    /// Reserva `bytes` que el subvolumen `s` va a ocupar: falla con
    /// `CuotaExcedida` si algún grupo que lo contiene pasaría de su límite.
    pub(crate) fn reservar_cuota(&mut self, s: u64, bytes: u64) -> R<()> {
        if !self.cuotas_activas || bytes == 0 || !Self::cuenta_para_cuotas(s) {
            return Ok(());
        }
        let grupos = self.ancestros_cuota(s)?;
        for &q in &grupos {
            let lim = match self.item(objeto::ARBOL_CUOTAS, Clave::nueva(0, tipo::CUOTA_LIMITE, q))? {
                Some(d) if d.len() >= 24 => d,
                _ => continue,
            };
            let banderas = u64_en(&lim, 0);
            if banderas & (LIMITE_REFERIDO | LIMITE_EXCLUSIVO) == 0 {
                continue;
            }
            let (rfer, excl) = match self.item(objeto::ARBOL_CUOTAS, Clave::nueva(0, tipo::CUOTA_INFO, q))? {
                Some(d) if d.len() >= INFO => (u64_en(&d, 8), u64_en(&d, 24)),
                _ => (0, 0),
            };
            let reservado = self.cuotas_reservadas.get(&q).copied().unwrap_or(0);
            let pasa = |actual: u64, maximo: u64| actual.saturating_add(reservado).saturating_add(bytes) > maximo;
            if (banderas & LIMITE_REFERIDO != 0 && pasa(rfer, u64_en(&lim, 8)))
                || (banderas & LIMITE_EXCLUSIVO != 0 && pasa(excl, u64_en(&lim, 16)))
            {
                return Err(ErrorArchivos::CuotaExcedida { grupo: q });
            }
        }
        for q in grupos {
            *self.cuotas_reservadas.entry(q).or_insert(0) += bytes;
        }
        Ok(())
    }

    /// Anota una extensión cuyas referencias cambian, si puede contar para
    /// las cuotas.
    pub(crate) fn tocar_cuota(&mut self, bytenr: u64, arbol: bool, nivel: u8, largo: u64, b: &Backref) {
        if !self.cuotas_activas || self.cuotas_simples.is_some() {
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
        if !self.cuotas_activas || self.cuotas_simples.is_some() {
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
        if !self.cuotas_activas || self.cuotas_recontar || self.cuotas_simples.is_some() {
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
        if self.cuotas_simples.is_some() {
            return self.cuotas_simples_despues();
        }
        let (mut grupos, padres, nuevos) = self.grupos_cuota()?;
        let antes = grupos.clone();
        // Ancestros de cada grupo (incluido él).
        let mut ancestros_memo: BTreeMap<u64, BTreeSet<u64>> = BTreeMap::new();
        let mut ancestros = |q: u64| -> BTreeSet<u64> {
            if let Some(a) = ancestros_memo.get(&q) {
                return a.clone();
            }
            let a = ancestros_de(&padres, q);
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
        self.escribir_grupos_cuota(&grupos, &antes, &nuevos, recontar)
    }

    /// Los grupos de cuota con sus cuatro cuentas, los padres de cada uno y
    /// los grupos de nivel 0 que faltan para subvolúmenes que existen (se
    /// agregan en cero, como los crea Linux).
    pub(crate) fn grupos_cuota(&mut self) -> R<(BTreeMap<u64, [u64; 4]>, BTreeMap<u64, Vec<u64>>, Vec<u64>)> {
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
            if k.tipo == tipo::RAIZ && Self::cuenta_para_cuotas(k.objeto) {
                subvols.push(k.objeto);
            }
            true
        })?;
        let mut nuevos: Vec<u64> = Vec::new();
        for s in subvols {
            if !grupos.contains_key(&s) {
                grupos.insert(s, [0; 4]);
                nuevos.push(s);
            }
        }
        Ok((grupos, padres, nuevos))
    }

    /// Escribe los ítems de los grupos que cambiaron (y los nuevos, con sus
    /// límites en cero) y la generación del estado; si se contó de cero,
    /// quita las marcas de inconsistentes y de recuento.
    fn escribir_grupos_cuota(&mut self, grupos: &BTreeMap<u64, [u64; 4]>, antes: &BTreeMap<u64, [u64; 4]>, nuevos: &[u64], recontar: bool) -> R<()> {
        let t = self.trans;
        for (&q, g) in grupos {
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

    /// Cuotas simples, al confirmar: suma lo que ganó o perdió cada dueño a
    /// su grupo de nivel 0 (o, si se pidió, cuenta de cero desde el árbol de
    /// extensiones) y vuelve a sumar los grupos de nivel mayor desde sus
    /// miembros de nivel 0.
    fn cuotas_simples_despues(&mut self) -> R<()> {
        let (mut grupos, padres, nuevos) = self.grupos_cuota()?;
        let antes = grupos.clone();
        let deltas = core::mem::take(&mut self.cuotas_deltas);
        let recontar = self.cuotas_recontar;
        if recontar {
            let cuentas = self.cuotas_simples_de_cero()?;
            for (&q, g) in grupos.iter_mut() {
                if q >> 48 == 0 {
                    let c = cuentas.get(&q).copied().unwrap_or(0);
                    *g = [c; 4];
                }
            }
        } else {
            for (dueno, d) in deltas {
                if let Some(g) = grupos.get_mut(&dueno) {
                    for x in g.iter_mut() {
                        *x = (*x as i64).wrapping_add(d) as u64;
                    }
                }
            }
        }
        sumar_superiores(&mut grupos, &padres);
        self.escribir_grupos_cuota(&grupos, &antes, &nuevos, recontar)
    }

    /// Cuotas simples contadas de cero: lo que tiene cada dueño según el
    /// árbol de extensiones (extensiones de datos por su OWNER_REF, bloques
    /// de árbol por el dueño de su cabecera, solo las de la generación de
    /// activación o posteriores).
    pub(crate) fn cuotas_simples_de_cero(&mut self) -> R<BTreeMap<u64, u64>> {
        let desde = self.cuotas_simples.unwrap_or(0);
        let mut items: Vec<(Clave, Vec<u8>)> = Vec::new();
        self.recorrer(objeto::ARBOL_EXTENSIONES, Clave::MINIMA, &mut |k, d| {
            if k.tipo == tipo::EXTENSION || k.tipo == tipo::METADATOS {
                items.push((*k, d.to_vec()));
            }
            true
        })?;
        let nodo = self.nodo as u64;
        let mut cuentas: BTreeMap<u64, u64> = BTreeMap::new();
        for (k, d) in items {
            let item = match ItemExtension::leer(&k, &d) {
                Some(i) => i,
                None => continue,
            };
            if item.generacion < desde {
                continue;
            }
            let es_arbol = k.tipo == tipo::METADATOS || item.banderas & extension::ARBOL != 0;
            let (dueno, largo) = if es_arbol {
                let nivel = if k.tipo == tipo::METADATOS { k.desp as u8 } else { item.info_arbol.map(|x| x.1).unwrap_or(0) };
                let b = self.bloque(k.objeto, Some(nivel), None)?;
                (cab_dueno(&b), nodo)
            } else {
                match item.dueno {
                    Some(o) => (o, k.desp),
                    None => continue,
                }
            };
            if Self::cuenta_para_cuotas(dueno) {
                *cuentas.entry(dueno).or_insert(0) += largo;
            }
        }
        Ok(cuentas)
    }

    /// Vuelve a contar las cuotas de cero y confirma (con cuotas simples,
    /// desde los dueños que dice el árbol de extensiones).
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

    /// Si las cuotas activas son simples (squota).
    pub fn cuotas_son_simples(&self) -> bool {
        self.cuotas_activas && self.cuotas_simples.is_some()
    }

    /// Comprueba que las cuotas estén activas y abre la transacción.
    fn preparar_cambio_cuotas(&mut self) -> R<()> {
        self.comprobar_escritura()?;
        if !self.cuotas_activas {
            return Err(ErrorArchivos::NoSoportado);
        }
        Ok(())
    }

    /// Los límites de un grupo de cuota: `(máximo referido, máximo
    /// exclusivo)`, `None` donde no hay límite.
    pub fn limite_cuota(&mut self, grupo: u64) -> Result<(Option<u64>, Option<u64>), ErrorArchivos> {
        if !self.raices.contains_key(&objeto::ARBOL_CUOTAS) {
            return Err(ErrorArchivos::NoSoportado);
        }
        if self.item(objeto::ARBOL_CUOTAS, Clave::nueva(0, tipo::CUOTA_INFO, grupo))?.is_none() {
            return Err(ErrorArchivos::NoExiste);
        }
        Ok(match self.item(objeto::ARBOL_CUOTAS, Clave::nueva(0, tipo::CUOTA_LIMITE, grupo))? {
            Some(d) if d.len() >= 24 => {
                let f = u64_en(&d, 0);
                (
                    if f & LIMITE_REFERIDO != 0 { Some(u64_en(&d, 8)) } else { None },
                    if f & LIMITE_EXCLUSIVO != 0 { Some(u64_en(&d, 16)) } else { None },
                )
            }
            _ => (None, None),
        })
    }

    /// Pone (o quita, con `None`) los límites de referido y exclusivo de un
    /// grupo de cuota, y confirma. Las demás banderas del ítem se conservan.
    pub fn poner_limite_cuota(&mut self, grupo: u64, max_referido: Option<u64>, max_exclusivo: Option<u64>) -> Result<(), ErrorArchivos> {
        self.preparar_cambio_cuotas()?;
        self.operacion(&mut |v| {
            v.empezar()?;
            if v.item(objeto::ARBOL_CUOTAS, Clave::nueva(0, tipo::CUOTA_INFO, grupo))?.is_none() {
                return Err(ErrorArchivos::NoExiste);
            }
            let clave = Clave::nueva(0, tipo::CUOTA_LIMITE, grupo);
            let mut d = match v.item(objeto::ARBOL_CUOTAS, clave)? {
                Some(d) if d.len() >= LIMITE => d,
                _ => vec![0u8; LIMITE],
            };
            let mut f = u64_en(&d, 0) & !(LIMITE_REFERIDO | LIMITE_EXCLUSIVO);
            if let Some(m) = max_referido {
                f |= LIMITE_REFERIDO;
                poner_u64(&mut d, 8, m);
            } else {
                poner_u64(&mut d, 8, 0);
            }
            if let Some(m) = max_exclusivo {
                f |= LIMITE_EXCLUSIVO;
                poner_u64(&mut d, 16, m);
            } else {
                poner_u64(&mut d, 16, 0);
            }
            poner_u64(&mut d, 0, f);
            v.poner_item(objeto::ARBOL_CUOTAS, clave, &d)
        })?;
        self.confirmar()
    }

    /// Crea un grupo de cuota vacío (sin límites), y confirma.
    pub fn crear_grupo_cuota(&mut self, grupo: u64) -> Result<(), ErrorArchivos> {
        self.preparar_cambio_cuotas()?;
        self.operacion(&mut |v| {
            v.empezar()?;
            if v.item(objeto::ARBOL_CUOTAS, Clave::nueva(0, tipo::CUOTA_INFO, grupo))?.is_some() {
                return Err(ErrorArchivos::YaExiste);
            }
            let mut d = vec![0u8; INFO];
            poner_u64(&mut d, 0, v.trans);
            v.insertar_item(objeto::ARBOL_CUOTAS, Clave::nueva(0, tipo::CUOTA_INFO, grupo), &d)?;
            v.poner_item(objeto::ARBOL_CUOTAS, Clave::nueva(0, tipo::CUOTA_LIMITE, grupo), &[0u8; LIMITE])
        })?;
        self.confirmar()
    }

    /// Quita un grupo de cuota con sus límites y sus relaciones con los
    /// grupos que lo contienen, y confirma. No se quita el grupo de un
    /// subvolumen que existe ni uno que todavía tiene miembros.
    pub fn quitar_grupo_cuota(&mut self, grupo: u64) -> Result<(), ErrorArchivos> {
        self.preparar_cambio_cuotas()?;
        self.operacion(&mut |v| {
            v.empezar()?;
            if v.item(objeto::ARBOL_CUOTAS, Clave::nueva(0, tipo::CUOTA_INFO, grupo))?.is_none() {
                return Err(ErrorArchivos::NoExiste);
            }
            if grupo >> 48 == 0 && v.cargar_raiz(grupo)? {
                return Err(ErrorArchivos::Ocupado);
            }
            let mut relaciones: Vec<u64> = Vec::new();
            v.recorrer(objeto::ARBOL_CUOTAS, Clave::nueva(grupo, tipo::CUOTA_RELACION, 0), &mut |k, _| {
                if k.objeto != grupo || k.tipo != tipo::CUOTA_RELACION {
                    return false;
                }
                relaciones.push(k.desp);
                true
            })?;
            if relaciones.iter().any(|&o| o >> 48 < grupo >> 48) {
                return Err(ErrorArchivos::DirectorioNoVacio);
            }
            for o in relaciones {
                v.borrar_item(objeto::ARBOL_CUOTAS, &Clave::nueva(grupo, tipo::CUOTA_RELACION, o))?;
                v.borrar_item(objeto::ARBOL_CUOTAS, &Clave::nueva(o, tipo::CUOTA_RELACION, grupo))?;
            }
            v.borrar_item(objeto::ARBOL_CUOTAS, &Clave::nueva(0, tipo::CUOTA_INFO, grupo))?;
            v.borrar_item(objeto::ARBOL_CUOTAS, &Clave::nueva(0, tipo::CUOTA_LIMITE, grupo))?;
            v.cuotas_reservadas.remove(&grupo);
            v.cuotas_recontar = v.cuotas_simples.is_none();
            Ok(())
        })?;
        self.confirmar()
    }

    /// Hace a `hijo` miembro de `padre` (de nivel mayor), y confirma. Las
    /// cuentas se ponen al día en la confirmación: con cuotas simples, los
    /// grupos de nivel mayor se vuelven a sumar; con las de siempre, se
    /// cuentan de cero.
    pub fn relacionar_cuotas(&mut self, hijo: u64, padre: u64) -> Result<(), ErrorArchivos> {
        self.cambiar_relacion_cuotas(hijo, padre, true)
    }

    /// Quita a `hijo` de `padre`, y confirma (las cuentas, como en
    /// `relacionar_cuotas`).
    pub fn separar_cuotas(&mut self, hijo: u64, padre: u64) -> Result<(), ErrorArchivos> {
        self.cambiar_relacion_cuotas(hijo, padre, false)
    }

    fn cambiar_relacion_cuotas(&mut self, hijo: u64, padre: u64, unir: bool) -> R<()> {
        self.preparar_cambio_cuotas()?;
        if padre >> 48 <= hijo >> 48 {
            return Err(ErrorArchivos::ArgumentoInvalido);
        }
        self.operacion(&mut |v| {
            v.empezar()?;
            for q in [hijo, padre] {
                if v.item(objeto::ARBOL_CUOTAS, Clave::nueva(0, tipo::CUOTA_INFO, q))?.is_none() {
                    return Err(ErrorArchivos::NoExiste);
                }
            }
            let k1 = Clave::nueva(hijo, tipo::CUOTA_RELACION, padre);
            let k2 = Clave::nueva(padre, tipo::CUOTA_RELACION, hijo);
            let existe = v.item(objeto::ARBOL_CUOTAS, k1)?.is_some();
            if unir {
                if existe {
                    return Err(ErrorArchivos::YaExiste);
                }
                v.insertar_item(objeto::ARBOL_CUOTAS, k1, &[])?;
                v.poner_item(objeto::ARBOL_CUOTAS, k2, &[])?;
            } else {
                if !existe {
                    return Err(ErrorArchivos::NoExiste);
                }
                v.borrar_item(objeto::ARBOL_CUOTAS, &k1)?;
                v.borrar_item(objeto::ARBOL_CUOTAS, &k2)?;
            }
            v.cuotas_recontar = v.cuotas_simples.is_none();
            Ok(())
        })?;
        self.confirmar()
    }
}
