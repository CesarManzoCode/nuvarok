//! H.264 (ISO/IEC 14496-10) con el formato largo de la unidad, de Sandy Bridge
//! a Broadwell: el módulo lee las cabeceras, arma las listas de referencia y le
//! da a la unidad el bit donde empiezan los macrobloques de cada rebanada.
//! Cuadros, pares de campos y cuadros con macrobloques adaptados (MBAFF).
//!
//! Los grupos de rebanadas (FMO) no: la unidad no los admite (PRM de Broadwell,
//! vol. 2a, MFX_AVC_IMG_STATE). El orden libre de rebanadas (ASO) se resuelve
//! mandándolas por su primer macrobloque; las redundantes se saltan.

use alloc::vec::Vec;

use controlador::familias::video::Decodificar;
use controlador::Fallo;
use video_flujo::Huecos;
use video_flujo::bits::unidades;

use super::h264_cab::{ABAJO, ARRIBA, CUADRO, Conjuntos, Orden, Pps, Rebanada, Sps, TIPO_B, TIPO_I, TIPO_P, rebanada};
use super::h264_listas::{Actual, Entrada, Referencia, byte_de_entrada, iniciales, marcar, modificar};
use super::{
    Direcciones, Estado as De, Interno, MFX_WAIT, NORMA_H264, Ordenes, REFERENCIAS, SALIDA_FILTRADA, SALIDA_SIN_FILTRO,
    Sesion, Trabajo, cabecera, leido, matriz,
};
use crate::memoria::Bufers;
use crate::mmio::Mmio;
use crate::motor::PALABRAS_DE_LOTE_PROPIO;

/// Las 16 referencias y la que se escribe.
pub const HUECOS: usize = REFERENCIAS + 1;

const IMG_STATE: u32 = 0x7100_0000;
const AVC_QM_STATE: u32 = 0x7101_0000;
const DIRECTMODE_STATE: u32 = 0x7102_0000;
const SLICE_STATE: u32 = 0x7103_0000;
const REF_IDX_STATE: u32 = 0x7104_0000;
const WEIGHTOFFSET_STATE: u32 = 0x7105_0000;
const PICID_STATE: u32 = 0x7125_0000;
const BSD_OBJECT: u32 = 0x7128_0000;

pub struct Estado {
    conjuntos: Conjuntos,
    orden: Orden,
    huecos: Huecos<Referencia>,
    /// En Sandy Bridge e Ivy Bridge cada referencia no cambia de sitio
    /// mientras lo sea: aquí, qué búfer ocupa cada uno.
    almacen: [Option<u32>; REFERENCIAS],
}

impl Estado {
    pub fn nuevo() -> Estado {
        Estado {
            conjuntos: Conjuntos::default(),
            orden: Orden::default(),
            huecos: Huecos::nuevo(HUECOS),
            almacen: [None; REFERENCIAS],
        }
    }
}

/// Lo que se sabe de una imagen antes de escribir sus órdenes.
struct Imagen {
    sps: Sps,
    pps: Pps,
    hueco: usize,
    actual: Actual,
    /// Las referencias, con el hueco de cada una y su sitio en la unidad.
    refs: Vec<Referencia>,
    huecos: Vec<usize>,
    sitios: Vec<u8>,
}

fn admitido(sps: &Sps, pps: &Pps, ancho: u32, alto: u32) -> Result<(), Fallo> {
    if sps.chroma_format_idc != 1 || sps.colores_separados || sps.bits_de_mas != (0, 0) {
        return Err(leido("no soportado: H.264 que no sea 4:2:0 de 8 bits"));
    }
    if pps.grupos_menos_uno != 0 {
        return Err(leido("no soportado: grupos de rebanadas (FMO), que la unidad no admite"));
    }
    if sps.ancho_mbs != ancho || sps.alto_mbs() != alto {
        return Err(leido("el tamaño del video no es el del códec"));
    }
    Ok(())
}

/// Las referencias de la imagen que empieza con `r` y el hueco donde se escribe.
fn preparar_referencias(
    e: &mut Estado,
    r: &Rebanada,
    cuadro: &Decodificar<'_>,
    ordenes: Ordenes,
    ancho: u32,
    alto: u32,
) -> Result<Imagen, Fallo> {
    let pps = e.conjuntos.pps(r.pps_id).map_err(leido)?.clone();
    let sps = e.conjuntos.sps(pps.sps_id).map_err(leido)?.clone();
    admitido(&sps, &pps, ancho, alto)?;
    let destino = cuadro.destino;
    // El segundo campo de un par se escribe donde quedó el primero.
    let primero = e
        .huecos
        .buscar(destino)
        .filter(|(_, x)| r.campo != CUADRO && x.campos == CUADRO ^ r.campo && x.frame_num == r.frame_num)
        .map(|(h, _)| h);
    if r.idr && primero.is_none() {
        e.huecos.vaciar();
        e.almacen = [None; REFERENCIAS];
    }
    let mut quedan: Vec<u32> = cuadro.referencias.iter().copied().filter(|b| *b != destino).collect();
    if primero.is_some() {
        quedan.push(destino);
    }
    e.huecos.retener(&quedan);
    let poc = e.orden.calcular(&sps, r);
    let hueco = match primero {
        Some(h) => h,
        None => {
            let nueva = Referencia { frame_num: r.frame_num, ..Referencia::default() };
            e.huecos.ocupar(destino, nueva).map_err(leido)?
        }
    };
    let esta = e.huecos.datos_mut(hueco).ok_or_else(|| Fallo::protocolo("se perdió el hueco del cuadro"))?;
    match r.campo {
        ARRIBA => esta.poc[0] = poc[0],
        ABAJO => esta.poc[1] = poc[1],
        _ => esta.poc = poc,
    }
    let actual =
        Actual { campo: r.campo, frame_num: r.frame_num, max_frame_num: 1 << sps.bits_frame_num, poc: esta.poc };

    let lista: Vec<(usize, u32, Referencia)> = e
        .huecos
        .ocupados()
        .filter(|(_, _, x)| x.corta != 0 || x.larga != 0)
        .map(|(h, b, x)| (h, b, *x))
        .take(REFERENCIAS)
        .collect();
    let sitios: Vec<u8> = if matches!(ordenes, Ordenes::Sandy | Ordenes::Ivy) {
        for s in e.almacen.iter_mut() {
            if s.is_some_and(|b| !lista.iter().any(|x| x.1 == b)) {
                *s = None;
            }
        }
        let mut sitios = Vec::with_capacity(lista.len());
        for x in &lista {
            let ya = e.almacen.iter().position(|s| *s == Some(x.1));
            let i = ya.or_else(|| e.almacen.iter().position(Option::is_none)).unwrap_or(0);
            if let Some(s) = e.almacen.get_mut(i) {
                *s = Some(x.1);
            }
            sitios.push(i as u8);
        }
        sitios
    } else {
        (0..lista.len() as u8).collect()
    };
    Ok(Imagen {
        sps,
        pps,
        hueco,
        actual,
        refs: lista.iter().map(|x| x.2).collect(),
        huecos: lista.iter().map(|x| x.0).collect(),
        sitios,
    })
}

/// El estado de la imagen.
fn estado_de_imagen(c: &mut Vec<u32>, ordenes: Ordenes, q: &Imagen, referencia: bool) {
    let (sps, pps) = (&q.sps, &q.pps);
    let (ancho, alto) = (sps.ancho_mbs, sps.alto_mbs());
    let campo = q.actual.campo != CUADRO;
    let estructura: u32 = match q.actual.campo {
        ARRIBA => 1,
        ABAJO => 3,
        _ => 0,
    };
    let desfases =
        (pps.desfase_croma_2 as u32 & 0x1f) << 24 | (pps.desfase_croma as u32 & 0x1f) << 16 | estructura << 8;
    let banderas = u32::from(sps.chroma_format_idc) << 10
        | u32::from(pps.cabac) << 7
        | u32::from(!referencia) << 6
        | u32::from(pps.intra_restringida) << 5
        | u32::from(sps.directo_8x8) << 4
        | u32::from(pps.de_8x8) << 3
        | u32::from(sps.solo_cuadros) << 2
        | u32::from(sps.mbaff && !campo) << 1
        | u32::from(campo);
    let desde = c.len();
    let largo = match ordenes {
        Ordenes::Sandy => {
            c.push(IMG_STATE | 11);
            c.push((ancho * alto) & 0x7fff);
            c.push((alto & 0xff) << 16 | (ancho & 0xff));
            // Matrices propias y el bit que la unidad pide siempre.
            c.push(desfases | 1 << 12 | 1 << 10 | 16);
            13
        }
        _ => {
            let largo = if ordenes == Ordenes::Ivy { 16 } else { 17 };
            c.push(IMG_STATE | (largo - 2));
            c.push(ancho * alto - 1);
            c.push((alto - 1) << 16 | (ancho - 1));
            c.push(desfases | u32::from(pps.ponderada) << 12 | u32::from(pps.bipred) << 10);
            largo
        }
    };
    c.push(banderas);
    c.resize(desde + largo as usize, 0);
}

/// Las matrices de escalado.
fn escalado(c: &mut Vec<u32>, ordenes: Ordenes, conjuntos: &Conjuntos, pps: &Pps) {
    let e = conjuntos.escalado(pps);
    if ordenes == Ordenes::Sandy {
        let largo = 2 + 6 * 4 + if pps.de_8x8 { 2 * 16 } else { 0 };
        c.extend_from_slice(&[AVC_QM_STATE | (largo - 2), if pps.de_8x8 { 0xff } else { 0x3f }]);
        for lista in &e.de_4 {
            c.extend(lista.as_chunks::<4>().0.iter().map(|p| u32::from_le_bytes(*p)));
        }
        if pps.de_8x8 {
            for lista in &e.de_8 {
                c.extend(lista.as_chunks::<4>().0.iter().map(|p| u32::from_le_bytes(*p)));
            }
        }
        return;
    }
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

/// Dónde empieza una rebanada, en macrobloques: (columna, fila).
fn posicion(primer_mb: u32, ancho: u32, mbaff: bool) -> (u32, u32) {
    let fila = primer_mb / ancho.max(1);
    (primer_mb % ancho.max(1), fila << u32::from(mbaff))
}

/// Las órdenes de una rebanada: sus listas, sus pesos, su estado y sus datos.
fn una_rebanada(c: &mut Vec<u32>, ordenes: Ordenes, q: &Imagen, r: &Rebanada, siguiente: Option<&Rebanada>) {
    let (sps, pps) = (&q.sps, &q.pps);
    let campo = q.actual.campo != CUADRO;
    let mbaff = sps.mbaff && !campo;
    let ancho = sps.ancho_mbs;
    let mut activos = [0u32; 2];

    if !r.es_intra() {
        let listas = iniciales(&q.refs, &q.actual, r.es_b());
        for (n, lista) in listas.iter().enumerate().take(if r.es_b() { 2 } else { 1 }) {
            let pedidas = r.activos.get(n).copied().unwrap_or(0);
            let cambios = r.cambios.get(n).map_or(&[][..], Vec::as_slice);
            let entradas: Vec<Option<Entrada>> = modificar(lista, cambios, pedidas, &q.refs, &q.actual);
            // Una entrada sin imagen (flujo empezado a la mitad) toma la primera.
            let primera = entradas.iter().copied().flatten().next();
            let mut tabla = [0xffu8; 32];
            for (b, e) in tabla.iter_mut().zip(&entradas) {
                if let Some(e) = e.or(primera) {
                    *b = byte_de_entrada(e, &q.refs, q.sitios.get(e.0).copied().unwrap_or(0));
                }
            }
            c.extend_from_slice(&[REF_IDX_STATE | 8, n as u32]);
            c.extend(tabla.as_chunks::<4>().0.iter().map(|p| u32::from_le_bytes(*p)));
            if !q.refs.is_empty() {
                activos[n] = entradas.len() as u32;
            }
        }
    }

    let tablas = if r.es_p() && pps.ponderada {
        1
    } else if r.es_b() && pps.bipred == 1 {
        2
    } else {
        0
    };
    for (n, pesos) in r.pesos.iter().enumerate().take(tablas) {
        c.extend_from_slice(&[WEIGHTOFFSET_STATE | 96, n as u32]);
        let valores: Vec<i16> = pesos.iter().flatten().copied().collect();
        let desde = c.len();
        c.extend(valores.as_chunks::<2>().0.iter().map(|p| u32::from(p[0] as u16) | u32::from(p[1] as u16) << 16));
        c.resize(desde + 96, 0);
    }

    let tipo = if r.es_intra() {
        TIPO_I
    } else if r.es_b() {
        TIPO_B
    } else {
        TIPO_P
    };
    // Con pesos implícitos los denominadores son de 5 (8.4.3).
    let (luma, croma) = if r.es_b() && pps.bipred == 2 { (5, 5) } else { r.denominadores };
    let ponderacion: u32 = if ordenes != Ordenes::Sandy {
        0
    } else if r.es_p() {
        u32::from(pps.ponderada)
    } else if r.es_b() {
        u32::from(pps.bipred)
    } else {
        0
    };
    let qp = (pps.qp + r.qp_delta).clamp(0, 51) as u32;
    let (filtro, alfa, beta) = r.filtro;
    let (columna, fila) = posicion(r.primer_mb, ancho, mbaff);
    let (columna_sig, fila_sig) = match siguiente {
        Some(s) => posicion(s.primer_mb, ancho, mbaff),
        // Tras la última: el alto de la imagen (en Sandy Bridge, del cuadro).
        None if ordenes == Ordenes::Sandy => (0, sps.alto_mbs()),
        None => (0, sps.alto_mbs() / if campo { 2 } else { 1 }),
    };
    c.extend_from_slice(&[
        SLICE_STATE | 9,
        u32::from(tipo),
        activos[1] << 24 | activos[0] << 16 | croma << 8 | luma,
        ponderacion << 30
            | u32::from(r.directo_espacial) << 29
            | filtro << 27
            | r.cabac_inicial << 24
            | qp << 16
            | (beta as u32 & 0xf) << 8
            | (alfa as u32 & 0xf),
        fila << 24 | columna << 16 | r.primer_mb,
        fila_sig << 16 | columna_sig,
        u32::from(siguiente.is_none()) << 19,
        0,
        0,
        0,
        0,
    ]);

    let (byte, bit) = (r.bit >> 3, r.bit & 7);
    let donde = match ordenes {
        Ordenes::Sandy => byte << 16 | 1 << 7 | 1 << 6 | (7 - bit),
        _ => byte << 16 | 1 << 7 | u32::from(siguiente.is_none()) << 3 | bit,
    };
    c.extend_from_slice(&[BSD_OBJECT | 4, r.largo, r.inicio, 0, donde, 0]);
}

/// La rebanada vacía que cubre lo que falta antes de la primera.
fn fantasma(c: &mut Vec<u32>, q: &Imagen, primera: &Rebanada) {
    let mbaff = q.sps.mbaff && q.actual.campo == CUADRO;
    let (columna, fila) = posicion(primera.primer_mb, q.sps.ancho_mbs, mbaff);
    c.extend_from_slice(&[SLICE_STATE | 9, 0, 0, 0, 0, fila << 16 | columna, 0, 0, 0, 0, 0]);
    c.extend_from_slice(&[BSD_OBJECT | 4, 0, 0, 0, 0, 0]);
}

/// Las rebanadas del cuadro, agrupadas por imagen: una, o dos campos.
fn leer(conjuntos: &mut Conjuntos, datos: &[u8]) -> Result<Vec<Vec<Rebanada>>, Fallo> {
    let mut imagenes: Vec<Vec<Rebanada>> = Vec::new();
    for u in unidades(datos) {
        let Some((&codigo, cuerpo)) = u.split_first() else { continue };
        match codigo & 0x1f {
            7 => conjuntos.leer_sps(cuerpo).map_err(leido)?,
            8 => conjuntos.leer_pps(cuerpo).map_err(leido)?,
            1 | 5 => {
                let inicio = (u.as_ptr() as usize - datos.as_ptr() as usize) as u32;
                let r = rebanada(conjuntos, u, inicio).map_err(leido)?;
                if r.redundante != 0 {
                    continue;
                }
                match imagenes.last_mut() {
                    Some(v) if v.first().is_some_and(|p| p.misma_imagen(&r)) => v.push(r),
                    _ => imagenes.push(alloc::vec![r]),
                }
            }
            2..=4 => return Err(leido("no soportado: H.264 con rebanadas partidas")),
            _ => {}
        }
        if imagenes.len() > 2 {
            return Err(leido("el búfer trae más de un cuadro H.264"));
        }
    }
    if imagenes.is_empty() {
        return Err(leido("el cuadro no trae ninguna rebanada H.264"));
    }
    for v in &mut imagenes {
        v.sort_by_key(|r| r.primer_mb);
    }
    Ok(imagenes)
}

pub fn preparar(
    s: &mut Sesion,
    regs: &Mmio,
    bufers: &mut Bufers,
    cuadro: &Decodificar<'_>,
    datos: u64,
) -> Result<Vec<Trabajo>, Fallo> {
    let (marco, ordenes) = (s.marco, s.ordenes);
    let De::H264(estado) = &mut s.estado else { return Err(Fallo::protocolo("la sesión no es de H.264")) };
    let imagenes = leer(&mut estado.conjuntos, cuadro.datos)?;
    let mbs = u64::from(marco.ancho) * u64::from(marco.alto + 1);
    let mut trabajos = Vec::with_capacity(imagenes.len());

    for rebanadas in &imagenes {
        let Some(primera) = rebanadas.first() else { continue };
        let De::H264(estado) = &mut s.estado else { return Err(Fallo::protocolo("la sesión no es de H.264")) };
        let q = preparar_referencias(estado, primera, cuadro, ordenes, marco.ancho, marco.alto)?;

        // Las imágenes y los vectores de movimiento, por sitio. Un sitio sin
        // referencia apunta a lo que se está escribiendo.
        let actual = s.imagen(regs, bufers, q.hueco)?;
        let mut vectores_de = |s: &mut Sesion, h: usize| -> Result<u64, Fallo> {
            let donde = s.vectores.get_mut(h).ok_or_else(|| Fallo::protocolo("un hueco de vectores que no existe"))?;
            Ok(Interno::asegurar(donde, regs, bufers, mbs * 128)?.direccion)
        };
        let mis_vectores = vectores_de(s, q.hueco)?;
        let mut vectores = [mis_vectores; REFERENCIAS];
        let mut poc = [[0i32; 2]; REFERENCIAS];
        for ((&h, &sitio), r) in q.huecos.iter().zip(&q.sitios).zip(&q.refs) {
            let sitio = usize::from(sitio) % REFERENCIAS;
            vectores[sitio] = vectores_de(s, h)?;
            poc[sitio] = r.poc;
        }
        let mut referencias = [actual; REFERENCIAS];
        for (&h, &sitio) in q.huecos.iter().zip(&q.sitios) {
            referencias[usize::from(sitio) % REFERENCIAS] = s.imagen(regs, bufers, h)?;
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
            planos: 0,
            datos,
        };
        let salida =
            if rebanadas.iter().any(|r| r.filtro.0 != 1) { SALIDA_FILTRADA } else { SALIDA_SIN_FILTRO };

        let mut c = Vec::with_capacity(400 + rebanadas.len() * 64);
        cabecera(&mut c, ordenes, NORMA_H264, salida, &marco, &d);
        let De::H264(estado) = &mut s.estado else { return Err(Fallo::protocolo("la sesión no es de H.264")) };
        escalado(&mut c, ordenes, &estado.conjuntos, &q.pps);
        if matches!(ordenes, Ordenes::Haswell | Ordenes::Broadwell) {
            // El número de cada sitio: el mismo mientras sea referencia.
            let mut identidades = [0u16; REFERENCIAS];
            for (d, h) in identidades.iter_mut().zip(&q.huecos) {
                *d = *h as u16 + 1;
            }
            c.extend_from_slice(&[PICID_STATE | 8, 0]);
            c.extend(identidades.as_chunks::<2>().0.iter().map(|p| u32::from(p[0]) | u32::from(p[1]) << 16));
        }
        estado_de_imagen(&mut c, ordenes, &q, primera.referencia);

        // Los vectores de cada sitio y de la actual, y sus órdenes de salida.
        match ordenes {
            Ordenes::Sandy | Ordenes::Ivy => {
                c.push(DIRECTMODE_STATE | 67);
                for v in vectores.into_iter().chain([mis_vectores]) {
                    c.extend_from_slice(&[v as u32, v as u32]);
                }
            }
            Ordenes::Haswell | Ordenes::Broadwell => {
                c.push(DIRECTMODE_STATE | 69);
                for v in vectores {
                    super::direccion(&mut c, v);
                }
                c.push(0);
                super::direccion(&mut c, mis_vectores);
                c.push(0);
            }
        }
        for p in poc.into_iter().chain([q.actual.poc]) {
            c.extend_from_slice(&[p[0] as u32, p[1] as u32]);
        }

        if primera.primer_mb != 0 {
            fantasma(&mut c, &q, primera);
        }
        for (i, r) in rebanadas.iter().enumerate() {
            una_rebanada(&mut c, ordenes, &q, r, rebanadas.get(i + 1));
            // El cuadro va entero en un lote: la unidad no se puede dejar a medias.
            if c.len() + 8 > PALABRAS_DE_LOTE_PROPIO {
                return Err(leido("no soportado: un cuadro con más rebanadas de las que caben en un lote"));
            }
        }
        c.push(MFX_WAIT);
        trabajos.push(Trabajo { ordenes: c, hueco: q.hueco });

        // Las marcas valen para lo que sigue.
        let mut claves = Vec::with_capacity(HUECOS);
        let mut todas = Vec::with_capacity(HUECOS);
        for (h, _, x) in estado.huecos.ocupados() {
            claves.push(h);
            todas.push(*x);
        }
        if let Some(yo) = claves.iter().position(|h| *h == q.hueco) {
            marcar(&mut todas, yo, &q.actual, primera);
            if let Some(x) = todas.get_mut(yo) {
                x.campos |= q.actual.campo;
                if primera.marcas.iter().any(|m| matches!(m, super::h264_cab::Marca::Todo)) {
                    x.frame_num = 0;
                }
            }
        }
        for (h, x) in claves.into_iter().zip(todas) {
            if let Some(d) = estado.huecos.datos_mut(h) {
                *d = x;
            }
        }
    }
    Ok(trabajos)
}
