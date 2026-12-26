//! PCL 5e (monocromo) y 5c (color), en modo de gráficos de trama.
//!
//! 5e manda puntos de 1 bit tramados aquí; 5c, sRGB de 24 bits que trama la
//! impresora («Configure Image Data», `ESC*v6W`). Las filas van comprimidas con
//! PackBits (modo 2). La trama empieza en el origen de la página lógica.

use alloc::format;
use alloc::vec::Vec;

use crate::empaque::packbits;
use crate::tramado::{Metodo, Tramador};
use crate::{Duplex, ErrorFormato, Motor, Opciones, Pagina, Pixel};

pub struct Pcl5 {
    opciones: Opciones,
    color: bool,
    tramador: Option<Tramador>,
    /// Filas en blanco sin mandar todavía (solo en 1 bit).
    blancas: u32,
    tonos: Vec<u8>,
    bits: Vec<u8>,
    comprimida: Vec<u8>,
}

impl Pcl5 {
    pub(crate) fn nuevo(opciones: Opciones, color: bool) -> Pcl5 {
        Pcl5 { opciones, color, tramador: None, blancas: 0, tonos: Vec::new(), bits: Vec::new(), comprimida: Vec::new() }
    }

    fn mandar(&mut self, datos: &[u8], salida: &mut Vec<u8>) {
        self.comprimida.clear();
        packbits(datos, &mut self.comprimida);
        salida.extend_from_slice(format!("\x1b*b{}W", self.comprimida.len()).as_bytes());
        salida.extend_from_slice(&self.comprimida);
    }
}

/// Las resoluciones que admite `ESC*t#R`.
const RESOLUCIONES: [u32; 6] = [75, 100, 150, 200, 300, 600];

impl Motor for Pcl5 {
    fn pixel(&self, origen: Pixel, opciones: &Opciones) -> Pixel {
        if self.color && opciones.color && origen == Pixel::Rgb8 { Pixel::Rgb8 } else { Pixel::Gris8 }
    }

    fn empezar(&mut self, pagina: &Pagina, primera: bool, salida: &mut Vec<u8>) -> Result<(), ErrorFormato> {
        if !RESOLUCIONES.contains(&pagina.ppp) {
            return Err(ErrorFormato(format!("PCL 5 imprime a 75, 100, 150, 200, 300 o 600 ppp, no a {}", pagina.ppp)));
        }
        let mut p = |s: &str| salida.extend_from_slice(s.as_bytes());
        if primera {
            p("\x1bE");
        }
        if let Some(codigo) = self.opciones.papel.pcl5() {
            p(&format!("\x1b&l{}A", codigo));
        }
        let duplex = match self.opciones.duplex {
            Duplex::Una => 0,
            Duplex::BordeLargo => 1,
            Duplex::BordeCorto => 2,
        };
        // En doble cara, repetir el papel o las caras pasa de hoja: van solo al principio.
        if primera || duplex == 0 {
            p(&format!("\x1b&l{}S", duplex));
        }
        p(&format!("\x1b&l0O\x1b&l{}X\x1b&l0L\x1b&l0E", self.opciones.copias()));
        p(&format!("\x1b&u{}D\x1b*p0x0Y", pagina.ppp));
        p(&format!("\x1b*t{}R\x1b*r{}S\x1b*r{}T", pagina.ppp, pagina.ancho, pagina.alto));
        if pagina.pixel == Pixel::Rgb8 {
            // Espacio 2 (sRGB), directo por píxel, 8 bits por primario.
            salida.extend_from_slice(b"\x1b*v6W\x02\x03\x00\x08\x08\x08");
            self.tramador = None;
        } else {
            self.tramador = Some(Tramador::nuevo(Metodo::Difusion, pagina.ancho as usize));
        }
        salida.extend_from_slice(b"\x1b*r1A\x1b*b2M");
        self.blancas = 0;
        Ok(())
    }

    fn fila(&mut self, fila: &[u8], salida: &mut Vec<u8>) -> Result<(), ErrorFormato> {
        let Some(t) = self.tramador.as_mut() else {
            // En color, una fila sin datos saldría negra: van todas.
            self.mandar(fila, salida);
            return Ok(());
        };
        let mut bits = core::mem::take(&mut self.bits);
        t.fila_gris(fila, &mut self.tonos, &mut bits);
        let util = bits.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
        if util == 0 {
            self.blancas = self.blancas.saturating_add(1);
        } else {
            if self.blancas > 0 {
                salida.extend_from_slice(format!("\x1b*b{}Y", self.blancas).as_bytes());
                self.blancas = 0;
            }
            self.mandar(&bits[..util], salida);
        }
        self.bits = bits;
        Ok(())
    }

    fn terminar_pagina(&mut self, salida: &mut Vec<u8>) -> Result<(), ErrorFormato> {
        // Fin de la trama y salto de página.
        salida.extend_from_slice(b"\x1b*rC\x0c");
        Ok(())
    }

    fn terminar(&mut self, salida: &mut Vec<u8>) -> Result<(), ErrorFormato> {
        salida.extend_from_slice(b"\x1bE");
        Ok(())
    }
}
