//! Sombreadores incluidos, en código de máquina de gfx90c con su fuente al
//! lado, y la descripción de los que trae un cliente. Los de RDNA, con su
//! contrato, están en `rdna`.
//!
//! Se ensamblaron con `llvm-mc -arch=amdgcn -mcpu=gfx90c -show-encoding`; al
//! construir la imagen no se ensambla nada.
//!
//! Contrato de todo sombreador, incluido o propio: `s[0:1]` trae la dirección de
//! la tabla del dibujo (ver `cuadro`). El de vértices recibe el número de
//! vértice en `v0`; el de píxeles, la máscara de primitiva en `s2` (va a `m0`) y,
//! desde `v0`, las entradas que haya pedido. El color sale por `mrt0`
//! comprimido, en 16 bits de coma flotante.

use alloc::boxed::Box;
use alloc::format;

use super::estado::Forma;
use super::rdna::programas::Ensamblado;
use crate::interfaz::{Bufer, Clase, Falla, MemoriaVideo, R};

/// Vértices: posición por la matriz de la tabla; color y coordenadas pasan.
const VERTICES: [u32; 35] = [
    0xc00a_0100, 0x0000_0000, // s_load_dwordx4 s[4:7], s[0:1], 0x0
    0xc012_0200, 0x0000_0080, // s_load_dwordx16 s[8:23], s[0:1], 0x80
    0xbf8c_c07f,              // s_waitcnt lgkmcnt(0)
    0xe05c_2000, 0x8001_0400, // buffer_load_dwordx4 v[4:7], v0, s[4:7], 0 idxen
    0xe05c_2010, 0x8001_0800, // buffer_load_dwordx4 v[8:11], v0, s[4:7], 0 idxen offset:16
    0xe054_2020, 0x8001_0c00, // buffer_load_dwordx2 v[12:13], v0, s[4:7], 0 idxen offset:32
    0xbf8c_0f70,              // s_waitcnt vmcnt(0)
    0x0a1c_0808,              // v_mul_f32_e32 v14, s8, v4
    0x0a1e_0809,              // v_mul_f32_e32 v15, s9, v4
    0x0a20_080a,              // v_mul_f32_e32 v16, s10, v4
    0x0a22_080b,              // v_mul_f32_e32 v17, s11, v4
    0x2c1c_0a0c,              // v_mac_f32_e32 v14, s12, v5
    0x2c1e_0a0d,              // v_mac_f32_e32 v15, s13, v5
    0x2c20_0a0e,              // v_mac_f32_e32 v16, s14, v5
    0x2c22_0a0f,              // v_mac_f32_e32 v17, s15, v5
    0x2c1c_0c10,              // v_mac_f32_e32 v14, s16, v6
    0x2c1e_0c11,              // v_mac_f32_e32 v15, s17, v6
    0x2c20_0c12,              // v_mac_f32_e32 v16, s18, v6
    0x2c22_0c13,              // v_mac_f32_e32 v17, s19, v6
    0x2c1c_0e14,              // v_mac_f32_e32 v14, s20, v7
    0x2c1e_0e15,              // v_mac_f32_e32 v15, s21, v7
    0x2c20_0e16,              // v_mac_f32_e32 v16, s22, v7
    0x2c22_0e17,              // v_mac_f32_e32 v17, s23, v7
    0xc400_08cf, 0x1110_0f0e, // exp pos0, v14, v15, v16, v17 done
    0xc400_020f, 0x0b0a_0908, // exp param0, v8, v9, v10, v11
    0xc400_0213, 0x0000_0d0c, // exp param1, v12, v13, off, off
    0xbf81_0000,              // s_endpgm
];

/// Píxeles: color del vértice por el del dibujo.
const COLOR: [u32; 27] = [
    0xbefc_0002,              // s_mov_b32 m0, s2
    0xc00a_0100, 0x0000_00c0, // s_load_dwordx4 s[4:7], s[0:1], 0xc0
    0xd408_0000,              // v_interp_p1_f32_e32 v2, v0, attr0.x
    0xd409_0001,              // v_interp_p2_f32_e32 v2, v1, attr0.x
    0xd40c_0100,              // v_interp_p1_f32_e32 v3, v0, attr0.y
    0xd40d_0101,              // v_interp_p2_f32_e32 v3, v1, attr0.y
    0xd410_0200,              // v_interp_p1_f32_e32 v4, v0, attr0.z
    0xd411_0201,              // v_interp_p2_f32_e32 v4, v1, attr0.z
    0xd414_0300,              // v_interp_p1_f32_e32 v5, v0, attr0.w
    0xd415_0301,              // v_interp_p2_f32_e32 v5, v1, attr0.w
    0xbf8c_c07f,              // s_waitcnt lgkmcnt(0)
    0x0a04_0404,              // v_mul_f32_e32 v2, s4, v2
    0x0a06_0605,              // v_mul_f32_e32 v3, s5, v3
    0x0a08_0806,              // v_mul_f32_e32 v4, s6, v4
    0x0a0a_0a07,              // v_mul_f32_e32 v5, s7, v5
    0x7e04_1502,              // v_cvt_f16_f32_e32 v2, v2
    0x7e06_1503,              // v_cvt_f16_f32_e32 v3, v3
    0x7e08_1504,              // v_cvt_f16_f32_e32 v4, v4
    0x7e0a_1505,              // v_cvt_f16_f32_e32 v5, v5
    0xd2a0_0002, 0x0002_0702, // v_pack_b32_f16 v2, v2, v3
    0xd2a0_0003, 0x0002_0b04, // v_pack_b32_f16 v3, v4, v5
    0xc400_1c0f, 0x0000_0302, // exp mrt0, v2, v2, v3, v3 done compr vm
    0xbf81_0000,              // s_endpgm
];

/// Píxeles: textura por color; el alfa es solo el del color.
const TEXTURA: [u32; 41] = [
    0xbefc_0002,              // s_mov_b32 m0, s2
    0xc00a_0100, 0x0000_00c0, // s_load_dwordx4 s[4:7], s[0:1], 0xc0
    0xc00a_0400, 0x0000_0020, // s_load_dwordx4 s[16:19], s[0:1], 0x20
    0xc00e_0200, 0x0000_0040, // s_load_dwordx8 s[8:15], s[0:1], 0x40
    0xd408_0000,              // v_interp_p1_f32_e32 v2, v0, attr0.x
    0xd409_0001,              // v_interp_p2_f32_e32 v2, v1, attr0.x
    0xd40c_0100,              // v_interp_p1_f32_e32 v3, v0, attr0.y
    0xd40d_0101,              // v_interp_p2_f32_e32 v3, v1, attr0.y
    0xd410_0200,              // v_interp_p1_f32_e32 v4, v0, attr0.z
    0xd411_0201,              // v_interp_p2_f32_e32 v4, v1, attr0.z
    0xd414_0300,              // v_interp_p1_f32_e32 v5, v0, attr0.w
    0xd415_0301,              // v_interp_p2_f32_e32 v5, v1, attr0.w
    0xd418_0400,              // v_interp_p1_f32_e32 v6, v0, attr1.x
    0xd419_0401,              // v_interp_p2_f32_e32 v6, v1, attr1.x
    0xd41c_0500,              // v_interp_p1_f32_e32 v7, v0, attr1.y
    0xd41d_0501,              // v_interp_p2_f32_e32 v7, v1, attr1.y
    0xbf8c_c07f,              // s_waitcnt lgkmcnt(0)
    0xf09c_0f00, 0x0082_0806, // image_sample_lz v[8:11], v[6:7], s[8:15], s[16:19] dmask:0xf
    0x0a04_0404,              // v_mul_f32_e32 v2, s4, v2
    0x0a06_0605,              // v_mul_f32_e32 v3, s5, v3
    0x0a08_0806,              // v_mul_f32_e32 v4, s6, v4
    0x0a0a_0a07,              // v_mul_f32_e32 v5, s7, v5
    0xbf8c_0f70,              // s_waitcnt vmcnt(0)
    0x0a04_0508,              // v_mul_f32_e32 v2, v8, v2
    0x0a06_0709,              // v_mul_f32_e32 v3, v9, v3
    0x0a08_090a,              // v_mul_f32_e32 v4, v10, v4
    0x7e04_1502,              // v_cvt_f16_f32_e32 v2, v2
    0x7e06_1503,              // v_cvt_f16_f32_e32 v3, v3
    0x7e08_1504,              // v_cvt_f16_f32_e32 v4, v4
    0x7e0a_1505,              // v_cvt_f16_f32_e32 v5, v5
    0xd2a0_0002, 0x0002_0702, // v_pack_b32_f16 v2, v2, v3
    0xd2a0_0003, 0x0002_0b04, // v_pack_b32_f16 v3, v4, v5
    0xc400_1c0f, 0x0000_0302, // exp mrt0, v2, v2, v3, v3 done compr vm
    0xbf81_0000,              // s_endpgm
];

/// Píxeles: textura por color, con el alfa de la textura.
const TEXTURA_ALFA: [u32; 42] = [
    0xbefc_0002,              // s_mov_b32 m0, s2
    0xc00a_0100, 0x0000_00c0, // s_load_dwordx4 s[4:7], s[0:1], 0xc0
    0xc00a_0400, 0x0000_0020, // s_load_dwordx4 s[16:19], s[0:1], 0x20
    0xc00e_0200, 0x0000_0040, // s_load_dwordx8 s[8:15], s[0:1], 0x40
    0xd408_0000,              // v_interp_p1_f32_e32 v2, v0, attr0.x
    0xd409_0001,              // v_interp_p2_f32_e32 v2, v1, attr0.x
    0xd40c_0100,              // v_interp_p1_f32_e32 v3, v0, attr0.y
    0xd40d_0101,              // v_interp_p2_f32_e32 v3, v1, attr0.y
    0xd410_0200,              // v_interp_p1_f32_e32 v4, v0, attr0.z
    0xd411_0201,              // v_interp_p2_f32_e32 v4, v1, attr0.z
    0xd414_0300,              // v_interp_p1_f32_e32 v5, v0, attr0.w
    0xd415_0301,              // v_interp_p2_f32_e32 v5, v1, attr0.w
    0xd418_0400,              // v_interp_p1_f32_e32 v6, v0, attr1.x
    0xd419_0401,              // v_interp_p2_f32_e32 v6, v1, attr1.x
    0xd41c_0500,              // v_interp_p1_f32_e32 v7, v0, attr1.y
    0xd41d_0501,              // v_interp_p2_f32_e32 v7, v1, attr1.y
    0xbf8c_c07f,              // s_waitcnt lgkmcnt(0)
    0xf09c_0f00, 0x0082_0806, // image_sample_lz v[8:11], v[6:7], s[8:15], s[16:19] dmask:0xf
    0x0a04_0404,              // v_mul_f32_e32 v2, s4, v2
    0x0a06_0605,              // v_mul_f32_e32 v3, s5, v3
    0x0a08_0806,              // v_mul_f32_e32 v4, s6, v4
    0x0a0a_0a07,              // v_mul_f32_e32 v5, s7, v5
    0xbf8c_0f70,              // s_waitcnt vmcnt(0)
    0x0a04_0508,              // v_mul_f32_e32 v2, v8, v2
    0x0a06_0709,              // v_mul_f32_e32 v3, v9, v3
    0x0a08_090a,              // v_mul_f32_e32 v4, v10, v4
    0x0a0a_0b0b,              // v_mul_f32_e32 v5, v11, v5
    0x7e04_1502,              // v_cvt_f16_f32_e32 v2, v2
    0x7e06_1503,              // v_cvt_f16_f32_e32 v3, v3
    0x7e08_1504,              // v_cvt_f16_f32_e32 v4, v4
    0x7e0a_1505,              // v_cvt_f16_f32_e32 v5, v5
    0xd2a0_0002, 0x0002_0702, // v_pack_b32_f16 v2, v2, v3
    0xd2a0_0003, 0x0002_0b04, // v_pack_b32_f16 v3, v4, v5
    0xc400_1c0f, 0x0000_0302, // exp mrt0, v2, v2, v3, v3 done compr vm
    0xbf81_0000,              // s_endpgm
];

pub use controlador::familias::video::cuadro::Programa;

/// Coordenadas baricéntricas en el centro del píxel, con perspectiva.
pub const ENTRADA_CENTRO: u32 = 1 << 1;
/// Las entradas con pesos de interpolación: al menos una tiene que estar, o el
/// motor se cuelga.
const ENTRADAS_CON_PESO: u32 = 0x7F;
const ENTRADAS_VALIDAS: u32 = 0xFFFF;
/// `POS_W` sale de los pesos con perspectiva.
const ENTRADA_W: u32 = 1 << 11;
const PESOS_PERSPECTIVA: u32 = 0xF;
pub const PARAMETROS_MAXIMOS: u8 = 32;
const ESCALARES_MAXIMOS: u8 = 96;

/// Registros que el motor reserva detrás de los que usa el programa: VCC, la
/// máscara de repetición de accesos y la base de la memoria privada.
const ESCALARES_RESERVADOS: u32 = 6;
/// Desnormales de 16 y 64 bits, redondeo al más cercano.
const MODO_FLOTANTE: u32 = 0xC0 << 12;
const LIMITAR_A_UNO: u32 = 1 << 21;

/// Lo que GFX9 agrega a la descripción de un sombreador.
pub trait ProgramaGfx9 {
    /// Que el motor lo pueda arrancar sin colgarse.
    fn comprobar(&self, de_pixeles: bool) -> R<()>;
    /// Primera palabra de recursos: registros y modo de coma flotante.
    fn recursos1(&self) -> u32;
}

impl ProgramaGfx9 for Programa {
    fn comprobar(&self, de_pixeles: bool) -> R<()> {
        let falla = |que: &str| Err(Falla::nueva(format!("dibujo: sombreador {:x?}: {}", self, que)));
        if self.direccion == 0 || self.direccion % 256 != 0 || self.direccion >> 48 != 0 {
            return falla("el código empieza en una dirección de 48 bits múltiplo de 256");
        }
        if self.largo == 0 || self.largo % 4 != 0 {
            return falla("el código mide un número entero de palabras");
        }
        if self.escalares > ESCALARES_MAXIMOS || self.vectoriales == 0 || self.vectoriales > 256 {
            return falla("usa hasta 96 registros escalares y de 1 a 256 vectoriales");
        }
        if self.parametros > PARAMETROS_MAXIMOS {
            return falla("pasa de 32 parámetros");
        }
        if !de_pixeles {
            if self.entradas != 0 || self.descarta {
                return falla("el de vértices no pide entradas de píxel ni descarta");
            }
            // El motor cuelga si espera un parámetro que nadie exporta.
            return if self.parametros == 0 { falla("el de vértices exporta al menos un parámetro") } else { Ok(()) };
        }
        if self.entradas & !ENTRADAS_VALIDAS != 0 || self.entradas & ENTRADAS_CON_PESO == 0 {
            return falla("el de píxeles pide al menos una entrada con pesos de interpolación");
        }
        if self.entradas & ENTRADA_W != 0 && self.entradas & PESOS_PERSPECTIVA == 0 {
            return falla("la posición w exige una entrada con perspectiva");
        }
        Ok(())
    }

    fn recursos1(&self) -> u32 {
        let v = (u32::from(self.vectoriales) + 3) / 4 - 1;
        // Se reparten de 16 en 16 y se cuentan de 8 en 8.
        let s = (u32::from(self.escalares) + ESCALARES_RESERVADOS + 15) / 16 * 2 - 1;
        v | s << 6 | MODO_FLOTANTE | LIMITAR_A_UNO
    }
}

/// Los programas incluidos.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Incluido {
    Vertices,
    Color,
    Textura,
    TexturaAlfa,
}

const PASO: usize = 256;
const PASO_RDNA: usize = 512;
/// Tamaño de la memoria de los incluidos: una página, con uno cada `paso`. Lo
/// que sobra lleva `s_nop`, porque el motor lee instrucciones por adelantado.
pub const LARGO_INCLUIDOS: usize = 4096;
const NO_HACER_NADA: u32 = 0xBF80_0000;
/// `s_code_end`: con lo que se rellena en RDNA.
const FIN_DEL_CODIGO: u32 = 0xBF9F_0000;

fn paso(forma: Forma) -> usize {
    if forma.rdna.is_some() { PASO_RDNA } else { PASO }
}

impl Incluido {
    const TODOS: [Incluido; 4] = [Incluido::Vertices, Incluido::Color, Incluido::Textura, Incluido::TexturaAlfa];

    /// El de RDNA, si la gráfica lo es.
    fn ensamblado(self, forma: Forma) -> Option<&'static Ensamblado> {
        let p = forma.rdna?.programas;
        Some(match self {
            Incluido::Vertices => &p.vertices,
            Incluido::Color => &p.color,
            Incluido::Textura => &p.textura,
            Incluido::TexturaAlfa => &p.textura_alfa,
        })
    }

    pub fn codigo(self, forma: Forma) -> &'static [u32] {
        if let Some(e) = self.ensamblado(forma) {
            return e.codigo;
        }
        match self {
            Incluido::Vertices => &VERTICES,
            Incluido::Color => &COLOR,
            Incluido::Textura => &TEXTURA,
            Incluido::TexturaAlfa => &TEXTURA_ALFA,
        }
    }

    /// Descripción del programa con la memoria de los incluidos en `base`.
    pub fn programa(self, forma: Forma, base: u64) -> Programa {
        let (escalares, vectoriales, parametros, entradas) = match self {
            Incluido::Vertices => (24, 18, 2, 0),
            Incluido::Color => (8, 6, 1, ENTRADA_CENTRO),
            Incluido::Textura | Incluido::TexturaAlfa => (20, 12, 2, ENTRADA_CENTRO),
        };
        let vectoriales = self.ensamblado(forma).map_or(vectoriales, |e| e.vectoriales as u16);
        Programa {
            direccion: base + (self as usize * paso(forma)) as u64,
            largo: (self.codigo(forma).len() * 4) as u32,
            escalares,
            vectoriales,
            parametros,
            entradas,
            descarta: false,
        }
    }
}

/// Sube los programas incluidos a memoria de la gráfica.
pub fn cargar(mem: &dyn MemoriaVideo, forma: Forma) -> R<Box<dyn Bufer>> {
    let b = mem.reservar(Clase::Video, LARGO_INCLUIDOS, 4096)?;
    super::escribir(&*b, 0, &[if forma.rdna.is_some() { FIN_DEL_CODIGO } else { NO_HACER_NADA }; LARGO_INCLUIDOS / 4])?;
    for p in Incluido::TODOS {
        super::escribir(&*b, p as usize * paso(forma), p.codigo(forma))?;
    }
    mem.vaciar_hdp();
    Ok(b)
}
