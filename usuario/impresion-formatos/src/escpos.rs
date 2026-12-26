//! ESC/POS (Epson y compatibles), las impresoras de tique: texto, códigos de barras
//! y QR, corte, cajón y estado (`Tique`), y páginas como imagen (`Imagenes`).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::texto::cp437;
use crate::tramado::{Metodo, Tramador};
use crate::{ErrorFormato, Motor, Opciones, Pagina, Pixel};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Alineacion {
    Izquierda,
    Centro,
    Derecha,
}

/// Las simbologías de `GS k` (forma B).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Barras {
    UpcA,
    UpcE,
    Ean13,
    Ean8,
    Code39,
    Itf,
    Codabar,
    Code93,
    /// El dato empieza con `{A`, `{B` o `{C`, que eligen su juego.
    Code128,
}

impl Barras {
    fn codigo(self) -> u8 {
        match self {
            Barras::UpcA => 65,
            Barras::UpcE => 66,
            Barras::Ean13 => 67,
            Barras::Ean8 => 68,
            Barras::Code39 => 69,
            Barras::Itf => 70,
            Barras::Codabar => 71,
            Barras::Code93 => 72,
            Barras::Code128 => 73,
        }
    }

    /// Comprueba largo y alfabeto: la impresora calla ante un dato que no le sirve.
    fn admite(self, d: &[u8]) -> bool {
        let digitos = d.iter().all(u8::is_ascii_digit);
        let n = d.len();
        match self {
            Barras::UpcA => digitos && (11..=12).contains(&n),
            Barras::UpcE => digitos && matches!(n, 7 | 8 | 11 | 12),
            Barras::Ean13 => digitos && (12..=13).contains(&n),
            Barras::Ean8 => digitos && (7..=8).contains(&n),
            Barras::Code39 => (1..=255).contains(&n) && d.iter().all(|&c| c.is_ascii_uppercase() || c.is_ascii_digit() || b" $%+-./*".contains(&c)),
            Barras::Itf => digitos && (2..=254).contains(&n) && n % 2 == 0,
            Barras::Codabar => (2..=255).contains(&n),
            Barras::Code93 => (1..=255).contains(&n) && d.is_ascii(),
            Barras::Code128 => (2..=255).contains(&n) && d.is_ascii() && matches!(d, [b'{', b'A'..=b'C', ..]),
        }
    }
}

/// La corrección de errores de un QR.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CorreccionQr {
    L,
    #[default]
    M,
    Q,
    H,
}

/// Un tique que se va armando; `bytes` es lo que hay que mandar.
pub struct Tique {
    bytes: Vec<u8>,
}

impl Default for Tique {
    fn default() -> Tique {
        Tique::nuevo()
    }
}

impl Tique {
    /// Empieza reiniciando la impresora y eligiendo la página de códigos 437.
    pub fn nuevo() -> Tique {
        let mut t = Tique { bytes: Vec::new() };
        t.bytes.extend_from_slice(b"\x1b@\x1bt\x00");
        t
    }

    pub fn alinear(&mut self, a: Alineacion) {
        let n = match a {
            Alineacion::Izquierda => 0,
            Alineacion::Centro => 1,
            Alineacion::Derecha => 2,
        };
        self.bytes.extend_from_slice(&[0x1B, b'a', n]);
    }

    pub fn negrita(&mut self, si: bool) {
        self.bytes.extend_from_slice(&[0x1B, b'E', u8::from(si)]);
    }

    /// Ancho y alto de la letra, en múltiplos de 1 a 8.
    pub fn tamano(&mut self, ancho: u8, alto: u8) {
        let n = (ancho.clamp(1, 8) - 1) << 4 | (alto.clamp(1, 8) - 1);
        self.bytes.extend_from_slice(&[0x1D, b'!', n]);
    }

    /// Texto; los saltos de línea imprimen. Lo que no está en la página 437 va sin
    /// acento o como `?`.
    pub fn texto(&mut self, t: &str) {
        cp437(t, &mut self.bytes);
    }

    pub fn linea(&mut self, t: &str) {
        self.texto(t);
        self.bytes.push(b'\n');
    }

    /// Un código de barras de `alto` puntos y módulo `grueso` (2 a 6), con su texto
    /// debajo si `con_texto`.
    pub fn codigo_barras(&mut self, simbologia: Barras, dato: &str, alto: u8, grueso: u8, con_texto: bool) -> Result<(), ErrorFormato> {
        let d = dato.as_bytes();
        if !simbologia.admite(d) {
            return Err(ErrorFormato(format!("«{}» no sirve para un código {:?}", dato, simbologia)));
        }
        self.bytes.extend_from_slice(&[0x1D, b'h', alto.max(1)]);
        self.bytes.extend_from_slice(&[0x1D, b'w', grueso.clamp(2, 6)]);
        self.bytes.extend_from_slice(&[0x1D, b'H', if con_texto { 2 } else { 0 }]);
        self.bytes.extend_from_slice(&[0x1D, b'k', simbologia.codigo(), d.len() as u8]);
        self.bytes.extend_from_slice(d);
        Ok(())
    }

    /// Un QR dibujado por la impresora (modelo 2), con módulos de `lado` puntos (1 a 16).
    pub fn qr(&mut self, dato: &str, lado: u8, correccion: CorreccionQr) -> Result<(), ErrorFormato> {
        let d = dato.as_bytes();
        if d.is_empty() || d.len() > 7089 {
            return Err(ErrorFormato(format!("un QR lleva de 1 a 7089 bytes, no {}", d.len())));
        }
        let nivel = 48 + match correccion {
            CorreccionQr::L => 0,
            CorreccionQr::M => 1,
            CorreccionQr::Q => 2,
            CorreccionQr::H => 3,
        };
        // `GS ( k pL pH cn fn …` con cn = 49.
        let mut orden = |parametros: &[u8], dato: &[u8]| {
            let largo = (parametros.len() + dato.len() + 1) as u16;
            let [l, h] = largo.to_le_bytes();
            self.bytes.extend_from_slice(&[0x1D, b'(', b'k', l, h, 49]);
            self.bytes.extend_from_slice(parametros);
            self.bytes.extend_from_slice(dato);
        };
        orden(&[65, 50, 0], &[]);
        orden(&[67, lado.clamp(1, 16)], &[]);
        orden(&[69, nivel], &[]);
        orden(&[80, 48], d);
        orden(&[81, 48], &[]);
        Ok(())
    }

    /// Avanza hasta la cuchilla y corta.
    pub fn cortar(&mut self) {
        self.bytes.extend_from_slice(&[0x1D, b'V', 66, 0]);
    }

    /// El pulso que abre el cajón, por la patilla 2 (`false`) o la 5 (`true`).
    pub fn abrir_cajon(&mut self, patilla5: bool) {
        self.bytes.extend_from_slice(&[0x1B, b'p', u8::from(patilla5), 50, 50]);
    }

    pub fn bytes(self) -> Vec<u8> {
        self.bytes
    }
}

/// Lo que se pide para saber el estado en el momento (`DLE EOT n`).
pub const PEDIR_ESTADO: [u8; 3] = [0x10, 0x04, 1];
pub const PEDIR_PAPEL: [u8; 3] = [0x10, 0x04, 4];

/// El byte de `PEDIR_ESTADO`: `true` si está fuera de línea.
pub fn fuera_de_linea(estado: u8) -> bool {
    estado & 0x08 != 0
}

/// El byte de `PEDIR_PAPEL`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PapelTique {
    Bien,
    PorAcabarse,
    Acabado,
}

pub fn papel(estado: u8) -> PapelTique {
    if estado & 0x60 != 0 {
        PapelTique::Acabado
    } else if estado & 0x0C != 0 {
        PapelTique::PorAcabarse
    } else {
        PapelTique::Bien
    }
}

/// Filas por orden `GS v 0`.
const BANDA: u32 = 128;

/// Páginas como imagen, cada una cortada al terminar. Las copias se repiten.
pub struct Imagenes {
    opciones: Opciones,
    tramador: Option<Tramador>,
    banda: Vec<u8>,
    filas: u32,
    ancho_bytes: usize,
    pagina: Vec<u8>,
    tonos: Vec<u8>,
    bits: Vec<u8>,
}

impl Imagenes {
    pub(crate) fn nuevo(opciones: Opciones) -> Imagenes {
        Imagenes { opciones, tramador: None, banda: Vec::new(), filas: 0, ancho_bytes: 0, pagina: Vec::new(), tonos: Vec::new(), bits: Vec::new() }
    }

    fn soltar_banda(&mut self) {
        if self.filas == 0 {
            return;
        }
        let [xl, xh] = (self.ancho_bytes as u16).to_le_bytes();
        let [yl, yh] = (self.filas as u16).to_le_bytes();
        self.pagina.extend_from_slice(&[0x1D, b'v', b'0', 0, xl, xh, yl, yh]);
        self.pagina.append(&mut self.banda);
        self.filas = 0;
    }
}

impl Motor for Imagenes {
    fn pixel(&self, _origen: Pixel, _opciones: &Opciones) -> Pixel {
        Pixel::Gris8
    }

    fn empezar(&mut self, pagina: &Pagina, primera: bool, s: &mut Vec<u8>) -> Result<(), ErrorFormato> {
        self.ancho_bytes = Tramador::bytes(pagina.ancho as usize);
        if self.ancho_bytes > usize::from(u16::MAX) {
            return Err(ErrorFormato(String::from("la imagen es más ancha de lo que admite GS v 0")));
        }
        if primera {
            s.extend_from_slice(b"\x1b@");
        }
        self.tramador = Some(Tramador::nuevo(Metodo::Difusion, pagina.ancho as usize));
        self.pagina.clear();
        self.banda.clear();
        self.filas = 0;
        Ok(())
    }

    fn fila(&mut self, fila: &[u8], _s: &mut Vec<u8>) -> Result<(), ErrorFormato> {
        if let Some(t) = self.tramador.as_mut() {
            t.fila_gris(fila, &mut self.tonos, &mut self.bits);
            self.banda.extend_from_slice(&self.bits);
            self.filas += 1;
            if self.filas >= BANDA {
                self.soltar_banda();
            }
        }
        Ok(())
    }

    fn terminar_pagina(&mut self, s: &mut Vec<u8>) -> Result<(), ErrorFormato> {
        self.soltar_banda();
        for _ in 0..self.opciones.copias() {
            s.extend_from_slice(&self.pagina);
            s.extend_from_slice(&[0x1D, b'V', 66, 0]);
        }
        self.pagina.clear();
        Ok(())
    }

    fn terminar(&mut self, _s: &mut Vec<u8>) -> Result<(), ErrorFormato> {
        Ok(())
    }
}
