//! Estadísticas del núcleo: un árbol de nodos con nombre que reúne las
//! mediciones que el núcleo ya lleva, expuesto a los programas con dos
//! llamadas (`EstadisticasListar` y `EstadisticasLeer`, recurso
//! `TipoRecurso::Estadisticas`).
//!
//! ```text
//! sistema/…            tiempo encendido, CPU, procesos, hilos, arranque
//! cpu/<n>/…            tiempos, cuentas, tasas, latencias, estados C de cada CPU
//! planificador/…       cambios de contexto, hilos listos, utilización
//! memoria/…            total, libre, zonas, páginas por estado, presión
//! procesos/<id>/…      tiempos, fallos de página, manijas, hilos/<id>/…
//! grupos/<id>/…        contabilidad y límites de cada grupo
//! aparatos/<ruta>/…    cada función PCI: interrupciones, fallos de DMA, entrega
//! interrupciones/…     atendidas, vectores de usuario, línea de la SCI
//! energia/…            control de frecuencia, política, temperatura
//! traza/…              categorías encendidas y anillo de cada CPU
//! registro/…           entradas, perdidos, bytes usados
//! ```
//!
//! # Cómo se lee
//! - **Los valores se calculan al leer.** Un nodo no guarda nada: cada hoja es
//!   una función que mira el contador del núcleo en ese momento. No hay copias
//!   que se desactualicen.
//! - **Sin candados que traben.** Ninguna hoja ni ningún recorrido llama a
//!   `lock()`: las cuentas son atómicas, y lo único que está bajo candado (las
//!   listas de procesos, hilos y grupos, el estado de un hilo o de un aparato)
//!   se toma con `try_lock`, sin esperar. Si está tomado en ese instante, la
//!   llamada vuelve con `DebeEsperar` y el programa la repite. Lo que
//!   necesitaría un candado largo no se expone (la memoria residente de un
//!   proceso, el montón en uso, la temperatura en vivo).
//! - **La forma del árbol es la de este módulo**, no la de ninguna otra: los
//!   nombres de los nodos fijos están en `arbol.rs`, y los que dependen de lo
//!   que haya (CPU, procesos, hilos, grupos, aparatos, estados C) los dan las
//!   funciones de `dinamicos.rs`.
//!
//! El formato de lo que se entrega a los programas está en
//! `comun::estadisticas`.

mod arbol;
mod dinamicos;
mod nombre;

use alloc::sync::Arc;

use comun::estadisticas::{Escritor, MAX_SEGMENTOS, bandera_hijo, partir_ruta};
use comun::llamadas::Error;

use crate::aparatos::pci::Funcion;
use crate::tareas::{Grupo, Hilo, Proceso};

/// Lo que se fue resolviendo al bajar por una ruta: cada nivel dinámico deja
/// aquí el elemento que su nombre eligió.
#[derive(Default)]
pub struct Contexto {
    /// CPU elegida por un nivel `cpu/<n>`.
    pub cpu: usize,
    /// Número del elemento elegido en un nivel de lista numerada (un estado C).
    pub indice: usize,
    pub proceso: Option<Arc<Proceso>>,
    pub hilo: Option<Arc<Hilo>>,
    pub grupo: Option<Arc<Grupo>>,
    pub funcion: Option<&'static Funcion>,
}

impl Contexto {
    /// El proceso elegido (si la ruta bajó por un nivel de procesos).
    pub fn proceso(&self) -> Result<&Arc<Proceso>, Error> {
        self.proceso.as_ref().ok_or(Error::Interno)
    }

    pub fn hilo(&self) -> Result<&Arc<Hilo>, Error> {
        self.hilo.as_ref().ok_or(Error::Interno)
    }

    pub fn grupo(&self) -> Result<&Arc<Grupo>, Error> {
        self.grupo.as_ref().ok_or(Error::Interno)
    }

    pub fn funcion(&self) -> Result<&'static Funcion, Error> {
        self.funcion.ok_or(Error::Interno)
    }
}

/// Calcula el valor de una hoja y lo escribe.
pub type Valor = fn(&Contexto, &mut Escritor) -> Result<(), Error>;

/// Un nodo del árbol. Puede tener valor, hijos o las dos cosas.
pub struct Nodo {
    pub nombre: &'static str,
    pub valor: Option<Valor>,
    pub hijos: Hijos,
}

/// Los hijos de un nodo.
#[derive(Clone, Copy)]
pub enum Hijos {
    Ninguno,
    /// Hijos que siempre están.
    Fijos(&'static [Nodo]),
    /// Hijos que dependen de lo que haya en el sistema.
    Dinamicos(&'static Dinamico),
}

/// Un nivel del árbol cuyos hijos dependen de lo que haya.
pub struct Dinamico {
    /// Reconoce el nombre de un hijo y deja lo que eligió en el contexto;
    /// `NoEncontrado` si no hay ninguno con ese nombre.
    pub resolver: fn(&str, &mut Contexto) -> Result<(), Error>,
    /// Da el nombre de cada hijo que hay ahora.
    pub enumerar: fn(&Contexto, &mut dyn FnMut(&str)) -> Result<(), Error>,
    /// Cómo es cada hijo (su valor y sus propios hijos); su nombre no se usa.
    pub elemento: &'static Nodo,
}

impl Nodo {
    /// Banderas con que se lista este nodo como hijo de otro.
    fn banderas(&self) -> u8 {
        let mut banderas = 0;
        if self.valor.is_some() {
            banderas |= bandera_hijo::TIENE_VALOR;
        }
        if !matches!(self.hijos, Hijos::Ninguno) {
            banderas |= bandera_hijo::TIENE_HIJOS;
        }
        banderas
    }
}

/// Baja por `ruta` hasta su nodo, dejando en el contexto lo que eligió cada
/// nivel dinámico.
fn resolver(ruta: &str) -> Result<(&'static Nodo, Contexto), Error> {
    let mut segmentos = [""; MAX_SEGMENTOS];
    let cantidad = partir_ruta(ruta, &mut segmentos).map_err(|()| Error::ArgumentoInvalido)?;
    let mut contexto = Contexto::default();
    let mut nodo: &'static Nodo = &arbol::RAIZ;
    for segmento in &segmentos[..cantidad] {
        nodo = match nodo.hijos {
            Hijos::Ninguno => return Err(Error::NoEncontrado),
            Hijos::Fijos(lista) => lista.iter().find(|hijo| hijo.nombre == *segmento).ok_or(Error::NoEncontrado)?,
            Hijos::Dinamicos(nivel) => {
                (nivel.resolver)(segmento, &mut contexto)?;
                nivel.elemento
            }
        };
    }
    Ok((nodo, contexto))
}

/// Escribe en `salida` los hijos del nodo `ruta` y devuelve cuántos son.
pub fn listar(ruta: &str, salida: &mut Escritor) -> Result<usize, Error> {
    let (nodo, contexto) = resolver(ruta)?;
    let mut cantidad = 0usize;
    match nodo.hijos {
        Hijos::Ninguno => {}
        Hijos::Fijos(lista) => {
            for hijo in lista {
                salida.hijo(hijo.nombre, hijo.banderas());
                cantidad += 1;
            }
        }
        Hijos::Dinamicos(nivel) => {
            let banderas = nivel.elemento.banderas();
            (nivel.enumerar)(&contexto, &mut |nombre| {
                salida.hijo(nombre, banderas);
                cantidad += 1;
            })?;
        }
    }
    Ok(cantidad)
}

/// Calcula ahora el valor del nodo `ruta` y lo escribe en `salida` (`Nada` si
/// el nodo no tiene valor propio).
pub fn leer(ruta: &str, salida: &mut Escritor) -> Result<(), Error> {
    let (nodo, contexto) = resolver(ruta)?;
    match nodo.valor {
        Some(calcular) => calcular(&contexto, salida),
        None => {
            salida.nada();
            Ok(())
        }
    }
}
