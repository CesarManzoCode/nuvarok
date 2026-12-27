//! La memoria de un contexto: búferes de datos, que el aparato ve en su
//! dirección de bus, y el montón de 64 MiB, donde van la configuración y las
//! instrucciones y que el firmware ve en `0x400_0000`.

use alloc::collections::BTreeMap;
use alloc::format;

use controlador::pci::dma::{Coherente, Dma};
use controlador::{Causa, Con, Fallo};

use biblioteca as nv;
use nv::Memoria;
use nv::interfaz::CLON_REBANADA;

pub const PAGINA: u64 = 4096;
pub const MONTON_BASE: u64 = 0x400_0000;
pub const MONTON_BYTES: u64 = 64 << 20;
/// Alineación de lo que se reparte del montón.
pub const ALINEACION_MONTON: u64 = 32 * 1024;

/// El montón de un contexto, alineado a su propio tamaño en el bus.
pub struct Monton {
    pub mem: Coherente,
    /// Dónde empieza dentro de `mem`.
    pub desde: usize,
    usados: BTreeMap<u64, u64>,
}

impl Monton {
    pub fn nuevo(dma: &Dma) -> Result<Monton, Fallo> {
        let mut mem = dma.coherente(MONTON_BYTES as usize)?;
        if mem.bus() % MONTON_BYTES != 0 {
            // No quedó alineado: se pide el doble y se usa la parte que lo está.
            drop(mem);
            mem = dma.coherente(2 * MONTON_BYTES as usize)?;
        }
        let desde = (mem.bus().next_multiple_of(MONTON_BYTES) - mem.bus()) as usize;
        mem.vaciar_cache(desde, MONTON_BYTES as usize);
        Ok(Monton { mem, desde, usados: BTreeMap::new() })
    }

    pub fn bus(&self) -> u64 {
        self.mem.bus_en(self.desde)
    }

    /// Aparta `bytes` y devuelve su desplazamiento en el montón.
    pub fn tomar(&mut self, bytes: u64) -> Result<u64, Fallo> {
        let lleno = || Fallo::nuevo(Causa::Lleno, format!("no quedan {} bytes en el montón del contexto", bytes));
        let bytes = bytes.max(1).checked_next_multiple_of(ALINEACION_MONTON).ok_or_else(lleno)?;
        let mut desde = 0;
        for (&d, &n) in &self.usados {
            if d - desde >= bytes {
                break;
            }
            desde = d + n;
        }
        if MONTON_BYTES.saturating_sub(desde) < bytes {
            return Err(lleno());
        }
        self.usados.insert(desde, bytes);
        Ok(desde)
    }

    pub fn soltar(&mut self, desde: u64) {
        self.usados.remove(&desde);
    }

    pub fn libres(&self) -> u64 {
        MONTON_BYTES - self.usados.values().sum::<u64>()
    }

    pub fn escribir(&self, desde: u64, palabras: &[u32]) {
        let en = self.desde + desde as usize;
        for (i, p) in palabras.iter().enumerate() {
            self.mem.escribir(en + i * 4, *p);
        }
        self.mem.vaciar_cache(en, palabras.len() * 4);
    }
}

pub enum Bufer {
    Datos(Coherente),
    Programa { desde: u64, bytes: u64 },
}

impl Bufer {
    /// Saca de la caché lo que el aparato va a leer o acaba de escribir.
    pub fn sincronizar(&self, monton: Option<&Monton>) {
        match self {
            Bufer::Datos(m) => m.vaciar_cache(0, m.largo()),
            Bufer::Programa { desde, bytes } => {
                if let Some(h) = monton {
                    h.mem.vaciar_cache(h.desde + *desde as usize, *bytes as usize);
                }
            }
        }
    }
}

/// Las páginas de un rango, para entregarlas al cliente.
pub fn rebanada(memoria: &Memoria, desde: u64, bytes: u64) -> Result<Memoria, Fallo> {
    memoria.clonar(CLON_REBANADA, desde, bytes).con("MemoriaClonar de la memoria del acelerador")
}
