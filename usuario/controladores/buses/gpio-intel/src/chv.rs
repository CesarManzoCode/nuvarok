//! Cherry Trail / Braswell: cuatro aparatos ACPI (`_UID` 1 a 4). Los pads van en
//! familias de 15 y la interrupción se reparte en 8 o 16 líneas compartidas.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use comun_buses::gpio::Pines;
use controlador::buses::acpi::AparatoAcpi;
use controlador::buses::gpio::{Disparo, Tiro};
use controlador::pci::Registros;
use controlador::{Causa, Fallo};

/// Tramos de líneas (primera, última) de cada comunidad.
const SUROESTE: &[(u32, u32)] = &[(0, 7), (15, 22), (30, 37), (45, 52), (60, 67), (75, 82), (90, 97)];
const NORTE: &[(u32, u32)] = &[(0, 8), (15, 27), (30, 41), (45, 56), (60, 72)];
const ESTE: &[(u32, u32)] = &[(0, 11), (15, 26)];
const SURESTE: &[(u32, u32)] = &[(0, 7), (15, 26), (30, 35), (45, 52), (60, 69), (75, 85)];

const ESTADO: usize = 0x300;
const MASCARA: usize = 0x380;
const PADS: usize = 0x4400;

const CTRL0: usize = 0;
const CTRL1: usize = 4;
const LINEA_IRQ: u32 = 0xf << 28;
const TIRO_ARRIBA: u32 = 1 << 23;
const TIRO: u32 = 7 << 20;
const TIRO_20K: u32 = 1 << 20;
const MODO: u32 = 0xf << 16;
const EN_GPIO: u32 = 1 << 15;
const DIRECCION: u32 = 7 << 8;
const DIR_SALIDA: u32 = 1 << 8;
const DIR_ENTRADA: u32 = 2 << 8;
const SALIDA: u32 = 1 << 1;
const ENTRADA: u32 = 1;
const BLOQUEADO: u32 = 1 << 31;
const INVERSION: u32 = 0xf << 4;
const ENTRADA_INVERTIDA: u32 = 1 << 6;
const DISPARO: u32 = 7;

pub struct CherryTrail {
    regs: Registros,
    tramos: &'static [(u32, u32)],
    nombre: &'static str,
    interrupciones: u32,
    /// Qué línea usa cada una de las 16 líneas de interrupción.
    lineas_irq: [Option<u32>; 16],
}

impl CherryTrail {
    pub fn iniciar(acpi: &dyn AparatoAcpi) -> Result<CherryTrail, Fallo> {
        let uid = acpi.uid();
        let (nombre, tramos, interrupciones) = match uid.as_str() {
            "1" => ("suroeste", SUROESTE, 8),
            "2" => ("norte", NORTE, 8),
            "3" => ("este", ESTE, 16),
            "4" => ("sureste", SURESTE, 16),
            _ => return Err(Fallo::nuevo(Causa::NoSoportado, format!("GPIO de Cherry Trail con _UID «{}»", uid))),
        };
        let regs = comun_buses::acpi::registros(acpi, 0, PADS + 0x400 * 7)?;
        Ok(CherryTrail { regs, tramos, nombre, interrupciones, lineas_irq: [None; 16] })
    }

    fn en(&self, linea: u32, reg: usize) -> Result<usize, Fallo> {
        if !self.tramos.iter().any(|(a, b)| (*a..=*b).contains(&linea)) {
            return Err(Fallo::nuevo(Causa::Argumento, format!("no hay una línea {}", linea)));
        }
        Ok(PADS + 0x400 * (linea / 15) as usize + 8 * (linea % 15) as usize + reg)
    }

    fn leer_reg(&self, linea: u32, reg: usize) -> Result<u32, Fallo> {
        let v = self.regs.leer32(self.en(linea, reg)?);
        if v == u32::MAX {
            return Err(Fallo::ausente("el registro del pad"));
        }
        Ok(v)
    }

    fn cambiar(&mut self, linea: u32, reg: usize, quitar: u32, poner: u32) -> Result<(), Fallo> {
        let v = self.leer_reg(linea, reg)?;
        self.regs.escribir32(self.en(linea, reg)?, v & !quitar | poner);
        Ok(())
    }

    fn a_gpio(&mut self, linea: u32) -> Result<(), Fallo> {
        if self.leer_reg(linea, CTRL1)? & BLOQUEADO == 0 {
            self.cambiar(linea, CTRL0, MODO, EN_GPIO)?;
        } else if self.leer_reg(linea, CTRL0)? & EN_GPIO == 0 {
            return Err(Fallo::nuevo(Causa::Rechazado, "el firmware la bloqueó en su función propia"));
        }
        Ok(())
    }

    fn linea_irq(&self, linea: u32) -> Option<u32> {
        self.leer_reg(linea, CTRL0).ok().map(|v| (v & LINEA_IRQ) >> 28)
    }
}

impl Pines for CherryTrail {
    fn cantidad(&self) -> u32 {
        self.tramos.last().map_or(0, |(_, b)| b + 1)
    }

    fn disponible(&self, linea: u32) -> Result<(), Fallo> {
        self.leer_reg(linea, CTRL0).map(|_| ())
    }

    fn leer(&self, linea: u32) -> Result<bool, Fallo> {
        let v = self.leer_reg(linea, CTRL0)?;
        let salida = v & DIRECCION == DIR_SALIDA;
        Ok(v & if salida { SALIDA } else { ENTRADA } != 0)
    }

    fn escribir(&mut self, linea: u32, alto: bool) -> Result<(), Fallo> {
        self.a_gpio(linea)?;
        self.cambiar(linea, CTRL0, DIRECCION | SALIDA, DIR_SALIDA | if alto { SALIDA } else { 0 })
    }

    fn entrada(&mut self, linea: u32, tiro: Tiro) -> Result<(), Fallo> {
        self.a_gpio(linea)?;
        self.cambiar(linea, CTRL0, DIRECCION, DIR_ENTRADA)?;
        let tiro = match tiro {
            Tiro::Igual => return Ok(()),
            Tiro::Ninguno => 0,
            Tiro::Arriba => TIRO_20K | TIRO_ARRIBA,
            Tiro::Abajo => TIRO_20K,
        };
        self.cambiar(linea, CTRL0, TIRO | TIRO_ARRIBA, tiro)
    }

    fn rebote(&mut self, _linea: u32, _us: u32) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("el filtro de rebotes en Cherry Trail"))
    }

    fn armar(&mut self, linea: u32, disparo: Disparo) -> Result<(), Fallo> {
        // La línea de interrupción la eligió el firmware.
        let irq = self.linea_irq(linea).ok_or_else(|| Fallo::nuevo(Causa::Argumento, "no hay esa línea"))?;
        if irq >= self.interrupciones || self.lineas_irq.get(irq as usize).copied().flatten().is_some_and(|l| l != linea) {
            return Err(Fallo::nuevo(Causa::Lleno, format!("la línea de interrupción {} ya es de otro pad", irq)));
        }
        if self.leer_reg(linea, CTRL1)? & BLOQUEADO == 0 {
            self.entrada(linea, Tiro::Igual)?;
            let (modo, invertir) = match disparo {
                Disparo::FlancoBajada => (1, 0),
                Disparo::FlancoSubida => (2, 0),
                Disparo::AmbosFlancos => (3, 0),
                Disparo::NivelAlto => (4, 0),
                Disparo::NivelBajo => (4, ENTRADA_INVERTIDA),
            };
            self.cambiar(linea, CTRL1, DISPARO | INVERSION, modo | invertir)?;
        }
        if let Some(l) = self.lineas_irq.get_mut(irq as usize) {
            *l = Some(linea);
        }
        self.reconocer(linea);
        self.habilitar(linea, true);
        Ok(())
    }

    fn desarmar(&mut self, linea: u32) {
        self.habilitar(linea, false);
        self.reconocer(linea);
        for l in &mut self.lineas_irq {
            if *l == Some(linea) {
                *l = None;
            }
        }
    }

    fn habilitar(&mut self, linea: u32, si: bool) {
        if let Some(irq) = self.linea_irq(linea) {
            self.regs.cambiar32(MASCARA, 1 << irq, if si { 1 << irq } else { 0 });
        }
    }

    fn reconocer(&mut self, linea: u32) {
        if let Some(irq) = self.linea_irq(linea) {
            self.regs.escribir32(ESTADO, 1 << irq);
        }
    }

    fn pendientes(&mut self, salida: &mut Vec<u32>) {
        let mut estado = self.regs.leer32(ESTADO) & self.regs.leer32(MASCARA);
        while estado != 0 {
            let irq = estado.trailing_zeros();
            estado &= estado - 1;
            match self.lineas_irq.get(irq as usize).copied().flatten() {
                Some(linea) => salida.push(linea),
                None => {
                    self.regs.cambiar32(MASCARA, 1 << irq, 0);
                    self.regs.escribir32(ESTADO, 1 << irq);
                }
            }
        }
    }

    fn guardar(&self, linea: u32) -> [u32; 4] {
        [self.leer_reg(linea, CTRL0).unwrap_or(u32::MAX), self.leer_reg(linea, CTRL1).unwrap_or(u32::MAX), 0, 0]
    }

    fn restaurar(&mut self, linea: u32, guardado: [u32; 4]) {
        let [c0, c1, ..] = guardado;
        if c1 != u32::MAX && c1 & BLOQUEADO == 0 {
            let _ = self.cambiar(linea, CTRL1, DISPARO | INVERSION, c1 & (DISPARO | INVERSION));
        }
        if c0 != u32::MAX {
            let _ = self.cambiar(linea, CTRL0, !ENTRADA, c0 & !ENTRADA);
        }
    }

    fn describir(&self) -> String {
        format!("Intel Cherry Trail {}: líneas hasta {}", self.nombre, self.cantidad())
    }
}
