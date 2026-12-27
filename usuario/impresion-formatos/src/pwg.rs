//! PWG Raster (PWG 5102.4) y Apple Raster («URF»).
//!
//! Los dos comparten la compresión por línea: un byte con cuántas veces se repite la
//! línea menos uno, y sus píxeles en corridas (`n - 1` y el píxel repetido `n` veces;
//! `257 - n` y `n` píxeles sueltos). Cambian los encabezados: PWG lleva la palabra
//! `RaS2` y 1796 bytes por página; URF, `UNIRAST`, la cuenta de páginas y 32 bytes.
//!
//! En el reverso de una hoja, la impresora puede pedir la imagen espejada o de abajo
//! arriba (`Reverso`): lo segundo obliga a guardar la página comprimida y soltarla al
//! cerrarla.

use alloc::vec::Vec;

use crate::{Calidad, Duplex, ErrorFormato, Motor, Opciones, Pagina, Pixel, Reverso};

const LARGO_PWG: usize = 1796;
const LARGO_URF: usize = 32;

pub struct Raster {
    opciones: Opciones,
    urf: bool,
    bytes_pixel: usize,
    /// La línea que se está repitiendo, sin comprimir, y cuántas van.
    anterior: Vec<u8>,
    repetidas: u32,
    paginas: u32,
    espejo: bool,
    invertida: bool,
    /// Con `invertida`, las líneas ya comprimidas de la página.
    guardadas: Vec<Vec<u8>>,
    linea: Vec<u8>,
}

impl Raster {
    pub(crate) fn pwg(opciones: Opciones) -> Raster {
        Raster::nuevo(opciones, false)
    }

    pub(crate) fn urf(opciones: Opciones) -> Raster {
        Raster::nuevo(opciones, true)
    }

    fn nuevo(opciones: Opciones, urf: bool) -> Raster {
        Raster {
            opciones,
            urf,
            bytes_pixel: 1,
            anterior: Vec::new(),
            repetidas: 0,
            paginas: 0,
            espejo: false,
            invertida: false,
            guardadas: Vec::new(),
            linea: Vec::new(),
        }
    }

    /// (espejada, de abajo arriba) para la página `n`, contando desde 0
    /// (tabla 9 de PWG 5102.4).
    fn transformacion(&self, n: u32) -> (bool, bool) {
        if n % 2 == 0 {
            return (false, false);
        }
        match (self.opciones.duplex, self.opciones.reverso) {
            (Duplex::Una, _) => (false, false),
            (Duplex::BordeLargo, Reverso::Volteado) => (false, true),
            (Duplex::BordeLargo, Reverso::Girado) => (true, true),
            (Duplex::BordeCorto, Reverso::Volteado) => (true, false),
            (Duplex::BordeCorto, Reverso::VolteoManual) => (true, true),
            _ => (false, false),
        }
    }

    fn encabezado_pwg(&self, pagina: &Pagina, salida: &mut Vec<u8>) {
        let mut h = [0u8; LARGO_PWG];
        let mut poner = |en: usize, v: u32| {
            if let Some(x) = h.get_mut(en..en + 4) {
                x.copy_from_slice(&v.to_be_bytes());
            }
        };
        let puntos = |px: u32| (u64::from(px) * 72 / u64::from(pagina.ppp)) as u32;
        let color = pagina.pixel == Pixel::Rgb8;
        let bpp = pagina.pixel.bytes() as u32;
        poner(272, u32::from(self.opciones.duplex != Duplex::Una));
        poner(276, pagina.ppp);
        poner(280, pagina.ppp);
        poner(340, u32::from(self.opciones.copias()));
        poner(352, puntos(pagina.ancho));
        poner(356, puntos(pagina.alto));
        poner(368, u32::from(self.opciones.duplex == Duplex::BordeCorto));
        poner(372, pagina.ancho);
        poner(376, pagina.alto);
        poner(384, 8);
        poner(388, 8 * bpp);
        poner(392, pagina.ancho.saturating_mul(bpp));
        // ColorSpace: 18 sGray, 19 sRGB; NumColors.
        poner(400, if color { 19 } else { 18 });
        poner(420, bpp);
        // CrossFeedTransform y FeedTransform: 1 o -1.
        poner(456, if self.espejo { u32::MAX } else { 1 });
        poner(460, if self.invertida { u32::MAX } else { 1 });
        poner(480, 0x00FF_FFFF);
        poner(484, match self.opciones.calidad {
            Calidad::Borrador => 3,
            Calidad::Normal => 4,
            Calidad::Alta => 5,
        });
        h[..9].copy_from_slice(b"PwgRaster");
        // PageSizeName, hasta 63 bytes y el cero.
        let nombre = self.opciones.papel.pwg().as_bytes();
        let n = nombre.len().min(63);
        h[1732..1732 + n].copy_from_slice(&nombre[..n]);
        salida.extend_from_slice(&h);
    }

    fn encabezado_urf(&self, pagina: &Pagina, salida: &mut Vec<u8>) {
        let mut h = [0u8; LARGO_URF];
        h[0] = (8 * pagina.pixel.bytes()) as u8;
        // Espacio de color: 0 gris (SW), 1 sRGB.
        h[1] = u8::from(pagina.pixel == Pixel::Rgb8);
        // 1 una cara, 2 doble cara por el borde corto, 3 por el largo.
        h[2] = match self.opciones.duplex {
            Duplex::Una => 1,
            Duplex::BordeCorto => 2,
            Duplex::BordeLargo => 3,
        };
        h[3] = match self.opciones.calidad {
            Calidad::Borrador => 3,
            Calidad::Normal => 4,
            Calidad::Alta => 5,
        };
        h[12..16].copy_from_slice(&pagina.ancho.to_be_bytes());
        h[16..20].copy_from_slice(&pagina.alto.to_be_bytes());
        h[20..24].copy_from_slice(&pagina.ppp.to_be_bytes());
        salida.extend_from_slice(&h);
    }

    /// Comprime la línea que se venía repitiendo y la saca (o la guarda).
    fn soltar_linea(&mut self, salida: &mut Vec<u8>) {
        if self.repetidas == 0 {
            return;
        }
        self.linea.clear();
        self.linea.push((self.repetidas - 1) as u8);
        comprimir_linea(&self.anterior, self.bytes_pixel, &mut self.linea);
        self.repetidas = 0;
        if self.invertida {
            self.guardadas.push(self.linea.clone());
        } else {
            salida.extend_from_slice(&self.linea);
        }
    }
}

/// Las corridas de una línea, por píxeles de `b` bytes.
fn comprimir_linea(linea: &[u8], b: usize, salida: &mut Vec<u8>) {
    let n = linea.len() / b.max(1);
    let px = |i: usize| linea.get(i * b..(i + 1) * b).unwrap_or(&[]);
    let mut i = 0;
    while i < n {
        let mut iguales = 1;
        while iguales < 128 && i + iguales < n && px(i + iguales) == px(i) {
            iguales += 1;
        }
        if iguales > 1 || i + 1 == n {
            salida.push((iguales - 1) as u8);
            salida.extend_from_slice(px(i));
            i += iguales;
            continue;
        }
        // Sueltos: hasta donde dos seguidos sean iguales.
        let mut sueltos = 1;
        while sueltos < 128 && i + sueltos < n && !(i + sueltos + 1 < n && px(i + sueltos) == px(i + sueltos + 1)) {
            sueltos += 1;
        }
        // Un solo píxel suelto no se puede anunciar como tramo: va como corrida de 1.
        if sueltos == 1 {
            salida.push(0);
        } else {
            salida.push((257 - sueltos) as u8);
        }
        salida.extend_from_slice(linea.get(i * b..(i + sueltos) * b).unwrap_or(&[]));
        i += sueltos;
    }
}

impl Motor for Raster {
    fn pixel(&self, origen: Pixel, opciones: &Opciones) -> Pixel {
        if opciones.color { origen } else { Pixel::Gris8 }
    }

    fn empezar(&mut self, pagina: &Pagina, primera: bool, salida: &mut Vec<u8>) -> Result<(), ErrorFormato> {
        self.bytes_pixel = pagina.pixel.bytes();
        (self.espejo, self.invertida) = self.transformacion(self.paginas);
        if primera {
            if self.urf {
                // La cuenta de páginas en 0: no se sabe al empezar.
                salida.extend_from_slice(b"UNIRAST\0\0\0\0\0");
            } else {
                salida.extend_from_slice(b"RaS2");
            }
        }
        if self.urf {
            self.encabezado_urf(pagina, salida);
        } else {
            self.encabezado_pwg(pagina, salida);
        }
        self.repetidas = 0;
        self.guardadas.clear();
        Ok(())
    }

    fn fila(&mut self, fila: &[u8], salida: &mut Vec<u8>) -> Result<(), ErrorFormato> {
        let fila_final;
        let fila = if self.espejo {
            fila_final = fila.chunks_exact(self.bytes_pixel).rev().flatten().copied().collect::<Vec<u8>>();
            &fila_final[..]
        } else {
            fila
        };
        if self.repetidas > 0 && self.repetidas < 256 && self.anterior == fila {
            self.repetidas += 1;
            return Ok(());
        }
        self.soltar_linea(salida);
        self.anterior.clear();
        self.anterior.extend_from_slice(fila);
        self.repetidas = 1;
        Ok(())
    }

    fn terminar_pagina(&mut self, salida: &mut Vec<u8>) -> Result<(), ErrorFormato> {
        self.soltar_linea(salida);
        while let Some(l) = self.guardadas.pop() {
            salida.extend_from_slice(&l);
        }
        self.paginas = self.paginas.wrapping_add(1);
        Ok(())
    }

    fn terminar(&mut self, _salida: &mut Vec<u8>) -> Result<(), ErrorFormato> {
        Ok(())
    }
}
