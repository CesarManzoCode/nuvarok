//! El árbol de interrupciones: ocho hojas de 32 vectores y una raíz con un bit
//! por par. Qué vector es de qué bloque lo dice el RM.

use alloc::vec::Vec;

use controlador::Fallo;

use crate::base::Base;
use crate::datos::Datos;
use crate::rm::Rm;

const ARBOL: usize = 0xb8_0000;
const HOJAS: usize = 8;
const RAICES: u32 = 0xf;

const PEDIDO_TABLA: u32 = 0x2080_0a5c;
const LARGO_TABLA: usize = 0x814;

/// Los números con que la tabla nombra a los bloques.
pub mod bloque {
    pub const PANTALLA: u16 = 0x02;
    pub const GSP: u16 = 0x32;
    /// Desde GB20x, los avisos de cuadro de la pantalla.
    pub const PANTALLA_RAPIDA: u16 = 0xb0;
}

/// El vector que no existe.
const NINGUNO: u32 = u32::MAX;

pub struct Arbol {
    /// Bloque, vector de atención y vector de aviso.
    tabla: Vec<(u16, u32, u32)>,
    /// Los que se atienden, por hoja.
    permitidos: [u32; HOJAS],
}

impl Arbol {
    pub fn leer(rm: &Rm) -> Result<Arbol, Fallo> {
        let d = rm.interno(PEDIDO_TABLA, &Datos::nuevos(LARGO_TABLA)).map_err(|f| f.en("la tabla de interrupciones"))?;
        let cuantas = (d.n32(0) as usize).min(128);
        let tabla = (0..cuantas).map(|n| 4 + n * 16).map(|e| (d.n16(e), d.n32(e + 8), d.n32(e + 12))).collect();
        Ok(Arbol { tabla, permitidos: [0; HOJAS] })
    }

    /// El vector de atención de un bloque.
    pub fn vector(&self, cual: u16) -> Option<u32> {
        self.tabla.iter().find(|t| t.0 == cual).map(|t| t.1).filter(|v| *v != NINGUNO && (*v as usize) < HOJAS * 32)
    }

    pub fn permitir(&mut self, b: &Base, vector: u32) {
        let (hoja, bit) = (vector as usize / 32, 1 << (vector % 32));
        self.permitidos[hoja] |= bit;
        b.r.escribir32(ARBOL + 0x1200 + hoja * 4, bit);
    }

    /// Deja solo lo permitido, reconoce lo viejo y abre la raíz.
    pub fn abrir(&self, b: &Base) {
        for (n, bits) in self.permitidos.iter().enumerate() {
            b.r.escribir32(ARBOL + 0x1400 + n * 4, !bits);
            b.r.escribir32(ARBOL + 0x1000 + n * 4, !bits);
            b.r.escribir32(ARBOL + 0x1200 + n * 4, *bits);
        }
        self.rearmar(b);
    }

    pub fn cerrar(b: &Base) {
        b.r.escribir32(ARBOL + 0x1610, RAICES);
        for n in 0..HOJAS {
            b.r.escribir32(ARBOL + 0x1400 + n * 4, u32::MAX);
        }
        b.r.asentar(ARBOL + 0x1600);
    }

    /// Cierra la raíz mientras se atiende y da lo pendiente de cada hoja, ya
    /// reconocido.
    pub fn tomar(&self, b: &Base) -> [u32; HOJAS] {
        b.r.escribir32(ARBOL + 0x1610, RAICES);
        let raiz = b.r.leer32(ARBOL + 0x1600);
        let mut pendiente = [0; HOJAS];
        for (n, p) in pendiente.iter_mut().enumerate() {
            if raiz & 1 << (n / 2) == 0 {
                continue;
            }
            let v = b.r.leer32(ARBOL + 0x1000 + n * 4);
            if v != 0 {
                b.r.escribir32(ARBOL + 0x1000 + n * 4, v);
                *p = v & self.permitidos[n];
            }
        }
        pendiente
    }

    pub fn rearmar(&self, b: &Base) {
        b.r.escribir32(ARBOL + 0x1608, RAICES);
        b.r.asentar(ARBOL + 0x1600);
    }

    pub fn trae(pendiente: &[u32; HOJAS], vector: Option<u32>) -> bool {
        vector.is_some_and(|v| pendiente.get(v as usize / 32).is_some_and(|h| h >> (v % 32) & 1 != 0))
    }
}
