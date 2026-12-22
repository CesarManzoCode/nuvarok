//! Revisión del volumen: recorre todos los árboles y compara lo que
//! encuentra con el árbol de extensiones (cuentas de referencias de cada
//! bloque de árbol y de cada extensión de datos), los bytes usados de cada
//! grupo y del superbloque, el árbol de espacio libre o la caché v1, los
//! chunks contra el arreglo del superbloque y el árbol de aparatos (lo que
//! el montaje necesita para encontrarlos), y con cuotas simples, la cuenta
//! de cada grupo contra los dueños de las extensiones.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::espacio::{agregar_rango, quitar_rango};
use crate::formato::*;
use crate::cache_libre::CacheGrupo;
use crate::referencias::{es_arbol_fs, ItemExtension};
use crate::{AparatoBloques, ErrorArchivos, Volumen};

/// Lo que encontró la revisión.
#[derive(Clone, Debug, Default)]
pub struct Revision {
    /// Árboles recorridos.
    pub arboles: u64,
    /// Bloques de árbol distintos.
    pub bloques_arbol: u64,
    /// Extensiones de datos distintas.
    pub extensiones_datos: u64,
    /// Ítems de extensión de archivo vistos.
    pub referencias_datos: u64,
    /// Grupos de bloques revisados.
    pub grupos: u64,
    /// Si se comparó el árbol de espacio libre.
    pub espacio_libre_revisado: bool,
    /// Cada problema, completo.
    pub errores: Vec<String>,
}

impl Revision {
    pub fn bien(&self) -> bool {
        self.errores.is_empty()
    }
}

impl<B: AparatoBloques> Volumen<B> {
    /// Revisa el volumen tal como está confirmado (antes confirma lo
    /// sin confirmar, si el montaje es de escritura).
    pub fn comprobar(&mut self) -> Result<Revision, ErrorArchivos> {
        if !self.solo_lectura && self.trans != 0 {
            self.confirmar()?;
        }
        let mut rev = Revision::default();
        // Árboles: el raíz, el de chunks y todos los del árbol raíz.
        let mut arboles: Vec<(u64, u64, u8)> = Vec::new();
        arboles.push((objeto::ARBOL_RAIZ, self.sb.raiz(), self.sb.nivel_raiz()));
        arboles.push((objeto::ARBOL_CHUNKS, self.sb.raiz_chunks(), self.sb.nivel_chunks()));
        let mut items_raiz: Vec<(u64, u64, u8)> = Vec::new();
        self.recorrer(objeto::ARBOL_RAIZ, Clave::MINIMA, &mut |k, d| {
            if k.tipo == tipo::RAIZ && d.len() >= raiz::TAMANO_VIEJO {
                items_raiz.push((k.objeto, u64_en(d, raiz::BYTENR), d[raiz::NIVEL]));
            }
            true
        })?;
        arboles.extend(items_raiz);
        rev.arboles = arboles.len() as u64;

        // Referencias esperadas de cada bloque y de cada extensión de datos.
        let mut esperadas_arbol: BTreeMap<u64, u64> = BTreeMap::new();
        let mut esperadas_datos: BTreeMap<u64, (u64, u64)> = BTreeMap::new();
        let mut vistos: BTreeSet<u64> = BTreeSet::new();
        for &(id, bytenr, nivel) in &arboles {
            *esperadas_arbol.entry(bytenr).or_insert(0) += 1;
            let mut pila: Vec<(u64, u8)> = Vec::new();
            pila.push((bytenr, nivel));
            while let Some((b, n)) = pila.pop() {
                if !vistos.insert(b) {
                    continue;
                }
                let bloque = match self.bloque(b, Some(n), None) {
                    Ok(x) => x,
                    Err(e) => {
                        rev.errores.push(format!(
                            "árbol {}: no se pudo leer el bloque {:#x} (nivel {}): {}",
                            id,
                            b,
                            n,
                            self.dano.clone().unwrap_or_else(|| format!("{}", e))
                        ));
                        continue;
                    }
                };
                if n > 0 {
                    for i in 0..cab_items(&bloque) {
                        let h = nodo_ptr(&bloque, i);
                        *esperadas_arbol.entry(h).or_insert(0) += 1;
                        pila.push((h, n - 1));
                    }
                } else if es_arbol_fs(cab_dueno(&bloque)) || es_arbol_fs(id) || id == objeto::ARBOL_RAIZ {
                    for i in 0..cab_items(&bloque) {
                        let k = hoja_clave(&bloque, i);
                        if k.tipo != tipo::DATOS {
                            continue;
                        }
                        if let Some(fe) = ExtensionArchivo::leer(hoja_datos(&bloque, i)) {
                            if fe.tiene_disco() {
                                let e = esperadas_datos.entry(fe.disco).or_insert((0, fe.bytes_disco));
                                e.0 += 1;
                                rev.referencias_datos += 1;
                            }
                        }
                    }
                }
            }
        }
        rev.bloques_arbol = vistos.len() as u64;
        rev.extensiones_datos = esperadas_datos.len() as u64;

        // Lo que dice el árbol de extensiones.
        let nodo = self.nodo as u64;
        let mut items: Vec<(Clave, Vec<u8>)> = Vec::new();
        let mut aparte: BTreeMap<u64, u64> = BTreeMap::new();
        self.recorrer(objeto::ARBOL_EXTENSIONES, Clave::MINIMA, &mut |k, d| {
            match k.tipo {
                tipo::EXTENSION | tipo::METADATOS => items.push((*k, d.to_vec())),
                tipo::REF_ARBOL | tipo::REF_ARBOL_COMPARTIDA => *aparte.entry(k.objeto).or_insert(0) += 1,
                tipo::REF_DATOS if d.len() >= 28 => *aparte.entry(k.objeto).or_insert(0) += u32_en(d, 24) as u64,
                tipo::REF_DATOS_COMPARTIDA if d.len() >= 4 => *aparte.entry(k.objeto).or_insert(0) += u32_en(d, 0) as u64,
                _ => {}
            }
            true
        })?;
        let mut usados_por_grupo: BTreeMap<u64, u64> = BTreeMap::new();
        let mut ocupados: BTreeMap<u64, u64> = BTreeMap::new();
        let mut total_usado = 0u64;
        let mut con_item: BTreeSet<u64> = BTreeSet::new();
        for (k, d) in &items {
            let es_arbol = k.tipo == tipo::METADATOS || u64_en(d, 16) & extension::ARBOL != 0;
            let largo = if k.tipo == tipo::METADATOS { nodo } else { k.desp };
            total_usado += largo;
            agregar_rango(&mut ocupados, k.objeto, largo);
            if let Some(g) = self.grupo_de(k.objeto) {
                *usados_por_grupo.entry(g).or_insert(0) += largo;
            } else {
                rev.errores.push(format!("extensión en {:#x} fuera de todo grupo de bloques", k.objeto));
            }
            con_item.insert(k.objeto);
            let item = match ItemExtension::leer(k, d) {
                Some(i) => i,
                None => {
                    rev.errores.push(format!("ítem de extensión {:?} mal formado ({} bytes)", k, d.len()));
                    continue;
                }
            };
            let en_linea: u64 = item.en_linea.iter().map(|(_, c)| *c).sum();
            let suma = en_linea + aparte.get(&k.objeto).copied().unwrap_or(0);
            if suma != item.refs {
                rev.errores.push(format!(
                    "extensión {:#x}: el ítem dice {} referencias y sus referencias inversas suman {}",
                    k.objeto, item.refs, suma
                ));
            }
            let esperadas = if es_arbol {
                esperadas_arbol.get(&k.objeto).copied().unwrap_or(0)
            } else {
                esperadas_datos.get(&k.objeto).map(|(c, _)| *c).unwrap_or(0)
            };
            if esperadas != item.refs {
                rev.errores.push(format!(
                    "{} {:#x}: el árbol de extensiones dice {} referencias y los árboles tienen {}",
                    if es_arbol { "bloque de árbol" } else { "extensión de datos" },
                    k.objeto,
                    item.refs,
                    esperadas
                ));
            }
        }
        for (&b, &c) in &esperadas_arbol {
            if !con_item.contains(&b) {
                rev.errores.push(format!("bloque de árbol {:#x} referido {} veces y sin ítem en el árbol de extensiones", b, c));
            }
        }
        for (&b, &(c, _)) in &esperadas_datos {
            if !con_item.contains(&b) {
                rev.errores.push(format!("extensión de datos {:#x} referida {} veces y sin ítem en el árbol de extensiones", b, c));
            }
        }

        // Grupos y superbloque.
        if total_usado != self.sb.usados() {
            rev.errores.push(format!("el superbloque dice {} bytes usados y las extensiones suman {}", self.sb.usados(), total_usado));
        }
        let grupos: Vec<(u64, u64, u64)> = self.grupos.values().map(|g| (g.inicio, g.largo, g.usado)).collect();
        rev.grupos = grupos.len() as u64;
        let mut fst_revisado = false;
        let v1 = self.cache_v1_activa() && u64_en(&self.sb.bytes, sb::GEN_CACHE) == self.sb.generacion();
        for (ini, largo, usado) in grupos {
            let real = usados_por_grupo.get(&ini).copied().unwrap_or(0);
            if real != usado {
                rev.errores.push(format!("grupo en {:#x}: su ítem dice {} bytes usados y sus extensiones suman {}", ini, usado, real));
            }
            if v1 {
                let mut libre = BTreeMap::new();
                libre.insert(ini, largo);
                for (&a, &l) in ocupados.range(..ini + largo) {
                    if a + l > ini {
                        quitar_rango(&mut libre, a, l);
                    }
                }
                match self.leer_cache_v1(ini)? {
                    CacheGrupo::Ninguna => {}
                    CacheGrupo::Mal(m) => rev.errores.push(format!("grupo en {:#x}: caché de espacio libre v1: {}", ini, m)),
                    CacheGrupo::Rangos(mut escrito) => {
                        fst_revisado = true;
                        for (a, l) in self.franjas_super(ini, largo) {
                            quitar_rango(&mut libre, a, l);
                            quitar_rango(&mut escrito, a, l);
                        }
                        if libre != escrito {
                            rev.errores.push(format!(
                                "grupo en {:#x}: la caché de espacio libre v1 tiene {} rangos ({} bytes) y lo libre según las extensiones son {} rangos ({} bytes)",
                                ini,
                                escrito.len(),
                                escrito.values().sum::<u64>(),
                                libre.len(),
                                libre.values().sum::<u64>()
                            ));
                        }
                    }
                }
            }
            if self.arbol_libre {
                let mut libre = BTreeMap::new();
                libre.insert(ini, largo);
                for (&a, &l) in ocupados.range(..ini + largo) {
                    if a + l > ini {
                        quitar_rango(&mut libre, a, l);
                    }
                }
                let super_ = self.franjas_super(ini, largo);
                match self.leer_espacio_libre(ini, largo)? {
                    Some(mut escrito) => {
                        fst_revisado = true;
                        // Las copias del superbloque pueden figurar como
                        // libres o no: se comparan sin ellas.
                        for &(a, l) in &super_ {
                            quitar_rango(&mut libre, a, l);
                            quitar_rango(&mut escrito, a, l);
                        }
                        if libre != escrito {
                            let bytes_libre: u64 = libre.values().sum();
                            let bytes_escrito: u64 = escrito.values().sum();
                            rev.errores.push(format!(
                                "grupo en {:#x}: el árbol de espacio libre tiene {} rangos ({} bytes) y lo libre según las extensiones son {} rangos ({} bytes)",
                                ini,
                                escrito.len(),
                                bytes_escrito,
                                libre.len(),
                                bytes_libre
                            ));
                        }
                    }
                    None => rev.errores.push(format!("grupo en {:#x}: no tiene información en el árbol de espacio libre", ini)),
                }
            }
        }
        rev.espacio_libre_revisado = fst_revisado;

        // Chunks: lo que el montaje necesita para encontrarlos. Cada chunk
        // del árbol de chunks del sistema va también en el arreglo del
        // superbloque (y nada más va ahí), y cada franja de cada chunk tiene
        // su extensión de aparato que la nombra (y ninguna sobra).
        self.revisar_chunks(&mut rev)?;

        // Cuotas simples: cada grupo debe decir lo que su dueño tiene según
        // el árbol de extensiones.
        if self.cuotas_activas && self.cuotas_simples.is_some() {
            let cuentas = self.cuotas_simples_de_cero()?;
            let (escritos, padres, faltan) = self.grupos_cuota()?;
            for q in faltan {
                rev.errores.push(format!("cuotas simples: el subvolumen {} no tiene grupo de cuota", q));
            }
            let mut esperados = escritos.clone();
            for (&q, g) in esperados.iter_mut() {
                if q >> 48 == 0 {
                    *g = [cuentas.get(&q).copied().unwrap_or(0); 4];
                }
            }
            crate::cuotas::sumar_superiores(&mut esperados, &padres);
            for (q, g) in &esperados {
                let e = escritos.get(q).copied().unwrap_or([0; 4]);
                if e != *g {
                    rev.errores.push(format!(
                        "cuotas simples: el grupo {}/{} dice referido {} y exclusivo {}, y sus extensiones suman {}",
                        q >> 48,
                        q & ((1 << 48) - 1),
                        e[0],
                        e[2],
                        g[0]
                    ));
                }
            }
        }
        Ok(rev)
    }

    /// Compara el árbol de chunks con el arreglo de chunks del sistema del
    /// superbloque y con las extensiones del árbol de aparatos.
    fn revisar_chunks(&mut self, rev: &mut Revision) -> Result<(), ErrorArchivos> {
        let mut del_arbol: BTreeMap<u64, Vec<u8>> = BTreeMap::new();
        self.recorrer(objeto::ARBOL_CHUNKS, Clave::MINIMA, &mut |k, d| {
            if k.tipo == tipo::CHUNK {
                del_arbol.insert(k.desp, d.to_vec());
            }
            true
        })?;
        let arreglo = match crate::mapa::chunks_del_arreglo(self.sb.arreglo_sistema()) {
            Some(a) => a,
            None => {
                rev.errores.push(String::from("el arreglo de chunks del sistema del superbloque no se puede leer"));
                Vec::new()
            }
        };
        let en_arreglo: BTreeSet<u64> = arreglo.iter().map(|c| c.logico).collect();
        let mut chunks = Vec::new();
        for (&logico, d) in &del_arbol {
            match crate::mapa::Chunk::leer(logico, d) {
                Some((c, _)) => chunks.push(c),
                None => rev.errores.push(format!("el chunk en {:#x} del árbol de chunks no se puede leer", logico)),
            }
        }
        for c in &chunks {
            if c.tipo & grupo::SISTEMA != 0 && !en_arreglo.contains(&c.logico) {
                rev.errores.push(format!(
                    "el chunk del sistema en {:#x} está en el árbol de chunks y no en el arreglo del superbloque: el árbol de chunks que viva en él no se puede leer al montar",
                    c.logico
                ));
            }
        }
        for c in &arreglo {
            match chunks.iter().find(|x| x.logico == c.logico) {
                Some(x) if x.tipo & grupo::SISTEMA != 0 && x.largo == c.largo => {}
                _ => rev.errores.push(format!(
                    "el arreglo del superbloque tiene un chunk en {:#x} que no es un chunk del sistema igual en el árbol de chunks",
                    c.logico
                )),
            }
        }
        // Extensiones de aparato: (aparato, físico) → (chunk, largo).
        let mut extensiones: BTreeMap<(u64, u64), (u64, u64)> = BTreeMap::new();
        self.recorrer(objeto::ARBOL_APARATOS, Clave::MINIMA, &mut |k, d| {
            if k.tipo == tipo::EXTENSION_APARATO && d.len() >= EXTENSION_APARATO {
                extensiones.insert((k.objeto, k.desp), (u64_en(d, 16), u64_en(d, 24)));
            }
            true
        })?;
        for c in &chunks {
            let l = c.largo_por_franja();
            for f in &c.franjas {
                match extensiones.remove(&(f.aparato, f.fisico)) {
                    Some((logico, largo)) if logico == c.logico && largo == l => {}
                    Some((logico, largo)) => rev.errores.push(format!(
                        "la extensión del aparato {} en {:#x} dice ser del chunk {:#x} con {} bytes, y es la franja del chunk {:#x} de {} bytes",
                        f.aparato, f.fisico, logico, largo, c.logico, l
                    )),
                    None => rev.errores.push(format!(
                        "la franja del chunk {:#x} en el aparato {} ({:#x}) no tiene su extensión en el árbol de aparatos",
                        c.logico, f.aparato, f.fisico
                    )),
                }
            }
        }
        for ((a, f), (logico, _)) in extensiones {
            rev.errores.push(format!("la extensión del aparato {} en {:#x} nombra el chunk {:#x}, que no tiene esa franja", a, f, logico));
        }
        Ok(())
    }
}
