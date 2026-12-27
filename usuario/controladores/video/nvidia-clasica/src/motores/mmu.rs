//! Los espacios de direcciones de los canales: las tablas de páginas de la MMU
//! de la gráfica, en páginas de 4 KiB. Kepler y Maxwell usan el formato 1 (dos
//! niveles, 40 bits); Pascal y Volta, el 2 (cinco niveles, 49 bits). Bits y
//! orden: I-128.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::vec::Vec;

use controlador::pci::mmio::Registros;
use controlador::{Causa, Fallo, espera};

use crate::chip::{Chip, Familia};
use crate::mem::{self, Vram};

pub const PAGINA: u64 = 0x1000;

/// Lo que se puede hacer con un trozo mapeado.
#[derive(Clone, Copy, Debug)]
pub struct Permisos {
    /// Memoria del sistema (dirección de bus) en vez de VRAM.
    pub sistema: bool,
    pub escribir: bool,
    /// Solo el módulo y los falcon de la gráfica.
    pub privilegio: bool,
}

impl Permisos {
    pub const PROPIO: Permisos = Permisos { sistema: false, escribir: true, privilegio: true };
    pub const COMUN: Permisos = Permisos { sistema: false, escribir: true, privilegio: false };
}

/// Un nivel intermedio del formato 2: qué bits de la dirección lo recorren.
const NIVELES_2: [(u32, u32); 4] = [(47, 2), (38, 9), (29, 9), (21, 8)];

pub struct Espacio {
    version2: bool,
    volta: bool,
    raiz: u64,
    /// Las tablas de abajo de la raíz: (nivel, dirección virtual >> lo que
    /// cubre) → dónde está. El nivel 0 es la raíz.
    tablas: BTreeMap<(u8, u64), u64>,
    /// Todo lo reservado, para soltarlo.
    reservas: Vec<(u64, u64)>,
}

/// Bytes de la raíz y de la tabla de páginas del formato 1 (13 y 15 bits).
const RAIZ_1: u64 = 0x1_0000;
const HOJA_1: u64 = 0x4_0000;
const CUBRE_1: u32 = 27;

impl Espacio {
    pub fn nuevo(regs: &Registros, chip: &Chip, vram: &mut Vram) -> Result<Espacio, Fallo> {
        let version2 = chip.familia >= Familia::Pascal;
        if !version2 {
            // Páginas grandes de 128 KiB en toda la gráfica: de su tamaño sale
            // cuánto cubre cada entrada de la raíz. En Maxwell 2 lo dice cada
            // instancia, que lo deja en 128 KiB.
            if chip.familia == Familia::Maxwell2 {
                regs.cambiar32(0x10_0c80, 0x1800, 0x1800);
            } else {
                regs.cambiar32(0x10_0c80, 1, 0);
            }
        }
        let largo = if version2 { PAGINA } else { RAIZ_1 };
        let mut e = Espacio {
            version2,
            volta: chip.familia == Familia::Volta,
            raiz: 0,
            tablas: BTreeMap::new(),
            reservas: Vec::new(),
        };
        e.raiz = e.tabla_nueva(vram, largo)?;
        Ok(e)
    }

    /// Primera dirección que ya no existe en el espacio.
    pub fn fin(&self) -> u64 {
        if self.version2 { 1 << 49 } else { 1 << 40 }
    }

    fn tabla_nueva(&mut self, vram: &mut Vram, largo: u64) -> Result<u64, Fallo> {
        let direccion = vram.reservar(largo, PAGINA)?;
        self.reservas.push((direccion, largo));
        limpiar(vram, direccion, largo)?;
        Ok(direccion)
    }

    /// La tabla de páginas que tiene la entrada de `va`, y su índice en ella.
    fn hoja(&mut self, regs: &Registros, vram: &mut Vram, va: u64) -> Result<(u64, u64), Fallo> {
        if !self.version2 {
            let indice = va >> CUBRE_1;
            let entrada = (va >> 12) & 0x7fff;
            if let Some(&t) = self.tablas.get(&(1, indice)) {
                return Ok((t, entrada));
            }
            let t = self.tabla_nueva(vram, HOJA_1)?;
            // Tabla de páginas chicas en VRAM, en la mitad alta de la entrada.
            escribir64(regs, self.raiz + indice * 8, 1u64 << 32 | t << 24);
            self.tablas.insert((1, indice), t);
            return Ok((t, entrada));
        }
        let mut actual = self.raiz;
        for (n, &(corrido, bits)) in NIVELES_2.iter().enumerate() {
            let clave = (n as u8 + 1, va >> corrido);
            let indice = (va >> corrido) & ((1 << bits) - 1);
            actual = match self.tablas.get(&clave) {
                Some(&t) => t,
                None => {
                    let t = self.tabla_nueva(vram, PAGINA)?;
                    // Las entradas del último nivel son dobles: la mitad alta es
                    // la tabla de páginas chicas.
                    let donde = if n == 3 { actual + indice * 16 + 8 } else { actual + indice * 8 };
                    escribir64(regs, donde, 1u64 << 1 | t >> 4);
                    self.tablas.insert(clave, t);
                    t
                }
            };
        }
        Ok((actual, (va >> 12) & 0x1ff))
    }

    /// Pone `largo` bytes seguidos de `fisica` en `va`. Falta `invalidar`.
    pub fn mapear(&mut self, regs: &Registros, vram: &mut Vram, va: u64, fisica: u64, largo: u64, p: Permisos) -> Result<(), Fallo> {
        let largo = largo.checked_next_multiple_of(PAGINA).unwrap_or(u64::MAX);
        let cabe = va % PAGINA == 0 && fisica % PAGINA == 0 && va.checked_add(largo).is_some_and(|f| f <= self.fin());
        if !cabe {
            return Err(Fallo::nuevo(
                Causa::Argumento,
                format!("no se puede mapear {fisica:#x} en {va:#x} ({largo:#x} bytes): el espacio de este chip acaba en {:#x}", self.fin()),
            ));
        }
        let bandera = |si: bool, bit: u32| u64::from(si) << bit;
        // La memoria del sistema va por el bus coherente y sin guardarse.
        let atributos = if self.version2 {
            1 | bandera(p.sistema, 2) | bandera(p.sistema, 3) | bandera(p.privilegio, 5) | bandera(!p.escribir, 6)
        } else {
            1 | bandera(p.privilegio, 1) | bandera(!p.escribir, 2) | bandera(p.sistema, 32) | bandera(p.sistema, 34)
        };
        let corrido = if self.version2 { 4 } else { 8 };
        let mut d = 0;
        let mut entradas: Vec<u8> = Vec::new();
        while d < largo {
            let (tabla, i) = self.hoja(regs, vram, va + d)?;
            // Las que quedan en esta tabla, de una vez por el BAR1.
            let n = (self.por_hoja() - i).min((largo - d) / PAGINA);
            entradas.clear();
            for k in 0..n {
                entradas.extend_from_slice(&((fisica + d + k * PAGINA) >> corrido | atributos).to_le_bytes());
            }
            volcar(vram, tabla + i * 8, &entradas)?;
            d += n * PAGINA;
        }
        Ok(())
    }

    /// Entradas de una tabla de páginas.
    fn por_hoja(&self) -> u64 {
        if self.version2 { 0x200 } else { 0x8000 }
    }

    /// Quita lo que haya en `va`. Falta `invalidar`.
    pub fn quitar(&self, vram: &Vram, va: u64, largo: u64) -> Result<(), Fallo> {
        let largo = largo.next_multiple_of(PAGINA);
        let mut d = 0;
        while d < largo {
            let v = va + d;
            let i = (v >> 12) % self.por_hoja();
            let n = (self.por_hoja() - i).min((largo - d) / PAGINA);
            let clave = if self.version2 { (4, v >> 21) } else { (1, v >> CUBRE_1) };
            if let Some(&t) = self.tablas.get(&clave) {
                limpiar(vram, t + i * 8, n * 8)?;
            }
            d += n * PAGINA;
        }
        Ok(())
    }

    /// Hace que la gráfica olvide lo que recordaba de este espacio.
    pub fn invalidar(&self, regs: &Registros) -> Result<(), Fallo> {
        mem::asentar(regs)?;
        if !espera::hasta(2_000_000, || regs.leer32(0x10_0c80) & 0x00ff_0000 != 0) {
            return Err(Fallo::plazo("la MMU no acepta invalidar"));
        }
        let base = (self.raiz >> 12) << 4;
        regs.escribir32(0x10_0cb8, base as u32);
        if self.version2 {
            regs.escribir32(0x10_0cec, (base >> 32) as u32);
        }
        regs.escribir32(0x10_0cbc, 0x8000_0001);
        if !espera::hasta(2_000_000, || regs.leer32(0x10_0c80) & 0x0000_8000 != 0) {
            return Err(Fallo::plazo("la MMU no termina de invalidar"));
        }
        Ok(())
    }

    /// Escribe en el bloque de instancia `inst` qué espacio usa.
    pub fn unir(&self, regs: &Registros, inst: u64) {
        // Formato 2, con páginas grandes de 64 KiB.
        let base = if self.version2 { self.raiz | 1 << 10 | 1 << 11 } else { self.raiz };
        escribir64(regs, inst + 0x200, base);
        escribir64(regs, inst + 0x208, self.fin() - 1);
        if self.volta {
            // El subcontexto 0 usa las mismas tablas; los demás, ninguna.
            mem::escribir32(regs, inst + 0x21c, 0);
            for i in 0..64u64 {
                escribir64(regs, inst + 0x2a0 + i * 0x10, if i == 0 { base } else { 1 << 32 | 1 });
                mem::escribir32(regs, inst + 0x2a8 + i * 0x10, 0);
            }
            escribir64(regs, inst + 0x298, 1);
        }
    }

    /// Devuelve toda la memoria de las tablas.
    pub fn soltar(self, vram: &mut Vram) {
        for (d, l) in self.reservas {
            vram.liberar(d, l);
        }
    }
}

pub fn escribir64(regs: &Registros, direccion: u64, valor: u64) {
    mem::escribir32(regs, direccion, valor as u32);
    mem::escribir32(regs, direccion + 4, (valor >> 32) as u32);
}

/// Pone a cero un trozo de VRAM por el BAR1, que es más rápido que PRAMIN.
pub fn limpiar(vram: &Vram, direccion: u64, largo: u64) -> Result<(), Fallo> {
    const CEROS: [u8; 0x1000] = [0; 0x1000];
    let (bar1, _) = vram.bar1();
    let mut hecho = 0;
    while hecho < largo {
        let n = (largo - hecho).min(CEROS.len() as u64);
        bar1.escribir(direccion + hecho, &CEROS[..n as usize]).map_err(|e| Fallo::sistema("MemoriaEscribir", e))?;
        hecho += n;
    }
    Ok(())
}

/// Copia `datos` a la VRAM por el BAR1.
pub fn volcar(vram: &Vram, direccion: u64, datos: &[u8]) -> Result<(), Fallo> {
    vram.bar1().0.escribir(direccion, datos).map_err(|e| Fallo::sistema("MemoriaEscribir", e))
}
