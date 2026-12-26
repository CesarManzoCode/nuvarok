//! Bay Trail: tres aparatos ACPI (`_UID` 1 SCORE, 2 NCORE, 3 SUS), con 16 bytes
//! de registros por `pad` en un orden propio de cada uno.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use comun_buses::gpio::Pines;
use controlador::buses::acpi::AparatoAcpi;
use controlador::buses::gpio::{Disparo, Tiro};
use controlador::pci::Registros;
use controlador::{Causa, Fallo};

/// Número de `pad` de cada línea.
const SCORE: [u8; 102] = [
    85, 89, 93, 96, 99, 102, 98, 101, 34, 37, 36, 38, 39, 35, 40, 84, 62, 61, 64, 59, 54, 56, 60, 55, 63, 57, 51, 50, 53, 47,
    52, 49, 48, 43, 46, 41, 45, 42, 58, 44, 95, 105, 70, 68, 67, 66, 69, 71, 65, 72, 86, 90, 88, 92, 103, 77, 79, 83, 78, 81,
    80, 82, 13, 12, 15, 14, 17, 18, 19, 16, 2, 1, 0, 4, 6, 7, 9, 8, 33, 32, 31, 30, 29, 27, 25, 28, 26, 23, 21, 20, 24, 22, 5,
    3, 10, 11, 106, 87, 91, 104, 97, 100,
];
const NCORE: [u8; 28] = [
    19, 18, 17, 20, 21, 22, 24, 25, 23, 16, 14, 15, 12, 26, 27, 1, 4, 8, 11, 0, 3, 6, 10, 13, 2, 5, 9, 7,
];
const SUS: [u8; 44] = [
    29, 33, 30, 31, 32, 34, 36, 35, 38, 37, 18, 7, 11, 20, 17, 1, 8, 10, 19, 12, 0, 2, 23, 39, 28, 27, 22, 21, 24, 25, 26, 51,
    56, 54, 49, 55, 48, 57, 50, 58, 52, 53, 59, 40,
];

const CONF0: usize = 0x0;
const VALOR: usize = 0x8;
const ESTADO_IRQ: usize = 0x800;

const IRQ_DIRECTA: u32 = 1 << 27;
const DISPARO: u32 = 7 << 24;
const FLANCO_BAJADA: u32 = 1 << 26;
const FLANCO_SUBIDA: u32 = 1 << 25;
const DE_NIVEL: u32 = 1 << 24;
const FILTRO_RUIDO: u32 = 1 << 19 | 1 << 17 | 1 << 16;
const FUERZA: u32 = 3 << 9;
const FUERZA_20K: u32 = 2 << 9;
const TIRO: u32 = 3 << 7;
const TIRO_ABAJO: u32 = 1 << 8;
const TIRO_ARRIBA: u32 = 1 << 7;
const MODO: u32 = 7;
/// Los dos se activan en 0.
const ENTRADA_APAGADA: u32 = 1 << 2;
const SALIDA_APAGADA: u32 = 1 << 1;
const NIVEL: u32 = 1;

pub struct BayTrail {
    regs: Registros,
    mapa: &'static [u8],
    nombre: &'static str,
    /// El disparo de las líneas cerradas, para reponerlo.
    cerrados: [u32; 102],
}

impl BayTrail {
    pub fn iniciar(acpi: &dyn AparatoAcpi) -> Result<BayTrail, Fallo> {
        let uid = acpi.uid();
        let (nombre, mapa): (_, &'static [u8]) = match uid.as_str() {
            "1" => ("SCORE", &SCORE),
            "2" => ("NCORE", &NCORE),
            "3" => ("SUS", &SUS),
            _ => return Err(Fallo::nuevo(Causa::NoSoportado, format!("GPIO de Bay Trail con _UID «{}»", uid))),
        };
        let regs = comun_buses::acpi::registros(acpi, 0, ESTADO_IRQ + 16)?;
        Ok(BayTrail { regs, mapa, nombre, cerrados: [0; 102] })
    }

    fn en(&self, linea: u32, reg: usize) -> Result<usize, Fallo> {
        let pad = self.mapa.get(linea as usize).ok_or_else(|| Fallo::nuevo(Causa::Argumento, format!("no hay una línea {}", linea)))?;
        Ok(usize::from(*pad) * 16 + reg)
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

    /// El modo GPIO es el 0 salvo en SCORE 92 y 93 y en SUS 11 a 21, que es el 1.
    fn a_gpio(&mut self, linea: u32) -> Result<(), Fallo> {
        let modo = match (self.nombre, linea) {
            ("SCORE", 92..=93) | ("SUS", 11..=21) => 1,
            _ => 0,
        };
        if self.leer_reg(linea, CONF0)? & MODO != modo {
            self.cambiar(linea, CONF0, MODO, modo)?;
        }
        Ok(())
    }
}

impl Pines for BayTrail {
    fn cantidad(&self) -> u32 {
        self.mapa.len() as u32
    }

    fn disponible(&self, linea: u32) -> Result<(), Fallo> {
        self.leer_reg(linea, CONF0).map(|_| ())
    }

    fn leer(&self, linea: u32) -> Result<bool, Fallo> {
        Ok(self.leer_reg(linea, VALOR)? & NIVEL != 0)
    }

    fn escribir(&mut self, linea: u32, alto: bool) -> Result<(), Fallo> {
        if self.leer_reg(linea, CONF0)? & IRQ_DIRECTA != 0 {
            return Err(Fallo::nuevo(Causa::Rechazado, "el firmware la dirige al IOxAPIC: no se maneja como salida"));
        }
        self.a_gpio(linea)?;
        self.cambiar(linea, VALOR, NIVEL | SALIDA_APAGADA, ENTRADA_APAGADA | u32::from(alto))
    }

    fn entrada(&mut self, linea: u32, tiro: Tiro) -> Result<(), Fallo> {
        self.a_gpio(linea)?;
        self.cambiar(linea, VALOR, ENTRADA_APAGADA, SALIDA_APAGADA)?;
        let tiro = match tiro {
            Tiro::Igual => return Ok(()),
            Tiro::Ninguno => 0,
            Tiro::Arriba => TIRO_ARRIBA | FUERZA_20K,
            Tiro::Abajo => TIRO_ABAJO | FUERZA_20K,
        };
        self.cambiar(linea, CONF0, TIRO | FUERZA, tiro)
    }

    fn rebote(&mut self, _linea: u32, _us: u32) -> Result<(), Fallo> {
        Err(Fallo::no_soportado("el filtro de rebotes en Bay Trail"))
    }

    fn armar(&mut self, linea: u32, disparo: Disparo) -> Result<(), Fallo> {
        if self.leer_reg(linea, CONF0)? & IRQ_DIRECTA != 0 {
            return Err(Fallo::nuevo(Causa::Rechazado, "el firmware la dirige al IOxAPIC"));
        }
        self.entrada(linea, Tiro::Igual)?;
        let bits = match disparo {
            Disparo::FlancoSubida => FLANCO_SUBIDA,
            Disparo::FlancoBajada => FLANCO_BAJADA,
            Disparo::AmbosFlancos => FLANCO_SUBIDA | FLANCO_BAJADA,
            // En nivel los bits de flanco dicen cuál es el activo.
            Disparo::NivelAlto => DE_NIVEL | FLANCO_SUBIDA,
            Disparo::NivelBajo => DE_NIVEL | FLANCO_BAJADA,
        };
        self.cambiar(linea, CONF0, DISPARO, bits | FILTRO_RUIDO)?;
        self.reconocer(linea);
        Ok(())
    }

    fn desarmar(&mut self, linea: u32) {
        if let Some(c) = self.cerrados.get_mut(linea as usize) {
            *c = 0;
        }
        let _ = self.cambiar(linea, CONF0, DISPARO, 0);
        self.reconocer(linea);
    }

    /// No hay máscara: cerrar es quitar el disparo y abrir es reponerlo.
    fn habilitar(&mut self, linea: u32, si: bool) {
        let Some(guardado) = self.cerrados.get_mut(linea as usize) else { return };
        let guardado = core::mem::replace(guardado, 0);
        if si {
            if guardado != 0 {
                let _ = self.cambiar(linea, CONF0, DISPARO, guardado);
            }
            return;
        }
        let Ok(v) = self.leer_reg(linea, CONF0) else { return };
        let actual = if v & DISPARO != 0 { v & DISPARO } else { guardado };
        if let Some(c) = self.cerrados.get_mut(linea as usize) {
            *c = actual;
        }
        let _ = self.cambiar(linea, CONF0, DISPARO, 0);
    }

    fn reconocer(&mut self, linea: u32) {
        if (linea as usize) < self.mapa.len() {
            self.regs.escribir32(ESTADO_IRQ + linea as usize / 32 * 4, 1 << (linea % 32));
        }
    }

    fn pendientes(&mut self, salida: &mut Vec<u32>) {
        for base in (0..self.cantidad()).step_by(32) {
            let mut estado = self.regs.leer32(ESTADO_IRQ + base as usize / 32 * 4);
            while estado != 0 {
                let linea = base + estado.trailing_zeros();
                estado &= estado - 1;
                if self.leer_reg(linea, CONF0).is_ok_and(|v| v & (FLANCO_BAJADA | FLANCO_SUBIDA) != 0) {
                    salida.push(linea);
                }
            }
        }
    }

    fn guardar(&self, linea: u32) -> [u32; 4] {
        [self.leer_reg(linea, CONF0).unwrap_or(u32::MAX), self.leer_reg(linea, VALOR).unwrap_or(u32::MAX), 0, 0]
    }

    fn restaurar(&mut self, linea: u32, guardado: [u32; 4]) {
        let [conf, valor, ..] = guardado;
        if valor != u32::MAX {
            let _ = self.cambiar(linea, VALOR, ENTRADA_APAGADA | SALIDA_APAGADA | NIVEL, valor & (ENTRADA_APAGADA | SALIDA_APAGADA | NIVEL));
        }
        if conf != u32::MAX {
            let _ = self.cambiar(linea, CONF0, IRQ_DIRECTA | DISPARO | MODO, conf & (IRQ_DIRECTA | DISPARO | MODO));
        }
    }

    fn describir(&self) -> String {
        format!("Intel Bay Trail {}: {} líneas", self.nombre, self.mapa.len())
    }
}
