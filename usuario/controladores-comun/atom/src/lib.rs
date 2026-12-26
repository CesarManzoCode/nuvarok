//! El BIOS de video (formato ATOM de AMD): validación de la imagen, sus tablas
//! de datos y el intérprete de sus tablas de órdenes. No sabe nada del
//! aparato salvo lo que la propia imagen dice; los registros los toca por
//! `Registros`. Declaración: `docs/declaraciones/video-atom.md`.
//! Lo comparten los módulos de las gráficas AMD.

#![no_std]

extern crate alloc;

mod datos;
mod instruccion;
mod interprete;
mod ordenes;
mod prueba;

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

pub use pantalla::{Falla, R};

pub use datos::{
    Conector, Ddc, Gpio, Hpd, InfoFirmware, InfoIntegrada, InfoPantalla, InfoSmu, ReservaFirmware,
    TipoConector,
};
pub use ordenes::{
    AccionCodificador, AccionTransmisor, Codificador, ModoSenal, Orden, RelojPixel, TiemposCrtc,
    Transmisor,
};
pub use prueba::probar;

/// Lo que las órdenes necesitan de la gráfica.
pub trait Registros {
    /// Por dirección absoluta en palabras de 32 bits (la que usan las tablas).
    fn leer_absoluto(&self, palabra: u32) -> u32;
    fn escribir_absoluto(&self, palabra: u32, valor: u32);
    /// Espera ocupada con precisión de microsegundos.
    fn pausa_us(&self, us: u64);
}

/// Bytes de la memoria de trabajo del intérprete cuando las tablas no reservan otra.
const BYTES_MARCADOR: usize = 20 * 1024;

/// Una tabla de datos de la imagen.
#[derive(Clone, Copy, Debug)]
pub struct TablaDatos<'a> {
    /// La tabla entera, con su cabecera de 4 bytes.
    pub bytes: &'a [u8],
    pub formato: u8,
    pub contenido: u8,
}

/// Lecturas con límite sobre la imagen; todo en orden de bytes del formato (little endian).
#[derive(Clone, Copy)]
pub struct Imagen<'a>(pub &'a [u8]);

impl Imagen<'_> {
    pub fn u8(&self, en: usize) -> R<u8> {
        self.0.get(en).copied().ok_or_else(|| self.fuera(en, 1))
    }

    pub fn u16(&self, en: usize) -> R<u16> {
        match self.0.get(en..en.saturating_add(2)) {
            Some(b) => Ok(u16::from_le_bytes([b[0], b[1]])),
            None => Err(self.fuera(en, 2)),
        }
    }

    pub fn u32(&self, en: usize) -> R<u32> {
        match self.0.get(en..en.saturating_add(4)) {
            Some(b) => Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]])),
            None => Err(self.fuera(en, 4)),
        }
    }

    fn fuera(&self, en: usize, largo: usize) -> Falla {
        Falla::nueva(alloc::format!(
            "BIOS de video: {} bytes en {:#x} caen fuera de la imagen ({:#x})",
            largo,
            en,
            self.0.len()
        ))
    }
}

/// El BIOS de video de una gráfica, con el estado que sus tablas conservan.
pub struct Atom {
    rom: Vec<u8>,
    /// Dónde empiezan la tabla maestra de órdenes y la de datos.
    ordenes: usize,
    datos: usize,
    /// Programas de E/S indirecta: dónde empieza el de cada número (0: ninguno).
    indirectos: [u16; 256],
    /// La «memoria del marcador»: zona de trabajo que las órdenes leen y escriben.
    marcador: Vec<u32>,
}

impl Atom {
    pub fn nuevo(rom: &[u8]) -> R<Atom> {
        let cruda = Imagen(rom);
        if rom.len() < 0x100 || cruda.u16(0)? != 0xAA55 {
            return Err(Falla::nueva(alloc::format!(
                "BIOS de video: no empieza con la firma de ROM 55 AA ({} bytes, empieza {:02x?})",
                rom.len(),
                &rom[..rom.len().min(4)]
            )));
        }
        let largo = usize::from(rom[2]) * 512;
        if largo < 0x100 || largo > rom.len() {
            return Err(Falla::nueva(alloc::format!(
                "BIOS de video: dice medir {} bytes y hay {}",
                largo,
                rom.len()
            )));
        }
        let suma = rom[..largo].iter().fold(0u8, |s, b| s.wrapping_add(*b));
        if suma != 0 {
            return Err(Falla::nueva(alloc::format!(
                "BIOS de video: la suma de sus {} bytes da {:#04x} y debe dar 0: imagen dañada",
                largo,
                suma
            )));
        }
        let rom = rom[..largo].to_vec();
        let imagen = Imagen(&rom);
        if rom.get(0x30..0x3A) != Some(b" 761295520") {
            return Err(Falla::nueva("BIOS de video: falta la firma de AMD en 0x30"));
        }
        let cabecera = usize::from(imagen.u16(0x48)?);
        if rom.get(cabecera + 4..cabecera + 8) != Some(b"ATOM") {
            return Err(Falla::nueva(alloc::format!(
                "BIOS de video: no hay cabecera ATOM en {:#x}",
                cabecera
            )));
        }
        let ordenes = usize::from(imagen.u16(cabecera + 0x1E)?);
        let datos = usize::from(imagen.u16(cabecera + 0x20)?);
        for (nombre, tabla) in [("órdenes", ordenes), ("datos", datos)] {
            let largo = usize::from(imagen.u16(tabla)?);
            if largo < 4 || tabla + largo > rom.len() {
                return Err(Falla::nueva(alloc::format!(
                    "BIOS de video: la tabla maestra de {} en {:#x} dice medir {}",
                    nombre,
                    tabla,
                    largo
                )));
            }
        }
        let mut atom = Atom {
            rom,
            ordenes,
            datos,
            indirectos: [0; 256],
            marcador: vec![0; BYTES_MARCADOR / 4],
        };
        atom.indirectos = atom.indexar_indirectos()?;
        Ok(atom)
    }

    /// La cadena de identificación del fabricante (p. ej. `113-CEZANNE-018`).
    pub fn nombre(&self) -> String {
        // La cabecera guarda en 0x6E dónde empiezan las cadenas.
        let inicio = Imagen(&self.rom).u16(0x6E).map(usize::from).unwrap_or(self.rom.len());
        self.rom
            .get(inicio..)
            .unwrap_or(&[])
            .iter()
            .take(64)
            .take_while(|b| (b' '..0x7F).contains(*b))
            .map(|&b| char::from(b))
            .collect()
    }

    /// Cuántas órdenes y tablas de datos hay en las tablas maestras.
    fn cuantas(&self, maestra: usize) -> usize {
        Imagen(&self.rom).u16(maestra).map(|l| usize::from(l).saturating_sub(4) / 2).unwrap_or(0)
    }

    /// Posición de la entrada `indice` de una tabla maestra, o 0 si no está.
    fn entrada(&self, maestra: usize, indice: usize) -> usize {
        if indice >= self.cuantas(maestra) {
            return 0;
        }
        Imagen(&self.rom).u16(maestra + 4 + 2 * indice).map(usize::from).unwrap_or(0)
    }

    /// La tabla de datos número `indice`, si la imagen la trae.
    pub fn tabla_datos(&self, indice: usize) -> R<TablaDatos<'_>> {
        let en = self.entrada(self.datos, indice);
        if en == 0 {
            return Err(Falla::nueva(alloc::format!("BIOS de video: no trae la tabla de datos {}", indice)));
        }
        let imagen = Imagen(&self.rom);
        let largo = usize::from(imagen.u16(en)?);
        match self.rom.get(en..en + largo) {
            Some(bytes) if largo >= 4 => Ok(TablaDatos { bytes, formato: bytes[2], contenido: bytes[3] }),
            _ => Err(Falla::nueva(alloc::format!(
                "BIOS de video: la tabla de datos {} en {:#x} dice medir {}",
                indice, en, largo
            ))),
        }
    }

    /// Formato y revisión de una orden, o `None` si esta imagen no la trae.
    pub fn revision_orden(&self, orden: Orden) -> Option<(u8, u8)> {
        let en = self.entrada(self.ordenes, orden.indice());
        if en == 0 {
            return None;
        }
        let imagen = Imagen(&self.rom);
        Some((imagen.u8(en + 2).ok()?, imagen.u8(en + 3).ok()?))
    }

    /// Ejecuta una tabla de órdenes. `parametros` son las palabras del espacio
    /// de parámetros: se le pasan a la tabla y al volver traen lo que escribió.
    pub fn ejecutar(&mut self, regs: &dyn Registros, tabla: Orden, parametros: &mut [u32]) -> R<()> {
        let indice = tabla.indice();
        if self.entrada(self.ordenes, indice) == 0 {
            return Err(Falla::nueva(alloc::format!(
                "BIOS de video: no trae la orden {} ({})",
                indice,
                tabla.nombre()
            )));
        }
        interprete::ejecutar(self, regs, indice, parametros)
            .map_err(|f| Falla::nueva(alloc::format!("orden {} ({}): {}", indice, tabla.nombre(), f)))
    }

    /// La zona de trabajo de las órdenes (datos de I2C y AUX van por aquí).
    pub fn marcador(&mut self) -> &mut [u32] {
        &mut self.marcador
    }
}
