//! Arreglos por modelo de equipo de Conexant y Synaptics. Tabla sacada con un programa de los
//! datos de hardware que otros sistemas publican (subsistema, pines, verbos,
//! coeficientes, GPIO, luces): ver I-110. No se edita a mano.
//! CXT5045_FIXUPS: 6 equipos en la fuente, 2 aquí.
//! CXT5047_FIXUPS: 1 equipos en la fuente, 0 aquí.
//! CXT5051_FIXUPS: 2 equipos en la fuente, 2 aquí.
//! CXT5066_FIXUPS: 52 equipos en la fuente, 39 aquí.

use codec_hda::{Arreglo, Gpio, Led, Modelo, Rasgos, m};

const A0: &[Arreglo] = &[Arreglo { pines: &[(0x12, 0x90a60160)], ..Arreglo::NINGUNO }];
const A1: &[Arreglo] = &[Arreglo { pines: &[(0x10, 0x961701f0), (0x12, 0x02a1901e), (0x14, 0x95a70110)], ..Arreglo::NINGUNO }];
const A2: &[Arreglo] = &[Arreglo { pines: &[(0x17, 0x400001f0), (0x1d, 0x97a70120)], ..Arreglo::NINGUNO }];
const A3: &[Arreglo] = &[Arreglo { pines: &[(0x16, 0x042140ff), (0x17, 0x21a11000), (0x19, 0x2121103f), (0x1c, 0x21440100)], ..Arreglo::NINGUNO }];
const A4: &[Arreglo] = &[Arreglo { verbos: &[(0x01, 0x716, 0x01), (0x01, 0x717, 0x01), (0x01, 0x715, 0x01)], ..Arreglo::NINGUNO }];
const A5: &[Arreglo] = &[Arreglo { pines: &[(0x16, 0x21011020), (0x18, 0x2181103f)], gpio: Some(Gpio { mascara: 0x03, direccion: 0x03, dato: 0x00 }), ..Arreglo::NINGUNO }];
const A6: &[Arreglo] = &[Arreglo { gpio: Some(Gpio { mascara: 0x03, direccion: 0x03, dato: 0x00 }), ..Arreglo::NINGUNO }];
const A7: &[Arreglo] = &[Arreglo { pines: &[(0x1d, 0x91170111)], ..Arreglo::NINGUNO }];
const A8: &[Arreglo] = &[Arreglo { pines: &[(0x1a, 0x02a1113c)], ..Arreglo::NINGUNO }];
const A9: &[Arreglo] = &[Arreglo { gpio: Some(Gpio { mascara: 0x30, direccion: 0x30, dato: 0x00 }), ..Arreglo::NINGUNO }];
const A10: &[Arreglo] = &[Arreglo { pines: &[(0x18, 0x03a1913d)], ..Arreglo::NINGUNO }];
const A11: &[Arreglo] = &[Arreglo { pines: &[(0x16, 0x03211040), (0x17, 0x91170110), (0x18, 0x95a70130), (0x19, 0x03a11020), (0x1a, 0x40f001f0), (0x21, 0x40f001f0)], ..Arreglo::NINGUNO }];
const A12: &[Arreglo] = &[Arreglo { pines: &[(0x19, 0x042110ff), (0x1a, 0x21a190f0), (0x1c, 0x212140ff)], ..Arreglo::NINGUNO }];
const A13: &[Arreglo] = &[Arreglo { pines: &[(0x1a, 0x90a10020), (0x1b, 0x03a11020), (0x1d, 0x400101f0), (0x1e, 0x40a701f0), (0x20, 0x404501f0), (0x22, 0x404401f0), (0x23, 0x40a701f0)], ..Arreglo::NINGUNO }];
const A14: &[Arreglo] = &[Arreglo { pines: &[(0x1d, 0x82170111)], ..Arreglo::NINGUNO }];
const R0: Rasgos = Rasgos { led_mudo: Led::Ninguno, led_micro: Led::Ninguno, diadema: false, amplificador: "" };
const R1: Rasgos = Rasgos { led_mudo: Led::Gpio { mascara: 0x1, invertido: false }, led_micro: Led::Gpio { mascara: 0x2, invertido: false }, diadema: false, amplificador: "" };
const R2: Rasgos = Rasgos { led_mudo: Led::Ninguno, led_micro: Led::Ninguno, diadema: true, amplificador: "" };
const R3: Rasgos = Rasgos { led_mudo: Led::Gpio { mascara: 0x10, invertido: false }, led_micro: Led::Gpio { mascara: 0x20, invertido: false }, diadema: false, amplificador: "" };
pub static CXT5045_FIXUPS: &[Modelo] = &[
    m(0x103c30d5, 0xffffffff, false, A0, &R0),
    m(0x1179ff31, 0xffffffff, false, A1, &R0),
];
pub static CXT5047_FIXUPS: &[Modelo] = &[

];
pub static CXT5051_FIXUPS: &[Modelo] = &[
    m(0x103c360b, 0xffffffff, false, A2, &R0),
    m(0x17aa20f2, 0xffffffff, false, A3, &R0),
];
pub static CXT5066_FIXUPS: &[Modelo] = &[
    m(0x1025054c, 0xffffffff, false, A4, &R0),
    m(0x1025054f, 0xffffffff, false, A4, &R0),
    m(0x103c8079, 0xffffffff, false, A5, &R1),
    m(0x103c807c, 0xffffffff, false, A5, &R1),
    m(0x103c80fd, 0xffffffff, false, A5, &R1),
    m(0x103c814f, 0xffffffff, false, A6, &R1),
    m(0x103c8174, 0xffffffff, false, A7, &R0),
    m(0x103c822e, 0xffffffff, false, A6, &R1),
    m(0x103c8231, 0xffffffff, false, A6, &R1),
    m(0x103c828c, 0xffffffff, false, A5, &R1),
    m(0x103c8299, 0xffffffff, false, A8, &R2),
    m(0x103c829a, 0xffffffff, false, A8, &R2),
    m(0x103c82b4, 0xffffffff, false, A8, &R2),
    m(0x103c836e, 0xffffffff, false, A6, &R1),
    m(0x103c837f, 0xffffffff, false, A6, &R1),
    m(0x103c83b2, 0xffffffff, false, A5, &R1),
    m(0x103c83b3, 0xffffffff, false, A5, &R1),
    m(0x103c83d3, 0xffffffff, false, A5, &R1),
    m(0x103c8402, 0xffffffff, false, A6, &R1),
    m(0x103c8427, 0xffffffff, false, A9, &R3),
    m(0x103c844f, 0xffffffff, false, A9, &R3),
    m(0x103c8455, 0xffffffff, false, A8, &R2),
    m(0x103c8456, 0xffffffff, false, A8, &R2),
    m(0x103c8457, 0xffffffff, false, A8, &R2),
    m(0x103c8458, 0xffffffff, false, A8, &R2),
    m(0x1043138d, 0xffffffff, false, A10, &R0),
    m(0x14f10265, 0xffffffff, false, A11, &R0),
    m(0x17aa20f2, 0xffffffff, false, A12, &R0),
    m(0x17aa215e, 0xffffffff, false, A12, &R0),
    m(0x17aa215f, 0xffffffff, false, A12, &R0),
    m(0x17aa21ce, 0xffffffff, false, A12, &R0),
    m(0x17aa21cf, 0xffffffff, false, A12, &R0),
    m(0x17aa21d2, 0xffffffff, false, A12, &R0),
    m(0x17aa21da, 0xffffffff, false, A12, &R0),
    m(0x17aa21db, 0xffffffff, false, A12, &R0),
    m(0x1c062011, 0xffffffff, false, A13, &R0),
    m(0x1c062012, 0xffffffff, false, A13, &R0),
    m(0x278212c3, 0xffffffff, true, A14, &R0),
    m(0x278212c5, 0xffffffff, true, A14, &R0),
];
