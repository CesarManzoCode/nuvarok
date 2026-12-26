//! PDF mínimo (ISO 32000): el catálogo, el árbol de páginas, y por página su
//! contenido. `Escritor` lleva los desplazamientos para la tabla `xref`; lo usan las
//! páginas de imagen (`PdfImagenes`) y las de texto (`texto`).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::empaque::packbits;
use crate::postscript::puntos;
use crate::{ErrorFormato, Motor, Opciones, Pagina, Pixel};

/// Objetos 1 (catálogo) y 2 (árbol de páginas): se escriben al final.
const CATALOGO: u32 = 1;
const PAGINAS: u32 = 2;

pub(crate) struct Escritor {
    /// Bytes escritos hasta ahora en todo el documento.
    escritos: u64,
    /// Dónde empieza cada objeto, por número menos 1.
    objetos: Vec<u64>,
    paginas: Vec<u32>,
}

impl Escritor {
    pub(crate) fn nuevo() -> Escritor {
        Escritor { escritos: 0, objetos: alloc::vec![0, 0], paginas: Vec::new() }
    }

    pub(crate) fn poner(&mut self, s: &mut Vec<u8>, datos: &[u8]) {
        s.extend_from_slice(datos);
        self.escritos = self.escritos.saturating_add(datos.len() as u64);
    }

    pub(crate) fn texto(&mut self, s: &mut Vec<u8>, t: &str) {
        self.poner(s, t.as_bytes());
    }

    pub(crate) fn cabecera(&mut self, s: &mut Vec<u8>) {
        // La segunda línea, con bytes altos, avisa que el archivo es binario.
        self.poner(s, b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n");
    }

    /// Reserva el número del objeto siguiente.
    pub(crate) fn reservar(&mut self) -> u32 {
        self.objetos.push(0);
        self.objetos.len() as u32
    }

    pub(crate) fn abrir(&mut self, s: &mut Vec<u8>, n: u32) {
        if let Some(x) = (n as usize).checked_sub(1).and_then(|i| self.objetos.get_mut(i)) {
            *x = self.escritos;
        }
        self.texto(s, &format!("{} 0 obj\n", n));
    }

    pub(crate) fn cerrar(&mut self, s: &mut Vec<u8>) {
        self.texto(s, "endobj\n");
    }

    /// Una página de `ancho`×`alto` puntos, con su contenido y sus recursos.
    pub(crate) fn pagina(&mut self, s: &mut Vec<u8>, ancho: u32, alto: u32, recursos: &str, contenido: u32) {
        let n = self.reservar();
        self.abrir(s, n);
        self.texto(
            s,
            &format!(
                "<< /Type /Page /Parent {} 0 R /MediaBox [0 0 {} {}] /Resources << {} >> /Contents {} 0 R >>\n",
                PAGINAS, ancho, alto, recursos, contenido
            ),
        );
        self.cerrar(s);
        self.paginas.push(n);
    }

    /// Un flujo sin comprimir, en un objeto nuevo.
    pub(crate) fn flujo(&mut self, s: &mut Vec<u8>, datos: &[u8]) -> u32 {
        let n = self.reservar();
        self.abrir(s, n);
        self.texto(s, &format!("<< /Length {} >>\nstream\n", datos.len()));
        self.poner(s, datos);
        self.texto(s, "\nendstream\n");
        self.cerrar(s);
        n
    }

    pub(crate) fn terminar(&mut self, s: &mut Vec<u8>) {
        self.abrir(s, CATALOGO);
        self.texto(s, &format!("<< /Type /Catalog /Pages {} 0 R >>\n", PAGINAS));
        self.cerrar(s);
        self.abrir(s, PAGINAS);
        let hijos: Vec<String> = self.paginas.iter().map(|n| format!("{} 0 R", n)).collect();
        self.texto(s, &format!("<< /Type /Pages /Count {} /Kids [{}] >>\n", hijos.len(), hijos.join(" ")));
        self.cerrar(s);
        let tabla = self.escritos;
        let n = self.objetos.len().saturating_add(1);
        self.texto(s, &format!("xref\n0 {}\n0000000000 65535 f \n", n));
        for i in 0..self.objetos.len() {
            let desde = self.objetos.get(i).copied().unwrap_or(0);
            self.texto(s, &format!("{:010} 00000 n \n", desde));
        }
        self.texto(s, &format!("trailer\n<< /Size {} /Root {} 0 R >>\nstartxref\n{}\n%%EOF\n", n, CATALOGO, tabla));
    }
}

/// Un documento de páginas que son imágenes, con `RunLengthDecode`. La imagen sale
/// a medida que entran las filas; su largo va en un objeto aparte, al cerrarla.
pub struct PdfImagenes {
    opciones: Opciones,
    escritor: Escritor,
    imagen: u32,
    largo: u32,
    bytes: u64,
    pagina: Option<Pagina>,
    comprimida: Vec<u8>,
}

impl PdfImagenes {
    pub(crate) fn nuevo(opciones: Opciones) -> PdfImagenes {
        PdfImagenes { opciones, escritor: Escritor::nuevo(), imagen: 0, largo: 0, bytes: 0, pagina: None, comprimida: Vec::new() }
    }
}

impl Motor for PdfImagenes {
    fn pixel(&self, origen: Pixel, opciones: &Opciones) -> Pixel {
        if opciones.color { origen } else { Pixel::Gris8 }
    }

    fn empezar(&mut self, pagina: &Pagina, primera: bool, s: &mut Vec<u8>) -> Result<(), ErrorFormato> {
        if primera {
            self.escritor.cabecera(s);
        }
        self.imagen = self.escritor.reservar();
        self.largo = self.escritor.reservar();
        self.bytes = 0;
        self.pagina = Some(*pagina);
        let espacio = if pagina.pixel == Pixel::Rgb8 { "/DeviceRGB" } else { "/DeviceGray" };
        self.escritor.abrir(s, self.imagen);
        self.escritor.texto(
            s,
            &format!(
                "<< /Type /XObject /Subtype /Image /Width {} /Height {} /ColorSpace {} /BitsPerComponent 8 /Filter /RunLengthDecode /Length {} 0 R >>\nstream\n",
                pagina.ancho, pagina.alto, espacio, self.largo
            ),
        );
        Ok(())
    }

    fn fila(&mut self, fila: &[u8], s: &mut Vec<u8>) -> Result<(), ErrorFormato> {
        self.comprimida.clear();
        packbits(fila, &mut self.comprimida);
        self.bytes = self.bytes.saturating_add(self.comprimida.len() as u64);
        self.escritor.poner(s, &self.comprimida);
        Ok(())
    }

    fn terminar_pagina(&mut self, s: &mut Vec<u8>) -> Result<(), ErrorFormato> {
        let Some(pagina) = self.pagina.take() else { return Ok(()) };
        self.escritor.poner(s, &[128]);
        self.bytes = self.bytes.saturating_add(1);
        self.escritor.texto(s, "\nendstream\n");
        self.escritor.cerrar(s);
        self.escritor.abrir(s, self.largo);
        self.escritor.texto(s, &format!("{}\n", self.bytes));
        self.escritor.cerrar(s);
        let imagen_alto = (u64::from(pagina.alto) * 72 / u64::from(pagina.ppp)) as u32;
        let (ancho, alto) = match self.opciones.papel.puntos() {
            (a, 0) => (a, imagen_alto),
            x => x,
        };
        let abajo = i64::from(alto) - i64::from(imagen_alto);
        let dibujo = format!(
            "q {} 0 0 {} 0 {} cm /Im Do Q",
            puntos(pagina.ancho, pagina.ppp),
            puntos(pagina.alto, pagina.ppp),
            abajo
        );
        let contenido = self.escritor.flujo(s, dibujo.as_bytes());
        let recursos = format!("/XObject << /Im {} 0 R >>", self.imagen);
        self.escritor.pagina(s, ancho, alto, &recursos, contenido);
        Ok(())
    }

    fn terminar(&mut self, s: &mut Vec<u8>) -> Result<(), ErrorFormato> {
        self.escritor.terminar(s);
        Ok(())
    }
}
