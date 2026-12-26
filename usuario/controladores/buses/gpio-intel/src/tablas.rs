//! Disposición de las comunidades de cada controlador de pines de Intel, por su
//! `_HID`. Son datos de hardware: desplazamientos de registros, grupos de pines y
//! el número de GPIO con que el ACPI nombra a cada uno.

use crate::pch::{Comunidad, Grupo, Juego, Modelo};

const SPTLP_G0: &[Grupo] = &[
    Grupo::de(0, 0, 24, 0, 0),
    Grupo::de(1, 24, 24, 24, 4),
];
const SPTLP_G1: &[Grupo] = &[
    Grupo::de(0, 48, 24, 48, 0),
    Grupo::de(1, 72, 24, 72, 4),
    Grupo::de(2, 96, 24, 96, 8),
];
const SPTLP_G2: &[Grupo] = &[
    Grupo::de(0, 120, 24, 120, 0),
    Grupo::de(1, 144, 8, 144, 4),
];
const SPTLP: Juego = Juego {
    uid: "",
    nombre: "sptlp",
    comunidades: &[
        Comunidad { barra: 0, padown: 0x20, bloqueo: 0xa0, hostown: 0xd0, estado: 0x100, habilitar: 0x120, primero: 0, cuantos: 48, grupos: SPTLP_G0 },
        Comunidad { barra: 1, padown: 0x20, bloqueo: 0xa0, hostown: 0xd0, estado: 0x100, habilitar: 0x120, primero: 48, cuantos: 72, grupos: SPTLP_G1 },
        Comunidad { barra: 2, padown: 0x20, bloqueo: 0xa0, hostown: 0xd0, estado: 0x100, habilitar: 0x120, primero: 120, cuantos: 32, grupos: SPTLP_G2 },
    ],
};

const SPTH_G0: &[Grupo] = &[
    Grupo::de(0, 0, 24, 0, 0),
    Grupo::de(1, 24, 24, 24, 3),
];
const SPTH_G1: &[Grupo] = &[
    Grupo::de(0, 48, 24, 48, 0),
    Grupo::de(1, 72, 24, 72, 3),
    Grupo::de(2, 96, 13, 96, 6),
    Grupo::de(3, 109, 24, 120, 8),
    Grupo::de(4, 133, 24, 144, 11),
    Grupo::de(5, 157, 24, 168, 14),
];
const SPTH_G2: &[Grupo] = &[
    Grupo::de(0, 181, 11, 192, 0),
];
const SPTH: Juego = Juego {
    uid: "",
    nombre: "spth",
    comunidades: &[
        Comunidad { barra: 0, padown: 0x20, bloqueo: 0x90, hostown: 0xd0, estado: 0x100, habilitar: 0x120, primero: 0, cuantos: 48, grupos: SPTH_G0 },
        Comunidad { barra: 1, padown: 0x20, bloqueo: 0x90, hostown: 0xd0, estado: 0x100, habilitar: 0x120, primero: 48, cuantos: 133, grupos: SPTH_G1 },
        Comunidad { barra: 2, padown: 0x20, bloqueo: 0x90, hostown: 0xd0, estado: 0x100, habilitar: 0x120, primero: 181, cuantos: 11, grupos: SPTH_G2 },
    ],
};

const APL_NORTH_G0: &[Grupo] = &[
    Grupo::de(0, 0, 32, 0, 0),
    Grupo::de(1, 32, 32, 32, 4),
    Grupo::de(2, 64, 14, 64, 8),
];
const APL_NORTH: Juego = Juego {
    uid: "1",
    nombre: "apl_north",
    comunidades: &[
        Comunidad { barra: 0, padown: 0x20, bloqueo: 0x60, hostown: 0x80, estado: 0x100, habilitar: 0x110, primero: 0, cuantos: 78, grupos: APL_NORTH_G0 },
    ],
};

const APL_NORTHWEST_G0: &[Grupo] = &[
    Grupo::de(0, 0, 32, 0, 0),
    Grupo::de(1, 32, 32, 32, 4),
    Grupo::de(2, 64, 13, 64, 8),
];
const APL_NORTHWEST: Juego = Juego {
    uid: "2",
    nombre: "apl_northwest",
    comunidades: &[
        Comunidad { barra: 0, padown: 0x20, bloqueo: 0x60, hostown: 0x80, estado: 0x100, habilitar: 0x110, primero: 0, cuantos: 77, grupos: APL_NORTHWEST_G0 },
    ],
};

const APL_WEST_G0: &[Grupo] = &[
    Grupo::de(0, 0, 32, 0, 0),
    Grupo::de(1, 32, 15, 32, 4),
];
const APL_WEST: Juego = Juego {
    uid: "3",
    nombre: "apl_west",
    comunidades: &[
        Comunidad { barra: 0, padown: 0x20, bloqueo: 0x60, hostown: 0x80, estado: 0x100, habilitar: 0x110, primero: 0, cuantos: 47, grupos: APL_WEST_G0 },
    ],
};

const APL_SOUTHWEST_G0: &[Grupo] = &[
    Grupo::de(0, 0, 32, 0, 0),
    Grupo::de(1, 32, 11, 32, 4),
];
const APL_SOUTHWEST: Juego = Juego {
    uid: "4",
    nombre: "apl_southwest",
    comunidades: &[
        Comunidad { barra: 0, padown: 0x20, bloqueo: 0x60, hostown: 0x80, estado: 0x100, habilitar: 0x110, primero: 0, cuantos: 43, grupos: APL_SOUTHWEST_G0 },
    ],
};

const BXT_NORTH_G0: &[Grupo] = &[
    Grupo::de(0, 0, 32, 0, 0),
    Grupo::de(1, 32, 32, 32, 4),
    Grupo::de(2, 64, 19, 64, 8),
];
const BXT_NORTH: Juego = Juego {
    uid: "1",
    nombre: "bxt_north",
    comunidades: &[
        Comunidad { barra: 0, padown: 0x20, bloqueo: 0x60, hostown: 0x80, estado: 0x100, habilitar: 0x110, primero: 0, cuantos: 83, grupos: BXT_NORTH_G0 },
    ],
};

const BXT_NORTHWEST_G0: &[Grupo] = &[
    Grupo::de(0, 0, 32, 0, 0),
    Grupo::de(1, 32, 32, 32, 4),
    Grupo::de(2, 64, 8, 64, 8),
];
const BXT_NORTHWEST: Juego = Juego {
    uid: "2",
    nombre: "bxt_northwest",
    comunidades: &[
        Comunidad { barra: 0, padown: 0x20, bloqueo: 0x60, hostown: 0x80, estado: 0x100, habilitar: 0x110, primero: 0, cuantos: 72, grupos: BXT_NORTHWEST_G0 },
    ],
};

const BXT_WEST_G0: &[Grupo] = &[
    Grupo::de(0, 0, 32, 0, 0),
    Grupo::de(1, 32, 10, 32, 4),
];
const BXT_WEST: Juego = Juego {
    uid: "3",
    nombre: "bxt_west",
    comunidades: &[
        Comunidad { barra: 0, padown: 0x20, bloqueo: 0x60, hostown: 0x80, estado: 0x100, habilitar: 0x110, primero: 0, cuantos: 42, grupos: BXT_WEST_G0 },
    ],
};

const BXT_SOUTHWEST_G0: &[Grupo] = &[
    Grupo::de(0, 0, 31, 0, 0),
];
const BXT_SOUTHWEST: Juego = Juego {
    uid: "4",
    nombre: "bxt_southwest",
    comunidades: &[
        Comunidad { barra: 0, padown: 0x20, bloqueo: 0x60, hostown: 0x80, estado: 0x100, habilitar: 0x110, primero: 0, cuantos: 31, grupos: BXT_SOUTHWEST_G0 },
    ],
};

const BXT_SOUTH_G0: &[Grupo] = &[
    Grupo::de(0, 0, 20, 0, 0),
];
const BXT_SOUTH: Juego = Juego {
    uid: "5",
    nombre: "bxt_south",
    comunidades: &[
        Comunidad { barra: 0, padown: 0x20, bloqueo: 0x60, hostown: 0x80, estado: 0x100, habilitar: 0x110, primero: 0, cuantos: 20, grupos: BXT_SOUTH_G0 },
    ],
};

const GLK_NORTHWEST_G0: &[Grupo] = &[
    Grupo::de(0, 0, 32, 0, 0),
    Grupo::de(1, 32, 32, 32, 4),
    Grupo::de(2, 64, 16, 64, 8),
];
const GLK_NORTHWEST: Juego = Juego {
    uid: "1",
    nombre: "glk_northwest",
    comunidades: &[
        Comunidad { barra: 0, padown: 0x20, bloqueo: 0x80, hostown: 0xb0, estado: 0x100, habilitar: 0x110, primero: 0, cuantos: 80, grupos: GLK_NORTHWEST_G0 },
    ],
};

const GLK_NORTH_G0: &[Grupo] = &[
    Grupo::de(0, 0, 32, 0, 0),
    Grupo::de(1, 32, 32, 32, 4),
    Grupo::de(2, 64, 16, 64, 8),
];
const GLK_NORTH: Juego = Juego {
    uid: "2",
    nombre: "glk_north",
    comunidades: &[
        Comunidad { barra: 0, padown: 0x20, bloqueo: 0x80, hostown: 0xb0, estado: 0x100, habilitar: 0x110, primero: 0, cuantos: 80, grupos: GLK_NORTH_G0 },
    ],
};

const GLK_AUDIO_G0: &[Grupo] = &[
    Grupo::de(0, 0, 20, 0, 0),
];
const GLK_AUDIO: Juego = Juego {
    uid: "3",
    nombre: "glk_audio",
    comunidades: &[
        Comunidad { barra: 0, padown: 0x20, bloqueo: 0x80, hostown: 0xb0, estado: 0x100, habilitar: 0x110, primero: 0, cuantos: 20, grupos: GLK_AUDIO_G0 },
    ],
};

const GLK_SCC_G0: &[Grupo] = &[
    Grupo::de(0, 0, 32, 0, 0),
    Grupo::de(1, 32, 3, 32, 4),
];
const GLK_SCC: Juego = Juego {
    uid: "4",
    nombre: "glk_scc",
    comunidades: &[
        Comunidad { barra: 0, padown: 0x20, bloqueo: 0x80, hostown: 0xb0, estado: 0x100, habilitar: 0x110, primero: 0, cuantos: 35, grupos: GLK_SCC_G0 },
    ],
};

const CNLH_G0: &[Grupo] = &[
    Grupo::de(0, 0, 25, 0, 0),
    Grupo::de(1, 25, 26, 32, 4),
];
const CNLH_G1: &[Grupo] = &[
    Grupo::de(0, 51, 24, 64, 0),
    Grupo::de(1, 75, 24, 96, 3),
    Grupo::de(2, 99, 8, 128, 6),
    Grupo::de(3, 107, 8, -1, 7),
    Grupo::de(4, 115, 32, 160, 8),
    Grupo::de(5, 147, 8, -1, 12),
];
const CNLH_G2: &[Grupo] = &[
    Grupo::de(0, 155, 24, 192, 0),
    Grupo::de(1, 179, 24, 224, 3),
    Grupo::de(2, 203, 13, 256, 6),
    Grupo::de(3, 216, 24, 288, 8),
    Grupo::de(4, 240, 9, -1, 11),
];
const CNLH_G3: &[Grupo] = &[
    Grupo::de(0, 249, 11, -1, 0),
    Grupo::de(1, 260, 9, -1, 2),
    Grupo::de(2, 269, 18, 320, 4),
    Grupo::de(3, 287, 12, 352, 7),
];
const CNLH: Juego = Juego {
    uid: "",
    nombre: "cnlh",
    comunidades: &[
        Comunidad { barra: 0, padown: 0x20, bloqueo: 0x80, hostown: 0xc0, estado: 0x100, habilitar: 0x120, primero: 0, cuantos: 51, grupos: CNLH_G0 },
        Comunidad { barra: 1, padown: 0x20, bloqueo: 0x80, hostown: 0xc0, estado: 0x100, habilitar: 0x120, primero: 51, cuantos: 104, grupos: CNLH_G1 },
        Comunidad { barra: 2, padown: 0x20, bloqueo: 0x80, hostown: 0xc0, estado: 0x100, habilitar: 0x120, primero: 155, cuantos: 94, grupos: CNLH_G2 },
        Comunidad { barra: 3, padown: 0x20, bloqueo: 0x80, hostown: 0xc0, estado: 0x100, habilitar: 0x120, primero: 249, cuantos: 50, grupos: CNLH_G3 },
    ],
};

const CNLLP_G0: &[Grupo] = &[
    Grupo::de(0, 0, 25, 0, 0),
    Grupo::de(1, 25, 26, 32, 4),
    Grupo::de(2, 51, 8, 64, 8),
    Grupo::de(3, 59, 9, -1, 9),
];
const CNLLP_G1: &[Grupo] = &[
    Grupo::de(0, 68, 25, 96, 0),
    Grupo::de(1, 93, 24, 128, 4),
    Grupo::de(2, 117, 24, 160, 7),
    Grupo::de(3, 141, 32, 192, 10),
    Grupo::de(4, 173, 8, 224, 14),
];
const CNLLP_G2: &[Grupo] = &[
    Grupo::de(0, 181, 24, 256, 0),
    Grupo::de(1, 205, 24, 288, 3),
    Grupo::de(2, 229, 9, -1, 6),
    Grupo::de(3, 238, 6, -1, 8),
];
const CNLLP: Juego = Juego {
    uid: "",
    nombre: "cnllp",
    comunidades: &[
        Comunidad { barra: 0, padown: 0x20, bloqueo: 0x80, hostown: 0xb0, estado: 0x100, habilitar: 0x120, primero: 0, cuantos: 68, grupos: CNLLP_G0 },
        Comunidad { barra: 1, padown: 0x20, bloqueo: 0x80, hostown: 0xb0, estado: 0x100, habilitar: 0x120, primero: 68, cuantos: 113, grupos: CNLLP_G1 },
        Comunidad { barra: 2, padown: 0x20, bloqueo: 0x80, hostown: 0xb0, estado: 0x100, habilitar: 0x120, primero: 181, cuantos: 63, grupos: CNLLP_G2 },
    ],
};

const ICLLP_G0: &[Grupo] = &[
    Grupo::de(0, 0, 8, 0, 0),
    Grupo::de(1, 8, 26, 32, 1),
    Grupo::de(2, 34, 25, 64, 5),
];
const ICLLP_G1: &[Grupo] = &[
    Grupo::de(0, 59, 24, 96, 0),
    Grupo::de(1, 83, 21, 128, 3),
    Grupo::de(2, 104, 20, 160, 6),
    Grupo::de(3, 124, 29, 192, 9),
];
const ICLLP_G2: &[Grupo] = &[
    Grupo::de(0, 153, 24, 224, 0),
    Grupo::de(1, 177, 6, -1, 3),
    Grupo::de(2, 183, 24, 256, 4),
    Grupo::de(3, 207, 9, -1, 7),
];
const ICLLP_G3: &[Grupo] = &[
    Grupo::de(0, 216, 8, 288, 0),
    Grupo::de(1, 224, 8, 320, 1),
    Grupo::de(2, 232, 9, -1, 2),
];
const ICLLP: Juego = Juego {
    uid: "",
    nombre: "icllp",
    comunidades: &[
        Comunidad { barra: 0, padown: 0x20, bloqueo: 0x80, hostown: 0xb0, estado: 0x100, habilitar: 0x110, primero: 0, cuantos: 59, grupos: ICLLP_G0 },
        Comunidad { barra: 1, padown: 0x20, bloqueo: 0x80, hostown: 0xb0, estado: 0x100, habilitar: 0x110, primero: 59, cuantos: 94, grupos: ICLLP_G1 },
        Comunidad { barra: 2, padown: 0x20, bloqueo: 0x80, hostown: 0xb0, estado: 0x100, habilitar: 0x110, primero: 153, cuantos: 63, grupos: ICLLP_G2 },
        Comunidad { barra: 3, padown: 0x20, bloqueo: 0x80, hostown: 0xb0, estado: 0x100, habilitar: 0x110, primero: 216, cuantos: 25, grupos: ICLLP_G3 },
    ],
};

const ICLN_G0: &[Grupo] = &[
    Grupo::de(0, 0, 9, -1, 0),
    Grupo::de(1, 9, 26, 32, 2),
    Grupo::de(2, 35, 21, 64, 6),
    Grupo::de(3, 56, 8, 96, 9),
    Grupo::de(4, 64, 8, 128, 10),
];
const ICLN_G1: &[Grupo] = &[
    Grupo::de(0, 72, 24, 160, 0),
    Grupo::de(1, 96, 26, 192, 3),
    Grupo::de(2, 122, 29, 224, 7),
    Grupo::de(3, 151, 24, 256, 11),
];
const ICLN_G2: &[Grupo] = &[
    Grupo::de(0, 175, 6, -1, 0),
    Grupo::de(1, 181, 24, 288, 1),
];
const ICLN_G3: &[Grupo] = &[
    Grupo::de(0, 205, 8, 0, 0),
];
const ICLN: Juego = Juego {
    uid: "",
    nombre: "icln",
    comunidades: &[
        Comunidad { barra: 0, padown: 0x20, bloqueo: 0x80, hostown: 0xb0, estado: 0x100, habilitar: 0x120, primero: 0, cuantos: 72, grupos: ICLN_G0 },
        Comunidad { barra: 1, padown: 0x20, bloqueo: 0x80, hostown: 0xb0, estado: 0x100, habilitar: 0x120, primero: 72, cuantos: 103, grupos: ICLN_G1 },
        Comunidad { barra: 2, padown: 0x20, bloqueo: 0x80, hostown: 0xb0, estado: 0x100, habilitar: 0x120, primero: 175, cuantos: 30, grupos: ICLN_G2 },
        Comunidad { barra: 3, padown: 0x20, bloqueo: 0x80, hostown: 0xb0, estado: 0x100, habilitar: 0x120, primero: 205, cuantos: 8, grupos: ICLN_G3 },
    ],
};

const JSL_G0: &[Grupo] = &[
    Grupo::de(0, 0, 20, 320, 0),
    Grupo::de(1, 20, 9, -1, 3),
    Grupo::de(2, 29, 26, 32, 5),
    Grupo::de(3, 55, 21, 64, 9),
    Grupo::de(4, 76, 8, 96, 12),
    Grupo::de(5, 84, 8, 128, 13),
];
const JSL_G1: &[Grupo] = &[
    Grupo::de(0, 92, 24, 160, 0),
    Grupo::de(1, 116, 26, 192, 3),
    Grupo::de(2, 142, 29, 224, 7),
    Grupo::de(3, 171, 24, 256, 11),
];
const JSL_G2: &[Grupo] = &[
    Grupo::de(0, 195, 6, -1, 0),
    Grupo::de(1, 201, 24, 288, 1),
];
const JSL_G3: &[Grupo] = &[
    Grupo::de(0, 225, 8, 0, 0),
];
const JSL: Juego = Juego {
    uid: "",
    nombre: "jsl",
    comunidades: &[
        Comunidad { barra: 0, padown: 0x20, bloqueo: 0x80, hostown: 0xc0, estado: 0x100, habilitar: 0x120, primero: 0, cuantos: 92, grupos: JSL_G0 },
        Comunidad { barra: 1, padown: 0x20, bloqueo: 0x80, hostown: 0xc0, estado: 0x100, habilitar: 0x120, primero: 92, cuantos: 103, grupos: JSL_G1 },
        Comunidad { barra: 2, padown: 0x20, bloqueo: 0x80, hostown: 0xc0, estado: 0x100, habilitar: 0x120, primero: 195, cuantos: 30, grupos: JSL_G2 },
        Comunidad { barra: 3, padown: 0x20, bloqueo: 0x80, hostown: 0xc0, estado: 0x100, habilitar: 0x120, primero: 225, cuantos: 8, grupos: JSL_G3 },
    ],
};

const TGLLP_G0: &[Grupo] = &[
    Grupo::de(0, 0, 26, 0, 0),
    Grupo::de(1, 26, 16, 32, 4),
    Grupo::de(2, 42, 25, 64, 6),
];
const TGLLP_G1: &[Grupo] = &[
    Grupo::de(0, 67, 8, 96, 0),
    Grupo::de(1, 75, 24, 128, 1),
    Grupo::de(2, 99, 21, 160, 4),
    Grupo::de(3, 120, 24, 192, 7),
    Grupo::de(4, 144, 27, 224, 10),
];
const TGLLP_G2: &[Grupo] = &[
    Grupo::de(0, 171, 24, 256, 0),
    Grupo::de(1, 195, 25, 288, 3),
    Grupo::de(2, 220, 6, -1, 7),
    Grupo::de(3, 226, 25, 320, 8),
    Grupo::de(4, 251, 9, -1, 12),
];
const TGLLP_G3: &[Grupo] = &[
    Grupo::de(0, 260, 8, 352, 0),
    Grupo::de(1, 268, 9, -1, 1),
];
const TGLLP: Juego = Juego {
    uid: "",
    nombre: "tgllp",
    comunidades: &[
        Comunidad { barra: 0, padown: 0x20, bloqueo: 0x80, hostown: 0xb0, estado: 0x100, habilitar: 0x120, primero: 0, cuantos: 67, grupos: TGLLP_G0 },
        Comunidad { barra: 1, padown: 0x20, bloqueo: 0x80, hostown: 0xb0, estado: 0x100, habilitar: 0x120, primero: 67, cuantos: 104, grupos: TGLLP_G1 },
        Comunidad { barra: 2, padown: 0x20, bloqueo: 0x80, hostown: 0xb0, estado: 0x100, habilitar: 0x120, primero: 171, cuantos: 89, grupos: TGLLP_G2 },
        Comunidad { barra: 3, padown: 0x20, bloqueo: 0x80, hostown: 0xb0, estado: 0x100, habilitar: 0x120, primero: 260, cuantos: 17, grupos: TGLLP_G3 },
    ],
};

const TGLH_G0: &[Grupo] = &[
    Grupo::de(0, 0, 25, 0, 0),
    Grupo::de(1, 25, 20, 32, 4),
    Grupo::de(2, 45, 26, 64, 7),
    Grupo::de(3, 71, 8, 96, 11),
];
const TGLH_G1: &[Grupo] = &[
    Grupo::de(0, 79, 26, 128, 0),
    Grupo::de(1, 105, 24, 160, 4),
    Grupo::de(2, 129, 8, 192, 7),
    Grupo::de(3, 137, 17, 224, 8),
    Grupo::de(4, 154, 27, 256, 11),
];
const TGLH_G2: &[Grupo] = &[
    Grupo::de(0, 181, 13, 288, 0),
    Grupo::de(1, 194, 24, 320, 2),
];
const TGLH_G3: &[Grupo] = &[
    Grupo::de(0, 218, 24, 352, 0),
    Grupo::de(1, 242, 10, 384, 3),
    Grupo::de(2, 252, 15, 416, 5),
];
const TGLH_G4: &[Grupo] = &[
    Grupo::de(0, 267, 15, 448, 0),
    Grupo::de(1, 282, 9, -1, 2),
];
const TGLH: Juego = Juego {
    uid: "",
    nombre: "tglh",
    comunidades: &[
        Comunidad { barra: 0, padown: 0x20, bloqueo: 0x90, hostown: 0xc0, estado: 0x100, habilitar: 0x120, primero: 0, cuantos: 79, grupos: TGLH_G0 },
        Comunidad { barra: 1, padown: 0x20, bloqueo: 0x90, hostown: 0xc0, estado: 0x100, habilitar: 0x120, primero: 79, cuantos: 102, grupos: TGLH_G1 },
        Comunidad { barra: 2, padown: 0x20, bloqueo: 0x90, hostown: 0xc0, estado: 0x100, habilitar: 0x120, primero: 181, cuantos: 37, grupos: TGLH_G2 },
        Comunidad { barra: 3, padown: 0x20, bloqueo: 0x90, hostown: 0xc0, estado: 0x100, habilitar: 0x120, primero: 218, cuantos: 49, grupos: TGLH_G3 },
        Comunidad { barra: 4, padown: 0x20, bloqueo: 0x90, hostown: 0xc0, estado: 0x100, habilitar: 0x120, primero: 267, cuantos: 24, grupos: TGLH_G4 },
    ],
};

const ADLS_G0: &[Grupo] = &[
    Grupo::de(0, 0, 25, 0, 0),
    Grupo::de(1, 25, 23, 32, 4),
    Grupo::de(2, 48, 12, 64, 7),
    Grupo::de(3, 60, 27, 96, 9),
    Grupo::de(4, 87, 8, 128, 13),
];
const ADLS_G1: &[Grupo] = &[
    Grupo::de(0, 95, 24, 160, 0),
    Grupo::de(1, 119, 8, 192, 3),
    Grupo::de(2, 127, 24, 224, 4),
];
const ADLS_G2: &[Grupo] = &[
    Grupo::de(0, 151, 9, -1, 0),
    Grupo::de(1, 160, 16, 256, 2),
    Grupo::de(2, 176, 24, 288, 4),
];
const ADLS_G3: &[Grupo] = &[
    Grupo::de(0, 200, 8, 320, 0),
    Grupo::de(1, 208, 23, 352, 1),
    Grupo::de(2, 231, 15, 384, 4),
    Grupo::de(3, 246, 24, 416, 6),
];
const ADLS_G4: &[Grupo] = &[
    Grupo::de(0, 270, 25, 448, 0),
    Grupo::de(1, 295, 9, -1, 4),
];
const ADLS: Juego = Juego {
    uid: "",
    nombre: "adls",
    comunidades: &[
        Comunidad { barra: 0, padown: 0xa0, bloqueo: 0x110, hostown: 0x150, estado: 0x200, habilitar: 0x220, primero: 0, cuantos: 95, grupos: ADLS_G0 },
        Comunidad { barra: 1, padown: 0xa0, bloqueo: 0x110, hostown: 0x150, estado: 0x200, habilitar: 0x220, primero: 95, cuantos: 56, grupos: ADLS_G1 },
        Comunidad { barra: 2, padown: 0xa0, bloqueo: 0x110, hostown: 0x150, estado: 0x200, habilitar: 0x220, primero: 151, cuantos: 49, grupos: ADLS_G2 },
        Comunidad { barra: 3, padown: 0xa0, bloqueo: 0x110, hostown: 0x150, estado: 0x200, habilitar: 0x220, primero: 200, cuantos: 70, grupos: ADLS_G3 },
        Comunidad { barra: 4, padown: 0xa0, bloqueo: 0x110, hostown: 0x150, estado: 0x200, habilitar: 0x220, primero: 270, cuantos: 34, grupos: ADLS_G4 },
    ],
};

const ADLN_G0: &[Grupo] = &[
    Grupo::de(0, 0, 26, 0, 0),
    Grupo::de(1, 26, 16, 32, 4),
    Grupo::de(2, 42, 25, 64, 6),
];
const ADLN_G1: &[Grupo] = &[
    Grupo::de(0, 67, 8, 96, 0),
    Grupo::de(1, 75, 20, 128, 1),
    Grupo::de(2, 95, 24, 160, 4),
    Grupo::de(3, 119, 21, 192, 7),
    Grupo::de(4, 140, 29, 224, 10),
];
const ADLN_G2: &[Grupo] = &[
    Grupo::de(0, 169, 24, 256, 0),
    Grupo::de(1, 193, 25, 288, 3),
    Grupo::de(2, 218, 6, -1, 7),
    Grupo::de(3, 224, 25, 320, 8),
];
const ADLN_G3: &[Grupo] = &[
    Grupo::de(0, 249, 8, 352, 0),
];
const ADLN: Juego = Juego {
    uid: "",
    nombre: "adln",
    comunidades: &[
        Comunidad { barra: 0, padown: 0x20, bloqueo: 0x80, hostown: 0xb0, estado: 0x100, habilitar: 0x120, primero: 0, cuantos: 67, grupos: ADLN_G0 },
        Comunidad { barra: 1, padown: 0x20, bloqueo: 0x80, hostown: 0xb0, estado: 0x100, habilitar: 0x120, primero: 67, cuantos: 102, grupos: ADLN_G1 },
        Comunidad { barra: 2, padown: 0x20, bloqueo: 0x80, hostown: 0xb0, estado: 0x100, habilitar: 0x120, primero: 169, cuantos: 80, grupos: ADLN_G2 },
        Comunidad { barra: 3, padown: 0x20, bloqueo: 0x80, hostown: 0xb0, estado: 0x100, habilitar: 0x120, primero: 249, cuantos: 8, grupos: ADLN_G3 },
    ],
};

const MTLP_G0: &[Grupo] = &[
    Grupo::de(0, 0, 5, 0, 0),
    Grupo::de(1, 5, 24, 32, 1),
    Grupo::de(2, 29, 24, 64, 4),
];
const MTLP_G1: &[Grupo] = &[
    Grupo::de(0, 53, 25, 96, 0),
    Grupo::de(1, 78, 25, 128, 4),
];
const MTLP_G2: &[Grupo] = &[
    Grupo::de(0, 103, 26, 160, 0),
    Grupo::de(1, 129, 26, 192, 4),
    Grupo::de(2, 155, 15, 224, 8),
    Grupo::de(3, 170, 14, 256, 10),
];
const MTLP_G3: &[Grupo] = &[
    Grupo::de(0, 184, 8, 288, 0),
    Grupo::de(1, 192, 12, 320, 1),
];
const MTLP_G4: &[Grupo] = &[
    Grupo::de(0, 204, 25, 352, 0),
    Grupo::de(1, 229, 25, 384, 4),
    Grupo::de(2, 254, 32, 416, 8),
    Grupo::de(3, 286, 3, 448, 12),
];
const MTLP: Juego = Juego {
    uid: "",
    nombre: "mtlp",
    comunidades: &[
        Comunidad { barra: 0, padown: 0xb0, bloqueo: 0x110, hostown: 0x140, estado: 0x200, habilitar: 0x210, primero: 0, cuantos: 53, grupos: MTLP_G0 },
        Comunidad { barra: 1, padown: 0xb0, bloqueo: 0x110, hostown: 0x140, estado: 0x200, habilitar: 0x210, primero: 53, cuantos: 50, grupos: MTLP_G1 },
        Comunidad { barra: 2, padown: 0xb0, bloqueo: 0x110, hostown: 0x140, estado: 0x200, habilitar: 0x210, primero: 103, cuantos: 81, grupos: MTLP_G2 },
        Comunidad { barra: 3, padown: 0xb0, bloqueo: 0x110, hostown: 0x140, estado: 0x200, habilitar: 0x210, primero: 184, cuantos: 20, grupos: MTLP_G3 },
        Comunidad { barra: 4, padown: 0xb0, bloqueo: 0x110, hostown: 0x140, estado: 0x200, habilitar: 0x210, primero: 204, cuantos: 85, grupos: MTLP_G4 },
    ],
};

const MTLS_G0: &[Grupo] = &[
    Grupo::de(0, 0, 28, 0, 0),
    Grupo::de(1, 28, 19, 32, 4),
    Grupo::de(2, 47, 27, 64, 7),
];
const MTLS_G1: &[Grupo] = &[
    Grupo::de(0, 74, 20, 96, 0),
    Grupo::de(1, 94, 2, 128, 3),
    Grupo::de(2, 96, 24, 160, 4),
];
const MTLS_G2: &[Grupo] = &[
    Grupo::de(0, 120, 16, 192, 0),
    Grupo::de(1, 136, 12, 224, 2),
];
const MTLS: Juego = Juego {
    uid: "",
    nombre: "mtls",
    comunidades: &[
        Comunidad { barra: 0, padown: 0xb0, bloqueo: 0xf0, hostown: 0x110, estado: 0x200, habilitar: 0x210, primero: 0, cuantos: 74, grupos: MTLS_G0 },
        Comunidad { barra: 1, padown: 0xb0, bloqueo: 0xf0, hostown: 0x110, estado: 0x200, habilitar: 0x210, primero: 74, cuantos: 46, grupos: MTLS_G1 },
        Comunidad { barra: 2, padown: 0xb0, bloqueo: 0xf0, hostown: 0x110, estado: 0x200, habilitar: 0x210, primero: 120, cuantos: 28, grupos: MTLS_G2 },
    ],
};

const MTPS_G0: &[Grupo] = &[
    Grupo::de(0, 0, 25, 0, 0),
    Grupo::de(1, 25, 14, 32, 4),
    Grupo::de(2, 39, 18, 64, 6),
    Grupo::de(3, 57, 31, 96, 9),
];
const MTPS_G1: &[Grupo] = &[
    Grupo::de(0, 88, 15, 128, 0),
    Grupo::de(1, 103, 12, 160, 2),
    Grupo::de(2, 115, 22, 192, 4),
];
const MTPS_G2: &[Grupo] = &[
    Grupo::de(0, 137, 9, 224, 0),
    Grupo::de(1, 146, 24, 256, 2),
    Grupo::de(2, 170, 20, 288, 5),
    Grupo::de(3, 190, 4, 320, 8),
    Grupo::de(4, 194, 8, 352, 9),
    Grupo::de(5, 202, 31, 384, 10),
];
const MTPS_G3: &[Grupo] = &[
    Grupo::de(0, 233, 8, 416, 0),
    Grupo::de(1, 241, 23, 448, 1),
    Grupo::de(2, 264, 14, 480, 4),
    Grupo::de(3, 278, 24, 512, 6),
];
const MTPS_G4: &[Grupo] = &[
    Grupo::de(0, 302, 21, 544, 0),
    Grupo::de(1, 323, 16, 576, 3),
];
const MTPS: Juego = Juego {
    uid: "",
    nombre: "mtps",
    comunidades: &[
        Comunidad { barra: 0, padown: 0xb0, bloqueo: 0x110, hostown: 0x150, estado: 0x200, habilitar: 0x220, primero: 0, cuantos: 88, grupos: MTPS_G0 },
        Comunidad { barra: 1, padown: 0xb0, bloqueo: 0x110, hostown: 0x150, estado: 0x200, habilitar: 0x220, primero: 88, cuantos: 49, grupos: MTPS_G1 },
        Comunidad { barra: 2, padown: 0xb0, bloqueo: 0x110, hostown: 0x150, estado: 0x200, habilitar: 0x220, primero: 137, cuantos: 96, grupos: MTPS_G2 },
        Comunidad { barra: 3, padown: 0xb0, bloqueo: 0x110, hostown: 0x150, estado: 0x200, habilitar: 0x220, primero: 233, cuantos: 69, grupos: MTPS_G3 },
        Comunidad { barra: 4, padown: 0xb0, bloqueo: 0x110, hostown: 0x150, estado: 0x200, habilitar: 0x220, primero: 302, cuantos: 37, grupos: MTPS_G4 },
    ],
};

const EHL_COMMUNITY0_G0: &[Grupo] = &[
    Grupo::de(0, 0, 26, 0, 0),
    Grupo::de(1, 26, 16, 26, 4),
    Grupo::de(2, 42, 25, 42, 6),
];
const EHL_COMMUNITY0: Juego = Juego {
    uid: "0",
    nombre: "ehl_community0",
    comunidades: &[
        Comunidad { barra: 0, padown: 0x20, bloqueo: 0x80, hostown: 0xb0, estado: 0x100, habilitar: 0x120, primero: 0, cuantos: 67, grupos: EHL_COMMUNITY0_G0 },
    ],
};

const EHL_COMMUNITY1_G0: &[Grupo] = &[
    Grupo::de(0, 0, 16, 0, 0),
    Grupo::de(1, 16, 24, 16, 2),
    Grupo::de(2, 40, 21, 40, 5),
    Grupo::de(3, 61, 24, 61, 8),
    Grupo::de(4, 85, 28, 85, 11),
];
const EHL_COMMUNITY1: Juego = Juego {
    uid: "1",
    nombre: "ehl_community1",
    comunidades: &[
        Comunidad { barra: 0, padown: 0x20, bloqueo: 0x80, hostown: 0xb0, estado: 0x100, habilitar: 0x120, primero: 0, cuantos: 113, grupos: EHL_COMMUNITY1_G0 },
    ],
};

const EHL_COMMUNITY2_G0: &[Grupo] = &[
    Grupo::de(0, 0, 17, 0, 0),
];
const EHL_COMMUNITY2: Juego = Juego {
    uid: "2",
    nombre: "ehl_community2",
    comunidades: &[
        Comunidad { barra: 0, padown: 0x20, bloqueo: 0x80, hostown: 0xb0, estado: 0x100, habilitar: 0x120, primero: 0, cuantos: 17, grupos: EHL_COMMUNITY2_G0 },
    ],
};

const EHL_COMMUNITY3_G0: &[Grupo] = &[
    Grupo::de(0, 0, 17, 0, 0),
    Grupo::de(1, 17, 2, 17, 3),
    Grupo::de(2, 19, 24, 19, 4),
    Grupo::de(3, 43, 4, 43, 7),
];
const EHL_COMMUNITY3: Juego = Juego {
    uid: "3",
    nombre: "ehl_community3",
    comunidades: &[
        Comunidad { barra: 0, padown: 0x20, bloqueo: 0x80, hostown: 0xb0, estado: 0x100, habilitar: 0x120, primero: 0, cuantos: 47, grupos: EHL_COMMUNITY3_G0 },
    ],
};

const EHL_COMMUNITY4_G0: &[Grupo] = &[
    Grupo::de(0, 0, 24, 0, 0),
    Grupo::de(1, 24, 25, 24, 3),
    Grupo::de(2, 49, 6, 49, 7),
    Grupo::de(3, 55, 25, 55, 8),
];
const EHL_COMMUNITY4: Juego = Juego {
    uid: "4",
    nombre: "ehl_community4",
    comunidades: &[
        Comunidad { barra: 0, padown: 0x20, bloqueo: 0x80, hostown: 0xb0, estado: 0x100, habilitar: 0x120, primero: 0, cuantos: 80, grupos: EHL_COMMUNITY4_G0 },
    ],
};

const EHL_COMMUNITY5_G0: &[Grupo] = &[
    Grupo::de(0, 0, 8, 0, 0),
];
const EHL_COMMUNITY5: Juego = Juego {
    uid: "5",
    nombre: "ehl_community5",
    comunidades: &[
        Comunidad { barra: 0, padown: 0x20, bloqueo: 0x80, hostown: 0xb0, estado: 0x100, habilitar: 0x120, primero: 0, cuantos: 8, grupos: EHL_COMMUNITY5_G0 },
    ],
};

const LKF_G0: &[Grupo] = &[
    Grupo::de(0, 0, 32, 0, 0),
    Grupo::de(1, 32, 28, 32, 4),
];
const LKF_G1: &[Grupo] = &[
    Grupo::de(0, 60, 32, 64, 0),
    Grupo::de(1, 92, 32, 96, 4),
    Grupo::de(2, 124, 25, 128, 8),
];
const LKF_G2: &[Grupo] = &[
    Grupo::de(0, 149, 32, 160, 0),
    Grupo::de(1, 181, 32, 192, 4),
    Grupo::de(2, 213, 25, 224, 8),
];
const LKF_G3: &[Grupo] = &[
    Grupo::de(0, 238, 29, 256, 0),
];
const LKF: Juego = Juego {
    uid: "",
    nombre: "lkf",
    comunidades: &[
        Comunidad { barra: 0, padown: 0x20, bloqueo: 0x70, hostown: 0x90, estado: 0x100, habilitar: 0x110, primero: 0, cuantos: 60, grupos: LKF_G0 },
        Comunidad { barra: 1, padown: 0x20, bloqueo: 0x70, hostown: 0x90, estado: 0x100, habilitar: 0x110, primero: 60, cuantos: 89, grupos: LKF_G1 },
        Comunidad { barra: 2, padown: 0x20, bloqueo: 0x70, hostown: 0x90, estado: 0x100, habilitar: 0x110, primero: 149, cuantos: 89, grupos: LKF_G2 },
        Comunidad { barra: 3, padown: 0x20, bloqueo: 0x70, hostown: 0x90, estado: 0x100, habilitar: 0x110, primero: 238, cuantos: 29, grupos: LKF_G3 },
    ],
};

const LBG_G0: &[Grupo] = &[
    Grupo::de(0, 0, 24, 0, 0),
    Grupo::de(1, 24, 24, 24, 3),
    Grupo::de(2, 48, 24, 48, 6),
];
const LBG_G1: &[Grupo] = &[
    Grupo::de(0, 72, 24, 72, 0),
    Grupo::de(1, 96, 24, 96, 3),
    Grupo::de(2, 120, 13, 120, 6),
];
const LBG_G2: &[Grupo] = &[
    Grupo::de(0, 133, 11, 133, 0),
];
const LBG_G3: &[Grupo] = &[
    Grupo::de(0, 144, 24, 144, 0),
    Grupo::de(1, 168, 11, 168, 3),
];
const LBG_G4: &[Grupo] = &[
    Grupo::de(0, 179, 24, 179, 0),
    Grupo::de(1, 203, 24, 203, 3),
    Grupo::de(2, 227, 20, 227, 6),
];
const LBG: Juego = Juego {
    uid: "",
    nombre: "lbg",
    comunidades: &[
        Comunidad { barra: 0, padown: 0x20, bloqueo: 0x60, hostown: 0x80, estado: 0x100, habilitar: 0x110, primero: 0, cuantos: 72, grupos: LBG_G0 },
        Comunidad { barra: 1, padown: 0x20, bloqueo: 0x60, hostown: 0x80, estado: 0x100, habilitar: 0x110, primero: 72, cuantos: 61, grupos: LBG_G1 },
        Comunidad { barra: 3, padown: 0x20, bloqueo: 0x60, hostown: 0x80, estado: 0x100, habilitar: 0x110, primero: 133, cuantos: 11, grupos: LBG_G2 },
        Comunidad { barra: 4, padown: 0x20, bloqueo: 0x60, hostown: 0x80, estado: 0x100, habilitar: 0x110, primero: 144, cuantos: 35, grupos: LBG_G3 },
        Comunidad { barra: 5, padown: 0x20, bloqueo: 0x60, hostown: 0x80, estado: 0x100, habilitar: 0x110, primero: 179, cuantos: 68, grupos: LBG_G4 },
    ],
};

const EBG_G0: &[Grupo] = &[
    Grupo::de(0, 0, 21, 0, 0),
    Grupo::de(1, 21, 24, 21, 3),
    Grupo::de(2, 45, 21, 45, 6),
];
const EBG_G1: &[Grupo] = &[
    Grupo::de(0, 66, 22, 66, 0),
    Grupo::de(1, 88, 24, 88, 3),
];
const EBG_G2: &[Grupo] = &[
    Grupo::de(0, 112, 24, 112, 0),
    Grupo::de(1, 136, 10, 136, 3),
];
const EBG_G3: &[Grupo] = &[
    Grupo::de(0, 146, 20, 146, 0),
    Grupo::de(1, 166, 18, 166, 3),
];
const EBG_G4: &[Grupo] = &[
    Grupo::de(0, 184, 24, 184, 0),
    Grupo::de(1, 208, 18, 208, 3),
    Grupo::de(2, 226, 18, 226, 6),
    Grupo::de(3, 244, 18, 244, 9),
];
const EBG: Juego = Juego {
    uid: "",
    nombre: "ebg",
    comunidades: &[
        Comunidad { barra: 0, padown: 0xa0, bloqueo: 0x100, hostown: 0x130, estado: 0x200, habilitar: 0x210, primero: 0, cuantos: 66, grupos: EBG_G0 },
        Comunidad { barra: 1, padown: 0xa0, bloqueo: 0x100, hostown: 0x130, estado: 0x200, habilitar: 0x210, primero: 66, cuantos: 46, grupos: EBG_G1 },
        Comunidad { barra: 2, padown: 0xa0, bloqueo: 0x100, hostown: 0x130, estado: 0x200, habilitar: 0x210, primero: 112, cuantos: 34, grupos: EBG_G2 },
        Comunidad { barra: 3, padown: 0xa0, bloqueo: 0x100, hostown: 0x130, estado: 0x200, habilitar: 0x210, primero: 146, cuantos: 38, grupos: EBG_G3 },
        Comunidad { barra: 4, padown: 0xa0, bloqueo: 0x100, hostown: 0x130, estado: 0x200, habilitar: 0x210, primero: 184, cuantos: 78, grupos: EBG_G4 },
    ],
};

const CDF_G0: &[Grupo] = &[
    Grupo::de(0, 0, 24, 0, 0),
    Grupo::de(1, 24, 24, 24, 3),
    Grupo::de(2, 48, 23, 48, 6),
    Grupo::de(3, 71, 20, 71, 9),
    Grupo::de(4, 91, 6, 91, 12),
    Grupo::de(5, 97, 5, 97, 13),
    Grupo::de(6, 102, 10, 102, 14),
    Grupo::de(7, 112, 12, 112, 16),
    Grupo::de(8, 124, 20, 124, 18),
    Grupo::de(9, 144, 1, 144, 21),
    Grupo::de(10, 145, 23, 145, 22),
];
const CDF_G1: &[Grupo] = &[
    Grupo::de(0, 168, 24, 168, 0),
    Grupo::de(1, 192, 11, 192, 3),
    Grupo::de(2, 203, 23, 203, 5),
    Grupo::de(3, 226, 11, 226, 8),
];
const CDF: Juego = Juego {
    uid: "",
    nombre: "cdf",
    comunidades: &[
        Comunidad { barra: 0, padown: 0x20, bloqueo: 0xc0, hostown: 0x120, estado: 0x200, habilitar: 0x230, primero: 0, cuantos: 168, grupos: CDF_G0 },
        Comunidad { barra: 1, padown: 0x20, bloqueo: 0xc0, hostown: 0x120, estado: 0x200, habilitar: 0x230, primero: 168, cuantos: 69, grupos: CDF_G1 },
    ],
};

const DNV_G0: &[Grupo] = &[
    Grupo::de(0, 0, 32, 0, 0),
    Grupo::de(1, 32, 9, 32, 4),
];
const DNV_G1: &[Grupo] = &[
    Grupo::de(0, 41, 18, 41, 0),
    Grupo::de(1, 59, 32, 59, 3),
    Grupo::de(2, 91, 21, 91, 7),
    Grupo::de(3, 112, 32, 112, 10),
    Grupo::de(4, 144, 10, 144, 14),
];
const DNV: Juego = Juego {
    uid: "",
    nombre: "dnv",
    comunidades: &[
        Comunidad { barra: 0, padown: 0x20, bloqueo: 0x90, hostown: 0xc0, estado: 0x100, habilitar: 0x120, primero: 0, cuantos: 41, grupos: DNV_G0 },
        Comunidad { barra: 1, padown: 0x20, bloqueo: 0x90, hostown: 0xc0, estado: 0x100, habilitar: 0x120, primero: 41, cuantos: 113, grupos: DNV_G1 },
    ],
};

pub const MODELOS: &[Modelo] = &[
    Modelo { hid: "INT344B", juegos: &[&SPTLP] },
    Modelo { hid: "INT3451", juegos: &[&SPTH] },
    Modelo { hid: "INT345D", juegos: &[&SPTH] },
    Modelo { hid: "INT3452", juegos: &[&APL_NORTH, &APL_NORTHWEST, &APL_WEST, &APL_SOUTHWEST] },
    Modelo { hid: "INT34D1", juegos: &[&BXT_NORTH, &BXT_NORTHWEST, &BXT_WEST, &BXT_SOUTHWEST, &BXT_SOUTH] },
    Modelo { hid: "INT3453", juegos: &[&GLK_NORTHWEST, &GLK_NORTH, &GLK_AUDIO, &GLK_SCC] },
    Modelo { hid: "INT3450", juegos: &[&CNLH] },
    Modelo { hid: "INT34BB", juegos: &[&CNLLP] },
    Modelo { hid: "INT3455", juegos: &[&ICLLP] },
    Modelo { hid: "INT34C3", juegos: &[&ICLN] },
    Modelo { hid: "INT34C8", juegos: &[&JSL] },
    Modelo { hid: "INT34C5", juegos: &[&TGLLP] },
    Modelo { hid: "INT34C6", juegos: &[&TGLH] },
    Modelo { hid: "INTC1055", juegos: &[&TGLLP] },
    Modelo { hid: "INTC1056", juegos: &[&ADLS] },
    Modelo { hid: "INTC1057", juegos: &[&ADLN] },
    Modelo { hid: "INTC1085", juegos: &[&ADLS] },
    Modelo { hid: "INTC105E", juegos: &[&MTLP] },
    Modelo { hid: "INTC1083", juegos: &[&MTLP] },
    Modelo { hid: "INTC1082", juegos: &[&MTLS] },
    Modelo { hid: "INTC1084", juegos: &[&MTPS] },
    Modelo { hid: "INTC1020", juegos: &[&EHL_COMMUNITY0, &EHL_COMMUNITY1, &EHL_COMMUNITY2, &EHL_COMMUNITY3, &EHL_COMMUNITY4, &EHL_COMMUNITY5] },
    Modelo { hid: "INT34C4", juegos: &[&LKF] },
    Modelo { hid: "INT3536", juegos: &[&LBG] },
    Modelo { hid: "INTC1071", juegos: &[&EBG] },
    Modelo { hid: "INTC3001", juegos: &[&CDF] },
    Modelo { hid: "INTC3000", juegos: &[&DNV] },
];
