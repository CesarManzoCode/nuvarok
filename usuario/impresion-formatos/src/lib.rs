//! Los lenguajes que entienden las impresoras: de páginas de píxeles (o de texto) a los
//! bytes que hay que mandarles. No sabe de cables ni de red: el servicio `impresion`
//! manda lo que aquí sale por donde toque.
//!
//! Una página entra **fila por fila** (una A4 a 600 ppp en color pasa de 100 MB) y la
//! salida se va escribiendo en el búfer que da quien llama, que puede vaciarlo entre
//! llamada y llamada. Las filas son de gris o de sRGB de 8 bits, con 0 = negro; cada
//! lenguaje las convierte a lo suyo (color, gris, o puntos de 1 bit tramados).
//!
//! Declaración: `docs/declaraciones/impresion-formatos.md`. Fuentes: I-108.

#![no_std]

extern crate alloc;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

pub mod color;
pub mod empaque;
pub mod escp;
pub mod escpos;
pub mod etiquetas;
pub mod papel;
pub mod pclxl;
pub mod pcl;
pub mod pdf;
pub mod postscript;
pub mod pwg;
pub mod texto;
pub mod tramado;

pub use papel::Papel;

/// Por qué no se pudo codificar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ErrorFormato(pub String);

impl fmt::Display for ErrorFormato {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Cómo viene cada píxel de una fila.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pixel {
    /// Un byte: 0 negro, 255 blanco.
    Gris8,
    /// Tres bytes: rojo, verde y azul (sRGB).
    Rgb8,
}

impl Pixel {
    pub fn bytes(self) -> usize {
        match self {
            Pixel::Gris8 => 1,
            Pixel::Rgb8 => 3,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Duplex {
    #[default]
    Una,
    /// Doble cara girando por el borde largo (como un libro).
    BordeLargo,
    /// Doble cara girando por el borde corto (como un bloc).
    BordeCorto,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Calidad {
    Borrador,
    #[default]
    Normal,
    Alta,
}

/// Cómo pide la impresora el reverso de una hoja a doble cara en raster
/// (`pwg-raster-document-sheet-back` de PWG 5102.4).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Reverso {
    #[default]
    Normal,
    Volteado,
    Girado,
    VolteoManual,
}

/// Lo que se pide de un trabajo.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Opciones {
    pub papel: Papel,
    /// `false` imprime en gris aunque las filas vengan en color.
    pub color: bool,
    pub duplex: Duplex,
    pub calidad: Calidad,
    /// Copias de cada página; 0 cuenta como 1.
    pub copias: u16,
    /// Solo cuenta en PWG y Apple Raster a doble cara.
    pub reverso: Reverso,
}

impl Opciones {
    pub fn copias(&self) -> u16 {
        self.copias.max(1)
    }
}

/// El tamaño de una página en píxeles y su resolución.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pagina {
    pub ancho: u32,
    pub alto: u32,
    /// Puntos por pulgada, iguales en los dos sentidos.
    pub ppp: u32,
    pub pixel: Pixel,
}

/// Lado máximo de una página, en píxeles.
pub const LADO_MAXIMO: u32 = 40_000;
pub const PPP_MAXIMO: u32 = 4800;

impl Pagina {
    pub fn comprobar(&self) -> Result<(), ErrorFormato> {
        if self.ancho == 0 || self.alto == 0 || self.ancho > LADO_MAXIMO || self.alto > LADO_MAXIMO {
            return Err(ErrorFormato(format!("página de {}×{} píxeles: cada lado va de 1 a {}", self.ancho, self.alto, LADO_MAXIMO)));
        }
        if self.ppp == 0 || self.ppp > PPP_MAXIMO {
            return Err(ErrorFormato(format!("{} puntos por pulgada: van de 1 a {}", self.ppp, PPP_MAXIMO)));
        }
        Ok(())
    }

    pub fn bytes_por_fila(&self) -> usize {
        (self.ancho as usize).saturating_mul(self.pixel.bytes())
    }
}

/// Los lenguajes que se saben escribir.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lenguaje {
    /// PWG Raster (IPP Everywhere).
    Pwg,
    /// Apple Raster, «URF» (AirPrint).
    Urf,
    /// PCL 5e: monocromo.
    Pcl5e,
    /// PCL 5c: color.
    Pcl5c,
    /// PCL 6, «PCL XL».
    PclXl,
    /// PostScript nivel 2.
    Ps2,
    /// PostScript nivel 3.
    Ps3,
    Pdf,
    /// ESC/P2 de Epson, en modo gráfico.
    EscP,
    /// ESC/POS: impresoras de tique.
    EscPos,
    /// ZPL II de Zebra.
    Zpl,
    /// EPL2 de Eltron/Zebra.
    Epl,
}

impl Lenguaje {
    pub const TODOS: [Lenguaje; 12] = [
        Lenguaje::Pwg,
        Lenguaje::Urf,
        Lenguaje::Pdf,
        Lenguaje::Ps3,
        Lenguaje::Ps2,
        Lenguaje::PclXl,
        Lenguaje::Pcl5c,
        Lenguaje::Pcl5e,
        Lenguaje::EscP,
        Lenguaje::EscPos,
        Lenguaje::Zpl,
        Lenguaje::Epl,
    ];

    pub fn nombre(self) -> &'static str {
        match self {
            Lenguaje::Pwg => "pwg",
            Lenguaje::Urf => "urf",
            Lenguaje::Pcl5e => "pcl5e",
            Lenguaje::Pcl5c => "pcl5c",
            Lenguaje::PclXl => "pclxl",
            Lenguaje::Ps2 => "ps2",
            Lenguaje::Ps3 => "ps3",
            Lenguaje::Pdf => "pdf",
            Lenguaje::EscP => "escp",
            Lenguaje::EscPos => "escpos",
            Lenguaje::Zpl => "zpl",
            Lenguaje::Epl => "epl",
        }
    }

    pub fn de_nombre(nombre: &str) -> Option<Lenguaje> {
        Lenguaje::TODOS.into_iter().find(|l| l.nombre().eq_ignore_ascii_case(nombre))
    }

    /// El tipo MIME con que se anuncia en IPP; `None` los que no tienen uno propio.
    pub fn mime(self) -> Option<&'static str> {
        match self {
            Lenguaje::Pwg => Some("image/pwg-raster"),
            Lenguaje::Urf => Some("image/urf"),
            Lenguaje::Pcl5e | Lenguaje::Pcl5c => Some("application/vnd.hp-PCL"),
            Lenguaje::PclXl => Some("application/vnd.hp-PCLXL"),
            Lenguaje::Ps2 | Lenguaje::Ps3 => Some("application/postscript"),
            Lenguaje::Pdf => Some("application/pdf"),
            Lenguaje::EscP | Lenguaje::EscPos | Lenguaje::Zpl | Lenguaje::Epl => None,
        }
    }

    /// Si puede imprimir en color.
    pub fn color(self) -> bool {
        matches!(self, Lenguaje::Pwg | Lenguaje::Urf | Lenguaje::Pcl5c | Lenguaje::PclXl | Lenguaje::Ps2 | Lenguaje::Ps3 | Lenguaje::Pdf | Lenguaje::EscP)
    }
}

/// Lo que implementa cada lenguaje. Recibe las filas ya en el formato que pidió.
pub(crate) trait Motor: Send {
    /// El formato de fila que quiere, sabiendo en qué viene y lo que se pidió.
    fn pixel(&self, origen: Pixel, opciones: &Opciones) -> Pixel;
    /// Lo que va antes de las filas; con `primera`, también el principio del trabajo.
    fn empezar(&mut self, pagina: &Pagina, primera: bool, salida: &mut Vec<u8>) -> Result<(), ErrorFormato>;
    fn fila(&mut self, fila: &[u8], salida: &mut Vec<u8>) -> Result<(), ErrorFormato>;
    fn terminar_pagina(&mut self, salida: &mut Vec<u8>) -> Result<(), ErrorFormato>;
    fn terminar(&mut self, salida: &mut Vec<u8>) -> Result<(), ErrorFormato>;
}

/// Un trabajo que se está escribiendo en un lenguaje.
///
/// Orden de las llamadas: por cada página `empezar_pagina`, sus `alto` filas y
/// `terminar_pagina`; al final `terminar`.
pub struct Codificador {
    motor: Box<dyn Motor>,
    opciones: Opciones,
    /// La página abierta, tal como la describió quien llama, y sus filas recibidas.
    abierta: Option<(Pagina, u32)>,
    pixel_motor: Pixel,
    paginas: u32,
    convertida: Vec<u8>,
}

impl Codificador {
    pub fn nuevo(lenguaje: Lenguaje, opciones: Opciones) -> Codificador {
        let motor: Box<dyn Motor> = match lenguaje {
            Lenguaje::Pwg => Box::new(pwg::Raster::pwg(opciones)),
            Lenguaje::Urf => Box::new(pwg::Raster::urf(opciones)),
            Lenguaje::Pcl5e => Box::new(pcl::Pcl5::nuevo(opciones, false)),
            Lenguaje::Pcl5c => Box::new(pcl::Pcl5::nuevo(opciones, true)),
            Lenguaje::PclXl => Box::new(pclxl::PclXl::nuevo(opciones)),
            Lenguaje::Ps2 => Box::new(postscript::PostScript::nuevo(opciones, 2)),
            Lenguaje::Ps3 => Box::new(postscript::PostScript::nuevo(opciones, 3)),
            Lenguaje::Pdf => Box::new(pdf::PdfImagenes::nuevo(opciones)),
            Lenguaje::EscP => Box::new(escp::EscP::nuevo(opciones)),
            Lenguaje::EscPos => Box::new(escpos::Imagenes::nuevo(opciones)),
            Lenguaje::Zpl => Box::new(etiquetas::Zpl::nuevo(opciones)),
            Lenguaje::Epl => Box::new(etiquetas::Epl::nuevo(opciones)),
        };
        Codificador { motor, opciones, abierta: None, pixel_motor: Pixel::Gris8, paginas: 0, convertida: Vec::new() }
    }

    pub fn empezar_pagina(&mut self, pagina: Pagina, salida: &mut Vec<u8>) -> Result<(), ErrorFormato> {
        pagina.comprobar()?;
        if self.abierta.is_some() {
            return Err(ErrorFormato(String::from("hay una página sin terminar")));
        }
        self.pixel_motor = self.motor.pixel(pagina.pixel, &self.opciones);
        let suya = Pagina { pixel: self.pixel_motor, ..pagina };
        self.motor.empezar(&suya, self.paginas == 0, salida)?;
        self.abierta = Some((pagina, 0));
        Ok(())
    }

    /// Una fila de `ancho` píxeles en el formato de la página.
    pub fn fila(&mut self, fila: &[u8], salida: &mut Vec<u8>) -> Result<(), ErrorFormato> {
        let Some((pagina, filas)) = self.abierta.as_mut() else {
            return Err(ErrorFormato(String::from("fila sin página abierta")));
        };
        if fila.len() != pagina.bytes_por_fila() {
            return Err(ErrorFormato(format!("fila de {} bytes: la página pide {}", fila.len(), pagina.bytes_por_fila())));
        }
        if *filas >= pagina.alto {
            return Err(ErrorFormato(format!("la página ya tiene sus {} filas", pagina.alto)));
        }
        *filas = filas.saturating_add(1);
        if pagina.pixel == self.pixel_motor {
            self.motor.fila(fila, salida)
        } else {
            color::convertir(fila, pagina.pixel, self.pixel_motor, &mut self.convertida);
            self.motor.fila(&self.convertida, salida)
        }
    }

    pub fn terminar_pagina(&mut self, salida: &mut Vec<u8>) -> Result<(), ErrorFormato> {
        let Some((pagina, filas)) = self.abierta else {
            return Err(ErrorFormato(String::from("no hay página abierta")));
        };
        if filas != pagina.alto {
            return Err(ErrorFormato(format!("la página se cierra con {} de sus {} filas", filas, pagina.alto)));
        }
        self.motor.terminar_pagina(salida)?;
        self.abierta = None;
        self.paginas = self.paginas.saturating_add(1);
        Ok(())
    }

    /// Cierra el trabajo. Sin ninguna página es un error.
    pub fn terminar(mut self, salida: &mut Vec<u8>) -> Result<u32, ErrorFormato> {
        if self.abierta.is_some() || self.paginas == 0 {
            return Err(ErrorFormato(String::from("el trabajo se cierra sin páginas o con una a medias")));
        }
        self.motor.terminar(salida)?;
        Ok(self.paginas)
    }
}
