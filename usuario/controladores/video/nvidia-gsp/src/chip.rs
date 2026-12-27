//! Qué chip es y qué cambia entre generaciones: carpeta del firmware y clases
//! de objetos del RM.

use alloc::format;

use controlador::{Causa, Fallo, Regla};

pub const NVIDIA: u16 = 0x10de;

/// La única versión de firmware cuyas estructuras conoce este módulo.
pub const VERSION: &str = "570.144";

const fn regla(valor: u16, mascara: u16, subclase: u8) -> Regla {
    Regla::pci_mascara(NVIDIA, valor, mascara).clase_pci(3, subclase)
}

/// Los rangos de identificadores PCI de estas generaciones. Un chip de otra
/// generación que caiga en uno se rechaza al leer su registro de identidad.
pub const IDENTIFICADORES: &[Regla] = &[
    regla(0x1e00, 0xfe00, 0),
    regla(0x1e00, 0xfe00, 2),
    regla(0x2080, 0xff80, 2),
    regla(0x2180, 0xff80, 0),
    regla(0x2180, 0xff80, 2),
    regla(0x2200, 0xff00, 0),
    regla(0x2200, 0xff00, 2),
    regla(0x2400, 0xfe00, 0),
    regla(0x2400, 0xfe00, 2),
    regla(0x2600, 0xfe00, 0),
    regla(0x2600, 0xfe00, 2),
    regla(0x2800, 0xff00, 0),
    regla(0x2800, 0xff00, 2),
    regla(0x2900, 0xff00, 2),
    regla(0x2b80, 0xff80, 0),
    regla(0x2b80, 0xff80, 2),
    regla(0x2c00, 0xfe00, 0),
    regla(0x2c00, 0xfe00, 2),
    regla(0x2f00, 0xff00, 0),
    regla(0x2f00, 0xff00, 2),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Generacion {
    Turing,
    /// La Ampere de cómputo: arranca como Turing.
    Ga100,
    Ampere,
    Ada,
    /// Blackwell de cómputo, sin pantalla.
    Gb10x,
    Gb20x,
}

/// Las clases de pantalla de una generación.
#[derive(Clone, Copy, Debug)]
pub struct ClasesPantalla {
    pub raiz: u32,
    pub nucleo: u32,
    pub ventana: u32,
    pub inmediato: u32,
    pub cursor: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct Clases {
    pub pantalla: Option<ClasesPantalla>,
    /// Página de registros con el timbre de los canales.
    pub usuario: u32,
    pub canal: u32,
    pub copia: u32,
    pub dos_d: u32,
    pub tres_d: u32,
    pub computo: u32,
    pub en_linea: u32,
    pub decodificador: u32,
    pub codificador: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct Chip {
    /// Los nueve bits de arquitectura e implementación.
    pub numero: u32,
    pub nombre: &'static str,
    pub generacion: Generacion,
    /// La carpeta con sus archivos en `nvidia/`.
    pub carpeta: &'static str,
    /// La sección con la firma del GSP para este chip.
    pub firma: &'static str,
    pub clases: Clases,
}

const DOS_D: u32 = 0x902d;

const PANTALLA_AMPERE: ClasesPantalla =
    ClasesPantalla { raiz: 0xc670, nucleo: 0xc67d, ventana: 0xc67e, inmediato: 0xc67b, cursor: 0xc67a };

const TURING: Clases = Clases {
    pantalla: Some(ClasesPantalla { raiz: 0xc570, nucleo: 0xc57d, ventana: 0xc57e, inmediato: 0xc57b, cursor: 0xc57a }),
    usuario: 0xc461,
    canal: 0xc46f,
    copia: 0xc5b5,
    dos_d: DOS_D,
    tres_d: 0xc597,
    computo: 0xc5c0,
    en_linea: 0xa140,
    decodificador: 0xc4b0,
    codificador: 0xc4b7,
};

const GA100: Clases = Clases {
    pantalla: None,
    usuario: 0xc461,
    canal: 0xc56f,
    copia: 0xc6b5,
    dos_d: DOS_D,
    tres_d: 0xc697,
    computo: 0xc6c0,
    en_linea: 0xa140,
    decodificador: 0xc6b0,
    codificador: 0,
};

const AMPERE: Clases = Clases {
    pantalla: Some(PANTALLA_AMPERE),
    usuario: 0xc561,
    canal: 0xc56f,
    copia: 0xc7b5,
    dos_d: DOS_D,
    tres_d: 0xc797,
    computo: 0xc7c0,
    en_linea: 0xa140,
    decodificador: 0xc7b0,
    codificador: 0xc7b7,
};

const ADA: Clases = Clases {
    pantalla: Some(ClasesPantalla { raiz: 0xc770, nucleo: 0xc77d, ..PANTALLA_AMPERE }),
    usuario: 0xc561,
    canal: 0xc56f,
    copia: 0xc7b5,
    dos_d: DOS_D,
    tres_d: 0xc997,
    computo: 0xc9c0,
    en_linea: 0xa140,
    decodificador: 0xc9b0,
    codificador: 0xc9b7,
};

const GB10X: Clases = Clases {
    pantalla: None,
    usuario: 0xc661,
    canal: 0xc96f,
    copia: 0xc9b5,
    dos_d: DOS_D,
    tres_d: 0xcd97,
    computo: 0xcdc0,
    en_linea: 0xcd40,
    decodificador: 0xcdb0,
    codificador: 0,
};

const GB20X: Clases = Clases {
    pantalla: Some(ClasesPantalla { raiz: 0xca70, nucleo: 0xca7d, ventana: 0xca7e, inmediato: 0xca7b, cursor: 0xca7a }),
    usuario: 0xc761,
    canal: 0xca6f,
    copia: 0xcab5,
    dos_d: DOS_D,
    tres_d: 0xce97,
    computo: 0xcec0,
    en_linea: 0xcd40,
    decodificador: 0xcfb0,
    codificador: 0xcfb7,
};

const fn chip(numero: u32, nombre: &'static str, generacion: Generacion, carpeta: &'static str, firma: &'static str, clases: Clases) -> Chip {
    Chip { numero, nombre, generacion, carpeta, firma, clases }
}

/// Los chips que comparten firmware apuntan a la misma carpeta.
const CHIPS: &[Chip] = &[
    chip(0x162, "TU102", Generacion::Turing, "tu102", ".fwsignature_tu10x", TURING),
    chip(0x164, "TU104", Generacion::Turing, "tu102", ".fwsignature_tu10x", TURING),
    chip(0x166, "TU106", Generacion::Turing, "tu102", ".fwsignature_tu10x", TURING),
    chip(0x167, "TU117", Generacion::Turing, "tu116", ".fwsignature_tu11x", TURING),
    chip(0x168, "TU116", Generacion::Turing, "tu116", ".fwsignature_tu11x", TURING),
    chip(0x170, "GA100", Generacion::Ga100, "ga100", ".fwsignature_ga100", GA100),
    chip(0x172, "GA102", Generacion::Ampere, "ga102", ".fwsignature_ga10x", AMPERE),
    chip(0x173, "GA103", Generacion::Ampere, "ga102", ".fwsignature_ga10x", AMPERE),
    chip(0x174, "GA104", Generacion::Ampere, "ga102", ".fwsignature_ga10x", AMPERE),
    chip(0x176, "GA106", Generacion::Ampere, "ga102", ".fwsignature_ga10x", AMPERE),
    chip(0x177, "GA107", Generacion::Ampere, "ga102", ".fwsignature_ga10x", AMPERE),
    chip(0x192, "AD102", Generacion::Ada, "ad102", ".fwsignature_ad10x", ADA),
    chip(0x193, "AD103", Generacion::Ada, "ad102", ".fwsignature_ad10x", ADA),
    chip(0x194, "AD104", Generacion::Ada, "ad102", ".fwsignature_ad10x", ADA),
    chip(0x196, "AD106", Generacion::Ada, "ad102", ".fwsignature_ad10x", ADA),
    chip(0x197, "AD107", Generacion::Ada, "ad102", ".fwsignature_ad10x", ADA),
    chip(0x1a0, "GB100", Generacion::Gb10x, "gb100", ".fwsignature_gb10x", GB10X),
    chip(0x1a2, "GB102", Generacion::Gb10x, "gb100", ".fwsignature_gb10x", GB10X),
    chip(0x1b2, "GB202", Generacion::Gb20x, "gb202", ".fwsignature_gb20x", GB20X),
    chip(0x1b3, "GB203", Generacion::Gb20x, "gb202", ".fwsignature_gb20x", GB20X),
    chip(0x1b5, "GB205", Generacion::Gb20x, "gb202", ".fwsignature_gb20x", GB20X),
    chip(0x1b6, "GB206", Generacion::Gb20x, "gb202", ".fwsignature_gb20x", GB20X),
    chip(0x1b7, "GB207", Generacion::Gb20x, "gb202", ".fwsignature_gb20x", GB20X),
];

impl Chip {
    /// `identidad` es el registro 0 del aparato.
    pub fn leer(identidad: u32) -> Result<Chip, Fallo> {
        if identidad == u32::MAX {
            return Err(Fallo::ausente("el registro de identidad de la gráfica se lee en unos"));
        }
        if identidad & 0xffff_0000 == 0xbadf_0000 {
            return Err(Fallo::protocolo(format!("el registro de identidad da el error de bus {:#010x}", identidad)));
        }
        let numero = (identidad & 0x1ff0_0000) >> 20;
        CHIPS.iter().find(|c| c.numero == numero).copied().ok_or_else(|| {
            Fallo::nuevo(
                Causa::NoSoportado,
                format!("el chip NVIDIA {:#x} (identidad {:#010x}) no es Turing, Ampere, Ada ni Blackwell con firmware {}", numero, identidad, VERSION),
            )
        })
    }

    /// Arranca con el FSP en lugar de FWSEC y los booter.
    pub fn con_fsp(&self) -> bool {
        self.generacion >= Generacion::Gb10x
    }

    /// Falcon con carga por DMA y firmas de clave pública.
    pub fn falcon_nuevo(&self) -> bool {
        self.generacion >= Generacion::Ampere
    }

    pub fn archivo(&self, cual: &str) -> alloc::string::String {
        format!("nvidia/{}/gsp/{}-{}.bin", self.carpeta, cual, VERSION)
    }
}
