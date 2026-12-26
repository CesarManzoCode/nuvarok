//! Los BAR del aparato y el acceso a un registro por (BAR, desplazamiento).

use alloc::format;

use controlador::Fallo;
use controlador::pci::mmio::Registros;
use nv::Aparato;

use biblioteca as nv;

use crate::chips::{Chip, Reg};

pub struct Barras {
    mapas: [Option<Registros>; 6],
}

impl Barras {
    /// Mapea todos los BAR que el chip usa.
    pub fn nuevas(aparato: &Aparato, chip: &Chip) -> Result<Barras, Fallo> {
        let mut mapas: [Option<Registros>; 6] = [None, None, None, None, None, None];
        let p = &chip.psp;
        let s = &chip.smu;
        let regs = [
            p.entradas[0], p.entradas[1], p.entradas[2], p.entradas[3], p.timbre, p.estado, p.respuesta, p.modo_espera,
            s.orden, s.argumento, s.timbre, s.respuesta, s.salida,
        ];
        for numero in (0..6u32).filter(|n| regs.iter().any(|r| r.bar == *n) || *n == chip.bar_buzon || *n == chip.bar_sram) {
            let minimo = regs.iter().filter(|r| r.bar == numero).map(|r| r.en + 4).max().unwrap_or(4);
            mapas[numero as usize] = Some(Registros::bar(aparato, numero, minimo)?);
        }
        if let Some(sram) = &mapas[chip.bar_sram as usize]
            && sram.largo() < chip.vivo + 4
        {
            return Err(Fallo::protocolo(format!("el SRAM mide {:#x} bytes y la señal de vida está en {:#x}", sram.largo(), chip.vivo)));
        }
        Ok(Barras { mapas })
    }

    pub fn bar(&self, numero: u32) -> Result<&Registros, Fallo> {
        self.mapas
            .get(numero as usize)
            .and_then(Option::as_ref)
            .ok_or_else(|| Fallo::protocolo(format!("el BAR {} no está mapeado", numero)))
    }

    /// Los BAR de `nuevas` alcanzan a todo registro del chip.
    pub fn leer(&self, r: Reg) -> u32 {
        self.mapas.get(r.bar as usize).and_then(Option::as_ref).map_or(u32::MAX, |b| b.leer32(r.en))
    }

    pub fn escribir(&self, r: Reg, v: u32) {
        if let Some(b) = self.mapas.get(r.bar as usize).and_then(Option::as_ref) {
            b.escribir32(r.en, v);
        }
    }
}
