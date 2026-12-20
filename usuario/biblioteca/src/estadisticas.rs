//! Estadísticas del núcleo: recorrer su árbol de nodos y leer sus valores.
//!
//! El núcleo reúne sus mediciones en un árbol de nodos con nombre
//! (`cpu/3/tiempo_usuario_ns`, `memoria/libre`, `procesos/<id>/hilos`,
//! `aparatos/<ruta>/interrupciones`, `registro/perdidos`…) y calcula cada
//! valor en el momento de leerlo. Se pide con un recurso `Estadisticas` (o el
//! raíz), que se deriva con `Recurso::derivar(TipoRecurso::Estadisticas)`.
//!
//! Las funciones son métodos de `Recurso`:
//! - `estadisticas_listar(ruta)`: los hijos de un nodo.
//! - `estadisticas_leer(ruta)`: su valor, tipado (`Valor`).
//! - `estadisticas_leer_natural(ruta)` y `estadisticas_leer_entero(ruta)`:
//!   atajos para los nodos que son un número.
//! - `estadisticas_recorrer(ruta, visitar)`: recorre en profundidad todo lo que
//!   cuelga de un nodo y entrega el valor de cada nodo que lo tiene.
//!
//! La ruta es de nombres separados por `/`, sin `/` al principio ni al final;
//! la vacía es la raíz. Si el núcleo no puede leer algo sin esperar a un
//! candado, la biblioteca repite la llamada unas cuantas veces antes de
//! devolver `DebeEsperar`.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

use comun::estadisticas::{Cabecera, Lector, MAX_PROFUNDIDAD, bandera_hijo};

use crate::llamada::{self, Error, ErrorBufer};
use crate::manija::Recurso;

/// Veces que se repite una llamada que dio `DebeEsperar` antes de rendirse.
const REINTENTOS: u32 = 256;

/// El valor de un nodo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Valor {
    /// El nodo no tiene valor propio (solo hijos).
    Nada,
    /// Un número con signo. Los contadores sin signo del núcleo llegan así
    /// (uno que no cabe llega como `i64::MAX`).
    Entero(i64),
    Texto(String),
    Lista(Vec<Valor>),
}

impl Valor {
    /// El número, si es un entero.
    pub fn como_entero(&self) -> Option<i64> {
        match self {
            Valor::Entero(v) => Some(*v),
            _ => None,
        }
    }

    /// El número, si es un entero que no es negativo.
    pub fn como_natural(&self) -> Option<u64> {
        match self {
            Valor::Entero(v) => u64::try_from(*v).ok(),
            _ => None,
        }
    }

    pub fn como_texto(&self) -> Option<&str> {
        match self {
            Valor::Texto(t) => Some(t),
            _ => None,
        }
    }

    pub fn como_lista(&self) -> Option<&[Valor]> {
        match self {
            Valor::Lista(l) => Some(l),
            _ => None,
        }
    }
}

impl fmt::Display for Valor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Valor::Nada => f.write_str("-"),
            Valor::Entero(v) => write!(f, "{v}"),
            Valor::Texto(t) => write!(f, "\"{t}\""),
            Valor::Lista(l) => {
                f.write_str("[")?;
                for (i, v) in l.iter().enumerate() {
                    if i > 0 {
                        f.write_str(", ")?;
                    }
                    write!(f, "{v}")?;
                }
                f.write_str("]")
            }
        }
    }
}

/// Un hijo de un nodo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hijo {
    pub nombre: String,
    /// El hijo tiene valor propio.
    pub tiene_valor: bool,
    /// El hijo tiene hijos.
    pub tiene_hijos: bool,
}

/// Lo que encontró `estadisticas_recorrer`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Recorrido {
    /// Nodos que se visitaron (con o sin valor), sin contar el de partida.
    pub nodos: usize,
    /// Nodos con valor que se entregaron a `visitar`.
    pub con_valor: usize,
    /// Nodos que estaban en una lista y ya no estaban al pedirlos (un proceso
    /// o un hilo que terminó en medio del recorrido).
    pub desaparecidos: usize,
}

/// Pide con un búfer que crece mientras el núcleo diga que no cabe y repite
/// si el núcleo dice que debe esperar. Devuelve los bytes y el segundo valor
/// que dio la llamada.
fn pedir(mut llamar: impl FnMut(&mut [u8]) -> Result<(usize, usize), ErrorBufer>) -> Result<(Vec<u8>, usize), Error> {
    let mut capacidad = 1024usize;
    let mut esperas = 0u32;
    loop {
        let mut bufer = vec![0u8; capacidad];
        match llamar(&mut bufer) {
            Ok((n, extra)) => {
                bufer.truncate(n.min(capacidad));
                return Ok((bufer, extra));
            }
            Err(e) if e.es_bufer_chico() => {
                let necesario = usize::try_from(e.extra).map_err(|_| Error::SinMemoria)?;
                // Lo que se calcula al leer puede haber crecido entre una
                // llamada y otra: se pide con holgura.
                capacidad = necesario.max(capacidad).saturating_add(256);
            }
            Err(e) if e.error == Error::DebeEsperar && esperas < REINTENTOS => {
                esperas += 1;
                crate::hilo::ceder();
            }
            Err(e) => return Err(e.error),
        }
    }
}

fn decodificar(lector: &mut Lector<'_>, profundidad: usize) -> Result<Valor, Error> {
    Ok(match lector.cabecera().map_err(|_| Error::FormatoInvalido)? {
        Cabecera::Nada => Valor::Nada,
        Cabecera::Entero(v) => Valor::Entero(v),
        Cabecera::Texto(t) => Valor::Texto(String::from(t)),
        Cabecera::Lista(cantidad) => {
            let cantidad = cantidad as usize;
            // Cada elemento ocupa al menos un byte: una cantidad mayor que lo
            // que queda no puede ser de verdad.
            if profundidad >= MAX_PROFUNDIDAD || cantidad > lector.restante() {
                return Err(Error::FormatoInvalido);
            }
            let mut elementos = Vec::with_capacity(cantidad);
            for _ in 0..cantidad {
                elementos.push(decodificar(lector, profundidad + 1)?);
            }
            Valor::Lista(elementos)
        }
    })
}

/// Une una ruta y el nombre de un hijo.
pub fn unir(ruta: &str, nombre: &str) -> String {
    if ruta.is_empty() {
        String::from(nombre)
    } else {
        let mut unida = String::with_capacity(ruta.len() + 1 + nombre.len());
        unida.push_str(ruta);
        unida.push('/');
        unida.push_str(nombre);
        unida
    }
}

impl Recurso {
    /// Los hijos del nodo `ruta`, en el orden del núcleo.
    pub fn estadisticas_listar(&self, ruta: &str) -> Result<Vec<Hijo>, Error> {
        let recurso = self.en_bruto();
        let (bytes, cantidad) = pedir(|bufer| llamada::estadisticas_listar(recurso, ruta, bufer))?;
        let mut lector = Lector::nuevo(&bytes);
        let mut hijos = Vec::with_capacity(cantidad.min(bytes.len()));
        while let Some((banderas, nombre)) = lector.hijo().map_err(|_| Error::FormatoInvalido)? {
            hijos.push(Hijo {
                nombre: String::from(nombre),
                tiene_valor: banderas & bandera_hijo::TIENE_VALOR != 0,
                tiene_hijos: banderas & bandera_hijo::TIENE_HIJOS != 0,
            });
        }
        if hijos.len() != cantidad {
            return Err(Error::FormatoInvalido);
        }
        Ok(hijos)
    }

    /// El valor del nodo `ruta`, calculado por el núcleo en este momento.
    pub fn estadisticas_leer(&self, ruta: &str) -> Result<Valor, Error> {
        let recurso = self.en_bruto();
        let (bytes, _) = pedir(|bufer| llamada::estadisticas_leer(recurso, ruta, bufer).map(|n| (n, 0)))?;
        let mut lector = Lector::nuevo(&bytes);
        let valor = decodificar(&mut lector, 0)?;
        if lector.restante() != 0 {
            return Err(Error::FormatoInvalido);
        }
        Ok(valor)
    }

    /// El valor de un nodo que es un número que no puede ser negativo (un
    /// contador). `TipoIncorrecto` si el nodo es de otro tipo.
    pub fn estadisticas_leer_natural(&self, ruta: &str) -> Result<u64, Error> {
        self.estadisticas_leer(ruta)?.como_natural().ok_or(Error::TipoIncorrecto)
    }

    /// El valor de un nodo que es un número. `TipoIncorrecto` si es de otro tipo.
    pub fn estadisticas_leer_entero(&self, ruta: &str) -> Result<i64, Error> {
        self.estadisticas_leer(ruta)?.como_entero().ok_or(Error::TipoIncorrecto)
    }

    /// Recorre en profundidad todo lo que cuelga de `ruta` y llama a `visitar`
    /// con la ruta y el valor de cada nodo que tiene valor. Un nodo que estaba
    /// en una lista y ya no está al pedirlo (terminó un proceso en medio del
    /// recorrido) se cuenta como desaparecido y el recorrido sigue; cualquier
    /// otro error lo corta.
    pub fn estadisticas_recorrer(
        &self,
        ruta: &str,
        visitar: &mut dyn FnMut(&str, &Valor),
    ) -> Result<Recorrido, Error> {
        let mut recorrido = Recorrido::default();
        for hijo in self.estadisticas_listar(ruta)? {
            self.recorrer_hijo(&unir(ruta, &hijo.nombre), &hijo, visitar, &mut recorrido)?;
        }
        Ok(recorrido)
    }

    fn recorrer_hijo(
        &self,
        ruta: &str,
        hijo: &Hijo,
        visitar: &mut dyn FnMut(&str, &Valor),
        recorrido: &mut Recorrido,
    ) -> Result<(), Error> {
        recorrido.nodos += 1;
        if hijo.tiene_valor {
            match self.estadisticas_leer(ruta) {
                Ok(valor) => {
                    recorrido.con_valor += 1;
                    visitar(ruta, &valor);
                }
                Err(Error::NoEncontrado) => {
                    recorrido.desaparecidos += 1;
                    return Ok(());
                }
                Err(e) => return Err(e),
            }
        }
        if hijo.tiene_hijos {
            let hijos = match self.estadisticas_listar(ruta) {
                Ok(hijos) => hijos,
                Err(Error::NoEncontrado) => {
                    recorrido.desaparecidos += 1;
                    return Ok(());
                }
                Err(e) => return Err(e),
            };
            for nieto in hijos {
                self.recorrer_hijo(&unir(ruta, &nieto.nombre), &nieto, visitar, recorrido)?;
            }
        }
        Ok(())
    }
}
