//! Arreglos por modelo de equipo de Analog Devices. Tabla sacada con un programa de los
//! datos de hardware que otros sistemas publican (subsistema, pines, verbos,
//! coeficientes, GPIO, luces): ver I-110. No se edita a mano.
//! AD1986A_FIXUP_TBL: 15 equipos en la fuente, 11 aquí.
//! AD1981_FIXUP_TBL: 4 equipos en la fuente, 0 aquí.
//! AD1884_FIXUP_TBL: 3 equipos en la fuente, 2 aquí.

use codec_hda::{Arreglo, Led, Modelo, Rasgos, co, m};

const A0: &[Arreglo] = &[Arreglo { pines: &[(0x1d, 0x90a7013e)], ..Arreglo::NINGUNO }];
const A1: &[Arreglo] = &[Arreglo { pines: &[(0x1a, 0x02214021), (0x1b, 0x01014011), (0x1c, 0x01813030), (0x1d, 0x01a19020), (0x1e, 0x411111f0), (0x1f, 0x02a190f0), (0x20, 0x411111f0)], ..Arreglo::NINGUNO }];
const A2: &[Arreglo] = &[Arreglo { pines: &[(0x1a, 0x02214021), (0x1b, 0x90170110), (0x1c, 0x411111f0), (0x1d, 0x411111f0), (0x1e, 0x411111f0), (0x1f, 0x02a191f0), (0x20, 0x411111f0)], ..Arreglo::NINGUNO }];
const A3: &[Arreglo] = &[Arreglo { pines: &[(0x1b, 0x90170110), (0x1d, 0x90a7013e), (0x20, 0x411111f0), (0x24, 0x411111f0)], ..Arreglo::NINGUNO }];
const A4: &[Arreglo] = &[Arreglo { pines: &[(0x1b, 0x90170110), (0x1d, 0x90a7013e)], ..Arreglo::NINGUNO }];
const A5: &[Arreglo] = &[Arreglo { pines: &[(0x1a, 0x0421402f), (0x1b, 0x90170110), (0x1c, 0x411111f0), (0x1d, 0x90a70130), (0x1e, 0x411111f0), (0x1f, 0x04a19040), (0x20, 0x411111f0), (0x21, 0x411111f0), (0x22, 0x411111f0), (0x23, 0x411111f0), (0x24, 0x411111f0), (0x25, 0x411111f0)], ..Arreglo::NINGUNO }];
const A6: &[Arreglo] = &[Arreglo { coeficientes: &[co(0x01, 0x13f7, 0xffff, 0x0008)], ..Arreglo::NINGUNO }];
const R0: Rasgos = Rasgos { led_mudo: Led::Ninguno, led_micro: Led::Ninguno, diadema: false, amplificador: "" };
pub static AD1986A_FIXUP_TBL: &[Modelo] = &[
    m(0x103c30af, 0xffffffff, false, A0, &R0),
    m(0x10431153, 0xffffffff, false, A0, &R0),
    m(0x1043ff00, 0xffff8100, false, A1, &R0),
    m(0x1043ff00, 0xffff8200, false, A1, &R0),
    m(0x10decb84, 0xffffffff, false, A1, &R0),
    m(0x144dc01e, 0xffffffff, false, A2, &R0),
    m(0x144dff00, 0xffffc000, false, A3, &R0),
    m(0x144dc027, 0xffffffff, false, A4, &R0),
    m(0x1631c022, 0xffffffff, false, A5, &R0),
    m(0x17aa1011, 0xffffffff, false, A1, &R0),
    m(0x17aa1017, 0xffffffff, false, A1, &R0),
];
pub static AD1981_FIXUP_TBL: &[Modelo] = &[

];
pub static AD1884_FIXUP_TBL: &[Modelo] = &[
    m(0x103c2a82, 0xffffffff, false, A6, &R0),
    m(0x17aa0000, 0xffff0000, false, A6, &R0),
];
