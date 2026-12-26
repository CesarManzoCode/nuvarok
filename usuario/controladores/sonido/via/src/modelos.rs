//! Arreglos por modelo de equipo de VIA. Tabla sacada con un programa de los
//! datos de hardware que otros sistemas publican (subsistema, pines, verbos,
//! coeficientes, GPIO, luces): ver I-110. No se edita a mano.
//! VT2002P_FIXUPS: 4 equipos en la fuente, 1 aquí.

use codec_hda::{Arreglo, Led, Modelo, Rasgos, m};

const A0: &[Arreglo] = &[Arreglo { pines: &[(0x24, 0x991301f0), (0x33, 0x991301f1)], ..Arreglo::NINGUNO }];
const R0: Rasgos = Rasgos { led_mudo: Led::Ninguno, led_micro: Led::Ninguno, diadema: false, amplificador: "" };
pub static VT2002P_FIXUPS: &[Modelo] = &[
    m(0x10431487, 0xffffffff, false, A0, &R0),
];
