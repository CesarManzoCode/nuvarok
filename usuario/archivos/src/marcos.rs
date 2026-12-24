//! La memoria de las cachés: marcos del mismo tamaño que se toman y se sueltan
//! por número, y el orden de uso de lo que hay en ellos.
//!
//! El asignador del programa reutiliza lo que se libera, pero no se lo devuelve
//! al núcleo: soltar páginas limpias por presión de memoria no daría memoria a
//! nadie. Aquí los marcos salen de objetos de memoria propios, y `devolver`
//! entrega al núcleo los que están libres.

use alloc::alloc::handle_alloc_error;
use alloc::vec::Vec;
use core::alloc::Layout;

use biblioteca::interfaz::{OperacionMemoria, mapeo};
use biblioteca::memoria::{TAMANO_PAGINA, desmapear, mapear};
use biblioteca::{Error, Memoria};

/// Bytes de cada objeto de memoria. Solo gasta lo que se llega a tocar.
const BYTES_TROZO: usize = 64 * 1024 * 1024;

struct Trozo {
    memoria: Memoria,
    direccion: usize,
}

/// Marcos numerados desde 0, sin saltos: el que se estrena es siempre el
/// siguiente al último estrenado.
pub(crate) struct Marcos {
    /// Bytes de un marco: múltiplo de la página.
    tamano: usize,
    por_trozo: usize,
    trozos: Vec<Trozo>,
    estrenados: usize,
    /// Libres que conservan su memoria.
    libres: Vec<u32>,
    /// Libres cuya memoria se devolvió al núcleo.
    devueltos: Vec<u32>,
}

impl Marcos {
    pub fn nuevo(tamano: usize) -> Marcos {
        let tamano = tamano.max(1).next_multiple_of(TAMANO_PAGINA);
        Marcos {
            tamano,
            por_trozo: (BYTES_TROZO / tamano).max(1),
            trozos: Vec::new(),
            estrenados: 0,
            libres: Vec::new(),
            devueltos: Vec::new(),
        }
    }

    /// Un marco para quien llama, hasta que lo suelte. Trae cualquier cosa:
    /// quien lo toma lo llena. Sin memoria termina el programa, como cualquier
    /// otra reserva.
    pub fn tomar(&mut self) -> u32 {
        if let Some(i) = self.libres.pop().or_else(|| self.devueltos.pop()) {
            return i;
        }
        if self.estrenados == self.trozos.len() * self.por_trozo && self.agregar_trozo().is_err() {
            handle_alloc_error(Layout::new::<[u8; TAMANO_PAGINA]>());
        }
        self.estrenados += 1;
        (self.estrenados - 1) as u32
    }

    fn agregar_trozo(&mut self) -> Result<(), Error> {
        let largo = self.por_trozo * self.tamano;
        let memoria = Memoria::crear(largo as u64)?;
        let direccion = mapear(&memoria, 0, largo, mapeo::LEER | mapeo::ESCRIBIR)?;
        self.trozos.push(Trozo { memoria, direccion });
        Ok(())
    }

    pub fn soltar(&mut self, marco: u32) {
        self.libres.push(marco);
    }

    /// Devuelve al núcleo la memoria de los marcos libres.
    pub fn devolver(&mut self) {
        self.libres.sort_unstable();
        let mut k = 0;
        while k < self.libres.len() {
            let primero = self.libres[k] as usize;
            let trozo = primero / self.por_trozo;
            let mut n = 1;
            while k + n < self.libres.len()
                && self.libres[k + n] as usize == primero + n
                && (primero + n) / self.por_trozo == trozo
            {
                n += 1;
            }
            let desde = primero % self.por_trozo * self.tamano;
            // Si el núcleo no la acepta, los marcos siguen sirviendo igual.
            let _ = self.trozos[trozo].memoria.operar(OperacionMemoria::Descartar, desde as u64, (n * self.tamano) as u64);
            k += n;
        }
        self.devueltos.append(&mut self.libres);
    }

    fn direccion(&self, marco: u32) -> usize {
        let marco = marco as usize;
        assert!(marco < self.estrenados, "ese marco no se estrenó");
        self.trozos[marco / self.por_trozo].direccion + marco % self.por_trozo * self.tamano
    }

    pub fn datos(&self, marco: u32) -> &[u8] {
        // SEGURIDAD: el marco está entero dentro de un trozo mapeado para leer y
        // escribir, que nadie más conoce y que vive tanto como `self`; su
        // memoria siempre tiene contenido (el núcleo la da en ceros), y solo se
        // escribe con `datos_mut`, que pide `self` en exclusiva.
        unsafe { core::slice::from_raw_parts(self.direccion(marco) as *const u8, self.tamano) }
    }

    pub fn datos_mut(&mut self, marco: u32) -> &mut [u8] {
        // SEGURIDAD: como en `datos`; `self` en exclusiva impide otra referencia.
        unsafe { core::slice::from_raw_parts_mut(self.direccion(marco) as *mut u8, self.tamano) }
    }
}

impl Drop for Marcos {
    fn drop(&mut self) {
        for t in &self.trozos {
            // SEGURIDAD: las referencias a los marcos no viven más que `self`.
            let _ = unsafe { desmapear(t.direccion, self.por_trozo * self.tamano) };
        }
    }
}

const NINGUNO: u32 = u32::MAX;

/// Los enlaces de las listas de una caché: cada marco está en una lista o en
/// ninguna.
#[derive(Default)]
pub(crate) struct Enlaces {
    /// Anterior y siguiente de cada marco.
    de: Vec<(u32, u32)>,
}

/// Marcos por orden de uso: el primero es el que lleva más tiempo sin usarse.
pub(crate) struct Lista {
    primero: u32,
    ultimo: u32,
    largo: usize,
}

impl Lista {
    pub const fn nueva() -> Lista {
        Lista { primero: NINGUNO, ultimo: NINGUNO, largo: 0 }
    }

    pub fn largo(&self) -> usize {
        self.largo
    }

    pub fn primero(&self) -> Option<u32> {
        (self.primero != NINGUNO).then_some(self.primero)
    }

    /// Pone al final un marco que no está en ninguna lista.
    pub fn poner(&mut self, enlaces: &mut Enlaces, marco: u32) {
        let i = marco as usize;
        if enlaces.de.len() <= i {
            enlaces.de.resize(i + 1, (NINGUNO, NINGUNO));
        }
        enlaces.de[i] = (self.ultimo, NINGUNO);
        match self.ultimo {
            NINGUNO => self.primero = marco,
            u => enlaces.de[u as usize].1 = marco,
        }
        self.ultimo = marco;
        self.largo += 1;
    }

    /// Saca un marco que está en esta lista.
    pub fn quitar(&mut self, enlaces: &mut Enlaces, marco: u32) {
        let (anterior, siguiente) = enlaces.de[marco as usize];
        match anterior {
            NINGUNO => self.primero = siguiente,
            a => enlaces.de[a as usize].1 = siguiente,
        }
        match siguiente {
            NINGUNO => self.ultimo = anterior,
            s => enlaces.de[s as usize].0 = anterior,
        }
        self.largo -= 1;
    }
}
