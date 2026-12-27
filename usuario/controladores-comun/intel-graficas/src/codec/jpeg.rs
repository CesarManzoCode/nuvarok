//! JPEG (y MJPEG) de base, por `MFD_JPEG_BSD_OBJECT`: un solo barrido
//! entrelazado, 4:2:0 o 4:2:2, con salida NV12.

mod jpeg_tablas;

use alloc::format;
use alloc::vec::Vec;

use controlador::fallo::Fallo;
use controlador::familias::video::codec::Decodificar;

use super::almacen::Almacen;
use super::bits::mal;
use super::lote::Lote;
use super::mfx::{self, ZIGZAG, mfx};
use super::superficie::Forma;
use super::{Lector, Mesa, Salida};

/// El formato de salida NV12, igual en la orden de la imagen y en la superficie.
const SALIDA_NV12: u32 = 1;

#[derive(Clone, Copy, Default)]
struct Componente {
    id: u8,
    h: u8,
    v: u8,
    cuantizacion: u8,
    dc: u8,
    ac: u8,
}

/// Una tabla de Huffman: cuántos códigos hay de cada largo y sus valores.
#[derive(Clone)]
struct Huffman {
    cuentas: [u8; 16],
    valores: Vec<u8>,
}

#[derive(Default)]
struct Imagen {
    ancho: u32,
    alto: u32,
    componentes: [Componente; 3],
    cuantizacion: [Option<[u8; 64]>; 4],
    dc: [Option<Huffman>; 4],
    ac: [Option<Huffman>; 4],
    reinicio: u32,
    /// Los datos del barrido: desde dónde y cuántos bytes.
    datos: (usize, usize),
}

fn byte(d: &[u8], i: usize) -> Result<u8, Fallo> {
    d.get(i).copied().ok_or_else(|| mal("el JPEG se corta"))
}

fn dos(d: &[u8], i: usize) -> Result<u32, Fallo> {
    Ok(u32::from(byte(d, i)?) << 8 | u32::from(byte(d, i.saturating_add(1))?))
}

fn leer_cuantizacion(im: &mut Imagen, mut s: &[u8]) -> Result<(), Fallo> {
    while let Some((&cual, resto)) = s.split_first() {
        if cual >> 4 != 0 {
            return Err(Fallo::no_soportado("un JPEG con matrices de 16 bits"));
        }
        let valores = resto.get(..64).ok_or_else(|| mal("una matriz de cuantización cortada"))?;
        let mut en_filas = [0u8; 64];
        for (&sitio, &v) in ZIGZAG.iter().zip(valores) {
            en_filas[usize::from(sitio)] = v;
        }
        *im.cuantizacion.get_mut(usize::from(cual & 15)).ok_or_else(|| mal("una matriz de cuantización de más"))? = Some(en_filas);
        s = &resto[64..];
    }
    Ok(())
}

fn leer_huffman(im: &mut Imagen, mut s: &[u8]) -> Result<(), Fallo> {
    while let Some((&cual, resto)) = s.split_first() {
        let cuentas: [u8; 16] = resto.get(..16).and_then(|c| c.try_into().ok()).ok_or_else(|| mal("una tabla de Huffman cortada"))?;
        let n: usize = cuentas.iter().map(|&c| usize::from(c)).sum();
        let valores = resto.get(16..16 + n).ok_or_else(|| mal("una tabla de Huffman cortada"))?.to_vec();
        let tablas = match cual >> 4 {
            0 => &mut im.dc,
            1 => &mut im.ac,
            _ => return Err(mal("una clase de tabla de Huffman que no existe")),
        };
        *tablas.get_mut(usize::from(cual & 15)).ok_or_else(|| mal("una tabla de Huffman de más"))? = Some(Huffman { cuentas, valores });
        s = &resto[16 + n..];
    }
    Ok(())
}

fn leer_cuadro(im: &mut Imagen, s: &[u8]) -> Result<(), Fallo> {
    if byte(s, 0)? != 8 {
        return Err(Fallo::no_soportado("un JPEG de más de 8 bits"));
    }
    im.alto = dos(s, 1)?;
    im.ancho = dos(s, 3)?;
    let n = byte(s, 5)?;
    if n != 3 {
        return Err(Fallo::no_soportado(&format!("un JPEG de {n} componentes en NV12")));
    }
    for (i, c) in im.componentes.iter_mut().enumerate() {
        let muestreo = byte(s, 7 + 3 * i)?;
        *c = Componente { id: byte(s, 6 + 3 * i)?, h: muestreo >> 4, v: muestreo & 15, cuantizacion: byte(s, 8 + 3 * i)?, dc: 0, ac: 0 };
    }
    Ok(())
}

fn leer_barrido(im: &mut Imagen, s: &[u8]) -> Result<(), Fallo> {
    if byte(s, 0)? != 3 {
        return Err(Fallo::no_soportado("un JPEG con varios barridos"));
    }
    for i in 0..3 {
        let id = byte(s, 1 + 2 * i)?;
        let tablas = byte(s, 2 + 2 * i)?;
        let c = &mut im.componentes[i];
        if c.id != id {
            return Err(Fallo::no_soportado("un JPEG con el barrido en otro orden que el cuadro"));
        }
        c.dc = tablas >> 4;
        c.ac = tablas & 15;
    }
    Ok(())
}

fn leer(d: &[u8]) -> Result<Imagen, Fallo> {
    let mut im = Imagen::default();
    if dos(d, 0)? != 0xffd8 {
        return Err(mal("no empieza como un JPEG"));
    }
    let mut i = 2usize;
    loop {
        if byte(d, i)? != 0xff {
            return Err(mal(&format!("falta un marcador en el byte {i}")));
        }
        let marca = byte(d, i + 1)?;
        if marca == 0xff {
            i += 1;
            continue;
        }
        let largo = dos(d, i + 2)? as usize;
        let segmento = d.get(i + 4..i + 2 + largo.max(2)).ok_or_else(|| mal("un segmento cortado"))?;
        match marca {
            0xc0 | 0xc1 => leer_cuadro(&mut im, segmento)?,
            0xc2..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf => {
                return Err(Fallo::no_soportado("un JPEG progresivo, sin pérdida o aritmético"));
            }
            0xc4 => leer_huffman(&mut im, segmento)?,
            0xdb => leer_cuantizacion(&mut im, segmento)?,
            0xdd => im.reinicio = dos(segmento, 0)?,
            0xda => {
                if im.ancho == 0 || im.alto == 0 {
                    return Err(mal("un barrido sin cuadro antes"));
                }
                leer_barrido(&mut im, segmento)?;
                let desde = i + 2 + largo.max(2);
                let resto = d.get(desde..).unwrap_or(&[]);
                // Acaba en el primer marcador que no sea de reinicio ni relleno.
                let fin = resto.windows(2).position(|v| v[0] == 0xff && v[1] != 0 && v[1] != 0xff && !(0xd0..=0xd7).contains(&v[1]));
                if fin.and_then(|f| resto.get(f + 1)).is_some_and(|&m| m == 0xda) {
                    return Err(Fallo::no_soportado("un JPEG con varios barridos"));
                }
                im.datos = (desde, fin.unwrap_or(resto.len()));
                return Ok(im);
            }
            _ => {}
        }
        i += 2 + largo.max(2);
    }
}

/// El tipo de muestreo como lo pide el hardware y qué hay que submuestrear para
/// que salga 4:2:0: (tipo, en vertical, en horizontal).
fn muestreo(c: &[Componente; 3]) -> Result<(u32, bool, bool), Fallo> {
    let m = [(c[0].h, c[0].v), (c[1].h, c[1].v), (c[2].h, c[2].v)];
    Ok(match m {
        [(2, 2), (1, 1), (1, 1)] => (1, false, false),
        [(2, 1), (1, 1), (1, 1)] => (2, true, false),
        [(2, 2), (1, 2), (1, 2)] => (6, true, false),
        [(1, 2), (1, 1), (1, 1)] => (5, false, true),
        [(2, 2), (2, 1), (2, 1)] => (7, false, true),
        _ => return Err(Fallo::no_soportado(&format!("un JPEG con muestreo {m:?} en NV12"))),
    })
}

/// Junta los bytes en palabras, el primero en la parte baja.
fn empaquetar(palabras: &mut [u32], bytes: &[u8]) {
    for (i, &b) in bytes.iter().enumerate() {
        if let Some(p) = palabras.get_mut(i / 4) {
            *p |= u32::from(b) << (8 * (i % 4));
        }
    }
}

/// `MFX_JPEG_HUFF_TABLE_STATE`: el juego `cual` (0 luma, 1 crominancia).
fn huffman(l: &mut Lote, cual: usize, dc: Option<&Huffman>, ac: Option<&Huffman>) -> Result<(), Fallo> {
    let (dc_cuentas, dc_valores) = match dc {
        Some(t) => (&t.cuentas, &t.valores[..]),
        None => (&jpeg_tablas::DC_CUENTAS[cual], &jpeg_tablas::DC_VALORES[cual][..]),
    };
    let (ac_cuentas, ac_valores) = match ac {
        Some(t) => (&t.cuentas, &t.valores[..]),
        None => (&jpeg_tablas::AC_CUENTAS[cual], &jpeg_tablas::AC_VALORES[cual][..]),
    };
    if dc_cuentas[12..].iter().any(|&c| c != 0) || dc_valores.len() > 12 || ac_valores.len() > 162 {
        return Err(Fallo::no_soportado("una tabla de Huffman más grande que las del hardware"));
    }
    let o = l.orden(mfx(7, 0, 2), 53);
    o[1] = cual as u32;
    empaquetar(&mut o[2..5], &dc_cuentas[..12]);
    empaquetar(&mut o[5..8], dc_valores);
    empaquetar(&mut o[8..12], ac_cuentas);
    empaquetar(&mut o[12..53], ac_valores);
    Ok(())
}

pub(crate) struct Jpeg {
    almacen: Almacen<()>,
}

impl Jpeg {
    pub fn nuevo() -> Jpeg {
        Jpeg { almacen: Almacen::nuevo() }
    }
}

impl Lector for Jpeg {
    fn cuadro(&mut self, mesa: &mut Mesa<'_>, c: &Decodificar<'_>, flujo: u64, l: &mut Lote) -> Result<Salida, Fallo> {
        let im = leer(c.datos)?;
        if im.ancho > 8192 || im.alto > 8192 {
            return Err(mal(&format!("un JPEG de {}×{}", im.ancho, im.alto)));
        }
        let comp = &im.componentes;
        let (tipo, en_vertical, en_horizontal) = muestreo(comp)?;
        // Los bloques de 8×8 que cubren el cuadro, en MCU enteras.
        let (bloques_ancho, bloques_alto) = if tipo == 5 {
            (im.ancho.div_ceil(8), im.alto.div_ceil(8))
        } else {
            (im.ancho.div_ceil(16) * 2, im.alto.div_ceil(16) * 2)
        };
        let forma = Forma { ancho: im.ancho.next_multiple_of(16), alto: im.alto.next_multiple_of(16), bytes: 1 };
        self.almacen.cambiar_forma(mesa, forma);
        self.almacen.podar(mesa, c.destino, &[]);
        let va = self.almacen.tomar(mesa, c.destino, 0)?.superficie.ggtt;

        mfx::despertar_pozo(l, mesa.chip, true);
        mfx::modo(l, mfx::JPEG, true, false);
        mfx::superficie(l, &forma, SALIDA_NV12, false, forma.filas());
        mfx::buferes(l, mesa.chip, &mfx::Direcciones { antes_del_filtro: va, ..Default::default() });

        let o = l.orden(mfx(7, 0, 0), 3);
        o[1] = tipo | SALIDA_NV12 << 8 | u32::from(en_vertical) << 17 | u32::from(en_horizontal) << 18;
        o[2] = (bloques_alto - 1) << 16 | (bloques_ancho - 1);

        for (i, componente) in comp.iter().enumerate() {
            let m = im.cuantizacion.get(usize::from(componente.cuantizacion)).and_then(|m| m.as_ref());
            mfx::matriz(l, i as u32, m.ok_or_else(|| mal("falta una matriz de cuantización"))?);
        }

        mfx::flujo(l, flujo);

        // El hardware tiene dos juegos: el de luma y el de las dos crominancias.
        if (comp[1].dc, comp[1].ac) != (comp[2].dc, comp[2].ac) {
            return Err(Fallo::no_soportado("un JPEG con tablas distintas para Cb y Cr"));
        }
        for (juego, componente) in [&comp[0], &comp[1]].into_iter().enumerate() {
            let dc = im.dc.get(usize::from(componente.dc)).and_then(|t| t.as_ref());
            let ac = im.ac.get(usize::from(componente.ac)).and_then(|t| t.as_ref());
            huffman(l, juego, dc, ac)?;
        }

        let (h, v) = (u32::from(comp[0].h), u32::from(comp[0].v));
        let mcu = im.ancho.div_ceil(8 * h).saturating_mul(im.alto.div_ceil(8 * v));
        let o = l.orden(mfx(7, 1, 8), 6);
        o[1] = im.datos.1 as u32;
        o[2] = im.datos.0 as u32;
        // Entrelazado, con los tres componentes en el barrido.
        o[4] = 1 << 30 | 7 << 27 | (mcu & 0x03ff_ffff);
        o[5] = im.reinicio & 0xffff;
        Ok(Salida { va, forma, ancho: im.ancho, alto: im.alto })
    }

    fn soltar(&mut self, mesa: &mut Mesa<'_>) {
        self.almacen.vaciar(mesa);
    }
}
