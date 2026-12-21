//! Transacciones: abrir, volver atrás una operación que falló a medias,
//! confirmar y abandonar.
//!
//! Confirmar escribe primero todos los bloques nuevos (que viven en espacio
//! libre: nada de la generación anterior se pisa, porque lo liberado queda
//! fijado hasta después del superbloque), hace `vaciar`, escribe el
//! superbloque con la generación nueva en todas sus copias y vuelve a hacer
//! `vaciar`. Un corte de luz antes del superbloque deja la generación anterior
//! completa; después, la nueva.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::formato::*;
use crate::mapa::Chunk;
use crate::referencias::RefAcumulada;
use crate::{AparatoBloques, ErrorArchivos, Grupo, R, Raiz, Volumen};

/// Lo necesario para dejar el volumen en memoria como estaba antes de una
/// operación.
pub(crate) struct Punto {
    sucios: Vec<(u64, Rc<Vec<u8>>)>,
    trans: u64,
    refs: BTreeMap<u64, RefAcumulada>,
    grupos: BTreeMap<u64, Grupo>,
    mapas_listos: bool,
    fijados: BTreeMap<u64, u64>,
    cursor: [u64; 3],
    arreglo_nuevo: Option<Vec<u8>>,
    chunks: BTreeMap<u64, Chunk>,
    bytes_usados: u64,
    aparato_usados: u64,
    fisicos_usados: Option<BTreeMap<u64, u64>>,
    raices: BTreeMap<u64, Raiz>,
    subdirs: BTreeMap<(u64, u64), u32>,
    proximo_nodo: BTreeMap<u64, u64>,
    proximo_indice: BTreeMap<(u64, u64), u64>,
    cuotas_marcadas: bool,
    subvols_borrados: BTreeSet<u64>,
    contador_uuid: u64,
}

impl<B: AparatoBloques> Volumen<B> {
    /// Abre la transacción si no hay una abierta.
    pub(crate) fn empezar(&mut self) -> R<()> {
        if self.trans != 0 {
            return Ok(());
        }
        self.comprobar_escritura()?;
        self.trans = self.sb.generacion() + 1;
        if !self.mapas_listos {
            if let Err(e) = self.cargar_mapas() {
                self.trans = 0;
                return Err(e);
            }
        }
        // Con cuotas, lo que se escribe aquí no las lleva al día: se marcan
        // inconsistentes para que se vuelvan a contar.
        self.asegurar_metadatos()?;
        if !self.cuotas_marcadas && self.raices.contains_key(&objeto::ARBOL_CUOTAS) {
            self.cuotas_marcadas = true;
            let clave = Clave::nueva(0, tipo::CUOTA_ESTADO, 0);
            self.modificar_item(objeto::ARBOL_CUOTAS, clave, &mut |d| {
                if d.len() >= ESTADO_CUOTAS_BANDERAS + 8 {
                    let f = u64_en(d, ESTADO_CUOTAS_BANDERAS);
                    poner_u64(d, ESTADO_CUOTAS_BANDERAS, f | cuota::INCONSISTENTE);
                }
            })?;
        }
        Ok(())
    }

    pub(crate) fn punto(&self) -> Punto {
        Punto {
            sucios: self.sucios.iter().filter_map(|b| self.cache.get(b).map(|x| (*b, x.clone()))).collect(),
            trans: self.trans,
            refs: self.refs.clone(),
            grupos: self.grupos.clone(),
            mapas_listos: self.mapas_listos,
            fijados: self.fijados.clone(),
            cursor: self.cursor,
            arreglo_nuevo: self.arreglo_nuevo.clone(),
            chunks: self.chunks.clone(),
            bytes_usados: self.bytes_usados,
            aparato_usados: self.aparato_usados,
            fisicos_usados: self.fisicos_usados.clone(),
            raices: self.raices.clone(),
            subdirs: self.subdirs.clone(),
            proximo_nodo: self.proximo_nodo.clone(),
            proximo_indice: self.proximo_indice.clone(),
            cuotas_marcadas: self.cuotas_marcadas,
            subvols_borrados: self.subvols_borrados.clone(),
            contador_uuid: self.contador_uuid,
        }
    }

    /// Deja todo como en el punto (la operación que falló no deja rastro).
    pub(crate) fn volver(&mut self, p: Punto) {
        for b in core::mem::take(&mut self.sucios) {
            self.cache.remove(&b);
        }
        for (b, x) in p.sucios {
            self.sucios.insert(b);
            self.cache.insert(b, x);
        }
        self.trans = p.trans;
        self.refs = p.refs;
        self.grupos = p.grupos;
        self.mapas_listos = p.mapas_listos;
        self.fijados = p.fijados;
        self.cursor = p.cursor;
        self.arreglo_nuevo = p.arreglo_nuevo;
        self.chunks = p.chunks;
        self.bytes_usados = p.bytes_usados;
        self.aparato_usados = p.aparato_usados;
        self.fisicos_usados = p.fisicos_usados;
        self.raices = p.raices;
        self.subdirs = p.subdirs;
        self.proximo_nodo = p.proximo_nodo;
        self.proximo_indice = p.proximo_indice;
        self.cuotas_marcadas = p.cuotas_marcadas;
        self.subvols_borrados = p.subvols_borrados;
        self.contador_uuid = p.contador_uuid;
        self.descomprimida = None;
        self.en_confirmacion = false;
        self.creando_chunk = false;
    }

    /// Corre una operación que modifica: si falla, el volumen en memoria
    /// queda como antes de ella; si terminó bien y hay muchos bloques sucios,
    /// confirma.
    pub(crate) fn operacion<T>(&mut self, f: &mut dyn FnMut(&mut Self) -> R<T>) -> R<T> {
        let p = self.punto();
        let r = match self.asegurar_metadatos() {
            Ok(()) => f(self),
            Err(e) => Err(e),
        };
        match r {
            Ok(v) => {
                if self.sucios.len() >= crate::SUCIOS_PARA_CONFIRMAR {
                    self.confirmar()?;
                }
                Ok(v)
            }
            Err(e) => {
                self.volver(p);
                Err(e)
            }
        }
    }

    /// Abandona la transacción abierta y vuelve a lo último confirmado; el
    /// volumen queda de solo lectura con el motivo.
    pub(crate) fn abortar(&mut self, motivo: String) {
        self.pasar_a_solo_lectura(motivo);
        if let Err(e) = self.cargar_estado() {
            let d = self.dano.clone().unwrap_or_else(|| format!("{}", e));
            self.dano = Some(format!("al volver a lo último confirmado: {}", d));
        }
    }

    /// Escribe los ítems raíz de los árboles que cambiaron. Devuelve si
    /// escribió alguno.
    fn escribir_raices(&mut self) -> R<bool> {
        let t = self.trans;
        let sucias: Vec<u64> = self
            .raices
            .values()
            .filter(|r| r.sucia && r.id != objeto::ARBOL_RAIZ && r.id != objeto::ARBOL_CHUNKS)
            .map(|r| r.id)
            .collect();
        for id in &sucias {
            let (clave, item) = {
                let r = match self.raices.get_mut(id) {
                    Some(r) => r,
                    None => continue,
                };
                r.sucia = false;
                if r.item.len() < raiz::TAMANO {
                    r.item.resize(raiz::TAMANO, 0);
                }
                poner_u64(&mut r.item, raiz::BYTENR, r.bytenr);
                r.item[raiz::NIVEL] = r.nivel;
                poner_u64(&mut r.item, raiz::GENERACION, t);
                poner_u64(&mut r.item, raiz::GENERACION_V2, t);
                (r.clave_item, r.item.clone())
            };
            self.poner_item(objeto::ARBOL_RAIZ, clave, &item)?;
        }
        Ok(!sucias.is_empty())
    }

    /// Confirma la transacción abierta. Si algo falla, vuelve a lo último
    /// confirmado y queda de solo lectura.
    pub(crate) fn confirmar(&mut self) -> R<()> {
        if self.trans == 0 {
            return Ok(());
        }
        self.en_confirmacion = true;
        let r = self.confirmar_adentro();
        self.en_confirmacion = false;
        if let Err(e) = r {
            let detalle = self.dano.clone().unwrap_or_else(|| format!("{}", e));
            self.abortar(format!("falló la confirmación de la transacción {}: {}", self.trans, detalle));
            return Err(e);
        }
        Ok(())
    }

    fn confirmar_adentro(&mut self) -> R<()> {
        let t = self.trans;
        // 0. La raíz del árbol raíz se copia siempre: su generación debe ser
        //    la del superbloque.
        let nivel_raiz = self.raiz_de(objeto::ARBOL_RAIZ)?.1;
        self.buscar_hasta(objeto::ARBOL_RAIZ, &Clave::MINIMA, true, nivel_raiz)?;
        // 1. Referencias, grupos, espacio libre y raíces hasta que no cambie
        //    nada más (cada paso puede copiar bloques y sumar referencias).
        let mut vueltas = 0;
        loop {
            vueltas += 1;
            if vueltas > 100 {
                return Err(self.danado(
                    "la confirmación no se estabiliza",
                    t,
                    format!("después de 100 vueltas sigue habiendo {} referencias acumuladas", self.refs.len()),
                ));
            }
            self.aplicar_refs()?;
            let a = self.escribir_grupos()?;
            let b = self.escribir_espacio_libre()?;
            let c = self.escribir_raices()?;
            if !a && !b && !c && self.refs.is_empty() {
                break;
            }
        }
        // 2. Los bloques nuevos, con su suma.
        let sucios: Vec<u64> = self.sucios.iter().copied().collect();
        for bytenr in &sucios {
            let datos = {
                let rc = match self.cache.get_mut(bytenr) {
                    Some(rc) => rc,
                    None => {
                        return Err(ErrorArchivos::Corrupto { texto: "bloque sucio fuera de la memoria", numero: *bytenr });
                    }
                };
                let b = Rc::make_mut(rc);
                let f = cab_banderas(b) | CABECERA_ESCRITO;
                poner_u64(b, cab::BANDERAS, f);
                let suma = self.suma.calcular(&b[32..]);
                let n = self.suma.tamano();
                b[..32].fill(0);
                b[..n].copy_from_slice(&suma[..n]);
                rc.clone()
            };
            self.escribir_logico(*bytenr, &datos)?;
        }
        // 3. Barrera: todo lo nuevo está en el medio antes del superbloque.
        self.aparato.vaciar().map_err(ErrorArchivos::Bloques)?;
        // 4. El superbloque nuevo, en todas sus copias.
        let nuevo = self.superbloque_nuevo()?;
        let total = self.tamano_aparato().min(u64_en(&nuevo.bytes, sb::APARATO + aparato::TOTAL).max(SUPER_PRINCIPAL + TAMANO_SUPER as u64));
        for &pos in SUPER_COPIAS.iter() {
            if pos + TAMANO_SUPER as u64 > total {
                continue;
            }
            let mut b = nuevo.bytes.clone();
            poner_u64(&mut b, sb::BYTENR, pos);
            let suma = self.suma.calcular(&b[32..TAMANO_SUPER]);
            let n = self.suma.tamano();
            b[..32].fill(0);
            b[..n].copy_from_slice(&suma[..n]);
            self.escribir_fisico(pos, &b)?;
        }
        // 5. Barrera: la generación nueva quedó en el medio.
        self.aparato.vaciar().map_err(ErrorArchivos::Bloques)?;
        // 6. Lo confirmado pasa a ser el estado limpio.
        let mut principal = nuevo.bytes.clone();
        poner_u64(&mut principal, sb::BYTENR, SUPER_PRINCIPAL);
        self.sb = Superbloque::nuevo(principal);
        for b in core::mem::take(&mut self.sucios) {
            self.orden_cache.push_back(b);
        }
        self.trans = 0;
        self.soltar_fijados();
        for r in self.raices.values_mut() {
            r.sucia = false;
        }
        for g in self.grupos.values_mut() {
            g.item_sucio = false;
            g.libre_sucio = false;
        }
        self.arreglo_nuevo = None;
        self.confirmaciones += 1;
        Ok(())
    }

    fn generacion_de_raiz(&mut self, id: u64) -> R<(u64, u64, u8)> {
        let (bytenr, nivel) = match self.raices.get(&id) {
            Some(r) => (r.bytenr, r.nivel),
            None => return Ok((0, 0, 0)),
        };
        let b = self.bloque(bytenr, Some(nivel), None)?;
        Ok((bytenr, cab_generacion(&b), nivel))
    }

    /// El superbloque de la generación que se confirma.
    fn superbloque_nuevo(&mut self) -> R<Superbloque> {
        let t = self.trans;
        let mut b = self.sb.bytes.clone();
        let (raiz, _, nivel_raiz) = self.generacion_de_raiz(objeto::ARBOL_RAIZ)?;
        let (chunks, gen_chunks, nivel_chunks) = self.generacion_de_raiz(objeto::ARBOL_CHUNKS)?;
        poner_u64(&mut b, sb::GENERACION, t);
        poner_u64(&mut b, sb::RAIZ, raiz);
        b[sb::NIVEL_RAIZ] = nivel_raiz;
        poner_u64(&mut b, sb::RAIZ_CHUNKS, chunks);
        b[sb::NIVEL_CHUNKS] = nivel_chunks;
        poner_u64(&mut b, sb::GEN_CHUNKS, gen_chunks);
        poner_u64(&mut b, sb::RAIZ_LOG, 0);
        b[sb::NIVEL_LOG] = 0;
        poner_u64(&mut b, sb::USADOS, self.bytes_usados);
        poner_u64(&mut b, sb::APARATO + aparato::USADOS, self.aparato_usados);
        if self.uuid_al_dia {
            poner_u64(&mut b, sb::GEN_UUID, t);
        }
        if let Some(a) = &self.arreglo_nuevo {
            b[sb::ARREGLO..sb::ARREGLO + ARREGLO_SISTEMA].fill(0);
            b[sb::ARREGLO..sb::ARREGLO + a.len()].copy_from_slice(a);
            poner_u32(&mut b, sb::LARGO_ARREGLO, a.len() as u32);
        }
        // Raíces de respaldo: la ranura que sigue a la de la generación
        // anterior.
        let anterior = self.sb.generacion();
        let mut ranura = 0usize;
        for i in 0..4 {
            let o = sb::RESPALDOS + i * sb::RESPALDO;
            if u64_en(&b, o + 8) == anterior {
                ranura = (i + 1) % 4;
            }
        }
        let mut r = vec![0u8; sb::RESPALDO];
        let (ext, gen_ext, nivel_ext) = self.generacion_de_raiz(objeto::ARBOL_EXTENSIONES)?;
        let (fs, gen_fs, nivel_fs) = self.generacion_de_raiz(objeto::ARBOL_FS)?;
        let (apa, gen_apa, nivel_apa) = self.generacion_de_raiz(objeto::ARBOL_APARATOS)?;
        let (sum, gen_sum, nivel_sum) = self.generacion_de_raiz(objeto::ARBOL_SUMAS)?;
        poner_u64(&mut r, 0, raiz);
        poner_u64(&mut r, 8, t);
        poner_u64(&mut r, 16, chunks);
        poner_u64(&mut r, 24, gen_chunks);
        poner_u64(&mut r, 32, ext);
        poner_u64(&mut r, 40, gen_ext);
        poner_u64(&mut r, 48, fs);
        poner_u64(&mut r, 56, gen_fs);
        poner_u64(&mut r, 64, apa);
        poner_u64(&mut r, 72, gen_apa);
        poner_u64(&mut r, 80, sum);
        poner_u64(&mut r, 88, gen_sum);
        poner_u64(&mut r, 96, u64_en(&b, sb::TOTAL));
        poner_u64(&mut r, 104, self.bytes_usados);
        poner_u64(&mut r, 112, u64_en(&b, sb::APARATOS));
        r[152] = nivel_raiz;
        r[153] = nivel_chunks;
        r[154] = nivel_ext;
        r[155] = nivel_fs;
        r[156] = nivel_apa;
        r[157] = nivel_sum;
        let o = sb::RESPALDOS + ranura * sb::RESPALDO;
        b[o..o + sb::RESPALDO].copy_from_slice(&r);
        Ok(Superbloque::nuevo(b))
    }
}
