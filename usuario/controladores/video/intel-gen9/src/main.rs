//! Módulo de las gráficas Intel de Skylake a Raptor Lake y DG1. Lo común está
//! en `controladores-comun/intel-graficas`; aquí van los identificadores PCI y
//! la plataforma de cada familia. Declaración:
//! `docs/declaraciones/ctl-video-intel-gen9.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod icl;
mod skl;
mod tablas;

use alloc::boxed::Box;
use alloc::format;

use controlador::familias::video::{ControladorVideo, Video};
use controlador::fallo::Fallo;
use controlador::modulo::Contexto;
use controlador::Regla;
use intel_graficas::{Chip, Familia, Plataforma, RelojFijo};

const INTEL: u16 = 0x8086;

/// El `dato` de cada regla: la familia en el byte bajo y, en las de la
/// generación 9, en el segundo si es U (1) o Y (2).
const FAMILIAS: [(Familia, &str); 17] = [
    (Familia::Skylake, "Skylake"),
    (Familia::Broxton, "Broxton (Apollo Lake)"),
    (Familia::GeminiLake, "Gemini Lake"),
    (Familia::KabyLake, "Kaby Lake"),
    (Familia::CoffeeLake, "Coffee Lake"),
    (Familia::CometLake, "Comet Lake"),
    (Familia::IceLake, "Ice Lake"),
    (Familia::ElkhartLake, "Elkhart Lake"),
    (Familia::JasperLake, "Jasper Lake"),
    (Familia::TigerLake, "Tiger Lake"),
    (Familia::RocketLake, "Rocket Lake"),
    (Familia::Dg1, "DG1"),
    (Familia::AlderLakeS, "Alder Lake S"),
    (Familia::RaptorLakeS, "Raptor Lake S"),
    (Familia::AlderLakeP, "Alder Lake P"),
    (Familia::AlderLakeN, "Alder Lake N"),
    (Familia::RaptorLakeP, "Raptor Lake P"),
];

fn chip_de(familia: Familia, nombre: &'static str) -> Chip {
    use Familia::*;
    let pantalla = match familia {
        Skylake | Broxton | KabyLake | CoffeeLake | CometLake => 9,
        GeminiLake => 10,
        IceLake | ElkhartLake | JasperLake => 11,
        AlderLakeP | AlderLakeN | RaptorLakeP => 13,
        _ => 12,
    };
    let graficos = match familia {
        Skylake | Broxton | GeminiLake | KabyLake | CoffeeLake | CometLake => 900,
        IceLake | ElkhartLake | JasperLake => 1100,
        Dg1 => 1210,
        _ => 1200,
    };
    let tuberias = match familia {
        Broxton | GeminiLake | Skylake | KabyLake | CoffeeLake | CometLake | IceLake | ElkhartLake | JasperLake | RocketLake => 3,
        _ => 4,
    };
    Chip { familia, nombre, pantalla, graficos, discreta: familia == Dg1, tuberias }
}

/// El firmware del microcontrolador de pantalla de cada familia.
fn dmc_de(familia: Familia) -> &'static [&'static str] {
    use Familia::*;
    match familia {
        Skylake => &["i915/skl_dmc_ver1_27.bin"],
        KabyLake | CoffeeLake | CometLake => &["i915/kbl_dmc_ver1_04.bin"],
        Broxton => &["i915/bxt_dmc_ver1_07.bin"],
        GeminiLake => &["i915/glk_dmc_ver1_04.bin"],
        IceLake | ElkhartLake | JasperLake => &["i915/icl_dmc_ver1_09.bin"],
        TigerLake => &["i915/tgl_dmc_ver2_12.bin"],
        RocketLake => &["i915/rkl_dmc_ver2_03.bin"],
        Dg1 => &["i915/dg1_dmc_ver2_02.bin"],
        AlderLakeS | RaptorLakeS => &["i915/adls_dmc_ver2_01.bin"],
        _ => &["i915/adlp_dmc.bin", "i915/adlp_dmc_ver2_16.bin"],
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorVideo>, Fallo> {
    use Familia::*;
    let dato = contexto.dato;
    let &(familia, nombre) = FAMILIAS
        .get((dato & 0xff) as usize)
        .ok_or_else(|| Fallo::no_soportado(&format!("la familia {dato:#x} de la regla")))?;
    let plataforma: Box<dyn Plataforma> = match familia {
        Skylake | KabyLake | CoffeeLake | CometLake => {
            let variante = match dato >> 8 {
                1 => skl::Variante::U,
                2 => skl::Variante::Y,
                _ => skl::Variante::Escritorio,
            };
            Box::new(skl::Skl { kbl: familia != Skylake, variante })
        }
        // Su PHY y su PLL son otros: conservan el reloj del firmware.
        Broxton | GeminiLake => Box::new(RelojFijo),
        _ => Box::new(icl::Combo::nuevo(familia)),
    };
    intel_graficas::iniciar(contexto, chip_de(familia, nombre), plataforma, dmc_de(familia))
}

controlador::modulo! {
    nombre: "ctl-video-intel-gen9",
    familia: Video,
    reglas: &[
        Regla::pci(INTEL, 0x1906).dato(256),
        Regla::pci(INTEL, 0x1913).dato(256),
        Regla::pci(INTEL, 0x190e).dato(512),
        Regla::pci(INTEL, 0x1915).dato(512),
        Regla::pci(INTEL, 0x1902).dato(0),
        Regla::pci(INTEL, 0x190a).dato(0),
        Regla::pci(INTEL, 0x190b).dato(0),
        Regla::pci(INTEL, 0x1917).dato(0),
        Regla::pci(INTEL, 0x1916).dato(256),
        Regla::pci(INTEL, 0x1921).dato(256),
        Regla::pci(INTEL, 0x191e).dato(512),
        Regla::pci(INTEL, 0x1912).dato(0),
        Regla::pci(INTEL, 0x191a).dato(0),
        Regla::pci(INTEL, 0x191b).dato(0),
        Regla::pci(INTEL, 0x191d).dato(0),
        Regla::pci(INTEL, 0x1923).dato(256),
        Regla::pci(INTEL, 0x1926).dato(256),
        Regla::pci(INTEL, 0x1927).dato(256),
        Regla::pci(INTEL, 0x192a).dato(0),
        Regla::pci(INTEL, 0x192b).dato(0),
        Regla::pci(INTEL, 0x192d).dato(0),
        Regla::pci(INTEL, 0x1932).dato(0),
        Regla::pci(INTEL, 0x193a).dato(0),
        Regla::pci(INTEL, 0x193b).dato(0),
        Regla::pci(INTEL, 0x193d).dato(0),
        Regla::pci(INTEL, 0x0a84).dato(1),
        Regla::pci(INTEL, 0x1a84).dato(1),
        Regla::pci(INTEL, 0x1a85).dato(1),
        Regla::pci(INTEL, 0x5a84).dato(1),
        Regla::pci(INTEL, 0x5a85).dato(1),
        Regla::pci(INTEL, 0x3184).dato(2),
        Regla::pci(INTEL, 0x3185).dato(2),
        Regla::pci(INTEL, 0x5906).dato(259),
        Regla::pci(INTEL, 0x5913).dato(259),
        Regla::pci(INTEL, 0x590e).dato(515),
        Regla::pci(INTEL, 0x5915).dato(515),
        Regla::pci(INTEL, 0x5902).dato(3),
        Regla::pci(INTEL, 0x5908).dato(3),
        Regla::pci(INTEL, 0x590a).dato(3),
        Regla::pci(INTEL, 0x590b).dato(3),
        Regla::pci(INTEL, 0x5916).dato(259),
        Regla::pci(INTEL, 0x5921).dato(259),
        Regla::pci(INTEL, 0x591e).dato(515),
        Regla::pci(INTEL, 0x5912).dato(3),
        Regla::pci(INTEL, 0x5917).dato(3),
        Regla::pci(INTEL, 0x591a).dato(3),
        Regla::pci(INTEL, 0x591b).dato(3),
        Regla::pci(INTEL, 0x591d).dato(3),
        Regla::pci(INTEL, 0x5926).dato(259),
        Regla::pci(INTEL, 0x5923).dato(3),
        Regla::pci(INTEL, 0x5927).dato(3),
        Regla::pci(INTEL, 0x593b).dato(3),
        Regla::pci(INTEL, 0x591c).dato(515),
        Regla::pci(INTEL, 0x87c0).dato(515),
        Regla::pci(INTEL, 0x3e90).dato(4),
        Regla::pci(INTEL, 0x3e93).dato(4),
        Regla::pci(INTEL, 0x3e99).dato(4),
        Regla::pci(INTEL, 0x3e91).dato(4),
        Regla::pci(INTEL, 0x3e92).dato(4),
        Regla::pci(INTEL, 0x3e96).dato(4),
        Regla::pci(INTEL, 0x3e98).dato(4),
        Regla::pci(INTEL, 0x3e9a).dato(4),
        Regla::pci(INTEL, 0x3e9c).dato(4),
        Regla::pci(INTEL, 0x3e94).dato(4),
        Regla::pci(INTEL, 0x3e9b).dato(4),
        Regla::pci(INTEL, 0x3ea9).dato(260),
        Regla::pci(INTEL, 0x3ea5).dato(260),
        Regla::pci(INTEL, 0x3ea6).dato(260),
        Regla::pci(INTEL, 0x3ea7).dato(260),
        Regla::pci(INTEL, 0x3ea8).dato(260),
        Regla::pci(INTEL, 0x87ca).dato(516),
        Regla::pci(INTEL, 0x3ea1).dato(260),
        Regla::pci(INTEL, 0x3ea4).dato(260),
        Regla::pci(INTEL, 0x3ea0).dato(260),
        Regla::pci(INTEL, 0x3ea3).dato(260),
        Regla::pci(INTEL, 0x3ea2).dato(260),
        Regla::pci(INTEL, 0x9ba2).dato(5),
        Regla::pci(INTEL, 0x9ba4).dato(5),
        Regla::pci(INTEL, 0x9ba5).dato(5),
        Regla::pci(INTEL, 0x9ba8).dato(5),
        Regla::pci(INTEL, 0x9bc2).dato(5),
        Regla::pci(INTEL, 0x9bc4).dato(5),
        Regla::pci(INTEL, 0x9bc5).dato(5),
        Regla::pci(INTEL, 0x9bc6).dato(5),
        Regla::pci(INTEL, 0x9bc8).dato(5),
        Regla::pci(INTEL, 0x9be6).dato(5),
        Regla::pci(INTEL, 0x9bf6).dato(5),
        Regla::pci(INTEL, 0x9b21).dato(261),
        Regla::pci(INTEL, 0x9baa).dato(261),
        Regla::pci(INTEL, 0x9bac).dato(261),
        Regla::pci(INTEL, 0x9b41).dato(261),
        Regla::pci(INTEL, 0x9bca).dato(261),
        Regla::pci(INTEL, 0x9bcc).dato(261),
        Regla::pci(INTEL, 0x8a50).dato(6),
        Regla::pci(INTEL, 0x8a52).dato(6),
        Regla::pci(INTEL, 0x8a53).dato(6),
        Regla::pci(INTEL, 0x8a54).dato(6),
        Regla::pci(INTEL, 0x8a56).dato(6),
        Regla::pci(INTEL, 0x8a57).dato(6),
        Regla::pci(INTEL, 0x8a58).dato(6),
        Regla::pci(INTEL, 0x8a59).dato(6),
        Regla::pci(INTEL, 0x8a5a).dato(6),
        Regla::pci(INTEL, 0x8a5b).dato(6),
        Regla::pci(INTEL, 0x8a5c).dato(6),
        Regla::pci(INTEL, 0x8a70).dato(6),
        Regla::pci(INTEL, 0x8a71).dato(6),
        Regla::pci(INTEL, 0x8a51).dato(6),
        Regla::pci(INTEL, 0x8a5d).dato(6),
        Regla::pci(INTEL, 0x4541).dato(7),
        Regla::pci(INTEL, 0x4551).dato(7),
        Regla::pci(INTEL, 0x4555).dato(7),
        Regla::pci(INTEL, 0x4557).dato(7),
        Regla::pci(INTEL, 0x4570).dato(7),
        Regla::pci(INTEL, 0x4571).dato(7),
        Regla::pci(INTEL, 0x4e51).dato(8),
        Regla::pci(INTEL, 0x4e55).dato(8),
        Regla::pci(INTEL, 0x4e57).dato(8),
        Regla::pci(INTEL, 0x4e61).dato(8),
        Regla::pci(INTEL, 0x4e71).dato(8),
        Regla::pci(INTEL, 0x9a60).dato(9),
        Regla::pci(INTEL, 0x9a68).dato(9),
        Regla::pci(INTEL, 0x9a70).dato(9),
        Regla::pci(INTEL, 0x9a40).dato(9),
        Regla::pci(INTEL, 0x9a49).dato(9),
        Regla::pci(INTEL, 0x9a59).dato(9),
        Regla::pci(INTEL, 0x9a78).dato(9),
        Regla::pci(INTEL, 0x9ac0).dato(9),
        Regla::pci(INTEL, 0x9ac9).dato(9),
        Regla::pci(INTEL, 0x9ad9).dato(9),
        Regla::pci(INTEL, 0x9af8).dato(9),
        Regla::pci(INTEL, 0x4c80).dato(10),
        Regla::pci(INTEL, 0x4c8a).dato(10),
        Regla::pci(INTEL, 0x4c8b).dato(10),
        Regla::pci(INTEL, 0x4c8c).dato(10),
        Regla::pci(INTEL, 0x4c90).dato(10),
        Regla::pci(INTEL, 0x4c9a).dato(10),
        Regla::pci(INTEL, 0x4905).dato(11),
        Regla::pci(INTEL, 0x4906).dato(11),
        Regla::pci(INTEL, 0x4907).dato(11),
        Regla::pci(INTEL, 0x4908).dato(11),
        Regla::pci(INTEL, 0x4909).dato(11),
        Regla::pci(INTEL, 0x4680).dato(12),
        Regla::pci(INTEL, 0x4682).dato(12),
        Regla::pci(INTEL, 0x4688).dato(12),
        Regla::pci(INTEL, 0x468a).dato(12),
        Regla::pci(INTEL, 0x468b).dato(12),
        Regla::pci(INTEL, 0x4690).dato(12),
        Regla::pci(INTEL, 0x4692).dato(12),
        Regla::pci(INTEL, 0x4693).dato(12),
        Regla::pci(INTEL, 0xa780).dato(13),
        Regla::pci(INTEL, 0xa781).dato(13),
        Regla::pci(INTEL, 0xa782).dato(13),
        Regla::pci(INTEL, 0xa783).dato(13),
        Regla::pci(INTEL, 0xa788).dato(13),
        Regla::pci(INTEL, 0xa789).dato(13),
        Regla::pci(INTEL, 0xa78a).dato(13),
        Regla::pci(INTEL, 0xa78b).dato(13),
        Regla::pci(INTEL, 0x46a0).dato(14),
        Regla::pci(INTEL, 0x46a1).dato(14),
        Regla::pci(INTEL, 0x46a2).dato(14),
        Regla::pci(INTEL, 0x46a3).dato(14),
        Regla::pci(INTEL, 0x46a6).dato(14),
        Regla::pci(INTEL, 0x46a8).dato(14),
        Regla::pci(INTEL, 0x46aa).dato(14),
        Regla::pci(INTEL, 0x462a).dato(14),
        Regla::pci(INTEL, 0x4626).dato(14),
        Regla::pci(INTEL, 0x4628).dato(14),
        Regla::pci(INTEL, 0x46b0).dato(14),
        Regla::pci(INTEL, 0x46b1).dato(14),
        Regla::pci(INTEL, 0x46b2).dato(14),
        Regla::pci(INTEL, 0x46b3).dato(14),
        Regla::pci(INTEL, 0x46c0).dato(14),
        Regla::pci(INTEL, 0x46c1).dato(14),
        Regla::pci(INTEL, 0x46c2).dato(14),
        Regla::pci(INTEL, 0x46c3).dato(14),
        Regla::pci(INTEL, 0x46d0).dato(15),
        Regla::pci(INTEL, 0x46d1).dato(15),
        Regla::pci(INTEL, 0x46d2).dato(15),
        Regla::pci(INTEL, 0x46d3).dato(15),
        Regla::pci(INTEL, 0x46d4).dato(15),
        Regla::pci(INTEL, 0xa721).dato(16),
        Regla::pci(INTEL, 0xa7a1).dato(16),
        Regla::pci(INTEL, 0xa7a9).dato(16),
        Regla::pci(INTEL, 0xa7ac).dato(16),
        Regla::pci(INTEL, 0xa7ad).dato(16),
        Regla::pci(INTEL, 0xa720).dato(16),
        Regla::pci(INTEL, 0xa7a0).dato(16),
        Regla::pci(INTEL, 0xa7a8).dato(16),
        Regla::pci(INTEL, 0xa7aa).dato(16),
        Regla::pci(INTEL, 0xa7ab).dato(16),
    ],
    firmware: &[
        "i915/skl_dmc_ver1_27.bin",
        "i915/kbl_dmc_ver1_04.bin",
        "i915/bxt_dmc_ver1_07.bin",
        "i915/glk_dmc_ver1_04.bin",
        "i915/icl_dmc_ver1_09.bin",
        "i915/tgl_dmc_ver2_12.bin",
        "i915/rkl_dmc_ver2_03.bin",
        "i915/dg1_dmc_ver2_02.bin",
        "i915/adls_dmc_ver2_01.bin",
        "i915/adlp_dmc.bin",
        "i915/adlp_dmc_ver2_16.bin",
    ],
    iniciar: iniciar,
}
