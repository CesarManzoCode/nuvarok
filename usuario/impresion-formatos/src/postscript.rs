//! PostScript niveles 2 y 3 (Adobe, *PostScript Language Reference*): cada página es
//! una imagen que el intérprete lee del propio archivo, en `RunLengthDecode` sobre
//! `ASCII85Decode` (los dos filtros son del nivel 2, así que el texto es el mismo en
//! los dos; cambia el nivel que se declara).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::empaque::{Ascii85, packbits};
use crate::{Duplex, ErrorFormato, Motor, Opciones, Pagina, Pixel};

pub struct PostScript {
    opciones: Opciones,
    nivel: u8,
    paginas: u32,
    codificado: Ascii85,
    comprimida: Vec<u8>,
}

impl PostScript {
    pub(crate) fn nuevo(opciones: Opciones, nivel: u8) -> PostScript {
        PostScript { opciones, nivel, paginas: 0, codificado: Ascii85::default(), comprimida: Vec::new() }
    }
}

/// `px` píxeles a `ppp`, en puntos con tres decimales.
pub(crate) fn puntos(px: u32, ppp: u32) -> String {
    let milesimas = u64::from(px) * 72_000 / u64::from(ppp.max(1));
    format!("{}.{:03}", milesimas / 1000, milesimas % 1000)
}

impl Motor for PostScript {
    fn pixel(&self, origen: Pixel, opciones: &Opciones) -> Pixel {
        if opciones.color { origen } else { Pixel::Gris8 }
    }

    fn empezar(&mut self, pagina: &Pagina, primera: bool, s: &mut Vec<u8>) -> Result<(), ErrorFormato> {
        let mut p = |t: &str| s.extend_from_slice(t.as_bytes());
        if primera {
            p(&format!("%!PS-Adobe-3.0\n%%LanguageLevel: {}\n%%Pages: (atend)\n%%EndComments\n", self.nivel));
        }
        self.paginas = self.paginas.saturating_add(1);
        let (ancho_papel, alto_papel) = match self.opciones.papel.puntos() {
            (a, 0) => (a, (u64::from(pagina.alto) * 72 / u64::from(pagina.ppp)) as u32),
            x => x,
        };
        let (duplex, corto) = match self.opciones.duplex {
            Duplex::Una => (false, false),
            Duplex::BordeLargo => (true, false),
            Duplex::BordeCorto => (true, true),
        };
        p(&format!("%%Page: {} {}\n", self.paginas, self.paginas));
        p(&format!(
            "<< /PageSize [{} {}] /Duplex {} /Tumble {} /NumCopies {} >> setpagedevice\nsave\n",
            ancho_papel,
            alto_papel,
            duplex,
            corto,
            self.opciones.copias()
        ));
        // La imagen va arriba a la izquierda, a su tamaño.
        let alto_milesimas = u64::from(pagina.alto) * 72_000 / u64::from(pagina.ppp);
        let abajo = i64::from(alto_papel) * 1000 - alto_milesimas.min(i64::MAX as u64) as i64;
        let signo = if abajo < 0 { "-" } else { "" };
        let abajo = abajo.unsigned_abs();
        p(&format!("0 {}{}.{:03} translate\n", signo, abajo / 1000, abajo % 1000));
        p(&format!("{} {} scale\n", puntos(pagina.ancho, pagina.ppp), puntos(pagina.alto, pagina.ppp)));
        let (espacio, decode) =
            if pagina.pixel == Pixel::Rgb8 { ("/DeviceRGB", "[0 1 0 1 0 1]") } else { ("/DeviceGray", "[0 1]") };
        p(&format!(
            "{} setcolorspace\n<< /ImageType 1 /Width {} /Height {} /BitsPerComponent 8 /Decode {}\n/ImageMatrix [{} 0 0 -{} 0 {}]\n/DataSource currentfile /ASCII85Decode filter /RunLengthDecode filter >> image\n",
            espacio, pagina.ancho, pagina.alto, decode, pagina.ancho, pagina.alto, pagina.alto
        ));
        self.codificado = Ascii85::default();
        Ok(())
    }

    fn fila(&mut self, fila: &[u8], s: &mut Vec<u8>) -> Result<(), ErrorFormato> {
        self.comprimida.clear();
        packbits(fila, &mut self.comprimida);
        self.codificado.escribir(&self.comprimida, s);
        Ok(())
    }

    fn terminar_pagina(&mut self, s: &mut Vec<u8>) -> Result<(), ErrorFormato> {
        // 128 cierra el RunLengthDecode.
        self.codificado.escribir(&[128], s);
        self.codificado.terminar(s);
        s.extend_from_slice(b"restore\nshowpage\n");
        Ok(())
    }

    fn terminar(&mut self, s: &mut Vec<u8>) -> Result<(), ErrorFormato> {
        s.extend_from_slice(format!("%%Trailer\n%%Pages: {}\n%%EOF\n", self.paginas).as_bytes());
        Ok(())
    }
}
