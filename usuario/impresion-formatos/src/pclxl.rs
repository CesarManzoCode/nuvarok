//! PCL 6, «PCL XL» (HP, *PCL XL Feature Reference*), en binario con el byte bajo
//! primero. Cada página es una imagen que se manda por bandas, con RLE cuando
//! conviene; las filas van rellenas a múltiplo de 4 bytes.

use alloc::format;
use alloc::vec::Vec;

use crate::empaque::packbits;
use crate::{Duplex, ErrorFormato, Motor, Opciones, Pagina, Pixel};

/// Etiquetas de tipos de dato.
const UBYTE: u8 = 0xC0;
const UINT16: u8 = 0xC1;
const UINT16_XY: u8 = 0xD1;
const ATRIBUTO: u8 = 0xF8;
const DATOS: u8 = 0xFA;

/// Operadores.
mod op {
    pub const BEGIN_SESSION: u8 = 0x41;
    pub const END_SESSION: u8 = 0x42;
    pub const BEGIN_PAGE: u8 = 0x43;
    pub const END_PAGE: u8 = 0x44;
    pub const OPEN_DATA_SOURCE: u8 = 0x48;
    pub const CLOSE_DATA_SOURCE: u8 = 0x49;
    pub const SET_COLOR_SPACE: u8 = 0x6A;
    pub const SET_CURSOR: u8 = 0x6B;
    pub const SET_PAGE_ORIGIN: u8 = 0x75;
    pub const BEGIN_IMAGE: u8 = 0xB0;
    pub const READ_IMAGE: u8 = 0xB1;
    pub const END_IMAGE: u8 = 0xB2;
}

/// Atributos.
mod at {
    pub const COLOR_SPACE: u8 = 3;
    pub const MEDIA_SIZE: u8 = 37;
    pub const ORIENTATION: u8 = 40;
    pub const PAGE_ORIGIN: u8 = 42;
    pub const CUSTOM_MEDIA_SIZE: u8 = 47;
    pub const CUSTOM_MEDIA_SIZE_UNITS: u8 = 48;
    pub const PAGE_COPIES: u8 = 49;
    pub const SIMPLEX_PAGE_MODE: u8 = 52;
    pub const DUPLEX_PAGE_MODE: u8 = 53;
    pub const POINT: u8 = 76;
    pub const COLOR_DEPTH: u8 = 98;
    pub const BLOCK_HEIGHT: u8 = 99;
    pub const COLOR_MAPPING: u8 = 100;
    pub const COMPRESS_MODE: u8 = 101;
    pub const DESTINATION_SIZE: u8 = 103;
    pub const SOURCE_HEIGHT: u8 = 107;
    pub const SOURCE_WIDTH: u8 = 108;
    pub const START_LINE: u8 = 109;
    pub const DATA_ORG: u8 = 130;
    pub const MEASURE: u8 = 134;
    pub const SOURCE_TYPE: u8 = 136;
    pub const UNITS_PER_MEASURE: u8 = 137;
}

/// Filas por banda.
const BANDA: u32 = 64;

pub struct PclXl {
    opciones: Opciones,
    banda: Vec<u8>,
    filas_banda: u32,
    inicio_banda: u32,
    relleno: usize,
    comprimida: Vec<u8>,
}

impl PclXl {
    pub(crate) fn nuevo(opciones: Opciones) -> PclXl {
        PclXl { opciones, banda: Vec::new(), filas_banda: 0, inicio_banda: 0, relleno: 0, comprimida: Vec::new() }
    }

    fn soltar_banda(&mut self, s: &mut Vec<u8>) {
        if self.filas_banda == 0 {
            return;
        }
        self.comprimida.clear();
        packbits(&self.banda, &mut self.comprimida);
        let rle = self.comprimida.len() < self.banda.len();
        u16_(s, self.inicio_banda as u16, at::START_LINE);
        u16_(s, self.filas_banda as u16, at::BLOCK_HEIGHT);
        ubyte(s, u8::from(rle), at::COMPRESS_MODE);
        s.push(op::READ_IMAGE);
        let datos = if rle { &self.comprimida } else { &self.banda };
        s.push(DATOS);
        s.extend_from_slice(&(datos.len() as u32).to_le_bytes());
        s.extend_from_slice(datos);
        self.inicio_banda = self.inicio_banda.saturating_add(self.filas_banda);
        self.filas_banda = 0;
        self.banda.clear();
    }
}

fn ubyte(s: &mut Vec<u8>, v: u8, atributo: u8) {
    s.extend_from_slice(&[UBYTE, v, ATRIBUTO, atributo]);
}

fn u16_(s: &mut Vec<u8>, v: u16, atributo: u8) {
    s.push(UINT16);
    s.extend_from_slice(&v.to_le_bytes());
    s.extend_from_slice(&[ATRIBUTO, atributo]);
}

fn xy(s: &mut Vec<u8>, x: u16, y: u16, atributo: u8) {
    s.push(UINT16_XY);
    s.extend_from_slice(&x.to_le_bytes());
    s.extend_from_slice(&y.to_le_bytes());
    s.extend_from_slice(&[ATRIBUTO, atributo]);
}

impl Motor for PclXl {
    fn pixel(&self, origen: Pixel, opciones: &Opciones) -> Pixel {
        if opciones.color { origen } else { Pixel::Gris8 }
    }

    fn empezar(&mut self, pagina: &Pagina, primera: bool, s: &mut Vec<u8>) -> Result<(), ErrorFormato> {
        let (Ok(ancho), Ok(alto), Ok(ppp)) = (u16::try_from(pagina.ancho), u16::try_from(pagina.alto), u16::try_from(pagina.ppp)) else {
            return Err(ErrorFormato(format!("PCL XL no admite páginas de más de 65535 píxeles de lado ({}×{})", pagina.ancho, pagina.alto)));
        };
        if primera {
            s.extend_from_slice(b"\x1b%-12345X@PJL ENTER LANGUAGE=PCLXL\r\n) HP-PCL XL;2;0\n");
            // Medidas en pulgadas, con `ppp` unidades cada una.
            ubyte(s, 0, at::MEASURE);
            xy(s, ppp, ppp, at::UNITS_PER_MEASURE);
            s.push(op::BEGIN_SESSION);
            ubyte(s, 0, at::SOURCE_TYPE);
            ubyte(s, 1, at::DATA_ORG);
            s.push(op::OPEN_DATA_SOURCE);
        }
        ubyte(s, 0, at::ORIENTATION);
        match self.opciones.papel.pclxl() {
            Some(m) => ubyte(s, m, at::MEDIA_SIZE),
            None => {
                // A medida, en milímetros; los rollos, con el alto de la página.
                let (a, h) = self.opciones.papel.medidas();
                let h = if h == 0 { (u64::from(pagina.alto) * 2540 / u64::from(pagina.ppp)) as u32 } else { h };
                xy(s, (a / 100).min(u32::from(u16::MAX)) as u16, (h / 100).min(u32::from(u16::MAX)) as u16, at::CUSTOM_MEDIA_SIZE);
                ubyte(s, 1, at::CUSTOM_MEDIA_SIZE_UNITS);
            }
        }
        match self.opciones.duplex {
            Duplex::Una => ubyte(s, 0, at::SIMPLEX_PAGE_MODE),
            // La encuadernación «vertical» es la del borde largo en vertical.
            Duplex::BordeLargo => ubyte(s, 1, at::DUPLEX_PAGE_MODE),
            Duplex::BordeCorto => ubyte(s, 0, at::DUPLEX_PAGE_MODE),
        }
        s.push(op::BEGIN_PAGE);
        xy(s, 0, 0, at::PAGE_ORIGIN);
        s.push(op::SET_PAGE_ORIGIN);
        // eGray = 1, eRGB = 2.
        let color = pagina.pixel == Pixel::Rgb8;
        ubyte(s, if color { 2 } else { 1 }, at::COLOR_SPACE);
        s.push(op::SET_COLOR_SPACE);
        xy(s, 0, 0, at::POINT);
        s.push(op::SET_CURSOR);
        ubyte(s, 0, at::COLOR_MAPPING);
        // e8Bit = 2.
        ubyte(s, 2, at::COLOR_DEPTH);
        u16_(s, ancho, at::SOURCE_WIDTH);
        u16_(s, alto, at::SOURCE_HEIGHT);
        xy(s, ancho, alto, at::DESTINATION_SIZE);
        s.push(op::BEGIN_IMAGE);
        let fila = pagina.bytes_por_fila();
        self.relleno = fila.next_multiple_of(4) - fila;
        self.banda.clear();
        self.filas_banda = 0;
        self.inicio_banda = 0;
        Ok(())
    }

    fn fila(&mut self, fila: &[u8], s: &mut Vec<u8>) -> Result<(), ErrorFormato> {
        self.banda.extend_from_slice(fila);
        self.banda.resize(self.banda.len() + self.relleno, 0);
        self.filas_banda += 1;
        if self.filas_banda >= BANDA {
            self.soltar_banda(s);
        }
        Ok(())
    }

    fn terminar_pagina(&mut self, s: &mut Vec<u8>) -> Result<(), ErrorFormato> {
        self.soltar_banda(s);
        s.push(op::END_IMAGE);
        u16_(s, self.opciones.copias(), at::PAGE_COPIES);
        s.push(op::END_PAGE);
        Ok(())
    }

    fn terminar(&mut self, s: &mut Vec<u8>) -> Result<(), ErrorFormato> {
        s.push(op::CLOSE_DATA_SOURCE);
        s.push(op::END_SESSION);
        s.extend_from_slice(b"\x1b%-12345X");
        Ok(())
    }
}
