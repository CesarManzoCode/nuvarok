//! ESC/P2 de Epson (*ESC/P Reference Manual*): modo gráfico, con una fila de puntos
//! por orden (`ESC . 1`, comprimida) y una pasada por tinta. Negro, magenta, cian y
//! amarillo son las que hay en ese modo (`ESC r`). El avance es relativo (`ESC ( v`).

use alloc::format;
use alloc::vec::Vec;

use crate::color::separar_cmyk;
use crate::empaque::packbits;
use crate::tramado::{Metodo, Tramador};
use crate::{Calidad, ErrorFormato, Motor, Opciones, Pagina, Pixel};

pub struct EscP {
    opciones: Opciones,
    /// Los tramadores, en el orden en que se imprimen: en gris, solo el negro.
    planos: Vec<(u8, Tramador)>,
    /// Filas que falta bajar antes de la próxima con tinta.
    avance: u32,
    ancho: u32,
    punto: u8,
    tonos: [Vec<u8>; 4],
    bits: Vec<u8>,
    comprimida: Vec<u8>,
}

impl EscP {
    pub(crate) fn nuevo(opciones: Opciones) -> EscP {
        EscP {
            opciones,
            planos: Vec::new(),
            avance: 0,
            ancho: 0,
            punto: 10,
            tonos: Default::default(),
            bits: Vec::new(),
            comprimida: Vec::new(),
        }
    }

    fn bajar(&mut self, salida: &mut Vec<u8>) {
        while self.avance > 0 {
            let n = self.avance.min(0x7FFF);
            salida.extend_from_slice(&[0x1B, b'(', b'v', 2, 0, n as u8, (n >> 8) as u8]);
            self.avance -= n;
        }
    }

    /// Una fila de puntos en el color `tinta` de `ESC r`.
    fn pasada(&mut self, tinta: u8, salida: &mut Vec<u8>) {
        self.bajar(salida);
        self.comprimida.clear();
        packbits(&self.bits, &mut self.comprimida);
        salida.extend_from_slice(&[0x1B, b'r', tinta]);
        let n = self.ancho;
        salida.extend_from_slice(&[0x1B, b'.', 1, self.punto, self.punto, 1, n as u8, (n >> 8) as u8]);
        salida.extend_from_slice(&self.comprimida);
        salida.push(b'\r');
    }
}

impl Motor for EscP {
    fn pixel(&self, origen: Pixel, opciones: &Opciones) -> Pixel {
        if opciones.color { origen } else { Pixel::Gris8 }
    }

    fn empezar(&mut self, pagina: &Pagina, primera: bool, s: &mut Vec<u8>) -> Result<(), ErrorFormato> {
        // El punto, en unidades de 1/3600 de pulgada.
        self.punto = match pagina.ppp {
            180 => 20,
            360 => 10,
            720 => 5,
            p => return Err(ErrorFormato(format!("ESC/P2 imprime a 180, 360 o 720 ppp, no a {}", p))),
        };
        if pagina.ancho > 0x7FFF || pagina.alto > 0x7FFF || u64::from(pagina.alto) > 22 * u64::from(pagina.ppp) {
            return Err(ErrorFormato(format!("la página de {}×{} pasa de lo que admite ESC/P2 (22 pulgadas de largo)", pagina.ancho, pagina.alto)));
        }
        self.ancho = pagina.ancho;
        if primera {
            s.extend_from_slice(b"\x1b@");
        }
        // Modo gráfico y unidad de un punto.
        s.extend_from_slice(&[0x1B, b'(', b'G', 1, 0, 1]);
        s.extend_from_slice(&[0x1B, b'(', b'U', 1, 0, self.punto]);
        let alto = pagina.alto as u16;
        let [al, ah] = alto.to_le_bytes();
        s.extend_from_slice(&[0x1B, b'(', b'C', 2, 0, al, ah]);
        s.extend_from_slice(&[0x1B, b'(', b'c', 4, 0, 0, 0, al, ah]);
        // Una sola dirección de pasada en calidad alta.
        s.extend_from_slice(&[0x1B, b'U', u8::from(self.opciones.calidad == Calidad::Alta)]);
        let ancho = pagina.ancho as usize;
        // Amarillo primero; luego magenta, cian y negro.
        let tintas: &[u8] = if pagina.pixel == Pixel::Rgb8 { &[4, 1, 2, 0] } else { &[0] };
        self.planos = tintas.iter().map(|&t| (t, Tramador::nuevo(Metodo::Difusion, ancho))).collect();
        self.avance = 0;
        Ok(())
    }

    fn fila(&mut self, fila: &[u8], s: &mut Vec<u8>) -> Result<(), ErrorFormato> {
        if self.planos.len() == 1 {
            self.tonos[3].clear();
            self.tonos[3].extend(fila.iter().map(|v| 255 - v));
        } else {
            let [c, m, y, k] = &mut self.tonos;
            separar_cmyk(fila, c, m, y, k);
        }
        for i in 0..self.planos.len() {
            let Some((tinta, tramador)) = self.planos.get_mut(i) else { break };
            let tinta = *tinta;
            // `tonos` va cian, magenta, amarillo, negro.
            let cual = match tinta {
                2 => 0,
                1 => 1,
                4 => 2,
                _ => 3,
            };
            tramador.fila(&self.tonos[cual], &mut self.bits);
            if self.bits.iter().any(|&b| b != 0) {
                self.pasada(tinta, s);
            }
        }
        self.avance = self.avance.saturating_add(1);
        Ok(())
    }

    fn terminar_pagina(&mut self, s: &mut Vec<u8>) -> Result<(), ErrorFormato> {
        s.push(0x0C);
        self.avance = 0;
        Ok(())
    }

    fn terminar(&mut self, s: &mut Vec<u8>) -> Result<(), ErrorFormato> {
        s.extend_from_slice(b"\x1b@");
        Ok(())
    }
}
