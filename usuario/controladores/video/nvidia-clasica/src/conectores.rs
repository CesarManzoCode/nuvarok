//! Los conectores de la placa según la DCB: qué hay en cada uno, si tiene algo
//! enchufado, y cómo se habla con el monitor (I²C o AUX).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::video::TipoConector;
use controlador::pci::mmio::Registros;
use pantalla::canal_aux::{self, Aux, DdcPorAux};
use pantalla::ddc;

use crate::bios::Bios;
use crate::bios::dcb::{Dcb, Gpio, Puerto, Salida, TipoSalida};
use crate::bus::{self, CanalAux, I2c, ModoPad};
use crate::chip::Chip;
use crate::sor;

#[derive(Clone)]
pub struct Conector {
    /// El número con el que lo nombra el servicio (desde 1).
    pub id: u32,
    pub tipo: TipoConector,
    /// Las salidas de la DCB que llegan a él.
    pub salidas: Vec<Salida>,
    /// Por dónde se habla con su monitor.
    pub puerto: Option<Puerto>,
    /// La señal de «hay algo enchufado».
    pub hpd: Option<Gpio>,
    /// El valor de prueba de carga de sus DAC.
    pub carga: u32,
}

impl Conector {
    pub fn salida(&self, tipo: TipoSalida) -> Option<&Salida> {
        self.salidas.iter().find(|s| s.tipo == tipo)
    }

    pub fn panel(&self) -> bool {
        self.tipo.interno()
    }

    /// El canal AUX, preparado, si el conector tiene DisplayPort.
    pub fn aux<'a>(&self, regs: &'a Registros, chip: &Chip) -> Option<CanalAux<'a>> {
        self.salida(TipoSalida::Dp)?;
        let p = self.puerto?;
        let canal = p.aux?;
        bus::elegir_pad(regs, chip, &p, ModoPad::Aux);
        Some(CanalAux::nuevo(regs, chip, canal))
    }

    /// El bus I²C, preparado.
    pub fn i2c<'a>(&self, regs: &'a Registros, chip: &Chip) -> Option<I2c<'a>> {
        let p = self.puerto?;
        let bus_ = p.i2c?;
        bus::elegir_pad(regs, chip, &p, ModoPad::I2c);
        Some(I2c::nuevo(regs, bus_))
    }

    /// Si al otro lado hay un monitor DisplayPort (contesta sus registros).
    pub fn es_displayport(&self, regs: &Registros, chip: &Chip) -> bool {
        let Some(mut aux) = self.aux(regs, chip) else { return false };
        let aux: &mut dyn Aux = &mut aux;
        canal_aux::leer_uno(aux, 0).is_ok_and(|r| r != 0)
    }

    /// Si hay algo enchufado.
    pub fn conectado(&self, regs: &Registros, chip: &Chip) -> bool {
        if self.panel() {
            return true;
        }
        if let Some(g) = &self.hpd {
            if bus::gpio_activo(regs, g) {
                return true;
            }
            // Un adaptador a VGA no da la señal: en lo analógico se sigue.
            if self.salida(TipoSalida::Analogica).is_none() {
                return false;
            }
        }
        // Sin señal de conexión (VGA y algunas DVI): se pregunta.
        if self.es_displayport(regs, chip) {
            return true;
        }
        if let Some(mut i2c) = self.i2c(regs, chip) {
            let mut byte = [0u8; 1];
            if ddc::hablar(&mut i2c, 0x50, &[0], &mut byte).is_ok() {
                return true;
            }
        }
        // Sin EDID: por la carga del DAC.
        self.con_carga(regs)
    }

    /// Si el DAC del conector tiene carga. Un DAC que ya alimenta una cabeza se
    /// da por conectado: probarlo cortaría la imagen.
    pub fn con_carga(&self, regs: &Registros) -> bool {
        let Some(s) = self.salida(TipoSalida::Analogica).filter(|s| s.salidas_or != 0) else { return false };
        let dac = s.salidas_or.trailing_zeros() as u8;
        if regs.leer32(0x64_0180 + usize::from(dac) * 0x20) & 0x0f != 0 {
            return true;
        }
        sor::dac_carga(regs, dac, self.carga).unwrap_or(false)
    }

    /// El EDID del monitor, leído ahora.
    pub fn edid(&self, regs: &Registros, chip: &Chip) -> Result<Vec<u8>, Fallo> {
        if self.es_displayport(regs, chip)
            && let Some(mut aux) = self.aux(regs, chip)
        {
            return ddc::leer_edid(&mut DdcPorAux(&mut aux)).map_err(|f| f.en("EDID por AUX"));
        }
        match self.i2c(regs, chip) {
            Some(mut i2c) => ddc::leer_edid(&mut i2c).map_err(|f| f.en("EDID por I²C")),
            None => Err(Fallo::no_soportado(&format!("leer el monitor del conector {}: no tiene bus", self.id))),
        }
    }

    pub fn describir(&self) -> String {
        let salidas: Vec<String> = self
            .salidas
            .iter()
            .map(|s| format!("{:?} (cabezas {:#x}, OR {:#x}, enlaces {})", s.tipo, s.cabezas, s.salidas_or, s.enlaces))
            .collect();
        format!(
            "conector {}: {:?}, {}; HPD {}",
            self.id,
            self.tipo,
            salidas.join(" y "),
            self.hpd.map_or(String::from("no"), |g| format!("en la línea {}", g.linea))
        )
    }
}

fn tipo(codigo: u8, salidas: &[Salida]) -> TipoConector {
    let dp = salidas.iter().any(|s| s.tipo == TipoSalida::Dp);
    match codigo {
        0x00 => TipoConector::Vga,
        0x30 | 0x31 => TipoConector::Dvi,
        0x40 | 0x41 => TipoConector::Lvds,
        0x46 | 0x48 => TipoConector::DisplayPort,
        0x47 => TipoConector::Edp,
        0x61 | 0x63 => TipoConector::Hdmi,
        _ => match salidas.first().map(|s| s.tipo) {
            _ if dp => TipoConector::DisplayPort,
            Some(TipoSalida::Tmds) => TipoConector::Dvi,
            Some(TipoSalida::Lvds) => TipoConector::Lvds,
            Some(TipoSalida::Analogica) => TipoConector::Vga,
            _ => TipoConector::Otro,
        },
    }
}

/// El valor de prueba de carga de los DAC (tabla `loadval`, BIT `A`).
fn valor_de_carga(bios: &Bios) -> u32 {
    let leer = || {
        let a = bios.bit(b'A').filter(|a| a.largo == 3)?;
        let t = usize::from(bios.r16(a.datos));
        if t == 0 || [0, 1, 2, 3].map(|i| bios.r8(t + i)) != [0x10, 4, 4, 2] {
            return None;
        }
        Some(bios.r32(t + 4) & 0x3ff)
    };
    leer().filter(|&v| v != 0).unwrap_or(340)
}

/// Los conectores, en el orden de la tabla. Las salidas con codificador fuera
/// del chip no se manejan y se anotan en `avisos`.
pub fn leer(dcb: &Dcb, bios: &Bios, avisos: &mut Vec<String>) -> Vec<Conector> {
    let carga = valor_de_carga(bios);
    let mut indices: Vec<u8> = Vec::new();
    let mut usables: Vec<&Salida> = Vec::new();
    for s in &dcb.salidas {
        let manejable = matches!(s.tipo, TipoSalida::Tmds | TipoSalida::Lvds | TipoSalida::Dp | TipoSalida::Analogica);
        if !manejable || s.externa {
            avisos.push(if s.externa {
                // Van por PIOR: no hay fuente pública de la energía y el reloj
                // del PIOR en estos chips ni de cómo se programa el codificador.
                format!("salida {} ({:?}) con codificador externo {:#04x}: sin manejar", s.indice, s.tipo, s.externo)
            } else {
                format!("salida {} ({:?}) sin manejar", s.indice, s.tipo)
            });
            continue;
        }
        usables.push(s);
        if !indices.contains(&s.conector) {
            indices.push(s.conector);
        }
    }
    indices.sort_unstable();
    indices
        .iter()
        .enumerate()
        .map(|(n, &indice)| {
            let salidas: Vec<Salida> = usables.iter().filter(|s| s.conector == indice).map(|s| **s).collect();
            let c = dcb.conector(indice);
            let puerto = salidas.iter().find_map(|s| dcb.puerto(s.puerto));
            let hpd = c.and_then(|c| c.funcion_hpd).and_then(|f| dcb.gpio(f)).copied();
            Conector { id: n as u32 + 1, tipo: tipo(c.map_or(0xff, |c| c.tipo), &salidas), salidas, puerto, hpd, carga }
        })
        .collect()
}
