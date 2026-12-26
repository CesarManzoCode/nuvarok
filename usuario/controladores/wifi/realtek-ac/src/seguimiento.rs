//! La potencia de salida cambia con la temperatura: se mide cada tanto el
//! termómetro de la radio y se compensa con las tablas del fabricante; si se
//! aparta mucho, se vuelve a calibrar.

use controlador::fallo::Fallo;

use crate::chip::Chip;
use crate::equipo::Equipo;
use crate::phy::{RF_TODO, Radio, campo, escribir_rf, leer_rf};
use crate::potencia::{Emision, TASA_6M};

/// Escalas digitales de salida de los 8822B y 8821C, de menor a mayor.
const ESCALAS: [u32; 37] = [
    0x081, 0x088, 0x090, 0x099, 0x0a2, 0x0ac, 0x0b6, 0x0c0, 0x0cc, 0x0d8, 0x0e5, 0x0f2, 0x101, 0x110, 0x120, 0x131, 0x143, 0x156, 0x16a, 0x180, 0x197, 0x1af,
    0x1c8, 0x1e3, 0x200, 0x21e, 0x23e, 0x261, 0x285, 0x2ab, 0x2d3, 0x2fe, 0x32b, 0x35c, 0x38e, 0x3c4, 0x3fe,
];
/// Grados del termómetro a partir de los cuales se vuelve a calibrar.
const UMBRAL_CALIBRAR: u32 = 8;
const PASOS: u32 = 30;

#[derive(Default)]
pub struct Seguimiento {
    /// Media móvil de cada termómetro, con 10 bits de fracción.
    media: [u32; 2],
    /// La medida se pide en una vuelta y se lee en la siguiente.
    pedida: bool,
    aplicado: [Option<i8>; 2],
    escala_base: usize,
    calibrado_a: u8,
    enlazado_a: u8,
}

impl Seguimiento {
    /// Vuelve a empezar, con la escala que la radio tiene puesta ahora.
    pub fn nuevo(e: &mut Equipo, r: &Radio) -> Seguimiento {
        let puesta = e.regs.campo32(0x0c1c, 0xffe0_0000);
        Seguimiento {
            escala_base: ESCALAS.iter().position(|&v| v == puesta).unwrap_or(24),
            calibrado_a: r.efuse.termico[0],
            enlazado_a: r.efuse.termico[0],
            ..Seguimiento::default()
        }
    }

    fn promediar(&mut self, cadena: usize, grados: u32) -> u32 {
        let m = &mut self.media[cadena];
        let v = grados << 10;
        *m = if *m == 0 { v } else { (*m * 3 + v) / 4 };
        *m >> 10
    }

    /// El ajuste de la tabla de esta banda y cadena cuando el termómetro marca
    /// `grados` y en fábrica marcaba `fabrica`.
    fn ajuste(&self, e: &Equipo, r: &Radio, em: &Emision, cadena: usize, grados: u32, fabrica: u8) -> i8 {
        let Some(tabla) = r.seguimiento_de(e) else {
            return 0;
        };
        let central = em.centros[0];
        let (banda, tramo) = if !em.g5 {
            (0, 0)
        } else if central <= 64 {
            (2, 0)
        } else if central <= 144 {
            (2, 1)
        } else {
            (2, 2)
        };
        let fabrica = u32::from(fabrica);
        let delta = grados.abs_diff(fabrica).min(PASOS - 1) as usize;
        let sube = u8::from(grados > fabrica);
        let v = tabla
            .chunks_exact(34)
            .find(|f| f[0] == banda && usize::from(f[1]) == cadena && f[2] == sube && f[3] == tramo)
            .map_or(0, |f| f[4 + delta] as i8);
        if sube == 1 { v } else { v.saturating_neg() }
    }

    /// Una vuelta. Devuelve `true` si hace falta recalibrar.
    pub fn vuelta(&mut self, e: &mut Equipo, r: &Radio, em: &Emision) -> Result<bool, Fallo> {
        // Con seguimiento del tipo 0 la placa usa el termómetro; los demás no
        // tienen compensación por esta vía.
        if r.efuse.tipo_seguimiento != 0 || r.efuse.termico[0] == 0xff {
            return Ok(false);
        }
        let chip = e.chip();
        if !matches!(chip, Chip::R8822b | Chip::R8821c | Chip::R8822c) {
            return Ok(false);
        }
        let caminos = r.caminos.min(2);
        if !self.pedida {
            match chip {
                Chip::R8822c => {
                    for cadena in 0..2 {
                        for v in [1, 0, 1] {
                            escribir_rf(e, cadena, 0x42, 1 << 19, v);
                        }
                    }
                }
                _ => escribir_rf(e, 0, 0x42, 0x30000, 3),
            }
            self.pedida = true;
            return e.regs.comprobar("pedir la temperatura").map(|()| false);
        }
        self.pedida = false;
        if chip == Chip::R8822c {
            let mut grados = [0u32; 2];
            for cadena in 0..caminos {
                let leido = leer_rf(e, cadena, 0x42, 0x7e);
                grados[cadena] = self.promediar(cadena, leido);
            }
            if grados[0].abs_diff(u32::from(self.enlazado_a)) >= UMBRAL_CALIBRAR {
                self.enlazado_a = grados[0] as u8;
                enganchar(e);
            }
            for (cadena, &g) in grados.iter().enumerate().take(caminos) {
                let v = self.ajuste(e, r, em, cadena, g, r.efuse.termico[cadena]);
                campo(e, [0x18a0, 0x41a0][cadena], 0x7f, v as u32 & 0x7f);
            }
        } else {
            let leido = leer_rf(e, 0, 0x42, 0xfc00);
            let grados = self.promediar(0, leido);
            for cadena in 0..caminos {
                // Las dos cadenas del 8822B comparten el termómetro de la A.
                let v = self.ajuste(e, r, em, cadena, grados, r.efuse.termico[0]);
                if self.aplicado[cadena] != Some(v) {
                    self.aplicado[cadena] = Some(v);
                    self.compensar(e, r, em, cadena, v);
                }
            }
        }
        e.regs.comprobar("compensar la temperatura")?;
        let g = self.media[0] >> 10;
        let recalibrar = g.abs_diff(u32::from(self.calibrado_a)) >= UMBRAL_CALIBRAR;
        if recalibrar {
            self.calibrado_a = g as u8;
        }
        Ok(recalibrar && chip != Chip::R8822c)
    }

    /// Reparte el ajuste entre el índice de potencia y la escala digital.
    fn compensar(&self, e: &mut Equipo, r: &Radio, em: &Emision, cadena: usize, ajuste: i8) {
        const MAXIMO: i32 = 0x3f;
        let fabrica = &r.efuse.potencias[cadena];
        let limite = r.potencias.limite(em, 1);
        let indice = i32::from(r.potencias.indice(fabrica, em, cadena, TASA_6M, limite)).min(MAXIMO);
        let margen = (MAXIMO - indice).min(0x0f);
        let base = self.escala_base as i32;
        let ajuste = i32::from(ajuste);
        let es_8821c = e.chip() == Chip::R8821c;
        let (agc, escala) = if ajuste >= 0 {
            if ajuste <= margen { (ajuste, base) } else { (margen, (base + ajuste - margen).min(base + 10)) }
        } else if es_8821c {
            let suelo = (-indice).max(-15);
            if ajuste >= suelo { (ajuste, base) } else { (suelo, (base + ajuste - suelo).max(0)) }
        } else {
            (0, (base + ajuste).max(0))
        };
        let escala = ESCALAS[(escala.max(0) as usize).min(ESCALAS.len() - 1)];
        let (registro_agc, registro_escala) = if cadena == 0 { (0x0c94, 0x0c1c) } else { (0x0e94, 0x0e1c) };
        let mascara = if es_8821c { 0x7e } else { 0x3e00_0000 };
        campo(e, registro_agc, mascara, agc as u32);
        campo(e, registro_escala, 0xffe0_0000, escala);
    }
}

/// Vuelve a enganchar el sintetizador del 8822C.
fn enganchar(e: &mut Equipo) {
    escribir_rf(e, 0, 0xbb, RF_TODO, 0x80010);
    escribir_rf(e, 0, 0xb0, RF_TODO, 0x1f0fa);
    controlador::espera::pausa_us(1);
    escribir_rf(e, 0, 0xca, RF_TODO, 0x80000);
    escribir_rf(e, 0, 0xc9, RF_TODO, 0x80001);
    if !controlador::espera::hasta(100_000, || leer_rf(e, 0, 0xca, 0x1000) != 1) {
        e.anotar(alloc::string::String::from("el sintetizador tardó en volver a enganchar"));
    }
    escribir_rf(e, 0, 0xb0, RF_TODO, 0x1f0f8);
    escribir_rf(e, 1, 0xbb, RF_TODO, 0x80010);
    escribir_rf(e, 0, 0xcc, RF_TODO, 0x0f000);
    escribir_rf(e, 0, 0xcc, RF_TODO, 0x4f000);
    controlador::espera::pausa_us(1);
    escribir_rf(e, 0, 0xcc, RF_TODO, 0x0f000);
}
