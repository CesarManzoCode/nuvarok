//! Lo que los guiones del VBIOS tocan de la placa: registros, puertos VGA, I²C,
//! AUX, PLL y señales GPIO.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::pci::mmio::Registros;
use pantalla::canal_aux;
use pantalla::ddc::{self, Ddc};

use crate::bios::dcb::Dcb;
use crate::bios::guiones::{self, Senas};
use crate::bios::pll;
use crate::bios::Bios;
use crate::bus::{self, CanalAux, I2c, ModoPad};
use crate::chip::Chip;

/// Los avisos que como mucho se guardan: un guion roto puede repetir el mismo
/// miles de veces.
const AVISOS: usize = 32;

pub struct Soporte<'a> {
    pub regs: &'a Registros,
    pub chip: &'a Chip,
    pub bios: &'a Bios,
    pub dcb: &'a Dcb,
    pub avisos: &'a mut Vec<String>,
}

impl Soporte<'_> {
    fn avisar(&mut self, texto: String) {
        if self.avisos.len() < AVISOS && !self.avisos.contains(&texto) {
            self.avisos.push(texto);
        }
    }

    /// El registro `r` en el BAR0, si cabe.
    fn registro(&mut self, r: u32) -> Option<usize> {
        let d = r as usize;
        if d % 4 != 0 || d.saturating_add(4) > self.regs.largo() {
            self.avisar(format!("guion del VBIOS: registro {r:#x} fuera del BAR0, se salta"));
            return None;
        }
        Some(d)
    }

    fn puerto_vga(&mut self, puerto: u16) -> Option<usize> {
        let d = 0x60_1000 + usize::from(puerto);
        (d < self.regs.largo()).then_some(d)
    }
}

impl guiones::Soporte for Soporte<'_> {
    fn leer(&mut self, registro: u32) -> u32 {
        self.registro(registro).map_or(0, |d| self.regs.leer32(d))
    }

    fn escribir(&mut self, registro: u32, valor: u32) {
        if let Some(d) = self.registro(registro) {
            self.regs.escribir32(d, valor);
        }
    }

    fn vga_leer(&mut self, _cabeza: u8, puerto: u16) -> u8 {
        self.puerto_vga(puerto).map_or(0, |d| self.regs.leer8(d))
    }

    fn vga_escribir(&mut self, _cabeza: u8, puerto: u16, valor: u8) {
        if let Some(d) = self.puerto_vga(puerto) {
            self.regs.escribir8(d, valor);
        }
    }

    fn i2c(&mut self, puerto: u8, direccion: u8, escribir: &[u8], leer: &mut [u8]) -> bool {
        let Some(p) = self.dcb.puerto(puerto) else { return false };
        let Some(bus) = p.i2c else { return false };
        bus::elegir_pad(self.regs, self.chip, &p, ModoPad::I2c);
        let mut i2c = I2c::nuevo(self.regs, bus);
        let ddc: &mut dyn Ddc = &mut i2c;
        ddc::hablar(ddc, direccion, escribir, leer).is_ok()
    }

    fn aux_leer(&mut self, puerto: u8, direccion: u32) -> Option<u8> {
        let p = self.dcb.puerto(puerto)?;
        let canal = p.aux?;
        bus::elegir_pad(self.regs, self.chip, &p, ModoPad::Aux);
        canal_aux::leer_uno(&mut CanalAux::nuevo(self.regs, self.chip, canal), direccion).ok()
    }

    fn aux_escribir(&mut self, puerto: u8, direccion: u32, valor: u8) -> bool {
        let Some(p) = self.dcb.puerto(puerto) else { return false };
        let Some(canal) = p.aux else { return false };
        bus::elegir_pad(self.regs, self.chip, &p, ModoPad::Aux);
        canal_aux::escribir(&mut CanalAux::nuevo(self.regs, self.chip, canal), direccion, &[valor]).is_ok()
    }

    fn pll(&mut self, cual: u32, khz: u32) -> Result<(), Fallo> {
        let tipo = match u8::try_from(cual) {
            Ok(t) => Some(t),
            Err(_) => pll::tipo_de_registro(self.bios, cual),
        };
        match tipo {
            Some(t) if (pll::VPLL0..pll::VPLL0 + 4).contains(&t) => {
                pll::programar_vpll(self.regs, self.bios, self.chip, t - pll::VPLL0, khz)
            }
            // Los demás PLL (memoria, motores) no se programan: el guion sigue.
            _ => {
                self.avisar(format!("guion del VBIOS: el PLL {cual:#x} a {khz} kHz no se programa"));
                Ok(())
            }
        }
    }

    fn gpio_reiniciar(&mut self, cuales: &dyn Fn(u8) -> bool) {
        for g in self.dcb.gpios.iter().filter(|g| g.funcion != crate::bios::dcb::funcion::SIN_USO && cuales(g.funcion)) {
            bus::gpio_reiniciar(self.regs, g);
        }
    }
}

/// Corre un guion, y anota su fallo con lo que se estaba haciendo.
pub fn correr(s: &mut Soporte<'_>, que: &str, donde: u16, senas: Senas) {
    let (bios, dcb) = (s.bios, s.dcb);
    if let Err(f) = guiones::correr(s, bios, dcb, donde, senas) {
        s.avisar(format!("guion del VBIOS ({que}): {}", f.texto));
    }
}
