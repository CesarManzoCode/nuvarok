//! La VRAM: cuánta hay, cómo se llega a ella y quién tiene cada trozo.
//!
//! El procesador la ve por el BAR1 en modo físico (desplazamiento del BAR =
//! dirección de VRAM), que es como lo deja el firmware; los búferes de los
//! programas son rebanadas de ese BAR. Las estructuras que solo toca el módulo
//! (objetos de los canales, anillos, avisos) se escriben por la ventana PRAMIN
//! del BAR0, que llega a toda la VRAM. Registros: I-091.

use alloc::collections::BTreeMap;
use alloc::format;

use biblioteca::Memoria;
use controlador::Fallo;
use controlador::pci::mmio::Registros;

use crate::chip::{Chip, Familia};

/// `NV_PBUS_BAR0_WINDOW`: la base (en 64 KiB) de la ventana PRAMIN.
const VENTANA: usize = 0x00_1700;
const PRAMIN: usize = 0x70_0000;
/// `NV_PBUS_BAR1_BLOCK`: el bit 31 dice que el BAR1 pasa por páginas.
const BAR1_BLOQUE: usize = 0x00_1704;
/// Desde dónde se reparte: debajo está lo que el firmware dejó a la vista.
pub const PRIMERO: u64 = 64 << 20;
/// Hasta dónde del BAR1 se reparte: arriba de la VRAM hay zonas reservadas.
const TOPE_REPARTO: u64 = 512 << 20;

/// Cuánta VRAM tiene la placa, según sus registros.
fn medir(regs: &Registros, chip: &Chip) -> u64 {
    if chip.familia == Familia::Volta || (chip.familia == Familia::Pascal && chip.conjunto != 0x130) {
        // `NV_PFB_PRI_MMU_LOCAL_MEMORY_RANGE`.
        let v = regs.leer32(0x10_0ce0);
        let magnitud = u64::from((v & 0x3f0) >> 4);
        let bytes = magnitud.checked_shl((v & 0xf) + 20).unwrap_or(0);
        return if v & 0x4000_0000 != 0 { bytes / 16 * 15 } else { bytes };
    }
    // Por particiones de memoria, sin las que la fábrica apagó.
    let particiones = regs.leer32(0x02_2438).min(16);
    let apagadas = regs.leer32(0x02_2554);
    let mut megas = 0u64;
    for p in 0..particiones {
        let (por_particion, primera) = if chip.familia >= Familia::Maxwell2 {
            if regs.leer32(0x02_1d38) & 1 << p != 0 {
                continue;
            }
            let n = regs.leer32(0x02_2458).min(8);
            (n, p * n)
        } else {
            let n = (regs.leer32(0x02_243c) / particiones.max(1)).min(8);
            (n, p * n)
        };
        for a in primera..primera + por_particion {
            if a < 32 && apagadas & 1 << a == 0 {
                let registro = if chip.conjunto == 0x130 {
                    0x90_020c + a as usize * 0x4000
                } else {
                    0x11_020c + a as usize * 0x1000
                };
                if registro + 4 <= regs.largo() {
                    megas = megas.saturating_add(u64::from(regs.leer32(registro)));
                }
            }
        }
    }
    megas.saturating_mul(1 << 20)
}

pub struct Vram {
    pub total: u64,
    bar1: Memoria,
    bar1_largo: u64,
    /// Trozos libres: dirección → largo.
    libres: BTreeMap<u64, u64>,
}

impl Vram {
    pub fn nueva(regs: &Registros, chip: &Chip, bar1: Memoria, bar1_largo: u64) -> Result<Vram, Fallo> {
        let bloque = regs.leer32(BAR1_BLOQUE);
        if bloque & 0x8000_0000 != 0 {
            return Err(Fallo::no_soportado(&format!(
                "el firmware dejó el BAR1 en modo virtual (NV_PBUS_BAR1_BLOCK = {bloque:#010x}); \
                 este módulo solo usa el modo físico"
            )));
        }
        let total = medir(regs, chip);
        if total < 256 << 20 {
            return Err(Fallo::protocolo(format!("la placa dice tener {total:#x} bytes de VRAM")));
        }
        let hasta = bar1_largo.min(TOPE_REPARTO).min(total.saturating_sub(128 << 20));
        if hasta <= PRIMERO {
            return Err(Fallo::protocolo(format!("el BAR1 mide {bar1_largo:#x}: no queda VRAM que repartir")));
        }
        let mut libres = BTreeMap::new();
        libres.insert(PRIMERO, hasta - PRIMERO);
        Ok(Vram { total, bar1, bar1_largo, libres })
    }

    /// La memoria del BAR1 y lo que mide.
    pub fn bar1(&self) -> (&Memoria, u64) {
        (&self.bar1, self.bar1_largo)
    }

    pub fn libre(&self) -> u64 {
        self.libres.values().fold(0u64, |a, &b| a.saturating_add(b))
    }

    /// Un trozo de `largo` bytes alineado a `alinear` (potencia de dos).
    pub fn reservar(&mut self, largo: u64, alinear: u64) -> Result<u64, Fallo> {
        let largo = largo.max(1).checked_next_multiple_of(0x1000).unwrap_or(u64::MAX);
        let alinear = alinear.max(0x1000);
        let hallado = self.libres.iter().find_map(|(&d, &l)| {
            let inicio = d.checked_next_multiple_of(alinear)?;
            (inicio.checked_add(largo)? <= d + l).then_some((d, l, inicio))
        });
        let (d, l, inicio) = hallado.ok_or_else(|| {
            Fallo::nuevo(
                controlador::Causa::Lleno,
                format!("no quedan {largo:#x} bytes seguidos de VRAM visible (libres: {:#x})", self.libre()),
            )
        })?;
        self.libres.remove(&d);
        if inicio > d {
            self.libres.insert(d, inicio - d);
        }
        if inicio + largo < d + l {
            self.libres.insert(inicio + largo, d + l - inicio - largo);
        }
        Ok(inicio)
    }

    /// Devuelve lo que se reservó con `reservar(largo, _)`.
    pub fn liberar(&mut self, direccion: u64, largo: u64) {
        let mut inicio = direccion;
        let mut largo = largo.max(1).saturating_add(0xfff) & !0xfff;
        if let Some((&d, &l)) = self.libres.range(..inicio).next_back()
            && d + l == inicio
        {
            self.libres.remove(&d);
            inicio = d;
            largo = largo.saturating_add(l);
        }
        if let Some(l) = self.libres.remove(&inicio.saturating_add(largo)) {
            largo = largo.saturating_add(l);
        }
        self.libres.insert(inicio, largo);
    }
}

// --- Acceso por PRAMIN ------------------------------------------------------------------

/// Deja la ventana sobre `direccion` y dice dónde cae en el BAR0.
fn ventana(regs: &Registros, direccion: u64) -> usize {
    let base = (direccion >> 16) as u32;
    if regs.leer32(VENTANA) != base {
        regs.escribir32(VENTANA, base);
    }
    PRAMIN + (direccion & 0xffff) as usize
}

pub fn leer32(regs: &Registros, direccion: u64) -> u32 {
    regs.leer32(ventana(regs, direccion & !3))
}

pub fn escribir32(regs: &Registros, direccion: u64, valor: u32) {
    regs.escribir32(ventana(regs, direccion & !3), valor);
}

/// Copia `datos` (múltiplo de 4) a la VRAM.
pub fn escribir(regs: &Registros, direccion: u64, datos: &[u8]) {
    for (i, p) in datos.chunks_exact(4).enumerate() {
        escribir32(regs, direccion + i as u64 * 4, u32::from_le_bytes([p[0], p[1], p[2], p[3]]));
    }
}

pub fn rellenar(regs: &Registros, direccion: u64, largo: u64, valor: u32) {
    for d in (0..largo).step_by(4) {
        escribir32(regs, direccion + d, valor);
    }
}

/// Espera a que lo escrito en la VRAM llegue: antes de avisar a un motor de que
/// lo lea.
pub fn asentar(regs: &Registros) -> Result<(), Fallo> {
    regs.escribir32(0x07_0000, 1);
    controlador::espera::bits("la VRAM no asienta las escrituras", 100_000, 2, 0, || regs.leer32(0x07_0000))?;
    Ok(())
}
