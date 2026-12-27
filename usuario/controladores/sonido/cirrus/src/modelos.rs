//! Arreglos por modelo de equipo de Cirrus Logic (CS420x y CS421x). Tabla sacada con un programa de los
//! datos de hardware que otros sistemas publican (subsistema, pines, verbos,
//! coeficientes, GPIO, luces): ver I-110. No se edita a mano.
//! CS420X_FIXUP_TBL: 12 equipos en la fuente, 8 aquí.
//! CS4208_FIXUP_TBL: 1 equipos en la fuente, 0 aquí.
//! CS4208_MAC_FIXUP_TBL: 6 equipos en la fuente, 6 aquí.
//! CS421X_FIXUP_TBL: 1 equipos en la fuente, 1 aquí.

use codec_hda::{Arreglo, Gpio, Led, Modelo, Rasgos, co, m};

const A0: &[Arreglo] = &[Arreglo { pines: &[(0x09, 0x012b4050), (0x0a, 0x90100141), (0x0b, 0x90100140), (0x0c, 0x018b3020), (0x0d, 0x90a00110), (0x0e, 0x400000f0), (0x0f, 0x01cbe030), (0x10, 0x014be060), (0x12, 0x400000f0), (0x15, 0x400000f0)], ..Arreglo::NINGUNO }];
const A1: &[Arreglo] = &[Arreglo { pines: &[(0x09, 0x012b4030), (0x0a, 0x90100121), (0x0b, 0x90100120), (0x0c, 0x400000f0), (0x0d, 0x90a00110), (0x0e, 0x400000f0), (0x0f, 0x400000f0), (0x10, 0x014be040), (0x12, 0x400000f0), (0x15, 0x400000f0)], gpio: Some(Gpio { mascara: 0x0a, direccion: 0x0a, dato: 0x0a }), ..Arreglo::NINGUNO }];
const A2: &[Arreglo] = &[Arreglo { coeficientes: &[co(0x11, 0x02, 0xffff, 0x102a)], gpio: Some(Gpio { mascara: 0x0a, direccion: 0x0a, dato: 0x0a }), ..Arreglo::NINGUNO }];
const A3: &[Arreglo] = &[Arreglo { pines: &[(0x0d, 0x40ab90f0), (0x0e, 0x90a600f0), (0x12, 0x50a600f0)], gpio: Some(Gpio { mascara: 0x0a, direccion: 0x0a, dato: 0x0a }), ..Arreglo::NINGUNO }];
const A4: &[Arreglo] = &[Arreglo { pines: &[(0x09, 0x012b4030), (0x0a, 0x400000f0), (0x0b, 0x90100120), (0x0c, 0x400000f0), (0x0d, 0x90a00110), (0x0e, 0x400000f0), (0x0f, 0x400000f0), (0x10, 0x400000f0), (0x12, 0x400000f0), (0x15, 0x400000f0)], gpio: Some(Gpio { mascara: 0x0a, direccion: 0x0a, dato: 0x0a }), ..Arreglo::NINGUNO }];
const A5: &[Arreglo] = &[Arreglo { gpio: Some(Gpio { mascara: 0x01, direccion: 0x01, dato: 0x01 }), ..Arreglo::NINGUNO }];
const A6: &[Arreglo] = &[Arreglo { pines: &[(0x18, 0x00ab9150), (0x21, 0x004be140)], gpio: Some(Gpio { mascara: 0x01, direccion: 0x01, dato: 0x01 }), ..Arreglo::NINGUNO }];
const A7: &[Arreglo] = &[Arreglo { pines: &[(0x10, 0x032120f0), (0x11, 0x500000f0), (0x12, 0x90100010), (0x13, 0x500000f0), (0x14, 0x500000f0), (0x15, 0x770000f0), (0x16, 0x770000f0), (0x17, 0x430000f0), (0x18, 0x43ab9030), (0x19, 0x770000f0), (0x1a, 0x770000f0), (0x1b, 0x770000f0), (0x1c, 0x90a00090), (0x1d, 0x500000f0), (0x1e, 0x500000f0), (0x1f, 0x500000f0), (0x20, 0x500000f0), (0x21, 0x430000f0), (0x22, 0x430000f0)], gpio: Some(Gpio { mascara: 0x01, direccion: 0x01, dato: 0x01 }), ..Arreglo::NINGUNO }];
const A8: &[Arreglo] = &[Arreglo { pines: &[(0x05, 0x0321401f), (0x06, 0x90170010), (0x07, 0x03813031), (0x08, 0xb7a70037), (0x09, 0xb7a6003e), (0x0a, 0x034510f0)], ..Arreglo::NINGUNO }];
const R0: Rasgos = Rasgos { led_mudo: Led::Ninguno, led_micro: Led::Ninguno, diadema: false, amplificador: "" };
pub static CS420X_FIXUP_TBL: &[Modelo] = &[
    m(0x10de0ac0, 0xffffffff, false, A0, &R0),
    m(0x10de0d94, 0xffffffff, false, A1, &R0),
    m(0x10decb79, 0xffffffff, false, A1, &R0),
    m(0x10decb89, 0xffffffff, false, A1, &R0),
    m(0x106b1c00, 0xffffffff, false, A2, &R0),
    m(0x106b2800, 0xffffffff, false, A3, &R0),
    m(0x106b5600, 0xffffffff, false, A2, &R0),
    m(0x106b5b00, 0xffffffff, false, A4, &R0),
];
pub static CS4208_FIXUP_TBL: &[Modelo] = &[

];
pub static CS4208_MAC_FIXUP_TBL: &[Modelo] = &[
    m(0x106b5e00, 0xffffffff, false, A5, &R0),
    m(0x106b6c00, 0xffffffff, false, A6, &R0),
    m(0x106b7100, 0xffffffff, false, A7, &R0),
    m(0x106b7200, 0xffffffff, false, A7, &R0),
    m(0x106b7800, 0xffffffff, false, A6, &R0),
    m(0x106b7b00, 0xffffffff, false, A5, &R0),
];
pub static CS421X_FIXUP_TBL: &[Modelo] = &[
    m(0x80865001, 0xffffffff, false, A8, &R0),
];
