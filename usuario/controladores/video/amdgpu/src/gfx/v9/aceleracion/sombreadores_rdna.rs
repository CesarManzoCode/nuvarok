//! Sombreadores de cómputo de RDNA 1 y 2 (gfx1010 y gfx1030, misma codificación) ya
//! ensamblados con `llvm-mc`, en ondas de 64 hilos: las mismas cuentas que los
//! de `sombreadores.rs`, para dar los mismos píxeles.

use super::sombreadores::Sombreador;

/// Llena la zona con un valor. Datos: s0-s3 destino (V#), s4 valor, s5 ancho|alto<<16, s6 paso en bytes; el grupo llega en s7 (x) y s8 (y).
pub const RELLENAR: Sombreador = Sombreador {
    nombre: "rellenar",
    vgpr: 4,
    sgpr: 14,
    datos: 7,
    #[rustfmt::skip]
    palabras: &[
        // x = grupo.x*8 + hilo.x ; y = grupo.y*8 + hilo.y
        0x8f098307,             // s_lshl_b32 s9, s7, 3
        0x4a000009,             // v_add_nc_u32 v0, s9, v0
        0x8f098308,             // s_lshl_b32 s9, s8, 3
        0x4a020209,             // v_add_nc_u32 v1, s9, v1
        // Solo siguen los hilos con x < ancho e y < alto.
        0x8709ff05, 0x0000ffff, // s_and_b32 s9, s5, 0xffff
        0x900a9005,             // s_lshr_b32 s10, s5, 16
        0x7d880009,             // v_cmp_gt_u32 vcc, s9, v0
        0xbe8c246a,             // s_and_saveexec_b64 s[12:13], vcc
        0x7d88020a,             // v_cmp_gt_u32 vcc, s10, v1
        0x87fe6a7e,             // s_and_b64 exec, exec, vcc
        0xbf880007,             // s_cbranch_execz fin
        0xd5690002, 0x02000d01, // v_mul_lo_u32 v2, v1, s6
        0xd7460002, 0x04090500, // v_lshl_add_u32 v2, v0, 2, v2  ; desplazamiento = y*paso + x*4
        0x7e060204,             // v_mov_b32 v3, s4
        0xe0701000, 0x80000302, // buffer_store_dword v3, v2, s[0:3], 0 offen
        // fin:
        0xbf810000,             // s_endpgm
    ],
};

/// Copia la zona tal cual. Datos: s0-s3 origen, s4-s7 destino, s8 ancho|alto<<16, s9 paso del origen, s10 paso del destino; grupo en s11, s12.
pub const COPIAR: Sombreador = Sombreador {
    nombre: "copiar",
    vgpr: 5,
    sgpr: 18,
    datos: 11,
    #[rustfmt::skip]
    palabras: &[
        // x = grupo.x*8 + hilo.x ; y = grupo.y*8 + hilo.y
        0x8f0d830b,             // s_lshl_b32 s13, s11, 3
        0x4a00000d,             // v_add_nc_u32 v0, s13, v0
        0x8f0d830c,             // s_lshl_b32 s13, s12, 3
        0x4a02020d,             // v_add_nc_u32 v1, s13, v1
        // Solo siguen los hilos con x < ancho e y < alto.
        0x870dff08, 0x0000ffff, // s_and_b32 s13, s8, 0xffff
        0x900e9008,             // s_lshr_b32 s14, s8, 16
        0x7d88000d,             // v_cmp_gt_u32 vcc, s13, v0
        0xbe90246a,             // s_and_saveexec_b64 s[16:17], vcc
        0x7d88020e,             // v_cmp_gt_u32 vcc, s14, v1
        0x87fe6a7e,             // s_and_b64 exec, exec, vcc
        0xbf88000d,             // s_cbranch_execz fin
        0xd5690002, 0x02001301, // v_mul_lo_u32 v2, v1, s9
        0xd7460002, 0x04090500, // v_lshl_add_u32 v2, v0, 2, v2
        0xd5690003, 0x02001501, // v_mul_lo_u32 v3, v1, s10
        0xd7460003, 0x040d0500, // v_lshl_add_u32 v3, v0, 2, v3
        0xe0301000, 0x80000402, // buffer_load_dword v4, v2, s[0:3], 0 offen
        0xbf8c3f70,             // s_waitcnt vmcnt(0)
        0xe0701000, 0x80010403, // buffer_store_dword v4, v3, s[4:7], 0 offen
        // fin:
        0xbf810000,             // s_endpgm
    ],
};

/// Muestrea (vecino o bilineal, con giro), convierte entre formatos, aplica alfa global y mezcla. Datos: s0-s3 origen, s4-s7 destino, s8 u0, s9 v0, s10 du, s11 dv, s12 ancho|alto<<16, s13 limites, s14 (paso destino>>8)|(paso origen>>8)<<16, s15 banderas|alfa<<24; grupo en s16, s17.
pub const COMPONER: Sombreador = Sombreador {
    nombre: "componer",
    vgpr: 37,
    sgpr: 36,
    datos: 16,
    #[rustfmt::skip]
    palabras: &[
        // x = grupo.x*8 + hilo.x ; y = grupo.y*8 + hilo.y
        0x8f128310,             // s_lshl_b32 s18, s16, 3
        0x4a000012,             // v_add_nc_u32 v0, s18, v0
        0x8f128311,             // s_lshl_b32 s18, s17, 3
        0x4a020212,             // v_add_nc_u32 v1, s18, v1
        // Solo siguen los hilos con x < ancho e y < alto.
        0x8712ff0c, 0x0000ffff, // s_and_b32 s18, s12, 0xffff
        0x9013900c,             // s_lshr_b32 s19, s12, 16
        0x7d880012,             // v_cmp_gt_u32 vcc, s18, v0
        0xbe96246a,             // s_and_saveexec_b64 s[22:23], vcc
        0x7d880213,             // v_cmp_gt_u32 vcc, s19, v1
        0x87fe6a7e,             // s_and_b64 exec, exec, vcc
        0xbf880142,             // s_cbranch_execz fin
        // p, q = transpuesto ? (y, x) : (x, y)
        0xbf0d800f,             // s_bitcmp1_b32 s15, 0
        0xbf850003,             // s_cbranch_scc1 transpuesto
        0x7e040300,             // v_mov_b32 v2, v0
        0x7e060301,             // v_mov_b32 v3, v1
        0xbf820002,             // s_branch coordenada
        // transpuesto:
        0x7e040301,             // v_mov_b32 v2, v1
        0x7e060300,             // v_mov_b32 v3, v0
        // coordenada:
        0xd5690004, 0x02001502, // v_mul_lo_u32 v4, v2, s10
        0x4a080808,             // v_add_nc_u32 v4, s8, v4  ; u = u0 + p*du (16.16)
        0xd5690005, 0x02001703, // v_mul_lo_u32 v5, v3, s11
        0x4a0a0a09,             // v_add_nc_u32 v5, s9, v5  ; v = v0 + q*dv (16.16)
        0x8713ff0d, 0x0000ffff, // s_and_b32 s19, s13, 0xffff  ; limite x
        0x9014900d,             // s_lshr_b32 s20, s13, 16  ; limite y
        0x8715ff0e, 0x0000ffff, // s_and_b32 s21, s14, 0xffff
        0x8f158815,             // s_lshl_b32 s21, s21, 8  ; paso destino
        0x9018900e,             // s_lshr_b32 s24, s14, 16
        0x8f188818,             // s_lshl_b32 s24, s24, 8  ; paso origen
        0xb0190008,             // s_movk_i32 s25, 8  ; bits por canal del origen
        0xbf0d820f,             // s_bitcmp1_b32 s15, 2
        0xbf840001,             // s_cbranch_scc0 origen8
        0xb019000a,             // s_movk_i32 s25, 10
        // origen8:
        0x7e0e0219,             // v_mov_b32 v7, s25  ; desplazamiento del verde
        0x4a100f07,             // v_add_nc_u32 v8, v7, v7  ; desplazamiento del rojo
        0x7e1a02ff, 0x000000ff, // v_mov_b32 v13, 255  ; alfa si el origen no trae
        0xbf0d810f,             // s_bitcmp1_b32 s15, 1
        0xbf850017,             // s_cbranch_scc1 bilineal
        // Vecino más cercano.
        0x30080890,             // v_ashrrev_i32 v4, 16, v4
        0x300a0a90,             // v_ashrrev_i32 v5, 16, v5
        0x24080880,             // v_max_i32 v4, 0, v4
        0x22080813,             // v_min_i32 v4, s19, v4
        0x240a0a80,             // v_max_i32 v5, 0, v5
        0x220a0a14,             // v_min_i32 v5, s20, v5
        0xd5690006, 0x02003105, // v_mul_lo_u32 v6, v5, s24
        0xd7460006, 0x04190504, // v_lshl_add_u32 v6, v4, 2, v6
        0xe0301000, 0x80001406, // buffer_load_dword v20, v6, s[0:3], 0 offen
        0xbf8c3f70,             // s_waitcnt vmcnt(0)
        0xd548000a, 0x00650114, // v_bfe_u32 v10, v20, 0, s25  ; azul
        0xd548000b, 0x00660f14, // v_bfe_u32 v11, v20, v7, s25  ; verde
        0xd548000c, 0x00661114, // v_bfe_u32 v12, v20, v8, s25  ; rojo
        0xbf0d840f,             // s_bitcmp1_b32 s15, 4
        0xbf84007d,             // s_cbranch_scc0 convertir
        0x2c1a2898,             // v_lshrrev_b32 v13, 24, v20
        0xbf82007b,             // s_branch convertir
        // Bilineal: cuatro muestras y pesos de 8 bits.
        // bilineal:
        0x8f1c9013,             // s_lshl_b32 s28, s19, 16
        0x8f1d9014,             // s_lshl_b32 s29, s20, 16
        0x24080880,             // v_max_i32 v4, 0, v4
        0x2208081c,             // v_min_i32 v4, s28, v4
        0x240a0a80,             // v_max_i32 v5, 0, v5
        0x220a0a1d,             // v_min_i32 v5, s29, v5
        0xd548000e, 0x02211104, // v_bfe_u32 v14, v4, 8, 8  ; fx
        0xd548000f, 0x02211105, // v_bfe_u32 v15, v5, 8, 8  ; fy
        0x30080890,             // v_ashrrev_i32 v4, 16, v4  ; i0
        0x300a0a90,             // v_ashrrev_i32 v5, 16, v5  ; j0
        0x4a200881,             // v_add_nc_u32 v16, 1, v4
        0x22202013,             // v_min_i32 v16, s19, v16  ; i1
        0x4a220a81,             // v_add_nc_u32 v17, 1, v5
        0x22222214,             // v_min_i32 v17, s20, v17  ; j1
        0xd5690012, 0x02003105, // v_mul_lo_u32 v18, v5, s24
        0xd5690013, 0x02003111, // v_mul_lo_u32 v19, v17, s24
        0xd7460018, 0x04490504, // v_lshl_add_u32 v24, v4, 2, v18
        0xd7460019, 0x04490510, // v_lshl_add_u32 v25, v16, 2, v18
        0xd746001a, 0x044d0504, // v_lshl_add_u32 v26, v4, 2, v19
        0xd746001b, 0x044d0510, // v_lshl_add_u32 v27, v16, 2, v19
        0xe0301000, 0x80001418, // buffer_load_dword v20, v24, s[0:3], 0 offen
        0xe0301000, 0x80001519, // buffer_load_dword v21, v25, s[0:3], 0 offen
        0xe0301000, 0x8000161a, // buffer_load_dword v22, v26, s[0:3], 0 offen
        0xe0301000, 0x8000171b, // buffer_load_dword v23, v27, s[0:3], 0 offen
        0xbf8c3f70,             // s_waitcnt vmcnt(0)
        0x4c241cff, 0x00000100, // v_sub_nc_u32 v18, 256, v14  ; 256 - fx
        0x4c261eff, 0x00000100, // v_sub_nc_u32 v19, 256, v15  ; 256 - fy
        0xd548001c, 0x00650114, // v_bfe_u32 v28, v20, 0, s25
        0xd548001d, 0x00650115, // v_bfe_u32 v29, v21, 0, s25
        0x1638251c,             // v_mul_u32_u24 v28, v28, v18
        0xd543001c, 0x04721d1d, // v_mad_u32_u24 v28, v29, v14, v28  ; arriba
        0xd548001d, 0x00650116, // v_bfe_u32 v29, v22, 0, s25
        0xd548001e, 0x00650117, // v_bfe_u32 v30, v23, 0, s25
        0x163a251d,             // v_mul_u32_u24 v29, v29, v18
        0xd543001d, 0x04761d1e, // v_mad_u32_u24 v29, v30, v14, v29  ; abajo
        0x1638271c,             // v_mul_u32_u24 v28, v28, v19
        0xd543001c, 0x04721f1d, // v_mad_u32_u24 v28, v29, v15, v28
        0x4a3838ff, 0x00008000, // v_add_nc_u32 v28, 0x8000, v28
        0x2c143890,             // v_lshrrev_b32 v10, 16, v28
        0xd548001c, 0x00660f14, // v_bfe_u32 v28, v20, v7, s25
        0xd548001d, 0x00660f15, // v_bfe_u32 v29, v21, v7, s25
        0x1638251c,             // v_mul_u32_u24 v28, v28, v18
        0xd543001c, 0x04721d1d, // v_mad_u32_u24 v28, v29, v14, v28  ; arriba
        0xd548001d, 0x00660f16, // v_bfe_u32 v29, v22, v7, s25
        0xd548001e, 0x00660f17, // v_bfe_u32 v30, v23, v7, s25
        0x163a251d,             // v_mul_u32_u24 v29, v29, v18
        0xd543001d, 0x04761d1e, // v_mad_u32_u24 v29, v30, v14, v29  ; abajo
        0x1638271c,             // v_mul_u32_u24 v28, v28, v19
        0xd543001c, 0x04721f1d, // v_mad_u32_u24 v28, v29, v15, v28
        0x4a3838ff, 0x00008000, // v_add_nc_u32 v28, 0x8000, v28
        0x2c163890,             // v_lshrrev_b32 v11, 16, v28
        0xd548001c, 0x00661114, // v_bfe_u32 v28, v20, v8, s25
        0xd548001d, 0x00661115, // v_bfe_u32 v29, v21, v8, s25
        0x1638251c,             // v_mul_u32_u24 v28, v28, v18
        0xd543001c, 0x04721d1d, // v_mad_u32_u24 v28, v29, v14, v28  ; arriba
        0xd548001d, 0x00661116, // v_bfe_u32 v29, v22, v8, s25
        0xd548001e, 0x00661117, // v_bfe_u32 v30, v23, v8, s25
        0x163a251d,             // v_mul_u32_u24 v29, v29, v18
        0xd543001d, 0x04761d1e, // v_mad_u32_u24 v29, v30, v14, v29  ; abajo
        0x1638271c,             // v_mul_u32_u24 v28, v28, v19
        0xd543001c, 0x04721f1d, // v_mad_u32_u24 v28, v29, v15, v28
        0x4a3838ff, 0x00008000, // v_add_nc_u32 v28, 0x8000, v28
        0x2c183890,             // v_lshrrev_b32 v12, 16, v28
        0xbf0d840f,             // s_bitcmp1_b32 s15, 4
        0xbf840014,             // s_cbranch_scc0 convertir
        0xd548001c, 0x02213114, // v_bfe_u32 v28, v20, 24, 8
        0xd548001d, 0x02213115, // v_bfe_u32 v29, v21, 24, 8
        0x1638251c,             // v_mul_u32_u24 v28, v28, v18
        0xd543001c, 0x04721d1d, // v_mad_u32_u24 v28, v29, v14, v28  ; arriba
        0xd548001d, 0x02213116, // v_bfe_u32 v29, v22, 24, 8
        0xd548001e, 0x02213117, // v_bfe_u32 v30, v23, 24, 8
        0x163a251d,             // v_mul_u32_u24 v29, v29, v18
        0xd543001d, 0x04761d1e, // v_mad_u32_u24 v29, v30, v14, v29  ; abajo
        0x1638271c,             // v_mul_u32_u24 v28, v28, v19
        0xd543001c, 0x04721f1d, // v_mad_u32_u24 v28, v29, v15, v28
        0x4a3838ff, 0x00008000, // v_add_nc_u32 v28, 0x8000, v28
        0x2c1a3890,             // v_lshrrev_b32 v13, 16, v28
        // A la profundidad del destino: ((c << L) | (c >> R)) >> S.
        // convertir:
        0xbe9e0380,             // s_mov_b32 s30, 0
        0xb01f001f,             // s_movk_i32 s31, 31
        0xbea00380,             // s_mov_b32 s32, 0
        0xbf0d820f,             // s_bitcmp1_b32 s15, 2
        0xbf850005,             // s_cbranch_scc1 de10
        0xbf0d830f,             // s_bitcmp1_b32 s15, 3
        0xbf840006,             // s_cbranch_scc0 aplicar
        0xb01e0002,             // s_movk_i32 s30, 2  ; 8 a 10: replica los bits altos
        0xb01f0006,             // s_movk_i32 s31, 6
        0xbf820003,             // s_branch aplicar
        // de10:
        0xbf0d830f,             // s_bitcmp1_b32 s15, 3
        0xbf850001,             // s_cbranch_scc1 aplicar
        0xb0200002,             // s_movk_i32 s32, 2  ; 10 a 8
        // aplicar:
        0x3438141e,             // v_lshlrev_b32 v28, s30, v10
        0x2c3a141f,             // v_lshrrev_b32 v29, s31, v10
        0x38383b1c,             // v_or_b32 v28, v28, v29
        0x2c143820,             // v_lshrrev_b32 v10, s32, v28
        0x3438161e,             // v_lshlrev_b32 v28, s30, v11
        0x2c3a161f,             // v_lshrrev_b32 v29, s31, v11
        0x38383b1c,             // v_or_b32 v28, v28, v29
        0x2c163820,             // v_lshrrev_b32 v11, s32, v28
        0x3438181e,             // v_lshlrev_b32 v28, s30, v12
        0x2c3a181f,             // v_lshrrev_b32 v29, s31, v12
        0x38383b1c,             // v_or_b32 v28, v28, v29
        0x2c183820,             // v_lshrrev_b32 v12, s32, v28
        // Alfa global: c = c*alfa/255.
        0x9021980f,             // s_lshr_b32 s33, s15, 24
        0x16141421,             // v_mul_u32_u24 v10, s33, v10
        0x4a1414ff, 0x00000080, // v_add_nc_u32 v10, 128, v10
        0x2c3a1488,             // v_lshrrev_b32 v29, 8, v10
        0x2c3c1490,             // v_lshrrev_b32 v30, 16, v10
        0xd76d000a, 0x047a3b0a, // v_add3_u32 v10, v10, v29, v30
        0x2c141488,             // v_lshrrev_b32 v10, 8, v10
        0x16161621,             // v_mul_u32_u24 v11, s33, v11
        0x4a1616ff, 0x00000080, // v_add_nc_u32 v11, 128, v11
        0x2c3a1688,             // v_lshrrev_b32 v29, 8, v11
        0x2c3c1690,             // v_lshrrev_b32 v30, 16, v11
        0xd76d000b, 0x047a3b0b, // v_add3_u32 v11, v11, v29, v30
        0x2c161688,             // v_lshrrev_b32 v11, 8, v11
        0x16181821,             // v_mul_u32_u24 v12, s33, v12
        0x4a1818ff, 0x00000080, // v_add_nc_u32 v12, 128, v12
        0x2c3a1888,             // v_lshrrev_b32 v29, 8, v12
        0x2c3c1890,             // v_lshrrev_b32 v30, 16, v12
        0xd76d000c, 0x047a3b0c, // v_add3_u32 v12, v12, v29, v30
        0x2c181888,             // v_lshrrev_b32 v12, 8, v12
        0x161a1a21,             // v_mul_u32_u24 v13, s33, v13
        0x4a1a1aff, 0x00000080, // v_add_nc_u32 v13, 128, v13
        0x2c3a1a88,             // v_lshrrev_b32 v29, 8, v13
        0x2c3c1a90,             // v_lshrrev_b32 v30, 16, v13
        0xd76d000d, 0x047a3b0d, // v_add3_u32 v13, v13, v29, v30
        0x2c1a1a88,             // v_lshrrev_b32 v13, 8, v13
        0xb0220008,             // s_movk_i32 s34, 8  ; bits por canal del destino
        0xb02300ff,             // s_movk_i32 s35, 255  ; máximo del destino
        0xbf0d830f,             // s_bitcmp1_b32 s15, 3
        0xbf840002,             // s_cbranch_scc0 destino8
        0xb022000a,             // s_movk_i32 s34, 10
        0xb02303ff,             // s_movk_i32 s35, 1023
        // destino8:
        0x7e3e0222,             // v_mov_b32 v31, s34
        0x4a403f1f,             // v_add_nc_u32 v32, v31, v31
        0xd5690009, 0x02002b01, // v_mul_lo_u32 v9, v1, s21
        0xd7460009, 0x04250500, // v_lshl_add_u32 v9, v0, 2, v9  ; desplazamiento en el destino
        0xbf0d850f,             // s_bitcmp1_b32 s15, 5
        0xbf840039,             // s_cbranch_scc0 empaquetar
        // Mezcla premultiplicada: c = min(max, c + d*(255-a)/255).
        0xe0301000, 0x80012109, // buffer_load_dword v33, v9, s[4:7], 0 offen
        0xbf8c3f70,             // s_waitcnt vmcnt(0)
        0x4c441aff, 0x000000ff, // v_sub_nc_u32 v34, 255, v13
        0x7e4602ff, 0x000000ff, // v_mov_b32 v35, 255
        0xbf0d860f,             // s_bitcmp1_b32 s15, 6
        0xbf840001,             // s_cbranch_scc0 canales
        0x2c464298,             // v_lshrrev_b32 v35, 24, v33
        // canales:
        0xd548001c, 0x00890121, // v_bfe_u32 v28, v33, 0, s34
        0x1638451c,             // v_mul_u32_u24 v28, v28, v34
        0x4a3838ff, 0x00000080, // v_add_nc_u32 v28, 128, v28
        0x2c3a3888,             // v_lshrrev_b32 v29, 8, v28
        0x2c3c3890,             // v_lshrrev_b32 v30, 16, v28
        0xd76d001c, 0x047a3b1c, // v_add3_u32 v28, v28, v29, v30
        0x2c383888,             // v_lshrrev_b32 v28, 8, v28
        0x4a14390a,             // v_add_nc_u32 v10, v10, v28
        0x26141423,             // v_min_u32 v10, s35, v10
        0xd548001c, 0x008a3f21, // v_bfe_u32 v28, v33, v31, s34
        0x1638451c,             // v_mul_u32_u24 v28, v28, v34
        0x4a3838ff, 0x00000080, // v_add_nc_u32 v28, 128, v28
        0x2c3a3888,             // v_lshrrev_b32 v29, 8, v28
        0x2c3c3890,             // v_lshrrev_b32 v30, 16, v28
        0xd76d001c, 0x047a3b1c, // v_add3_u32 v28, v28, v29, v30
        0x2c383888,             // v_lshrrev_b32 v28, 8, v28
        0x4a16390b,             // v_add_nc_u32 v11, v11, v28
        0x26161623,             // v_min_u32 v11, s35, v11
        0xd548001c, 0x008a4121, // v_bfe_u32 v28, v33, v32, s34
        0x1638451c,             // v_mul_u32_u24 v28, v28, v34
        0x4a3838ff, 0x00000080, // v_add_nc_u32 v28, 128, v28
        0x2c3a3888,             // v_lshrrev_b32 v29, 8, v28
        0x2c3c3890,             // v_lshrrev_b32 v30, 16, v28
        0xd76d001c, 0x047a3b1c, // v_add3_u32 v28, v28, v29, v30
        0x2c383888,             // v_lshrrev_b32 v28, 8, v28
        0x4a18390c,             // v_add_nc_u32 v12, v12, v28
        0x26181823,             // v_min_u32 v12, s35, v12
        0x16384523,             // v_mul_u32_u24 v28, v35, v34
        0x4a3838ff, 0x00000080, // v_add_nc_u32 v28, 128, v28
        0x2c3a3888,             // v_lshrrev_b32 v29, 8, v28
        0x2c3c3890,             // v_lshrrev_b32 v30, 16, v28
        0xd76d001c, 0x047a3b1c, // v_add3_u32 v28, v28, v29, v30
        0x2c383888,             // v_lshrrev_b32 v28, 8, v28
        0x4a1a390d,             // v_add_nc_u32 v13, v13, v28
        0x261a1aff, 0x000000ff, // v_min_u32 v13, 255, v13
        // empaquetar:
        0xd76f0024, 0x042a3f0b, // v_lshl_or_b32 v36, v11, v31, v10
        0xd76f0024, 0x0492410c, // v_lshl_or_b32 v36, v12, v32, v36
        0xbf0d830f,             // s_bitcmp1_b32 s15, 3
        0xbf840002,             // s_cbranch_scc0 alfa8
        0x384848f5,             // v_or_b32 v36, 0xc0000000, v36
        0xbf820006,             // s_branch guardar
        // alfa8:
        0xbf0d860f,             // s_bitcmp1_b32 s15, 6
        0xbf850002,             // s_cbranch_scc1 con_alfa
        0x7e1a02ff, 0x000000ff, // v_mov_b32 v13, 255
        // con_alfa:
        0xd76f0024, 0x0491310d, // v_lshl_or_b32 v36, v13, 24, v36
        // guardar:
        0xe0701000, 0x80012409, // buffer_store_dword v36, v9, s[4:7], 0 offen
        // fin:
        0xbf810000,             // s_endpgm
    ],
};

/// NV12 (YUV 4:2:0) a RGB con escala y giro. Datos: s0-s3 origen (plano Y y detrás el UV), s4-s7 destino, s8 u0, s9 v0, s10 du, s11 dv, s12 ancho|alto<<16, s13 limites, s14 pasos>>8, s15 (inicio UV>>8)|banderas<<24; grupo en s16, s17.
pub const NV12: Sombreador = Sombreador {
    nombre: "nv12",
    vgpr: 39,
    sgpr: 35,
    datos: 16,
    #[rustfmt::skip]
    palabras: &[
        // x = grupo.x*8 + hilo.x ; y = grupo.y*8 + hilo.y
        0x8f128310,             // s_lshl_b32 s18, s16, 3
        0x4a000012,             // v_add_nc_u32 v0, s18, v0
        0x8f128311,             // s_lshl_b32 s18, s17, 3
        0x4a020212,             // v_add_nc_u32 v1, s18, v1
        // Solo siguen los hilos con x < ancho e y < alto.
        0x8712ff0c, 0x0000ffff, // s_and_b32 s18, s12, 0xffff
        0x9013900c,             // s_lshr_b32 s19, s12, 16
        0x7d880012,             // v_cmp_gt_u32 vcc, s18, v0
        0xbe96246a,             // s_and_saveexec_b64 s[22:23], vcc
        0x7d880213,             // v_cmp_gt_u32 vcc, s19, v1
        0x87fe6a7e,             // s_and_b64 exec, exec, vcc
        0xbf880134,             // s_cbranch_execz fin
        0xbf0d980f,             // s_bitcmp1_b32 s15, 24
        0xbf850003,             // s_cbranch_scc1 transpuesto
        0x7e040300,             // v_mov_b32 v2, v0
        0x7e060301,             // v_mov_b32 v3, v1
        0xbf820002,             // s_branch coordenada
        // transpuesto:
        0x7e040301,             // v_mov_b32 v2, v1
        0x7e060300,             // v_mov_b32 v3, v0
        // coordenada:
        0xd5690004, 0x02001502, // v_mul_lo_u32 v4, v2, s10
        0x4a080808,             // v_add_nc_u32 v4, s8, v4  ; u
        0xd5690005, 0x02001703, // v_mul_lo_u32 v5, v3, s11
        0x4a0a0a09,             // v_add_nc_u32 v5, s9, v5  ; v
        0x8713ff0d, 0x0000ffff, // s_and_b32 s19, s13, 0xffff  ; limite x de luma
        0x9014900d,             // s_lshr_b32 s20, s13, 16  ; limite y de luma
        0x8715ff0e, 0x0000ffff, // s_and_b32 s21, s14, 0xffff
        0x8f158815,             // s_lshl_b32 s21, s21, 8  ; paso destino
        0x9018900e,             // s_lshr_b32 s24, s14, 16
        0x8f188818,             // s_lshl_b32 s24, s24, 8  ; paso origen
        0x8722ff0f, 0x00ffffff, // s_and_b32 s34, s15, 0xffffff
        0x8f228822,             // s_lshl_b32 s34, s34, 8  ; inicio del plano UV
        0xbf0d990f,             // s_bitcmp1_b32 s15, 25
        0xbf85001a,             // s_cbranch_scc1 bilineal
        // Vecino: la crominancia es la del par que contiene al píxel.
        0x30080890,             // v_ashrrev_i32 v4, 16, v4
        0x300a0a90,             // v_ashrrev_i32 v5, 16, v5
        0x24080880,             // v_max_i32 v4, 0, v4
        0x22080813,             // v_min_i32 v4, s19, v4
        0x240a0a80,             // v_max_i32 v5, 0, v5
        0x220a0a14,             // v_min_i32 v5, s20, v5
        0xd5690006, 0x02003105, // v_mul_lo_u32 v6, v5, s24
        0x4a0c0906,             // v_add_nc_u32 v6, v6, v4
        0xe0201000, 0x80000a06, // buffer_load_ubyte v10, v6, s[0:3], 0 offen  ; Y
        0x2c0e0a81,             // v_lshrrev_b32 v7, 1, v5
        0xd5690007, 0x02003107, // v_mul_lo_u32 v7, v7, s24
        0x2c100881,             // v_lshrrev_b32 v8, 1, v4
        0xd7460007, 0x041d0308, // v_lshl_add_u32 v7, v8, 1, v7
        0x4a0e0e22,             // v_add_nc_u32 v7, s34, v7
        0xe0281000, 0x80001407, // buffer_load_ushort v20, v7, s[0:3], 0 offen  ; U y V
        0xbf8c3f70,             // s_waitcnt vmcnt(0)
        0xd548000b, 0x02210114, // v_bfe_u32 v11, v20, 0, 8
        0xd548000c, 0x02211114, // v_bfe_u32 v12, v20, 8, 8
        0xbf820094,             // s_branch matriz
        // bilineal:
        // Crominancia: centro = luma/2 - 1/4, antes de recortar la luma.
        0x304a0881,             // v_ashrrev_i32 v37, 1, v4
        0x4a4a4aff, 0xffffc000, // v_add_nc_u32 v37, 0xffffc000, v37
        0x304c0a81,             // v_ashrrev_i32 v38, 1, v5
        0x4a4c4cff, 0xffffc000, // v_add_nc_u32 v38, 0xffffc000, v38
        0x8f1c9013,             // s_lshl_b32 s28, s19, 16
        0x8f1d9014,             // s_lshl_b32 s29, s20, 16
        0x24080880,             // v_max_i32 v4, 0, v4
        0x2208081c,             // v_min_i32 v4, s28, v4
        0x240a0a80,             // v_max_i32 v5, 0, v5
        0x220a0a1d,             // v_min_i32 v5, s29, v5
        0xd548000e, 0x02211104, // v_bfe_u32 v14, v4, 8, 8
        0xd548000f, 0x02211105, // v_bfe_u32 v15, v5, 8, 8
        0x30080890,             // v_ashrrev_i32 v4, 16, v4
        0x300a0a90,             // v_ashrrev_i32 v5, 16, v5
        0x4a200881,             // v_add_nc_u32 v16, 1, v4
        0x22202013,             // v_min_i32 v16, s19, v16
        0x4a220a81,             // v_add_nc_u32 v17, 1, v5
        0x22222214,             // v_min_i32 v17, s20, v17
        0xd5690012, 0x02003105, // v_mul_lo_u32 v18, v5, s24
        0xd5690013, 0x02003111, // v_mul_lo_u32 v19, v17, s24
        0x4a300912,             // v_add_nc_u32 v24, v18, v4
        0x4a322112,             // v_add_nc_u32 v25, v18, v16
        0x4a340913,             // v_add_nc_u32 v26, v19, v4
        0x4a362113,             // v_add_nc_u32 v27, v19, v16
        0xe0201000, 0x80001418, // buffer_load_ubyte v20, v24, s[0:3], 0 offen
        0xe0201000, 0x80001519, // buffer_load_ubyte v21, v25, s[0:3], 0 offen
        0xe0201000, 0x8000161a, // buffer_load_ubyte v22, v26, s[0:3], 0 offen
        0xe0201000, 0x8000171b, // buffer_load_ubyte v23, v27, s[0:3], 0 offen
        0xbf8c3f70,             // s_waitcnt vmcnt(0)
        0x4c241cff, 0x00000100, // v_sub_nc_u32 v18, 256, v14
        0x4c261eff, 0x00000100, // v_sub_nc_u32 v19, 256, v15
        0xd548001c, 0x02210114, // v_bfe_u32 v28, v20, 0, 8
        0xd548001d, 0x02210115, // v_bfe_u32 v29, v21, 0, 8
        0x1638251c,             // v_mul_u32_u24 v28, v28, v18
        0xd543001c, 0x04721d1d, // v_mad_u32_u24 v28, v29, v14, v28  ; arriba
        0xd548001d, 0x02210116, // v_bfe_u32 v29, v22, 0, 8
        0xd548001e, 0x02210117, // v_bfe_u32 v30, v23, 0, 8
        0x163a251d,             // v_mul_u32_u24 v29, v29, v18
        0xd543001d, 0x04761d1e, // v_mad_u32_u24 v29, v30, v14, v29  ; abajo
        0x1638271c,             // v_mul_u32_u24 v28, v28, v19
        0xd543001c, 0x04721f1d, // v_mad_u32_u24 v28, v29, v15, v28
        0x4a3838ff, 0x00008000, // v_add_nc_u32 v28, 0x8000, v28
        0x2c143890,             // v_lshrrev_b32 v10, 16, v28
        // Límites de la crominancia: la mitad de los de la luma.
        0x90138113,             // s_lshr_b32 s19, s19, 1
        0x90148114,             // s_lshr_b32 s20, s20, 1
        0x8f1c9013,             // s_lshl_b32 s28, s19, 16
        0x8f1d9014,             // s_lshl_b32 s29, s20, 16
        0x244a4a80,             // v_max_i32 v37, 0, v37
        0x224a4a1c,             // v_min_i32 v37, s28, v37
        0x244c4c80,             // v_max_i32 v38, 0, v38
        0x224c4c1d,             // v_min_i32 v38, s29, v38
        0xd548000e, 0x02211125, // v_bfe_u32 v14, v37, 8, 8
        0xd548000f, 0x02211126, // v_bfe_u32 v15, v38, 8, 8
        0x30084a90,             // v_ashrrev_i32 v4, 16, v37
        0x300a4c90,             // v_ashrrev_i32 v5, 16, v38
        0x4a200881,             // v_add_nc_u32 v16, 1, v4
        0x22202013,             // v_min_i32 v16, s19, v16
        0x4a220a81,             // v_add_nc_u32 v17, 1, v5
        0x22222214,             // v_min_i32 v17, s20, v17
        0xd5690012, 0x02003105, // v_mul_lo_u32 v18, v5, s24
        0x4a242422,             // v_add_nc_u32 v18, s34, v18
        0xd5690013, 0x02003111, // v_mul_lo_u32 v19, v17, s24
        0x4a262622,             // v_add_nc_u32 v19, s34, v19
        0xd7460018, 0x04490304, // v_lshl_add_u32 v24, v4, 1, v18
        0xd7460019, 0x04490310, // v_lshl_add_u32 v25, v16, 1, v18
        0xd746001a, 0x044d0304, // v_lshl_add_u32 v26, v4, 1, v19
        0xd746001b, 0x044d0310, // v_lshl_add_u32 v27, v16, 1, v19
        0xe0281000, 0x80001418, // buffer_load_ushort v20, v24, s[0:3], 0 offen
        0xe0281000, 0x80001519, // buffer_load_ushort v21, v25, s[0:3], 0 offen
        0xe0281000, 0x8000161a, // buffer_load_ushort v22, v26, s[0:3], 0 offen
        0xe0281000, 0x8000171b, // buffer_load_ushort v23, v27, s[0:3], 0 offen
        0xbf8c3f70,             // s_waitcnt vmcnt(0)
        0x4c241cff, 0x00000100, // v_sub_nc_u32 v18, 256, v14
        0x4c261eff, 0x00000100, // v_sub_nc_u32 v19, 256, v15
        0xd548001c, 0x02210114, // v_bfe_u32 v28, v20, 0, 8
        0xd548001d, 0x02210115, // v_bfe_u32 v29, v21, 0, 8
        0x1638251c,             // v_mul_u32_u24 v28, v28, v18
        0xd543001c, 0x04721d1d, // v_mad_u32_u24 v28, v29, v14, v28  ; arriba
        0xd548001d, 0x02210116, // v_bfe_u32 v29, v22, 0, 8
        0xd548001e, 0x02210117, // v_bfe_u32 v30, v23, 0, 8
        0x163a251d,             // v_mul_u32_u24 v29, v29, v18
        0xd543001d, 0x04761d1e, // v_mad_u32_u24 v29, v30, v14, v29  ; abajo
        0x1638271c,             // v_mul_u32_u24 v28, v28, v19
        0xd543001c, 0x04721f1d, // v_mad_u32_u24 v28, v29, v15, v28
        0x4a3838ff, 0x00008000, // v_add_nc_u32 v28, 0x8000, v28
        0x2c163890,             // v_lshrrev_b32 v11, 16, v28
        0xd548001c, 0x02211114, // v_bfe_u32 v28, v20, 8, 8
        0xd548001d, 0x02211115, // v_bfe_u32 v29, v21, 8, 8
        0x1638251c,             // v_mul_u32_u24 v28, v28, v18
        0xd543001c, 0x04721d1d, // v_mad_u32_u24 v28, v29, v14, v28  ; arriba
        0xd548001d, 0x02211116, // v_bfe_u32 v29, v22, 8, 8
        0xd548001e, 0x02211117, // v_bfe_u32 v30, v23, 8, 8
        0x163a251d,             // v_mul_u32_u24 v29, v29, v18
        0xd543001d, 0x04761d1e, // v_mad_u32_u24 v29, v30, v14, v29  ; abajo
        0x1638271c,             // v_mul_u32_u24 v28, v28, v19
        0xd543001c, 0x04721f1d, // v_mad_u32_u24 v28, v29, v15, v28
        0x4a3838ff, 0x00008000, // v_add_nc_u32 v28, 0x8000, v28
        0x2c183890,             // v_lshrrev_b32 v12, 16, v28
        // Coeficientes Q16 según la matriz y el rango.
        // matriz:
        0xbf0d9b0f,             // s_bitcmp1_b32 s15, 27
        0xbf85001a,             // s_cbranch_scc1 completo
        0xbf0d9a0f,             // s_bitcmp1_b32 s15, 26
        0xbf85000c,             // s_cbranch_scc1 m709l
        0xbe990390,             // s_mov_b32 s25, 16
        0xbe9a03ff, 0x00012a15, // s_mov_b32 s26, 76309
        0xbe9b03ff, 0x00019895, // s_mov_b32 s27, 104597
        0xbe9c03ff, 0x0000644b, // s_mov_b32 s28, 25675
        0xbe9d03ff, 0x0000d01f, // s_mov_b32 s29, 53279
        0xbe9e03ff, 0x00020469, // s_mov_b32 s30, 132201
        0xbf820026,             // s_branch profundidad
        // m709l:
        0xbe990390,             // s_mov_b32 s25, 16
        0xbe9a03ff, 0x00012a15, // s_mov_b32 s26, 76309
        0xbe9b03ff, 0x0001caf1, // s_mov_b32 s27, 117489
        0xbe9c03ff, 0x00003697, // s_mov_b32 s28, 13975
        0xbe9d03ff, 0x0000886d, // s_mov_b32 s29, 34925
        0xbe9e03ff, 0x00021cc6, // s_mov_b32 s30, 138438
        0xbf82001a,             // s_branch profundidad
        // completo:
        0xbf0d9a0f,             // s_bitcmp1_b32 s15, 26
        0xbf85000c,             // s_cbranch_scc1 m709c
        0xbe990380,             // s_mov_b32 s25, 0
        0xbe9a03ff, 0x00010000, // s_mov_b32 s26, 65536
        0xbe9b03ff, 0x000166e9, // s_mov_b32 s27, 91881
        0xbe9c03ff, 0x00005819, // s_mov_b32 s28, 22553
        0xbe9d03ff, 0x0000b6d2, // s_mov_b32 s29, 46802
        0xbe9e03ff, 0x0001c5a2, // s_mov_b32 s30, 116130
        0xbf82000c,             // s_branch profundidad
        // m709c:
        0xbe990380,             // s_mov_b32 s25, 0
        0xbe9a03ff, 0x00010000, // s_mov_b32 s26, 65536
        0xbe9b03ff, 0x00019326, // s_mov_b32 s27, 103206
        0xbe9c03ff, 0x00002ff4, // s_mov_b32 s28, 12276
        0xbe9d03ff, 0x000077d7, // s_mov_b32 s29, 30679
        0xbe9e03ff, 0x0001db09, // s_mov_b32 s30, 121609
        0xbf820000,             // s_branch profundidad
        // profundidad:
        0xb01f0010,             // s_movk_i32 s31, 16  ; desplazamiento final
        0xbea003ff, 0x00008000, // s_mov_b32 s32, 32768  ; redondeo
        0xb02100ff,             // s_movk_i32 s33, 255  ; máximo
        0xbf0d9c0f,             // s_bitcmp1_b32 s15, 28
        0xbf840004,             // s_cbranch_scc0 convertir
        0xb01f000e,             // s_movk_i32 s31, 14
        0xbea003ff, 0x00002000, // s_mov_b32 s32, 8192
        0xb02103ff,             // s_movk_i32 s33, 1023
        // convertir:
        0x4e1a1419,             // v_subrev_nc_u32 v13, s25, v10  ; c = Y - base
        0x4e1c16ff, 0x00000080, // v_subrev_nc_u32 v14, 128, v11  ; d = U - 128
        0x4e1e18ff, 0x00000080, // v_subrev_nc_u32 v15, 128, v12  ; e = V - 128
        0x12201a1a,             // v_mul_i32_i24 v16, s26, v13
        0x4a202020,             // v_add_nc_u32 v16, s32, v16
        0xd5420011, 0x0440370f, // v_mad_i32_i24 v17, v15, s27, v16  ; R
        0x12241c1c,             // v_mul_i32_i24 v18, s28, v14
        0xd5420012, 0x04483b0f, // v_mad_i32_i24 v18, v15, s29, v18
        0x4c242510,             // v_sub_nc_u32 v18, v16, v18  ; G
        0xd5420013, 0x04403d0e, // v_mad_i32_i24 v19, v14, s30, v16  ; B
        0x3022221f,             // v_ashrrev_i32 v17, s31, v17
        0x24222280,             // v_max_i32 v17, 0, v17
        0x22222221,             // v_min_i32 v17, s33, v17
        0x3024241f,             // v_ashrrev_i32 v18, s31, v18
        0x24242480,             // v_max_i32 v18, 0, v18
        0x22242421,             // v_min_i32 v18, s33, v18
        0x3026261f,             // v_ashrrev_i32 v19, s31, v19
        0x24262680,             // v_max_i32 v19, 0, v19
        0x22262621,             // v_min_i32 v19, s33, v19
        0xbf0d9c0f,             // s_bitcmp1_b32 s15, 28
        0xbf840006,             // s_cbranch_scc0 opaco8
        0xd76f0024, 0x044d1512, // v_lshl_or_b32 v36, v18, 10, v19
        0xd76f0024, 0x04912911, // v_lshl_or_b32 v36, v17, 20, v36
        0x384848f5,             // v_or_b32 v36, 0xc0000000, v36
        0xbf820006,             // s_branch guardar
        // opaco8:
        0xd76f0024, 0x044d1112, // v_lshl_or_b32 v36, v18, 8, v19
        0xd76f0024, 0x04912111, // v_lshl_or_b32 v36, v17, 16, v36
        0x384848ff, 0xff000000, // v_or_b32 v36, 0xff000000, v36
        // guardar:
        0xd5690009, 0x02002b01, // v_mul_lo_u32 v9, v1, s21
        0xd7460009, 0x04250500, // v_lshl_add_u32 v9, v0, 2, v9
        0xe0701000, 0x80012409, // buffer_store_dword v36, v9, s[4:7], 0 offen
        // fin:
        0xbf810000,             // s_endpgm
    ],
};
