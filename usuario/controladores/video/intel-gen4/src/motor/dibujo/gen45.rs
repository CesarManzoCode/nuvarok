//! El estado 3D de i965, G45 y Ironlake (gen 4 y 5): unidades fijas descritas
//! en memoria, con sombreadores propios de recorte (CLIP) y de preparación de
//! triángulos (SF) además de los de vértices y píxeles, y las constantes en el
//! CURBE. Solo lo usan las operaciones 2D del servicio: estas generaciones no
//! tienen espacios propios, así que no dibujan para los programas.
//!
//! Todas las bases de estado quedan en 0 y cada puntero es la dirección en la
//! GGTT, como en los lotes capturados.

use alloc::vec::Vec;

use controlador::familias::video::cuadro::Mezcla;
use controlador::{Causa, Fallo};

use super::Paquete;
use super::estado::*;
use crate::chip::Plataforma;

/// Lo que cambia de un chip a otro en el estado de las unidades.
struct Unidades {
    vs: [u32; 2],
    vs_hilos: u32,
    clip: [u32; 2],
    sf: [u32; 2],
    wm_hilos: u32,
    /// Las dos palabras de `URB_FENCE`.
    cercas: [u32; 2],
}

const I965: Unidades = Unidades {
    vs: [0x0004_0000, 0x0600_1001],
    vs_hilos: 0x1e09_0000,
    clip: [0x0208_5000, 0x1d40_0000],
    sf: [0x0e18_4000, 0x4c00_2808],
    wm_hilos: 0x3e0d_0001,
    cercas: [0x0641_4040, 0x1000_0084],
};

const G4X: Unidades = Unidades {
    vs: [0x0004_0000, 0x0600_1001],
    vs_hilos: 0x3e0a_0000,
    clip: [0x0208_5000, 0x1f00_0000],
    sf: [0x0e18_4000, 0x4c00_6808],
    wm_hilos: 0x620d_0001,
    cercas: [0x0a42_4080, 0x1800_00c4],
};

const IRONLAKE: Unidades = Unidades {
    vs: [0x8004_0000, 0x0600_1001],
    vs_hilos: 0x7e09_0000,
    clip: [0x1e08_5000, 0x1d00_a000],
    sf: [0x5e19_8000, 0x4c00_6808],
    wm_hilos: 0x8e0d_0001,
    cercas: [0x1244_4100, 0x4000_01e4],
};

fn superficie(h: &mut Hoja, i: &Imagen, mezcla: bool) -> Result<u32, Fallo> {
    let en = h.poner(
        &[
            // En gen 4 y 5 la mezcla se enciende también en la superficie.
            1 << 29 | i.formato << 18 | u32::from(mezcla) << 13,
            i.direccion as u32,
            i.alto.saturating_sub(1) << 19 | i.ancho.saturating_sub(1) << 6,
            i.paso.saturating_sub(1) << 3,
            0,
            0,
        ],
        32,
    )?;
    Ok(h.direccion(en) as u32)
}

/// Escribe `datos` en la hoja y da su dirección en la GGTT.
fn en_ggtt(h: &mut Hoja, datos: &[u32], alinear: u32) -> Result<u32, Fallo> {
    let en = h.poner(datos, alinear)?;
    Ok(h.direccion(en) as u32)
}

pub fn emitir(
    c: &mut Vec<u32>,
    h: &mut Hoja,
    plataforma: Plataforma,
    paquete: &Paquete,
    t: &Trabajo,
) -> Result<(), Fallo> {
    let nuevo = plataforma != Plataforma::I965;
    let ilk = plataforma == Plataforma::Ironlake;
    let u = match plataforma {
        Plataforma::I965 => &I965,
        Plataforma::G4x => &G4X,
        _ => &IRONLAKE,
    };
    let [d] = t.dibujos.as_slice() else {
        return Err(Fallo::nuevo(Causa::Argumento, "en gen 4 y 5 cada trabajo lleva un dibujo"));
    };
    if d.texturas.is_empty() || d.indices.is_some() || d.profundidad.is_some() {
        return Err(Fallo::no_soportado("en gen 4 y 5, dibujos sin textura, con índices o con profundidad"));
    }
    if !matches!(d.mezcla, Mezcla::Ninguna | Mezcla::Premultiplicada) {
        return Err(Fallo::no_soportado("en gen 4 y 5, otra mezcla que la premultiplicada"));
    }
    let mezcla = d.mezcla != Mezcla::Ninguna;
    let p = paquete.programa(d.programa)?;
    let base = h.direccion(0) as u32;
    let nucleo = |desplazamiento: u32, bloques: u32| base.wrapping_add(desplazamiento) | bloques << 1;

    // Ventanas y muestreadores.
    // La ventana de SF lleva detrás el rectángulo de recorte.
    let v = ventana(&d.encuadre).map(f32::to_bits);
    let r = &d.recorte;
    let sfvp = en_ggtt(h, &[v[0], v[1], v[2], v[3], v[4], v[5], r.y0 << 16 | r.x0, r.y1 << 16 | r.x1], 32)?;
    let clipvp = h.flotantes(&[-64.0, 64.0, -64.0, 64.0], 32)?;
    let clipvp = h.direccion(clipvp) as u32;
    let ccvp = h.flotantes(&limites_z(&d.encuadre), 32)?;
    let ccvp = h.direccion(ccvp) as u32;
    let borde = en_ggtt(h, &[0; 8], 32)?;
    let lineal = u32::from(d.bilineal);
    let b = d.borde;
    let uno = [
        1 << 28 | lineal << 17 | lineal << 14,
        0x0034_0000 | b << 6 | b << 3 | b,
        borde,
        if d.bilineal { 0x3f << 13 } else { 0 },
    ];
    let mut dos = [0u32; 8];
    for (i, v) in dos.iter_mut().enumerate() {
        *v = uno.get(i % 4).copied().unwrap_or(0);
    }
    let muestreadores = en_ggtt(h, &dos, 32)?;

    // Las unidades. VS, CLIP, SF, WM y CC.
    let vs = en_ggtt(h, &[nucleo(p.vs, p.vs_grf), u.vs[0], 0, u.vs[1], u.vs_hilos, 0, 1], 32)?;
    let clip = en_ggtt(
        h,
        &[
            nucleo(p.clip, p.clip_grf),
            0x8001_0000,
            0,
            0x0000_1801,
            u.clip[0],
            u.clip[1],
            clipvp,
            (-1.0f32).to_bits(),
            1.0f32.to_bits(),
            (-1.0f32).to_bits(),
            1.0f32.to_bits(),
        ],
        32,
    )?;
    let sf = en_ggtt(
        h,
        &[nucleo(p.sf, p.sf_grf), 0x0001_0000, 0, 0x0000_1013, u.sf[0], sfvp | 2, 0x2213_1000, u.sf[1]],
        32,
    )?;
    let pixeles = nucleo(p.ps, p.ps_grf);
    let extra = if ilk { base.wrapping_add(p.ps) } else { 0 };
    let wm = en_ggtt(
        h,
        &[pixeles, 0x0000_0100 | d.superficies() << 18, 0, 0x0000_3002, muestreadores, u.wm_hilos, 0, 0, extra, extra, 0],
        32,
    )?;
    let banderas = if mezcla { 0x0000_9000 } else { 0x0000_8000 };
    let cc = en_ggtt(h, &[0x1000_1000, 0, 0x0000_1000, banderas, ccvp, 0x8000_00cc, 0x0198_0000, 0], 64)?;

    let mut tabla = Vec::with_capacity(3);
    tabla.push(superficie(h, &t.destino, mezcla)?);
    for i in &d.texturas {
        tabla.push(superficie(h, i, false)?);
    }
    let tabla = en_ggtt(h, &tabla, 32)?;
    // El CURBE va de 64 en 64 bytes: dos tramos para los 80 de las constantes.
    let mut curbe = [0u32; 32];
    for (a, b) in curbe.iter_mut().zip(d.constantes) {
        *a = b;
    }
    let curbe = en_ggtt(h, &curbe, 64)?;
    let (vertices, largo) = h.vertices(&d.vertices)?;

    // El lote.
    c.push(0x0200_0000);
    c.push(if nuevo { 0x6904_0000 } else { 0x6104_0000 });
    c.extend_from_slice(&[0x6102_0000, 0]);
    if nuevo {
        c.extend_from_slice(&[0x790a_0001, 0, 0]);
    }
    if ilk {
        c.extend_from_slice(&[0x6101_0006, 1, 1, 1, 1, 0xffff_f001, 1, 1]);
    } else {
        c.extend_from_slice(&[0x6101_0004, 1, 1, 1, 0xffff_f001, 1]);
    }
    c.push(if nuevo { 0x680b_0001 } else { 0x780b_0001 });
    c.extend_from_slice(&[0x7901_0003, 0, 0, 0, 0]);
    c.extend_from_slice(&[0x7801_0004, 0, 0, 0, 0, tabla]);
    // Sin profundidad: superficie nula.
    if nuevo {
        c.extend_from_slice(&[0x7905_0004, 0xe004_0000, 0, 0, 0, 0]);
    } else {
        c.extend_from_slice(&[0x7905_0003, 0xe004_0000, 0, 0, 0]);
    }
    if ilk {
        c.push(0x0200_0000);
    }
    // El bit 0 del puntero de CLIP lo enciende.
    c.extend_from_slice(&[0x7800_0005, vs, 0, clip | 1, sf, wm, cc]);
    // `URB_FENCE` no puede cruzar una línea de caché de 64 bytes.
    while c.len() % 16 > 13 {
        c.push(0);
    }
    let [una, otra] = u.cercas;
    c.extend_from_slice(&[0x6000_3f01, una, otra]);
    c.extend_from_slice(&[0x6001_0000, 0x0000_0014]);
    rectangulo(c, &t.destino);
    let ultimo = if ilk {
        vertices.wrapping_add(largo).wrapping_sub(1) as u32
    } else {
        d.cuenta.saturating_sub(1)
    };
    c.extend_from_slice(&[0x7808_0003, 40, vertices as u32, ultimo, 0]);
    // Ironlake no lleva el destino de cada elemento en la segunda palabra.
    let destino = |n: u32| if ilk { 0 } else { n };
    c.extend_from_slice(&[0x7809_0005, 1 << 26, 0x1111_0000, 1 << 26 | 16, 0x1111_0000 | destino(4)]);
    c.extend_from_slice(&[1 << 26 | R32G32_FLOAT << 16 | 32, 0x1123_0000 | destino(8)]);
    c.extend_from_slice(&[if nuevo { 0x7a00_0402 } else { 0x7a00_0002 }, 0, 0, 0]);
    c.extend_from_slice(&[0x6002_0100, curbe | 1]);
    c.extend_from_slice(&[0x7b00_1004, d.cuenta, 0, 1, 0, 0]);
    Ok(())
}
