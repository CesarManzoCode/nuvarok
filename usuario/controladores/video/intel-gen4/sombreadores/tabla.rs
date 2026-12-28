// Lo escribe `generar.py`: no se edita a mano.
use super::{Paquete, Programa};

pub static GEN4: Paquete = Paquete {
    codigo: include_bytes!("gen4.bin"),
    programas: [
        // color
        Programa { vs: 0x0, vs_grf: 0, vs_datos: 1, vs_lee: 1, vs_entrada: 0, vs_constantes: 3, clip: 0x2c0, clip_grf: 2, clip_datos: 1, clip_lee: 2, clip_entrada: 0, sf: 0x10c0, sf_grf: 0, sf_datos: 3, sf_lee: 1, sf_entrada: 1, ps: 0x140, ps_grf: 7, ps_datos: 2, ps_lee: 4 },
        // textura
        Programa { vs: 0x1200, vs_grf: 0, vs_datos: 1, vs_lee: 2, vs_entrada: 1, vs_constantes: 3, clip: 0x15c0, clip_grf: 2, clip_datos: 1, clip_lee: 3, clip_entrada: 1, sf: 0x24c0, sf_grf: 0, sf_datos: 3, sf_lee: 2, sf_entrada: 3, ps: 0x1380, ps_grf: 7, ps_datos: 2, ps_lee: 6 },
        // opaca
        Programa { vs: 0x26c0, vs_grf: 0, vs_datos: 1, vs_lee: 2, vs_entrada: 1, vs_constantes: 3, clip: 0x2a40, clip_grf: 2, clip_datos: 1, clip_lee: 3, clip_entrada: 1, sf: 0x3940, sf_grf: 0, sf_datos: 3, sf_lee: 2, sf_entrada: 3, ps: 0x2840, ps_grf: 7, ps_datos: 2, ps_lee: 6 },
        // bt601
        Programa { vs: 0x3b40, vs_grf: 0, vs_datos: 1, vs_lee: 2, vs_entrada: 1, vs_constantes: 3, clip: 0x4000, clip_grf: 2, clip_datos: 1, clip_lee: 3, clip_entrada: 1, sf: 0x4f00, sf_grf: 0, sf_datos: 3, sf_lee: 2, sf_entrada: 3, ps: 0x3cc0, ps_grf: 7, ps_datos: 2, ps_lee: 6 },
        // bt709
        Programa { vs: 0x5100, vs_grf: 0, vs_datos: 1, vs_lee: 2, vs_entrada: 1, vs_constantes: 3, clip: 0x55c0, clip_grf: 2, clip_datos: 1, clip_lee: 3, clip_entrada: 1, sf: 0x64c0, sf_grf: 0, sf_datos: 3, sf_lee: 2, sf_entrada: 3, ps: 0x5280, ps_grf: 7, ps_datos: 2, ps_lee: 6 },
    ],
};
pub static GEN45: Paquete = Paquete {
    codigo: include_bytes!("gen45.bin"),
    programas: [
        // color
        Programa { vs: 0x0, vs_grf: 0, vs_datos: 1, vs_lee: 1, vs_entrada: 0, vs_constantes: 3, clip: 0x200, clip_grf: 1, clip_datos: 1, clip_lee: 2, clip_entrada: 0, sf: 0xd00, sf_grf: 0, sf_datos: 3, sf_lee: 1, sf_entrada: 1, ps: 0x100, ps_grf: 7, ps_datos: 2, ps_lee: 4 },
        // textura
        Programa { vs: 0xe40, vs_grf: 0, vs_datos: 1, vs_lee: 2, vs_entrada: 1, vs_constantes: 3, clip: 0x1100, clip_grf: 2, clip_datos: 1, clip_lee: 3, clip_entrada: 1, sf: 0x1d00, sf_grf: 0, sf_datos: 3, sf_lee: 2, sf_entrada: 3, ps: 0xf80, ps_grf: 7, ps_datos: 2, ps_lee: 6 },
        // opaca
        Programa { vs: 0x1f00, vs_grf: 0, vs_datos: 1, vs_lee: 2, vs_entrada: 1, vs_constantes: 3, clip: 0x21c0, clip_grf: 2, clip_datos: 1, clip_lee: 3, clip_entrada: 1, sf: 0x2dc0, sf_grf: 0, sf_datos: 3, sf_lee: 2, sf_entrada: 3, ps: 0x2040, ps_grf: 7, ps_datos: 2, ps_lee: 6 },
        // bt601
        Programa { vs: 0x2fc0, vs_grf: 0, vs_datos: 1, vs_lee: 2, vs_entrada: 1, vs_constantes: 3, clip: 0x3340, clip_grf: 2, clip_datos: 1, clip_lee: 3, clip_entrada: 1, sf: 0x3f40, sf_grf: 0, sf_datos: 3, sf_lee: 2, sf_entrada: 3, ps: 0x3100, ps_grf: 7, ps_datos: 2, ps_lee: 6 },
        // bt709
        Programa { vs: 0x4140, vs_grf: 0, vs_datos: 1, vs_lee: 2, vs_entrada: 1, vs_constantes: 3, clip: 0x44c0, clip_grf: 2, clip_datos: 1, clip_lee: 3, clip_entrada: 1, sf: 0x50c0, sf_grf: 0, sf_datos: 3, sf_lee: 2, sf_entrada: 3, ps: 0x4280, ps_grf: 7, ps_datos: 2, ps_lee: 6 },
    ],
};
pub static GEN5: Paquete = Paquete {
    codigo: include_bytes!("gen5.bin"),
    programas: [
        // color
        Programa { vs: 0x0, vs_grf: 0, vs_datos: 1, vs_lee: 1, vs_entrada: 0, vs_constantes: 3, clip: 0x200, clip_grf: 2, clip_datos: 1, clip_lee: 2, clip_entrada: 0, sf: 0xd80, sf_grf: 0, sf_datos: 3, sf_lee: 1, sf_entrada: 1, ps: 0x100, ps_grf: 7, ps_datos: 2, ps_lee: 4 },
        // textura
        Programa { vs: 0xec0, vs_grf: 0, vs_datos: 1, vs_lee: 2, vs_entrada: 1, vs_constantes: 3, clip: 0x1140, clip_grf: 2, clip_datos: 1, clip_lee: 3, clip_entrada: 1, sf: 0x1e00, sf_grf: 0, sf_datos: 3, sf_lee: 2, sf_entrada: 3, ps: 0x1000, ps_grf: 7, ps_datos: 2, ps_lee: 6 },
        // opaca
        Programa { vs: 0x2000, vs_grf: 0, vs_datos: 1, vs_lee: 2, vs_entrada: 1, vs_constantes: 3, clip: 0x2280, clip_grf: 2, clip_datos: 1, clip_lee: 3, clip_entrada: 1, sf: 0x2f40, sf_grf: 0, sf_datos: 3, sf_lee: 2, sf_entrada: 3, ps: 0x2140, ps_grf: 7, ps_datos: 2, ps_lee: 6 },
        // bt601
        Programa { vs: 0x3140, vs_grf: 0, vs_datos: 1, vs_lee: 2, vs_entrada: 1, vs_constantes: 3, clip: 0x3480, clip_grf: 2, clip_datos: 1, clip_lee: 3, clip_entrada: 1, sf: 0x4140, sf_grf: 0, sf_datos: 3, sf_lee: 2, sf_entrada: 3, ps: 0x3280, ps_grf: 7, ps_datos: 2, ps_lee: 6 },
        // bt709
        Programa { vs: 0x4340, vs_grf: 0, vs_datos: 1, vs_lee: 2, vs_entrada: 1, vs_constantes: 3, clip: 0x4680, clip_grf: 2, clip_datos: 1, clip_lee: 3, clip_entrada: 1, sf: 0x5340, sf_grf: 0, sf_datos: 3, sf_lee: 2, sf_entrada: 3, ps: 0x4480, ps_grf: 7, ps_datos: 2, ps_lee: 6 },
    ],
};
pub static GEN6: Paquete = Paquete {
    codigo: include_bytes!("gen6.bin"),
    programas: [
        // color
        Programa { vs: 0x0, vs_grf: 0, vs_datos: 1, vs_lee: 1, vs_entrada: 0, vs_constantes: 0, clip: 0x0, clip_grf: 0, clip_datos: 0, clip_lee: 0, clip_entrada: 0, sf: 0x0, sf_grf: 0, sf_datos: 0, sf_lee: 0, sf_entrada: 0, ps: 0x140, ps_grf: 0, ps_datos: 4, ps_lee: 1 },
        // textura
        Programa { vs: 0x180, vs_grf: 0, vs_datos: 1, vs_lee: 2, vs_entrada: 0, vs_constantes: 0, clip: 0x0, clip_grf: 0, clip_datos: 0, clip_lee: 0, clip_entrada: 0, sf: 0x0, sf_grf: 0, sf_datos: 0, sf_lee: 0, sf_entrada: 0, ps: 0x300, ps_grf: 0, ps_datos: 4, ps_lee: 1 },
        // opaca
        Programa { vs: 0x380, vs_grf: 0, vs_datos: 1, vs_lee: 2, vs_entrada: 0, vs_constantes: 0, clip: 0x0, clip_grf: 0, clip_datos: 0, clip_lee: 0, clip_entrada: 0, sf: 0x0, sf_grf: 0, sf_datos: 0, sf_lee: 0, sf_entrada: 0, ps: 0x500, ps_grf: 0, ps_datos: 4, ps_lee: 1 },
        // bt601
        Programa { vs: 0x580, vs_grf: 0, vs_datos: 1, vs_lee: 2, vs_entrada: 0, vs_constantes: 0, clip: 0x0, clip_grf: 0, clip_datos: 0, clip_lee: 0, clip_entrada: 0, sf: 0x0, sf_grf: 0, sf_datos: 0, sf_lee: 0, sf_entrada: 0, ps: 0x700, ps_grf: 0, ps_datos: 4, ps_lee: 1 },
        // bt709
        Programa { vs: 0x880, vs_grf: 0, vs_datos: 1, vs_lee: 2, vs_entrada: 0, vs_constantes: 0, clip: 0x0, clip_grf: 0, clip_datos: 0, clip_lee: 0, clip_entrada: 0, sf: 0x0, sf_grf: 0, sf_datos: 0, sf_lee: 0, sf_entrada: 0, ps: 0xa00, ps_grf: 0, ps_datos: 4, ps_lee: 1 },
    ],
};
pub static GEN7: Paquete = Paquete {
    codigo: include_bytes!("gen7.bin"),
    programas: [
        // color
        Programa { vs: 0x0, vs_grf: 0, vs_datos: 1, vs_lee: 1, vs_entrada: 0, vs_constantes: 0, clip: 0x0, clip_grf: 0, clip_datos: 0, clip_lee: 0, clip_entrada: 0, sf: 0x0, sf_grf: 0, sf_datos: 0, sf_lee: 0, sf_entrada: 0, ps: 0xc0, ps_grf: 0, ps_datos: 4, ps_lee: 1 },
        // textura
        Programa { vs: 0x100, vs_grf: 0, vs_datos: 1, vs_lee: 2, vs_entrada: 0, vs_constantes: 0, clip: 0x0, clip_grf: 0, clip_datos: 0, clip_lee: 0, clip_entrada: 0, sf: 0x0, sf_grf: 0, sf_datos: 0, sf_lee: 0, sf_entrada: 0, ps: 0x200, ps_grf: 0, ps_datos: 4, ps_lee: 1 },
        // opaca
        Programa { vs: 0x280, vs_grf: 0, vs_datos: 1, vs_lee: 2, vs_entrada: 0, vs_constantes: 0, clip: 0x0, clip_grf: 0, clip_datos: 0, clip_lee: 0, clip_entrada: 0, sf: 0x0, sf_grf: 0, sf_datos: 0, sf_lee: 0, sf_entrada: 0, ps: 0x380, ps_grf: 0, ps_datos: 4, ps_lee: 1 },
        // bt601
        Programa { vs: 0x400, vs_grf: 0, vs_datos: 1, vs_lee: 2, vs_entrada: 0, vs_constantes: 0, clip: 0x0, clip_grf: 0, clip_datos: 0, clip_lee: 0, clip_entrada: 0, sf: 0x0, sf_grf: 0, sf_datos: 0, sf_lee: 0, sf_entrada: 0, ps: 0x500, ps_grf: 0, ps_datos: 4, ps_lee: 1 },
        // bt709
        Programa { vs: 0x640, vs_grf: 0, vs_datos: 1, vs_lee: 2, vs_entrada: 0, vs_constantes: 0, clip: 0x0, clip_grf: 0, clip_datos: 0, clip_lee: 0, clip_entrada: 0, sf: 0x0, sf_grf: 0, sf_datos: 0, sf_lee: 0, sf_entrada: 0, ps: 0x740, ps_grf: 0, ps_datos: 4, ps_lee: 1 },
    ],
};
pub static GEN8: Paquete = Paquete {
    codigo: include_bytes!("gen8.bin"),
    programas: [
        // color
        Programa { vs: 0x0, vs_grf: 0, vs_datos: 2, vs_lee: 1, vs_entrada: 0, vs_constantes: 0, clip: 0x0, clip_grf: 0, clip_datos: 0, clip_lee: 0, clip_entrada: 0, sf: 0x0, sf_grf: 0, sf_datos: 0, sf_lee: 0, sf_entrada: 0, ps: 0x180, ps_grf: 0, ps_datos: 4, ps_lee: 1 },
        // textura
        Programa { vs: 0x1c0, vs_grf: 0, vs_datos: 2, vs_lee: 2, vs_entrada: 0, vs_constantes: 0, clip: 0x0, clip_grf: 0, clip_datos: 0, clip_lee: 0, clip_entrada: 0, sf: 0x0, sf_grf: 0, sf_datos: 0, sf_lee: 0, sf_entrada: 0, ps: 0x340, ps_grf: 0, ps_datos: 4, ps_lee: 1 },
        // opaca
        Programa { vs: 0x3c0, vs_grf: 0, vs_datos: 2, vs_lee: 2, vs_entrada: 0, vs_constantes: 0, clip: 0x0, clip_grf: 0, clip_datos: 0, clip_lee: 0, clip_entrada: 0, sf: 0x0, sf_grf: 0, sf_datos: 0, sf_lee: 0, sf_entrada: 0, ps: 0x540, ps_grf: 0, ps_datos: 4, ps_lee: 1 },
        // bt601
        Programa { vs: 0x5c0, vs_grf: 0, vs_datos: 2, vs_lee: 2, vs_entrada: 0, vs_constantes: 0, clip: 0x0, clip_grf: 0, clip_datos: 0, clip_lee: 0, clip_entrada: 0, sf: 0x0, sf_grf: 0, sf_datos: 0, sf_lee: 0, sf_entrada: 0, ps: 0x740, ps_grf: 0, ps_datos: 4, ps_lee: 1 },
        // bt709
        Programa { vs: 0x880, vs_grf: 0, vs_datos: 2, vs_lee: 2, vs_entrada: 0, vs_constantes: 0, clip: 0x0, clip_grf: 0, clip_datos: 0, clip_lee: 0, clip_entrada: 0, sf: 0x0, sf_grf: 0, sf_datos: 0, sf_lee: 0, sf_entrada: 0, ps: 0xa00, ps_grf: 0, ps_datos: 4, ps_lee: 1 },
    ],
};
