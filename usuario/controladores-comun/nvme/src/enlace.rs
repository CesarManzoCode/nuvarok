//! El camino hasta un controlador NVMe: sus registros, su DMA y sus
//! interrupciones.

use alloc::format;
use alloc::string::String;

use biblioteca::Aparato;
use biblioteca::interfaz::ModoInterrupcion;
use controlador::familias::almacenamiento::Aviso;
use controlador::pci::capacidades::id;
use controlador::pci::{Capacidades, Dma, Registros, Vectores};
use controlador::{Avisos, Causa, Con, Fallo};

use crate::datos::reg;

pub trait Enlace: Send {
    /// El BAR 0, siempre el mismo.
    fn registros(&self) -> &Registros;
    fn dma(&self, bits: u32) -> Result<Dma, Fallo>;
    /// Pide hasta `quiere` vectores (los que ya había se sueltan) y dice cuántos
    /// consiguió. El vector `n` llega como aviso `n`.
    fn pedir_vectores(&mut self, quiere: u32, sin_msi: bool) -> Result<u32, Fallo>;
    fn aviso(&self) -> Aviso;
    /// Ya se atendió el vector `n`.
    fn confirmar(&self, n: u32) -> Result<(), Fallo>;
    fn bus_maestro(&self, habilitar: bool) -> Result<(), Fallo>;
    /// Espera a que no tenga accesos a memoria en curso.
    fn esperar_quieto(&self) -> Result<(), Fallo>;
    /// Lo deja en D0, tras dormir.
    fn despertar(&self) -> Result<(), Fallo>;
    /// Reinicia la función entera. Suelta los vectores: hay que pedirlos de nuevo.
    fn reiniciar(&mut self) -> Result<(), Fallo>;
    /// Mbit/s de datos del enlace; 0 si no se sabe.
    fn velocidad(&self) -> u32;
    fn describir(&self) -> String;
}

/// Estado del enlace, en la capacidad de PCIe: velocidad en los bits 0-3 y
/// carriles en los 4-9.
const PCIE_ENLACE: u32 = 0x12;

/// Un controlador NVMe que es él mismo un aparato PCI.
pub struct EnlacePci {
    registros: Registros,
    vectores: Option<Vectores>,
    avisos: Avisos,
    aparato: Aparato,
}

impl EnlacePci {
    pub fn nuevo(aparato: Aparato, avisos: Avisos) -> Result<EnlacePci, Fallo> {
        // Hasta los timbres de la cola de administración y de una de E/S.
        let registros = Registros::bar(&aparato, 0, reg::TIMBRES + 16)?;
        Ok(EnlacePci { registros, vectores: None, avisos, aparato })
    }

    /// Generación y carriles.
    fn enlace(&self) -> Option<(u32, u32)> {
        let c = Capacidades::de(&self.aparato);
        let base = c.buscar(id::PCIE).ok()??;
        let e = u32::from(c.leer16(base + PCIE_ENLACE).ok()?);
        Some((e & 0xf, e >> 4 & 0x3f))
    }
}

impl Enlace for EnlacePci {
    fn registros(&self) -> &Registros {
        &self.registros
    }

    fn dma(&self, bits: u32) -> Result<Dma, Fallo> {
        Dma::nuevo(&self.aparato, bits)
    }

    fn pedir_vectores(&mut self, quiere: u32, sin_msi: bool) -> Result<u32, Fallo> {
        self.vectores = None;
        let con_msi = [ModoInterrupcion::MsiX, ModoInterrupcion::Msi, ModoInterrupcion::Linea];
        let sin = [ModoInterrupcion::MsiX, ModoInterrupcion::Linea];
        let modos: &[ModoInterrupcion] = if sin_msi { &sin } else { &con_msi };
        let v = Vectores::pedir_de(&self.aparato, &self.avisos, 0, quiere, 1, modos)?;
        let n = v.cantidad();
        self.vectores = Some(v);
        Ok(n)
    }

    fn aviso(&self) -> Aviso {
        self.vectores.as_ref().map_or(Aviso::Sondeo, |v| v.modo().into())
    }

    fn confirmar(&self, n: u32) -> Result<(), Fallo> {
        match &self.vectores {
            Some(v) => v.confirmar(n),
            None => Err(Fallo::nuevo(Causa::Argumento, "todavía no hay vectores")),
        }
    }

    fn bus_maestro(&self, habilitar: bool) -> Result<(), Fallo> {
        self.aparato.bus_maestro(habilitar).con("AparatoBusMaestro")
    }

    fn esperar_quieto(&self) -> Result<(), Fallo> {
        Capacidades::de(&self.aparato).esperar_quieto(1_000_000)
    }

    fn despertar(&self) -> Result<(), Fallo> {
        Capacidades::de(&self.aparato).despertar().map(|_| ())
    }

    fn reiniciar(&mut self) -> Result<(), Fallo> {
        self.vectores = None;
        self.aparato.reiniciar().con("AparatoReiniciar")
    }

    fn velocidad(&self) -> u32 {
        let Some((generacion, carriles)) = self.enlace() else { return 0 };
        // GT/s por la parte que son datos: 8b/10b, y 128b/130b desde la tercera.
        let carril = match generacion {
            1 => 2_000,
            2 => 4_000,
            3 => 7_877,
            4 => 15_754,
            5 => 31_508,
            _ => 0,
        };
        carril * carriles
    }

    fn describir(&self) -> String {
        let enlace = match self.enlace() {
            Some((g, c)) => format!("PCIe {}.0 x{}", g, c),
            None => String::from("PCIe"),
        };
        match &self.vectores {
            Some(v) => format!("{}, {} {}", enlace, v.cantidad(), v.nombre()),
            None => format!("{}, sin interrupciones", enlace),
        }
    }
}
