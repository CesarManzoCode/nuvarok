//! Árbol de páginas de un objeto de memoria: número de página → entrada.
//!
//! # Por qué un árbol radix propio y no un `BTreeMap`
//! - **Reserva que puede fallar.** Cada nodo es una página física pedida con
//!   `fisica::reservar_pagina` (o la reserva de emergencia, para los
//!   paginadores): si no hay memoria, la operación devuelve `SinMemoria`. Un
//!   `BTreeMap` reserva con el montón sin forma de fallar, y una falta de
//!   memoria provocada por un programa terminaría en pánico del núcleo.
//! - **Costo fijo y contabilidad exacta.** Buscar es recorrer a lo sumo 4
//!   niveles de 512 entradas (como una tabla de páginas), sin rebalanceos; cada
//!   nodo es una página que se carga al grupo del dueño del objeto.
//! - **Rangos en orden.** Clonar, descartar, consultar sucias o redimensionar
//!   recorren rangos de páginas en orden y saltan subárboles vacíos enteros.
//!
//! Cada nodo es una página de 512 `u64` vista por el mapa directo. En los
//! niveles internos la entrada es la dirección física del hijo (0 = no hay);
//! en las hojas es la entrada de página del objeto (0 = ausente), con el
//! formato que decide `objeto`. Con altura `h` el árbol cubre 512^h páginas;
//! un objeto tiene a lo sumo 2^32 páginas (altura 4).
//!
//! Concurrencia: el árbol no es `Sync` por diseño de uso: lo protege el
//! cerrojo del objeto dueño. Las entradas son atómicas solo para que el
//! acceso por el mapa directo sea correcto sin `&mut` sobre memoria física.

use core::sync::atomic::{AtomicU64, Ordering};

use comun::llamadas::Error;

use super::fisica;
use super::{DirFisica, PAGINA, PAGINA_USIZE, fisica_a_virtual};

/// Bits del índice que resuelve cada nivel.
const BITS_NIVEL: u32 = 9;
/// Entradas por nodo.
const ANCHO: usize = 1 << BITS_NIVEL;
/// Mayor cantidad de páginas de un objeto (el `Marco` guarda la página en 32 bits).
pub const MAX_PAGINAS: u64 = 1 << 32;
/// Altura que cubre `MAX_PAGINAS`.
const MAX_ALTURA: u32 = 4;

type Nodo = [AtomicU64; ANCHO];

/// El nodo en `dir`, visto por el mapa directo.
fn nodo<'a>(dir: DirFisica) -> &'a Nodo {
    debug_assert!(dir.esta_alineada(PAGINA) && dir.0 != 0);
    // SEGURIDAD: `dir` es una página de nodo viva de un árbol, que solo se
    // libera con el cerrojo del objeto dueño tomado (el mismo que protege a
    // quien recorre); es RAM administrada, dentro del mapa directo y alineada a
    // 4096. `AtomicU64` tiene la misma disposición que `u64`.
    unsafe { &*(fisica_a_virtual(dir) as *const Nodo) }
}

/// Reserva un nodo nuevo, en cero.
fn nodo_nuevo(emergencia: bool) -> Result<DirFisica, Error> {
    let dir = if emergencia { fisica::reservar_pagina_emergencia()? } else { fisica::reservar_pagina()? };
    // SEGURIDAD: página recién entregada a este árbol, RAM del mapa directo;
    // nadie más la ve todavía.
    unsafe { core::ptr::write_bytes(fisica_a_virtual(dir), 0, PAGINA_USIZE) };
    Ok(dir)
}

/// Páginas que cubre un subárbol de altura `altura`.
const fn cubre(altura: u32) -> u64 {
    1u64 << (BITS_NIVEL * altura)
}

/// Altura mínima (al menos 1) que cubre `paginas` páginas.
fn altura_para(paginas: u64) -> u32 {
    let mut altura = 1;
    while altura < MAX_ALTURA && cubre(altura) < paginas {
        altura += 1;
    }
    altura
}

/// Índice dentro del nodo de nivel `nivel` (0 = hojas) para la página `pagina`.
const fn indice(pagina: u64, nivel: u32) -> usize {
    ((pagina >> (BITS_NIVEL * nivel)) & (ANCHO as u64 - 1)) as usize
}

fn nodo_vacio(dir: DirFisica) -> bool {
    nodo(dir).iter().all(|e| e.load(Ordering::Relaxed) == 0)
}

/// Árbol radix de páginas. Ver la documentación del módulo.
pub struct ArbolPaginas {
    /// Nodo raíz (0 = árbol vacío).
    raiz: DirFisica,
    /// Niveles del árbol (1 = solo hojas).
    altura: u32,
    /// Nodos reservados.
    nodos: u64,
}

impl ArbolPaginas {
    /// Árbol vacío que puede guardar `paginas` páginas sin crecer.
    pub fn nuevo(paginas: u64) -> ArbolPaginas {
        ArbolPaginas { raiz: DirFisica(0), altura: altura_para(paginas.min(MAX_PAGINAS)), nodos: 0 }
    }

    /// Páginas que puede guardar con su altura actual.
    pub fn capacidad(&self) -> u64 {
        cubre(self.altura).min(MAX_PAGINAS)
    }

    /// Nodos reservados (cada uno ocupa una página).
    pub fn nodos(&self) -> u64 {
        self.nodos
    }

    /// Nodos que haría falta crear para guardar `paginas` páginas (`crecer`).
    pub fn nodos_para_crecer(&self, paginas: u64) -> u64 {
        if self.raiz.0 == 0 {
            return 0;
        }
        u64::from(altura_para(paginas.min(MAX_PAGINAS)).saturating_sub(self.altura))
    }

    /// Aumenta la altura para guardar `paginas` páginas. Devuelve los nodos
    /// creados. Si falla no cambia nada.
    pub fn crecer(&mut self, paginas: u64, emergencia: bool) -> Result<u64, Error> {
        let nueva = altura_para(paginas.min(MAX_PAGINAS));
        if nueva <= self.altura {
            return Ok(0);
        }
        if self.raiz.0 == 0 {
            self.altura = nueva;
            return Ok(0);
        }
        // Se reservan todos antes de tocar el árbol: si uno falla, nada cambia.
        let falta = (nueva - self.altura) as usize;
        let mut nuevos = [DirFisica(0); MAX_ALTURA as usize];
        for k in 0..falta {
            match nodo_nuevo(emergencia) {
                Ok(d) => nuevos[k] = d,
                Err(e) => {
                    for d in &nuevos[..k] {
                        fisica::liberar_pagina(*d);
                    }
                    return Err(e);
                }
            }
        }
        for arriba in &nuevos[..falta] {
            nodo(*arriba)[0].store(self.raiz.0, Ordering::Relaxed);
            self.raiz = *arriba;
            self.altura += 1;
        }
        self.nodos += falta as u64;
        Ok(falta as u64)
    }

    /// Entrada de la página `pagina` (0 = ausente).
    pub fn obtener(&self, pagina: u64) -> u64 {
        if self.raiz.0 == 0 || pagina >= self.capacidad() {
            return 0;
        }
        let mut actual = self.raiz;
        let mut nivel = self.altura - 1;
        loop {
            let e = nodo(actual)[indice(pagina, nivel)].load(Ordering::Relaxed);
            if nivel == 0 || e == 0 {
                return e;
            }
            actual = DirFisica(e);
            nivel -= 1;
        }
    }

    /// Nodos que faltan para poder guardar una entrada en `pagina`.
    pub fn nodos_faltantes(&self, pagina: u64) -> u64 {
        if self.raiz.0 == 0 {
            return u64::from(self.altura);
        }
        let mut actual = self.raiz;
        let mut nivel = self.altura - 1;
        while nivel > 0 {
            let e = nodo(actual)[indice(pagina, nivel)].load(Ordering::Relaxed);
            if e == 0 {
                return u64::from(nivel);
            }
            actual = DirFisica(e);
            nivel -= 1;
        }
        0
    }

    /// Guarda `valor` (distinto de 0) en `pagina`, creando los nodos que
    /// falten, y devuelve la entrada anterior. `pagina` debe caber en la
    /// capacidad actual.
    pub fn poner(&mut self, pagina: u64, valor: u64, emergencia: bool) -> Result<u64, Error> {
        assert!(valor != 0, "memoria: se intentó guardar una entrada vacía en el árbol de páginas");
        assert!(
            pagina < self.capacidad(),
            "memoria: página {pagina} fuera de la capacidad del árbol ({})",
            self.capacidad()
        );
        if self.raiz.0 == 0 {
            self.raiz = nodo_nuevo(emergencia)?;
            self.nodos += 1;
        }
        let mut actual = self.raiz;
        let mut nivel = self.altura - 1;
        while nivel > 0 {
            let celda = &nodo(actual)[indice(pagina, nivel)];
            let e = celda.load(Ordering::Relaxed);
            actual = if e == 0 {
                let hijo = nodo_nuevo(emergencia)?;
                self.nodos += 1;
                celda.store(hijo.0, Ordering::Relaxed);
                hijo
            } else {
                DirFisica(e)
            };
            nivel -= 1;
        }
        Ok(nodo(actual)[indice(pagina, 0)].swap(valor, Ordering::Relaxed))
    }

    /// Cambia la entrada de una página que ya está (no crea nodos). Devuelve
    /// la anterior. Si la página no tiene entrada no hace nada y devuelve 0.
    pub fn reemplazar(&mut self, pagina: u64, valor: u64) -> u64 {
        assert!(valor != 0, "memoria: reemplazo por una entrada vacía (se usa `quitar`)");
        match self.celda(pagina) {
            Some(c) if c.load(Ordering::Relaxed) != 0 => c.swap(valor, Ordering::Relaxed),
            _ => 0,
        }
    }

    /// Celda de hoja de `pagina` si su nodo existe.
    fn celda(&self, pagina: u64) -> Option<&AtomicU64> {
        if self.raiz.0 == 0 || pagina >= self.capacidad() {
            return None;
        }
        let mut actual = self.raiz;
        let mut nivel = self.altura - 1;
        while nivel > 0 {
            let e = nodo(actual)[indice(pagina, nivel)].load(Ordering::Relaxed);
            if e == 0 {
                return None;
            }
            actual = DirFisica(e);
            nivel -= 1;
        }
        Some(&nodo(actual)[indice(pagina, 0)])
    }

    /// Quita la entrada de `pagina` y libera los nodos que quedan vacíos.
    /// Devuelve la entrada anterior y los nodos liberados.
    pub fn quitar(&mut self, pagina: u64) -> (u64, u64) {
        if self.raiz.0 == 0 || pagina >= self.capacidad() {
            return (0, 0);
        }
        let mut camino = [DirFisica(0); MAX_ALTURA as usize];
        let mut actual = self.raiz;
        let mut nivel = self.altura - 1;
        loop {
            camino[nivel as usize] = actual;
            if nivel == 0 {
                break;
            }
            let e = nodo(actual)[indice(pagina, nivel)].load(Ordering::Relaxed);
            if e == 0 {
                return (0, 0);
            }
            actual = DirFisica(e);
            nivel -= 1;
        }
        let anterior = nodo(camino[0])[indice(pagina, 0)].swap(0, Ordering::Relaxed);
        if anterior == 0 {
            return (0, 0);
        }
        let mut liberados = 0;
        for nivel in 0..self.altura {
            let n = camino[nivel as usize];
            if !nodo_vacio(n) {
                break;
            }
            fisica::liberar_pagina(n);
            liberados += 1;
            if nivel + 1 < self.altura {
                nodo(camino[nivel as usize + 1])[indice(pagina, nivel + 1)].store(0, Ordering::Relaxed);
            } else {
                self.raiz = DirFisica(0);
            }
        }
        self.nodos -= liberados;
        (anterior, liberados)
    }

    /// Llama a `f(pagina, celda)` por cada entrada no vacía de `[desde,
    /// hasta)`, en orden. `f` puede cambiar la celda (también a 0; después
    /// conviene `podar`).
    pub fn recorrer(&self, desde: u64, hasta: u64, f: &mut dyn FnMut(u64, &AtomicU64)) {
        let hasta = hasta.min(self.capacidad());
        if self.raiz.0 == 0 || desde >= hasta {
            return;
        }
        recorrer_nodo(self.raiz, self.altura - 1, 0, desde, hasta, f);
    }

    /// Primera entrada no vacía de `[desde, hasta)`, con su página.
    pub fn siguiente(&self, desde: u64, hasta: u64) -> Option<(u64, u64)> {
        let hasta = hasta.min(self.capacidad());
        if self.raiz.0 == 0 || desde >= hasta {
            return None;
        }
        siguiente_en(self.raiz, self.altura - 1, 0, desde, hasta)
    }

    /// Libera los nodos que quedaron vacíos y tocan `[desde, hasta)`.
    /// Devuelve los nodos liberados.
    pub fn podar(&mut self, desde: u64, hasta: u64) -> u64 {
        let hasta = hasta.min(self.capacidad());
        if self.raiz.0 == 0 || desde >= hasta {
            return 0;
        }
        let mut liberados = 0;
        podar_nodo(self.raiz, self.altura - 1, 0, desde, hasta, &mut liberados);
        if nodo_vacio(self.raiz) {
            fisica::liberar_pagina(self.raiz);
            self.raiz = DirFisica(0);
            liberados += 1;
        }
        self.nodos -= liberados;
        liberados
    }

    /// Entrega cada entrada no vacía a `f` y libera todos los nodos.
    /// Devuelve los nodos liberados.
    pub fn vaciar(&mut self, f: &mut dyn FnMut(u64, u64)) -> u64 {
        if self.raiz.0 == 0 {
            return 0;
        }
        vaciar_nodo(self.raiz, self.altura - 1, 0, f);
        self.raiz = DirFisica(0);
        core::mem::replace(&mut self.nodos, 0)
    }
}

impl Drop for ArbolPaginas {
    fn drop(&mut self) {
        assert!(
            self.raiz.0 == 0,
            "memoria: se descartó un árbol de páginas con {} nodos sin vaciar (sus marcos se perderían)",
            self.nodos
        );
    }
}

fn recorrer_nodo(actual: DirFisica, nivel: u32, base: u64, desde: u64, hasta: u64, f: &mut dyn FnMut(u64, &AtomicU64)) {
    let paso = cubre(nivel);
    let primero = (desde.saturating_sub(base) / paso) as usize;
    for (i, celda) in nodo(actual).iter().enumerate().skip(primero) {
        let inicio = base + i as u64 * paso;
        if inicio >= hasta {
            break;
        }
        let e = celda.load(Ordering::Relaxed);
        if e == 0 {
            continue;
        }
        if nivel == 0 {
            f(inicio, celda);
        } else {
            recorrer_nodo(DirFisica(e), nivel - 1, inicio, desde, hasta, f);
        }
    }
}

fn siguiente_en(actual: DirFisica, nivel: u32, base: u64, desde: u64, hasta: u64) -> Option<(u64, u64)> {
    let paso = cubre(nivel);
    let primero = (desde.saturating_sub(base) / paso) as usize;
    for (i, celda) in nodo(actual).iter().enumerate().skip(primero) {
        let inicio = base + i as u64 * paso;
        if inicio >= hasta {
            break;
        }
        let e = celda.load(Ordering::Relaxed);
        if e == 0 {
            continue;
        }
        if nivel == 0 {
            return Some((inicio, e));
        }
        if let Some(hallada) = siguiente_en(DirFisica(e), nivel - 1, inicio, desde, hasta) {
            return Some(hallada);
        }
    }
    None
}

fn podar_nodo(actual: DirFisica, nivel: u32, base: u64, desde: u64, hasta: u64, liberados: &mut u64) {
    if nivel == 0 {
        return;
    }
    let paso = cubre(nivel);
    let primero = (desde.saturating_sub(base) / paso) as usize;
    for (i, celda) in nodo(actual).iter().enumerate().skip(primero) {
        let inicio = base + i as u64 * paso;
        if inicio >= hasta {
            break;
        }
        let e = celda.load(Ordering::Relaxed);
        if e == 0 {
            continue;
        }
        let hijo = DirFisica(e);
        podar_nodo(hijo, nivel - 1, inicio, desde, hasta, liberados);
        if nodo_vacio(hijo) {
            celda.store(0, Ordering::Relaxed);
            fisica::liberar_pagina(hijo);
            *liberados += 1;
        }
    }
}

fn vaciar_nodo(actual: DirFisica, nivel: u32, base: u64, f: &mut dyn FnMut(u64, u64)) {
    let paso = cubre(nivel);
    for (i, celda) in nodo(actual).iter().enumerate() {
        let e = celda.swap(0, Ordering::Relaxed);
        if e == 0 {
            continue;
        }
        if nivel == 0 {
            f(base + i as u64, e);
        } else {
            vaciar_nodo(DirFisica(e), nivel - 1, base + i as u64 * paso, f);
        }
    }
    fisica::liberar_pagina(actual);
}
