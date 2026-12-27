//! La memoria de video que usan los motores de video: trozos sueltos que
//! escribe el procesador, el anillo de órdenes y la valla que dice hasta
//! dónde llegó el motor.

use alloc::format;
use alloc::vec::Vec;

use controlador::fallo::Fallo;
use controlador::{Causa, espera};

use crate::memoria::{Almacen, Bloque, Gmc};

/// Un trozo de memoria de video a la vista del procesador.
pub struct Zona {
    bloque: Bloque,
    desde: u64,
}

impl Zona {
    pub fn nueva(gmc: &mut Gmc, bytes: u64, alineacion: u64) -> Result<Zona, Fallo> {
        let bloque = gmc.reservar_video(bytes, alineacion)?;
        match bloque.almacen {
            Almacen::Video { desde } => Ok(Zona { bloque, desde }),
            Almacen::Sistema { .. } => {
                Err(Fallo::nuevo(Causa::Protocolo, "la reserva de video salió en la memoria del sistema"))
            }
        }
    }

    /// Dónde la ve la gráfica.
    pub fn direccion(&self) -> u64 {
        self.bloque.direccion
    }

    pub fn largo(&self) -> u64 {
        self.bloque.largo
    }

    /// Escribe `datos` desde `en` (múltiplo de 4). Lo que no cabe es un error.
    pub fn escribir(&self, gmc: &Gmc, en: u64, datos: &[u8]) -> Result<(), Fallo> {
        self.dentro(en, datos.len() as u64)?;
        gmc.escribir_video(self.desde + en, datos);
        Ok(())
    }

    pub fn palabras(&self, gmc: &Gmc, en: u64, palabras: &[u32]) -> Result<(), Fallo> {
        let bytes: Vec<u8> = palabras.iter().flat_map(|p| p.to_le_bytes()).collect();
        self.escribir(gmc, en, &bytes)
    }

    pub fn borrar(&self, gmc: &Gmc, en: u64, largo: u64) -> Result<(), Fallo> {
        self.dentro(en, largo)?;
        gmc.poner_cero(self.desde + en, largo);
        Ok(())
    }

    /// Una palabra, tal como la dejó el motor.
    pub fn leer32(&self, gmc: &Gmc, en: u64) -> u32 {
        if self.dentro(en, 4).is_err() {
            return 0;
        }
        gmc.invalidar_hdp();
        gmc.leer32(self.desde + en)
    }

    pub fn leer(&self, gmc: &Gmc, en: u64, destino: &mut [u8]) -> Result<(), Fallo> {
        self.dentro(en, destino.len() as u64)?;
        gmc.leer_video(self.desde + en, destino)
    }

    /// La muestra además por el GART; ver `Gmc::reflejar`.
    pub fn reflejar(&self, gmc: &mut Gmc) -> Result<(u64, u64), Fallo> {
        gmc.reflejar(&self.bloque)
    }

    pub fn soltar(self, gmc: &mut Gmc) -> Result<(), Fallo> {
        gmc.soltar(self.bloque)
    }

    fn dentro(&self, en: u64, largo: u64) -> Result<(), Fallo> {
        if en.checked_add(largo).is_some_and(|fin| fin <= self.bloque.largo) {
            Ok(())
        } else {
            Err(Fallo::nuevo(
                Causa::Argumento,
                format!("{largo} bytes desde {en} no caben en una zona de {}", self.bloque.largo),
            ))
        }
    }
}

/// Las palabras a las que se rellena cada entrega a un anillo.
const ALINEACION: u32 = 16;

/// Anillo de órdenes. El que lo usa espera cada entrega antes de la siguiente,
/// así que siempre hay sitio.
pub struct Anillo {
    zona: Zona,
    palabras: u32,
    wptr: u32,
}

impl Anillo {
    /// `palabras` es una potencia de dos.
    pub fn nuevo(gmc: &mut Gmc, palabras: u32) -> Result<Anillo, Fallo> {
        let zona = Zona::nueva(gmc, u64::from(palabras) * 4, 4096)?;
        Ok(Anillo { zona, palabras, wptr: 0 })
    }

    pub fn direccion(&self) -> u64 {
        self.zona.direccion()
    }

    pub fn palabras(&self) -> u32 {
        self.palabras
    }

    pub fn wptr(&self) -> u32 {
        self.wptr
    }

    /// Para cuando el motor arranca de nuevo.
    pub fn reiniciar(&mut self) {
        self.wptr = 0;
    }

    /// Mete las órdenes, rellena con `relleno` y devuelve el puntero nuevo,
    /// que todavía hay que publicar en el registro del motor.
    pub fn meter(&mut self, gmc: &Gmc, ordenes: &[u32], relleno: &[u32]) -> Result<u32, Fallo> {
        let mascara = self.palabras.wrapping_sub(1);
        if ordenes.len() as u64 > u64::from(self.palabras / 2) {
            return Err(Fallo::nuevo(Causa::Argumento, "las órdenes no caben en el anillo"));
        }
        let largo = (ordenes.len() as u32).next_multiple_of(ALINEACION);
        let resto = relleno.iter().copied().cycle().take((largo - ordenes.len() as u32) as usize);
        for palabra in ordenes.iter().copied().chain(resto) {
            self.zona.palabras(gmc, u64::from(self.wptr) * 4, &[palabra])?;
            self.wptr = self.wptr.wrapping_add(1) & mascara;
        }
        gmc.vaciar_hdp();
        Ok(self.wptr)
    }

    pub fn soltar(self, gmc: &mut Gmc) -> Result<(), Fallo> {
        self.zona.soltar(gmc)
    }
}

/// La palabra donde el motor anota la última entrega que terminó.
pub struct Valla {
    zona: Zona,
    ultima: u32,
}

impl Valla {
    pub fn nueva(gmc: &mut Gmc) -> Result<Valla, Fallo> {
        Ok(Valla { zona: Zona::nueva(gmc, 4096, 4096)?, ultima: 0 })
    }

    pub fn direccion(&self) -> u64 {
        self.zona.direccion()
    }

    /// Vuelve a escribir la última entrega como terminada: al arrancar un
    /// motor, la memoria pudo perderse.
    pub fn limpiar(&self, gmc: &Gmc) -> Result<(), Fallo> {
        self.zona.palabras(gmc, 0, &[self.ultima])
    }

    /// El número de la siguiente entrega.
    pub fn siguiente(&mut self) -> u32 {
        self.ultima = self.ultima.wrapping_add(1);
        self.ultima
    }

    /// Espera a que el motor llegue a la última entrega.
    pub fn esperar(&self, gmc: &Gmc, plazo_us: u64, motor: &str) -> Result<(), Fallo> {
        let llego = || (self.zona.leer32(gmc, 0).wrapping_sub(self.ultima) as i32) >= 0;
        if espera::hasta(plazo_us, llego) {
            Ok(())
        } else {
            Err(Fallo::plazo(&format!(
                "{motor} no terminó la entrega {} (llegó a la {})",
                self.ultima,
                self.zona.leer32(gmc, 0)
            )))
        }
    }

    pub fn soltar(self, gmc: &mut Gmc) -> Result<(), Fallo> {
        self.zona.soltar(gmc)
    }
}
