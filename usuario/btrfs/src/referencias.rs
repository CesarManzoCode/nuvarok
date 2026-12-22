//! Referencias del árbol de extensiones.
//!
//! Cada extensión (un bloque de árbol o una extensión de datos) tiene en el
//! árbol de extensiones un ítem con su cuenta de referencias, sus banderas y
//! sus referencias inversas: en línea dentro del ítem o como ítems aparte.
//! Durante la transacción los cambios se acumulan aquí (`RefAcumulada`) y se
//! aplican al árbol al confirmar, como hace Btrfs con sus referencias
//! diferidas. Las reglas para mantener las referencias de bloques compartidos
//! por instantáneas (referencias por raíz o «completas» por padre) están en
//! la declaración `btrfs` y en I-034.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::vec::Vec;

use crate::formato::*;
use crate::sumas::hash_ref_datos;
use crate::{AparatoBloques, ErrorArchivos, R, Volumen};

/// Una referencia inversa.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Backref {
    /// Bloque de árbol referido por un bloque del árbol `raíz`.
    Arbol(u64),
    /// Datos referidos por (raíz, nodo, desplazamiento del archivo menos el
    /// de la extensión).
    Datos(u64, u64, u64),
    /// Bloque de árbol referido por el bloque padre (referencia completa).
    ArbolCompartido(u64),
    /// Datos referidos por la hoja padre (referencia completa).
    DatosCompartido(u64),
}

impl Backref {
    fn tipo(&self) -> u8 {
        match self {
            Backref::Arbol(_) => tipo::REF_ARBOL,
            Backref::Datos(..) => tipo::REF_DATOS,
            Backref::ArbolCompartido(_) => tipo::REF_ARBOL_COMPARTIDA,
            Backref::DatosCompartido(_) => tipo::REF_DATOS_COMPARTIDA,
        }
    }

    /// El valor por el que se ordenan las de un mismo tipo (de mayor a menor).
    fn orden(&self) -> u64 {
        match *self {
            Backref::Arbol(r) => r,
            Backref::Datos(r, n, d) => hash_ref_datos(r, n, d),
            Backref::ArbolCompartido(p) | Backref::DatosCompartido(p) => p,
        }
    }

    fn con_cuenta(&self) -> bool {
        matches!(self, Backref::Datos(..) | Backref::DatosCompartido(_))
    }

    fn tamano_en_linea(&self) -> usize {
        match self {
            Backref::Arbol(_) | Backref::ArbolCompartido(_) => 9,
            Backref::Datos(..) => 29,
            Backref::DatosCompartido(_) => 13,
        }
    }

    /// La clave del ítem aparte de esta referencia (para datos, el primer
    /// desplazamiento posible; las colisiones van en los siguientes).
    fn clave(&self, bytenr: u64) -> Clave {
        Clave::nueva(bytenr, self.tipo(), self.orden())
    }
}

/// Lo que cambia de una extensión en la transacción abierta.
#[derive(Clone, Debug)]
pub(crate) struct RefAcumulada {
    pub largo: u64,
    pub arbol: bool,
    pub nivel: u8,
    /// La extensión se asignó en esta transacción (no tiene ítem todavía).
    pub nuevo: bool,
    /// Banderas a encender en el ítem.
    pub banderas: u64,
    /// Para una extensión nueva que reemplaza a otra (balance): el dueño
    /// para las cuotas simples y la generación del ítem que tenía.
    pub heredado: Option<(Option<u64>, u64)>,
    pub deltas: BTreeMap<Backref, i64>,
}

/// Un ítem de extensión leído.
#[derive(Clone, Debug)]
pub(crate) struct ItemExtension {
    pub refs: u64,
    pub generacion: u64,
    pub banderas: u64,
    pub info_arbol: Option<(Clave, u8)>,
    pub dueno: Option<u64>,
    pub en_linea: Vec<(Backref, u64)>,
}

impl ItemExtension {
    pub fn leer(clave: &Clave, d: &[u8]) -> Option<ItemExtension> {
        if d.len() < ITEM_EXTENSION {
            return None;
        }
        let banderas = u64_en(d, 16);
        let mut e = ItemExtension {
            refs: u64_en(d, 0),
            generacion: u64_en(d, 8),
            banderas,
            info_arbol: None,
            dueno: None,
            en_linea: Vec::new(),
        };
        let mut o = ITEM_EXTENSION;
        if banderas & extension::ARBOL != 0 && clave.tipo == tipo::EXTENSION {
            if d.len() < o + INFO_BLOQUE_ARBOL {
                return None;
            }
            e.info_arbol = Some((Clave::leer(d, o), d[o + CLAVE]));
            o += INFO_BLOQUE_ARBOL;
        }
        while o < d.len() {
            let t = d[o];
            match t {
                tipo::REF_DUENO => {
                    if o + 9 > d.len() {
                        return None;
                    }
                    e.dueno = Some(u64_en(d, o + 1));
                    o += 9;
                }
                tipo::REF_ARBOL | tipo::REF_ARBOL_COMPARTIDA => {
                    if o + 9 > d.len() {
                        return None;
                    }
                    let v = u64_en(d, o + 1);
                    e.en_linea.push((if t == tipo::REF_ARBOL { Backref::Arbol(v) } else { Backref::ArbolCompartido(v) }, 1));
                    o += 9;
                }
                tipo::REF_DATOS => {
                    if o + 29 > d.len() {
                        return None;
                    }
                    e.en_linea.push((
                        Backref::Datos(u64_en(d, o + 1), u64_en(d, o + 9), u64_en(d, o + 17)),
                        u32_en(d, o + 25) as u64,
                    ));
                    o += 29;
                }
                tipo::REF_DATOS_COMPARTIDA => {
                    if o + 13 > d.len() {
                        return None;
                    }
                    e.en_linea.push((Backref::DatosCompartido(u64_en(d, o + 1)), u32_en(d, o + 9) as u64));
                    o += 13;
                }
                _ => return None,
            }
        }
        Some(e)
    }

    /// Ordena las referencias en línea como las espera Btrfs: por tipo de
    /// menor a mayor y, dentro de un tipo, por su valor de mayor a menor.
    pub fn ordenar(&mut self) {
        self.en_linea.sort_by(|a, b| a.0.tipo().cmp(&b.0.tipo()).then(b.0.orden().cmp(&a.0.orden())));
    }

    pub fn tamano(&self) -> usize {
        ITEM_EXTENSION
            + if self.info_arbol.is_some() { INFO_BLOQUE_ARBOL } else { 0 }
            + if self.dueno.is_some() { 9 } else { 0 }
            + self.en_linea.iter().map(|(b, _)| b.tamano_en_linea()).sum::<usize>()
    }

    pub fn a_bytes(&self) -> Vec<u8> {
        let mut v = alloc::vec![0u8; self.tamano()];
        poner_u64(&mut v, 0, self.refs);
        poner_u64(&mut v, 8, self.generacion);
        poner_u64(&mut v, 16, self.banderas);
        let mut o = ITEM_EXTENSION;
        if let Some((k, n)) = self.info_arbol {
            k.escribir(&mut v, o);
            v[o + CLAVE] = n;
            o += INFO_BLOQUE_ARBOL;
        }
        if let Some(r) = self.dueno {
            v[o] = tipo::REF_DUENO;
            poner_u64(&mut v, o + 1, r);
            o += 9;
        }
        for (b, c) in &self.en_linea {
            v[o] = b.tipo();
            match *b {
                Backref::Arbol(x) | Backref::ArbolCompartido(x) => poner_u64(&mut v, o + 1, x),
                Backref::Datos(r, n, d) => {
                    poner_u64(&mut v, o + 1, r);
                    poner_u64(&mut v, o + 9, n);
                    poner_u64(&mut v, o + 17, d);
                    poner_u32(&mut v, o + 25, *c as u32);
                }
                Backref::DatosCompartido(p) => {
                    poner_u64(&mut v, o + 1, p);
                    poner_u32(&mut v, o + 9, *c as u32);
                }
            }
            o += b.tamano_en_linea();
        }
        v
    }
}

/// Si el árbol es de un sistema de archivos (subvolumen o instantánea): sus
/// bloques pueden estar compartidos y sus hojas refieren datos.
pub(crate) fn es_arbol_fs(id: u64) -> bool {
    id == objeto::ARBOL_FS || (objeto::PRIMERO_LIBRE..=objeto::ULTIMO_LIBRE).contains(&id) || id == objeto::REUBICACION_DATOS
}

/// Bytes de los datos de una referencia de datos aparte.
fn datos_ref_aparte(b: &Backref, cuenta: u64) -> Vec<u8> {
    match *b {
        Backref::Datos(r, n, d) => {
            let mut v = alloc::vec![0u8; 28];
            poner_u64(&mut v, 0, r);
            poner_u64(&mut v, 8, n);
            poner_u64(&mut v, 16, d);
            poner_u32(&mut v, 24, cuenta as u32);
            v
        }
        Backref::DatosCompartido(_) => (cuenta as u32).to_le_bytes().to_vec(),
        _ => Vec::new(),
    }
}

impl<B: AparatoBloques> Volumen<B> {
    /// Acumula un cambio de referencia de la extensión `bytenr`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn ref_cambiar(&mut self, bytenr: u64, largo: u64, arbol: bool, nivel: u8, b: Backref, delta: i64, nuevo: bool) {
        let e = self.refs.entry(bytenr).or_insert(RefAcumulada {
            largo,
            arbol,
            nivel,
            nuevo: false,
            banderas: 0,
            heredado: None,
            deltas: BTreeMap::new(),
        });
        if nuevo {
            e.nuevo = true;
            e.largo = largo;
            e.arbol = arbol;
            e.nivel = nivel;
        }
        *e.deltas.entry(b).or_insert(0) += delta;
        self.tocar_cuota(bytenr, arbol, nivel, largo, &b);
    }

    /// Una extensión nueva conserva el dueño (cuotas simples) y la
    /// generación de la extensión que reemplaza.
    pub(crate) fn ref_heredar(&mut self, bytenr: u64, dueno: Option<u64>, generacion: u64) {
        if let Some(e) = self.refs.get_mut(&bytenr) {
            e.heredado = Some((dueno, generacion));
        }
    }

    /// El dueño de un bloque de árbol: el de su cabecera.
    fn dueno_bloque(&mut self, bytenr: u64, nivel: u8, deltas: &BTreeMap<Backref, i64>) -> R<u64> {
        if let Some(b) = self.cache.get(&bytenr) {
            return Ok(cab_dueno(b));
        }
        match self.bloque(bytenr, Some(nivel), None) {
            Ok(b) => Ok(cab_dueno(&b)),
            Err(e) => match deltas.keys().find_map(|b| if let Backref::Arbol(r) = b { Some(*r) } else { None }) {
                Some(r) => Ok(r),
                None => Err(e),
            },
        }
    }

    /// Enciende banderas del ítem de un bloque de árbol.
    pub(crate) fn ref_bandera(&mut self, bytenr: u64, nivel: u8, banderas: u64) {
        let nodo = self.nodo as u64;
        let e = self.refs.entry(bytenr).or_insert(RefAcumulada {
            largo: nodo,
            arbol: true,
            nivel,
            nuevo: false,
            banderas: 0,
            heredado: None,
            deltas: BTreeMap::new(),
        });
        e.banderas |= banderas;
    }

    fn metadatos_flacos(&self) -> bool {
        self.sb.incompat() & incompatible::METADATOS_FLACOS != 0
    }

    /// Busca el ítem de extensión de `bytenr`.
    pub(crate) fn buscar_item_extension(&mut self, bytenr: u64, arbol: bool, nivel: u8, largo: u64) -> R<Option<(Clave, Vec<u8>)>> {
        if arbol {
            let k = Clave::nueva(bytenr, tipo::METADATOS, nivel as u64);
            if let Some(d) = self.item(objeto::ARBOL_EXTENSIONES, k)? {
                return Ok(Some((k, d)));
            }
            let k = Clave::nueva(bytenr, tipo::EXTENSION, self.nodo as u64);
            if let Some(d) = self.item(objeto::ARBOL_EXTENSIONES, k)? {
                return Ok(Some((k, d)));
            }
            // Un ítem flaco con otro nivel en la clave.
            if let Some((k, d)) = self.siguiente_o_igual(objeto::ARBOL_EXTENSIONES, Clave::nueva(bytenr, tipo::METADATOS, 0))? {
                if k.objeto == bytenr && k.tipo == tipo::METADATOS {
                    return Ok(Some((k, d)));
                }
            }
            return Ok(None);
        }
        let k = Clave::nueva(bytenr, tipo::EXTENSION, largo);
        if let Some(d) = self.item(objeto::ARBOL_EXTENSIONES, k)? {
            return Ok(Some((k, d)));
        }
        if let Some((k, d)) = self.siguiente_o_igual(objeto::ARBOL_EXTENSIONES, Clave::nueva(bytenr, tipo::EXTENSION, 0))? {
            if k.objeto == bytenr && k.tipo == tipo::EXTENSION {
                return Ok(Some((k, d)));
            }
        }
        Ok(None)
    }

    /// Cuenta de referencias y banderas de un bloque de árbol, con lo
    /// acumulado de la transacción sumado.
    pub(crate) fn info_extension_arbol(&mut self, bytenr: u64, nivel: u8) -> R<(u64, u64)> {
        let (mut refs, mut banderas) = (0i64, 0u64);
        let nuevo = self.refs.get(&bytenr).map(|p| p.nuevo).unwrap_or(false);
        if !nuevo {
            match self.buscar_item_extension(bytenr, true, nivel, self.nodo as u64)? {
                Some((k, d)) => match ItemExtension::leer(&k, &d) {
                    Some(e) => {
                        refs = e.refs as i64;
                        banderas = e.banderas;
                    }
                    None => {
                        return Err(self.danado(
                            "ítem de extensión mal formado",
                            bytenr,
                            format!("el ítem {:?} del árbol de extensiones no se puede leer ({} bytes)", k, d.len()),
                        ));
                    }
                },
                None => {
                    return Err(self.danado(
                        "bloque de árbol sin su ítem en el árbol de extensiones",
                        bytenr,
                        format!("el bloque {:#x} (nivel {}) está en uso y no tiene ítem de extensión", bytenr, nivel),
                    ));
                }
            }
        }
        if let Some(p) = self.refs.get(&bytenr) {
            refs += p.deltas.values().sum::<i64>();
            banderas |= p.banderas;
        }
        Ok((refs.max(0) as u64, banderas))
    }

    /// Suma (`delta` = 1) o resta (-1) las referencias que el bloque `b` tiene
    /// sobre sus hijos (bloques o datos), por raíz o completas (por padre).
    pub(crate) fn cambiar_refs_hijos(&mut self, b: &[u8], completa: bool, delta: i64) -> R<()> {
        let bytenr = cab_bytenr(b);
        let nivel = cab_nivel(b);
        let dueno = cab_dueno(b);
        let n = cab_items(b);
        if nivel == 0 {
            if !es_arbol_fs(dueno) {
                return Ok(());
            }
            for i in 0..n {
                let k = hoja_clave(b, i);
                if k.tipo != tipo::DATOS {
                    continue;
                }
                let fe = match ExtensionArchivo::leer(hoja_datos(b, i)) {
                    Some(fe) => fe,
                    None => continue,
                };
                if !fe.tiene_disco() {
                    continue;
                }
                let br = if completa {
                    Backref::DatosCompartido(bytenr)
                } else {
                    Backref::Datos(dueno, k.objeto, k.desp.wrapping_sub(fe.desplazamiento))
                };
                self.ref_cambiar(fe.disco, fe.bytes_disco, false, 0, br, delta, false);
            }
        } else {
            for i in 0..n {
                let ptr = nodo_ptr(b, i);
                let br = if completa { Backref::ArbolCompartido(bytenr) } else { Backref::Arbol(dueno) };
                self.ref_cambiar(ptr, self.nodo as u64, true, nivel - 1, br, delta, false);
            }
        }
        Ok(())
    }

    /// Ajusta las referencias al copiar el bloque `viejo` (del árbol
    /// `raiz_id`) en `nuevo`: si el viejo está compartido, los hijos ganan la
    /// referencia del nuevo (o el viejo pasa a referencias completas si su
    /// dueño es quien lo copia); si no, las referencias pasan solas.
    pub(crate) fn actualizar_refs_cow(&mut self, raiz_id: u64, viejo: &[u8], nuevo: &[u8], es_raiz: bool) -> R<()> {
        let bytenr = cab_bytenr(viejo);
        let nivel = cab_nivel(viejo);
        let revision_vieja = cab_banderas(viejo) >> 56 < REVISION_MIXTA;
        let reubicado = cab_banderas(viejo) & CABECERA_REUBICACION != 0;
        let puede_compartirse = es_arbol_fs(raiz_id)
            && !es_raiz
            && (cab_generacion(viejo) <= self.raices.get(&raiz_id).map(|r| r.ultima_instantanea()).unwrap_or(0) || reubicado);
        let (refs, banderas) = if puede_compartirse {
            self.info_extension_arbol(bytenr, nivel)?
        } else {
            (1, if revision_vieja { extension::REF_COMPLETA } else { 0 })
        };
        let dueno = cab_dueno(viejo);
        if refs > 1 {
            if dueno == raiz_id && banderas & extension::REF_COMPLETA == 0 {
                self.cambiar_refs_hijos(viejo, true, 1)?;
                self.ref_bandera(bytenr, nivel, extension::REF_COMPLETA);
            } else {
                self.cambiar_refs_hijos(nuevo, false, 1)?;
            }
        } else if banderas & extension::REF_COMPLETA != 0 {
            self.cambiar_refs_hijos(nuevo, false, 1)?;
            self.cambiar_refs_hijos(viejo, true, -1)?;
        }
        Ok(())
    }

    fn max_item_extension(&self) -> usize {
        ((self.nodo - CABECERA) >> 4) - ITEM
    }

    /// Si hay referencias aparte (ítems propios) de esta extensión.
    fn hay_refs_aparte(&mut self, bytenr: u64) -> R<bool> {
        let mut hay = false;
        self.recorrer(objeto::ARBOL_EXTENSIONES, Clave::nueva(bytenr, tipo::REF_ARBOL, 0), &mut |k, _| {
            if k.objeto == bytenr && (tipo::REF_ARBOL..=tipo::REF_DATOS_COMPARTIDA).contains(&k.tipo) {
                hay = true;
            }
            false
        })?;
        Ok(hay)
    }

    /// La clave del ítem aparte de una referencia de datos con hash `h`, si
    /// existe, y su cuenta.
    fn buscar_ref_aparte(&mut self, bytenr: u64, b: &Backref) -> R<Option<(Clave, u64)>> {
        let k = b.clave(bytenr);
        match b {
            Backref::Arbol(_) | Backref::ArbolCompartido(_) => Ok(self.item(objeto::ARBOL_EXTENSIONES, k)?.map(|_| (k, 1))),
            Backref::DatosCompartido(_) => {
                Ok(self.item(objeto::ARBOL_EXTENSIONES, k)?.filter(|d| d.len() >= 4).map(|d| (k, u32_en(&d, 0) as u64)))
            }
            Backref::Datos(r, n, o) => {
                let mut desp = k.desp;
                loop {
                    let kk = Clave::nueva(bytenr, tipo::REF_DATOS, desp);
                    match self.item(objeto::ARBOL_EXTENSIONES, kk)? {
                        None => return Ok(None),
                        Some(d) => {
                            if d.len() >= 28 && u64_en(&d, 0) == *r && u64_en(&d, 8) == *n && u64_en(&d, 16) == *o {
                                return Ok(Some((kk, u32_en(&d, 24) as u64)));
                            }
                        }
                    }
                    desp = desp.wrapping_add(1);
                }
            }
        }
    }

    /// Inserta una referencia aparte nueva.
    fn insertar_ref_aparte(&mut self, bytenr: u64, b: &Backref, cuenta: u64) -> R<()> {
        let mut k = b.clave(bytenr);
        if let Backref::Datos(..) = b {
            while self.item(objeto::ARBOL_EXTENSIONES, k)?.is_some() {
                k.desp = k.desp.wrapping_add(1);
            }
        }
        let d = datos_ref_aparte(b, cuenta);
        self.insertar_item(objeto::ARBOL_EXTENSIONES, k, &d)
    }

    /// Aplica al árbol de extensiones todo lo acumulado. Lo que se aplique
    /// puede dejar más acumuladas (bloques del propio árbol que se copian):
    /// se repite hasta que no quede nada.
    pub(crate) fn aplicar_refs(&mut self) -> R<()> {
        let mut vueltas = 0;
        while !self.refs.is_empty() {
            vueltas += 1;
            if vueltas > 64 {
                return Err(ErrorArchivos::Corrupto { texto: "las referencias acumuladas no terminan de aplicarse", numero: self.refs.len() as u64 });
            }
            let acumuladas = core::mem::take(&mut self.refs);
            for (bytenr, rp) in acumuladas {
                self.aplicar_una(bytenr, rp)?;
            }
        }
        Ok(())
    }

    fn aplicar_una(&mut self, bytenr: u64, rp: RefAcumulada) -> R<()> {
        let suma: i64 = rp.deltas.values().sum();
        let largo = if rp.arbol { self.nodo as u64 } else { rp.largo };
        if rp.nuevo {
            if rp.deltas.values().all(|&d| d == 0) {
                // Se asignó y se soltó en la misma transacción: nunca llegó al
                // árbol y su espacio vuelve enseguida.
                self.devolver_espacio(bytenr, largo);
                if !rp.arbol {
                    self.borrar_sumas(bytenr, largo)?;
                }
                return Ok(());
            }
            if rp.deltas.values().any(|&d| d < 0) || suma <= 0 {
                return Err(ErrorArchivos::Corrupto { texto: "extensión nueva con referencias negativas", numero: bytenr });
            }
            let flacos = self.metadatos_flacos();
            let (clave, info_arbol) = if rp.arbol {
                if flacos {
                    (Clave::nueva(bytenr, tipo::METADATOS, rp.nivel as u64), None)
                } else {
                    let primera = match self.cache.get(&bytenr) {
                        Some(b) => crate::arbol::primera_clave(b),
                        None => Clave::MINIMA,
                    };
                    (Clave::nueva(bytenr, tipo::EXTENSION, self.nodo as u64), Some((primera, rp.nivel)))
                }
            } else {
                (Clave::nueva(bytenr, tipo::EXTENSION, largo), None)
            };
            let simples = self.cuotas_simples.is_some() && self.cuotas_activas;
            let (dueno, generacion) = match rp.heredado {
                Some((d, g)) => (if rp.arbol { None } else { d }, g),
                None => {
                    let d = if simples && !rp.arbol {
                        rp.deltas.iter().find_map(|(b, &d)| match b {
                            Backref::Datos(r, _, _) if d > 0 => Some(*r),
                            _ => None,
                        })
                    } else {
                        None
                    };
                    (d, self.trans)
                }
            };
            if simples {
                let quien = if rp.arbol { Some(self.dueno_bloque(bytenr, rp.nivel, &rp.deltas)?) } else { dueno };
                if let Some(q) = quien {
                    self.delta_cuota_simple(q, generacion, largo as i64);
                }
            }
            let mut item = ItemExtension {
                refs: suma as u64,
                generacion,
                banderas: (if rp.arbol { extension::ARBOL } else { extension::DATOS }) | rp.banderas,
                info_arbol,
                dueno,
                en_linea: Vec::new(),
            };
            let mut aparte: Vec<(Backref, u64)> = Vec::new();
            let max = self.max_item_extension();
            for (b, &d) in rp.deltas.iter() {
                if d == 0 {
                    continue;
                }
                if !b.con_cuenta() && d != 1 {
                    return Err(ErrorArchivos::Corrupto { texto: "referencia de bloque repetida", numero: bytenr });
                }
                if item.tamano() + b.tamano_en_linea() < max {
                    item.en_linea.push((*b, d as u64));
                } else {
                    aparte.push((*b, d as u64));
                }
            }
            item.ordenar();
            self.insertar_item(objeto::ARBOL_EXTENSIONES, clave, &item.a_bytes())?;
            for (b, c) in aparte {
                self.insertar_ref_aparte(bytenr, &b, c)?;
            }
            self.sumar_usado_grupo(bytenr, largo as i64);
            self.bytes_usados = self.bytes_usados.wrapping_add(largo);
            return Ok(());
        }

        let (clave, datos) = match self.buscar_item_extension(bytenr, rp.arbol, rp.nivel, rp.largo)? {
            Some(x) => x,
            None => {
                return Err(self.danado(
                    "extensión en uso sin su ítem en el árbol de extensiones",
                    bytenr,
                    format!(
                        "se quiso cambiar las referencias de la extensión {:#x} ({}, {} bytes) y no tiene ítem",
                        bytenr,
                        if rp.arbol { "bloque de árbol" } else { "datos" },
                        largo
                    ),
                ));
            }
        };
        let mut item = match ItemExtension::leer(&clave, &datos) {
            Some(i) => i,
            None => {
                return Err(self.danado(
                    "ítem de extensión mal formado",
                    bytenr,
                    format!("el ítem {:?} ({} bytes) no se puede leer", clave, datos.len()),
                ));
            }
        };
        let largo = if clave.tipo == tipo::EXTENSION && !rp.arbol { clave.desp } else { largo };
        let mut aparte_existe: Option<bool> = None;
        for (b, &d) in rp.deltas.iter() {
            if d == 0 {
                continue;
            }
            if let Some(pos) = item.en_linea.iter().position(|(x, _)| x == b) {
                let c = item.en_linea[pos].1 as i64 + d;
                if c < 0 || (!b.con_cuenta() && c > 1) {
                    return Err(self.danado(
                        "cuenta de una referencia imposible",
                        bytenr,
                        format!("la referencia {:?} de {:#x} quedaría en {}", b, bytenr, c),
                    ));
                }
                if c == 0 {
                    item.en_linea.remove(pos);
                } else {
                    item.en_linea[pos].1 = c as u64;
                }
                continue;
            }
            if let Some((k, cuenta)) = self.buscar_ref_aparte(bytenr, b)? {
                let c = cuenta as i64 + d;
                if c < 0 || (!b.con_cuenta() && c > 1) {
                    return Err(self.danado(
                        "cuenta de una referencia imposible",
                        bytenr,
                        format!("la referencia aparte {:?} de {:#x} quedaría en {}", b, bytenr, c),
                    ));
                }
                if c == 0 {
                    self.borrar_item(objeto::ARBOL_EXTENSIONES, &k)?;
                } else {
                    let d = datos_ref_aparte(b, c as u64);
                    self.poner_item(objeto::ARBOL_EXTENSIONES, k, &d)?;
                }
                continue;
            }
            if d < 0 {
                return Err(self.danado(
                    "falta una referencia en el árbol de extensiones",
                    bytenr,
                    format!("se quiso quitar la referencia {:?} de la extensión {:#x} y no está", b, bytenr),
                ));
            }
            if !b.con_cuenta() && d != 1 {
                return Err(ErrorArchivos::Corrupto { texto: "referencia de bloque repetida", numero: bytenr });
            }
            let hay_aparte = match aparte_existe {
                Some(h) => h,
                None => {
                    let h = self.hay_refs_aparte(bytenr)?;
                    aparte_existe = Some(h);
                    h
                }
            };
            if !hay_aparte && item.tamano() + b.tamano_en_linea() < self.max_item_extension() {
                item.en_linea.push((*b, d as u64));
            } else {
                self.insertar_ref_aparte(bytenr, b, d as u64)?;
                aparte_existe = Some(true);
            }
        }
        let refs = item.refs as i64 + suma;
        if refs < 0 {
            return Err(self.danado(
                "cuenta de referencias negativa",
                bytenr,
                format!("la extensión {:#x} tenía {} referencias y se quitaron {}", bytenr, item.refs, -suma),
            ));
        }
        item.refs = refs as u64;
        item.banderas |= rp.banderas;
        if item.refs == 0 {
            if !item.en_linea.is_empty() {
                return Err(self.danado(
                    "extensión sin referencias con referencias inversas",
                    bytenr,
                    format!("la extensión {:#x} quedó en 0 y todavía tiene {} referencias en línea", bytenr, item.en_linea.len()),
                ));
            }
            if self.cuotas_simples.is_some() && self.cuotas_activas {
                let quien = if rp.arbol { Some(self.dueno_bloque(bytenr, rp.nivel, &rp.deltas)?) } else { item.dueno };
                if let Some(q) = quien {
                    self.delta_cuota_simple(q, item.generacion, -(largo as i64));
                }
            }
            self.borrar_item(objeto::ARBOL_EXTENSIONES, &clave)?;
            // Referencias aparte que pudieran quedar (no debería haber).
            let restos = self.claves_entre(
                objeto::ARBOL_EXTENSIONES,
                Clave::nueva(bytenr, tipo::REF_ARBOL, 0),
                Clave::nueva(bytenr, tipo::REF_DATOS_COMPARTIDA, u64::MAX),
            )?;
            for k in restos {
                self.borrar_item(objeto::ARBOL_EXTENSIONES, &k)?;
            }
            self.fijar(bytenr, largo);
            self.sumar_usado_grupo(bytenr, -(largo as i64));
            self.bytes_usados = self.bytes_usados.saturating_sub(largo);
            if !rp.arbol {
                self.borrar_sumas(bytenr, largo)?;
            }
        } else {
            item.ordenar();
            self.poner_item(objeto::ARBOL_EXTENSIONES, clave, &item.a_bytes())?;
        }
        Ok(())
    }
}
