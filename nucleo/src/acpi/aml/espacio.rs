//! Espacio de nombres de ACPI: un árbol de nodos guardado en ranuras.
//!
//! Cada nodo se nombra con un `IdNodo` (índice de ranura y generación). Al
//! quitar un nodo su ranura cambia de generación, así que un `IdNodo` viejo
//! (una referencia a un objeto que creó un método ya terminado) deja de
//! encontrar nada en vez de apuntar a otro objeto.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use super::ErrorAml;
use super::nombres::{NombreAml, Segmento, texto_segmento};
use super::objetos::Objeto;

/// Saltos máximos al seguir una cadena de alias.
const MAX_SALTOS_ALIAS: usize = 16;

/// Identificador de un nodo del espacio de nombres.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct IdNodo {
    indice: u32,
    generacion: u32,
}

pub(super) struct Nodo {
    pub(super) nombre: Segmento,
    pub(super) padre: Option<IdNodo>,
    pub(super) hijos: BTreeMap<Segmento, IdNodo>,
    pub(super) objeto: Objeto,
    /// Tabla que lo creó (para `Unload`); `None` para los predefinidos y los
    /// creados por métodos.
    pub(super) tabla: Option<u16>,
    /// Orden de creación: los hijos se recorren en el orden en que se definieron.
    pub(super) secuencia: u64,
}

struct Ranura {
    generacion: u32,
    nodo: Option<Nodo>,
}

pub(super) struct EspacioNombres {
    ranuras: Vec<Ranura>,
    libres: Vec<u32>,
    vivos: usize,
    secuencia: u64,
}

impl EspacioNombres {
    /// Un espacio con solo la raíz.
    pub(super) fn nuevo() -> EspacioNombres {
        let raiz = Nodo {
            nombre: *b"\\___",
            padre: None,
            hijos: BTreeMap::new(),
            objeto: Objeto::Ambito,
            tabla: None,
            secuencia: 0,
        };
        EspacioNombres {
            ranuras: alloc::vec![Ranura {
                generacion: 0,
                nodo: Some(raiz),
            }],
            libres: Vec::new(),
            vivos: 1,
            secuencia: 1,
        }
    }

    pub(super) const fn raiz(&self) -> IdNodo {
        IdNodo {
            indice: 0,
            generacion: 0,
        }
    }

    pub(super) fn nodo(&self, id: IdNodo) -> Option<&Nodo> {
        let ranura = self.ranuras.get(id.indice as usize)?;
        if ranura.generacion != id.generacion {
            return None;
        }
        ranura.nodo.as_ref()
    }

    pub(super) fn nodo_mut(&mut self, id: IdNodo) -> Option<&mut Nodo> {
        let ranura = self.ranuras.get_mut(id.indice as usize)?;
        if ranura.generacion != id.generacion {
            return None;
        }
        ranura.nodo.as_mut()
    }

    pub(super) fn objeto(&self, id: IdNodo) -> Option<&Objeto> {
        self.nodo(id).map(|n| &n.objeto)
    }

    pub(super) fn hijo(&self, id: IdNodo, nombre: &Segmento) -> Option<IdNodo> {
        self.nodo(id)?.hijos.get(nombre).copied()
    }

    pub(super) fn padre(&self, id: IdNodo) -> Option<IdNodo> {
        self.nodo(id)?.padre
    }

    /// Cantidad de objetos vivos, con la raíz.
    pub(super) fn cantidad(&self) -> usize {
        self.vivos
    }

    /// Los hijos de `id` en el orden en que se definieron.
    pub(super) fn hijos_en_orden(&self, id: IdNodo) -> Vec<IdNodo> {
        let Some(nodo) = self.nodo(id) else {
            return Vec::new();
        };
        let mut hijos: Vec<(u64, IdNodo)> = nodo
            .hijos
            .values()
            .filter_map(|&h| self.nodo(h).map(|n| (n.secuencia, h)))
            .collect();
        hijos.sort_unstable_by_key(|&(secuencia, _)| secuencia);
        hijos.into_iter().map(|(_, h)| h).collect()
    }

    /// Todos los nodos, primero el padre y después sus hijos en orden de definición.
    pub(super) fn preorden(&self) -> Vec<IdNodo> {
        let mut lista = Vec::with_capacity(self.vivos);
        let mut pendientes = alloc::vec![self.raiz()];
        while let Some(id) = pendientes.pop() {
            lista.push(id);
            let hijos = self.hijos_en_orden(id);
            pendientes.extend(hijos.into_iter().rev());
        }
        lista
    }

    /// Crea un nodo hijo de `padre`. Falla si ya existe o si `padre` ya no existe.
    pub(super) fn crear(
        &mut self,
        padre: IdNodo,
        nombre: Segmento,
        objeto: Objeto,
        tabla: Option<u16>,
    ) -> Result<IdNodo, ErrorAml> {
        let Some(nodo_padre) = self.nodo(padre) else {
            return Err(fallo!(
                NoEncontrado,
                "el ámbito donde se quería crear {} ya no existe",
                texto_segmento(&nombre)
            ));
        };
        if nodo_padre.hijos.contains_key(&nombre) {
            return Err(fallo!(
                YaExiste,
                "{} ya existe",
                self.ruta_de_hijo(padre, &nombre)
            ));
        }
        let secuencia = self.secuencia;
        self.secuencia += 1;
        let nodo = Nodo {
            nombre,
            padre: Some(padre),
            hijos: BTreeMap::new(),
            objeto,
            tabla,
            secuencia,
        };
        let id = match self.libres.pop() {
            Some(indice) => {
                let Some(ranura) = self.ranuras.get_mut(indice as usize) else {
                    return Err(fallo!(Interno, "la lista de ranuras libres tiene un índice que no existe"));
                };
                ranura.nodo = Some(nodo);
                IdNodo {
                    indice,
                    generacion: ranura.generacion,
                }
            }
            None => {
                let indice = u32::try_from(self.ranuras.len())
                    .map_err(|_| fallo!(Limite, "demasiados objetos en el espacio de nombres"))?;
                self.ranuras.push(Ranura {
                    generacion: 0,
                    nodo: Some(nodo),
                });
                IdNodo { indice, generacion: 0 }
            }
        };
        if let Some(p) = self.nodo_mut(padre) {
            p.hijos.insert(nombre, id);
        }
        self.vivos += 1;
        Ok(id)
    }

    /// Quita un nodo con todo lo que cuelga de él. La raíz no se quita.
    pub(super) fn quitar(&mut self, id: IdNodo) {
        if id == self.raiz() {
            return;
        }
        let Some(nodo) = self.nodo(id) else {
            return;
        };
        let (padre, nombre) = (nodo.padre, nodo.nombre);
        if let Some(p) = padre.and_then(|p| self.nodo_mut(p)) {
            if p.hijos.get(&nombre) == Some(&id) {
                p.hijos.remove(&nombre);
            }
        }
        let mut pendientes = alloc::vec![id];
        while let Some(actual) = pendientes.pop() {
            let Some(ranura) = self.ranuras.get_mut(actual.indice as usize) else {
                continue;
            };
            if ranura.generacion != actual.generacion {
                continue;
            }
            if let Some(n) = ranura.nodo.take() {
                pendientes.extend(n.hijos.values().copied());
                ranura.generacion = ranura.generacion.wrapping_add(1);
                self.libres.push(actual.indice);
                self.vivos -= 1;
            }
        }
    }

    /// Ruta absoluta de un nodo (`\_SB_.PCI0`).
    pub(super) fn ruta(&self, id: IdNodo) -> String {
        let mut segmentos = Vec::new();
        let mut actual = Some(id);
        while let Some(a) = actual {
            let Some(n) = self.nodo(a) else {
                return String::from("(objeto eliminado)");
            };
            if n.padre.is_none() {
                break;
            }
            segmentos.push(n.nombre);
            actual = n.padre;
        }
        let mut texto = String::from("\\");
        for (i, s) in segmentos.iter().rev().enumerate() {
            if i > 0 {
                texto.push('.');
            }
            texto.push_str(texto_segmento(s));
        }
        texto
    }

    fn ruta_de_hijo(&self, padre: IdNodo, nombre: &Segmento) -> String {
        let mut texto = self.ruta(padre);
        if texto.len() > 1 {
            texto.push('.');
        }
        texto.push_str(texto_segmento(nombre));
        texto
    }

    /// Sigue una cadena de alias hasta el objeto real.
    pub(super) fn seguir_alias(&self, id: IdNodo) -> Option<IdNodo> {
        let mut actual = id;
        for _ in 0..MAX_SALTOS_ALIAS {
            match self.nodo(actual)?.objeto {
                Objeto::Alias(destino) => actual = destino,
                _ => return Some(actual),
            }
        }
        None
    }

    /// Nodo desde donde empieza un nombre: la raíz, o `ambito` subido `^` veces.
    fn inicio(&self, ambito: IdNodo, nombre: &NombreAml) -> Option<IdNodo> {
        let mut actual = if nombre.absoluto { self.raiz() } else { ambito };
        for _ in 0..nombre.subir {
            actual = self.padre(actual)?;
        }
        Some(actual)
    }

    /// Busca un nombre desde `ambito` con las reglas de ACPI: un solo segmento
    /// sin prefijos se busca en el ámbito y después en cada padre hasta la
    /// raíz; cualquier otro nombre se resuelve sin subir. El resultado puede
    /// ser un alias (se sigue con `seguir_alias`).
    pub(super) fn buscar(&self, ambito: IdNodo, nombre: &NombreAml) -> Option<IdNodo> {
        if nombre.es_simple() {
            let segmento = nombre.segmentos.first()?;
            let mut actual = Some(ambito);
            while let Some(a) = actual {
                if let Some(h) = self.hijo(a, segmento) {
                    return Some(h);
                }
                actual = self.padre(a);
            }
            return None;
        }
        let mut actual = self.inicio(ambito, nombre)?;
        for (i, segmento) in nombre.segmentos.iter().enumerate() {
            if i > 0 {
                actual = self.seguir_alias(actual)?;
            }
            actual = self.hijo(actual, segmento)?;
        }
        Some(actual)
    }

    /// Dónde se crearía `nombre` desde `ambito`: el nodo padre (que debe
    /// existir) y el último segmento. Sin búsqueda hacia arriba.
    pub(super) fn ubicar_para_crear(&self, ambito: IdNodo, nombre: &NombreAml) -> Result<(IdNodo, Segmento), ErrorAml> {
        let Some((ultimo, intermedios)) = nombre.segmentos.split_last() else {
            return Err(fallo!(Formato, "se quiso crear un objeto con el nombre nulo"));
        };
        let mut actual = self.inicio(ambito, nombre).ok_or_else(|| {
            fallo!(
                NoEncontrado,
                "el nombre {} sube más allá de la raíz desde {}",
                nombre.texto(),
                self.ruta(ambito)
            )
        })?;
        for segmento in intermedios {
            actual = self
                .seguir_alias(actual)
                .and_then(|a| self.hijo(a, segmento))
                .ok_or_else(|| {
                    fallo!(
                        NoEncontrado,
                        "no existe el ámbito {} para crear {} desde {}",
                        texto_segmento(segmento),
                        nombre.texto(),
                        self.ruta(ambito)
                    )
                })?;
        }
        let actual = self
            .seguir_alias(actual)
            .ok_or_else(|| fallo!(NoEncontrado, "el ámbito de {} es un alias roto", nombre.texto()))?;
        Ok((actual, *ultimo))
    }
}
