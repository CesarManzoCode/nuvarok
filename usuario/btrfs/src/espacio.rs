//! Espacio: grupos de bloques, mapas de espacio libre en memoria, asignación
//! de bloques de árbol y de extensiones de datos, creación de chunks nuevos y
//! el árbol de espacio libre.
//!
//! El espacio libre en memoria de cada grupo se toma, al montar con
//! escritura, de lo que el volumen guarda (el árbol de espacio libre o la
//! caché v1) si cuadra con el grupo: todos sus rangos dentro del grupo y,
//! sin las copias del superbloque, tantos bytes libres como el largo del
//! grupo menos lo usado y menos esas copias. Lo que no cuadra se descarta
//! (con un aviso) y se vuelve a escribir en la próxima confirmación. Los
//! grupos sin espacio libre guardado que sirva se arman del árbol de
//! extensiones (la verdad del volumen) la primera vez que se escribe. El
//! árbol de espacio libre o la caché se reescriben al confirmar para los
//! grupos que cambiaron, y la revisión (`comprobar`) los compara con lo que
//! dice el árbol de extensiones.
//!
//! Los chunks nuevos se crean todo o nada (`nuevos_chunks`): primero se
//! ubican en memoria todos los que hacen falta y después se escriben sus
//! ítems, así el del sistema puede tomar bloques del de metadatos recién
//! ubicado y al revés; si algo falla, todo vuelve a como estaba (E-112).

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::formato::*;
use crate::mapa::{self, Chunk, Franja};
use crate::{AparatoBloques, ErrorArchivos, Grupo, R, Volumen};

/// Bloques de árbol que se guardan para poder confirmar siempre.
pub(crate) const RESERVA_NODOS: u64 = 64;
/// Un MiB.
const MIB: u64 = 1024 * 1024;

/// Un chunk ya ubicado en memoria al que le faltan sus ítems en los árboles
/// de chunks y de aparatos.
struct ChunkUbicado {
    logico: u64,
    bytes_chunk: Vec<u8>,
    /// `(aparato, posición física)` de cada franja.
    fisicos: Vec<(u64, u64)>,
    /// Bytes de cada franja en su aparato.
    franja: u64,
}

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
    /// De dónde se tomó su espacio libre en memoria: «árbol de espacio
    /// libre», «caché v1», «árbol de extensiones», «chunk nuevo», o vacío si
    /// todavía no se cargó.
    pub origen_libre: &'static str,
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

/// Lo más grande que entra `piezas` veces (1 o 2) en los huecos `(inicio,
/// largo)` de un aparato.
fn mayor_que_cabe(huecos: &[(u64, u64)], piezas: u64) -> u64 {
    let mut largos: Vec<u64> = huecos.iter().map(|&(_, l)| l).collect();
    largos.sort_unstable_by(|a, b| b.cmp(a));
    let primero = largos.first().copied().unwrap_or(0);
    if piezas <= 1 {
        return primero;
    }
    let segundo = largos.get(1).copied().unwrap_or(0);
    (primero / 2).max(segundo)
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
                    libres_listos: false,
                    origen_libre: "",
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
        let mut aparatos: Vec<u64> = c.franjas.iter().map(|f| f.aparato).collect();
        aparatos.sort_unstable();
        aparatos.dedup();
        for (&pos, &ap) in SUPER_COPIAS.iter().flat_map(|p| aparatos.iter().map(move |a| (p, a))) {
            for l in c.logicos_de_fisico(ap, pos) {
                // La franja de 64 KiB que contiene la copia, como hace Btrfs
                // (en RAID5/6, la fila entera).
                let unidad = if c.es_paridad() {
                    LARGO_FRANJA * (c.franjas.len() - c.franjas_paridad()) as u64
                } else {
                    LARGO_FRANJA
                };
                let ini = l - (l - c.logico) % unidad;
                let fin = (ini + unidad).min(inicio + largo);
                if ini < inicio + largo && fin > inicio {
                    let a = ini.max(inicio);
                    v.push((a, fin - a));
                }
            }
        }
        v
    }

    /// Las copias del superbloque dentro del grupo, como mapa de rangos.
    fn mapa_super(&self, inicio: u64, largo: u64) -> BTreeMap<u64, u64> {
        let mut m = BTreeMap::new();
        for (a, l) in self.franjas_super(inicio, largo) {
            agregar_rango(&mut m, a, l);
        }
        m
    }

    /// Al montar con escritura: el espacio libre de cada grupo según lo que
    /// el volumen guarda (árbol de espacio libre o caché v1), si cuadra con
    /// el grupo. Lo que no cuadra se descarta, se avisa y queda para
    /// calcularse del árbol de extensiones y reescribirse.
    pub(crate) fn cargar_libres_guardados(&mut self) -> R<()> {
        let v1 = !self.arbol_libre && self.cache_v1_activa() && u64_en(&self.sb.bytes, sb::GEN_CACHE) == self.sb.generacion();
        if !self.arbol_libre && !v1 {
            return Ok(());
        }
        let que = if self.arbol_libre { "el árbol de espacio libre" } else { "la caché de espacio libre v1" };
        let grupos: Vec<(u64, u64, u64)> = self.grupos.values().map(|g| (g.inicio, g.largo, g.usado)).collect();
        for (ini, largo, usado) in grupos {
            let leido: Result<BTreeMap<u64, u64>, String> = if self.arbol_libre {
                match self.leer_espacio_libre(ini, largo)? {
                    Some(m) => Ok(m),
                    None => Err("no tiene información".into()),
                }
            } else {
                match self.leer_cache_v1(ini)? {
                    crate::cache_libre::CacheGrupo::Ninguna => continue,
                    crate::cache_libre::CacheGrupo::Mal(m) => Err(m),
                    crate::cache_libre::CacheGrupo::Rangos(m) => Ok(m),
                }
            };
            let super_ = self.mapa_super(ini, largo);
            let bytes_super: u64 = super_.values().sum();
            let r = leido.and_then(|mut m| {
                if let Some((&a, &l)) = m.iter().find(|&(&a, &l)| a < ini || a + l > ini + largo) {
                    return Err(format!("tiene libre el rango {:#x}+{} fuera del grupo", a, l));
                }
                for (&a, &l) in &super_ {
                    quitar_rango(&mut m, a, l);
                }
                let libre: u64 = m.values().sum();
                let esperado = largo.saturating_sub(usado).saturating_sub(bytes_super);
                if libre != esperado {
                    return Err(format!(
                        "dice {} bytes libres y el grupo, de {} bytes con {} usados y {} de copias del superbloque, tiene {}",
                        libre, largo, usado, bytes_super, esperado
                    ));
                }
                Ok(m)
            });
            match r {
                Ok(m) => {
                    let origen = if self.arbol_libre { "árbol de espacio libre" } else { "caché v1" };
                    if let Some(g) = self.grupos.get_mut(&ini) {
                        g.libres = m;
                        g.libres_listos = true;
                        g.origen_libre = origen;
                    }
                }
                Err(motivo) => {
                    self.avisos.push(format!(
                        "grupo en {:#x}: {} no cuadra ({}); se descarta, se calcula del árbol de extensiones y se reescribe",
                        ini, que, motivo
                    ));
                    if let Some(g) = self.grupos.get_mut(&ini) {
                        g.libre_sucio = true;
                    }
                }
            }
        }
        Ok(())
    }

    /// Arma los mapas de espacio libre de los grupos que no lo tienen a
    /// partir del árbol de extensiones (solo las extensiones de cada uno de
    /// esos grupos).
    pub(crate) fn cargar_mapas(&mut self) -> R<()> {
        let nodo = self.nodo as u64;
        let faltan: Vec<(u64, u64)> = self.grupos.values().filter(|g| !g.libres_listos).map(|g| (g.inicio, g.largo)).collect();
        for (ini, largo) in faltan {
            let fin = ini + largo;
            let mut libres = BTreeMap::new();
            libres.insert(ini, largo);
            for (a, l) in self.franjas_super(ini, largo) {
                quitar_rango(&mut libres, a, l);
            }
            let mut usados: Vec<(u64, u64)> = Vec::new();
            self.recorrer(objeto::ARBOL_EXTENSIONES, Clave::nueva(ini, 0, 0), &mut |k, _| {
                if k.objeto >= fin {
                    return false;
                }
                if k.tipo == tipo::EXTENSION {
                    usados.push((k.objeto, k.desp));
                } else if k.tipo == tipo::METADATOS {
                    usados.push((k.objeto, nodo));
                }
                true
            })?;
            for (a, l) in usados {
                if a + l > fin {
                    return Err(self.danado(
                        "extensión que pasa del final de su grupo de bloques",
                        a,
                        format!("la extensión en {:#x} de {} bytes pasa del grupo en {:#x}", a, l, ini),
                    ));
                }
                quitar_rango(&mut libres, a, l);
            }
            if let Some(g) = self.grupos.get_mut(&ini) {
                g.libres = libres;
                g.libres_listos = true;
                g.origen_libre = "árbol de extensiones";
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
        self.grupos
            .values()
            .filter(|g| g.banderas & tipo != 0 && !self.cerrados.contains(&g.inicio))
            .map(|g| g.libres.values().sum::<u64>())
            .sum()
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
        for g in self.grupos.values().filter(|g| g.banderas & tipo != 0 && !self.cerrados.contains(&g.inicio)) {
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

    pub(crate) fn tomar(&mut self, ini: u64, largo: u64, tipo: u64) {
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
        // Los tipos a los que les falta lugar se crean juntos: crear un chunk
        // del sistema escribe el árbol de aparatos (metadatos) y crear uno de
        // metadatos escribe el árbol de chunks (sistema); si a los dos les
        // falta (por ejemplo, con todos sus grupos cerrados para convertir),
        // cada uno usa el lugar del otro recién ubicado.
        let faltan: Vec<u64> = [grupo::SISTEMA, grupo::METADATOS]
            .into_iter()
            .filter(|&t| self.libre_de_tipo(t) < 2 * RESERVA_NODOS * self.nodo as u64)
            .collect();
        if faltan.is_empty() {
            return Ok(());
        }
        match self.nuevos_chunks(&faltan) {
            Ok(()) => Ok(()),
            Err(ErrorArchivos::SinEspacio) if faltan.len() > 1 => {
                // Sin lugar físico para los dos: el que quepa.
                for t in faltan {
                    match self.nuevos_chunks(&[t]) {
                        Ok(()) | Err(ErrorArchivos::SinEspacio) => {}
                        Err(e) => return Err(e),
                    }
                }
                Ok(())
            }
            Err(ErrorArchivos::SinEspacio) => Ok(()),
            Err(e) => Err(e),
        }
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

    /// Rangos físicos libres del aparato `id` (sin extensiones de aparato).
    fn huecos_fisicos(&mut self, id: u64) -> R<Vec<(u64, u64)>> {
        if self.fisicos_usados.is_none() {
            let mut usados: BTreeMap<u64, BTreeMap<u64, u64>> = BTreeMap::new();
            self.recorrer(objeto::ARBOL_APARATOS, Clave::MINIMA, &mut |k, d| {
                if k.tipo == tipo::EXTENSION_APARATO && d.len() >= EXTENSION_APARATO {
                    agregar_rango(usados.entry(k.objeto).or_default(), k.desp, u64_en(d, 24));
                }
                true
            })?;
            self.fisicos_usados = Some(usados);
        }
        let mut total = self.items_aparato.get(&id).map(|d| u64_en(d, aparato::TOTAL)).unwrap_or(0).min(self.tamano_de(id));
        if let Some(&l) = self.limite_aparato.get(&id) {
            total = total.min(l);
        }
        let usados = self.fisicos_usados.as_ref().and_then(|u| u.get(&id)).cloned().unwrap_or_default();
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

    /// Crea un chunk y su grupo para el tipo pedido: con el perfil de
    /// destino si se está convirtiendo, si no con el del grupo más nuevo de
    /// ese tipo.
    pub(crate) fn nuevo_chunk(&mut self, tipo: u64) -> R<()> {
        self.nuevos_chunks(&[tipo])
    }

    /// Crea un chunk por cada tipo pedido, todos o ninguno. Primero se
    /// ubican todos en memoria (chunk, grupo con su espacio libre, lugar
    /// físico y, los del sistema, el arreglo del superbloque); después se
    /// escriben sus ítems en los árboles de chunks y de aparatos, que ya
    /// pueden tomar bloques de los chunks nuevos. Si algo falla en el medio,
    /// todo vuelve a como estaba antes de empezar: un chunk a medias (en el
    /// árbol de chunks y sin su lugar en el arreglo del superbloque, o sin
    /// sus extensiones de aparato) deja un volumen que no monta.
    pub(crate) fn nuevos_chunks(&mut self, tipos: &[u64]) -> R<()> {
        if self.creando_chunk {
            return Err(ErrorArchivos::SinEspacio);
        }
        self.comprobar_escritura()?;
        let en_confirmacion = self.en_confirmacion;
        let antes = self.punto();
        self.creando_chunk = true;
        let r = self.nuevos_chunks_adentro(tipos);
        self.creando_chunk = false;
        if r.is_err() {
            self.volver(antes);
            self.en_confirmacion = en_confirmacion;
        }
        r
    }

    fn nuevos_chunks_adentro(&mut self, tipos: &[u64]) -> R<()> {
        let mut ubicados = Vec::with_capacity(tipos.len());
        for &t in tipos {
            ubicados.push(self.ubicar_chunk(t)?);
        }
        for u in ubicados {
            self.escribir_chunk(u)?;
        }
        self.chunks_cambiados = true;
        Ok(())
    }

    /// Primera mitad de crear un chunk: elige perfil, aparatos y lugar, y lo
    /// deja en memoria (chunk, grupo, lugar físico usado, arreglo del
    /// sistema y características). No escribe ningún árbol.
    fn ubicar_chunk(&mut self, tipo: u64) -> R<ChunkUbicado> {
        // Tipo y perfil, como los grupos existentes.
        let mixto = self.grupos.values().any(|g| g.banderas & grupo::TIPOS == grupo::DATOS | grupo::METADATOS);
        let tipo_chunk = if mixto && tipo & (grupo::DATOS | grupo::METADATOS) != 0 {
            grupo::DATOS | grupo::METADATOS
        } else {
            tipo & grupo::TIPOS
        };
        let perfil = match self.perfil_destino.get(&tipo_chunk) {
            Some(&p) => p,
            None => self
                .grupos
                .values()
                .filter(|g| g.banderas & grupo::TIPOS == tipo_chunk)
                .map(|g| g.banderas & grupo::PERFILES)
                .last()
                .unwrap_or(if tipo_chunk == grupo::DATOS { 0 } else { grupo::DUP }),
        };
        // Cuántas franjas, en cuántos aparatos, y cuántos datos lleva cada
        // una: (mínimo de aparatos, máximo, sub-franjas, paridad).
        let (minimo, maximo, sub, paridad): (usize, usize, u16, usize) = if perfil & grupo::DUP != 0 {
            (1, 1, 1, 0)
        } else if perfil & grupo::RAID1 != 0 {
            (2, 2, 1, 0)
        } else if perfil & grupo::RAID1C3 != 0 {
            (3, 3, 1, 0)
        } else if perfil & grupo::RAID1C4 != 0 {
            (4, 4, 1, 0)
        } else if perfil & grupo::RAID10 != 0 {
            (2, usize::MAX, 2, 0)
        } else if perfil & grupo::RAID0 != 0 {
            (1, usize::MAX, 1, 0)
        } else if perfil & grupo::RAID5 != 0 {
            (2, usize::MAX, 1, 1)
        } else if perfil & grupo::RAID6 != 0 {
            (3, usize::MAX, 1, 2)
        } else {
            (1, 1, 1, 0)
        };
        let total_volumen = self.total_bytes;
        // El chunk del sistema solo guarda el árbol de chunks (un bloque de
        // árbol alcanza para decenas de chunks): con 8 MiB, lo que hace
        // mkfs.btrfs, sobra, y no se lleva el lugar que necesitan los
        // metadatos y los datos en un aparato justo.
        let tope = if tipo_chunk & grupo::SISTEMA != 0 {
            8 * MIB
        } else if tipo_chunk == grupo::DATOS {
            1024 * MIB
        } else {
            256 * MIB
        };
        let mut objetivo = (total_volumen / 10).min(tope);
        objetivo -= objetivo % MIB;
        objetivo = objetivo.max(MIB);
        // Aparatos candidatos con su hueco más grande, de mayor a menor.
        let mut candidatos: Vec<(u64, Vec<(u64, u64)>)> = Vec::new();
        for id in self.ids_presentes() {
            let h = self.huecos_fisicos(id)?;
            if h.iter().any(|&(_, l)| l >= LARGO_FRANJA) {
                candidatos.push((id, h));
            }
        }
        candidatos.sort_by_key(|(_, h)| core::cmp::Reverse(h.iter().map(|&(_, l)| l).max().unwrap_or(0)));
        let dup = perfil & grupo::DUP != 0;
        let mut usar = candidatos.len().min(maximo);
        if sub == 2 {
            usar -= usar % 2;
        }
        if usar < minimo || usar == 0 {
            return Err(ErrorArchivos::SinEspacio);
        }
        let elegidos = &candidatos[..usar];
        let franjas_por_aparato: u64 = if dup { 2 } else { 1 };
        let datos_por_fila: u64 = if sub == 2 {
            (usar / 2) as u64
        } else if paridad > 0 {
            (usar - paridad) as u64
        } else if perfil & grupo::RAID0 != 0 {
            usar as u64
        } else {
            1
        };
        // Tamaño de cada franja: lo que pide el objetivo, sin pasar de lo que
        // cabe en el aparato más justo (en DUP, dos veces en el mismo). Se
        // toma lo más grande que cabe, no la mitad de la mitad del objetivo:
        // achicar a saltos deja afuera lugar que había y hace fallar pedidos
        // (una extensión de datos que se reubica entera) que sí cabían.
        let cabe_en_todos = elegidos.iter().map(|(_, h)| mayor_que_cabe(h, franjas_por_aparato)).min().unwrap_or(0);
        let mut franja = (objetivo / datos_por_fila).min(cabe_en_todos).max(LARGO_FRANJA * 4);
        franja -= franja % LARGO_FRANJA;
        let mut fisicos: Vec<(u64, u64)>;
        loop {
            fisicos = Vec::new();
            let mut cabe = true;
            for (id, huecos) in elegidos {
                let mut hs = huecos.clone();
                for _ in 0..franjas_por_aparato {
                    match hs.iter().position(|&(_, l)| l >= franja) {
                        Some(i) => {
                            let (a, l) = hs[i];
                            fisicos.push((*id, a));
                            hs[i] = (a + franja, l - franja);
                        }
                        None => cabe = false,
                    }
                }
            }
            if cabe {
                break;
            }
            if franja <= LARGO_FRANJA * 4 {
                return Err(ErrorArchivos::SinEspacio);
            }
            franja /= 2;
            franja -= franja % LARGO_FRANJA;
        }
        let largo = franja * datos_por_fila;
        let logico = self.chunks.values().map(|c| c.fin()).max().unwrap_or(0).max(MIB);
        let logico = alinear_arriba(logico, LARGO_FRANJA);
        let franjas: Vec<Franja> = fisicos
            .iter()
            .map(|&(a, f)| {
                let uuid_aparato = self.items_aparato.get(&a).map(|d| uuid_en(d, aparato::UUID)).unwrap_or([0; 16]);
                Franja { aparato: a, fisico: f, uuid_aparato }
            })
            .collect();
        let chunk = Chunk {
            logico,
            largo,
            dueno: objeto::ARBOL_EXTENSIONES,
            largo_franja: LARGO_FRANJA,
            tipo: tipo_chunk | perfil,
            alineacion: LARGO_FRANJA as u32,
            ancho: LARGO_FRANJA as u32,
            sector: self.sector as u32,
            sub_franjas: sub,
            franjas,
        };
        let bytes_chunk = chunk.a_bytes();
        // El chunk y su grupo existen ya en memoria, para poder usarlos.
        self.chunks.insert(logico, chunk);
        let mut libres = BTreeMap::new();
        libres.insert(logico, largo);
        for (a, l) in self.franjas_super(logico, largo) {
            quitar_rango(&mut libres, a, l);
        }
        self.grupos.insert(
            logico,
            Grupo {
                inicio: logico,
                largo,
                banderas: tipo_chunk | perfil,
                usado: 0,
                libres,
                libres_listos: true,
                origen_libre: "chunk nuevo",
                item_sucio: true,
                libre_sucio: true,
            },
        );
        if let Some(u) = self.fisicos_usados.as_mut() {
            for &(a, f) in &fisicos {
                agregar_rango(u.entry(a).or_default(), f, franja);
            }
        }
        // Los chunks del sistema también van en el arreglo del superbloque:
        // sin él, el árbol de chunks que viva en este chunk no se puede leer
        // al montar.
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
        if paridad > 0 {
            self.incompat_nuevas |= incompatible::RAID56;
            self.incompat_quitadas &= !incompatible::RAID56;
        }
        if perfil & (grupo::RAID1C3 | grupo::RAID1C4) != 0 {
            self.incompat_nuevas |= incompatible::RAID1C34;
            self.incompat_quitadas &= !incompatible::RAID1C34;
        }
        Ok(ChunkUbicado { logico, bytes_chunk, fisicos, franja })
    }

    /// Segunda mitad de crear un chunk: sus ítems en el árbol de chunks (el
    /// chunk y los bytes usados de cada aparato) y en el de aparatos (una
    /// extensión por franja).
    fn escribir_chunk(&mut self, u: ChunkUbicado) -> R<()> {
        let ChunkUbicado { logico, bytes_chunk, fisicos, franja } = u;
        // Árbol de chunks: el chunk y cada aparato con sus bytes usados.
        self.insertar_item(objeto::ARBOL_CHUNKS, Clave::nueva(objeto::PRIMER_CHUNK, tipo::CHUNK, logico), &bytes_chunk)?;
        let mut por_aparato: BTreeMap<u64, u64> = BTreeMap::new();
        for &(a, _) in &fisicos {
            *por_aparato.entry(a).or_default() += franja;
        }
        for (id, suma) in por_aparato {
            let usados = match self.items_aparato.get_mut(&id) {
                Some(d) => {
                    let u = u64_en(d, aparato::USADOS) + suma;
                    poner_u64(d, aparato::USADOS, u);
                    u
                }
                None => {
                    return Err(self.danado("falta el ítem de un aparato", id, format!("no hay ítem (1, DEV_ITEM, {})", id)));
                }
            };
            if !self.modificar_item(objeto::ARBOL_CHUNKS, Clave::nueva(objeto::APARATOS, tipo::APARATO, id), &mut |d| {
                if d.len() >= aparato::TAMANO {
                    poner_u64(d, aparato::USADOS, usados);
                }
            })? {
                return Err(self.danado("falta el ítem del aparato en el árbol de chunks", id, format!("no hay ítem (1, DEV_ITEM, {})", id)));
            }
        }
        // Árbol de aparatos: una extensión por franja.
        let uuid_chunks = self.uuid_chunks;
        for &(a, f) in &fisicos {
            let mut d = vec![0u8; EXTENSION_APARATO];
            poner_u64(&mut d, 0, objeto::ARBOL_CHUNKS);
            poner_u64(&mut d, 8, objeto::PRIMER_CHUNK);
            poner_u64(&mut d, 16, logico);
            poner_u64(&mut d, 24, franja);
            d[32..48].copy_from_slice(&uuid_chunks);
            self.insertar_item(objeto::ARBOL_APARATOS, Clave::nueva(a, tipo::EXTENSION_APARATO, f), &d)?;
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
            let v1 = self.cache_v1_activa();
            for id in &sucios {
                if let Some(g) = self.grupos.get_mut(id) {
                    g.libre_sucio = false;
                }
                if v1 {
                    self.escribir_cache_v1(*id)?;
                }
            }
            return Ok(v1 && !sucios.is_empty());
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
                origen_libre: g.origen_libre,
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
        let mut sin_repartir = 0u64;
        for id in self.ids_presentes() {
            if let Ok(h) = self.huecos_fisicos(id) {
                sin_repartir += h.iter().map(|(_, l)| *l).sum::<u64>();
            }
        }
        en_grupos + sin_repartir
    }
}
