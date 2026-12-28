//! JPEG de línea base (ITU-T T.81), de Ivy Bridge a Broadwell: el módulo lee
//! los segmentos; la unidad, los datos codificados de cada barrido.
//!
//! La unidad escribe tres planas en mosaico Y (luma, Cb y Cr). Al cliente se le
//! da NV12: la imagen se pasa a lineal con el motor de copia y la crominancia
//! la entrelaza el procesador.
//!
//! Se admiten 4:2:0 y grises. Los demás muestreos no salen en NV12 sin
//! reducir la crominancia.

use alloc::vec::Vec;

use controlador::familias::video::Decodificar;
use controlador::Fallo;
use video_flujo::h264::ZIGZAG_8;

use super::{
    Direcciones, Estado as De, Interno, MFX_WAIT, NORMA_H264, NORMA_JPEG, Ordenes, REFERENCIAS, SALIDA_SIN_FILTRO, SURFACE_STATE,
    Sesion, Trabajo, cabecera, leido, matriz,
};
use crate::memoria::Bufers;
use crate::mmio::Mmio;
use crate::motor::{Motores, PLAZO_US};

const PIC_STATE: u32 = 0x7700_0000;
const HUFF_TABLE_STATE: u32 = 0x7702_0000;
const BSD_OBJECT: u32 = 0x7728_0000;

const AVC_IMG_STATE: u32 = 0x7100_0000;
const AVC_DIRECTMODE_STATE: u32 = 0x7102_0000;
const AVC_SLICE_STATE: u32 = 0x7103_0000;
const AVC_BSD_OBJECT: u32 = 0x7128_0000;

/// Lo más que puede traer una imagen.
const BARRIDOS: usize = 16;

/// El cuadro de 16×16 que Ivy Bridge y Haswell decodifican antes de cada
/// JPEG: sin él la unidad puede quedarse colgada. Es una rebanada I de H.264
/// cuyos macrobloques empiezan en el bit 40, con QP 28.
const PREVIO: [u8; 14] = [0x65, 0xb8, 0x40, 0x32, 0x13, 0xfd, 0x06, 0x6c, 0xfc, 0x0a, 0x50, 0x71, 0x5c, 0x00];
const PREVIO_BIT: u32 = 40;
const PREVIO_QP: u32 = 28;
/// Dónde queda cada cosa del previo en su búfer: la imagen, las filas intra,
/// de BSD y de MPR y los datos.
const PREVIO_IMAGEN: u64 = 0;
const PREVIO_INTRA: u64 = 8192;
const PREVIO_BSD: u64 = 16384;
const PREVIO_MPR: u64 = 28672;
const PREVIO_DATOS: u64 = 36864;
const PREVIO_BYTES: u64 = 40960;

#[derive(Clone, Copy)]
struct Componente {
    id: u8,
    horizontal: u32,
    vertical: u32,
    tabla_q: usize,
}

#[derive(Clone, PartialEq, Eq)]
struct Huffman {
    /// Cuántos códigos hay de cada largo, de 1 a 16 bits.
    cuantos: [u8; 16],
    valores: Vec<u8>,
}

/// Un barrido: sus componentes y dónde están sus datos.
struct Barrido {
    /// Máscara de componentes, por su posición en la imagen.
    mascara: u32,
    componentes: u32,
    reinicio: u32,
    desde: u32,
    largo: u32,
    /// Bloques mínimos codificados que trae.
    mcus: u32,
}

struct Imagen {
    ancho: u32,
    alto: u32,
    componentes: Vec<Componente>,
    cuantizacion: [Option<[u8; 64]>; 4],
    /// Las parejas (continua, alterna) de luma y de crominancia.
    huffman: [Option<(Huffman, Huffman)>; 2],
    barridos: Vec<Barrido>,
}

/// Lo que una sesión recuerda entre cuadros.
#[derive(Default)]
pub struct Estado {
    gris: bool,
    /// Las planas ya fuera del mosaico.
    pub(super) lineal: Option<Interno>,
}

/// La forma de las planas en mosaico: el paso y las líneas de cada una.
#[derive(Clone, Copy)]
struct Planas {
    paso: u32,
    luma: u32,
    croma: u32,
}

impl Planas {
    fn de(ancho: u32, alto: u32) -> Planas {
        Planas {
            paso: ancho.next_multiple_of(16).next_multiple_of(128),
            luma: alto.next_multiple_of(32),
            croma: alto.div_ceil(2).next_multiple_of(32),
        }
    }

    fn lineas(&self) -> u32 {
        self.luma + 2 * self.croma
    }

    fn bytes(&self) -> u64 {
        u64::from(self.paso) * u64::from(self.lineas())
    }
}

fn corta() -> Fallo {
    leido("la imagen JPEG está cortada")
}

fn byte(d: &[u8], i: usize) -> Result<u8, Fallo> {
    d.get(i).copied().ok_or_else(corta)
}

fn palabra(d: &[u8], i: usize) -> Result<u32, Fallo> {
    Ok(u32::from(byte(d, i)?) << 8 | u32::from(byte(d, i + 1)?))
}

/// Las tablas de cuantización de un segmento DQT, en orden de filas.
fn cuantizacion(s: &[u8], tablas: &mut [Option<[u8; 64]>; 4]) -> Result<(), Fallo> {
    let mut i = 0;
    while i < s.len() {
        let q = byte(s, i)?;
        if q >> 4 != 0 {
            return Err(leido("no soportado: JPEG con cuantización de 16 bits"));
        }
        let valores = s.get(i + 1..i + 65).ok_or_else(corta)?;
        let mut m = [0u8; 64];
        for (v, &p) in valores.iter().zip(&ZIGZAG_8) {
            if let Some(d) = m.get_mut(usize::from(p)) {
                *d = *v;
            }
        }
        let t = tablas.get_mut(usize::from(q & 0xf)).ok_or_else(|| leido("tabla de cuantización JPEG imposible"))?;
        *t = Some(m);
        i += 65;
    }
    Ok(())
}

/// Las tablas de Huffman de un segmento DHT: [continua, alterna][número].
fn huffman(s: &[u8], tablas: &mut [[Option<Huffman>; 2]; 2]) -> Result<(), Fallo> {
    let mut i = 0;
    while i < s.len() {
        let q = byte(s, i)?;
        let cuantos: [u8; 16] = s.get(i + 1..i + 17).and_then(|c| c.try_into().ok()).ok_or_else(corta)?;
        let total: usize = cuantos.iter().map(|&n| usize::from(n)).sum();
        let valores = s.get(i + 17..i + 17 + total).ok_or_else(corta)?.to_vec();
        let (clase, numero) = (usize::from(q >> 4), usize::from(q & 0xf));
        // La unidad admite 12 códigos continuos, de hasta 12 bits, y 162
        // alternos; y dos tablas de cada clase.
        let cabe = match clase {
            0 => total <= 12 && cuantos.iter().skip(12).all(|&n| n == 0),
            _ => total <= 162,
        };
        if !cabe {
            return Err(leido("no soportado: una tabla de Huffman JPEG mayor que las de la unidad"));
        }
        let t = tablas
            .get_mut(clase)
            .and_then(|c| c.get_mut(numero))
            .ok_or_else(|| leido("no soportado: JPEG con más de dos tablas de Huffman por clase"))?;
        *t = Some(Huffman { cuantos, valores });
        i += 17 + total;
    }
    Ok(())
}

/// El marco de la imagen (SOF0 o SOF1 de 8 bits).
fn marco(s: &[u8], imagen: &mut Imagen) -> Result<(), Fallo> {
    if byte(s, 0)? != 8 {
        return Err(leido("no soportado: JPEG que no sea de 8 bits"));
    }
    imagen.alto = palabra(s, 1)?;
    imagen.ancho = palabra(s, 3)?;
    let n = usize::from(byte(s, 5)?);
    if n != 1 && n != 3 {
        return Err(leido("no soportado: JPEG que no tenga una o tres componentes"));
    }
    for k in 0..n {
        let i = 6 + 3 * k;
        let factores = byte(s, i + 1)?;
        imagen.componentes.push(Componente {
            id: byte(s, i)?,
            horizontal: u32::from(factores >> 4),
            vertical: u32::from(factores & 0xf),
            tabla_q: usize::from(byte(s, i + 2)? & 3),
        });
    }
    if n == 3 {
        let factores: Vec<(u32, u32)> = imagen.componentes.iter().map(|c| (c.horizontal, c.vertical)).collect();
        if factores != [(2, 2), (1, 1), (1, 1)] {
            return Err(leido("no soportado: JPEG que no sea 4:2:0 (la salida es NV12)"));
        }
    }
    Ok(())
}

/// La cabecera de un barrido (SOS) y sus datos, que empiezan en `desde`.
fn barrido(
    s: &[u8],
    imagen: &mut Imagen,
    tablas: &[[Option<Huffman>; 2]; 2],
    reinicio: u32,
    datos: &[u8],
    desde: usize,
) -> Result<usize, Fallo> {
    let n = usize::from(byte(s, 0)?);
    if n != 1 && n != imagen.componentes.len() {
        return Err(leido("no soportado: un barrido JPEG con parte de las componentes"));
    }
    let mut mascara = 0;
    let mut unica = 0;
    for k in 0..n {
        let id = byte(s, 1 + 2 * k)?;
        let cual = imagen.componentes.iter().position(|c| c.id == id).ok_or_else(|| leido("un barrido JPEG sin componente"))?;
        let elegidas = byte(s, 2 + 2 * k)?;
        let dc = tablas[0].get(usize::from(elegidas >> 4)).and_then(Option::as_ref);
        let ac = tablas[1].get(usize::from(elegidas & 0xf)).and_then(Option::as_ref);
        let (Some(dc), Some(ac)) = (dc, ac) else { return Err(leido("un barrido JPEG pide una tabla que no llegó")) };
        // La unidad tiene una pareja para la luma y otra para las dos cromas.
        let pareja = (dc.clone(), ac.clone());
        let destino = &mut imagen.huffman[usize::from(cual != 0)];
        if destino.as_ref().is_some_and(|p| *p != pareja) {
            return Err(leido("no soportado: JPEG con tablas de Huffman distintas para Cb y Cr"));
        }
        *destino = Some(pareja);
        mascara |= 1 << cual;
        unica = cual;
    }
    // Los datos terminan en la primera marca que no sea de reinicio.
    let mut fin = desde;
    while let Some(&b) = datos.get(fin) {
        if b == 0xff && !matches!(datos.get(fin + 1), Some(0x00 | 0xd0..=0xd7 | 0xff)) {
            break;
        }
        fin += 1;
    }
    let (w, h) = (imagen.ancho, imagen.alto);
    let mcus = if n > 1 {
        w.div_ceil(16) * h.div_ceil(16)
    } else if unica == 0 {
        w.div_ceil(8) * h.div_ceil(8)
    } else {
        w.div_ceil(2).div_ceil(8) * h.div_ceil(2).div_ceil(8)
    };
    if imagen.barridos.len() >= BARRIDOS {
        return Err(leido("no soportado: JPEG con demasiados barridos"));
    }
    imagen.barridos.push(Barrido {
        mascara,
        componentes: n as u32,
        reinicio,
        desde: desde as u32,
        largo: (fin - desde) as u32,
        mcus,
    });
    Ok(fin)
}

fn leer(d: &[u8]) -> Result<Imagen, Fallo> {
    if d.get(..2) != Some(&[0xff, 0xd8]) {
        return Err(leido("los datos no son una imagen JPEG"));
    }
    let mut imagen = Imagen {
        ancho: 0,
        alto: 0,
        componentes: Vec::new(),
        cuantizacion: [None; 4],
        huffman: [None, None],
        barridos: Vec::new(),
    };
    let mut tablas: [[Option<Huffman>; 2]; 2] = [[None, None], [None, None]];
    let mut reinicio = 0;
    let mut i = 2;
    while i < d.len() {
        if byte(d, i)? != 0xff {
            i += 1;
            continue;
        }
        let marca = byte(d, i + 1)?;
        match marca {
            0xff => {
                i += 1;
                continue;
            }
            0xd9 => break,
            0x00 | 0x01 | 0xd0..=0xd8 => {
                i += 2;
                continue;
            }
            _ => {}
        }
        let largo = palabra(d, i + 2)? as usize;
        let s = d.get(i + 4..i + 2 + largo).ok_or_else(corta)?;
        i += 2 + largo;
        match marca {
            0xc0 | 0xc1 => marco(s, &mut imagen)?,
            0xc2..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf => {
                return Err(leido("no soportado: JPEG progresivo, sin pérdida o aritmético"));
            }
            0xc4 => huffman(s, &mut tablas)?,
            0xdb => cuantizacion(s, &mut imagen.cuantizacion)?,
            0xdd => reinicio = palabra(s, 0)?,
            0xda => {
                if imagen.componentes.is_empty() {
                    return Err(leido("un barrido JPEG antes del marco"));
                }
                i = barrido(s, &mut imagen, &tablas, reinicio, d, i)?;
            }
            _ => {}
        }
    }
    if imagen.barridos.is_empty() {
        return Err(leido("la imagen JPEG no trae ningún barrido"));
    }
    Ok(imagen)
}

/// El previo de Ivy Bridge y Haswell.
fn previo(c: &mut Vec<u32>, ordenes: Ordenes, base: u64) {
    let marco = super::Marco { ancho: 1, alto: 1 };
    let d = Direcciones {
        destino: base + PREVIO_IMAGEN,
        referencias: [0; REFERENCIAS],
        fila_intra: base + PREVIO_INTRA,
        fila_filtro: 0,
        fila_bsd: base + PREVIO_BSD,
        fila_mpr: base + PREVIO_MPR,
        planos: 0,
        datos: base + PREVIO_DATOS,
    };
    cabecera(c, ordenes, NORMA_H264, SALIDA_SIN_FILTRO, &marco, &d);
    let largo: u32 = if ordenes == Ordenes::Ivy { 16 } else { 17 };
    let desde = c.len();
    // Un macrobloque, 4:2:0, CABAC, solo cuadros.
    c.extend_from_slice(&[AVC_IMG_STATE | (largo - 2), 0, 0, 0, 1 << 10 | 1 << 7 | 1 << 2]);
    c.resize(desde + largo as usize, 0);
    let vectores: u32 = if ordenes == Ordenes::Ivy { 69 } else { 71 };
    let desde = c.len();
    c.push(AVC_DIRECTMODE_STATE | (vectores - 2));
    c.resize(desde + vectores as usize, 0);
    // Una rebanada I, la última, sin filtro.
    c.extend_from_slice(&[AVC_SLICE_STATE | 9, 2, 0, 1 << 27 | PREVIO_QP << 16, 0, 1 << 16, 1 << 19, 0, 0, 0, 0]);
    let donde = (PREVIO_BIT >> 3) << 16 | 1 << 3 | (PREVIO_BIT & 7);
    c.extend_from_slice(&[AVC_BSD_OBJECT | 4, PREVIO.len() as u32, 0, 0, donde, 0]);
    c.push(MFX_WAIT);
}

/// Las órdenes de la imagen.
pub fn preparar(
    s: &mut Sesion,
    regs: &Mmio,
    bufers: &mut Bufers,
    cuadro: &Decodificar<'_>,
    datos: u64,
) -> Result<Vec<Trabajo>, Fallo> {
    let ordenes = s.ordenes;
    let imagen = leer(cuadro.datos)?;
    let (ancho, alto) = (imagen.ancho, imagen.alto);
    if (ancho, alto) != (s.ancho, s.alto) {
        return Err(leido("el tamaño de la imagen no es el del códec"));
    }
    let planas = Planas::de(ancho, alto);
    let destino = {
        let donde = s.imagenes.get_mut(0).ok_or_else(|| Fallo::protocolo("la sesión de JPEG no tiene imagen"))?;
        Interno::asegurar(donde, regs, bufers, planas.bytes())?.direccion
    };
    let gris = imagen.componentes.len() == 1;
    let De::Jpeg(estado) = &mut s.estado else { return Err(Fallo::protocolo("la sesión no es de JPEG")) };
    estado.gris = gris;

    let mut c = Vec::with_capacity(1024);
    if matches!(ordenes, Ordenes::Ivy | Ordenes::Haswell) {
        let auxiliar = Interno::asegurar(&mut s.filas, regs, bufers, PREVIO_BYTES)?;
        let cpu = bufers.dar_mut(auxiliar.id)?.cpu()?;
        // SEGURIDAD: el búfer propio mide PREVIO_BYTES y los datos caben desde
        // PREVIO_DATOS.
        unsafe { core::ptr::copy_nonoverlapping(PREVIO.as_ptr(), (cpu + PREVIO_DATOS as usize) as *mut u8, PREVIO.len()) };
        previo(&mut c, ordenes, auxiliar.direccion);
    }
    let d = Direcciones {
        destino,
        referencias: [0; REFERENCIAS],
        fila_intra: 0,
        fila_filtro: 0,
        fila_bsd: 0,
        fila_mpr: 0,
        planos: 0,
        datos,
    };
    cabecera(&mut c, ordenes, NORMA_JPEG, SALIDA_SIN_FILTRO, &s.marco, &d);
    // Sus superficies no son como las del video: tres planas sin entrelazar.
    let formato = if gris { 12 } else { 4 };
    c.extend_from_slice(&[
        SURFACE_STATE | 4,
        0,
        (alto - 1) << 18 | (ancho - 1) << 4,
        formato << 28 | (planas.paso - 1) << 3 | 1 << 1 | 1,
        planas.luma,
        planas.luma + planas.croma,
    ]);

    let (bloques_x, bloques_y) =
        if gris { (ancho.div_ceil(8), alto.div_ceil(8)) } else { (ancho.div_ceil(16) * 2, alto.div_ceil(16) * 2) };
    c.extend_from_slice(&[PIC_STATE | 1, u32::from(!gris), (bloques_y - 1) << 16 | (bloques_x - 1)]);
    for (cual, comp) in (0u32..).zip(&imagen.componentes) {
        let m = imagen
            .cuantizacion
            .get(comp.tabla_q)
            .and_then(Option::as_ref)
            .ok_or_else(|| leido("una componente JPEG pide una tabla que no llegó"))?;
        matriz(&mut c, cual, m);
    }
    for (cual, pareja) in (0u32..).zip(&imagen.huffman) {
        let Some((dc, ac)) = pareja else { continue };
        // Las cuentas continuas (12), sus valores (12), las alternas (16) y
        // sus valores (162, con relleno hasta 164).
        let mut bytes = [0u8; 204];
        let (a, resto) = bytes.split_at_mut(12);
        a.iter_mut().zip(&dc.cuantos).for_each(|(d, v)| *d = *v);
        let (b, resto) = resto.split_at_mut(12);
        b.iter_mut().zip(&dc.valores).for_each(|(d, v)| *d = *v);
        let (cuentas, valores) = resto.split_at_mut(16);
        cuentas.copy_from_slice(&ac.cuantos);
        valores.iter_mut().zip(&ac.valores).for_each(|(d, v)| *d = *v);
        c.extend_from_slice(&[HUFF_TABLE_STATE | 51, cual]);
        c.extend(bytes.as_chunks::<4>().0.iter().map(|p| u32::from_le_bytes(*p)));
    }
    for b in &imagen.barridos {
        c.extend_from_slice(&[
            BSD_OBJECT | 4,
            b.largo,
            b.desde,
            0,
            u32::from(b.componentes != 1) << 30 | b.mascara << 27 | (b.mcus & 0x03ff_ffff),
            b.reinicio,
        ]);
    }
    c.push(MFX_WAIT);
    Ok(alloc::vec![Trabajo { ordenes: c, hueco: 0 }])
}

/// Pasa las planas decodificadas al búfer NV12 del cliente y da la valla.
pub fn sacar(
    s: &mut Sesion,
    regs: &Mmio,
    bufers: &mut Bufers,
    motores: &mut Motores,
    cliente: u32,
    paso: u32,
) -> Result<u64, Fallo> {
    let (ancho, alto) = (s.ancho, s.alto);
    let planas = Planas::de(ancho, alto);
    let origen = s
        .imagenes
        .first()
        .copied()
        .flatten()
        .ok_or_else(|| Fallo::protocolo("no hay imagen decodificada"))?;
    let De::Jpeg(estado) = &mut s.estado else { return Err(Fallo::protocolo("la sesión no es de JPEG")) };
    let gris = estado.gris;
    let lineal = Interno::asegurar(&mut estado.lineal, regs, bufers, planas.bytes())?;
    let trabajo = motores.aplanar(
        regs,
        bufers,
        (lineal.direccion, planas.paso),
        (origen.direccion, planas.paso),
        planas.lineas(),
    )?;
    motores.esperar(regs, trabajo, PLAZO_US)?;

    let de = bufers.dar_mut(lineal.id)?.cpu()?;
    let a = bufers.dar_mut(cliente)?.cpu()?;
    let (paso, paso_de) = (paso as usize, planas.paso as usize);
    let (ancho, alto) = (ancho as usize, alto as usize);
    for y in 0..alto {
        // SEGURIDAD: las líneas caen dentro de los dos búferes: el del cliente
        // se comprobó que mide `paso` por las líneas de una imagen NV12 de
        // `ancho`×`alto`, y el lineal, las tres planas.
        unsafe { core::ptr::copy_nonoverlapping((de + y * paso_de) as *const u8, (a + y * paso) as *mut u8, ancho) };
    }
    let (cb, cr) = (planas.luma as usize, (planas.luma + planas.croma) as usize);
    let mut linea = alloc::vec![0x80u8; ancho.div_ceil(2) * 2];
    for y in 0..alto.div_ceil(2) {
        if !gris {
            for (x, par) in linea.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                // SEGURIDAD: `x` es menor que la mitad del ancho y `y` que la
                // mitad del alto: caen en las planas de Cb y Cr.
                unsafe {
                    par[0] = core::ptr::read((de + (cb + y) * paso_de + x) as *const u8);
                    par[1] = core::ptr::read((de + (cr + y) * paso_de + x) as *const u8);
                }
            }
        }
        // SEGURIDAD: como arriba: la línea de crominancia `y` del destino.
        unsafe {
            core::ptr::copy_nonoverlapping(linea.as_ptr(), (a + (alto + y) * paso) as *mut u8, linea.len().min(paso))
        };
    }
    Ok(trabajo)
}
