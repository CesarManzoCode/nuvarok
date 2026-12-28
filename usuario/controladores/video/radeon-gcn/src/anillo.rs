//! Un anillo de órdenes en la memoria del sistema, con su número de tanda
//! detrás: lo que comparten la cola gráfica y la de cómputo.

use alloc::format;
use alloc::vec::Vec;

use controlador::{Causa, Fallo, espera, pci::dma};

use crate::chip::Familia;
use crate::memoria::{Bloque, Gmc};
use crate::pm4;

/// Palabras del anillo (potencia de dos).
pub const PALABRAS: u32 = 16384;
/// Detrás del anillo: el número de la última tanda y la lectura del CP.
const VALLA: usize = PALABRAS as usize * 4;
const LECTURA: usize = VALLA + 256;
/// El CP lee el anillo de a tantas palabras.
const BLOQUE: usize = 256;
pub const PLAZO_US: u64 = 2_000_000;

pub struct Anillo {
    familia: Familia,
    bloque: Bloque,
    escritura: u32,
    ocupadas: u32,
    emitida: u32,
}

impl Anillo {
    pub fn nuevo(gmc: &mut Gmc, familia: Familia) -> Result<Anillo, Fallo> {
        let bloque = gmc.reservar_sistema(u64::from(PALABRAS) * 4 + 4096)?;
        Ok(Anillo { familia, bloque, escritura: 0, ocupadas: 0, emitida: 0 })
    }

    /// Lo vacía y vuelve a contar desde cero. La cola tiene que estar detenida.
    pub fn limpiar(&mut self) -> Result<(), Fallo> {
        let Some(t) = self.bloque.tramos() else {
            return Err(Fallo::protocolo("el anillo no está en memoria del sistema"));
        };
        t.poner_cero(0, VALLA + 4096);
        dma::publicar();
        self.escritura = 0;
        self.ocupadas = 0;
        self.emitida = 0;
        Ok(())
    }

    pub fn base(&self) -> u64 {
        self.bloque.direccion
    }

    pub fn valla(&self) -> u64 {
        self.bloque.direccion + VALLA as u64
    }

    pub fn lectura(&self) -> u64 {
        self.bloque.direccion + LECTURA as u64
    }

    fn leida(&self) -> u32 {
        self.bloque.tramos().map_or(0, |t| t.leer32(VALLA))
    }

    pub fn hecha(&self, numero: u32) -> bool {
        // Los números dan la vuelta.
        self.leida().wrapping_sub(numero) < 1 << 31
    }

    pub fn ultima(&self) -> u32 {
        self.emitida
    }

    /// El número que tendrá la próxima tanda.
    pub fn siguiente(&self) -> u32 {
        self.emitida.wrapping_add(1)
    }

    pub fn esperar(&self, gmc: &Gmc, numero: u32, plazo_us: u64) -> Result<(), Fallo> {
        if !espera::hasta(plazo_us, || self.hecha(numero)) {
            return Err(Fallo::nuevo(
                Causa::PlazoVencido,
                format!("la cola no llegó a la tanda {numero} (va por la {})", self.leida()),
            ));
        }
        dma::recoger();
        gmc.invalidar_hdp();
        Ok(())
    }

    /// Mete una tanda, que ya trae su fin con el número `siguiente()`, y da el
    /// puntero de escritura que hay que decirle a la cola.
    pub fn meter(&mut self, gmc: &Gmc, mut palabras: Vec<u32>) -> Result<u32, Fallo> {
        palabras.resize(palabras.len().next_multiple_of(BLOQUE), pm4::nada(self.familia));
        let cuantas = palabras.len() as u32;
        if cuantas > PALABRAS / 2 {
            return Err(Fallo::nuevo(Causa::Argumento, format!("una tanda de {cuantas} palabras no cabe en el anillo")));
        }
        if self.hecha(self.emitida) {
            self.ocupadas = 0;
        } else if self.ocupadas + cuantas > PALABRAS - BLOQUE as u32 {
            self.esperar(gmc, self.emitida, PLAZO_US)?;
            self.ocupadas = 0;
        }
        let Some(t) = self.bloque.tramos() else {
            return Err(Fallo::protocolo("el anillo no está en memoria del sistema"));
        };
        for &palabra in &palabras {
            t.escribir::<u32>(self.escritura as usize * 4, palabra);
            self.escritura = (self.escritura + 1) % PALABRAS;
        }
        self.ocupadas += cuantas;
        self.emitida = self.siguiente();
        dma::publicar();
        gmc.vaciar_hdp();
        Ok(self.escritura)
    }
}
