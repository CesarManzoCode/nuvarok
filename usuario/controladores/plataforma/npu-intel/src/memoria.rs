//! Las direcciones que ve la NPU: en qué rangos vive cada cosa, quién reparte
//! dentro de un rango y las tablas de páginas de un contexto (cuatro niveles de
//! 4 KiB, formato de la arquitectura Arm de 64 bits).

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;

use controlador::pci::dma::{Coherente, Dma, Tramo};
use controlador::{Causa, Fallo};

use crate::equipo::Gen;

pub const PAGINA: u64 = 4096;
const MB: u64 = 1 << 20;
const GB: u64 = 1 << 30;

/// Página presente, de usuario, ya accedida y propia de su contexto.
const PAGINA_DATOS: u64 = 1 | 1 << 1 | 1 << 6 | 1 << 10 | 1 << 11;
const SOLO_LECTURA: u64 = 1 << 7;
/// Entrada que apunta a la tabla del nivel siguiente.
const TABLA: u64 = 0b11;
/// Bits de dirección de una entrada.
const DIRECCION: u64 = 0x000f_ffff_ffff_f000;

#[derive(Clone, Copy, Debug)]
pub struct Rango {
    pub desde: u64,
    pub bytes: u64,
}

impl Rango {
    const fn de(desde: u64, bytes: u64) -> Rango {
        Rango { desde, bytes }
    }

    pub fn fin(self) -> u64 {
        self.desde.saturating_add(self.bytes)
    }

    pub fn contiene(self, desde: u64, bytes: u64) -> bool {
        desde >= self.desde && desde.checked_add(bytes).is_some_and(|f| f <= self.fin())
    }
}

/// El reparto de direcciones que espera el firmware de cada generación.
#[derive(Clone, Copy, Debug)]
pub struct Rangos {
    /// Donde corre el firmware (contexto global).
    pub firmware: Rango,
    /// Lo que comparten firmware y host: IPC, colas y registros (contexto global).
    pub global: Rango,
    /// Memoria de un contexto de cliente.
    pub general: Rango,
    /// La que alcanzan también los núcleos SHAVE.
    pub baja: Rango,
    /// La que alcanza el motor de copia.
    pub alta: Rango,
}

pub fn rangos(generacion: Gen) -> Rangos {
    if generacion == Gen::V37 {
        Rangos {
            firmware: Rango::de(0x8480_0000, 64 * MB),
            global: Rango::de(0x9000_0000, 256 * MB),
            general: Rango::de(0xa000_0000, 511 * MB),
            baja: Rango::de(0x1_8000_0000, 2 * GB),
            alta: Rango::de(0x2_0000_0000, 128 * GB),
        }
    } else {
        Rangos {
            firmware: Rango::de(0x8000_0000, 64 * MB),
            global: Rango::de(0x9000_0000, 256 * MB),
            general: Rango::de(0x1_0000_0000, 256 * GB),
            baja: Rango::de(0x8000_0000, 2 * GB),
            alta: Rango::de(0x1_0000_0000, 256 * GB),
        }
    }
}

/// Reparte direcciones dentro de un rango: el primer hueco que alcance.
pub struct Huecos {
    rango: Rango,
    /// Principio → largo de lo dado.
    usados: BTreeMap<u64, u64>,
}

impl Huecos {
    pub fn nuevos(rango: Rango) -> Huecos {
        Huecos { rango, usados: BTreeMap::new() }
    }

    /// `alineacion` es una potencia de dos.
    pub fn tomar(&mut self, bytes: u64, alineacion: u64) -> Option<u64> {
        if bytes == 0 {
            return None;
        }
        let bytes = bytes.checked_next_multiple_of(PAGINA)?;
        let mut candidato = self.rango.desde.checked_next_multiple_of(alineacion)?;
        for (&desde, &largo) in &self.usados {
            if candidato.checked_add(bytes)? <= desde {
                break;
            }
            candidato = candidato.max(desde.checked_add(largo)?.checked_next_multiple_of(alineacion)?);
        }
        if !self.rango.contiene(candidato, bytes) {
            return None;
        }
        self.usados.insert(candidato, bytes);
        Some(candidato)
    }

    /// Aparta una dirección fija.
    pub fn apartar(&mut self, desde: u64, bytes: u64) -> bool {
        let Some(bytes) = bytes.checked_next_multiple_of(PAGINA) else { return false };
        let libre = self.rango.contiene(desde, bytes)
            && self.usados.iter().all(|(&d, &l)| d.saturating_add(l) <= desde || desde.saturating_add(bytes) <= d);
        if libre {
            self.usados.insert(desde, bytes);
        }
        libre
    }

    pub fn soltar(&mut self, desde: u64) {
        self.usados.remove(&desde);
    }

    pub fn libres(&self) -> u64 {
        self.rango.bytes.saturating_sub(self.usados.values().sum())
    }
}

/// Una página de la tabla y, debajo, las que cuelgan de ella.
struct Tabla {
    pagina: Coherente,
    hijas: BTreeMap<usize, Box<Tabla>>,
}

impl Tabla {
    fn nueva(dma: &Dma) -> Result<Tabla, Fallo> {
        let pagina = dma.coherente(PAGINA as usize)?;
        // La MMU recorre la memoria sin mirar la caché.
        pagina.vaciar_cache(0, PAGINA as usize);
        Ok(Tabla { pagina, hijas: BTreeMap::new() })
    }

    fn poner(&self, indice: usize, valor: u64) {
        self.pagina.escribir(indice * 8, valor);
        self.pagina.vaciar_cache(indice * 8, 8);
    }
}

fn indice(direccion: u64, nivel: u32) -> usize {
    ((direccion >> (12 + 9 * nivel)) & 511) as usize
}

/// Las tablas de páginas de un contexto.
pub struct Tablas {
    raiz: Tabla,
    /// Bits de dirección de bus que la NPU alcanza.
    bits: u32,
}

impl Tablas {
    pub fn nuevas(dma: &Dma, bits: u32) -> Result<Tablas, Fallo> {
        Ok(Tablas { raiz: Tabla::nueva(dma)?, bits })
    }

    pub fn raiz(&self) -> u64 {
        self.raiz.pagina.bus()
    }

    fn hoja(&mut self, dma: &Dma, direccion: u64) -> Result<&mut Tabla, Fallo> {
        let mut t = &mut self.raiz;
        for nivel in [3u32, 2, 1] {
            let i = indice(direccion, nivel);
            if !t.hijas.contains_key(&i) {
                let hija = Box::new(Tabla::nueva(dma)?);
                t.poner(i, hija.pagina.bus() | TABLA);
                t.hijas.insert(i, hija);
            }
            t = t.hijas.get_mut(&i).map(|h| &mut **h).ok_or_else(|| Fallo::protocolo("tabla de páginas de la NPU incoherente"))?;
        }
        Ok(t)
    }

    /// Pone los `tramos` de bus seguidos a partir de `direccion`.
    pub fn mapear(&mut self, dma: &Dma, mut direccion: u64, tramos: &[Tramo]) -> Result<(), Fallo> {
        for t in tramos {
            let fin = t.bus.saturating_add(t.largo as u64);
            if fin > 1u64 << self.bits {
                return Err(Fallo::nuevo(Causa::NoSoportado, format!("la memoria quedó en {:#x} y la NPU alcanza {} bits", fin, self.bits)));
            }
            for n in 0..(t.largo as u64 / PAGINA) {
                let bus = t.bus + n * PAGINA;
                self.hoja(dma, direccion)?.poner(indice(direccion, 0), bus & DIRECCION | PAGINA_DATOS);
                direccion += PAGINA;
            }
        }
        Ok(())
    }

    /// Recorre las entradas de hoja que existan en el rango y las cambia. Las
    /// tablas intermedias quedan: se sueltan con el contexto.
    fn cambiar(&mut self, direccion: u64, bytes: u64, como: impl Fn(u64) -> u64) {
        for n in 0..bytes.div_ceil(PAGINA) {
            let d = direccion.saturating_add(n * PAGINA);
            let mut t = &self.raiz;
            let mut hallada = true;
            for nivel in [3u32, 2, 1] {
                match t.hijas.get(&indice(d, nivel)) {
                    Some(h) => t = h,
                    None => {
                        hallada = false;
                        break;
                    }
                }
            }
            if hallada {
                let i = indice(d, 0);
                t.poner(i, como(t.pagina.leer64(i * 8)));
            }
        }
    }

    pub fn quitar(&mut self, direccion: u64, bytes: u64) {
        self.cambiar(direccion, bytes, |_| 0);
    }

    pub fn solo_lectura(&mut self, direccion: u64, bytes: u64) {
        self.cambiar(direccion, bytes, |e| if e == 0 { 0 } else { e | SOLO_LECTURA });
    }
}
