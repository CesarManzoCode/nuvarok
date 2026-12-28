//! Programas del dibujo en RDNA, ya ensamblados: los propios (vértices, color,
//! textura y textura con alfa) y los dos de las pruebas. Cada uno lleva sus
//! instrucciones al lado. Los de vértices son de geometría nueva (NGG) en
//! ondas de 32; los de píxeles y de cómputo, en ondas de 64.
//!
//! Los de vértices leen posición, color y coordenadas por índice (40 bytes por
//! vértice), multiplican por la matriz de la tabla y entregan color en el
//! atributo 0 y coordenadas en el 1. Desde RDNA 3 los atributos van al anillo
//! de atributos, cuyo descriptor está en 0x10 de la tabla.

use crate::motor::perfil::Gen;

/// Un programa ensamblado y los registros vectoriales que usa.
#[derive(Debug)]
pub struct Ensamblado {
    pub codigo: &'static [u32],
    pub vectoriales: u32,
}

/// Los programas de una generación.
#[derive(Debug)]
pub struct Programas {
    pub vertices: Ensamblado,
    pub color: Ensamblado,
    pub textura: Ensamblado,
    pub textura_alfa: Ensamblado,
    /// Píxeles: color fijo leído en 0x100 de la tabla. Para las pruebas.
    pub constante: Ensamblado,
    /// Cómputo: escribe `hilo + s4` en el búfer de `s[0:3]`. Para las pruebas.
    pub cuenta: Ensamblado,
}

#[rustfmt::skip]
static VERTICES_G10: [u32; 65] = [
    0x9380ff03, 0x00040018, // s_bfe_u32 s0, s3, 0x40018
    0xbf850007, // s_cbranch_scc1 7
    0x90008a02, // s_lshr_b32 s0, s2, 10
    0x9381ff02, 0x0009000c, // s_bfe_u32 s1, s2, 0x9000c
    0x8700ff00, 0x001ff000, // s_and_b32 s0, s0, 0x1ff000
    0x887c0100, // s_or_b32 m0, s0, s1
    0xbf900009, // s_sendmsg sendmsg(MSG_GS_ALLOC_REQ)
    0xd7650001, 0x020100c1, // v_mbcnt_lo_u32_b32 v1, -1, 0
    0x9380ff03, 0x00080008, // s_bfe_u32 s0, s3, 0x80008
    0x7d880200, // v_cmp_gt_u32_e32 vcc_lo, s0, v1
    0xbe803c6a, // s_and_saveexec_b32 s0, vcc_lo
    0xbf880002, // s_cbranch_execz 2
    0xf8000941, 0x00000000, // exp prim, v0, off, off, off done
    0xbf8cff0f, // s_waitcnt expcnt(0)
    0x887e007e, // s_or_b32 exec_lo, exec_lo, s0
    0x8700ff03, 0x000000ff, // s_and_b32 s0, s3, 0xff
    0x7d880200, // v_cmp_gt_u32_e32 vcc_lo, s0, v1
    0xbe803c6a, // s_and_saveexec_b32 s0, vcc_lo
    0xbf880026, // s_cbranch_execz 38
    0xbfa10001, // s_clause 0x1
    0xf4080004, 0xfa000000, // s_load_dwordx4 s[0:3], s[8:9], null
    0xf4100304, 0xfa000080, // s_load_dwordx16 s[12:27], s[8:9], 0x80
    0xbf8cc07f, // s_waitcnt lgkmcnt(0)
    0xbfa10002, // s_clause 0x2
    0xe0382000, 0x80000005, // buffer_load_dwordx4 v[0:3], v5, s[0:3], 0 idxen
    0xe0382010, 0x80000605, // buffer_load_dwordx4 v[6:9], v5, s[0:3], 0 idxen offset:16
    0xe0342020, 0x80000a05, // buffer_load_dwordx2 v[10:11], v5, s[0:3], 0 idxen offset:32
    0xbf8c3f72, // s_waitcnt vmcnt(2)
    0x10080210, // v_mul_f32_e32 v4, s16, v1
    0x100a0211, // v_mul_f32_e32 v5, s17, v1
    0x10180212, // v_mul_f32_e32 v12, s18, v1
    0x10020213, // v_mul_f32_e32 v1, s19, v1
    0x5608000c, // v_fmac_f32_e32 v4, s12, v0
    0x560a000d, // v_fmac_f32_e32 v5, s13, v0
    0x5618000e, // v_fmac_f32_e32 v12, s14, v0
    0x5602000f, // v_fmac_f32_e32 v1, s15, v0
    0x56080414, // v_fmac_f32_e32 v4, s20, v2
    0x560a0415, // v_fmac_f32_e32 v5, s21, v2
    0x56180416, // v_fmac_f32_e32 v12, s22, v2
    0x56020417, // v_fmac_f32_e32 v1, s23, v2
    0x56080618, // v_fmac_f32_e32 v4, s24, v3
    0x560a0619, // v_fmac_f32_e32 v5, s25, v3
    0x5618061a, // v_fmac_f32_e32 v12, s26, v3
    0x5602061b, // v_fmac_f32_e32 v1, s27, v3
    0xf80008cf, 0x010c0504, // exp pos0, v4, v5, v12, v1 done
    0xbf8c3f71, // s_waitcnt vmcnt(1)
    0xf800020f, 0x09080706, // exp param0, v6, v7, v8, v9
    0xbf8c3f70, // s_waitcnt vmcnt(0)
    0xf8000213, 0x00000b0a, // exp param1, v10, v11, off, off
    0xbf810000, // s_endpgm
];

#[rustfmt::skip]
static COLOR_G10: [u32; 23] = [
    0xbefc0302, // s_mov_b32 m0, s2
    0xf4080000, 0xfa0000c0, // s_load_dwordx4 s[0:3], s[0:1], 0xc0
    0xc8080000, // v_interp_p1_f32_e32 v2, v0, attr0.x
    0xc80c0200, // v_interp_p1_f32_e32 v3, v0, attr0.z
    0xc8100100, // v_interp_p1_f32_e32 v4, v0, attr0.y
    0xc8000300, // v_interp_p1_f32_e32 v0, v0, attr0.w
    0xc8090001, // v_interp_p2_f32_e32 v2, v1, attr0.x
    0xc80d0201, // v_interp_p2_f32_e32 v3, v1, attr0.z
    0xc8110101, // v_interp_p2_f32_e32 v4, v1, attr0.y
    0xc8010301, // v_interp_p2_f32_e32 v0, v1, attr0.w
    0xbf8cc07f, // s_waitcnt lgkmcnt(0)
    0xcc210001, 0x02020400, // v_fma_mixlo_f16 v1, s0, v2, 0
    0xcc210002, 0x02020602, // v_fma_mixlo_f16 v2, s2, v3, 0
    0xcc220001, 0x02020801, // v_fma_mixhi_f16 v1, s1, v4, 0
    0xcc220002, 0x02020003, // v_fma_mixhi_f16 v2, s3, v0, 0
    0xf8001c0f, 0x00000201, // exp mrt0, v1, v1, v2, v2 done compr vm
    0xbf810000, // s_endpgm
];

#[rustfmt::skip]
static TEXTURA_G10: [u32; 38] = [
    0xbfa10001, // s_clause 0x1
    0xf4080300, 0xfa000020, // s_load_dwordx4 s[12:15], s[0:1], 0x20
    0xf40c0100, 0xfa000040, // s_load_dwordx8 s[4:11], s[0:1], 0x40
    0xbefc0302, // s_mov_b32 m0, s2
    0xf4080000, 0xfa0000c0, // s_load_dwordx4 s[0:3], s[0:1], 0xc0
    0xc8080400, // v_interp_p1_f32_e32 v2, v0, attr1.x
    0xc80c0500, // v_interp_p1_f32_e32 v3, v0, attr1.y
    0xc8140000, // v_interp_p1_f32_e32 v5, v0, attr0.x
    0xc8180200, // v_interp_p1_f32_e32 v6, v0, attr0.z
    0xc81c0100, // v_interp_p1_f32_e32 v7, v0, attr0.y
    0xc8090401, // v_interp_p2_f32_e32 v2, v1, attr1.x
    0xc80d0501, // v_interp_p2_f32_e32 v3, v1, attr1.y
    0xc8150001, // v_interp_p2_f32_e32 v5, v1, attr0.x
    0xc8190201, // v_interp_p2_f32_e32 v6, v1, attr0.z
    0xc8000300, // v_interp_p1_f32_e32 v0, v0, attr0.w
    0xc81d0101, // v_interp_p2_f32_e32 v7, v1, attr0.y
    0xc8010301, // v_interp_p2_f32_e32 v0, v1, attr0.w
    0xbf8cc07f, // s_waitcnt lgkmcnt(0)
    0xf09c0708, 0x00610202, // image_sample_lz v[2:4], v[2:3], s[4:11], s[12:15] dmask:0x7 dim:SQ_RSRC_IMG_2D
    0x100a0a00, // v_mul_f32_e32 v5, s0, v5
    0x100c0c02, // v_mul_f32_e32 v6, s2, v6
    0x10020e01, // v_mul_f32_e32 v1, s1, v7
    0xbf8c3f70, // s_waitcnt vmcnt(0)
    0xcc210002, 0x02020b02, // v_fma_mixlo_f16 v2, v2, v5, 0
    0xcc210004, 0x02020d04, // v_fma_mixlo_f16 v4, v4, v6, 0
    0xcc220002, 0x02020303, // v_fma_mixhi_f16 v2, v3, v1, 0
    0xcc220004, 0x02020003, // v_fma_mixhi_f16 v4, s3, v0, 0
    0xf8001c0f, 0x00000402, // exp mrt0, v2, v2, v4, v4 done compr vm
    0xbf810000, // s_endpgm
];

#[rustfmt::skip]
static ALFA_G10: [u32; 39] = [
    0xbfa10001, // s_clause 0x1
    0xf4080300, 0xfa000020, // s_load_dwordx4 s[12:15], s[0:1], 0x20
    0xf40c0100, 0xfa000040, // s_load_dwordx8 s[4:11], s[0:1], 0x40
    0xbefc0302, // s_mov_b32 m0, s2
    0xf4080000, 0xfa0000c0, // s_load_dwordx4 s[0:3], s[0:1], 0xc0
    0xc8080400, // v_interp_p1_f32_e32 v2, v0, attr1.x
    0xc80c0500, // v_interp_p1_f32_e32 v3, v0, attr1.y
    0xc8180000, // v_interp_p1_f32_e32 v6, v0, attr0.x
    0xc81c0200, // v_interp_p1_f32_e32 v7, v0, attr0.z
    0xc8200100, // v_interp_p1_f32_e32 v8, v0, attr0.y
    0xc8090401, // v_interp_p2_f32_e32 v2, v1, attr1.x
    0xc80d0501, // v_interp_p2_f32_e32 v3, v1, attr1.y
    0xc8000300, // v_interp_p1_f32_e32 v0, v0, attr0.w
    0xc8190001, // v_interp_p2_f32_e32 v6, v1, attr0.x
    0xc81d0201, // v_interp_p2_f32_e32 v7, v1, attr0.z
    0xc8210101, // v_interp_p2_f32_e32 v8, v1, attr0.y
    0xc8010301, // v_interp_p2_f32_e32 v0, v1, attr0.w
    0xbf8cc07f, // s_waitcnt lgkmcnt(0)
    0xf09c0f08, 0x00610202, // image_sample_lz v[2:5], v[2:3], s[4:11], s[12:15] dmask:0xf dim:SQ_RSRC_IMG_2D
    0x10020c00, // v_mul_f32_e32 v1, s0, v6
    0x100c0e02, // v_mul_f32_e32 v6, s2, v7
    0x100e1001, // v_mul_f32_e32 v7, s1, v8
    0x10000003, // v_mul_f32_e32 v0, s3, v0
    0xbf8c3f70, // s_waitcnt vmcnt(0)
    0xcc210001, 0x02020302, // v_fma_mixlo_f16 v1, v2, v1, 0
    0xcc210002, 0x02020d04, // v_fma_mixlo_f16 v2, v4, v6, 0
    0xcc220001, 0x02020f03, // v_fma_mixhi_f16 v1, v3, v7, 0
    0xcc220002, 0x02020105, // v_fma_mixhi_f16 v2, v5, v0, 0
    0xf8001c0f, 0x00000201, // exp mrt0, v1, v1, v2, v2 done compr vm
    0xbf810000, // s_endpgm
];

#[rustfmt::skip]
static CONSTANTE_G10: [u32; 14] = [
    0xf4080000, 0xfa000100, // s_load_dwordx4 s[0:3], s[0:1], 0x100
    0xbf8cc07f, // s_waitcnt lgkmcnt(0)
    0x7e001400, // v_cvt_f16_f32_e32 v0, s0
    0x7e021401, // v_cvt_f16_f32_e32 v1, s1
    0x7e041402, // v_cvt_f16_f32_e32 v2, s2
    0x7e061403, // v_cvt_f16_f32_e32 v3, s3
    0xd7110000, 0x02020300, // v_pack_b32_f16 v0, v0, v1
    0xd7110001, 0x02020702, // v_pack_b32_f16 v1, v2, v3
    0xf8001c0f, 0x00000100, // exp mrt0, v0, v0, v1, v1 done compr vm
    0xbf810000, // s_endpgm
];

#[rustfmt::skip]
static CUENTA_G10: [u32; 6] = [
    0x360000ff, 0x000003ff, // v_and_b32_e32 v0, 0x3ff, v0
    0x4a020004, // v_add_nc_u32_e32 v1, s4, v0
    0xe0702000, 0x80000100, // buffer_store_dword v1, v0, s[0:3], 0 idxen
    0xbf810000, // s_endpgm
];

#[rustfmt::skip]
static VERTICES_G103: [u32; 64] = [
    0x9380ff03, 0x00040018, // s_bfe_u32 s0, s3, 0x40018
    0xbf850007, // s_cbranch_scc1 7
    0x90008a02, // s_lshr_b32 s0, s2, 10
    0x9381ff02, 0x0009000c, // s_bfe_u32 s1, s2, 0x9000c
    0x8700ff00, 0x001ff000, // s_and_b32 s0, s0, 0x1ff000
    0x887c0100, // s_or_b32 m0, s0, s1
    0xbf900009, // s_sendmsg sendmsg(MSG_GS_ALLOC_REQ)
    0xd7650001, 0x020100c1, // v_mbcnt_lo_u32_b32 v1, -1, 0
    0x9380ff03, 0x00080008, // s_bfe_u32 s0, s3, 0x80008
    0x7d880200, // v_cmp_gt_u32_e32 vcc_lo, s0, v1
    0xbe803c6a, // s_and_saveexec_b32 s0, vcc_lo
    0xbf880002, // s_cbranch_execz 2
    0xf8000941, 0x00000000, // exp prim, v0, off, off, off done
    0xbf8cff0f, // s_waitcnt expcnt(0)
    0x887e007e, // s_or_b32 exec_lo, exec_lo, s0
    0x8700ff03, 0x000000ff, // s_and_b32 s0, s3, 0xff
    0x7d880200, // v_cmp_gt_u32_e32 vcc_lo, s0, v1
    0xbe803c6a, // s_and_saveexec_b32 s0, vcc_lo
    0xbf880025, // s_cbranch_execz 37
    0xf4080004, 0xfa000000, // s_load_dwordx4 s[0:3], s[8:9], null
    0xbf8cc07f, // s_waitcnt lgkmcnt(0)
    0xbfa10002, // s_clause 0x2
    0xe0382000, 0x80000005, // buffer_load_dwordx4 v[0:3], v5, s[0:3], 0 idxen
    0xe0382010, 0x80000605, // buffer_load_dwordx4 v[6:9], v5, s[0:3], 0 idxen offset:16
    0xe0342020, 0x80000405, // buffer_load_dwordx2 v[4:5], v5, s[0:3], 0 idxen offset:32
    0xf4100004, 0xfa000080, // s_load_dwordx16 s[0:15], s[8:9], 0x80
    0xbf8c0072, // s_waitcnt vmcnt(2) lgkmcnt(0)
    0x10140204, // v_mul_f32_e32 v10, s4, v1
    0x10160205, // v_mul_f32_e32 v11, s5, v1
    0x10180206, // v_mul_f32_e32 v12, s6, v1
    0x10020207, // v_mul_f32_e32 v1, s7, v1
    0x56140000, // v_fmac_f32_e32 v10, s0, v0
    0x56160001, // v_fmac_f32_e32 v11, s1, v0
    0x56180002, // v_fmac_f32_e32 v12, s2, v0
    0x56020003, // v_fmac_f32_e32 v1, s3, v0
    0x56140408, // v_fmac_f32_e32 v10, s8, v2
    0x56160409, // v_fmac_f32_e32 v11, s9, v2
    0x5618040a, // v_fmac_f32_e32 v12, s10, v2
    0x5602040b, // v_fmac_f32_e32 v1, s11, v2
    0x5614060c, // v_fmac_f32_e32 v10, s12, v3
    0x5616060d, // v_fmac_f32_e32 v11, s13, v3
    0x5618060e, // v_fmac_f32_e32 v12, s14, v3
    0x5602060f, // v_fmac_f32_e32 v1, s15, v3
    0xf80008cf, 0x010c0b0a, // exp pos0, v10, v11, v12, v1 done
    0xbf8c3f71, // s_waitcnt vmcnt(1)
    0xf800020f, 0x09080706, // exp param0, v6, v7, v8, v9
    0xbf8c3f70, // s_waitcnt vmcnt(0)
    0xf8000213, 0x00000504, // exp param1, v4, v5, off, off
    0xbf810000, // s_endpgm
];

#[rustfmt::skip]
static VERTICES_G11: [u32; 89] = [
    0xbfb50002, // s_setprio 2
    0xd71f0004, 0x020100c1, // v_mbcnt_lo_u32_b32 v4, -1, 0
    0x9300ff03, 0x00080008, // s_bfe_u32 s0, s3, 0x80008
    0xbf870481, // s_delay_alu instid0(VALU_DEP_1) | instid1(SALU_CYCLE_1)
    0x7c980800, // v_cmp_gt_u32_e32 vcc_lo, s0, v4
    0xbe80206a, // s_and_saveexec_b32 s0, vcc_lo
    0xbfa50007, // s_cbranch_execz 7
    0xf8000941, 0x00000000, // exp prim, v0, off, off, off done
    0xbfb50000, // s_setprio 0
    0xbd7c0000, // s_waitcnt_expcnt null, 0x0
    0xbf800000, // s_nop 0
    0xbf800000, // s_nop 0
    0xbfb50002, // s_setprio 2
    0xbf89fff0, // s_waitcnt expcnt(0)
    0x8c7e007e, // s_or_b32 exec_lo, exec_lo, s0
    0x8b00ff03, 0x000000ff, // s_and_b32 s0, s3, 0xff
    0xbf870499, // s_delay_alu instid0(SALU_CYCLE_1) | instskip(NEXT) | instid1(SALU_CYCLE_1)
    0x81018700, // s_add_i32 s1, s0, 7
    0x8b01ff01, 0x000001f8, // s_and_b32 s1, s1, 0x1f8
    0xbf870009, // s_delay_alu instid0(SALU_CYCLE_1)
    0x7c980801, // v_cmp_gt_u32_e32 vcc_lo, s1, v4
    0xbe81206a, // s_and_saveexec_b32 s1, vcc_lo
    0xbfa5003c, // s_cbranch_execz 60
    0xf40c0304, 0xf8000000, // s_load_b256 s[12:19], s[8:9], null
    0x7e180280, // v_mov_b32_e32 v12, 0
    0x85019303, // s_lshr_b32 s1, s3, 19
    0x7c980800, // v_cmp_gt_u32_e32 vcc_lo, s0, v4
    0x84028905, // s_lshl_b32 s2, s5, 9
    0xbf89fc07, // s_waitcnt lgkmcnt(0)
    0xbf850002, // s_clause 0x2
    0xe05c0010, 0x80830605, // buffer_load_b128 v[6:9], v5, s[12:15], 0 idxen offset:16
    0xe0540020, 0x80830a05, // buffer_load_b64 v[10:11], v5, s[12:15], 0 idxen offset:32
    0xe05c0000, 0x80830005, // buffer_load_b128 v[0:3], v5, s[12:15], 0 idxen
    0xd6570005, 0x041002ff, 0x000001e0, // v_and_or_b32 v5, 0x1e0, s1, v4
    0x7e1a030c, // v_mov_b32_e32 v13, v12
    0x8b00ff02, 0x00fffe00, // s_and_b32 s0, s2, 0xfffe00
    0xbf890bf7, // s_waitcnt vmcnt(2)
    0xe0740000, 0x00840605, // buffer_store_b128 v[6:9], v5, s[16:19], s0 idxen
    0xbf8907f7, // s_waitcnt vmcnt(1)
    0xe0740010, 0x00840a05, // buffer_store_b128 v[10:13], v5, s[16:19], s0 idxen offset:16
    0xbc7c0000, // s_waitcnt_vscnt null, 0x0
    0x8b7e6a7e, // s_and_b32 exec_lo, exec_lo, vcc_lo
    0xbfa5001f, // s_cbranch_execz 31
    0xf4100004, 0xf8000080, // s_load_b512 s[0:15], s[8:9], 0x80
    0xbf890007, // s_waitcnt vmcnt(0) lgkmcnt(0)
    0x100a0205, // v_mul_f32_e32 v5, s5, v1
    0x10080204, // v_mul_f32_e32 v4, s4, v1
    0x100c0206, // v_mul_f32_e32 v6, s6, v1
    0x10020207, // v_mul_f32_e32 v1, s7, v1
    0xbf870214, // s_delay_alu instid0(VALU_DEP_4) | instskip(NEXT) | instid1(VALU_DEP_4)
    0x560a0001, // v_fmac_f32_e32 v5, s1, v0
    0x56080000, // v_fmac_f32_e32 v4, s0, v0
    0xbf870193, // s_delay_alu instid0(VALU_DEP_3) | instskip(NEXT) | instid1(VALU_DEP_3)
    0x56020003, // v_fmac_f32_e32 v1, s3, v0
    0xc8000002, 0x06040409, // v_dual_fmac_f32 v6, s2, v0 :: v_dual_fmac_f32 v5, s9, v2
    0xbf870193, // s_delay_alu instid0(VALU_DEP_3) | instskip(NEXT) | instid1(VALU_DEP_3)
    0x56080408, // v_fmac_f32_e32 v4, s8, v2
    0x5602040b, // v_fmac_f32_e32 v1, s11, v2
    0xbf870193, // s_delay_alu instid0(VALU_DEP_3) | instskip(NEXT) | instid1(VALU_DEP_3)
    0xc800040a, 0x0604060d, // v_dual_fmac_f32 v6, s10, v2 :: v_dual_fmac_f32 v5, s13, v3
    0x5608060c, // v_fmac_f32_e32 v4, s12, v3
    0xbf870193, // s_delay_alu instid0(VALU_DEP_3) | instskip(NEXT) | instid1(VALU_DEP_3)
    0x5602060f, // v_fmac_f32_e32 v1, s15, v3
    0x560c060e, // v_fmac_f32_e32 v6, s14, v3
    0xf80008cf, 0x01060504, // exp pos0, v4, v5, v6, v1 done
    0xbfb50000, // s_setprio 0
    0xbd7c0000, // s_waitcnt_expcnt null, 0x0
    0xbf800000, // s_nop 0
    0xbf800000, // s_nop 0
    0xbfb50002, // s_setprio 2
    0xbfb00000, // s_endpgm
];

#[rustfmt::skip]
static COLOR_G11: [u32; 44] = [
    0xbfb50002, // s_setprio 2
    0xbefd0002, // s_mov_b32 m0, s2
    0xf4080000, 0xf80000c0, // s_load_b128 s[0:3], s[0:1], 0xc0
    0xbe84017e, // s_mov_b64 s[4:5], exec
    0xbefe1d7e, // s_wqm_b64 exec, exec
    0xce0f0002, // lds_param_load v2, attr0.x wait_vdst:15
    0xce0f0103, // lds_param_load v3, attr0.y wait_vdst:15
    0xce0f0204, // lds_param_load v4, attr0.z wait_vdst:15
    0xce0f0305, // lds_param_load v5, attr0.w wait_vdst:15
    0xbefe0104, // s_mov_b64 exec, s[4:5]
    0xcd000306, 0x040a0102, // v_interp_p10_f32 v6, v2, v0, v2 wait_exp:3
    0xcd000207, 0x040e0103, // v_interp_p10_f32 v7, v3, v0, v3 wait_exp:2
    0xcd000108, 0x04120104, // v_interp_p10_f32 v8, v4, v0, v4 wait_exp:1
    0xcd000000, 0x04160105, // v_interp_p10_f32 v0, v5, v0, v5 wait_exp:0
    0xbf870214, // s_delay_alu instid0(VALU_DEP_4) | instskip(NEXT) | instid1(VALU_DEP_4)
    0xcd010706, 0x041a0302, // v_interp_p2_f32 v6, v2, v1, v6 wait_exp:7
    0xcd010707, 0x041e0303, // v_interp_p2_f32 v7, v3, v1, v7 wait_exp:7
    0xbf870214, // s_delay_alu instid0(VALU_DEP_4) | instskip(NEXT) | instid1(VALU_DEP_4)
    0xcd010708, 0x04220304, // v_interp_p2_f32 v8, v4, v1, v8 wait_exp:7
    0xcd010700, 0x04020305, // v_interp_p2_f32 v0, v5, v1, v0 wait_exp:7
    0xbf89fc07, // s_waitcnt lgkmcnt(0)
    0xcc210001, 0x02020c00, // v_fma_mixlo_f16 v1, s0, v6, 0
    0xcc220001, 0x02020e01, // v_fma_mixhi_f16 v1, s1, v7, 0
    0xcc210006, 0x02021002, // v_fma_mixlo_f16 v6, s2, v8, 0
    0xcc220006, 0x02020003, // v_fma_mixhi_f16 v6, s3, v0, 0
    0xf8000803, 0x00000601, // exp mrt0, v1, v6, off, off done
    0xbfb50000, // s_setprio 0
    0xbf800000, // s_nop 0
    0xbf800000, // s_nop 0
    0xbfb00000, // s_endpgm
];

#[rustfmt::skip]
static TEXTURA_G11: [u32; 63] = [
    0xbfb50002, // s_setprio 2
    0xf4080200, 0xf80000c0, // s_load_b128 s[8:11], s[0:1], 0xc0
    0xbefd0002, // s_mov_b32 m0, s2
    0xbe82017e, // s_mov_b64 s[2:3], exec
    0xbefe1d7e, // s_wqm_b64 exec, exec
    0xce0f0002, // lds_param_load v2, attr0.x wait_vdst:15
    0xce0f0103, // lds_param_load v3, attr0.y wait_vdst:15
    0xce0f0204, // lds_param_load v4, attr0.z wait_vdst:15
    0xce0f0305, // lds_param_load v5, attr0.w wait_vdst:15
    0xce0f0406, // lds_param_load v6, attr1.x wait_vdst:15
    0xce0f0507, // lds_param_load v7, attr1.y wait_vdst:15
    0xbefe0102, // s_mov_b64 exec, s[2:3]
    0xbf850001, // s_clause 0x1
    0xf4080300, 0xf8000020, // s_load_b128 s[12:15], s[0:1], 0x20
    0xf40c0000, 0xf8000040, // s_load_b256 s[0:7], s[0:1], 0x40
    0xcd000108, 0x041a0106, // v_interp_p10_f32 v8, v6, v0, v6 wait_exp:1
    0xcd000009, 0x041e0107, // v_interp_p10_f32 v9, v7, v0, v7 wait_exp:0
    0xcd00070b, 0x040a0102, // v_interp_p10_f32 v11, v2, v0, v2 wait_exp:7
    0xcd00070c, 0x040e0103, // v_interp_p10_f32 v12, v3, v0, v3 wait_exp:7
    0xcd00070d, 0x04120104, // v_interp_p10_f32 v13, v4, v0, v4 wait_exp:7
    0xcd010708, 0x04220306, // v_interp_p2_f32 v8, v6, v1, v8 wait_exp:7
    0xcd010709, 0x04260307, // v_interp_p2_f32 v9, v7, v1, v9 wait_exp:7
    0xcd01070b, 0x042e0302, // v_interp_p2_f32 v11, v2, v1, v11 wait_exp:7
    0xcd01070c, 0x04320303, // v_interp_p2_f32 v12, v3, v1, v12 wait_exp:7
    0xcd01070d, 0x04360304, // v_interp_p2_f32 v13, v4, v1, v13 wait_exp:7
    0xcd000700, 0x04160105, // v_interp_p10_f32 v0, v5, v0, v5 wait_exp:7
    0xbf89fc07, // s_waitcnt lgkmcnt(0)
    0x10161608, // v_mul_f32_e32 v11, s8, v11
    0x10181809, // v_mul_f32_e32 v12, s9, v12
    0x101a1a0a, // v_mul_f32_e32 v13, s10, v13
    0xcd010700, 0x04020305, // v_interp_p2_f32 v0, v5, v1, v0 wait_exp:7
    0xf07c0704, 0x0c000808, // image_sample_lz v[8:10], v[8:9], s[0:7], s[12:15] dmask:0x7 dim:SQ_RSRC_IMG_2D
    0xbf8903f7, // s_waitcnt vmcnt(0)
    0xcc210001, 0x02021708, // v_fma_mixlo_f16 v1, v8, v11, 0
    0xcc220001, 0x02021909, // v_fma_mixhi_f16 v1, v9, v12, 0
    0xcc210008, 0x02021b0a, // v_fma_mixlo_f16 v8, v10, v13, 0
    0xcc220008, 0x0202000b, // v_fma_mixhi_f16 v8, s11, v0, 0
    0xf8000803, 0x00000801, // exp mrt0, v1, v8, off, off done
    0xbfb50000, // s_setprio 0
    0xbf800000, // s_nop 0
    0xbf800000, // s_nop 0
    0xbfb00000, // s_endpgm
];

#[rustfmt::skip]
static ALFA_G11: [u32; 65] = [
    0xbfb50002, // s_setprio 2
    0xf4080200, 0xf80000c0, // s_load_b128 s[8:11], s[0:1], 0xc0
    0xbefd0002, // s_mov_b32 m0, s2
    0xbe82017e, // s_mov_b64 s[2:3], exec
    0xbefe1d7e, // s_wqm_b64 exec, exec
    0xce0f0002, // lds_param_load v2, attr0.x wait_vdst:15
    0xce0f0103, // lds_param_load v3, attr0.y wait_vdst:15
    0xce0f0204, // lds_param_load v4, attr0.z wait_vdst:15
    0xce0f0305, // lds_param_load v5, attr0.w wait_vdst:15
    0xce0f0406, // lds_param_load v6, attr1.x wait_vdst:15
    0xce0f0507, // lds_param_load v7, attr1.y wait_vdst:15
    0xbefe0102, // s_mov_b64 exec, s[2:3]
    0xbf850001, // s_clause 0x1
    0xf4080300, 0xf8000020, // s_load_b128 s[12:15], s[0:1], 0x20
    0xf40c0000, 0xf8000040, // s_load_b256 s[0:7], s[0:1], 0x40
    0xcd000108, 0x041a0106, // v_interp_p10_f32 v8, v6, v0, v6 wait_exp:1
    0xcd000009, 0x041e0107, // v_interp_p10_f32 v9, v7, v0, v7 wait_exp:0
    0xcd00070c, 0x040a0102, // v_interp_p10_f32 v12, v2, v0, v2 wait_exp:7
    0xcd00070d, 0x040e0103, // v_interp_p10_f32 v13, v3, v0, v3 wait_exp:7
    0xcd00070e, 0x04120104, // v_interp_p10_f32 v14, v4, v0, v4 wait_exp:7
    0xcd010708, 0x04220306, // v_interp_p2_f32 v8, v6, v1, v8 wait_exp:7
    0xcd010709, 0x04260307, // v_interp_p2_f32 v9, v7, v1, v9 wait_exp:7
    0xcd000700, 0x04160105, // v_interp_p10_f32 v0, v5, v0, v5 wait_exp:7
    0xcd01070c, 0x04320302, // v_interp_p2_f32 v12, v2, v1, v12 wait_exp:7
    0xcd01070d, 0x04360303, // v_interp_p2_f32 v13, v3, v1, v13 wait_exp:7
    0xcd01070e, 0x043a0304, // v_interp_p2_f32 v14, v4, v1, v14 wait_exp:7
    0xbf870004, // s_delay_alu instid0(VALU_DEP_4)
    0xcd010700, 0x04020305, // v_interp_p2_f32 v0, v5, v1, v0 wait_exp:7
    0xbf89fc07, // s_waitcnt lgkmcnt(0)
    0x10021808, // v_mul_f32_e32 v1, s8, v12
    0x10181a09, // v_mul_f32_e32 v12, s9, v13
    0x101a1c0a, // v_mul_f32_e32 v13, s10, v14
    0x1000000b, // v_mul_f32_e32 v0, s11, v0
    0xf07c0f04, 0x0c000808, // image_sample_lz v[8:11], v[8:9], s[0:7], s[12:15] dmask:0xf dim:SQ_RSRC_IMG_2D
    0xbf8903f7, // s_waitcnt vmcnt(0)
    0xcc210001, 0x02020308, // v_fma_mixlo_f16 v1, v8, v1, 0
    0xcc220001, 0x02021909, // v_fma_mixhi_f16 v1, v9, v12, 0
    0xcc210008, 0x02021b0a, // v_fma_mixlo_f16 v8, v10, v13, 0
    0xcc220008, 0x0202010b, // v_fma_mixhi_f16 v8, v11, v0, 0
    0xf8000803, 0x00000801, // exp mrt0, v1, v8, off, off done
    0xbfb50000, // s_setprio 0
    0xbf800000, // s_nop 0
    0xbf800000, // s_nop 0
    0xbfb00000, // s_endpgm
];

#[rustfmt::skip]
static CONSTANTE_G11: [u32; 14] = [
    0xbfb50002, // s_setprio 2
    0xf4080000, 0xf8000100, // s_load_b128 s[0:3], s[0:1], 0x100
    0xbf89fc07, // s_waitcnt lgkmcnt(0)
    0x7e001400, // v_cvt_f16_f32_e32 v0.l, s0
    0x7f001401, // v_cvt_f16_f32_e32 v0.h, s1
    0x7e021402, // v_cvt_f16_f32_e32 v1.l, s2
    0x7f021403, // v_cvt_f16_f32_e32 v1.h, s3
    0xf8000803, 0x00000100, // exp mrt0, v0, v1, off, off done
    0xbfb50000, // s_setprio 0
    0xbf800000, // s_nop 0
    0xbf800000, // s_nop 0
    0xbfb00000, // s_endpgm
];

#[rustfmt::skip]
static CUENTA_G11: [u32; 7] = [
    0x360000ff, 0x000003ff, // v_and_b32_e32 v0, 0x3ff, v0
    0xbf870001, // s_delay_alu instid0(VALU_DEP_1)
    0x4a020004, // v_add_nc_u32_e32 v1, s4, v0
    0xe0680000, 0x80800100, // buffer_store_b32 v1, v0, s[0:3], 0 idxen
    0xbfb00000, // s_endpgm
];

#[rustfmt::skip]
static VERTICES_G12: [u32; 85] = [
    0xd71f0004, 0x020100c1, // v_mbcnt_lo_u32_b32 v4, -1, 0
    0x9300ff03, 0x00080008, // s_bfe_u32 s0, s3, 0x80008
    0xbf870481, // s_delay_alu instid0(VALU_DEP_1) | instid1(SALU_CYCLE_1)
    0x7c980800, // v_cmp_gt_u32_e32 vcc_lo, s0, v4
    0xbe80206a, // s_and_saveexec_b32 s0, vcc_lo
    0xbfa50002, // s_cbranch_execz 2
    0xf8000941, 0x00000000, // export prim, v0, off, off, off done
    0xbfc40000, // s_wait_expcnt 0x0
    0xbf88ff9e, // s_wait_alu depctr_sa_sdst(0)
    0x8c7e007e, // s_or_b32 exec_lo, exec_lo, s0
    0x8b00ff03, 0x000000ff, // s_and_b32 s0, s3, 0xff
    0xbf88ff9e, // s_wait_alu depctr_sa_sdst(0)
    0x81018700, // s_add_co_i32 s1, s0, 7
    0xbf88ff9e, // s_wait_alu depctr_sa_sdst(0)
    0x8b01ff01, 0x000001f8, // s_and_b32 s1, s1, 0x1f8
    0xbf88ff9e, // s_wait_alu depctr_sa_sdst(0)
    0x7c980801, // v_cmp_gt_u32_e32 vcc_lo, s1, v4
    0xbe81206a, // s_and_saveexec_b32 s1, vcc_lo
    0xbfa5003c, // s_cbranch_execz 60
    0xf4006304, 0xf8000000, // s_load_b256 s[12:19], s[8:9], 0x0
    0x7e160280, // v_mov_b32_e32 v11, 0
    0x85019303, // s_lshr_b32 s1, s3, 19
    0x7c980800, // v_cmp_gt_u32_e32 vcc_lo, s0, v4
    0xbf88ff9e, // s_wait_alu depctr_sa_sdst(0)
    0xd657000d, 0x041002ff, 0x000001e0, // v_and_or_b32 v13, 0x1e0, s1, v4
    0x84028905, // s_lshl_b32 s2, s5, 9
    0x7e18030b, // v_mov_b32_e32 v12, v11
    0x8b00ff02, 0x00fffe00, // s_and_b32 s0, s2, 0xfffe00
    0xbfc70000, // s_wait_kmcnt 0x0
    0xbf850002, // s_clause 0x2
    0xc405c07c, 0x80801805, 0x00001003, // buffer_load_b128 v[5:8], v3, s[12:15], null idxen offset:16
    0xc405407c, 0x80801809, 0x00002003, // buffer_load_b64 v[9:10], v3, s[12:15], null idxen offset:32
    0xc405c07c, 0x80801800, 0x00000003, // buffer_load_b128 v[0:3], v3, s[12:15], null idxen
    0xbfc00002, // s_wait_loadcnt 0x2
    0xc4074000, 0x80882005, 0x0000000d, // buffer_store_b128 v[5:8], v13, s[16:19], s0 idxen scope:SCOPE_DEV
    0xbfc00001, // s_wait_loadcnt 0x1
    0xc4074000, 0x80882009, 0x0000100d, // buffer_store_b128 v[9:12], v13, s[16:19], s0 idxen offset:16 scope:SCOPE_DEV
    0xbfc10000, // s_wait_storecnt 0x0
    0x8b7e6a7e, // s_and_b32 exec_lo, exec_lo, vcc_lo
    0xbfa50019, // s_cbranch_execz 25
    0xf4008004, 0xf8000080, // s_load_b512 s[0:15], s[8:9], 0x80
    0xbfc00000, // s_wait_loadcnt 0x0
    0xbfc70000, // s_wait_kmcnt 0x0
    0xc8c60204, 0x04040205, // v_dual_mul_f32 v4, s4, v1 :: v_dual_mul_f32 v5, s5, v1
    0xc8c60206, 0x06000207, // v_dual_mul_f32 v6, s6, v1 :: v_dual_mul_f32 v1, s7, v1
    0xbf870112, // s_delay_alu instid0(VALU_DEP_2) | instskip(NEXT) | instid1(VALU_DEP_2)
    0xc8000000, 0x04040001, // v_dual_fmac_f32 v4, s0, v0 :: v_dual_fmac_f32 v5, s1, v0
    0xc8000002, 0x06000003, // v_dual_fmac_f32 v6, s2, v0 :: v_dual_fmac_f32 v1, s3, v0
    0xbf870112, // s_delay_alu instid0(VALU_DEP_2) | instskip(NEXT) | instid1(VALU_DEP_2)
    0xc8000408, 0x04040409, // v_dual_fmac_f32 v4, s8, v2 :: v_dual_fmac_f32 v5, s9, v2
    0xc800040a, 0x0600040b, // v_dual_fmac_f32 v6, s10, v2 :: v_dual_fmac_f32 v1, s11, v2
    0xbf870112, // s_delay_alu instid0(VALU_DEP_2) | instskip(NEXT) | instid1(VALU_DEP_2)
    0xc800060c, 0x0404060d, // v_dual_fmac_f32 v4, s12, v3 :: v_dual_fmac_f32 v5, s13, v3
    0xc800060e, 0x0600060f, // v_dual_fmac_f32 v6, s14, v3 :: v_dual_fmac_f32 v1, s15, v3
    0xf80008cf, 0x01060504, // export pos0, v4, v5, v6, v1 done
    0xbfb00000, // s_endpgm
];

#[rustfmt::skip]
static COLOR_G12: [u32; 40] = [
    0xbefd0002, // s_mov_b32 m0, s2
    0xf4004000, 0xf80000c0, // s_load_b128 s[0:3], s[0:1], 0xc0
    0xbe84017e, // s_mov_b64 s[4:5], exec
    0xbefe1d7e, // s_wqm_b64 exec, exec
    0xce8f0002, // ds_param_load v2, attr0.x wait_va_vdst:15 wait_vm_vsrc:1
    0xce8f0103, // ds_param_load v3, attr0.y wait_va_vdst:15 wait_vm_vsrc:1
    0xce8f0204, // ds_param_load v4, attr0.z wait_va_vdst:15 wait_vm_vsrc:1
    0xce8f0305, // ds_param_load v5, attr0.w wait_va_vdst:15 wait_vm_vsrc:1
    0xbefe0104, // s_mov_b64 exec, s[4:5]
    0xcd000306, 0x040a0102, // v_interp_p10_f32 v6, v2, v0, v2 wait_exp:3
    0xcd000207, 0x040e0103, // v_interp_p10_f32 v7, v3, v0, v3 wait_exp:2
    0xcd000108, 0x04120104, // v_interp_p10_f32 v8, v4, v0, v4 wait_exp:1
    0xcd000000, 0x04160105, // v_interp_p10_f32 v0, v5, v0, v5 wait_exp:0
    0xbf870214, // s_delay_alu instid0(VALU_DEP_4) | instskip(NEXT) | instid1(VALU_DEP_4)
    0xcd010706, 0x041a0302, // v_interp_p2_f32 v6, v2, v1, v6 wait_exp:7
    0xcd010707, 0x041e0303, // v_interp_p2_f32 v7, v3, v1, v7 wait_exp:7
    0xbf870214, // s_delay_alu instid0(VALU_DEP_4) | instskip(NEXT) | instid1(VALU_DEP_4)
    0xcd010708, 0x04220304, // v_interp_p2_f32 v8, v4, v1, v8 wait_exp:7
    0xcd010700, 0x04020305, // v_interp_p2_f32 v0, v5, v1, v0 wait_exp:7
    0xbfc70000, // s_wait_kmcnt 0x0
    0xcc210001, 0x02020c00, // v_fma_mixlo_f16 v1, s0, v6, 0
    0xcc220001, 0x02020e01, // v_fma_mixhi_f16 v1, s1, v7, 0
    0xcc210006, 0x02021002, // v_fma_mixlo_f16 v6, s2, v8, 0
    0xcc220006, 0x02020003, // v_fma_mixhi_f16 v6, s3, v0, 0
    0xf8000803, 0x00000601, // export mrt0, v1, v6, off, off done
    0xbfb00000, // s_endpgm
];

#[rustfmt::skip]
static TEXTURA_G12: [u32; 60] = [
    0xf4004200, 0xf80000c0, // s_load_b128 s[8:11], s[0:1], 0xc0
    0xbefd0002, // s_mov_b32 m0, s2
    0xbe82017e, // s_mov_b64 s[2:3], exec
    0xbefe1d7e, // s_wqm_b64 exec, exec
    0xce8f0002, // ds_param_load v2, attr0.x wait_va_vdst:15 wait_vm_vsrc:1
    0xce8f0103, // ds_param_load v3, attr0.y wait_va_vdst:15 wait_vm_vsrc:1
    0xce8f0204, // ds_param_load v4, attr0.z wait_va_vdst:15 wait_vm_vsrc:1
    0xce8f0305, // ds_param_load v5, attr0.w wait_va_vdst:15 wait_vm_vsrc:1
    0xce8f0406, // ds_param_load v6, attr1.x wait_va_vdst:15 wait_vm_vsrc:1
    0xce8f0507, // ds_param_load v7, attr1.y wait_va_vdst:15 wait_vm_vsrc:1
    0xbefe0102, // s_mov_b64 exec, s[2:3]
    0xbf850001, // s_clause 0x1
    0xf4004300, 0xf8000020, // s_load_b128 s[12:15], s[0:1], 0x20
    0xf4006000, 0xf8000040, // s_load_b256 s[0:7], s[0:1], 0x40
    0xcd000108, 0x041a0106, // v_interp_p10_f32 v8, v6, v0, v6 wait_exp:1
    0xcd000009, 0x041e0107, // v_interp_p10_f32 v9, v7, v0, v7 wait_exp:0
    0xcd00070b, 0x040a0102, // v_interp_p10_f32 v11, v2, v0, v2 wait_exp:7
    0xcd00070c, 0x040e0103, // v_interp_p10_f32 v12, v3, v0, v3 wait_exp:7
    0xcd00070d, 0x04120104, // v_interp_p10_f32 v13, v4, v0, v4 wait_exp:7
    0xcd010708, 0x04220306, // v_interp_p2_f32 v8, v6, v1, v8 wait_exp:7
    0xcd010709, 0x04260307, // v_interp_p2_f32 v9, v7, v1, v9 wait_exp:7
    0xcd01070b, 0x042e0302, // v_interp_p2_f32 v11, v2, v1, v11 wait_exp:7
    0xcd01070c, 0x04320303, // v_interp_p2_f32 v12, v3, v1, v12 wait_exp:7
    0xcd01070d, 0x04360304, // v_interp_p2_f32 v13, v4, v1, v13 wait_exp:7
    0xcd000700, 0x04160105, // v_interp_p10_f32 v0, v5, v0, v5 wait_exp:7
    0xbfc70000, // s_wait_kmcnt 0x0
    0x10161608, // v_mul_f32_e32 v11, s8, v11
    0x10181809, // v_mul_f32_e32 v12, s9, v12
    0x101a1a0a, // v_mul_f32_e32 v13, s10, v13
    0xcd010700, 0x04020305, // v_interp_p2_f32 v0, v5, v1, v0 wait_exp:7
    0xe5c7c001, 0x06000008, 0x00000908, // image_sample_lz v[8:10], [v8, v9], s[0:7], s[12:15] dmask:0x7 dim:SQ_RSRC_IMG_2D
    0xbfc20000, // s_wait_samplecnt 0x0
    0xcc210001, 0x02021708, // v_fma_mixlo_f16 v1, v8, v11, 0
    0xcc220001, 0x02021909, // v_fma_mixhi_f16 v1, v9, v12, 0
    0xcc210008, 0x02021b0a, // v_fma_mixlo_f16 v8, v10, v13, 0
    0xcc220008, 0x0202000b, // v_fma_mixhi_f16 v8, s11, v0, 0
    0xf8000803, 0x00000801, // export mrt0, v1, v8, off, off done
    0xbfb00000, // s_endpgm
];

#[rustfmt::skip]
static ALFA_G12: [u32; 62] = [
    0xf4004200, 0xf80000c0, // s_load_b128 s[8:11], s[0:1], 0xc0
    0xbefd0002, // s_mov_b32 m0, s2
    0xbe82017e, // s_mov_b64 s[2:3], exec
    0xbefe1d7e, // s_wqm_b64 exec, exec
    0xce8f0002, // ds_param_load v2, attr0.x wait_va_vdst:15 wait_vm_vsrc:1
    0xce8f0103, // ds_param_load v3, attr0.y wait_va_vdst:15 wait_vm_vsrc:1
    0xce8f0204, // ds_param_load v4, attr0.z wait_va_vdst:15 wait_vm_vsrc:1
    0xce8f0305, // ds_param_load v5, attr0.w wait_va_vdst:15 wait_vm_vsrc:1
    0xce8f0406, // ds_param_load v6, attr1.x wait_va_vdst:15 wait_vm_vsrc:1
    0xce8f0507, // ds_param_load v7, attr1.y wait_va_vdst:15 wait_vm_vsrc:1
    0xbefe0102, // s_mov_b64 exec, s[2:3]
    0xbf850001, // s_clause 0x1
    0xf4004300, 0xf8000020, // s_load_b128 s[12:15], s[0:1], 0x20
    0xf4006000, 0xf8000040, // s_load_b256 s[0:7], s[0:1], 0x40
    0xcd000108, 0x041a0106, // v_interp_p10_f32 v8, v6, v0, v6 wait_exp:1
    0xcd000009, 0x041e0107, // v_interp_p10_f32 v9, v7, v0, v7 wait_exp:0
    0xcd00070c, 0x040a0102, // v_interp_p10_f32 v12, v2, v0, v2 wait_exp:7
    0xcd00070d, 0x040e0103, // v_interp_p10_f32 v13, v3, v0, v3 wait_exp:7
    0xcd00070e, 0x04120104, // v_interp_p10_f32 v14, v4, v0, v4 wait_exp:7
    0xcd010708, 0x04220306, // v_interp_p2_f32 v8, v6, v1, v8 wait_exp:7
    0xcd010709, 0x04260307, // v_interp_p2_f32 v9, v7, v1, v9 wait_exp:7
    0xcd000700, 0x04160105, // v_interp_p10_f32 v0, v5, v0, v5 wait_exp:7
    0xcd01070c, 0x04320302, // v_interp_p2_f32 v12, v2, v1, v12 wait_exp:7
    0xcd01070d, 0x04360303, // v_interp_p2_f32 v13, v3, v1, v13 wait_exp:7
    0xcd01070e, 0x043a0304, // v_interp_p2_f32 v14, v4, v1, v14 wait_exp:7
    0xbf870004, // s_delay_alu instid0(VALU_DEP_4)
    0xcd010700, 0x04020305, // v_interp_p2_f32 v0, v5, v1, v0 wait_exp:7
    0xbfc70000, // s_wait_kmcnt 0x0
    0x10021808, // v_mul_f32_e32 v1, s8, v12
    0x10181a09, // v_mul_f32_e32 v12, s9, v13
    0x101a1c0a, // v_mul_f32_e32 v13, s10, v14
    0x1000000b, // v_mul_f32_e32 v0, s11, v0
    0xe7c7c001, 0x06000008, 0x00000908, // image_sample_lz v[8:11], [v8, v9], s[0:7], s[12:15] dmask:0xf dim:SQ_RSRC_IMG_2D
    0xbfc20000, // s_wait_samplecnt 0x0
    0xcc210001, 0x02020308, // v_fma_mixlo_f16 v1, v8, v1, 0
    0xcc220001, 0x02021909, // v_fma_mixhi_f16 v1, v9, v12, 0
    0xcc210008, 0x02021b0a, // v_fma_mixlo_f16 v8, v10, v13, 0
    0xcc220008, 0x0202010b, // v_fma_mixhi_f16 v8, v11, v0, 0
    0xf8000803, 0x00000801, // export mrt0, v1, v8, off, off done
    0xbfb00000, // s_endpgm
];

#[rustfmt::skip]
static CONSTANTE_G12: [u32; 15] = [
    0xf4004000, 0xf8000100, // s_load_b128 s[0:3], s[0:1], 0x100
    0xbfc70000, // s_wait_kmcnt 0x0
    0xbe806800, // s_cvt_f16_f32 s0, s0
    0xbe816801, // s_cvt_f16_f32 s1, s1
    0xbe826802, // s_cvt_f16_f32 s2, s2
    0xbe836803, // s_cvt_f16_f32 s3, s3
    0xbf870519, // s_delay_alu instid0(SALU_CYCLE_1) | instskip(NEXT) | instid1(SALU_CYCLE_2)
    0x99000100, // s_pack_ll_b32_b16 s0, s0, s1
    0x99010302, // s_pack_ll_b32_b16 s1, s2, s3
    0x7e000200, // v_mov_b32_e32 v0, s0
    0x7e020201, // v_mov_b32_e32 v1, s1
    0xf8000803, 0x00000100, // export mrt0, v0, v1, off, off done
    0xbfb00000, // s_endpgm
];

#[rustfmt::skip]
static CUENTA_G12: [u32; 8] = [
    0x360000ff, 0x000003ff, // v_and_b32_e32 v0, 0x3ff, v0
    0xbf870001, // s_delay_alu instid0(VALU_DEP_1)
    0x4a020004, // v_add_nc_u32_e32 v1, s4, v0
    0xc406807c, 0x80800001, 0x00000000, // buffer_store_b32 v1, v0, s[0:3], null idxen
    0xbfb00000, // s_endpgm
];

static PROGRAMAS_G10: Programas = Programas {
    vertices: Ensamblado { codigo: &VERTICES_G10, vectoriales: 13 },
    color: Ensamblado { codigo: &COLOR_G10, vectoriales: 5 },
    textura: Ensamblado { codigo: &TEXTURA_G10, vectoriales: 8 },
    textura_alfa: Ensamblado { codigo: &ALFA_G10, vectoriales: 9 },
    constante: Ensamblado { codigo: &CONSTANTE_G10, vectoriales: 4 },
    cuenta: Ensamblado { codigo: &CUENTA_G10, vectoriales: 2 },
};

static PROGRAMAS_G103: Programas = Programas {
    vertices: Ensamblado { codigo: &VERTICES_G103, vectoriales: 13 },
    color: Ensamblado { codigo: &COLOR_G10, vectoriales: 5 },
    textura: Ensamblado { codigo: &TEXTURA_G10, vectoriales: 8 },
    textura_alfa: Ensamblado { codigo: &ALFA_G10, vectoriales: 9 },
    constante: Ensamblado { codigo: &CONSTANTE_G10, vectoriales: 4 },
    cuenta: Ensamblado { codigo: &CUENTA_G10, vectoriales: 2 },
};

static PROGRAMAS_G11: Programas = Programas {
    vertices: Ensamblado { codigo: &VERTICES_G11, vectoriales: 14 },
    color: Ensamblado { codigo: &COLOR_G11, vectoriales: 9 },
    textura: Ensamblado { codigo: &TEXTURA_G11, vectoriales: 14 },
    textura_alfa: Ensamblado { codigo: &ALFA_G11, vectoriales: 15 },
    constante: Ensamblado { codigo: &CONSTANTE_G11, vectoriales: 2 },
    cuenta: Ensamblado { codigo: &CUENTA_G11, vectoriales: 2 },
};

static PROGRAMAS_G12: Programas = Programas {
    vertices: Ensamblado { codigo: &VERTICES_G12, vectoriales: 14 },
    color: Ensamblado { codigo: &COLOR_G12, vectoriales: 9 },
    textura: Ensamblado { codigo: &TEXTURA_G12, vectoriales: 14 },
    textura_alfa: Ensamblado { codigo: &ALFA_G12, vectoriales: 15 },
    constante: Ensamblado { codigo: &CONSTANTE_G12, vectoriales: 2 },
    cuenta: Ensamblado { codigo: &CUENTA_G12, vectoriales: 2 },
};

/// Los de una generación; en GFX9 no se usan.
pub fn de(gen_: Gen) -> Option<&'static Programas> {
    Some(match gen_ {
        Gen::G9 => return None,
        Gen::G10 => &PROGRAMAS_G10,
        Gen::G103 => &PROGRAMAS_G103,
        Gen::G11 => &PROGRAMAS_G11,
        Gen::G12 => &PROGRAMAS_G12,
    })
}
