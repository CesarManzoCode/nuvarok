//! Módulo de las gráficas AMD Radeon de GCN 1 a 4 (Southern Islands, Sea
//! Islands, Volcanic Islands, Polaris y Vega M). Declaración:
//! `docs/declaraciones/ctl-video-radeon-gcn.md`.
//!
//! | Archivo | Qué hace |
//! |---|---|
//! | `chip` | los chips y lo que cambia entre ellos |
//! | `reg`, `mmio` | registros y cómo se llega a ellos |
//! | `bios`, `tablas` | el BIOS de video y sus tablas de esta época |
//! | `ordenes` | las órdenes del BIOS para relojes, codificadores y enlaces |
//! | `memoria` | memoria de video, GART y búferes |
//! | `salidas` | conectores, detección, I²C, AUX y enlace DisplayPort |
//! | `ancho` | ancho de banda de memoria y marcas de agua de la pantalla |
//! | `modo`, `planos`, `color` | tuberías, imagen, puntero, gama y formato de salida |
//! | `concentrador` | varios monitores por un conector DisplayPort (MST) |
//! | `audio` | paquetes de información y sonido por HDMI y DisplayPort |
//! | `eleccion` | con qué color se puede encender cada modo |
//! | `pantallas` | qué muestra cada salida y cómo cambia |
//! | `ih` | interrupciones |
//! | `energia` | temperatura y ventilador |
//! | `fabrica`, `fabrica_datos` | lo que la gráfica necesita antes de recibir órdenes |
//! | `motores`, `copias`, `gfx`, `computo` | las colas: copias, gráfica y cómputo |
//! | `anillo`, `pm4` | los anillos de órdenes y sus paquetes |
//! | `clientes` | los espacios de los programas y sus órdenes |
//! | `dibujo` | triángulos con sombreadores, para el servicio y los programas |
//! | `smu` | la carga de microcódigo en Volcanic Islands y Polaris |
//! | `video` | decodificación (UVD) y codificación (VCE y UVD) |
//! | `controlador_video` | lo que ve el servicio |

#![no_std]
#![no_main]

extern crate alloc;

mod anillo;
mod ancho;
mod audio;
mod bios;
mod chip;
mod clientes;
mod color;
mod computo;
mod concentrador;
mod controlador_video;
mod copias;
mod dibujo;
mod eleccion;
mod energia;
mod fabrica;
mod fabrica_datos;
mod gfx;
mod ih;
mod memoria;
mod microcodigo;
mod mmio;
mod modo;
mod motores;
mod ordenes;
mod pantallas;
mod planos;
mod pll;
mod pm4;
mod reg;
mod reinicio;
mod salidas;
mod smu;
mod tablas;
mod video;

use chip::Chip;
use controlador::Regla;
use controlador::familias::video::Video;

/// El fabricante PCI de AMD (ATI).
const AMD: u16 = 0x1002;

/// Los identificadores PCI de cada chip.
const APARATOS: &[(Chip, &[u16])] = &[
    (Chip::Tahiti, &[0x6780, 0x6784, 0x6788, 0x678a, 0x6790, 0x6791, 0x6792, 0x6798, 0x6799, 0x679a, 0x679b, 0x679e, 0x679f]),
    (Chip::Pitcairn, &[0x6800, 0x6801, 0x6802, 0x6806, 0x6808, 0x6809, 0x6810, 0x6811, 0x6816, 0x6817, 0x6818, 0x6819]),
    (
        Chip::Verde,
        &[
            0x6820, 0x6821, 0x6822, 0x6823, 0x6824, 0x6825, 0x6826, 0x6827, 0x6828, 0x6829, 0x682a, 0x682b, 0x682c, 0x682d,
            0x682f, 0x6830, 0x6831, 0x6835, 0x6837, 0x6838, 0x6839, 0x683b, 0x683d, 0x683f,
        ],
    ),
    (
        Chip::Oland,
        &[
            0x6600, 0x6601, 0x6602, 0x6603, 0x6604, 0x6605, 0x6606, 0x6607, 0x6608, 0x6610, 0x6611, 0x6613, 0x6617, 0x6620,
            0x6621, 0x6623, 0x6631,
        ],
    ),
    (Chip::Hainan, &[0x6660, 0x6663, 0x6664, 0x6665, 0x6667, 0x666f]),
    (Chip::Bonaire, &[0x6640, 0x6641, 0x6646, 0x6647, 0x6649, 0x6650, 0x6651, 0x6658, 0x665c, 0x665d, 0x665f]),
    (Chip::Hawaii, &[0x67a0, 0x67a1, 0x67a2, 0x67a8, 0x67a9, 0x67aa, 0x67b0, 0x67b1, 0x67b8, 0x67b9, 0x67ba, 0x67be]),
    (
        Chip::Kaveri,
        &[
            0x1304, 0x1305, 0x1306, 0x1307, 0x1309, 0x130a, 0x130b, 0x130c, 0x130d, 0x130e, 0x130f, 0x1310, 0x1311, 0x1312,
            0x1313, 0x1315, 0x1316, 0x1317, 0x1318, 0x131b, 0x131c, 0x131d,
        ],
    ),
    (
        Chip::Kabini,
        &[
            0x9830, 0x9831, 0x9832, 0x9833, 0x9834, 0x9835, 0x9836, 0x9837, 0x9838, 0x9839, 0x983a, 0x983b, 0x983c, 0x983d,
            0x983e, 0x983f,
        ],
    ),
    (
        Chip::Mullins,
        &[
            0x9850, 0x9851, 0x9852, 0x9853, 0x9854, 0x9855, 0x9856, 0x9857, 0x9858, 0x9859, 0x985a, 0x985b, 0x985c, 0x985d,
            0x985e, 0x985f,
        ],
    ),
    (Chip::Topaz, &[0x6900, 0x6901, 0x6902, 0x6903, 0x6907]),
    (Chip::Tonga, &[0x6920, 0x6921, 0x6928, 0x6929, 0x692b, 0x692f, 0x6930, 0x6938, 0x6939]),
    (Chip::Fiji, &[0x7300, 0x730f]),
    (Chip::Carrizo, &[0x9870, 0x9874, 0x9875, 0x9876, 0x9877]),
    (Chip::Stoney, &[0x98e4]),
    (
        Chip::Polaris10,
        &[0x67c0, 0x67c1, 0x67c2, 0x67c4, 0x67c7, 0x67c8, 0x67c9, 0x67ca, 0x67cc, 0x67cf, 0x67d0, 0x67df, 0x6fdf],
    ),
    // 67FF con revisión E3, E7, F3 o F7 es un Polaris 10: se mira al arrancar.
    (Chip::Polaris11, &[0x67e0, 0x67e1, 0x67e3, 0x67e7, 0x67e8, 0x67e9, 0x67eb, 0x67ef, 0x67ff]),
    (Chip::Polaris12, &[0x6980, 0x6981, 0x6985, 0x6986, 0x6987, 0x6995, 0x6997, 0x699f]),
    (Chip::VegaM, &[0x694c, 0x694e, 0x694f]),
];

const fn cuantas() -> usize {
    let mut n = 0;
    let mut i = 0;
    while i < APARATOS.len() {
        n += APARATOS[i].1.len();
        i += 1;
    }
    n
}

const fn reglas<const N: usize>() -> [Regla; N] {
    let mut salida = [Regla::VACIA; N];
    let mut n = 0;
    let mut i = 0;
    while i < APARATOS.len() {
        let (chip, lista) = APARATOS[i];
        let mut j = 0;
        while j < lista.len() {
            salida[n] = Regla::pci(AMD, lista[j]).dato(chip.numero());
            n += 1;
            j += 1;
        }
        i += 1;
    }
    salida
}

const REGLAS_PCI: [Regla; cuantas()] = reglas();

controlador::modulo! {
    nombre: "ctl-video-radeon-gcn",
    familia: Video,
    reglas: &REGLAS_PCI,
    firmware: &[
        "amdgpu/tahiti_*.bin",
        "amdgpu/pitcairn_*.bin",
        "amdgpu/verde_*.bin",
        "amdgpu/oland_*.bin",
        "amdgpu/hainan_*.bin",
        "amdgpu/si58_mc.bin",
        "amdgpu/vce_1_0_0.bin",
        "amdgpu/bonaire_*.bin",
        "amdgpu/hawaii_*.bin",
        "amdgpu/kaveri_*.bin",
        "amdgpu/kabini_*.bin",
        "amdgpu/mullins_*.bin",
        "amdgpu/topaz_*.bin",
        "amdgpu/tonga_*.bin",
        "amdgpu/fiji_*.bin",
        "amdgpu/carrizo_*.bin",
        "amdgpu/stoney_*.bin",
        "amdgpu/polaris10_*.bin",
        "amdgpu/polaris11_*.bin",
        "amdgpu/polaris12_*.bin",
        "amdgpu/vegam_*.bin",
    ],
    iniciar: controlador_video::iniciar,
}
