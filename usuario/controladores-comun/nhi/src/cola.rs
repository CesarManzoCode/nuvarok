//! Un anillo del NHI: su memoria y sus descriptores. No toca registros.
//!
//! Cada lugar del anillo tiene siempre el mismo búfer, así que un descriptor se
//! vuelve a entregar sin buscar memoria.

use controlador::Fallo;
use controlador::familias::thunderbolt::MarcaTrama;
use controlador::pci::dma::{publicar, recoger};
use controlador::pci::{Anillo, Coherente, Dma, Tramos};

use alloc::vec::Vec;

/// Lo que mide un descriptor: dirección (8), estado (4) y tiempo (4).
const DESCRIPTOR: usize = 16;

/// Marcas de un descriptor, en su palabra de estado desde el bit 20.
mod marca {
    /// En recepción, la trama no pasó su CRC.
    pub const ERROR_CRC: u32 = 0x1;
    pub const TERMINADO: u32 = 0x2;
    /// Al entregarlo, siempre; devuelto en recepción, que no hubo lugar.
    pub const ENTREGADO: u32 = 0x4;
    pub const DESBORDE: u32 = 0x4;
    pub const INTERRUMPIR: u32 = 0x8;
}

const DESDE_MARCAS: u32 = 20;

pub struct Cola {
    pub anillo: Anillo,
    pub descriptores: Coherente,
    buferes: Tramos,
    /// Bytes de cada búfer.
    paso: usize,
    /// Vector que la atiende.
    pub vector: u32,
    /// Avisa con interrupciones.
    pub avisa: bool,
    /// Marcas de comienzo y fin que acepta (solo recepción).
    pub mascaras: (u16, u16),
    /// Bandera de registro: tramas enteras sin interpretar (la de control).
    pub cruda: bool,
    pub flujo: Option<u32>,
}

impl Cola {
    pub fn nueva(dma: &Dma, entradas: usize, paso: usize) -> Result<Cola, Fallo> {
        let descriptores = dma.coherente(entradas * DESCRIPTOR)?;
        let buferes = dma.tramos(entradas * paso)?;
        Ok(Cola {
            anillo: Anillo::nuevo(entradas),
            descriptores,
            buferes,
            paso,
            vector: 0,
            avisa: true,
            mascaras: (0, 0),
            cruda: false,
            flujo: None,
        })
    }

    pub fn entradas(&self) -> usize {
        self.anillo.cantidad()
    }

    fn escribir(&self, indice: usize, largo: usize, comienzo: u8, fin: u8) -> Result<(), Fallo> {
        // Los búferes son de una página o la dividen justo: ninguno la cruza.
        let bus = self
            .buferes
            .bus_en(indice * self.paso)
            .ok_or_else(|| Fallo::protocolo("un búfer del anillo no tiene dirección de bus"))?;
        let base = indice * DESCRIPTOR;
        self.descriptores.escribir(base, bus);
        self.descriptores.escribir(base + 12, 0u32);
        let estado = (largo as u32 & 0xFFF)
            | (u32::from(fin) & 0xF) << 12
            | (u32::from(comienzo) & 0xF) << 16
            | (marca::ENTREGADO | marca::INTERRUMPIR) << DESDE_MARCAS;
        publicar();
        self.descriptores.escribir(base + 8, estado);
        Ok(())
    }

    /// Lo que dejó el aparato en el descriptor más viejo, si ya terminó.
    fn terminado(&self) -> Option<(usize, u32)> {
        let indice = self.anillo.cola()?;
        let estado = self.descriptores.leer32(indice * DESCRIPTOR + 8);
        if (estado >> DESDE_MARCAS) & marca::TERMINADO == 0 {
            return None;
        }
        recoger();
        Some((indice, estado))
    }

    pub fn hay(&self) -> bool {
        self.terminado().is_some()
    }

    /// Entrega todos los búferes libres para recibir. `true` si hay que contarle
    /// al aparato el índice nuevo.
    pub fn llenar(&mut self) -> Result<bool, Fallo> {
        let mut algo = false;
        while let Some(indice) = self.anillo.tomar() {
            self.escribir(indice, 0, 0, 0)?;
            algo = true;
        }
        Ok(algo)
    }

    /// Recoge una trama al final de `destino`. El búfer queda libre para `llenar`.
    pub fn recibir(&mut self, destino: &mut Vec<u8>) -> Option<MarcaTrama> {
        let (indice, estado) = self.terminado()?;
        let marcas = estado >> DESDE_MARCAS;
        // En 12 bits no cabe el tamaño entero de una página: 0 quiere decir eso.
        let largo = match (estado & 0xFFF) as usize {
            0 if !self.cruda => self.paso,
            n => n.min(self.paso),
        };
        let desde = destino.len();
        destino.resize(desde + largo, 0);
        self.buferes.copiar_de(indice * self.paso, &mut destino[desde..]);
        self.anillo.soltar();
        Some(MarcaTrama {
            largo,
            comienzo: ((estado >> 16) & 0xF) as u8,
            fin: ((estado >> 12) & 0xF) as u8,
            error_crc: marcas & marca::ERROR_CRC != 0,
            desborde: marcas & marca::DESBORDE != 0,
        })
    }

    /// Recupera los lugares que el aparato ya mandó.
    pub fn recuperar(&mut self) -> usize {
        let mut cuantos = 0usize;
        while self.terminado().is_some() {
            self.anillo.soltar();
            cuantos += 1;
        }
        cuantos
    }

    /// Pone una trama. Quien llama ya vio que hay lugar.
    pub fn poner(&mut self, comienzo: u8, fin: u8, datos: &[u8]) -> Result<(), Fallo> {
        if datos.is_empty() || datos.len() > self.paso {
            return Err(Fallo::nuevo(
                controlador::Causa::Argumento,
                alloc::format!("una trama de {} bytes en un anillo de {}", datos.len(), self.paso),
            ));
        }
        let indice = self
            .anillo
            .tomar()
            .ok_or_else(|| Fallo::nuevo(controlador::Causa::Lleno, "el anillo de envío está lleno"))?;
        self.buferes.copiar_a(indice * self.paso, datos);
        self.escribir(indice, datos.len(), comienzo, fin)
    }

    /// Olvida lo que tuviera en curso, con el anillo ya detenido.
    pub fn vaciar(&mut self) -> usize {
        let perdidas = self.anillo.en_uso();
        self.anillo.vaciar();
        self.descriptores.poner_cero(0, self.descriptores.largo());
        perdidas
    }
}
