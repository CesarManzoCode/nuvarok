//! PowerTune de Sea Islands: los topes de consumo y corriente que el SMC
//! vigila. Los topes son los de la placa (PowerPlay); las constantes del
//! modelo térmico de cada chip son las de `ci_dpm.c`, en `I-130`.

use controlador::Fallo;

use super::tabla::{Formato, Placa};

pub const LARGO_FUSIBLES: usize = 76;
const SENSIBILIDAD_DEL_VENTILADOR: u16 = 4836;

/// Las constantes de un chip.
pub struct Modelo {
    caida_vddc: u8,
    soltar_tdc: u8,
    media_tdc: u8,
    cascada_tdc: u8,
    ambiente: u8,
    gradiente: u32,
    /// Resistencias y capacidades térmicas del modelo.
    r: [u16; 15],
    rc: [u16; 15],
    /// El modelo térmico (DTE) solo se enciende fuera de Hawaii.
    pub con_modelo_termico: bool,
}

const HAWAII_R: [u16; 15] =
    [0x2e, 0, 0, 0x88, 0, 0, 0x72, 0x60, 0x51, 0xa7, 0x79, 0x6b, 0x90, 0xbd, 0x79];
const HAWAII_RC: [u16; 15] = [
    0x217, 0x217, 0x217, 0x242, 0x242, 0x242, 0x269, 0x269, 0x269, 0x2a1, 0x2a1, 0x2a1, 0x2c9, 0x2c9, 0x2c9,
];

const fn hawaii(gradiente: u32) -> Modelo {
    Modelo {
        caida_vddc: 0xf,
        soltar_tdc: 0xfd,
        media_tdc: 0x19,
        cascada_tdc: 5,
        ambiente: 0x14,
        gradiente,
        r: HAWAII_R,
        rc: HAWAII_RC,
        con_modelo_termico: false,
    }
}

const BONAIRE: Modelo = Modelo {
    caida_vddc: 0xf,
    soltar_tdc: 0xfd,
    media_tdc: 0x19,
    cascada_tdc: 5,
    ambiente: 45,
    gradiente: 0xb0000,
    r: [0x79, 0x253, 0x25d, 0xae, 0x72, 0x80, 0x83, 0x86, 0x6f, 0xc8, 0xc9, 0xc9, 0x2f, 0x4d, 0x61],
    rc: [
        0x17c, 0x172, 0x180, 0x1bc, 0x1b3, 0x1bd, 0x206, 0x200, 0x203, 0x25d, 0x25a, 0x255, 0x2c3, 0x2c5, 0x2b4,
    ],
    con_modelo_termico: true,
};

const SATURN: Modelo = Modelo {
    caida_vddc: 0xf,
    soltar_tdc: 0xfd,
    media_tdc: 0x19,
    cascada_tdc: 5,
    ambiente: 55,
    gradiente: 0x70000,
    r: [0x8c, 0x247, 0x249, 0xa6, 0x80, 0x81, 0x8b, 0x89, 0x86, 0xc9, 0xca, 0xc9, 0x4d, 0x4d, 0x4d],
    rc: [
        0x187, 0x187, 0x187, 0x1c7, 0x1c7, 0x1c7, 0x210, 0x210, 0x210, 0x266, 0x266, 0x266, 0x2c9, 0x2c9, 0x2c9,
    ],
    con_modelo_termico: true,
};

/// Las constantes según el identificador PCI.
pub fn modelo(identificador: u16, hawaii_: bool) -> Modelo {
    match identificador {
        0x67b8 | 0x67b0 => hawaii(0xb0000),
        0x67ba | 0x67b1 => hawaii(0x65062),
        0x6640 | 0x6641 | 0x6646 | 0x6647 => SATURN,
        _ => Modelo { con_modelo_termico: !hawaii_, ..BONAIRE },
    }
}

/// Escribe en la tabla de reparto los topes y el modelo térmico.
pub fn en_la_tabla(m: &Modelo, placa: &Placa, f: &Formato, dpm: &mut [u8]) -> Result<(), Fallo> {
    let p = placa.tablas.potencia.ok_or_else(|| Fallo::no_soportado("una placa sin tabla de PowerTune"))?;
    // Una tarjeta no pasa de estos topes.
    if !(10..=600).contains(&p.tdp_w) || !(10..=600).contains(&p.configurable_w) || !(5..=255).contains(&p.tdc_a) {
        return Err(Fallo::protocolo(alloc::format!("PowerPlay: topes de {} W y {} A", p.tdp_w, p.tdc_a)));
    }
    let mut poner = |en: usize, datos: &[u8]| {
        if let Some(d) = dpm.get_mut(en..en.saturating_add(datos.len())) {
            d.copy_from_slice(datos);
        }
    };
    let (vatios, temperatura) = placa.tablas.ppm.unwrap_or((0, 0));
    poner(f.ppm, &((vatios.saturating_mul(256) / 1000) as u16).to_be_bytes());
    poner(f.ppm + 2, &((temperatura.saturating_mul(256)) as u16).to_be_bytes());
    poner(f.ppm + 4, &p.tdp_w.saturating_mul(256).to_be_bytes());
    poner(f.ppm + 6, &p.configurable_w.saturating_mul(256).to_be_bytes());
    for (n, (r, rc)) in m.r.iter().zip(m.rc).enumerate() {
        poner(f.dte + n * 2, &r.to_be_bytes());
        poner(f.dte + 30 + n * 2, &rc.to_be_bytes());
    }
    poner(f.dte + 60, &[m.ambiente, 0, (placa.temperatura.0 / 1000) as u8, 8]);
    poner(f.dte + 72, &m.gradiente.to_be_bytes());
    Ok(())
}

/// Los de los tres Topaz (`defaults_iceland*`).
const TOPAZ: Modelo = Modelo { ambiente: 45, con_modelo_termico: false, ..BONAIRE };

const TOPAZ_XT: Modelo = Modelo {
    gradiente: 0,
    r: [0xa7, 0, 0, 0xb5, 0, 0, 0x9f, 0, 0, 0xd6, 0, 0, 0xd7, 0, 0],
    rc: [0x1ea, 0, 0, 0x224, 0, 0, 0x25e, 0, 0, 0x28e, 0, 0, 0x2ab, 0, 0],
    ..TOPAZ
};

const TOPAZ_PRO: Modelo = Modelo { r: [0xb7, 0, 0, 0xc3, 0, 0, 0xb5, 0, 0, 0xea, 0, 0, 0xe6, 0, 0], ..TOPAZ_XT };

pub fn modelo_de_topaz(identificador: u16) -> Modelo {
    match identificador {
        0x6900 | 0x6903 => TOPAZ_XT,
        0x6901 | 0x6902 => TOPAZ_PRO,
        _ => TOPAZ,
    }
}

pub const LARGO_FUSIBLES_DE_TOPAZ: usize = 84;

/// La tabla `SMU71_Discrete_PmFuses`: la de SMU 7.0 con la cola corrida.
pub fn fusibles_de_topaz(m: &Modelo, placa: &Placa, vddc: &[u16]) -> Result<[u8; LARGO_FUSIBLES_DE_TOPAZ], Fallo> {
    if placa.tablas.capacidades & crate::energia::pplib::CAP_EVV == 0 {
        return Err(Fallo::no_soportado("un Topaz sin voltajes por fuga (EVV)"));
    }
    let base = fusibles(m, placa, vddc)?;
    let mut d = [0u8; LARGO_FUSIBLES_DE_TOPAZ];
    // Los voltajes por fuga, los de los estados, la línea de carga y el tope
    // de corriente van donde en SMU 7.0.
    d[..33].copy_from_slice(&base[..33]);
    d[56..58].copy_from_slice(&SENSIBILIDAD_DEL_VENTILADOR.to_be_bytes());
    d[80..84].copy_from_slice(&base[72..76]);
    Ok(d)
}

/// El identificador de voltaje del regulador SVI2 (1550 mV menos 6,25 por paso).
fn vid(mv: u16) -> u8 {
    (6200u32.saturating_sub(u32::from(mv) * 4) / 25).min(255) as u8
}

/// La tabla `SMU7_Discrete_PmFuses`. `vddc` son los voltajes de los estados
/// del motor, en milivoltios.
pub fn fusibles(m: &Modelo, placa: &Placa, vddc: &[u16]) -> Result<[u8; LARGO_FUSIBLES], Fallo> {
    let t = &placa.tablas;
    let p = t.potencia.ok_or_else(|| Fallo::no_soportado("una placa sin tabla de PowerTune"))?;
    let niveles = t.motor.len();
    if niveles == 0 || niveles > 8 || t.fugas.len() != niveles {
        return Err(Fallo::protocolo("PowerPlay: la tabla de fugas no casa con los niveles del motor"));
    }
    let evv = t.capacidades & crate::energia::pplib::CAP_EVV != 0;
    let mut d = [0u8; LARGO_FUSIBLES];
    let (mut menor, mut mayor) = (u8::MAX, 0u8);
    for (n, &(uno, dos, tres)) in t.fugas.iter().enumerate().take(8) {
        let (bajo, alto) = (vid(uno), vid(dos));
        d[n] = alto;
        d[8 + n] = bajo;
        if evv {
            d[36 + n] = vid(tres);
        }
        for v in [alto, bajo] {
            if v != 0 {
                menor = menor.min(v);
                mayor = mayor.max(v);
            }
        }
    }
    if mayor == 0 {
        return Err(Fallo::protocolo("PowerPlay: la tabla de fugas no trae voltajes"));
    }
    for (hueco, &mv) in d[16..24].iter_mut().zip(vddc) {
        *hueco = vid(mv);
    }
    d[24..28].copy_from_slice(&[1, m.caida_vddc, 3, 0]);
    d[28..30].copy_from_slice(&p.tdc_a.saturating_mul(256).to_be_bytes());
    d[30] = m.soltar_tdc;
    d[31] = m.media_tdc;
    d[32] = m.cascada_tdc;
    d[48..50].copy_from_slice(&SENSIBILIDAD_DEL_VENTILADOR.to_be_bytes());
    d[68] = mayor;
    d[69] = menor;
    d[72..74].copy_from_slice(&((p.fuga_alta / 100).saturating_mul(256)).to_be_bytes());
    d[74..76].copy_from_slice(&((p.fuga_baja / 100).saturating_mul(256)).to_be_bytes());
    Ok(d)
}
