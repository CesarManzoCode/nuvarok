//! La memoria que una máquina virtual presta a su anfitrión (el «globo»): páginas
//! que el huésped reserva y no usa hasta que se le devuelven. La usan los globos
//! de virtio, Hyper-V, VMware y Xen; cada uno le cuenta a su anfitrión, a su
//! manera, qué páginas son.
//!
//! Las páginas se reservan en el dominio sin traducción: su dirección de bus es la
//! física, que es la que entiende el anfitrión.
//!
//! Declaración: `docs/declaraciones/comun-globo.md`.

#![no_std]

extern crate alloc;

use alloc::vec::Vec;

use biblioteca as nv;
use controlador::pci::{Coherente, Dma};
use controlador::{Con, Fallo};

pub const PAGINA: u64 = 4096;
/// Las más que entran en un bloque (1 MiB): es lo que se le cuenta al anfitrión
/// de una vez.
pub const PAGINAS_POR_BLOQUE: usize = 256;
/// Lo que el globo nunca le quita al huésped: 256 MiB o 1/16 de la memoria, lo
/// mayor.
const MARGEN_MINIMO: u64 = 256 << 20;

/// Páginas seguidas prestadas. Al soltarlo vuelven al huésped: antes hay que
/// avisar al anfitrión si su protocolo lo pide.
pub struct Bloque {
    memoria: Coherente,
}

impl Bloque {
    pub fn paginas(&self) -> usize {
        self.memoria.largo() / PAGINA as usize
    }

    /// Los números de página física, seguidos.
    pub fn marcos(&self) -> impl Iterator<Item = u64> + use<'_> {
        let primero = self.memoria.bus() / PAGINA;
        (0..self.paginas() as u64).map(move |i| primero + i)
    }

    pub fn direccion_fisica(&self) -> u64 {
        self.memoria.bus()
    }
}

pub struct Globo {
    dma: Dma,
    bloques: Vec<Bloque>,
    paginas: usize,
}

impl Globo {
    /// `bits`: hasta dónde llegan las direcciones que admite el anfitrión.
    pub fn nuevo(bits: u32) -> Result<Globo, Fallo> {
        let dominio = nv::anfitrion::dominio_directo().con("el dominio de DMA sin traducción")?;
        Ok(Globo { dma: Dma::de(dominio, bits), bloques: Vec::new(), paginas: 0 })
    }

    /// Páginas prestadas.
    pub fn paginas(&self) -> usize {
        self.paginas
    }

    /// Cuántas páginas se pueden prestar sin pasar del margen.
    pub fn disponibles(&self) -> usize {
        let Ok((total, libre)) = nv::anfitrion::memoria() else { return 0 };
        let margen = (total / 16).max(MARGEN_MINIMO);
        usize::try_from(libre.saturating_sub(margen) / PAGINA).unwrap_or(usize::MAX)
    }

    /// Reserva un bloque de hasta `quiere` páginas; si la memoria está
    /// fragmentada, uno más chico. `None` si no se puede prestar nada más. El
    /// bloque queda prestado al `guardar`lo.
    pub fn reservar(&self, quiere: usize) -> Option<Bloque> {
        let mut paginas = quiere.min(PAGINAS_POR_BLOQUE).min(self.disponibles());
        while paginas > 0 {
            if let Ok(memoria) = self.dma.coherente(paginas * PAGINA as usize) {
                return Some(Bloque { memoria });
            }
            paginas /= 4;
        }
        None
    }

    /// Cuenta como prestado un bloque que el anfitrión ya aceptó.
    pub fn guardar(&mut self, bloque: Bloque) {
        self.paginas = self.paginas.saturating_add(bloque.paginas());
        self.bloques.push(bloque);
    }

    /// Saca el último bloque prestado, para devolverlo.
    pub fn sacar(&mut self) -> Option<Bloque> {
        let b = self.bloques.pop()?;
        self.paginas = self.paginas.saturating_sub(b.paginas());
        Some(b)
    }

    /// Devuelve al huésped los bloques que caen enteros en las `paginas` desde
    /// `primero`, para el anfitrión que dice cuáles quiere de vuelta. Los que solo
    /// caen en parte siguen prestados. Devuelve cuántas páginas volvieron.
    pub fn sacar_en(&mut self, primero: u64, paginas: u64) -> usize {
        let fin = primero.saturating_add(paginas);
        let mut vueltas = 0;
        self.bloques.retain(|b| {
            let desde = b.direccion_fisica() / PAGINA;
            let entero = desde >= primero && desde + b.paginas() as u64 <= fin;
            if entero {
                vueltas += b.paginas();
            }
            !entero
        });
        self.paginas = self.paginas.saturating_sub(vueltas);
        vueltas
    }

    /// Todo vuelve al huésped, sin avisar: solo cuando el anfitrión ya olvidó el
    /// globo (aparato reiniciado).
    pub fn vaciar(&mut self) {
        self.bloques.clear();
        self.paginas = 0;
    }
}
