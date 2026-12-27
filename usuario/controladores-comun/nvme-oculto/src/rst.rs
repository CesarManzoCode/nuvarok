//! Intel RST en modo «RAID»: los NVMe quedan sin función PCI propia y sus
//! registros aparecen dentro del BAR 5 de la AHCI. No tienen MSI ni reinicio
//! PCI: se sondean. El módulo AHCI, que es quien toma ese aparato, llama a
//! `buscar` y suma al `Grupo` lo que encuentre.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use controlador::familias::almacenamiento::Aviso;
use controlador::modulo::Diario;
use controlador::pci::{Capacidades, Dma, Registros};
use controlador::{Con, Fallo};
use nvme::{Enlace, Nvme, Rarezas};

use crate::Grupo;

const VSCAP: usize = 0xa4;
const MAPA: usize = 0x800;
const CLASES: usize = 0x880;
const PASO_CLASE: usize = 0x80;
const PASO_REGISTROS: usize = 0x4000;
const MAXIMO: usize = 3;
const CLASE_NVME: u32 = 0x01_0802;

/// Cuántos NVMe esconde esta AHCI y cuáles son.
pub fn buscar(abar: &Registros) -> Vec<usize> {
    let mut hay = Vec::new();
    // La zona del remapeo pide un BAR 5 de 512 KiB o más.
    if abar.largo() < 0x8_0000 || abar.leer32(VSCAP) & 1 == 0 {
        return hay;
    }
    let mapa = u64::from(abar.leer32(MAPA)) | u64::from(abar.leer32(MAPA + 4)) << 32;
    for i in 0..MAXIMO {
        if mapa & 1 << i != 0 && abar.leer32(CLASES + i * PASO_CLASE) == CLASE_NVME {
            hay.push(i);
        }
    }
    hay
}

struct EnlaceRemapeado {
    /// La ventana va antes que el mapeo del que sale, para soltarse primero.
    ventana: Registros,
    _abar: Registros,
    aparato: Aparato,
    dma: Dma,
    indice: usize,
}

impl Enlace for EnlaceRemapeado {
    fn registros(&self) -> &Registros {
        &self.ventana
    }

    fn dma(&self, _bits: u32) -> Result<Dma, Fallo> {
        Ok(self.dma.clone())
    }

    // Comparten la línea de la AHCI, que atiende su dueño.
    fn pedir_vectores(&mut self, _quiere: u32, _sin_msi: bool) -> Result<u32, Fallo> {
        Ok(1)
    }

    fn aviso(&self) -> Aviso {
        Aviso::Sondeo
    }

    fn confirmar(&self, _n: u32) -> Result<(), Fallo> {
        Ok(())
    }

    fn bus_maestro(&self, habilitar: bool) -> Result<(), Fallo> {
        // Apagarlo dejaría sin DMA a la AHCI y a los otros.
        if habilitar { self.aparato.bus_maestro(true).con("AparatoBusMaestro") } else { Ok(()) }
    }

    fn esperar_quieto(&self) -> Result<(), Fallo> {
        Capacidades::de(&self.aparato).esperar_quieto(1_000_000)
    }

    fn despertar(&self) -> Result<(), Fallo> {
        Capacidades::de(&self.aparato).despertar().map(|_| ())
    }

    fn reiniciar(&mut self) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("reiniciar un NVMe remapeado: no tiene función PCI propia"))
    }

    fn velocidad(&self) -> u32 {
        0
    }

    fn describir(&self) -> String {
        format!("remapeado por RST en el lugar {}", self.indice)
    }
}

/// Abre los NVMe remapeados. `abrir_aparato` da otra manija a la AHCI y `dma` es
/// su dominio. Los que fallan quedan en las líneas devueltas.
pub fn abrir(
    mut aparato_nuevo: impl FnMut() -> Result<Aparato, Fallo>,
    dma: &Dma,
) -> Result<(Grupo, Vec<String>), Fallo> {
    let aparato = aparato_nuevo()?;
    let indices = buscar(&Registros::bar(&aparato, 5, 0x1000)?);
    let mut grupo = Grupo::nuevo(None);
    let mut fallos = Vec::new();
    for i in indices {
        let aparato = aparato_nuevo()?;
        let abar = Registros::bar(&aparato, 5, PASO_REGISTROS * (i + 2))?;
        // SEGURIDAD: la ventana vive en la misma estructura que su mapeo.
        let ventana = unsafe { abar.parte(PASO_REGISTROS * (i + 1), PASO_REGISTROS) };
        let enlace = EnlaceRemapeado { ventana, _abar: abar, aparato, dma: dma.clone(), indice: i };
        match Nvme::abrir(Box::new(enlace), Rarezas::de(0x8086, 0), Diario::nuevo("rst-nvme")) {
            Ok(n) => grupo.sumar(n, None),
            Err(f) => fallos.push(format!("NVMe remapeado {}: {}", i, f)),
        }
    }
    Ok((grupo, fallos))
}
