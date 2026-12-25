//! La ficha de un módulo: lo que dice de sí en la sección `SECCION` de su
//! archivo, para que el paquete y el catálogo lo conozcan sin cargarlo.
//!
//! La arma `controlador::modulo!` al compilar: una cabecera, las reglas y los
//! nombres del firmware que puede pedir, uno por línea. No tiene punteros, así
//! que se lee igual del archivo que de la memoria.

use alloc::string::String;
use alloc::vec::Vec;

use crate::regla::Regla;
use crate::{Huella, LARGO_FAMILIA, LARGO_NOMBRE, Lector, de_fijo, fijo};

/// La sección del ELF donde va.
pub const SECCION: &str = ".nuvarok.modulo";
/// Con qué empieza (el número es la versión de la forma).
pub const FIRMA: [u8; 8] = *b"NVKMOD01";

#[repr(C)]
pub struct Cabecera {
    firma: [u8; 8],
    huella: Huella,
    nombre: [u8; LARGO_NOMBRE],
    familia: [u8; LARGO_FAMILIA],
    reglas: u32,
    largo_firmware: u32,
}

const LARGO_CABECERA: usize = 96;
const _: () = assert!(size_of::<Cabecera>() == LARGO_CABECERA);

/// La ficha tal como queda en el archivo: `R` reglas y `F` bytes de nombres de
/// firmware.
#[repr(C)]
pub struct Ficha<const R: usize, const F: usize> {
    cabecera: Cabecera,
    reglas: [Regla; R],
    firmware: [u8; F],
}

/// Bytes de los nombres de `lista`, cada uno con su salto de línea.
pub const fn largo_unido(lista: &[&str]) -> usize {
    let mut total = 0;
    let mut i = 0;
    while i < lista.len() {
        total += lista[i].len() + 1;
        i += 1;
    }
    total
}

const fn unir<const F: usize>(lista: &[&str]) -> [u8; F] {
    let mut todo = [0u8; F];
    let mut en = 0;
    let mut i = 0;
    while i < lista.len() {
        let b = lista[i].as_bytes();
        let mut k = 0;
        while k < b.len() {
            assert!(b[k] != b'\n', "un nombre de firmware no lleva saltos de línea");
            todo[en] = b[k];
            en += 1;
            k += 1;
        }
        todo[en] = b'\n';
        en += 1;
        i += 1;
    }
    todo
}

impl<const R: usize, const F: usize> Ficha<R, F> {
    /// `R` tiene que ser `reglas.len()` y `F`, `largo_unido(firmware)`.
    pub const fn nueva(huella: Huella, nombre: &str, familia: &str, reglas: &[Regla], firmware: &[&str]) -> Ficha<R, F> {
        assert!(!nombre.is_empty(), "el módulo no tiene nombre");
        assert!(reglas.len() == R && largo_unido(firmware) == F, "la ficha no es de este tamaño");
        let mut copia = [Regla::VACIA; R];
        let mut i = 0;
        while i < R {
            copia[i] = reglas[i];
            i += 1;
        }
        Ficha {
            cabecera: Cabecera {
                firma: FIRMA,
                huella,
                nombre: fijo(nombre),
                familia: fijo(familia),
                reglas: R as u32,
                largo_firmware: F as u32,
            },
            reglas: copia,
            firmware: unir(firmware),
        }
    }

    pub const fn cabecera(&'static self) -> &'static Cabecera {
        &self.cabecera
    }
}

impl Cabecera {
    pub fn huella(&self) -> &Huella {
        &self.huella
    }

    pub fn nombre(&self) -> &str {
        de_fijo(&self.nombre)
    }

    pub fn familia(&self) -> &str {
        de_fijo(&self.familia)
    }
}

/// Una ficha leída de un archivo.
#[derive(Clone, Debug)]
pub struct Leida {
    pub huella: Huella,
    pub nombre: String,
    pub familia: String,
    pub reglas: Vec<Regla>,
    /// Nombres relativos a la carpeta de firmware; pueden llevar comodines
    /// (`*`, `?`).
    pub firmware: Vec<String>,
}

impl Leida {
    /// Lee los bytes de la sección `SECCION`.
    pub fn leer(bytes: &[u8]) -> Result<Leida, String> {
        let corta = || String::from("la ficha del módulo está cortada");
        let mut l = Lector::nuevo(bytes);
        let firma: [u8; 8] = l.fijo().ok_or_else(corta)?;
        if firma != FIRMA {
            return Err(alloc::format!("la ficha del módulo empieza con {:02x?} y no con {:02x?}", firma, FIRMA));
        }
        let huella = l.fijo().ok_or_else(corta)?;
        let nombre = l.fijo::<LARGO_NOMBRE>().ok_or_else(corta)?;
        let familia = l.fijo::<LARGO_FAMILIA>().ok_or_else(corta)?;
        let cantidad = l.u32().ok_or_else(corta)? as usize;
        let largo_firmware = l.u32().ok_or_else(corta)? as usize;
        let mut reglas = Vec::new();
        for n in 0..cantidad {
            let b = l.tomar(Regla::BYTES).ok_or_else(corta)?;
            reglas.push(Regla::leer(b).ok_or_else(|| alloc::format!("la regla {} es de un bus que no se conoce", n))?);
        }
        let texto = core::str::from_utf8(l.tomar(largo_firmware).ok_or_else(corta)?)
            .map_err(|_| String::from("los nombres de firmware del módulo no son texto"))?;
        let (nombre, familia) = (de_fijo(&nombre), de_fijo(&familia));
        if nombre.is_empty() || familia.is_empty() {
            return Err(String::from("la ficha no dice el nombre o la familia del módulo"));
        }
        Ok(Leida {
            huella,
            nombre: String::from(nombre),
            familia: String::from(familia),
            reglas,
            firmware: texto.lines().filter(|t| !t.is_empty()).map(String::from).collect(),
        })
    }
}
