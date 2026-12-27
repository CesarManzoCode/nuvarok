//! NVIDIA nForce (MCP04 a MCP61 y los CK804): dos canales heredados en modo
//! nativo, con los registros SCR en el BAR 5. Se manejan sin ADMA ni SWNCQ.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use controlador::buses::acpi::PuertosEs;
use controlador::familias::almacenamiento::{FalloOrden, RegistrosAta, Sentido};
use controlador::pci::{Capacidades, Dma, Registros};
use controlador::{Con, Fallo};
use disco_ata::sata::{self, Scr};
use disco_ata::sff::{Puertos, Sff};
use disco_ata::{Chip, Clase, Final, Tarea};

/// Los SCR, por memoria o por puertos según el chip.
enum Acceso {
    Memoria(Registros),
    Puertos(Box<dyn PuertosEs>),
}

struct ScrNv<'a>(&'a Acceso, u16);

impl ScrNv<'_> {
    fn leer(&self, d: u16) -> u32 {
        match self.0 {
            Acceso::Memoria(r) => r.leer32(usize::from(self.1 + d)),
            Acceso::Puertos(p) => p.leer32(self.1 + d).unwrap_or(0),
        }
    }
    fn escribir(&self, d: u16, v: u32) {
        match self.0 {
            Acceso::Memoria(r) => r.escribir32(usize::from(self.1 + d), v),
            Acceso::Puertos(p) => {
                // El largo del BAR se comprobó al abrirlo.
                let _ = p.escribir32(self.1 + d, v);
            }
        }
    }
}

impl Scr for ScrNv<'_> {
    fn estado(&self) -> u32 {
        self.leer(0)
    }
    fn control(&self, valor: u32) {
        self.escribir(8, valor);
    }
    fn borrar_errores(&self) {
        self.escribir(4, 0xffff_ffff);
    }
}

/// Los SCR de cada canal están a 0x40 uno del otro.
fn base_scr(puerto: usize) -> u16 {
    (puerto & 1) as u16 * 0x40
}

pub struct Nforce {
    aparato: Aparato,
    canales: Vec<Sff<Puertos>>,
    scr: Acceso,
    habia: [bool; 2],
    id: u16,
    /// CK804 y posteriores: hay que abrir el espacio SATA en 0x50.
    espacio: bool,
}

impl Nforce {
    pub fn nuevo(aparato: Aparato, id: u16) -> Result<Nforce, Fallo> {
        // nForce2 y 3 no tienen ese bit.
        let espacio = !matches!(id, 0x008e | 0x00e3 | 0x00ee);
        if espacio {
            abrir_espacio(&aparato)?;
        }
        let scr = match Registros::bar(&aparato, 5, 0x80) {
            Ok(r) => Acceso::Memoria(r),
            Err(_) => Acceso::Puertos(comun_buses::puertos::de_bar(&aparato, 5, 0x50)?),
        };
        let dma = Dma::nuevo(&aparato, 32)?;
        let mut canales = Vec::new();
        for c in 0..2u32 {
            let p = Puertos {
                ordenes: comun_buses::puertos::de_bar(&aparato, 2 * c, 8)?,
                control: comun_buses::puertos::de_bar(&aparato, 2 * c + 1, 4)?,
                desfase_control: 2,
                motor: Some(comun_buses::puertos::de_bar(&aparato, 4, 16)?),
                desfase_motor: 8 * c as u16,
            };
            canales.push(Sff::nuevo(p, Some(&dma))?);
        }
        aparato.bus_maestro(true).con("AparatoBusMaestro")?;
        Ok(Nforce { aparato, canales, scr, habia: [false; 2], id, espacio })
    }

    fn canal(&self, puerto: usize) -> Result<&Sff<Puertos>, FalloOrden> {
        self.canales.get(puerto).ok_or_else(|| FalloOrden::from(Fallo::ausente("el puerto")))
    }
}

fn abrir_espacio(aparato: &Aparato) -> Result<(), Fallo> {
    let c = Capacidades::de(aparato);
    let v = c.leer8(0x50)?;
    c.escribir8(0x50, v | 0x04)
}

impl Chip for Nforce {
    fn puertos(&self) -> usize {
        self.canales.len()
    }

    fn detectar(&mut self, puerto: usize) -> Result<Clase, Fallo> {
        let Some(c) = self.canales.get(puerto) else { return Ok(Clase::Nada) };
        let hay = sata::reiniciar(&ScrNv(&self.scr, base_scr(puerto)));
        let clase = if hay { c.detectar(false)? } else { Clase::Nada };
        if let Some(h) = self.habia.get_mut(puerto) {
            *h = hay;
        }
        Ok(clase)
    }

    fn orden(&mut self, puerto: usize, tarea: &Tarea, datos: &mut [u8]) -> Result<RegistrosAta, FalloOrden> {
        self.canal(puerto)?.orden(false, tarea, datos)
    }

    fn paquete(&mut self, puerto: usize, cdb: &[u8], sentido: Sentido, datos: &mut [u8], dma: bool, plazo_ms: u32) -> Result<Final, FalloOrden> {
        self.canal(puerto)?.paquete(false, cdb, sentido, datos, dma, plazo_ms)
    }

    fn preparar(&mut self, puerto: usize, identificacion: &[u8], _clase: Clase) -> Vec<String> {
        let mut notas = Vec::new();
        let Some(c) = self.canales.get(puerto) else { return notas };
        for codigo in sata::modos(identificacion, 6) {
            if let Err(f) = c.orden(false, &sata::tarea_modo(codigo), &mut []) {
                notas.push(format!("modo {:#04x} no aceptado: {}", codigo, f));
            }
        }
        notas
    }

    fn usa_dma(&self, puerto: usize) -> bool {
        self.canales.get(puerto).is_some_and(|c| c.hay_dma())
    }

    fn cambios(&mut self) -> Vec<usize> {
        (0..self.canales.len().min(2)).filter(|&i| sata::presente(&ScrNv(&self.scr, base_scr(i))) != self.habia[i]).collect()
    }

    fn enchufable(&self, _puerto: usize) -> bool {
        true
    }

    fn velocidad(&self, puerto: usize) -> u32 {
        sata::velocidad(ScrNv(&self.scr, base_scr(puerto)).estado())
    }

    fn ausente(&self) -> bool {
        Capacidades::de(&self.aparato).leer16(0).is_ok_and(|v| v == 0xffff)
    }

    fn describir(&self) -> String {
        format!("SATA de nForce {:04x}", self.id)
    }

    fn reanudar(&mut self) -> Result<bool, Fallo> {
        self.aparato.bus_maestro(true).con("AparatoBusMaestro")?;
        if self.espacio {
            abrir_espacio(&self.aparato)?;
        }
        Ok(true)
    }
}
