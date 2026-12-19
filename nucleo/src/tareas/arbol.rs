//! Árbol AVL intrusivo y aumentado de la parte justa de la cola (EEVDF).
//!
//! Los nodos son los propios hilos: los enlaces viven en su `Entidad`, así
//! que insertar, quitar y elegir no piden memoria. El árbol está ordenado por
//! tiempo virtual `v` (comparación envolvente) con desempate por id, y cada
//! nodo guarda el plazo virtual mínimo de su subárbol (`min_plazo`).
//!
//! Elegir en O(log n) (I-010, sección 3): si un nodo es elegible (`v ≤ V`),
//! todo su subárbol izquierdo también lo es (tiene `v` menores), así que
//! basta comparar el plazo del nodo y el `min_plazo` de su izquierdo y seguir
//! por la derecha; si no es elegible, se sigue por la izquierda. Al final se
//! baja por el subárbol ganador siguiendo `min_plazo` hasta el nodo.
//!
//! Seguridad de todo el módulo: cada función se llama con el candado de la
//! cola dueña del árbol tomado, y todos los nodos alcanzables son hilos vivos
//! (los sostiene su referencia de planificación) cuya `Entidad` solo toca esa
//! cola mientras están en ella.

use core::ptr;

use super::cola::Entidad;
use super::hilo::Hilo;

pub(super) type Nodo = *const Hilo;

/// `a` es anterior a `b` en tiempo virtual (comparación envolvente).
#[inline]
pub(super) fn antes(a: u64, b: u64) -> bool {
    (a.wrapping_sub(b) as i64) < 0
}

#[inline]
fn e(n: Nodo) -> *mut Entidad {
    Hilo::entidad(n)
}

unsafe fn altura(n: Nodo) -> i32 {
    if n.is_null() {
        0
    } else {
        // SEGURIDAD: nodo vivo del árbol (contrato del módulo).
        i32::from(unsafe { (*e(n)).altura })
    }
}

unsafe fn menor(a: Nodo, b: Nodo) -> bool {
    // SEGURIDAD: nodos vivos (contrato del módulo).
    unsafe {
        let (va, vb) = ((*e(a)).v, (*e(b)).v);
        if va == vb { (*a).id() < (*b).id() } else { antes(va, vb) }
    }
}

/// Recalcula la altura y el plazo mínimo de `n` a partir de sus hijos.
unsafe fn actualizar(n: Nodo) {
    // SEGURIDAD: nodo vivo y sus hijos también (contrato del módulo).
    unsafe {
        let izq = (*e(n)).izq;
        let der = (*e(n)).der;
        let altura_nueva = 1 + altura(izq).max(altura(der));
        let mut minimo = (*e(n)).plazo;
        if !izq.is_null() && antes((*e(izq)).min_plazo, minimo) {
            minimo = (*e(izq)).min_plazo;
        }
        if !der.is_null() && antes((*e(der)).min_plazo, minimo) {
            minimo = (*e(der)).min_plazo;
        }
        (*e(n)).altura = altura_nueva as u8;
        (*e(n)).min_plazo = minimo;
    }
}

unsafe fn rotar_derecha(n: Nodo) -> Nodo {
    // SEGURIDAD: `n` tiene hijo izquierdo (lo garantiza `equilibrar`).
    unsafe {
        let q = (*e(n)).izq;
        (*e(n)).izq = (*e(q)).der;
        (*e(q)).der = n;
        actualizar(n);
        actualizar(q);
        q
    }
}

unsafe fn rotar_izquierda(n: Nodo) -> Nodo {
    // SEGURIDAD: `n` tiene hijo derecho (lo garantiza `equilibrar`).
    unsafe {
        let q = (*e(n)).der;
        (*e(n)).der = (*e(q)).izq;
        (*e(q)).izq = n;
        actualizar(n);
        actualizar(q);
        q
    }
}

unsafe fn equilibrar(n: Nodo) -> Nodo {
    // SEGURIDAD: contrato del módulo; las rotaciones solo se hacen hacia el
    // lado más alto, que por eso tiene hijo.
    unsafe {
        actualizar(n);
        let izq = (*e(n)).izq;
        let der = (*e(n)).der;
        let balance = altura(izq) - altura(der);
        if balance > 1 {
            if altura((*e(izq)).izq) < altura((*e(izq)).der) {
                (*e(n)).izq = rotar_izquierda(izq);
            }
            return rotar_derecha(n);
        }
        if balance < -1 {
            if altura((*e(der)).der) < altura((*e(der)).izq) {
                (*e(n)).der = rotar_derecha(der);
            }
            return rotar_izquierda(n);
        }
        n
    }
}

/// Inserta `nuevo` (con `v` y `plazo` ya fijados) y devuelve la raíz nueva.
///
/// # Seguridad
/// Contrato del módulo; `nuevo` no está en ningún árbol.
pub(super) unsafe fn insertar(raiz: Nodo, nuevo: Nodo) -> Nodo {
    // SEGURIDAD: contrato de la función.
    unsafe {
        if raiz.is_null() {
            (*e(nuevo)).izq = ptr::null();
            (*e(nuevo)).der = ptr::null();
            (*e(nuevo)).altura = 1;
            (*e(nuevo)).min_plazo = (*e(nuevo)).plazo;
            return nuevo;
        }
        if menor(nuevo, raiz) {
            (*e(raiz)).izq = insertar((*e(raiz)).izq, nuevo);
        } else {
            (*e(raiz)).der = insertar((*e(raiz)).der, nuevo);
        }
        equilibrar(raiz)
    }
}

/// Quita el nodo de menor clave del subárbol; devuelve (raíz nueva, mínimo).
unsafe fn quitar_minimo(n: Nodo) -> (Nodo, Nodo) {
    // SEGURIDAD: contrato del módulo; `n` no es nulo.
    unsafe {
        let izq = (*e(n)).izq;
        if izq.is_null() {
            return ((*e(n)).der, n);
        }
        let (resto, minimo) = quitar_minimo(izq);
        (*e(n)).izq = resto;
        (equilibrar(n), minimo)
    }
}

/// Quita `nodo` (que está en el árbol, con la misma clave con que entró) y
/// devuelve la raíz nueva.
///
/// # Seguridad
/// Contrato del módulo.
pub(super) unsafe fn quitar(raiz: Nodo, nodo: Nodo) -> Nodo {
    assert!(!raiz.is_null(), "tareas: se quiso quitar del árbol justo un hilo que no está en él");
    // SEGURIDAD: contrato de la función.
    unsafe {
        if raiz == nodo {
            let izq = (*e(raiz)).izq;
            let der = (*e(raiz)).der;
            (*e(raiz)).izq = ptr::null();
            (*e(raiz)).der = ptr::null();
            if izq.is_null() {
                return der;
            }
            if der.is_null() {
                return izq;
            }
            let (resto, sucesor) = quitar_minimo(der);
            (*e(sucesor)).izq = izq;
            (*e(sucesor)).der = resto;
            return equilibrar(sucesor);
        }
        if menor(nodo, raiz) {
            (*e(raiz)).izq = quitar((*e(raiz)).izq, nodo);
        } else {
            (*e(raiz)).der = quitar((*e(raiz)).der, nodo);
        }
        equilibrar(raiz)
    }
}

/// Nodo de menor `v`, o nulo.
///
/// # Seguridad
/// Contrato del módulo.
pub(super) unsafe fn minimo(raiz: Nodo) -> Nodo {
    let mut n = raiz;
    // SEGURIDAD: contrato de la función.
    unsafe {
        while !n.is_null() && !(*e(n)).izq.is_null() {
            n = (*e(n)).izq;
        }
    }
    n
}

/// Elegible de menor plazo virtual, o nulo si no hay elegibles.
///
/// # Seguridad
/// Contrato del módulo.
pub(super) unsafe fn elegir(raiz: Nodo, elegible: impl Fn(u64) -> bool) -> Nodo {
    let mut mejor: Nodo = ptr::null();
    let mut mejor_es_subarbol = false;
    let mut mejor_plazo = 0u64;
    let mut n = raiz;
    // SEGURIDAD: contrato de la función.
    unsafe {
        while !n.is_null() {
            if elegible((*e(n)).v) {
                let plazo = (*e(n)).plazo;
                if mejor.is_null() || antes(plazo, mejor_plazo) {
                    mejor = n;
                    mejor_es_subarbol = false;
                    mejor_plazo = plazo;
                }
                let izq = (*e(n)).izq;
                if !izq.is_null() && antes((*e(izq)).min_plazo, mejor_plazo) {
                    mejor = izq;
                    mejor_es_subarbol = true;
                    mejor_plazo = (*e(izq)).min_plazo;
                }
                n = (*e(n)).der;
            } else {
                n = (*e(n)).izq;
            }
        }
        if !mejor_es_subarbol {
            return mejor;
        }
        let mut s = mejor;
        loop {
            if (*e(s)).plazo == mejor_plazo {
                return s;
            }
            let izq = (*e(s)).izq;
            if !izq.is_null() && (*e(izq)).min_plazo == mejor_plazo {
                s = izq;
            } else {
                s = (*e(s)).der;
                assert!(!s.is_null(), "tareas: el plazo mínimo del árbol justo no está en su subárbol");
            }
        }
    }
}
