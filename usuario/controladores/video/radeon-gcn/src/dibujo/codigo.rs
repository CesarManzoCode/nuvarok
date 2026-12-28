//! Los sombreadores incluidos en código de máquina de GCN, con su fuente al
//! lado. Generado ensamblando con `llvm-mc -arch=amdgcn -show-encoding` para
//! `tahiti` (igual en `hawaii`) y `tonga`; al construir la imagen no se
//! ensambla nada.

/// GCN 1 y 2 (Southern y Sea Islands).
pub mod gcn1 {
    /// Posición por la matriz de la tabla; color y coordenadas pasan.
    pub const VERTICES: [u32; 33] = [
        0xc082_0100,              // s_load_dwordx4 s[4:7], s[0:1], 0x0
        0xc104_0120,              // s_load_dwordx16 s[8:23], s[0:1], 0x20
        0xbf8c_007f,              // s_waitcnt lgkmcnt(0)
        0xe038_2000, 0x8001_0400, // buffer_load_dwordx4 v[4:7], v0, s[4:7], 0 idxen
        0xe038_2010, 0x8001_0800, // buffer_load_dwordx4 v[8:11], v0, s[4:7], 0 idxen offset:16
        0xe034_2020, 0x8001_0c00, // buffer_load_dwordx2 v[12:13], v0, s[4:7], 0 idxen offset:32
        0xbf8c_0f70,              // s_waitcnt vmcnt(0)
        0x101c_0808,              // v_mul_f32_e32 v14, s8, v4
        0x101e_0809,              // v_mul_f32_e32 v15, s9, v4
        0x1020_080a,              // v_mul_f32_e32 v16, s10, v4
        0x1022_080b,              // v_mul_f32_e32 v17, s11, v4
        0x3e1c_0a0c,              // v_mac_f32_e32 v14, s12, v5
        0x3e1e_0a0d,              // v_mac_f32_e32 v15, s13, v5
        0x3e20_0a0e,              // v_mac_f32_e32 v16, s14, v5
        0x3e22_0a0f,              // v_mac_f32_e32 v17, s15, v5
        0x3e1c_0c10,              // v_mac_f32_e32 v14, s16, v6
        0x3e1e_0c11,              // v_mac_f32_e32 v15, s17, v6
        0x3e20_0c12,              // v_mac_f32_e32 v16, s18, v6
        0x3e22_0c13,              // v_mac_f32_e32 v17, s19, v6
        0x3e1c_0e14,              // v_mac_f32_e32 v14, s20, v7
        0x3e1e_0e15,              // v_mac_f32_e32 v15, s21, v7
        0x3e20_0e16,              // v_mac_f32_e32 v16, s22, v7
        0x3e22_0e17,              // v_mac_f32_e32 v17, s23, v7
        0xf800_08cf, 0x1110_0f0e, // exp pos0 v14, v15, v16, v17 done
        0xf800_020f, 0x0b0a_0908, // exp param0 v8, v9, v10, v11
        0xf800_0213, 0x0000_0d0c, // exp param1 v12, v13, off, off
        0xbf81_0000,              // s_endpgm
    ];

    /// Color del vértice por el del dibujo.
    pub const COLOR: [u32; 20] = [
        0xbefc_0302,              // s_mov_b32 m0, s2
        0xc082_0130,              // s_load_dwordx4 s[4:7], s[0:1], 0x30
        0xc808_0000,              // v_interp_p1_f32_e32 v2, v0, attr0.x
        0xc809_0001,              // v_interp_p2_f32_e32 v2, v1, attr0.x
        0xc80c_0100,              // v_interp_p1_f32_e32 v3, v0, attr0.y
        0xc80d_0101,              // v_interp_p2_f32_e32 v3, v1, attr0.y
        0xc810_0200,              // v_interp_p1_f32_e32 v4, v0, attr0.z
        0xc811_0201,              // v_interp_p2_f32_e32 v4, v1, attr0.z
        0xc814_0300,              // v_interp_p1_f32_e32 v5, v0, attr0.w
        0xc815_0301,              // v_interp_p2_f32_e32 v5, v1, attr0.w
        0xbf8c_007f,              // s_waitcnt lgkmcnt(0)
        0x1004_0404,              // v_mul_f32_e32 v2, s4, v2
        0x1006_0605,              // v_mul_f32_e32 v3, s5, v3
        0x1008_0806,              // v_mul_f32_e32 v4, s6, v4
        0x100a_0a07,              // v_mul_f32_e32 v5, s7, v5
        0x5e04_0702,              // v_cvt_pkrtz_f16_f32 v2, v2, v3
        0x5e06_0b04,              // v_cvt_pkrtz_f16_f32 v3, v4, v5
        0xf800_1c0f, 0x0000_0302, // exp mrt0 v2, v2, v3, v3 done compr vm
        0xbf81_0000,              // s_endpgm
    ];

    /// Textura por color; el alfa es solo el del color.
    pub const TEXTURA: [u32; 32] = [
        0xbefc_0302,              // s_mov_b32 m0, s2
        0xc082_0130,              // s_load_dwordx4 s[4:7], s[0:1], 0x30
        0xc088_0108,              // s_load_dwordx4 s[16:19], s[0:1], 0x8
        0xc0c4_0110,              // s_load_dwordx8 s[8:15], s[0:1], 0x10
        0xc808_0000,              // v_interp_p1_f32_e32 v2, v0, attr0.x
        0xc809_0001,              // v_interp_p2_f32_e32 v2, v1, attr0.x
        0xc80c_0100,              // v_interp_p1_f32_e32 v3, v0, attr0.y
        0xc80d_0101,              // v_interp_p2_f32_e32 v3, v1, attr0.y
        0xc810_0200,              // v_interp_p1_f32_e32 v4, v0, attr0.z
        0xc811_0201,              // v_interp_p2_f32_e32 v4, v1, attr0.z
        0xc814_0300,              // v_interp_p1_f32_e32 v5, v0, attr0.w
        0xc815_0301,              // v_interp_p2_f32_e32 v5, v1, attr0.w
        0xc818_0400,              // v_interp_p1_f32_e32 v6, v0, attr1.x
        0xc819_0401,              // v_interp_p2_f32_e32 v6, v1, attr1.x
        0xc81c_0500,              // v_interp_p1_f32_e32 v7, v0, attr1.y
        0xc81d_0501,              // v_interp_p2_f32_e32 v7, v1, attr1.y
        0xbf8c_007f,              // s_waitcnt lgkmcnt(0)
        0xf09c_0f00, 0x0082_0806, // image_sample_lz v[8:11], v[6:7], s[8:15], s[16:19] dmask:0xf
        0x1004_0404,              // v_mul_f32_e32 v2, s4, v2
        0x1006_0605,              // v_mul_f32_e32 v3, s5, v3
        0x1008_0806,              // v_mul_f32_e32 v4, s6, v4
        0x100a_0a07,              // v_mul_f32_e32 v5, s7, v5
        0xbf8c_0f70,              // s_waitcnt vmcnt(0)
        0x1004_0508,              // v_mul_f32_e32 v2, v8, v2
        0x1006_0709,              // v_mul_f32_e32 v3, v9, v3
        0x1008_090a,              // v_mul_f32_e32 v4, v10, v4
        0x5e04_0702,              // v_cvt_pkrtz_f16_f32 v2, v2, v3
        0x5e06_0b04,              // v_cvt_pkrtz_f16_f32 v3, v4, v5
        0xf800_1c0f, 0x0000_0302, // exp mrt0 v2, v2, v3, v3 done compr vm
        0xbf81_0000,              // s_endpgm
    ];

    /// Textura por color, con el alfa de la textura.
    pub const TEXTURA_ALFA: [u32; 33] = [
        0xbefc_0302,              // s_mov_b32 m0, s2
        0xc082_0130,              // s_load_dwordx4 s[4:7], s[0:1], 0x30
        0xc088_0108,              // s_load_dwordx4 s[16:19], s[0:1], 0x8
        0xc0c4_0110,              // s_load_dwordx8 s[8:15], s[0:1], 0x10
        0xc808_0000,              // v_interp_p1_f32_e32 v2, v0, attr0.x
        0xc809_0001,              // v_interp_p2_f32_e32 v2, v1, attr0.x
        0xc80c_0100,              // v_interp_p1_f32_e32 v3, v0, attr0.y
        0xc80d_0101,              // v_interp_p2_f32_e32 v3, v1, attr0.y
        0xc810_0200,              // v_interp_p1_f32_e32 v4, v0, attr0.z
        0xc811_0201,              // v_interp_p2_f32_e32 v4, v1, attr0.z
        0xc814_0300,              // v_interp_p1_f32_e32 v5, v0, attr0.w
        0xc815_0301,              // v_interp_p2_f32_e32 v5, v1, attr0.w
        0xc818_0400,              // v_interp_p1_f32_e32 v6, v0, attr1.x
        0xc819_0401,              // v_interp_p2_f32_e32 v6, v1, attr1.x
        0xc81c_0500,              // v_interp_p1_f32_e32 v7, v0, attr1.y
        0xc81d_0501,              // v_interp_p2_f32_e32 v7, v1, attr1.y
        0xbf8c_007f,              // s_waitcnt lgkmcnt(0)
        0xf09c_0f00, 0x0082_0806, // image_sample_lz v[8:11], v[6:7], s[8:15], s[16:19] dmask:0xf
        0x1004_0404,              // v_mul_f32_e32 v2, s4, v2
        0x1006_0605,              // v_mul_f32_e32 v3, s5, v3
        0x1008_0806,              // v_mul_f32_e32 v4, s6, v4
        0x100a_0a07,              // v_mul_f32_e32 v5, s7, v5
        0xbf8c_0f70,              // s_waitcnt vmcnt(0)
        0x1004_0508,              // v_mul_f32_e32 v2, v8, v2
        0x1006_0709,              // v_mul_f32_e32 v3, v9, v3
        0x1008_090a,              // v_mul_f32_e32 v4, v10, v4
        0x100a_0b0b,              // v_mul_f32_e32 v5, v11, v5
        0x5e04_0702,              // v_cvt_pkrtz_f16_f32 v2, v2, v3
        0x5e06_0b04,              // v_cvt_pkrtz_f16_f32 v3, v4, v5
        0xf800_1c0f, 0x0000_0302, // exp mrt0 v2, v2, v3, v3 done compr vm
        0xbf81_0000,              // s_endpgm
    ];
}

/// GCN 3 y 4 (Volcanic Islands y Polaris).
pub mod gcn3 {
    /// Posición por la matriz de la tabla; color y coordenadas pasan.
    pub const VERTICES: [u32; 35] = [
        0xc00a_0100, 0x0000_0000, // s_load_dwordx4 s[4:7], s[0:1], 0x0
        0xc012_0200, 0x0000_0080, // s_load_dwordx16 s[8:23], s[0:1], 0x80
        0xbf8c_007f,              // s_waitcnt lgkmcnt(0)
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
        0xc400_08cf, 0x1110_0f0e, // exp pos0 v14, v15, v16, v17 done
        0xc400_020f, 0x0b0a_0908, // exp param0 v8, v9, v10, v11
        0xc400_0213, 0x0000_0d0c, // exp param1 v12, v13, off, off
        0xbf81_0000,              // s_endpgm
    ];

    /// Color del vértice por el del dibujo.
    pub const COLOR: [u32; 23] = [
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
        0xbf8c_007f,              // s_waitcnt lgkmcnt(0)
        0x0a04_0404,              // v_mul_f32_e32 v2, s4, v2
        0x0a06_0605,              // v_mul_f32_e32 v3, s5, v3
        0x0a08_0806,              // v_mul_f32_e32 v4, s6, v4
        0x0a0a_0a07,              // v_mul_f32_e32 v5, s7, v5
        0xd296_0002, 0x0002_0702, // v_cvt_pkrtz_f16_f32 v2, v2, v3
        0xd296_0003, 0x0002_0b04, // v_cvt_pkrtz_f16_f32 v3, v4, v5
        0xc400_1c0f, 0x0000_0302, // exp mrt0 v2, v2, v3, v3 done compr vm
        0xbf81_0000,              // s_endpgm
    ];

    /// Textura por color; el alfa es solo el del color.
    pub const TEXTURA: [u32; 37] = [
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
        0xbf8c_007f,              // s_waitcnt lgkmcnt(0)
        0xf09c_0f00, 0x0082_0806, // image_sample_lz v[8:11], v[6:7], s[8:15], s[16:19] dmask:0xf
        0x0a04_0404,              // v_mul_f32_e32 v2, s4, v2
        0x0a06_0605,              // v_mul_f32_e32 v3, s5, v3
        0x0a08_0806,              // v_mul_f32_e32 v4, s6, v4
        0x0a0a_0a07,              // v_mul_f32_e32 v5, s7, v5
        0xbf8c_0f70,              // s_waitcnt vmcnt(0)
        0x0a04_0508,              // v_mul_f32_e32 v2, v8, v2
        0x0a06_0709,              // v_mul_f32_e32 v3, v9, v3
        0x0a08_090a,              // v_mul_f32_e32 v4, v10, v4
        0xd296_0002, 0x0002_0702, // v_cvt_pkrtz_f16_f32 v2, v2, v3
        0xd296_0003, 0x0002_0b04, // v_cvt_pkrtz_f16_f32 v3, v4, v5
        0xc400_1c0f, 0x0000_0302, // exp mrt0 v2, v2, v3, v3 done compr vm
        0xbf81_0000,              // s_endpgm
    ];

    /// Textura por color, con el alfa de la textura.
    pub const TEXTURA_ALFA: [u32; 38] = [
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
        0xbf8c_007f,              // s_waitcnt lgkmcnt(0)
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
        0xd296_0002, 0x0002_0702, // v_cvt_pkrtz_f16_f32 v2, v2, v3
        0xd296_0003, 0x0002_0b04, // v_cvt_pkrtz_f16_f32 v3, v4, v5
        0xc400_1c0f, 0x0000_0302, // exp mrt0 v2, v2, v3, v3 done compr vm
        0xbf81_0000,              // s_endpgm
    ];
}
