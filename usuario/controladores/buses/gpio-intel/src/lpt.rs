//! Lynx Point y Wildcat Point LP (Haswell y Broadwell): 95 líneas en puertos de
//! E/S, con registros de un bit por línea y dos registros propios de cada una.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use comun_buses::gpio::Pines;
use controlador::buses::acpi::{AparatoAcpi, PuertosEs};
use controlador::buses::gpio::{Disparo, Tiro};
use controlador::{Causa, Fallo};

const LINEAS: u32 = 95;
const DEL_SISTEMA: u16 = 0x00;
const HACIA_IOXAPIC: u16 = 0x10;
const ESTADO: u16 = 0x80;
const HABILITAR: u16 = 0x90;
const CONFIG1: u16 = 0x100;
const CONFIG2: u16 = 0x104;

const SALIDA: u32 = 1 << 31;
const ENTRADA: u32 = 1 << 30;
const DE_NIVEL: u32 = 1 << 4;
const INVERTIDA: u32 = 1 << 3;
const ES_ENTRADA: u32 = 1 << 2;
const USO: u32 = 3;
const USO_GPIO: u32 = 1;
const TIRO: u32 = 3;
const TIRO_ABAJO: u32 = 1;
const TIRO_ARRIBA: u32 = 2;
const SIN_ENTRADA: u32 = 1 << 2;

pub struct LynxPoint {
    puertos: Box<dyn PuertosEs>,
}

impl LynxPoint {
    pub fn iniciar(acpi: &dyn AparatoAcpi) -> Result<LynxPoint, Fallo> {
        let puertos = comun_buses::acpi::puertos(acpi, 0)?;
        if puertos.largo() < CONFIG2 + 8 * (LINEAS as u16) {
            return Err(Fallo::protocolo(format!("el rango de puertos mide {:#x}", puertos.largo())));
        }
        Ok(LynxPoint { puertos })
    }

    fn comprobar(linea: u32) -> Result<(), Fallo> {
        if linea >= LINEAS {
            return Err(Fallo::nuevo(Causa::Argumento, format!("no hay una línea {}", linea)));
        }
        Ok(())
    }

    fn mapa(&self, base: u16, linea: u32) -> Result<u32, Fallo> {
        LynxPoint::comprobar(linea)?;
        self.puertos.leer32(base + (linea / 32 * 4) as u16)
    }

    fn config(&self, base: u16, linea: u32) -> Result<u32, Fallo> {
        LynxPoint::comprobar(linea)?;
        self.puertos.leer32(base + (linea * 8) as u16)
    }

    fn cambiar(&mut self, base: u16, linea: u32, quitar: u32, poner: u32) -> Result<(), Fallo> {
        let v = self.config(base, linea)?;
        self.puertos.escribir32(base + (linea * 8) as u16, v & !quitar | poner)
    }

    /// Solo unas líneas pueden ir al IOxAPIC, cada una con su bit.
    fn en_ioxapic(&self, linea: u32) -> bool {
        let bit = match linea {
            8..=10 => linea - 8,
            13..=14 => linea - 10,
            45..=55 => linea - 40,
            _ => return false,
        };
        self.puertos.leer32(HACIA_IOXAPIC).is_ok_and(|v| v & (1 << bit) != 0)
    }
}

impl Pines for LynxPoint {
    fn cantidad(&self) -> u32 {
        LINEAS
    }

    fn disponible(&self, linea: u32) -> Result<(), Fallo> {
        if self.mapa(DEL_SISTEMA, linea)? & (1 << (linea % 32)) == 0 {
            return Err(Fallo::nuevo(Causa::Rechazado, format!("la línea {} está reservada para el ACPI", linea)));
        }
        Ok(())
    }

    fn leer(&self, linea: u32) -> Result<bool, Fallo> {
        let v = self.config(CONFIG1, linea)?;
        Ok(v & if v & ES_ENTRADA != 0 { ENTRADA } else { SALIDA } != 0)
    }

    fn escribir(&mut self, linea: u32, alto: bool) -> Result<(), Fallo> {
        if self.en_ioxapic(linea) {
            return Err(Fallo::nuevo(Causa::Rechazado, "el firmware la dirige al IOxAPIC"));
        }
        self.cambiar(CONFIG1, linea, SALIDA, if alto { SALIDA } else { 0 })?;
        self.cambiar(CONFIG1, linea, USO | ES_ENTRADA, USO_GPIO)
    }

    fn entrada(&mut self, linea: u32, tiro: Tiro) -> Result<(), Fallo> {
        self.cambiar(CONFIG1, linea, USO, USO_GPIO | ES_ENTRADA)?;
        self.cambiar(CONFIG2, linea, SIN_ENTRADA, 0)?;
        let tiro = match tiro {
            Tiro::Igual => return Ok(()),
            Tiro::Ninguno => 0,
            Tiro::Arriba => TIRO_ARRIBA,
            Tiro::Abajo => TIRO_ABAJO,
        };
        self.cambiar(CONFIG2, linea, TIRO, tiro)
    }

    fn rebote(&mut self, _linea: u32, _us: u32) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("el filtro de rebotes en Lynx Point"))
    }

    fn armar(&mut self, linea: u32, disparo: Disparo) -> Result<(), Fallo> {
        if self.en_ioxapic(linea) {
            return Err(Fallo::nuevo(Causa::Rechazado, "el firmware la dirige al IOxAPIC"));
        }
        let modo = match disparo {
            Disparo::FlancoSubida => 0,
            Disparo::FlancoBajada => INVERTIDA,
            Disparo::NivelAlto => DE_NIVEL,
            Disparo::NivelBajo => DE_NIVEL | INVERTIDA,
            Disparo::AmbosFlancos => return Err(Fallo::no_soportado("interrumpir en los dos flancos en Lynx Point")),
        };
        self.entrada(linea, Tiro::Igual)?;
        self.cambiar(CONFIG1, linea, DE_NIVEL | INVERTIDA, modo)?;
        self.reconocer(linea);
        self.habilitar(linea, true);
        Ok(())
    }

    fn desarmar(&mut self, linea: u32) {
        self.habilitar(linea, false);
        self.reconocer(linea);
    }

    fn habilitar(&mut self, linea: u32, si: bool) {
        if let Ok(v) = self.mapa(HABILITAR, linea) {
            let bit = 1 << (linea % 32);
            let _ = self.puertos.escribir32(HABILITAR + (linea / 32 * 4) as u16, if si { v | bit } else { v & !bit });
        }
    }

    fn reconocer(&mut self, linea: u32) {
        if linea < LINEAS {
            let _ = self.puertos.escribir32(ESTADO + (linea / 32 * 4) as u16, 1 << (linea % 32));
        }
    }

    fn pendientes(&mut self, salida: &mut Vec<u32>) {
        for base in [0u32, 32, 64] {
            let estado = self.mapa(ESTADO, base).unwrap_or(0);
            let mut vivos = estado & self.mapa(HABILITAR, base).unwrap_or(0);
            while vivos != 0 {
                salida.push(base + vivos.trailing_zeros());
                vivos &= vivos - 1;
            }
        }
    }

    fn guardar(&self, linea: u32) -> [u32; 4] {
        [self.config(CONFIG1, linea).unwrap_or(u32::MAX), self.config(CONFIG2, linea).unwrap_or(u32::MAX), 0, 0]
    }

    fn restaurar(&mut self, linea: u32, guardado: [u32; 4]) {
        let [c1, c2, ..] = guardado;
        if c2 != u32::MAX {
            let _ = self.cambiar(CONFIG2, linea, TIRO | SIN_ENTRADA, c2 & (TIRO | SIN_ENTRADA));
        }
        if c1 != u32::MAX {
            let _ = self.cambiar(CONFIG1, linea, !ENTRADA, c1 & !ENTRADA);
        }
    }

    fn describir(&self) -> String {
        format!("Intel Lynx Point LP: {} líneas en puertos de E/S", LINEAS)
    }
}
