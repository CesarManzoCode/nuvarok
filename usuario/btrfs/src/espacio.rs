//! Espacio: grupos de bloques, mapas de espacio libre en memoria, asignación
//! de bloques de árbol y de extensiones de datos, creación de chunks nuevos y
//! el árbol de espacio libre.
//!
//! El espacio libre en memoria se arma del árbol de extensiones (la
//! verdad del volumen) la primera vez que se escribe; el árbol de espacio
//! libre se reescribe al confirmar para los grupos que cambiaron, y la
//! revisión (`comprobar`) lo compara con lo que dice el árbol de extensiones.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::vec;
use alloc::vec::Vec;

use crate::formato::*;
use crate::mapa::{self, Chunk, Franja};
use crate::{AparatoBloques, ErrorArchivos, Grupo, R, Volumen};

/// Bloques de árbol que se guardan para poder confirmar siempre.
const RESERVA_NODOS: u64 = 64;
/// Un MiB.
const MIB: u64 = 1024 * 1024;

/// Lo que se cuenta de un grupo de bloques hacia afuera.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InfoGrupo {
    pub inicio: u64,
    pub largo: u64,
    /// «datos», «metadatos», «sistema» o «datos+metadatos».
    pub tipo: &'static str,
    /// «single», «DUP»…
    pub perfil: &'static str,
    pub usado: u64,
}

/// Agrega `[ini, ini+largo)` a un mapa de rangos, uniendo con los vecinos.
pub(crate) fn agregar_rango(m: &mut BTreeMap<u64, u64>, mut ini: u64, mut largo: u64) {
    if largo == 0 {
        return;
    }
    if let Some((&a, &l)) = m.range(..=ini).next_back() {
        if a + l >= ini {
            let fin = (a + l).max(ini + largo);
            m.remove(&a);
            ini = a;
            largo = fin - a;
        }
    }
    loop {
        let siguiente = m.range(ini..).next().map(|(&a, &l)| (a, l));
        match siguiente {
            Some((a, l)) if a <= ini + largo => {
                m.remove(&a);
                let fin = (a + l).max(ini + largo);
                largo = fin - ini;
            }
            _ => break,
        }
    }
    m.insert(ini, largo);
}

/// Quita `[ini, ini+largo)` de un mapa de rangos.
pub(crate) fn quitar_rango(m: &mut BTreeMap<u64, u64>, ini: u64, largo: u64) {
    if largo == 0 {
        return;
    }
    let fin = ini + largo;
    let afectados: Vec<(u64, u64)> = {
        let mut v = Vec::new();
        if let Some((&a, &l)) = m.range(..ini).next_back() {
            if a + l > ini {
                v.push((a, l));
            }
        }
        for (&a, &l) in m.range(ini..fin) {
            v.push((a, l));
        }
        v
    };
    for (a, l) in afectados {
        m.remove(&a);
        if a < ini {
            m.insert(a, ini - a);
        }
        if a + l > fin {
            m.insert(fin, a + l - fin);
        }
    }
}

fn alinear_arriba(x: u64, a: u64) -> u64 {
    x.div_ceil(a) * a
}

impl<B: AparatoBloques> Volumen<B> {
    // -----------------------------------------------------------------------
    // Grupos
    // -----------------------------------------------------------------------

    fn arbol_de_grupos(&self) -> u64 {
        if self.raices.contains_key(&objeto::ARBOL_GRUPOS) {
            objeto::ARBOL_GRUPOS
        } else {
            objeto::ARBOL_EXTENSIONES
        }
    }

    /// Lee los ítems de grupo de bloques y comprueba que cada uno tenga su
    /// chunk.
    pub(crate) fn cargar_grupos(&mut self) -> R<()> {
        let arbol = self.arbol_de_grupos();
        let mut items = Vec::new();
        self.recorrer(arbol, Clave::MINIMA, &mut |k, d| {
            if k.tipo == tipo::GRUPO {
                items.push((*k, d.to_vec()));
            }
            true
        })?;
        self.grupos.clear();
        for (k, d) in items {
            if d.len() < ITEM_GRUPO {
                return Err(self.danado(
                    "ítem de grupo de bloques mal formado",
                    k.objeto,
                    format!("el ítem del grupo en {:#x} mide {} bytes y deben ser {}", k.objeto, d.len(), ITEM_GRUPO),
                ));
            }
            let banderas = u64_en(&d, 16);
            match self.chunks.get(&k.objeto) {
                Some(c) if c.largo == k.desp && c.tipo == banderas => {}
                Some(c) => {
                    let (cl, ct) = (c.largo, c.tipo);
                    return Err(self.danado(
                        "grupo de bloques que no coincide con su chunk",
                        k.objeto,
                        format!(
                            "el grupo en {:#x} dice medir {} bytes con banderas {:#x}; el chunk mide {} con banderas {:#x}",
                            k.objeto, k.desp, banderas, cl, ct
                        ),
                    ));
                }
                None => {
                    return Err(self.danado(
                        "grupo de bloques sin chunk",
                        k.objeto,
                        format!("no hay chunk en {:#x} para el grupo de {} bytes", k.objeto, k.desp),
                    ));
                }
            }
            self.grupos.insert(
                k.objeto,
                Grupo {
                    inicio: k.objeto,
                    largo: k.desp,
                    banderas,
                    usado: u64_en(&d, 0),
                    libres: BTreeMap::new(),
                    item_sucio: false,
                    libre_sucio: false,
                },
            );
        }
        if self.grupos.is_empty() {
            return Err(self.danado("el volumen no tiene grupos de bloques", arbol, "no hay ningún ítem de grupo de bloques".into()));
        }
        Ok(())
    }

    pub(crate) fn grupo_de(&self, logico: u64) -> Option<u64> {
        self.grupos.range(..=logico).next_back().filter(|(_, g)| logico < g.fin()).map(|(&i, _)| i)
    }

    /// Los rangos lógicos del grupo que caen sobre copias del superbloque.
    pub(crate) fn franjas_super(&self, inicio: u64, largo: u64) -> Vec<(u64, u64)> {
        let mut v = Vec::new();
        let c = match self.chunk_de(inicio) {
            Some(c) => c,
            None => return v,
        };
        for &pos in SUPER_COPIAS.iter() {
            for l in c.logicos_de_fisico(self.aparato_id, pos) {
                // La franja de 64 KiB que contiene la copia, como hace Btrfs.
                let ini = l - (l - c.logico) % LARGO_FRANJA;
                let fin = (ini + LARGO_FRANJA).min(inicio + largo);
                if ini < inicio + largo && fin > inicio {
                    let a = ini.max(inicio);
                    v.push((a, fin - a));
                }
            }
        }
        v
    }

    /// Arma los mapas de espacio libre de todos los grupos a partir del árbol
    /// de extensiones.
    pub(crate) fn cargar_mapas(&mut self) -> R<()> {
        let nodo = self.nodo as u64;
        let mut usados: Vec<(u64, u64)> = Vec::new();
        self.recorrer(objeto::ARBOL_EXTENSIONES, Clave::MINIMA, &mut |k, _| {
            if k.tipo == tipo::EXTENSION {
                usados.push((k.objeto, k.desp));
            } else if k.tipo == tipo::METADATOS {
                usados.push((k.objeto, nodo));
            }
            true
        })?;
        let ids: Vec<u64> = self.grupos.keys().copied().collect();
        for id in ids {
            let (ini, largo) = {
                let g = &self.grupos[&id];
                (g.inicio, g.largo)
            };
            let mut libres = BTreeMap::new();
            libres.insert(ini, largo);
            for (a, l) in self.franjas_super(ini, largo) {
                quitar_rango(&mut libres, a, l);
            }
            if let Some(g) = self.grupos.get_mut(&id) {
                g.libres = libres;
            }
        }
        for (a, l) in usados {
            let id = match self.grupo_de(a) {
                Some(id) => id,
                None => {
                    return Err(self.danado(
                        "extensión fuera de todo grupo de bloques",
                        a,
                        format!("el árbol de extensiones tiene una extensión en {:#x} de {} bytes fuera de todo grupo", a, l),
                    ));
                }
            };
            let fuera = {
                let g = &self.grupos[&id];
                a + l > g.fin()
            };
            if fuera {
                return Err(self.danado(
                    "extensión que pasa del final de su grupo de bloques",
                    a,
                    format!("la extensión en {:#x} de {} bytes pasa del grupo en {:#x}", a, l, id),
                ));
            }
            if let Some(g) = self.grupos.get_mut(&id) {
                quitar_rango(&mut g.libres, a, l);
            }
        }
        for (&a, &l) in self.fijados.clone().iter() {
            if let Some(id) = self.grupo_de(a) {
                if let Some(g) = self.grupos.get_mut(&id) {
                    quitar_rango(&mut g.libres, a, l);
                }
            }
        }
        self.mapas_listos = true;
        Ok(())
    }

    /// Suma o resta bytes usados de un grupo (cuando una extensión entra o
    /// sale del árbol de extensiones).
    pub(crate) fn sumar_usado_grupo(&mut self, logico: u64, delta: i64) {
        if let Some(id) = self.grupo_de(logico) {
            if let Some(g) = self.grupos.get_mut(&id) {
                g.usado = (g.usado as i64 + delta).max(0) as u64;
                g.item_sucio = true;
                g.libre_sucio = true;
            }
        }
    }

    /// Un rango liberado en esta transacción: no se reusa hasta confirmar.
    pub(crate) fn fijar(&mut self, logico: u64, largo: u64) {
        agregar_rango(&mut self.fijados, logico, largo);
    }

    /// Un rango asignado y soltado en la misma transacción: vuelve enseguida.
    pub(crate) fn devolver_espacio(&mut self, logico: u64, largo: u64) {
        if let Some(id) = self.grupo_de(logico) {
            if let Some(g) = self.grupos.get_mut(&id) {
                agregar_rango(&mut g.libres, logico, largo);
                g.libre_sucio = true;
            }
        }
    }

    /// Tras confirmar, lo fijado vuelve a estar libre.
    pub(crate) fn soltar_fijados(&mut self) {
        let fijados = core::mem::take(&mut self.fijados);
        for (a, l) in fijados {
            if let Some(id) = self.grupo_de(a) {
                if let Some(g) = self.grupos.get_mut(&id) {
                    agregar_rango(&mut g.libres, a, l);
                }
            }
        }
    }

    // -----------------------------------------------------------------------
    // Asignación
    // -----------------------------------------------------------------------

    fn libre_de_tipo(&self, tipo: u64) -> u64 {
        self.grupos.values().filter(|g| g.banderas & tipo != 0).map(|g| g.libres.values().sum::<u64>()).sum()
    }

    fn indice_cursor(tipo: u64) -> usize {
        if tipo & grupo::SISTEMA != 0 {
            2
        } else if tipo & grupo::METADATOS != 0 {
            1
        } else {
            0
        }
    }

    /// Busca lugar: primero un rango donde quepa `largo` entero (desde el
    /// cursor del tipo), si no el rango más grande de al menos `minimo`.
    fn buscar_libre(&self, tipo: u64, largo: u64, alinear: u64, minimo: u64) -> Option<(u64, u64)> {
        let cursor = self.cursor[Self::indice_cursor(tipo)];
        let mut candidatos: Vec<(u64, u64)> = Vec::new();
        for g in self.grupos.values().filter(|g| g.banderas & tipo != 0) {
            for (&a, &l) in g.libres.iter() {
                let ini = alinear_arriba(a, alinear);
                if ini >= a + l {
                    continue;
                }
                let disp = a + l - ini;
                // Un bloque de árbol no cruza una franja de 64 KiB.
                candidatos.push((ini, disp));
            }
        }
        let entero = candidatos
            .iter()
            .filter(|(ini, d)| *d >= largo && *ini >= cursor)
            .chain(candidatos.iter().filter(|(ini, d)| *d >= largo && *ini < cursor))
            .next();
        if let Some(&(ini, _)) = entero {
            return Some((ini, largo));
        }
        candidatos
            .iter()
            .filter(|(_, d)| *d >= minimo)
            .max_by_key(|(_, d)| *d)
            .map(|&(ini, d)| (ini, (d / alinear) * alinear))
            .filter(|&(_, d)| d >= minimo)
    }

    fn tomar(&mut self, ini: u64, largo: u64, tipo: u64) {
        if let Some(id) = self.grupo_de(ini) {
            if let Some(g) = self.grupos.get_mut(&id) {
                quitar_rango(&mut g.libres, ini, largo);
                g.libre_sucio = true;
            }
        }
        self.cursor[Self::indice_cursor(tipo)] = ini + largo;
    }

    /// Asigna entre `minimo` y `largo` bytes contiguos de un grupo del tipo
    /// dado; crea un chunk si hace falta.
    pub(crate) fn asignar(&mut self, tipo: u64, largo: u64, alinear: u64, minimo: u64) -> R<(u64, u64)> {
        let es_meta = tipo & (grupo::METADATOS | grupo::SISTEMA) != 0;
        let mixto = self.grupos.values().any(|g| g.banderas & grupo::TIPOS == grupo::DATOS | grupo::METADATOS);
        // Lo que se usa para metadatos deja siempre la reserva para poder
        // confirmar (en un volumen mixto, también los datos).
        let con_reserva = (es_meta || mixto) && !self.en_confirmacion && !self.creando_chunk;
        for intento in 0..2 {
            let reserva = if con_reserva { RESERVA_NODOS * self.nodo as u64 } else { 0 };
            if self.libre_de_tipo(tipo) >= largo.min(minimo.max(1)) + reserva {
                if let Some((ini, l)) = self.buscar_libre(tipo, largo, alinear, minimo) {
                    let l = if con_reserva { l.min(self.libre_de_tipo(tipo).saturating_sub(reserva)) / alinear * alinear } else { l };
                    if l >= minimo {
                        self.tomar(ini, l, tipo);
                        return Ok((ini, l));
                    }
                }
            }
            // Un chunk nuevo solo se crea para datos: los bloques de árbol se
            // piden en medio de un recorrido, y crear un chunk modifica
            // árboles; el lugar para metadatos se asegura antes de cada
            // operación (`asegurar_metadatos`).
            if intento == 0 && !es_meta {
                match self.nuevo_chunk(tipo) {
                    Ok(()) => {}
                    Err(ErrorArchivos::SinEspacio) => return Err(ErrorArchivos::SinEspacio),
                    Err(e) => return Err(e),
                }
            } else {
                break;
            }
        }
        Err(ErrorArchivos::SinEspacio)
    }

    /// Antes de una operación (sin ningún recorrido a medias): si queda poco
    /// lugar para metadatos o para el árbol de chunks, crea un chunk.
    pub(crate) fn asegurar_metadatos(&mut self) -> R<()> {
        if self.solo_lectura || self.trans == 0 || !self.mapas_listos {
            return Ok(());
        }
        for tipo in [grupo::SISTEMA, grupo::METADATOS] {
            if self.libre_de_tipo(tipo) < 2 * RESERVA_NODOS * self.nodo as u64 {
                match self.nuevo_chunk(tipo) {
                    Ok(()) | Err(ErrorArchivos::SinEspacio) => {}
                    Err(e) => return Err(e),
                }
            }
        }
        Ok(())
    }

    /// Un bloque para el árbol `raiz_id`.
    pub(crate) fn asignar_bloque_arbol(&mut self, raiz_id: u64) -> R<u64> {
        let tipo = if raiz_id == objeto::ARBOL_CHUNKS { grupo::SISTEMA } else { grupo::METADATOS };
        let n = self.nodo as u64;
        // Alinear al tamaño de nodo evita cruzar una franja de 64 KiB.
        let alinear = n.min(LARGO_FRANJA);
        Ok(self.asignar(tipo, n, alinear, n)?.0)
    }

    /// Espacio para datos: hasta `largo` bytes contiguos (al menos un sector).
    pub(crate) fn asignar_datos(&mut self, largo: u64) -> R<(u64, u64)> {
        let s = self.sector;
        self.asignar(grupo::DATOS, alinear_arriba(largo, s), s, s)
    }

    // -----------------------------------------------------------------------
    // Chunks nuevos
    // -----------------------------------------------------------------------

    /// Rangos físicos libres del aparato (sin extensiones de aparato).
    fn huecos_fisicos(&mut self) -> R<Vec<(u64, u64)>> {
        if self.fisicos_usados.is_none() {
            let id = self.aparato_id;
            let mut usados = BTreeMap::new();
            self.recorrer(objeto::ARBOL_APARATOS, Clave::nueva(id, tipo::EXTENSION_APARATO, 0), &mut |k, d| {
                if k.objeto != id || k.tipo != tipo::EXTENSION_APARATO {
                    return k.objeto <= id;
                }
                if d.len() >= EXTENSION_APARATO {
                    agregar_rango(&mut usados, k.desp, u64_en(d, 24));
                }
                true
            })?;
            self.fisicos_usados = Some(usados);
        }
        let total = u64_en(&self.sb.bytes, sb::APARATO + aparato::TOTAL).min(self.tamano_aparato());
        let usados = self.fisicos_usados.clone().unwrap_or_default();
        let mut huecos = Vec::new();
        let mut pos = MIB;
        for (&a, &l) in usados.iter() {
            if a > pos {
                huecos.push((pos, a - pos));
            }
            pos = pos.max(a + l);
        }
        if total > pos {
            huecos.push((pos, total - pos));
        }
        Ok(huecos)
    }

    /// Crea un chunk y su grupo para el tipo pedido, con el mismo perfil que
    /// los grupos que ya hay de ese tipo.
    pub(crate) fn nuevo_chunk(&mut self, tipo: u64) -> R<()> {
        if self.creando_chunk {
            return Err(ErrorArchivos::SinEspacio);
        }
        self.creando_chunk = true;
        let r = self.nuevo_chunk_adentro(tipo);
        self.creando_chunk = false;
        r
    }

    fn nuevo_chunk_adentro(&mut self, tipo: u64) -> R<()> {
        self.comprobar_escritura()?;
        // Tipo y perfil, como los grupos existentes.
        let mixto = self.grupos.values().any(|g| g.banderas & grupo::TIPOS == grupo::DATOS | grupo::METADATOS);
        let tipo_chunk = if mixto && tipo & (grupo::DATOS | grupo::METADATOS) != 0 {
            grupo::DATOS | grupo::METADATOS
        } else {
            tipo & grupo::TIPOS
        };
        let perfil = self
            .grupos
            .values()
            .filter(|g| g.banderas & grupo::TIPOS == tipo_chunk)
            .map(|g| g.banderas & grupo::PERFILES)
            .next()
            .unwrap_or(if tipo_chunk == grupo::DATOS { 0 } else { grupo::DUP });
        if perfil & !grupo::DUP != 0 {
            // Solo se crean chunks single o DUP (un aparato).
            return Err(ErrorArchivos::SinEspacio);
        }
        let copias: u64 = if perfil & grupo::DUP != 0 { 2 } else { 1 };
        let total = u64_en(&self.sb.bytes, sb::APARATO + aparato::TOTAL).min(self.tamano_aparato());
        let tope = if tipo_chunk & grupo::SISTEMA != 0 {
            32 * MIB
        } else if tipo_chunk == grupo::DATOS {
            1024 * MIB
        } else {
            256 * MIB
        };
        let mut tamano = (total / 10).min(tope);
        tamano -= tamano % MIB;
        tamano = tamano.max(MIB);
        let huecos = self.huecos_fisicos()?;
        // Lugar para las copias: en el mismo hueco o en dos.
        let mut fisicos: Vec<u64> = Vec::new();
        loop {
            fisicos.clear();
            let mut hs: Vec<(u64, u64)> = huecos.clone();
            for _ in 0..copias {
                let pos = hs.iter().position(|&(_, l)| l >= tamano);
                match pos {
                    Some(i) => {
                        let (a, l) = hs[i];
                        fisicos.push(a);
                        hs[i] = (a + tamano, l - tamano);
                    }
                    None => break,
                }
            }
            if fisicos.len() as u64 == copias {
                break;
            }
            if tamano <= LARGO_FRANJA * 4 {
                return Err(ErrorArchivos::SinEspacio);
            }
            tamano /= 2;
            tamano -= tamano % LARGO_FRANJA;
        }
        let logico = self.chunks.values().map(|c| c.fin()).max().unwrap_or(0).max(MIB);
        let logico = alinear_arriba(logico, LARGO_FRANJA);
        let uuid_aparato = self.sb.aparato_uuid();
        let chunk = Chunk {
            logico,
            largo: tamano,
            dueno: objeto::ARBOL_EXTENSIONES,
            largo_franja: LARGO_FRANJA,
            tipo: tipo_chunk | perfil,
            alineacion: LARGO_FRANJA as u32,
            ancho: LARGO_FRANJA as u32,
            sector: self.sector as u32,
            sub_franjas: 1,
            franjas: fisicos.iter().map(|&f| Franja { aparato: self.aparato_id, fisico: f, uuid_aparato }).collect(),
        };
        let bytes_chunk = chunk.a_bytes();
        // El chunk y su grupo existen ya en memoria, para poder usarlos.
        self.chunks.insert(logico, chunk);
        let mut libres = BTreeMap::new();
        libres.insert(logico, tamano);
        for (a, l) in self.franjas_super(logico, tamano) {
            quitar_rango(&mut libres, a, l);
        }
        self.grupos.insert(
            logico,
            Grupo {
                inicio: logico,
                largo: tamano,
                banderas: tipo_chunk | perfil,
                usado: 0,
                libres,
                item_sucio: true,
                libre_sucio: true,
            },
        );
        if let Some(u) = self.fisicos_usados.as_mut() {
            for &f in &fisicos {
                agregar_rango(u, f, tamano);
            }
        }
        // Árbol de chunks: el chunk y el aparato con sus bytes usados.
        self.insertar_item(objeto::ARBOL_CHUNKS, Clave::nueva(objeto::PRIMER_CHUNK, tipo::CHUNK, logico), &bytes_chunk)?;
        self.aparato_usados += tamano * copias;
        let usados = self.aparato_usados;
        let id = self.aparato_id;
        if !self.modificar_item(objeto::ARBOL_CHUNKS, Clave::nueva(objeto::APARATOS, tipo::APARATO, id), &mut |d| {
            if d.len() >= aparato::TAMANO {
                poner_u64(d, aparato::USADOS, usados);
            }
        })? {
            return Err(self.danado("falta el ítem del aparato en el árbol de chunks", id, format!("no hay ítem (1, DEV_ITEM, {})", id)));
        }
        // Árbol de aparatos: una extensión por copia.
        let uuid_chunks = self.uuid_chunks;
        for &f in &fisicos {
            let mut d = vec![0u8; EXTENSION_APARATO];
            poner_u64(&mut d, 0, objeto::ARBOL_CHUNKS);
            poner_u64(&mut d, 8, objeto::PRIMER_CHUNK);
            poner_u64(&mut d, 16, logico);
            poner_u64(&mut d, 24, tamano);
            d[32..48].copy_from_slice(&uuid_chunks);
            self.insertar_item(objeto::ARBOL_APARATOS, Clave::nueva(id, tipo::EXTENSION_APARATO, f), &d)?;
        }
        // Los chunks del sistema también van en el arreglo del superbloque.
        if tipo_chunk & grupo::SISTEMA != 0 {
            let mut arreglo = match &self.arreglo_nuevo {
                Some(a) => a.clone(),
                None => self.sb.arreglo_sistema().to_vec(),
            };
            let mut k = vec![0u8; CLAVE];
            Clave::nueva(objeto::PRIMER_CHUNK, tipo::CHUNK, logico).escribir(&mut k, 0);
            if arreglo.len() + k.len() + bytes_chunk.len() > ARREGLO_SISTEMA {
                return Err(ErrorArchivos::SinEspacio);
            }
            arreglo.extend_from_slice(&k);
            arreglo.extend_from_slice(&bytes_chunk);
            self.arreglo_nuevo = Some(arreglo);
        }
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Al confirmar: ítems de grupo y árbol de espacio libre
    // -----------------------------------------------------------------------

    /// Escribe los ítems de grupo que cambiaron. Devuelve si escribió alguno.
    pub(crate) fn escribir_grupos(&mut self) -> R<bool> {
        let arbol = self.arbol_de_grupos();
        let sucios: Vec<(u64, u64, u64, u64)> = self
            .grupos
            .values()
            .filter(|g| g.item_sucio)
            .map(|g| (g.inicio, g.largo, g.usado, g.banderas))
            .collect();
        for &(ini, _, _, _) in &sucios {
            if let Some(g) = self.grupos.get_mut(&ini) {
                g.item_sucio = false;
            }
        }
        for &(ini, largo, usado, banderas) in &sucios {
            let mut d = vec![0u8; ITEM_GRUPO];
            poner_u64(&mut d, 0, usado);
            poner_u64(&mut d, 8, objeto::PRIMER_CHUNK);
            poner_u64(&mut d, 16, banderas);
            self.poner_item(arbol, Clave::nueva(ini, tipo::GRUPO, largo), &d)?;
        }
        Ok(!sucios.is_empty())
    }

    /// El espacio libre que debe quedar escrito para un grupo: lo libre más
    /// lo fijado (que estará libre una vez confirmado).
    pub(crate) fn libre_para_escribir(&self, inicio: u64) -> BTreeMap<u64, u64> {
        let g = &self.grupos[&inicio];
        let mut m = g.libres.clone();
        for (&a, &l) in self.fijados.range(g.inicio..g.fin()) {
            agregar_rango(&mut m, a, l);
        }
        if let Some((&a, &l)) = self.fijados.range(..g.inicio).next_back() {
            if a + l > g.inicio {
                agregar_rango(&mut m, g.inicio, (a + l).min(g.fin()) - g.inicio);
            }
        }
        m
    }

    /// Reescribe en el árbol de espacio libre los grupos cuyo espacio cambió.
    /// Devuelve si cambió algo.
    pub(crate) fn escribir_espacio_libre(&mut self) -> R<bool> {
        let sucios: Vec<u64> = self.grupos.values().filter(|g| g.libre_sucio).map(|g| g.inicio).collect();
        if !self.arbol_libre {
            for id in &sucios {
                if let Some(g) = self.grupos.get_mut(id) {
                    g.libre_sucio = false;
                }
            }
            return Ok(false);
        }
        let mut cambio = false;
        for id in sucios {
            if let Some(g) = self.grupos.get_mut(&id) {
                g.libre_sucio = false;
            }
            let (ini, largo) = {
                let g = &self.grupos[&id];
                (g.inicio, g.largo)
            };
            let deseado = self.libre_para_escribir(id);
            // Lo que hay escrito.
            let mut info: Option<Vec<u8>> = None;
            let mut extensiones: BTreeMap<u64, u64> = BTreeMap::new();
            let mut mapas: Vec<Clave> = Vec::new();
            let fin = ini + largo;
            self.recorrer(objeto::ARBOL_LIBRE, Clave::nueva(ini, 0, 0), &mut |k, d| {
                if k.objeto >= fin {
                    return false;
                }
                match k.tipo {
                    tipo::LIBRE_INFO if k.objeto == ini && k.desp == largo => info = Some(d.to_vec()),
                    tipo::LIBRE_EXTENSION => {
                        extensiones.insert(k.objeto, k.desp);
                    }
                    tipo::LIBRE_MAPA => mapas.push(*k),
                    _ => {}
                }
                true
            })?;
            let usa_mapas = info.as_ref().map(|d| d.len() >= 8 && u32_en(d, 4) & 1 != 0).unwrap_or(false);
            if usa_mapas || !mapas.is_empty() {
                for k in mapas {
                    self.borrar_item(objeto::ARBOL_LIBRE, &k)?;
                }
                extensiones.clear();
                cambio = true;
            }
            for (&a, &l) in extensiones.iter() {
                if deseado.get(&a) != Some(&l) {
                    self.borrar_item(objeto::ARBOL_LIBRE, &Clave::nueva(a, tipo::LIBRE_EXTENSION, l))?;
                    cambio = true;
                }
            }
            for (&a, &l) in deseado.iter() {
                if extensiones.get(&a) != Some(&l) {
                    self.insertar_item(objeto::ARBOL_LIBRE, Clave::nueva(a, tipo::LIBRE_EXTENSION, l), &[])?;
                    cambio = true;
                }
            }
            let mut d = vec![0u8; 8];
            poner_u32(&mut d, 0, deseado.len() as u32);
            if info.as_deref() != Some(&d[..]) {
                self.poner_item(objeto::ARBOL_LIBRE, Clave::nueva(ini, tipo::LIBRE_INFO, largo), &d)?;
                cambio = true;
            }
        }
        Ok(cambio)
    }

    /// El espacio libre de un grupo según el árbol de espacio libre (para la
    /// revisión).
    pub(crate) fn leer_espacio_libre(&mut self, inicio: u64, largo: u64) -> R<Option<BTreeMap<u64, u64>>> {
        if !self.raices.contains_key(&objeto::ARBOL_LIBRE) {
            return Ok(None);
        }
        let fin = inicio + largo;
        let sector = self.sector;
        let mut hay_info = false;
        let mut m = BTreeMap::new();
        self.recorrer(objeto::ARBOL_LIBRE, Clave::nueva(inicio, 0, 0), &mut |k, d| {
            if k.objeto >= fin {
                return false;
            }
            match k.tipo {
                tipo::LIBRE_INFO if k.objeto == inicio => hay_info = true,
                tipo::LIBRE_EXTENSION => agregar_rango(&mut m, k.objeto, k.desp),
                tipo::LIBRE_MAPA => {
                    let bits = k.desp / sector;
                    for i in 0..bits {
                        let byte = (i / 8) as usize;
                        if byte < d.len() && d[byte] & (1 << (i % 8)) != 0 {
                            agregar_rango(&mut m, k.objeto + i * sector, sector);
                        }
                    }
                }
                _ => {}
            }
            true
        })?;
        Ok(if hay_info { Some(m) } else { None })
    }

    /// Los grupos de bloques, para mostrarlos.
    pub fn grupos(&self) -> Vec<InfoGrupo> {
        self.grupos
            .values()
            .map(|g| InfoGrupo {
                inicio: g.inicio,
                largo: g.largo,
                tipo: mapa::nombre_tipo(g.banderas),
                perfil: mapa::nombre_perfil(g.banderas),
                usado: g.usado,
            })
            .collect()
    }

    /// Bytes libres para datos: lo libre de los grupos de datos y lo que
    /// queda sin repartir en el aparato.
    pub(crate) fn libres_para_datos(&mut self) -> u64 {
        let en_grupos: u64 = if self.mapas_listos {
            self.libre_de_tipo(grupo::DATOS)
        } else {
            self.grupos.values().filter(|g| g.banderas & grupo::DATOS != 0).map(|g| g.largo - g.usado.min(g.largo)).sum()
        };
        let sin_repartir = match self.huecos_fisicos() {
            Ok(h) => h.iter().map(|(_, l)| *l).sum::<u64>(),
            Err(_) => 0,
        };
        en_grupos + sin_repartir
    }
}
