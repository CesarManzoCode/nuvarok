//! Módulo de las gráficas AMD Radeon desde Vega. Las integradas Renoir y Cezanne
//! (GFX 9.3, DCN 2.1) van enteras por `arranque`; las demás se reconocen por su
//! tabla de descubrimiento y van por `arranque_general`, con la imagen que dejó el
//! firmware y los motores de `motor`. Declaración:
//! `docs/declaraciones/ctl-video-amdgpu.md`.
//!
//! Cada bloque del hardware tiene su carpeta y, dentro, un archivo o una carpeta
//! por versión, porque AMD los combina de distinta forma en cada chip:
//!
//! | Carpeta | Bloque |
//! |---|---|
//! | `dcn` | pantalla: conectores, señal, planos, sonido por el cable |
//! | `gfx` | gráficos y cómputo: motor, aceleración 2D y dibujo |
//! | `sdma` | copias |
//! | `gmc` | memoria: concentradores, GART y espacios de clientes |
//! | `psp` | seguridad: carga el microcódigo |
//! | `smu` | energía, relojes y temperatura |
//! | `ih` | interrupciones |
//! | `motor` | los motores de todas las que no son Renoir ni Cezanne |
//! | `vcn` | video comprimido: leer JPEG, H.264, H.265, VP9 y AV1; codificar H.264, H.265 y AV1 |
//!
//! Lo que no es de una versión: `base` (aparato, tabla de descubrimiento, BIOS,
//! memoria), `atom` (el BIOS de video), `gpu` (junta los bloques de un chip:
//! arranque, anillos, cuelgues), `arranque` y `arranque_general` (las etapas) y `controlador_video` (lo
//! que ve el servicio).

#![no_std]
#![no_main]
// Los bloques describen el hardware entero, no solo lo que hoy se llama.
#![allow(dead_code)]

extern crate alloc;

mod arranque;
mod arranque_general;
// El intérprete del BIOS de video lo comparten las AMD.
pub(crate) use ::atom;
mod base;
mod controlador_video;
mod dcn;
mod enlace;
mod gfx;
mod gmc;
mod gpu;
mod ih;
mod interfaz;
mod isp;
mod motor;
mod psp;
mod sdma;
mod smu;
mod vcn;

use controlador::Regla;
use controlador::familias::video::Video;

controlador::modulo! {
    nombre: "ctl-video-amdgpu",
    familia: Video,
    reglas: &[
        Regla::pci(base::aparato::AMD, base::aparato::CEZANNE),
        Regla::pci(base::aparato::AMD, base::chips::BARCELO),
        Regla::pci(base::aparato::AMD, base::chips::RENOIR),
        Regla::pci(base::aparato::AMD, base::chips::LUCIENNE),
        // Las demás se reconocen por sus bloques, no por una lista de números:
        // toda gráfica AMD, con salida VGA o sin ella. Las anteriores a Vega y
        // lo desconocido lo rechaza `arranque_general` sin tocar la imagen.
        Regla::pci_fabricante(base::aparato::AMD).clase_pci(0x03, 0x00),
        Regla::pci_fabricante(base::aparato::AMD).clase_pci(0x03, 0x80),
    ],
    firmware: &[
        "amdgpu/green_sardine_*.bin",
        "amdgpu/renoir_*.bin",
        // Los motores de las demás (`motor::microcodigo::archivos`), sin el de la
        // pantalla.
        "amdgpu/vega10_ce.bin", "amdgpu/vega10_me.bin", "amdgpu/vega10_pfp.bin", "amdgpu/vega10_mec.bin", "amdgpu/vega10_mec2.bin",
        "amdgpu/vega10_rlc.bin", "amdgpu/vega10_sdma.bin", "amdgpu/vega10_sdma1.bin", "amdgpu/vega10_sos.bin", "amdgpu/vega10_asd.bin",
        "amdgpu/vega10_smc.bin", "amdgpu/vega10_acg_smc.bin",
        "amdgpu/vega12_ce.bin", "amdgpu/vega12_me.bin", "amdgpu/vega12_pfp.bin", "amdgpu/vega12_mec.bin", "amdgpu/vega12_mec2.bin",
        "amdgpu/vega12_rlc.bin", "amdgpu/vega12_sdma.bin", "amdgpu/vega12_sdma1.bin", "amdgpu/vega12_sos.bin", "amdgpu/vega12_asd.bin",
        "amdgpu/vega12_smc.bin",
        "amdgpu/vega20_ce.bin", "amdgpu/vega20_me.bin", "amdgpu/vega20_pfp.bin", "amdgpu/vega20_mec.bin", "amdgpu/vega20_mec2.bin",
        "amdgpu/vega20_rlc.bin", "amdgpu/vega20_sdma.bin", "amdgpu/vega20_sdma1.bin", "amdgpu/vega20_sos.bin", "amdgpu/vega20_asd.bin",
        "amdgpu/vega20_smc.bin",
        "amdgpu/raven_ce.bin", "amdgpu/raven_me.bin", "amdgpu/raven_pfp.bin", "amdgpu/raven_mec.bin", "amdgpu/raven_mec2.bin",
        "amdgpu/raven_rlc.bin", "amdgpu/raven_sdma.bin", "amdgpu/raven_asd.bin",
        "amdgpu/raven2_ce.bin", "amdgpu/raven2_me.bin", "amdgpu/raven2_pfp.bin", "amdgpu/raven2_mec.bin", "amdgpu/raven2_mec2.bin",
        "amdgpu/raven2_rlc.bin", "amdgpu/raven2_sdma.bin", "amdgpu/raven2_asd.bin",
        "amdgpu/picasso_ce.bin", "amdgpu/picasso_me.bin", "amdgpu/picasso_pfp.bin", "amdgpu/picasso_mec.bin", "amdgpu/picasso_mec2.bin",
        "amdgpu/picasso_rlc.bin", "amdgpu/picasso_sdma.bin", "amdgpu/picasso_asd.bin", "amdgpu/picasso_rlc_am4.bin",
        "amdgpu/navi10_ce.bin", "amdgpu/navi10_me.bin", "amdgpu/navi10_pfp.bin", "amdgpu/navi10_mec.bin", "amdgpu/navi10_mec2.bin",
        "amdgpu/navi10_rlc.bin", "amdgpu/navi10_sdma.bin", "amdgpu/navi10_sdma1.bin", "amdgpu/navi10_sos.bin", "amdgpu/navi10_asd.bin",
        "amdgpu/navi10_smc.bin",
        "amdgpu/navi12_ce.bin", "amdgpu/navi12_me.bin", "amdgpu/navi12_pfp.bin", "amdgpu/navi12_mec.bin", "amdgpu/navi12_mec2.bin",
        "amdgpu/navi12_rlc.bin", "amdgpu/navi12_sdma.bin", "amdgpu/navi12_sdma1.bin", "amdgpu/navi12_sos.bin", "amdgpu/navi12_asd.bin",
        "amdgpu/navi12_smc.bin",
        "amdgpu/navi14_ce.bin", "amdgpu/navi14_me.bin", "amdgpu/navi14_pfp.bin", "amdgpu/navi14_mec.bin", "amdgpu/navi14_mec2.bin",
        "amdgpu/navi14_rlc.bin", "amdgpu/navi14_sdma.bin", "amdgpu/navi14_sdma1.bin", "amdgpu/navi14_sos.bin", "amdgpu/navi14_asd.bin",
        "amdgpu/navi14_smc.bin", "amdgpu/navi14_*_wks.bin",
        "amdgpu/sienna_cichlid_ce.bin", "amdgpu/sienna_cichlid_me.bin", "amdgpu/sienna_cichlid_pfp.bin", "amdgpu/sienna_cichlid_mec.bin",
        "amdgpu/sienna_cichlid_mec2.bin", "amdgpu/sienna_cichlid_rlc.bin", "amdgpu/sienna_cichlid_sdma.bin",
        "amdgpu/sienna_cichlid_sos.bin", "amdgpu/sienna_cichlid_ta.bin", "amdgpu/sienna_cichlid_smc.bin",
        "amdgpu/navy_flounder_ce.bin", "amdgpu/navy_flounder_me.bin", "amdgpu/navy_flounder_pfp.bin", "amdgpu/navy_flounder_mec.bin",
        "amdgpu/navy_flounder_mec2.bin", "amdgpu/navy_flounder_rlc.bin", "amdgpu/navy_flounder_sdma.bin", "amdgpu/navy_flounder_sos.bin",
        "amdgpu/navy_flounder_ta.bin", "amdgpu/navy_flounder_smc.bin",
        "amdgpu/dimgrey_cavefish_ce.bin", "amdgpu/dimgrey_cavefish_me.bin", "amdgpu/dimgrey_cavefish_pfp.bin",
        "amdgpu/dimgrey_cavefish_mec.bin", "amdgpu/dimgrey_cavefish_mec2.bin", "amdgpu/dimgrey_cavefish_rlc.bin",
        "amdgpu/dimgrey_cavefish_sdma.bin", "amdgpu/dimgrey_cavefish_sos.bin", "amdgpu/dimgrey_cavefish_ta.bin",
        "amdgpu/dimgrey_cavefish_smc.bin",
        "amdgpu/beige_goby_ce.bin", "amdgpu/beige_goby_me.bin", "amdgpu/beige_goby_pfp.bin", "amdgpu/beige_goby_mec.bin",
        "amdgpu/beige_goby_mec2.bin", "amdgpu/beige_goby_rlc.bin", "amdgpu/beige_goby_sdma.bin", "amdgpu/beige_goby_sos.bin",
        "amdgpu/beige_goby_ta.bin", "amdgpu/beige_goby_smc.bin",
        "amdgpu/vangogh_ce.bin", "amdgpu/vangogh_me.bin", "amdgpu/vangogh_pfp.bin", "amdgpu/vangogh_mec.bin", "amdgpu/vangogh_mec2.bin",
        "amdgpu/vangogh_rlc.bin", "amdgpu/vangogh_sdma.bin", "amdgpu/vangogh_asd.bin", "amdgpu/vangogh_toc.bin",
        "amdgpu/yellow_carp_ce.bin", "amdgpu/yellow_carp_me.bin", "amdgpu/yellow_carp_pfp.bin", "amdgpu/yellow_carp_mec.bin",
        "amdgpu/yellow_carp_mec2.bin", "amdgpu/yellow_carp_rlc.bin", "amdgpu/yellow_carp_sdma.bin", "amdgpu/yellow_carp_asd.bin",
        "amdgpu/yellow_carp_toc.bin",
        "amdgpu/gc_10_3_6_ce.bin", "amdgpu/gc_10_3_6_me.bin", "amdgpu/gc_10_3_6_pfp.bin", "amdgpu/gc_10_3_6_mec.bin",
        "amdgpu/gc_10_3_6_mec2.bin", "amdgpu/gc_10_3_6_rlc.bin",
        "amdgpu/gc_10_3_7_ce.bin", "amdgpu/gc_10_3_7_me.bin", "amdgpu/gc_10_3_7_pfp.bin", "amdgpu/gc_10_3_7_mec.bin",
        "amdgpu/gc_10_3_7_mec2.bin", "amdgpu/gc_10_3_7_rlc.bin",
        "amdgpu/sdma_5_2_?.bin",
        "amdgpu/gc_11_0_?_*.bin",
        "amdgpu/gc_11_5_?_*.bin",
        "amdgpu/gc_12_0_?_*.bin",
        "amdgpu/sdma_6_?_?.bin",
        "amdgpu/sdma_7_0_?.bin",
        "amdgpu/psp_13_0_0_*.bin",
        "amdgpu/psp_13_0_4_*.bin",
        "amdgpu/psp_13_0_5_*.bin",
        "amdgpu/psp_13_0_7_*.bin",
        "amdgpu/psp_13_0_8_*.bin",
        "amdgpu/psp_13_0_10_*.bin",
        "amdgpu/psp_13_0_11_*.bin",
        "amdgpu/psp_14_0_*.bin",
        "amdgpu/smu_13_0_0*.bin",
        "amdgpu/smu_13_0_7.bin",
        "amdgpu/smu_13_0_10.bin",
        "amdgpu/smu_14_0_*.bin",
        // El video (`vcn::generacion`).
        "amdgpu/*_vcn.bin",
        "amdgpu/vcn_*.bin",
        "amdgpu/vega*_uvd.bin",
        "amdgpu/vega*_vce.bin",
        // El procesador de imagen de la cámara (`isp::FIRMWARE`).
        "amdgpu/isp_4_1_1.bin",
    ],
    iniciar: controlador_video::iniciar,
}
