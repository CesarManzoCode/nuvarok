//! El dibujo de triángulos en RDNA 1 a 4. El cuadro, las tablas de recursos y
//! los trabajos son los de siempre; aquí está lo que cambia: la geometría es
//! NGG (un solo programa que exporta vértices y primitivas), los registros se
//! mueven de generación en generación, y desde RDNA 3 los atributos pasan por
//! un anillo en memoria, al que RDNA 4 agrega el de posiciones y el de
//! primitivas (I-123).
//!
//! Contrato de un sombreador propio, además del de `sombreadores`:
//!
//! - Vértices: NGG de paso directo en ondas de 32. La tabla llega en `s[8:9]`,
//!   los datos del grupo en `s2` y `s3`, el desplazamiento del anillo de
//!   atributos en `s5` (RDNA 3 y 4) y el número de vértice en `v5` (`v3` en
//!   RDNA 4). En RDNA 1 y 2 pide su sitio con `GS_ALLOC_REQ`; en RDNA 3 y 4, no.
//!   Desde RDNA 3 escribe los atributos por el descriptor de 0x10 de la tabla.
//! - Píxeles: ondas de 64, con la tabla en `s[0:1]` y la máscara de primitiva en
//!   `s2`.

pub mod estado;
pub mod programas;
pub mod recursos;
pub mod tablas;

use alloc::format;

use crate::interfaz::{Falla, R};
use crate::motor::perfil::{Gen, Version};
use programas::Programas;
use tablas::Tabla;

const KIB: u64 = 1024;
/// Alineación y grano de los anillos.
pub const TRAMO_ANILLO: u64 = 64 * KIB;
/// Posiciones y primitivas de cada par de motores de sombreado en RDNA 4, y lo
/// que ocupa cada una.
const POSICIONES: u32 = 8192;
const PRIMITIVAS: u32 = 2046;
const LARGO_EXPORTADO: u64 = 32;

/// Lo que hay que saber de un chip RDNA para dibujar con él.
#[derive(Clone, Copy, Debug)]
pub struct Rdna {
    pub gen_: Gen,
    pub tabla: &'static Tabla,
    pub programas: &'static Programas,
    gc: Version,
    integrada: bool,
    medidas: Medidas,
}

#[derive(Clone, Copy, Debug)]
pub struct Medidas {
    /// Motores de sombreado de fábrica, contando los apagados.
    pub motores: u32,
    /// Salidas de color (RB) de todo el chip, de fábrica.
    pub salidas: u32,
    /// Tuberías de la memoria de video.
    pub tuberias: u32,
    /// CU encendidas del arreglo que menos tiene.
    pub unidades: u32,
    /// Reparto de la pantalla (PA_SC_TILE_STEERING_OVERRIDE).
    pub pantalla: u32,
}

impl Rdna {
    pub fn nueva(gen_: Gen, gc: Version, integrada: bool, medidas: Medidas) -> R<Rdna> {
        let (Some(tabla), Some(programas)) = (Tabla::de(gen_), programas::de(gen_)) else {
            return Err(Falla::nueva(format!("dibujo: {:?} no es RDNA", gen_)));
        };
        let r = Rdna { gen_, tabla, programas, gc, integrada, medidas };
        if medidas.unidades == 0 || r.por_motor().saturating_mul(u64::from(medidas.motores)) > 16 * KIB * KIB {
            return Err(Falla::nueva(format!("dibujo: medidas del chip fuera de lo que el motor gráfico admite: {:?}", medidas)));
        }
        Ok(r)
    }

    /// Desde RDNA 3 los atributos van por memoria.
    pub fn con_anillos(&self) -> bool {
        self.gen_ >= Gen::G11
    }

    /// Anillo de atributos de cada motor. Las integradas sin caché de último
    /// nivel lo llevan menor, para que quepa en la L2.
    fn por_motor(&self) -> u64 {
        const STRIX_HALO: Version = (11, 5, 1);
        if self.integrada && self.gc != STRIX_HALO { 768 * KIB } else { 1408 * KIB }
    }

    fn atributos(&self) -> u64 {
        self.por_motor() * u64::from(self.medidas.motores)
    }

    /// Desde dónde van las posiciones y las primitivas, y dónde acaba todo.
    fn lugares(&self) -> (u64, u64, u64) {
        let posiciones = self.atributos();
        if self.gen_ != Gen::G12 {
            return (posiciones, posiciones, posiciones);
        }
        let pares = u64::from(self.medidas.motores).pow(2);
        let largo = |cuantas: u32| (u64::from(cuantas) * LARGO_EXPORTADO * pares).next_multiple_of(TRAMO_ANILLO);
        let primitivas = posiciones + largo(POSICIONES);
        (posiciones, primitivas, primitivas + largo(PRIMITIVAS))
    }

    /// Memoria de todos los anillos; cero si no lleva.
    pub fn largo_anillos(&self) -> u64 {
        if self.con_anillos() { self.lugares().2 } else { 0 }
    }

    /// Ondas de geometría que pueden arrancar antes de tener sitio donde
    /// exportar, y en qué CU corre la geometría. Con reserva tardía hay que
    /// dejar unidades libres, o el motor se traba.
    fn reserva_tardia(&self) -> (u32, u32) {
        const TODAS: u32 = 0xffff;
        const NAVI_14: Version = (10, 1, 1);
        let u = self.medidas.unidades;
        if u <= 2 || self.gc == NAVI_14 {
            return (0, TODAS);
        }
        match self.gen_ {
            Gen::G10 => ((u * 4).min(64), TODAS & !(3 << 2)),
            Gen::G103 => ((u * 4).min(127), TODAS & !(1 << 1)),
            _ => (63, TODAS & !(1 << 1)),
        }
    }

    /// CU donde corren los píxeles: desde RDNA 2, tantas como tiene el arreglo
    /// que menos tiene.
    fn unidades_de_pixeles(&self) -> u32 {
        if self.gen_ == Gen::G10 { u32::MAX } else { 1u32.checked_shl(self.medidas.unidades).map_or(u32::MAX, |v| v - 1) }
    }

    /// Líneas de la caché de parámetros (hasta RDNA 3).
    fn lineas(&self) -> u32 {
        match self.gc {
            (10, 1, 1) | (10, 3, 5) => 512,
            (10, 3, 1 | 3 | 6 | 7) => 256,
            _ => 1024,
        }
    }

    /// Los que fallan si las muestras cubiertas se cuentan con el código nuevo:
    /// Navi 21, Navi 22 y Van Gogh.
    fn cobertura_vieja(&self) -> bool {
        self.gen_ == Gen::G10 || matches!(self.gc, (10, 3, 0..=2))
    }

    /// RDNA 3 (no la 3.5): mezclar con una muestra exige fijar el ritmo.
    fn mezcla_con_choque(&self) -> bool {
        self.gc.0 == 11 && self.gc.1 == 0
    }
}
