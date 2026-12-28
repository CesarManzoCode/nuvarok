//! Los registros del motor de video, por generación. Todos están en el
//! segmento 1 del bloque; lo que no existe en una generación es `None`.

/// Las tres ventanas por las que el procesador del motor ve la memoria: su
/// microcódigo, su pila y su contexto (dirección baja y alta de cada una).
pub type Ventanas = [(u32, u32); 3];

pub struct Registros {
    /// UVD_POWER_STATUS.
    pub energia: u32,
    /// UVD_STATUS.
    pub estado: u32,
    pub vcpu_control: u32,
    /// UVD_MASTINT_EN.
    pub avisos: u32,
    pub reinicio: u32,
    pub lmi_control: u32,
    pub lmi_control2: u32,
    pub lmi_estado: u32,
    /// UVD_RB_ARB_CTRL: desde VCN 2.
    pub arbitraje: Option<u32>,
    pub reloj_control: u32,
    pub reloj_cortes: u32,
    pub reloj2_cortes: u32,
    pub reloj2_control: u32,
    /// MPC_CNTL, MUXA0, MUXB0 y MUX: hasta VCN 4.
    pub mezcla: Option<[u32; 4]>,
    pub ventanas: Ventanas,
    /// VCPU_CACHE_OFFSET0; le siguen tamaño 0, desplazamiento 1, tamaño 1,
    /// desplazamiento 2 y tamaño 2.
    pub ventana_desde: u32,
    /// La ventana sin caché de la memoria que se comparte con el microcódigo:
    /// dirección baja, alta y VCPU_NONCACHE_OFFSET0 (le sigue el tamaño).
    pub compartida: Option<(u32, u32, u32)>,
    /// UVD_GFX10_ADDR_CONFIG.
    pub reparto: Option<u32>,
    /// El anillo de decodificación de VCN 1 a 3: control, dirección baja y
    /// alta, lectura y escritura.
    pub anillo_dec: Option<[u32; 5]>,
    pub anillo_dec_vmid: Option<u32>,
    pub borrador2: u32,
    /// El anillo de codificación de VCN 1 a 3, que desde VCN 4 es la cola
    /// única: base baja, base alta, tamaño, lectura y escritura.
    pub cola: [u32; 5],
    /// VCN_RB_ENABLE: desde VCN 4.
    pub cola_habilitar: Option<u32>,
    /// Encendido por dominios (PGFSM), o por etapas (DLDO, desde VCN 4.0.5).
    pub pgfsm: Option<(u32, u32)>,
    pub dldo: Option<(u32, u32)>,
}

pub const V1: Registros = Registros {
    energia: 0xc4,
    estado: 0x5af,
    vcpu_control: 0x598,
    avisos: 0x540,
    reinicio: 0x5a0,
    lmi_control: 0x566,
    lmi_control2: 0x53d,
    lmi_estado: 0x567,
    arbitraje: None,
    reloj_control: 0x52c,
    reloj_cortes: 0x52a,
    reloj2_cortes: 0x3e4,
    reloj2_control: 0x3e6,
    mezcla: Some([0x577, 0x579, 0x57b, 0x57d]),
    ventanas: [(0x45f, 0x45e), (0x3ec, 0x3ed), (0x3f0, 0x3f1)],
    ventana_desde: 0x582,
    compartida: None,
    reparto: None,
    anillo_dec: Some([0x5a9, 0x469, 0x468, 0x5a4, 0x5a5]),
    anillo_dec_vmid: None,
    borrador2: 0xd6,
    cola: [0x426, 0x427, 0x428, 0x429, 0x42a],
    cola_habilitar: None,
    pgfsm: Some((0xc0, 0xc1)),
    dldo: None,
};

pub const V2: Registros = Registros {
    energia: 0x04,
    estado: 0x26f,
    vcpu_control: 0x258,
    avisos: 0x200,
    reinicio: 0x260,
    lmi_control: 0x226,
    lmi_control2: 0x1fd,
    lmi_estado: 0x227,
    arbitraje: Some(0x1e0),
    reloj_control: 0x1ec,
    reloj_cortes: 0x1ea,
    reloj2_cortes: 0x5a4,
    reloj2_control: 0x5a6,
    mezcla: Some([0x237, 0x239, 0x23b, 0x23d]),
    ventanas: [(0x61f, 0x61e), (0x5ac, 0x5ad), (0x5b0, 0x5b1)],
    ventana_desde: 0x242,
    compartida: Some((0x623, 0x622, 0x254)),
    reparto: Some(0x4a),
    anillo_dec: Some([0x269, 0x629, 0x628, 0x264, 0x265]),
    anillo_dec_vmid: Some(0x263),
    borrador2: 0x16,
    cola: [0x5e6, 0x5e7, 0x5e8, 0x5e9, 0x5ea],
    cola_habilitar: None,
    pgfsm: Some((0x0, 0x1)),
    dldo: None,
};

pub const V3: Registros = Registros {
    energia: 0x04,
    estado: 0x80,
    vcpu_control: 0x156,
    avisos: 0xa1,
    reinicio: 0x84,
    lmi_control: 0x4a8,
    lmi_control2: 0x4a6,
    lmi_estado: 0x4a9,
    arbitraje: Some(0xc6),
    reloj_control: 0x8a,
    reloj_cortes: 0x88,
    reloj2_cortes: 0x8c,
    reloj2_control: 0x8e,
    mezcla: Some([0x2cc, 0x2ce, 0x2d0, 0x2d2]),
    ventanas: [(0x43c, 0x43d), (0x468, 0x469), (0x46c, 0x46d)],
    ventana_desde: 0x140,
    compartida: Some((0x438, 0x439, 0x152)),
    reparto: Some(0x4a),
    anillo_dec: Some([0x2de, 0x432, 0x433, 0x2e0, 0x2e1]),
    anillo_dec_vmid: Some(0x4b0),
    borrador2: 0x16,
    cola: [0xaa, 0xab, 0xac, 0xad, 0xae],
    cola_habilitar: None,
    pgfsm: Some((0x0, 0x1)),
    dldo: None,
};

pub const V4: Registros = Registros {
    energia: 0x02,
    estado: 0x143,
    vcpu_control: 0x196,
    avisos: 0xe1,
    reinicio: 0x147,
    lmi_control: 0x2b0,
    lmi_control2: 0x2ae,
    lmi_estado: 0x2b1,
    arbitraje: Some(0x106),
    reloj_control: 0xc2,
    reloj_cortes: 0xc1,
    reloj2_cortes: 0xc4,
    reloj2_control: 0xc6,
    mezcla: Some([0x1d4, 0x1d6, 0x1d8, 0x1da]),
    ventanas: [(0x244, 0x245), (0x270, 0x271), (0x274, 0x275)],
    ventana_desde: 0x180,
    compartida: Some((0x240, 0x241, 0x192)),
    reparto: Some(0x42),
    anillo_dec: None,
    anillo_dec_vmid: None,
    borrador2: 0x16,
    cola: [0xea, 0xeb, 0xec, 0xac, 0xad],
    cola_habilitar: Some(0x85),
    pgfsm: Some((0x0, 0x1)),
    dldo: None,
};

/// VCN 4.0.5 y 4.0.6: como VCN 4, con el encendido por etapas.
pub const V405: Registros = Registros { pgfsm: None, dldo: Some((0x64, 0x65)), ..V4 };

/// VCN 5.0 y 5.3.
pub const V5: Registros = Registros {
    energia: 0x02,
    estado: 0x183,
    vcpu_control: 0x1d6,
    avisos: 0x121,
    reinicio: 0x187,
    lmi_control: 0x330,
    lmi_control2: 0x32e,
    lmi_estado: 0x331,
    arbitraje: Some(0x146),
    reloj_control: 0x102,
    reloj_cortes: 0x101,
    reloj2_cortes: 0x104,
    reloj2_control: 0x106,
    mezcla: None,
    ventanas: [(0x2cf, 0x2d0), (0x2fb, 0x2fc), (0x2ff, 0x300)],
    ventana_desde: 0x1c0,
    compartida: Some((0x2cb, 0x2cc, 0x1d2)),
    reparto: Some(0x42),
    anillo_dec: None,
    anillo_dec_vmid: None,
    borrador2: 0x16,
    cola: [0x12a, 0x12b, 0x12c, 0xac, 0xad],
    cola_habilitar: Some(0x85),
    pgfsm: None,
    dldo: Some((0x0, 0x1)),
};
