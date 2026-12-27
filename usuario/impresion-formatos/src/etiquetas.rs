//! Impresoras de etiquetas: ZPL II (Zebra) y EPL2 (Eltron/Zebra), como imagen; y
//! texto, códigos de barras y QR con las órdenes de ZPL (`EtiquetaZpl`).
//!
//! En ZPL un bit en 1 es negro (`^GF`, en hexadecimal); en EPL2 un bit en 0 es negro
//! (`GW`, en binario).

use alloc::format;
use alloc::vec::Vec;

use crate::tramado::{Metodo, Tramador};
use crate::{ErrorFormato, Motor, Opciones, Pagina, Pixel};

/// Lo más que lleva un campo `^GF`.
const MAXIMO_GF: usize = 99_999;

/// Lo común: la imagen de 1 bit de la página, tramada con matriz (bordes nítidos).
struct Puntos {
    tramador: Option<Tramador>,
    imagen: Vec<u8>,
    ancho_bytes: usize,
    alto: u32,
    tonos: Vec<u8>,
    bits: Vec<u8>,
}

impl Puntos {
    fn nuevo() -> Puntos {
        Puntos { tramador: None, imagen: Vec::new(), ancho_bytes: 0, alto: 0, tonos: Vec::new(), bits: Vec::new() }
    }

    fn empezar(&mut self, pagina: &Pagina) -> Result<(), ErrorFormato> {
        self.ancho_bytes = Tramador::bytes(pagina.ancho as usize);
        // Una etiqueta se guarda entera: se pone un tope de 16 MiB.
        if self.ancho_bytes > MAXIMO_GF || (self.ancho_bytes as u64) * u64::from(pagina.alto) > 16 << 20 {
            return Err(ErrorFormato(format!("{}×{} puntos es demasiado para una etiqueta", pagina.ancho, pagina.alto)));
        }
        self.alto = pagina.alto;
        self.tramador = Some(Tramador::nuevo(Metodo::Ordenado, pagina.ancho as usize));
        self.imagen.clear();
        Ok(())
    }

    fn fila(&mut self, fila: &[u8]) {
        if let Some(t) = self.tramador.as_mut() {
            t.fila_gris(fila, &mut self.tonos, &mut self.bits);
            self.imagen.extend_from_slice(&self.bits);
        }
    }
}

pub struct Zpl {
    opciones: Opciones,
    puntos: Puntos,
    ancho: u32,
}

impl Zpl {
    pub(crate) fn nuevo(opciones: Opciones) -> Zpl {
        Zpl { opciones, puntos: Puntos::nuevo(), ancho: 0 }
    }
}

impl Motor for Zpl {
    fn pixel(&self, _origen: Pixel, _opciones: &Opciones) -> Pixel {
        Pixel::Gris8
    }

    fn empezar(&mut self, pagina: &Pagina, _primera: bool, _s: &mut Vec<u8>) -> Result<(), ErrorFormato> {
        self.ancho = pagina.ancho;
        self.puntos.empezar(pagina)
    }

    fn fila(&mut self, fila: &[u8], _s: &mut Vec<u8>) -> Result<(), ErrorFormato> {
        self.puntos.fila(fila);
        Ok(())
    }

    fn terminar_pagina(&mut self, s: &mut Vec<u8>) -> Result<(), ErrorFormato> {
        const HEX: &[u8; 16] = b"0123456789ABCDEF";
        let ab = self.puntos.ancho_bytes.max(1);
        s.extend_from_slice(format!("^XA^PW{}^LL{}\n", self.ancho, self.puntos.alto).as_bytes());
        // En varios campos, de filas enteras, para no pasar el máximo de cada uno.
        let por_campo = (MAXIMO_GF / ab).max(1) * ab;
        let mut y = 0usize;
        for trozo in self.puntos.imagen.chunks(por_campo) {
            s.extend_from_slice(format!("^FO0,{}^GFA,{},{},{},", y, trozo.len(), trozo.len(), ab).as_bytes());
            for &b in trozo {
                s.push(HEX[usize::from(b >> 4)]);
                s.push(HEX[usize::from(b & 15)]);
            }
            s.extend_from_slice(b"^FS\n");
            y += trozo.len() / ab;
        }
        s.extend_from_slice(format!("^PQ{}^XZ\n", self.opciones.copias()).as_bytes());
        Ok(())
    }

    fn terminar(&mut self, _s: &mut Vec<u8>) -> Result<(), ErrorFormato> {
        Ok(())
    }
}

pub struct Epl {
    opciones: Opciones,
    puntos: Puntos,
}

impl Epl {
    pub(crate) fn nuevo(opciones: Opciones) -> Epl {
        Epl { opciones, puntos: Puntos::nuevo() }
    }
}

impl Motor for Epl {
    fn pixel(&self, _origen: Pixel, _opciones: &Opciones) -> Pixel {
        Pixel::Gris8
    }

    fn empezar(&mut self, pagina: &Pagina, _primera: bool, _s: &mut Vec<u8>) -> Result<(), ErrorFormato> {
        self.puntos.empezar(pagina)
    }

    fn fila(&mut self, fila: &[u8], _s: &mut Vec<u8>) -> Result<(), ErrorFormato> {
        self.puntos.fila(fila);
        Ok(())
    }

    fn terminar_pagina(&mut self, s: &mut Vec<u8>) -> Result<(), ErrorFormato> {
        let ab = self.puntos.ancho_bytes.max(1);
        // `N` limpia la imagen; `q`, el ancho de la etiqueta en puntos.
        s.extend_from_slice(format!("\nN\nq{}\n", ab * 8).as_bytes());
        for (y, fila) in self.puntos.imagen.chunks(ab).enumerate() {
            if fila.iter().all(|&b| b == 0) {
                continue;
            }
            s.extend_from_slice(format!("GW0,{},{},1\n", y, ab).as_bytes());
            s.extend(fila.iter().map(|b| !b));
            s.push(b'\n');
        }
        s.extend_from_slice(format!("P{}\n", self.opciones.copias()).as_bytes());
        Ok(())
    }

    fn terminar(&mut self, _s: &mut Vec<u8>) -> Result<(), ErrorFormato> {
        Ok(())
    }
}

/// Una etiqueta ZPL armada con texto y códigos; las posiciones, en puntos.
pub struct EtiquetaZpl {
    bytes: Vec<u8>,
}

impl Default for EtiquetaZpl {
    fn default() -> EtiquetaZpl {
        EtiquetaZpl::nuevo()
    }
}

impl EtiquetaZpl {
    pub fn nuevo() -> EtiquetaZpl {
        // `^CI28`: el texto va en UTF-8.
        EtiquetaZpl { bytes: Vec::from(*b"^XA^CI28\n") }
    }

    /// El dato de un campo, con `^`, `~` y `_` en hexadecimal (`^FH`).
    fn dato(&mut self, prefijo: &str, dato: &str) {
        self.bytes.extend_from_slice(b"^FH_^FD");
        self.bytes.extend_from_slice(prefijo.as_bytes());
        for &b in dato.as_bytes() {
            if matches!(b, b'^' | b'~' | b'_') || b < 0x20 {
                self.bytes.extend_from_slice(format!("_{:02X}", b).as_bytes());
            } else {
                self.bytes.push(b);
            }
        }
        self.bytes.extend_from_slice(b"^FS\n");
    }

    fn en(&mut self, x: u32, y: u32) {
        self.bytes.extend_from_slice(format!("^FO{},{}", x, y).as_bytes());
    }

    pub fn texto(&mut self, x: u32, y: u32, alto: u32, texto: &str) {
        self.en(x, y);
        self.bytes.extend_from_slice(format!("^A0N,{},{}", alto, alto).as_bytes());
        self.dato("", texto);
    }

    pub fn code128(&mut self, x: u32, y: u32, alto: u32, dato: &str) {
        self.en(x, y);
        self.bytes.extend_from_slice(format!("^BY2^BCN,{},Y,N,N", alto.clamp(1, 32000)).as_bytes());
        self.dato("", dato);
    }

    /// QR modelo 2 con corrección `Q` y entrada automática; `aumento` de 1 a 100.
    pub fn qr(&mut self, x: u32, y: u32, aumento: u32, dato: &str) {
        self.en(x, y);
        self.bytes.extend_from_slice(format!("^BQN,2,{}", aumento.clamp(1, 100)).as_bytes());
        self.dato("QA,", dato);
    }

    pub fn terminar(mut self, copias: u16) -> Vec<u8> {
        self.bytes.extend_from_slice(format!("^PQ{}^XZ\n", copias.max(1)).as_bytes());
        self.bytes
    }
}
