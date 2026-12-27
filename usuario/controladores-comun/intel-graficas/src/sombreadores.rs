//! Los sombreadores de cómputo del módulo, ya compilados para cada generación.
//! La fuente, la herramienta y lo que hace cada uno están en `sombreadores/`.

use crate::chip::Chip;

#[path = "../sombreadores/tabla.rs"]
mod tabla;

/// Un programa dentro del código de su generación.
pub struct Programa {
    /// Dónde empieza, en octetos.
    pub desde: u32,
    /// Cuántos puntos lleva cada hilo, y cuántos hilos cada grupo.
    pub simd: u32,
    pub hilos: u32,
    /// Qué índices reparte el hardware (desde DG2).
    pub emite: u32,
    /// Los puntos que valen en el último hilo.
    pub mascara: u32,
    /// Su descriptor, sin la dirección.
    pub descriptor: [u32; 8],
}

pub struct Paquete {
    pub codigo: &'static [u8],
    pub programas: [Programa; 4],
}

/// Los programas, en el orden del paquete.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cual {
    /// Llena, copia, mezcla, escala y convierte rectángulos.
    Componer,
    /// Pasa los vértices de una tanda de triángulos a la pantalla.
    Preparar,
    /// Apunta en cada casilla de 64×64 qué triángulos la tocan.
    Repartir,
    /// Pinta los píxeles.
    Pintar,
}

impl Paquete {
    pub fn programa(&self, cual: Cual) -> &Programa {
        let [componer, preparar, repartir, pintar] = &self.programas;
        match cual {
            Cual::Componer => componer,
            Cual::Preparar => preparar,
            Cual::Repartir => repartir,
            Cual::Pintar => pintar,
        }
    }
}

pub fn de(chip: &Chip) -> &'static Paquete {
    match chip.graficos {
        0..1100 if chip.es_atom9() => &tabla::GEN9LP,
        0..1100 => &tabla::GEN9,
        1100..1200 => &tabla::GEN11,
        1200..1255 => &tabla::GEN12,
        1255..1270 => &tabla::DG2,
        1270..2000 => &tabla::MTL,
        2000..3000 => &tabla::XE2,
        _ => &tabla::XE3,
    }
}
