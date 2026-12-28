//! H.264 (ISO/IEC 14496-10) con el formato corto de la unidad: ella lee las
//! cabeceras de cada rebanada y arma las listas de referencia; el módulo le da
//! los parámetros de la imagen y qué referencias hay.

use alloc::vec::Vec;

use controlador::familias::video::Decodificar;
use controlador::Fallo;
use video_flujo::Huecos;
use video_flujo::bits::unidades;
use video_flujo::h264::{Cuadro, Flujo, Orden};

use super::{
    Direcciones, Estado as De, Interno, MFX_WAIT, NORMA_H264, REFERENCIAS, SALIDA_FILTRADA, Sesion, Trabajo, cabecera, leido,
    matriz,
};
use crate::memoria::Bufers;
use crate::mmio::Mmio;

/// Las 16 referencias y la que se escribe.
pub const HUECOS: usize = REFERENCIAS + 1;

const IMG_STATE: u32 = 0x7100_0000;
const DIRECTMODE_STATE: u32 = 0x7102_0000;
const PICID_STATE: u32 = 0x7125_0000;
const DPB_STATE: u32 = 0x7126_0000;
const SLICEADDR: u32 = 0x7127_0000;
const BSD_OBJECT: u32 = 0x7128_0000;

/// Lo más que cabe en un lote.
const REBANADAS: usize = 1500;

#[derive(Clone, Copy)]
struct Referencia {
    frame_num: u32,
    poc: [i32; 2],
    /// Su índice si es de largo plazo.
    larga: Option<u32>,
}

pub struct Estado {
    flujo: Flujo,
    huecos: Huecos<Referencia>,
}

impl Estado {
    pub fn nuevo() -> Estado {
        Estado { flujo: Flujo::nuevo(), huecos: Huecos::nuevo(HUECOS) }
    }
}

fn admitido(q: &Cuadro, ancho: u32, alto: u32) -> Result<(), Fallo> {
    let sps = &q.sps;
    if sps.chroma_format_idc != 1 || sps.bit_depth_luma_minus8 != 0 || sps.bit_depth_chroma_minus8 != 0 {
        return Err(leido("no soportado: H.264 que no sea 4:2:0 de 8 bits"));
    }
    if q.pps.num_slice_groups_minus1 != 0 {
        return Err(leido("no soportado: H.264 con grupos de rebanadas"));
    }
    if sps.width_in_mbs != ancho || sps.alto() / 16 != alto {
        return Err(leido("el tamaño del video no es el del códec"));
    }
    Ok(())
}

/// El estado de la imagen: lo que la unidad necesita de los conjuntos de
/// parámetros para leer las rebanadas.
fn imagen(c: &mut Vec<u32>, q: &Cuadro, ancho: u32, alto: u32) {
    let (sps, pps) = (&q.sps, &q.pps);
    let desde = c.len();
    c.push(IMG_STATE | 15);
    c.push(ancho * alto - 1);
    c.push((alto - 1) << 16 | (ancho - 1));
    c.push(
        (pps.second_chroma_qp_index_offset as u32 & 0x1f) << 24
            | (pps.chroma_qp_index_offset as u32 & 0x1f) << 16
            | u32::from(pps.weighted_pred) << 12
            | u32::from(pps.weighted_bipred_idc) << 10,
    );
    let mbaff = sps.mb_adaptive_frame_field;
    c.push(
        u32::from(sps.chroma_format_idc) << 10
            | u32::from(pps.entropy_coding_mode) << 7
            | u32::from(!q.referencia) << 6
            | u32::from(pps.constrained_intra_pred) << 5
            | u32::from(sps.direct_8x8_inference) << 4
            | u32::from(pps.transform_8x8_mode) << 3
            | u32::from(sps.frame_mbs_only) << 2
            | u32::from(mbaff) << 1,
    );
    // Lo del codificador.
    c.resize(desde + 13, 0);
    let olvida = q.ordenes.iter().any(|o| matches!(o, Orden::Todo));
    let activas = |n: u8| (u32::from(n) + 1).min(63);
    c.push(
        u32::from(olvida) << 29
            | u32::from(sps.max_num_ref_frames.min(16)) << 24
            | activas(pps.num_ref_idx_l1_minus1) << 16
            | activas(pps.num_ref_idx_l0_minus1) << 8
            | (i32::from(pps.pic_init_qp_minus26) + 26).clamp(0, 255) as u32,
    );
    c.push(
        u32::from(sps.log2_max_poc_lsb_minus4) << 24
            | u32::from(sps.log2_max_frame_num_minus4) << 16
            | u32::from(pps.deblocking_control_present) << 15
            | u32::from(pps.redundant_pic_cnt_present) << 11
            | u32::from(sps.pic_order_cnt_type) << 2
            | u32::from(sps.delta_pic_order_always_zero) << 1
            | u32::from(pps.bottom_field_pic_order_present),
    );
    c.push((q.frame_num & 0xffff) << 16);
    // Sin vistas (MVC).
    c.push(0);
}

/// Las cuatro matrices de escalado.
fn escalado(c: &mut Vec<u32>, q: &Cuadro) {
    let e = &q.pps.escalado;
    for (cual, desde) in [(0u32, 0usize), (1, 3)] {
        let mut bytes = [0u8; 64];
        for (d, lista) in bytes.chunks_exact_mut(16).zip(e.de_4.iter().skip(desde).take(3)) {
            d.copy_from_slice(lista);
        }
        matriz(c, cual, &bytes);
    }
    for (cual, lista) in (2u32..).zip(&e.de_8) {
        matriz(c, cual, lista);
    }
}

pub fn preparar(
    s: &mut Sesion,
    regs: &Mmio,
    bufers: &mut Bufers,
    cuadro: &Decodificar<'_>,
    datos: u64,
) -> Result<Vec<Trabajo>, Fallo> {
    let marco = s.marco;
    let De::H264(estado) = &mut s.estado else { return Err(Fallo::protocolo("la sesión no es de H.264")) };
    let q = estado.flujo.cuadro(cuadro.datos).map_err(leido)?;
    admitido(&q, marco.ancho, marco.alto)?;

    let rebanadas: Vec<(u32, u32)> = unidades(cuadro.datos)
        .iter()
        .filter(|u| u.first().is_some_and(|c| matches!(c & 0x1f, 1 | 5)))
        .map(|u| ((u.as_ptr() as usize - cuadro.datos.as_ptr() as usize) as u32, u.len() as u32))
        .collect();
    if rebanadas.len() > REBANADAS {
        return Err(leido("no soportado: un cuadro con demasiadas rebanadas"));
    }

    if q.idr {
        estado.huecos.vaciar();
    }
    let quedan: Vec<u32> = cuadro.referencias.iter().copied().filter(|b| *b != cuadro.destino).collect();
    estado.huecos.retener(&quedan);
    let lista: Vec<(usize, Referencia)> =
        estado.huecos.ocupados().filter(|(_, b, _)| *b != cuadro.destino).take(REFERENCIAS).map(|(h, _, r)| (h, *r)).collect();
    let esta = Referencia { frame_num: q.frame_num, poc: q.poc, larga: q.idr_larga.then_some(0) };
    let hueco = estado.huecos.ocupar(cuadro.destino, esta).map_err(leido)?;

    // Las órdenes de marcado valen para los cuadros que siguen.
    let max = 1u32 << (u32::from(q.sps.log2_max_frame_num_minus4) + 4);
    for o in &q.ordenes {
        match *o {
            Orden::ActualLarga(indice) => {
                if let Some(r) = estado.huecos.datos_mut(hueco) {
                    r.larga = Some(indice);
                }
            }
            Orden::CortaALarga { diferencia, indice } => {
                let cual = (q.frame_num + max - diferencia % max) % max;
                for (h, r) in &lista {
                    if r.larga.is_none()
                        && r.frame_num == cual
                        && let Some(r) = estado.huecos.datos_mut(*h)
                    {
                        r.larga = Some(indice);
                    }
                }
            }
            // Las que se olvidan dejan de venir en `referencias`.
            Orden::CortaFuera { .. } | Orden::TopeLargo(_) | Orden::Todo => {}
        }
    }

    let mbs = u64::from(marco.ancho) * u64::from(marco.alto);
    let actual = s.imagen(regs, bufers, hueco)?;
    let mut vectores_de = |s: &mut Sesion, h: usize| -> Result<u64, Fallo> {
        let donde = s.vectores.get_mut(h).ok_or_else(|| Fallo::protocolo("un hueco de vectores que no existe"))?;
        Ok(Interno::asegurar(donde, regs, bufers, mbs * 128)?.direccion)
    };
    let mis_vectores = vectores_de(s, hueco)?;
    let mut vectores = [mis_vectores; REFERENCIAS];
    for (i, (h, _)) in lista.iter().enumerate() {
        if let Some(v) = vectores.get_mut(i) {
            *v = vectores_de(s, *h)?;
        }
    }
    let mut referencias = [actual; REFERENCIAS];
    for (i, (h, _)) in lista.iter().enumerate() {
        if let Some(r) = referencias.get_mut(i) {
            *r = s.imagen(regs, bufers, *h)?;
        }
    }

    // Las filas de trabajo, una detrás de otra: intra, filtro, BSD y MPR.
    let ancho = u64::from(marco.ancho);
    let largos = [ancho * 64, ancho * 256, ancho * 128, ancho * 128].map(|l| l.next_multiple_of(4096));
    let filas = Interno::asegurar(&mut s.filas, regs, bufers, largos.iter().sum())?;
    let d = Direcciones {
        destino: actual,
        referencias,
        fila_intra: filas.direccion,
        fila_filtro: filas.direccion + largos[0],
        fila_bsd: filas.direccion + largos[0] + largos[1],
        fila_mpr: filas.direccion + largos[0] + largos[1] + largos[2],
        datos,
    };

    let mut c = Vec::with_capacity(400 + rebanadas.len() * 9);
    cabecera(&mut c, false, NORMA_H264, SALIDA_FILTRADA, &marco, &d);

    // Las referencias: cuáles son de largo plazo, todas de cuadro, y sus números.
    let mut largas = 0u32;
    let mut usadas = 0u32;
    let mut numeros = [0u16; REFERENCIAS];
    let mut identidades = [0u16; REFERENCIAS];
    for (i, (h, r)) in lista.iter().enumerate().take(REFERENCIAS) {
        largas |= u32::from(r.larga.is_some()) << (16 + i);
        usadas |= 3 << (2 * i);
        numeros[i] = r.larga.unwrap_or(r.frame_num) as u16;
        identidades[i] = *h as u16 + 1;
    }
    let pares = |v: &[u16; REFERENCIAS], c: &mut Vec<u32>| {
        c.extend(v.as_chunks::<2>().0.iter().map(|p| u32::from(p[0]) | u32::from(p[1]) << 16));
    };
    c.extend_from_slice(&[DPB_STATE | 9, largas, usadas]);
    pares(&numeros, &mut c);
    c.extend_from_slice(&[PICID_STATE | 8, 0]);
    pares(&identidades, &mut c);

    imagen(&mut c, &q, marco.ancho, marco.alto);
    escalado(&mut c, &q);

    let desde = c.len();
    c.push(DIRECTMODE_STATE | 69);
    for v in vectores {
        super::direccion(&mut c, v);
    }
    c.push(0);
    super::direccion(&mut c, mis_vectores);
    c.push(0);
    for i in 0..REFERENCIAS {
        let poc = lista.get(i).map_or([0, 0], |(_, r)| r.poc);
        c.extend_from_slice(&[poc[0] as u32, poc[1] as u32]);
    }
    c.extend_from_slice(&[q.poc[0] as u32, q.poc[1] as u32]);
    debug_assert_eq!(c.len(), desde + 71);

    for (i, &(desde, largo)) in rebanadas.iter().enumerate() {
        let siguiente = rebanadas.get(i + 1);
        // La unidad necesita saber dónde empieza la siguiente.
        if let Some(&(d, l)) = siguiente {
            c.extend_from_slice(&[SLICEADDR | 1, l.min(5), d]);
        }
        let ultima = u32::from(siguiente.is_none());
        // La rebanada entera, con su cabecera NAL y sus bytes de escape.
        c.extend_from_slice(&[BSD_OBJECT | 4, largo, desde, 0, 1 << 7 | ultima << 3, 0]);
    }
    c.push(MFX_WAIT);
    Ok(alloc::vec![Trabajo { ordenes: c, hueco }])
}
