//! Módulo de las gráficas Intel de Arc Alchemist (DG2) a Panther Lake. Lo
//! común está en `controladores-comun/intel-graficas`; aquí van los
//! identificadores PCI, los datos de cada familia y sus PHY con sus PLL: los
//! Synopsys de Arc Alchemist y los C10 y C20 de los demás.
//! Declaración: `docs/declaraciones/ctl-video-intel-xe.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod cx0;
mod dg2;
mod pll_hdmi;
mod tablas_cx0;
mod tablas_dg2;

use alloc::boxed::Box;
use alloc::format;

use controlador::Regla;
use controlador::fallo::Fallo;
use controlador::familias::video::{ControladorVideo, Video};
use controlador::modulo::Contexto;
use intel_graficas::{Chip, Familia, Plataforma};

const INTEL: u16 = 0x8086;

/// (familia, nombre, versión de pantalla, versión de motores, con memoria
/// propia). El `dato` de cada regla es la posición en esta lista.
const CHIPS: [(Familia, &str, u32, u32, bool); 6] = [
    (Familia::Dg2, "Arc Alchemist (DG2)", 13, 1255, true),
    (Familia::MeteorLake, "Meteor Lake", 14, 1270, false),
    (Familia::ArrowLake, "Arrow Lake", 14, 1270, false),
    (Familia::LunarLake, "Lunar Lake", 20, 2000, false),
    (Familia::Battlemage, "Battlemage", 14, 2000, true),
    (Familia::PantherLake, "Panther Lake", 30, 3000, false),
];

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorVideo>, Fallo> {
    let dato = contexto.dato;
    let &(familia, nombre, pantalla, graficos, discreta) =
        CHIPS.get(dato as usize).ok_or_else(|| Fallo::no_soportado(&format!("la familia {dato} de la regla")))?;
    let chip = Chip { familia, nombre, pantalla, graficos, discreta, tuberias: 4 };
    // El firmware del microcontrolador de pantalla de cada familia.
    let dmc: &[&str] = match familia {
        Familia::Dg2 => &["i915/dg2_dmc_ver2_08.bin"],
        Familia::MeteorLake | Familia::ArrowLake => &["i915/mtl_dmc.bin"],
        Familia::LunarLake => &["i915/xe2lpd_dmc.bin"],
        Familia::Battlemage => &["i915/bmg_dmc.bin"],
        _ => &["i915/xe3lpd_dmc.bin"],
    };
    let plataforma: Box<dyn Plataforma> = match familia {
        Familia::Dg2 => Box::new(dg2::Snps),
        _ => Box::new(cx0::Cx0::nuevo(chip, contexto.identidad.valores[1] as u16)),
    };
    intel_graficas::iniciar(contexto, chip, plataforma, dmc)
}

controlador::modulo! {
    nombre: "ctl-video-intel-xe",
    familia: Video,
    reglas: &[
        Regla::pci(INTEL, 0x56a0).dato(0),
        Regla::pci(INTEL, 0x56a1).dato(0),
        Regla::pci(INTEL, 0x56a2).dato(0),
        Regla::pci(INTEL, 0x56be).dato(0),
        Regla::pci(INTEL, 0x56bf).dato(0),
        Regla::pci(INTEL, 0x5690).dato(0),
        Regla::pci(INTEL, 0x5691).dato(0),
        Regla::pci(INTEL, 0x5692).dato(0),
        Regla::pci(INTEL, 0x56a5).dato(0),
        Regla::pci(INTEL, 0x56a6).dato(0),
        Regla::pci(INTEL, 0x56b0).dato(0),
        Regla::pci(INTEL, 0x56b1).dato(0),
        Regla::pci(INTEL, 0x56ba).dato(0),
        Regla::pci(INTEL, 0x56bb).dato(0),
        Regla::pci(INTEL, 0x56bc).dato(0),
        Regla::pci(INTEL, 0x56bd).dato(0),
        Regla::pci(INTEL, 0x5693).dato(0),
        Regla::pci(INTEL, 0x5694).dato(0),
        Regla::pci(INTEL, 0x5695).dato(0),
        Regla::pci(INTEL, 0x56a3).dato(0),
        Regla::pci(INTEL, 0x56a4).dato(0),
        Regla::pci(INTEL, 0x56b2).dato(0),
        Regla::pci(INTEL, 0x56b3).dato(0),
        Regla::pci(INTEL, 0x5696).dato(0),
        Regla::pci(INTEL, 0x5697).dato(0),
        Regla::pci(INTEL, 0x56c0).dato(0),
        Regla::pci(INTEL, 0x56c2).dato(0),
        Regla::pci(INTEL, 0x56c1).dato(0),
        Regla::pci(INTEL, 0x7d40).dato(1),
        Regla::pci(INTEL, 0x7d45).dato(1),
        Regla::pci(INTEL, 0x7d55).dato(1),
        Regla::pci(INTEL, 0x7d60).dato(1),
        Regla::pci(INTEL, 0x7dd5).dato(1),
        Regla::pci(INTEL, 0x7d51).dato(2),
        Regla::pci(INTEL, 0x7dd1).dato(2),
        Regla::pci(INTEL, 0x7d41).dato(2),
        Regla::pci(INTEL, 0x7d67).dato(2),
        Regla::pci(INTEL, 0xb640).dato(2),
        Regla::pci(INTEL, 0x6420).dato(3),
        Regla::pci(INTEL, 0x64a0).dato(3),
        Regla::pci(INTEL, 0x64b0).dato(3),
        Regla::pci(INTEL, 0xe202).dato(4),
        Regla::pci(INTEL, 0xe209).dato(4),
        Regla::pci(INTEL, 0xe20b).dato(4),
        Regla::pci(INTEL, 0xe20c).dato(4),
        Regla::pci(INTEL, 0xe20d).dato(4),
        Regla::pci(INTEL, 0xe210).dato(4),
        Regla::pci(INTEL, 0xe211).dato(4),
        Regla::pci(INTEL, 0xe212).dato(4),
        Regla::pci(INTEL, 0xe216).dato(4),
        Regla::pci(INTEL, 0xe220).dato(4),
        Regla::pci(INTEL, 0xe221).dato(4),
        Regla::pci(INTEL, 0xe222).dato(4),
        Regla::pci(INTEL, 0xe223).dato(4),
        Regla::pci(INTEL, 0xb080).dato(5),
        Regla::pci(INTEL, 0xb081).dato(5),
        Regla::pci(INTEL, 0xb082).dato(5),
        Regla::pci(INTEL, 0xb083).dato(5),
        Regla::pci(INTEL, 0xb084).dato(5),
        Regla::pci(INTEL, 0xb085).dato(5),
        Regla::pci(INTEL, 0xb086).dato(5),
        Regla::pci(INTEL, 0xb087).dato(5),
        Regla::pci(INTEL, 0xb08f).dato(5),
        Regla::pci(INTEL, 0xb090).dato(5),
        Regla::pci(INTEL, 0xb0a0).dato(5),
        Regla::pci(INTEL, 0xb0a1).dato(5),
        Regla::pci(INTEL, 0xb0b0).dato(5),
        Regla::pci(INTEL, 0xfd80).dato(5),
        Regla::pci(INTEL, 0xfd81).dato(5),
    ],
    firmware: &[
        "i915/dg2_dmc_ver2_08.bin",
        "i915/mtl_dmc.bin",
        "i915/xe2lpd_dmc.bin",
        "i915/bmg_dmc.bin",
        "i915/xe3lpd_dmc.bin",
        "i915/dg2_guc_70.bin",
        "i915/dg2_huc_gsc.bin",
        "i915/mtl_guc_70.bin",
        "i915/mtl_huc_gsc.bin",
        "xe/lnl_guc_70.bin",
        "xe/lnl_huc.bin",
        "xe/bmg_guc_70.bin",
        "xe/bmg_huc.bin",
        "xe/ptl_guc_70.bin",
        "xe/ptl_huc.bin",
    ],
    iniciar: iniciar,
}
