//! Balance: reubicar grupos de bloques.
//!
//! Reubicar un grupo es dejarlo vacío y quitarlo, con su chunk y sus
//! extensiones de aparato; lo que tenía queda en otros grupos (en chunks
//! nuevos si hace falta, con el perfil de su tipo). El balance reubica todos
//! los grupos que había al empezar.
//!
//! Cómo se vacía un grupo:
//! 1. Se cierra: no se asigna nada nuevo en él.
//! 2. Datos: cada extensión del grupo se copia una vez a un lugar nuevo
//!    (leída con sus sumas, reparando con otra copia si hace falta) con sus
//!    sumas, y cada ítem de extensión de archivo que la nombra, en cualquier
//!    árbol, pasa a nombrar la copia; las referencias se mueven una por una.
//! 3. Árboles: cada bloque de árbol del grupo se copia al escribir (CoW)
//!    desde cada árbol que lo alcanza; el bloque nuevo cae fuera del grupo.
//! 4. Se confirma; cuando el grupo ya no tiene nada usado se quitan su
//!    ítem, su espacio libre escrito, su chunk (también del arreglo del
//!    superbloque si es del sistema) y sus extensiones de aparato.
//!
//! Lo compartido entre instantáneas se reubica desde cada una: los bloques de
//! árbol compartidos dejan de estarlo (cada árbol queda con su copia).

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::vec;
use alloc::vec::Vec;

use crate::espacio::quitar_rango;
use crate::formato::*;
use crate::referencias::{es_arbol_fs, Backref};
use crate::{AparatoBloques, ErrorArchivos, Volumen};

type R<T> = Result<T, ErrorArchivos>;

/// Posición del inicio en disco dentro de un ítem de extensión de archivo.
const EXT_DISCO: usize = 21;

/// Lo que hizo un balance.
#[derive(Clone, Debug, Default)]
pub struct InformeBalance {
    /// Grupos reubicados (y quitados).
    pub grupos: u64,
    /// Extensiones de datos copiadas.
    pub extensiones_datos: u64,
    /// Bytes de datos copiados.
    pub bytes_datos: u64,
    /// Bloques de árbol copiados (uno por cada árbol que los alcanzaba).
    pub bloques_arbol: u64,
}

impl<B: AparatoBloques> Volumen<B> {
    /// Reubica todos los grupos de bloques del volumen.
    pub fn balancear(&mut self) -> Result<InformeBalance, ErrorArchivos> {
        self.comprobar_escritura()?;
        self.preparar_balance()?;
        let grupos: Vec<u64> = self.grupos.keys().copied().collect();
        let mut inf = InformeBalance::default();
        for g in grupos {
            if self.grupos.contains_key(&g) {
                self.reubicar_adentro(g, &mut inf)?;
            }
        }
        Ok(inf)
    }

    /// Reubica un grupo de bloques (por su dirección lógica de inicio).
    pub fn reubicar_grupo(&mut self, inicio: u64) -> Result<InformeBalance, ErrorArchivos> {
        self.comprobar_escritura()?;
        self.preparar_balance()?;
        if !self.grupos.contains_key(&inicio) {
            return Err(ErrorArchivos::ArgumentoInvalido);
        }
        let mut inf = InformeBalance::default();
        self.reubicar_adentro(inicio, &mut inf)?;
        Ok(inf)
    }

    /// Los grupos de bloques: `(inicio, largo, usado, banderas)`.
    pub fn grupos_de_bloques(&mut self) -> Result<Vec<(u64, u64, u64, u64)>, ErrorArchivos> {
        if !self.mapas_listos {
            self.cargar_mapas()?;
        }
        Ok(self.grupos.values().map(|g| (g.inicio, g.largo, g.usado, g.banderas)).collect())
    }

    /// Deja confirmado lo acumulado antes de empezar.
    pub(crate) fn preparar_balance(&mut self) -> R<()> {
        if !self.mapas_listos {
            self.cargar_mapas()?;
        }
        self.confirmar()
    }

    pub(crate) fn reubicar_adentro(&mut self, inicio: u64, inf: &mut InformeBalance) -> R<()> {
        self.cerrados.insert(inicio);
        let r = self.vaciar_grupo(inicio, inf);
        if r.is_err() {
            self.cerrados.remove(&inicio);
            return r;
        }
        let r = self.operacion(&mut |v| v.quitar_grupo(inicio));
        self.cerrados.remove(&inicio);
        r?;
        self.confirmar()?;
        inf.grupos += 1;
        Ok(())
    }

    fn vaciar_grupo(&mut self, inicio: u64, inf: &mut InformeBalance) -> R<()> {
        let (largo, banderas) = {
            let g = &self.grupos[&inicio];
            (g.largo, g.banderas)
        };
        // Lugar fuera del grupo para lo que tiene.
        self.operacion(&mut |v| {
            v.empezar()?;
            let usado = v.grupos[&inicio].usado;
            let tipo = banderas & grupo::TIPOS;
            if v.libre_fuera(tipo, inicio) < usado + 4 * crate::espacio::RESERVA_NODOS * v.nodo as u64 {
                match v.nuevo_chunk(tipo) {
                    Ok(()) | Err(ErrorArchivos::SinEspacio) => {}
                    Err(e) => return Err(e),
                }
            }
            if v.cache_v1_activa() || !v.arbol_libre {
                v.quitar_cache_v1(inicio)?;
            }
            Ok(())
        })?;
        for vuelta in 0..4 {
            if banderas & grupo::DATOS != 0 {
                self.mover_datos(inicio, largo, inf)?;
            }
            self.mover_bloques_arbol(inicio, largo, inf)?;
            self.confirmar()?;
            if self.grupos[&inicio].usado == 0 {
                return Ok(());
            }
            if vuelta == 3 {
                break;
            }
        }
        // Lo que quedó, para decirlo completo.
        let mut quedan: Vec<(u64, u64)> = Vec::new();
        self.recorrer(objeto::ARBOL_EXTENSIONES, Clave::nueva(inicio, 0, 0), &mut |k, _| {
            if k.objeto >= inicio + largo {
                return false;
            }
            if k.tipo == tipo::EXTENSION || k.tipo == tipo::METADATOS {
                quedan.push((k.objeto, k.desp));
            }
            quedan.len() < 16
        })?;
        let usado = self.grupos[&inicio].usado;
        Err(self.danado(
            "el grupo no se pudo vaciar",
            inicio,
            format!(
                "después de cuatro vueltas el grupo en {:#x} sigue con {} bytes usados; extensiones que quedan (clave objeto, desplazamiento): {:x?}",
                inicio, usado, quedan
            ),
        ))
    }

    /// Bytes libres de grupos abiertos del tipo, sin contar el grupo
    /// `fuera`.
    fn libre_fuera(&self, tipo: u64, fuera: u64) -> u64 {
        self.grupos
            .values()
            .filter(|g| g.banderas & tipo != 0 && g.inicio != fuera && !self.cerrados.contains(&g.inicio))
            .map(|g| g.libres.values().sum::<u64>())
            .sum()
    }

    /// Los árboles que pueden tener ítems de extensión de archivo.
    fn arboles_con_datos(&mut self) -> R<Vec<u64>> {
        let mut ids = vec![objeto::ARBOL_RAIZ];
        self.recorrer(objeto::ARBOL_RAIZ, Clave::MINIMA, &mut |k, _| {
            if k.tipo == tipo::RAIZ && es_arbol_fs(k.objeto) && !ids.contains(&k.objeto) {
                ids.push(k.objeto);
            }
            true
        })?;
        Ok(ids)
    }

    /// Todos los árboles: el raíz, el de chunks y los del árbol raíz.
    fn todos_los_arboles(&mut self) -> R<Vec<u64>> {
        let mut ids = vec![objeto::ARBOL_RAIZ, objeto::ARBOL_CHUNKS];
        self.recorrer(objeto::ARBOL_RAIZ, Clave::MINIMA, &mut |k, _| {
            if k.tipo == tipo::RAIZ && !ids.contains(&k.objeto) {
                ids.push(k.objeto);
            }
            true
        })?;
        Ok(ids)
    }

    fn mover_datos(&mut self, inicio: u64, largo: u64, inf: &mut InformeBalance) -> R<()> {
        let fin = inicio + largo;
        let mut nuevos: BTreeMap<u64, u64> = BTreeMap::new();
        for s in self.arboles_con_datos()? {
            if !self.cargar_raiz(s)? {
                continue;
            }
            let mut items: Vec<(Clave, ExtensionArchivo)> = Vec::new();
            self.recorrer(s, Clave::MINIMA, &mut |k, d| {
                if k.tipo == tipo::DATOS {
                    if let Some(e) = ExtensionArchivo::leer(d) {
                        if e.tiene_disco() && e.disco >= inicio && e.disco < fin {
                            items.push((*k, e));
                        }
                    }
                }
                true
            })?;
            for (k, e) in items {
                self.operacion(&mut |v| {
                    v.empezar()?;
                    let base = k.desp.wrapping_sub(e.desplazamiento);
                    let br = Backref::Datos(s, k.objeto, base);
                    let (nuevo, primera) = match nuevos.get(&e.disco) {
                        Some(&n) => (n, false),
                        None => {
                            let n = v.copiar_extension(e.disco, e.bytes_disco, (s, k.objeto))?;
                            (n, true)
                        }
                    };
                    let hecho = v.modificar_item(s, k, &mut |d| {
                        if d.len() >= EXT_DISCO + 8 {
                            poner_u64(d, EXT_DISCO, nuevo);
                        }
                    })?;
                    if !hecho {
                        return Err(v.danado(
                            "un ítem de extensión desapareció durante el balance",
                            k.objeto,
                            format!("árbol {}, clave {:?}", s, k),
                        ));
                    }
                    v.ref_cambiar(e.disco, e.bytes_disco, false, 0, br, -1, false);
                    v.ref_cambiar(nuevo, e.bytes_disco, false, 0, br, 1, primera);
                    if primera && v.cuotas_simples.is_some() {
                        if let Some((ck, cd)) = v.buscar_item_extension(e.disco, false, 0, e.bytes_disco)? {
                            if let Some(viejo) = crate::referencias::ItemExtension::leer(&ck, &cd) {
                                v.ref_heredar(nuevo, viejo.dueno, viejo.generacion);
                            }
                        }
                    }
                    if primera {
                        nuevos.insert(e.disco, nuevo);
                        inf.extensiones_datos += 1;
                        inf.bytes_datos += e.bytes_disco;
                    }
                    Ok(())
                })?;
            }
        }
        Ok(())
    }

    /// Copia una extensión de datos (bytes en disco tal cual, comprimidos o
    /// no) a un lugar nuevo, con sus sumas. Devuelve dónde quedó.
    fn copiar_extension(&mut self, disco: u64, largo: u64, quien: (u64, u64)) -> R<u64> {
        let sector = self.sector;
        let mut buf = vec![0u8; largo as usize];
        self.leer_datos_disco(disco, &mut buf, true, quien)?;
        let (nuevo, _) = self.asignar(grupo::DATOS, largo, sector, largo)?;
        self.escribir_logico(nuevo, &buf)?;
        let sumas = self.sumas_de(disco, largo)?;
        let tam = self.suma.tamano();
        let por_item = (self.max_item() / tam).max(1);
        let mut i = 0usize;
        while i < sumas.len() {
            if sumas[i].is_none() {
                i += 1;
                continue;
            }
            let mut v = Vec::new();
            let desde = i;
            while i < sumas.len() && i - desde < por_item {
                match &sumas[i] {
                    Some(x) => v.extend_from_slice(x),
                    None => break,
                }
                i += 1;
            }
            let k = Clave::nueva(objeto::SUMAS, tipo::SUMA, nuevo + desde as u64 * sector);
            self.poner_item(objeto::ARBOL_SUMAS, k, &v)?;
        }
        Ok(nuevo)
    }

    fn mover_bloques_arbol(&mut self, inicio: u64, largo: u64, inf: &mut InformeBalance) -> R<()> {
        let fin = inicio + largo;
        for id in self.todos_los_arboles()? {
            if !self.cargar_raiz(id)? && id != objeto::ARBOL_RAIZ && id != objeto::ARBOL_CHUNKS {
                continue;
            }
            // Bloques del grupo alcanzables desde este árbol, con la clave
            // que lleva a ellos y su nivel.
            let (raiz, nivel_raiz) = self.raiz_de(id)?;
            let mut en_grupo: Vec<(Clave, u8)> = Vec::new();
            let mut vistos: BTreeSet<u64> = BTreeSet::new();
            let mut pila: Vec<(u64, u8, Clave)> = vec![(raiz, nivel_raiz, Clave::MINIMA)];
            while let Some((b, n, clave)) = pila.pop() {
                if !vistos.insert(b) {
                    continue;
                }
                if b >= inicio && b < fin {
                    en_grupo.push((clave, n));
                }
                if n == 0 {
                    continue;
                }
                let bloque = self.bloque(b, Some(n), None)?;
                for i in 0..cab_items(&bloque) {
                    pila.push((nodo_ptr(&bloque, i), n - 1, nodo_clave(&bloque, i)));
                }
            }
            // De arriba hacia abajo: copiar un bloque copia su camino.
            en_grupo.sort_by(|a, b| b.1.cmp(&a.1));
            for (clave, n) in en_grupo {
                self.operacion(&mut |v| {
                    v.buscar_hasta(id, &clave, true, n)?;
                    Ok(())
                })?;
                inf.bloques_arbol += 1;
            }
        }
        Ok(())
    }

    /// Quita un grupo vacío con su chunk y sus extensiones de aparato.
    fn quitar_grupo(&mut self, inicio: u64) -> R<()> {
        self.empezar()?;
        let (largo, usado) = {
            let g = &self.grupos[&inicio];
            (g.largo, g.usado)
        };
        if usado != 0 {
            return Err(self.danado("se quiso quitar un grupo con datos", inicio, format!("el grupo en {:#x} tiene {} bytes usados", inicio, usado)));
        }
        // Su espacio libre escrito.
        if self.arbol_libre {
            let claves = self.claves_entre(objeto::ARBOL_LIBRE, Clave::nueva(inicio, 0, 0), Clave::nueva(inicio + largo - 1, u8::MAX, u64::MAX))?;
            for k in claves {
                self.borrar_item(objeto::ARBOL_LIBRE, &k)?;
            }
        } else {
            self.quitar_cache_v1(inicio)?;
        }
        // Su ítem.
        let arbol = if self.raices.contains_key(&objeto::ARBOL_GRUPOS) { objeto::ARBOL_GRUPOS } else { objeto::ARBOL_EXTENSIONES };
        self.borrar_item(arbol, &Clave::nueva(inicio, tipo::GRUPO, largo))?;
        // Su chunk.
        let chunk = match self.chunks.get(&inicio) {
            Some(c) => c.clone(),
            None => return Err(self.danado("grupo sin chunk", inicio, format!("no hay chunk en {:#x}", inicio))),
        };
        self.borrar_item(objeto::ARBOL_CHUNKS, &Clave::nueva(objeto::PRIMER_CHUNK, tipo::CHUNK, inicio))?;
        if chunk.tipo & grupo::SISTEMA != 0 {
            let viejo = match &self.arreglo_nuevo {
                Some(a) => a.clone(),
                None => self.sb.arreglo_sistema().to_vec(),
            };
            let mut nuevo = Vec::with_capacity(viejo.len());
            let mut p = 0usize;
            while p + CLAVE + 48 <= viejo.len() {
                let k = Clave::leer(&viejo, p);
                let n = u16_en(&viejo, p + CLAVE + 44) as usize;
                let fin = p + CLAVE + 48 + 32 * n;
                if fin > viejo.len() {
                    break;
                }
                if !(k.tipo == tipo::CHUNK && k.desp == inicio) {
                    nuevo.extend_from_slice(&viejo[p..fin]);
                }
                p = fin;
            }
            self.arreglo_nuevo = Some(nuevo);
        }
        // Sus extensiones de aparato y los bytes usados de cada aparato.
        let por_franja = chunk.largo_por_franja();
        let mut por_aparato: BTreeMap<u64, u64> = BTreeMap::new();
        for f in &chunk.franjas {
            self.borrar_item(objeto::ARBOL_APARATOS, &Clave::nueva(f.aparato, tipo::EXTENSION_APARATO, f.fisico))?;
            *por_aparato.entry(f.aparato).or_default() += por_franja;
            if let Some(u) = self.fisicos_usados.as_mut() {
                if let Some(m) = u.get_mut(&f.aparato) {
                    quitar_rango(m, f.fisico, por_franja);
                }
            }
        }
        for (id, menos) in por_aparato {
            let usados = match self.items_aparato.get_mut(&id) {
                Some(d) => {
                    let u = u64_en(d, aparato::USADOS).saturating_sub(menos);
                    poner_u64(d, aparato::USADOS, u);
                    u
                }
                None => continue,
            };
            self.modificar_item(objeto::ARBOL_CHUNKS, Clave::nueva(objeto::APARATOS, tipo::APARATO, id), &mut |d| {
                if d.len() >= aparato::TAMANO {
                    poner_u64(d, aparato::USADOS, usados);
                }
            })?;
        }
        self.grupos.remove(&inicio);
        self.chunks.remove(&inicio);
        self.chunks_cambiados = true;
        self.actualizar_incompat_perfiles();
        Ok(())
    }
}
