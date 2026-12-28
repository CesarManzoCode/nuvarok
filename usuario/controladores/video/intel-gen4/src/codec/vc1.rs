//! VC-1 (SMPTE ST 421) de los perfiles simple, principal y avanzado, por
//! cuadros, cuadros entrelazados y campos.
//!
//! El módulo lee las cabeceras, lleva qué imagen es referencia de cuál y lo
//! que cada una arrastra (compensación de intensidad, distancias, vectores de
//! la predicción directa) y da a la unidad cada rebanada desde su primer
//! macrobloque.
//!
//! El perfil avanzado trae su secuencia en el flujo. El simple y el principal
//! la llevan en el contenedor: el primer cuadro (y cuando cambie) va precedido
//! de `00 00 01 0F` y los cuatro bytes de su STRUCT_C.

use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::video::Decodificar;
use video_flujo::Huecos;
use video_flujo::bits::{Lector, sin_escapes, unidades};

use super::vc1_cabeceras::{
    B, BI, BILINEAL, CAMPOS, CUADRO_ENTRELAZADO, Capa, Cuadro, I, Medidas, P, PLANO_SKIPMB, PROGRESIVA, SALTADA, Secuencia,
    capa_avanzada, cuadro_avanzado, imagen_simple, tipo_de_campo,
};
use super::{
    Direcciones, Estado as De, Interno, NORMA_VC1, Ordenes, REFERENCIAS, SALIDA_FILTRADA, SALIDA_SIN_FILTRO, Sesion, Trabajo,
    cabecera, direccion, leido,
};
use crate::memoria::Bufers;
use crate::mmio::Mmio;

/// El que se escribe, las dos referencias y uno de sobra.
pub const HUECOS: usize = 4;

const PIC_STATE: u32 = 0x7200_0000;
const PRED_PIPE_STATE: u32 = 0x7201_0000;
const DIRECTMODE_STATE: u32 = 0x7202_0000;
const LONG_PIC_STATE: u32 = 0x7221_0000;
const BSD_OBJECT: u32 = 0x7228_0000;

/// Lo más que cabe en un lote.
const REBANADAS: usize = 3000;
/// De cada unidad, lo más que ocupa su cabecera con los planos de bits.
const CABECERA: usize = 64 << 10;

/// La tabla de BFRACTION: la fracción en 256 avos.
const ESCALAS: [u32; 21] =
    [128, 85, 170, 64, 192, 51, 102, 153, 204, 43, 215, 37, 74, 111, 148, 185, 222, 32, 96, 160, 224];

/// Lo que una imagen ya decodificada deja para las que la tomen de referencia.
#[derive(Clone, Copy, Default)]
struct Referencia {
    forma: u32,
    /// El tipo de cada campo (los dos iguales en una imagen entera).
    tipo: [u32; 2],
    /// Por campo, cuántas compensaciones de intensidad acumula y cuáles.
    intensidades: [usize; 2],
    luma: [[(u32, u32); 2]; 2],
    distancia: u32,
    rango_reducido: bool,
}

impl Referencia {
    fn compensar(&mut self, campo: usize, luma: (u32, u32)) {
        let Some(n) = self.intensidades.get_mut(campo) else { return };
        if let Some(l) = self.luma.get_mut(campo).and_then(|l| l.get_mut(*n)) {
            *l = luma;
            *n += 1;
        }
    }
}

pub struct Estado {
    secuencia: Option<Secuencia>,
    huecos: Huecos<Referencia>,
    /// Las dos últimas imágenes que sirven de referencia.
    anterior: Option<u32>,
    ultima: Option<u32>,
    redondeo: bool,
    /// Los planos de bits, uno detrás de otro por campo.
    pub(super) planos: Option<Interno>,
}

impl Estado {
    pub fn nuevo() -> Estado {
        Estado {
            secuencia: None,
            huecos: Huecos::nuevo(HUECOS),
            anterior: None,
            ultima: None,
            redondeo: false,
            planos: None,
        }
    }
}

struct Rebanada {
    fila: u32,
    /// Dónde empiezan sus macrobloques en el cuadro, y cuánto queda.
    desde: u32,
    largo: u32,
    bit: u32,
}

#[derive(Default)]
struct Leido {
    cuadro: Cuadro,
    /// Una capa por imagen (dos si va por campos).
    capas: Vec<(Capa, Vec<Rebanada>)>,
    /// Bytes de la copia que hay que poner a cero.
    parches: Vec<usize>,
}

/// Dónde cae en la carga el byte `n` una vez quitados los de escape.
fn en_crudo(carga: &[u8], n: usize) -> usize {
    let (mut ceros, mut vistos) = (0, 0);
    for (i, &b) in carga.iter().enumerate() {
        if ceros >= 2 && b == 3 {
            ceros = 0;
            continue;
        }
        if vistos == n {
            return i;
        }
        ceros = if b == 0 { ceros + 1 } else { 0 };
        vistos += 1;
    }
    carga.len()
}

/// Los macrobloques que empiezan `bits` después del comienzo de la carga, que
/// está en `base` dentro del cuadro.
fn rebanada(carga: &[u8], base: usize, bits: usize, fila: u32, escapes: bool, parches: &mut Vec<usize>) -> Option<Rebanada> {
    let mut desde = if escapes { en_crudo(carga, bits / 8) } else { bits / 8 };
    // Si la unidad empieza entre los dos ceros de un escape no lo reconoce: el
    // byte de escape hace de segundo cero y se empieza en él.
    if escapes
        && desde > 0
        && carga.get(desde - 1) == Some(&0)
        && carga.get(desde) == Some(&0)
        && carga.get(desde + 1) == Some(&3)
    {
        desde += 1;
        parches.push(base + desde);
    }
    let largo = carga.len().checked_sub(desde).filter(|l| *l > 0)?;
    Some(Rebanada { fila, desde: (base + desde) as u32, largo: largo as u32, bit: (bits % 8) as u32 })
}

fn medidas(s: &Secuencia, ancho: u32, alto: u32, forma: u32) -> Medidas {
    let ancho = if s.ancho != 0 { s.ancho } else { ancho };
    let alto = if s.alto != 0 { s.alto } else { alto };
    let filas = if forma == CAMPOS { alto.div_ceil(32) } else { alto.div_ceil(16) };
    Medidas { ancho: ancho.div_ceil(16) as usize, alto: filas as usize }
}

/// Lee un cuadro entero: las cabeceras de secuencia que traiga, la imagen o el
/// par de campos y sus rebanadas.
fn leer(estado: &mut Estado, datos: &[u8], ancho: u32, alto: u32) -> Result<Leido, Fallo> {
    let avanzado = estado.secuencia.is_some_and(|s| s.avanzado);
    let marcado = datos.starts_with(&[0, 0, 1]);
    // STRUCT_C delante de un cuadro de los perfiles simple y principal.
    let struct_c = datos.starts_with(&[0, 0, 1, 0x0f]) && datos.get(4).is_some_and(|b| b >> 6 != 3);
    if struct_c {
        let c = datos.get(4..8).ok_or_else(|| leido("la secuencia VC-1 está cortada"))?;
        estado.secuencia = Some(Secuencia::simple(c)?);
        return leer_simple(estado, datos.get(8..).unwrap_or_default(), 8, ancho, alto);
    }
    // Con la secuencia simple o principal, lo que no sea una secuencia nueva es
    // un cuadro suyo, parezca lo que parezca.
    let simple = estado.secuencia.is_some_and(|s| !s.avanzado) && !datos.starts_with(&[0, 0, 1, 0x0f]);
    if simple || (!marcado && !avanzado) {
        return leer_simple(estado, datos, 0, ancho, alto);
    }

    let mut unidades: Vec<(u8, &[u8])> =
        unidades(datos).into_iter().filter_map(|u| u.split_first().map(|(c, r)| (*c, r))).collect();
    if !marcado {
        unidades = alloc::vec![(0x0d, datos)];
    }
    let mut r = Leido::default();
    for (codigo, carga) in unidades {
        let base = carga.as_ptr() as usize - datos.as_ptr() as usize;
        match codigo {
            0x0f => estado.secuencia = Some(Secuencia::avanzada(&sin_escapes(carga, CABECERA))?),
            0x0e => {
                let s = estado.secuencia.as_mut().ok_or_else(|| leido("un punto de entrada VC-1 sin secuencia"))?;
                s.entrada(&sin_escapes(carga, CABECERA))?;
            }
            0x0d | 0x0c | 0x0b => {
                let s = estado
                    .secuencia
                    .filter(|s| s.avanzado && s.con_entrada)
                    .ok_or_else(|| leido("un cuadro VC-1 sin su secuencia y punto de entrada"))?;
                let rbsp = sin_escapes(carga, CABECERA);
                let mut l = Lector::nuevo(&rbsp);
                let segundo = r.capas.len() == 2 || codigo == 0x0c;
                let n = usize::from(segundo);
                let (capa, fila) = match codigo {
                    0x0d => {
                        r.cuadro = cuadro_avanzado(&mut l, &s)?;
                        let tipo =
                            if r.cuadro.forma == CAMPOS { tipo_de_campo(r.cuadro.tipo, 0) } else { r.cuadro.tipo };
                        let m = medidas(&s, ancho, alto, r.cuadro.forma);
                        (Some(capa_avanzada(&mut l, &s, m, &r.cuadro, tipo)?), 0)
                    }
                    0x0c => {
                        if r.cuadro.forma != CAMPOS || r.capas.len() != 1 {
                            return Err(leido("un segundo campo VC-1 sin el primero"));
                        }
                        let m = medidas(&s, ancho, alto, CAMPOS);
                        let tipo = tipo_de_campo(r.cuadro.tipo, 1);
                        (Some(capa_avanzada(&mut l, &s, m, &r.cuadro, tipo)?), 0)
                    }
                    _ => {
                        let fila = l.bits(9);
                        if l.si() {
                            // La cabecera de la imagen repetida, que ya se leyó.
                            let repetido = cuadro_avanzado(&mut l, &s)?;
                            let tipo = if repetido.forma == CAMPOS {
                                tipo_de_campo(repetido.tipo, n)
                            } else {
                                repetido.tipo
                            };
                            let m = medidas(&s, ancho, alto, repetido.forma);
                            capa_avanzada(&mut l, &s, m, &repetido, tipo)?;
                        }
                        l.fin().map_err(leido)?;
                        (None, fila)
                    }
                };
                if let Some(capa) = capa {
                    if r.capas.len() >= 2 {
                        return Err(leido("más de dos imágenes VC-1 en un cuadro"));
                    }
                    r.capas.push((capa, Vec::new()));
                }
                // En el segundo campo las filas siguen las del primero.
                let filas = medidas(&s, ancho, alto, r.cuadro.forma).alto as u32;
                let campo = r.cuadro.forma == CAMPOS && r.capas.len() == 2;
                let fila = if campo && fila >= filas { fila - filas } else { fila };
                let bits = l.posicion();
                let saltada = r.capas.last().is_some_and(|(c, _)| c.tipo == SALTADA);
                let lista = &mut r.capas.last_mut().ok_or_else(|| leido("una rebanada VC-1 sin imagen"))?.1;
                if !saltada
                    && fila < filas
                    && lista.len() < REBANADAS
                    && let Some(rb) = rebanada(carga, base, bits, fila, true, &mut r.parches)
                {
                    lista.push(rb);
                }
            }
            _ => {}
        }
    }
    Ok(r)
}

fn leer_simple(estado: &mut Estado, imagen: &[u8], base: usize, ancho: u32, alto: u32) -> Result<Leido, Fallo> {
    let s = estado
        .secuencia
        .filter(|s| !s.avanzado)
        .ok_or_else(|| leido("VC-1 sin secuencia: el simple y el principal la llevan delante del primer cuadro"))?;
    let mut r = Leido::default();
    // Un cuadro de un byte o menos es un cuadro saltado.
    if imagen.len() <= 1 {
        r.cuadro = Cuadro { tipo: SALTADA, arriba_primero: true, ..Cuadro::default() };
        r.capas.push((Capa { tipo: SALTADA, ..Capa::default() }, Vec::new()));
        return Ok(r);
    }
    let mut l = Lector::nuevo(imagen);
    let m = medidas(&s, ancho, alto, PROGRESIVA);
    let (cuadro, capa) = imagen_simple(&mut l, &s, m, estado.redondeo)?;
    let rb = rebanada(imagen, base, l.posicion(), 0, false, &mut r.parches);
    r.cuadro = cuadro;
    r.capas.push((capa, rb.into_iter().collect()));
    Ok(r)
}

/// Todo lo de una imagen o campo que sale del estado, antes de tocar la
/// memoria.
struct Plan {
    capa: Capa,
    rebanadas: Vec<Rebanada>,
    segundo: bool,
    /// Las referencias: adelante y atrás arriba, adelante y atrás abajo.
    referencias: [usize; 4],
    /// De dónde se leen y dónde se escriben los vectores de la predicción
    /// directa: hueco y mitad.
    vectores_leidos: Option<(usize, usize)>,
    vectores_escritos: Option<(usize, usize)>,
    vectores_validos: bool,
    prediccion: [u32; 4],
    distancia: u32,
    distancia_atras: u32,
    polaridad: u32,
    rango: bool,
    rango_subir: bool,
}

/// La compensación de intensidad que la capa declara, anotada en la referencia
/// a la que toca.
fn compensar(e: &mut Estado, c: &Cuadro, capa: &Capa, segundo: bool, adelante: usize, actual: usize) {
    if !capa.intensidad {
        return;
    }
    if c.forma != CAMPOS {
        if let Some(r) = e.huecos.datos_mut(adelante) {
            r.intensidades = [0; 2];
            r.compensar(0, capa.luma[0]);
            r.compensar(1, capa.luma[0]);
        }
        return;
    }
    let dos = capa.dos_referencias;
    let lejano = capa.campo_de_referencia != 0;
    let arriba = c.arriba_primero;
    for campo in 0..2usize {
        // 0 los dos campos, 1 el de arriba, 2 el de abajo.
        if capa.campo_de_intensidad != 0 && capa.campo_de_intensidad as usize != campo + 1 {
            continue;
        }
        // Con una sola referencia, solo si es la que se compensa; y en el
        // segundo campo la de paridad contraria es el primero.
        let (toca, hueco) = match (campo, segundo) {
            (0, false) => (dos || lejano == arriba, adelante),
            (0, true) if arriba => (dos || !lejano, actual),
            (0, true) => (dos || lejano, adelante),
            (_, false) => (dos || (lejano != arriba), adelante),
            (_, true) if arriba => (dos || lejano, adelante),
            (_, true) => (dos || !lejano, actual),
        };
        // El segundo par de valores es el de abajo cuando van los dos.
        let luma = if campo == 1 && capa.campo_de_intensidad == 0 { capa.luma[1] } else { capa.luma[0] };
        if toca && let Some(r) = e.huecos.datos_mut(hueco) {
            r.compensar(campo, luma);
        }
    }
}

/// Las cuatro palabras de compensación de la predicción.
fn prediccion(e: &Estado, forma: u32, tipo: u32, referencias: &[usize; 4]) -> [u32; 4] {
    let dato = |i: usize| e.huecos.ocupados().find(|(h, _, _)| Some(h) == referencias.get(i)).map(|(_, _, r)| *r);
    let entrelazada = forma != PROGRESIVA;
    let (mut simples_adelante, mut dobles, mut simples_atras, mut repetir) = (0u32, 0u32, 0u32, 0u32);
    let (mut uno, mut dos, mut tres) = ([(0, 0); 2], [(0, 0); 2], [(0, 0); 2]);
    if tipo == P || tipo == B {
        for (campo, i) in [(0usize, 0usize), (1, 2)] {
            if campo == 1 && !entrelazada {
                break;
            }
            let Some(r) = dato(i) else { continue };
            simples_adelante |= u32::from(r.intensidades[campo] != 0) << campo;
            uno[campo] = r.luma[campo][0];
            if r.intensidades[campo] == 2 {
                dobles |= 1 << campo;
                dos[campo] = r.luma[campo][1];
            }
            repetir |= u32::from(r.forma != PROGRESIVA) << (2 * campo);
        }
    }
    if tipo == B {
        for (campo, i) in [(0usize, 1usize), (1, 3)] {
            if campo == 1 && !entrelazada {
                break;
            }
            let Some(r) = dato(i) else { continue };
            simples_atras |= u32::from(r.intensidades[campo] != 0) << campo;
            tres[campo] = r.luma[campo][0];
            repetir |= u32::from(r.forma != PROGRESIVA) << (2 * campo + 1);
        }
    }
    let junta = |v: [(u32, u32); 2]| v[1].1 << 24 | v[0].1 << 16 | v[1].0 << 8 | v[0].0;
    [dobles << 14 | simples_adelante << 10 | simples_atras << 8 | repetir << 4, junta(uno), junta(dos), junta(tres)]
}

/// Lee el cuadro y decide con qué referencias va cada imagen.
fn planear(
    estado: &mut Estado,
    mut leido_: Leido,
    destino: u32,
    (ancho, alto): (u32, u32),
) -> Result<(Cuadro, usize, Vec<Plan>, Secuencia), Fallo> {
    let s = estado.secuencia.ok_or_else(|| leido("VC-1 sin secuencia"))?;
    let c = leido_.cuadro;
    if leido_.capas.is_empty() || (c.forma == CAMPOS && leido_.capas.len() != 2) {
        return Err(leido("el cuadro no trae una imagen VC-1 o dos campos"));
    }
    let es_b = if c.forma == CAMPOS { c.tipo >= 4 } else { c.tipo == B };
    let sirve = if c.forma == CAMPOS { c.tipo < 4 } else { c.tipo != B && c.tipo != BI };
    let (adelante, atras) = if es_b {
        (estado.anterior.or(estado.ultima), estado.ultima)
    } else {
        (estado.ultima, None)
    };
    // Lo que ya no es referencia se suelta; una referencia no se pisa.
    let quedan: Vec<u32> = [estado.anterior, estado.ultima].into_iter().flatten().filter(|b| *b != destino).collect();
    estado.huecos.retener(&quedan);
    let hueco = estado.huecos.ocupar(destino, Referencia::default()).map_err(leido)?;
    let de = |b: Option<u32>| b.and_then(|b| estado.huecos.buscar(b)).map(|(h, _)| h);
    // Sin referencia (se empezó a mitad del video) se toma la propia imagen.
    let adelante = de(adelante).unwrap_or(hueco);
    let atras = de(atras).unwrap_or(adelante);
    let referencia = |e: &Estado, h: usize| e.huecos.ocupados().find(|(i, _, _)| *i == h).map(|(_, _, r)| *r).unwrap_or_default();

    let rango = if c.forma == PROGRESIVA && c.tipo == SALTADA {
        referencia(estado, adelante).rango_reducido
    } else {
        c.rango_reducido
    };
    let mut planes = Vec::with_capacity(2);
    for (n, (mut capa, rebanadas)) in core::mem::take(&mut leido_.capas).into_iter().enumerate() {
        let segundo = n == 1;
        let tipo = capa.tipo;
        // El campo que se decodifica es el de abajo.
        let abajo = c.forma == CAMPOS && (c.arriba_primero == segundo);
        let campo = usize::from(abajo);
        if let Some(r) = estado.huecos.datos_mut(hueco) {
            r.forma = c.forma;
            r.rango_reducido = rango;
            if c.forma == CAMPOS {
                r.tipo[campo] = tipo;
                if !segundo {
                    r.distancia = c.refdist;
                }
            } else {
                r.tipo = [tipo; 2];
            }
        }
        let mut referencias = [adelante, atras, adelante, atras];
        // El segundo campo tiene el primero como referencia de paridad
        // contraria.
        if c.forma == CAMPOS && segundo {
            referencias[if c.arriba_primero { 0 } else { 2 }] = hueco;
        }
        if !es_b && c.forma == CAMPOS && segundo {
            referencias[if c.arriba_primero { 1 } else { 3 }] = hueco;
        }
        compensar(estado, &c, &capa, segundo, adelante, hueco);

        let (mut distancia, mut distancia_atras) = (0, 0);
        if c.forma == CAMPOS {
            if tipo == I || tipo == P {
                distancia = referencia(estado, hueco).distancia;
            } else if tipo == B {
                let total = referencia(estado, atras).distancia;
                distancia = ESCALAS.get(c.fraccion as usize).map_or(0, |e| e * total >> 8);
                distancia_atras = total.saturating_sub(distancia + 1);
            }
        }
        // Los vectores solo los dejan las imágenes P (y las saltadas), y una B
        // solo vale de ellos si su referencia de atrás era P.
        let vectores_leidos = (tipo == B).then_some((atras, campo));
        let vectores_escritos = (tipo == P || tipo == SALTADA).then_some((hueco, campo));
        let vectores_validos = tipo == B && referencia(estado, atras).tipo[campo] == P;
        let polaridad = if c.forma == CAMPOS && tipo == P && !capa.dos_referencias {
            let base = if segundo { !c.arriba_primero } else { c.arriba_primero };
            u32::from(base != (capa.campo_de_referencia != 0))
        } else {
            0
        };
        if tipo == SALTADA {
            let m = medidas(&s, ancho, alto, c.forma);
            capa.planos = alloc::vec![PLANO_SKIPMB; m.ancho * m.alto];
            capa.modo_mv = 1;
        }
        let de_adelante = referencia(estado, adelante);
        planes.push(Plan {
            prediccion: prediccion(estado, c.forma, if tipo == SALTADA { P } else { tipo }, &referencias),
            capa,
            rebanadas,
            segundo,
            referencias,
            vectores_leidos,
            vectores_escritos,
            vectores_validos,
            distancia,
            distancia_atras,
            polaridad,
            rango: !s.avanzado && s.principal && s.rangered && rango != de_adelante.rango_reducido,
            rango_subir: de_adelante.rango_reducido,
        });
    }
    if sirve {
        estado.anterior = estado.ultima;
        estado.ultima = Some(destino);
    }
    if !es_b {
        estado.redondeo = c.redondeo;
    }
    Ok((c, hueco, planes, s))
}

/// Si se suaviza el solapamiento de los bloques.
fn solapa(s: &Secuencia, capa: &Capa) -> bool {
    s.overlap
        && match capa.tipo {
            SALTADA => false,
            P if s.avanzado => capa.pquant >= 9,
            B if s.avanzado => false,
            _ if s.avanzado => capa.pquant >= 9 || capa.condover != 0,
            tipo => capa.pquant >= 9 && tipo != B,
        }
}

/// Las órdenes de un cuadro (una imagen, o dos campos).
pub fn preparar(
    ses: &mut Sesion,
    regs: &Mmio,
    bufers: &mut Bufers,
    cuadro: &Decodificar<'_>,
    datos: u64,
) -> Result<Vec<Trabajo>, Fallo> {
    let (marco, ordenes, ancho, alto) = (ses.marco, ses.ordenes, ses.ancho, ses.alto);
    let De::Vc1(estado) = &mut ses.estado else { return Err(Fallo::protocolo("la sesión no es de VC-1")) };
    let mut r = leer(estado, cuadro.datos, ancho, alto)?;
    let s = estado.secuencia.ok_or_else(|| leido("VC-1 sin secuencia"))?;
    if r.capas.is_empty() {
        return Err(leido("el cuadro no trae una imagen VC-1"));
    }
    let entera = medidas(&s, ancho, alto, PROGRESIVA);
    if entera.ancho as u32 > marco.ancho || entera.alto as u32 > marco.alto {
        return Err(leido("el video cambió de tamaño"));
    }
    if ordenes == Ordenes::Sandy && r.cuadro.forma != PROGRESIVA {
        return Err(leido("no soportado: VC-1 entrelazado en Sandy Bridge"));
    }
    let parches = core::mem::take(&mut r.parches);
    let (c, hueco, planes, s) = planear(estado, r, cuadro.destino, (ancho, alto))?;

    if !parches.is_empty() {
        let id = ses.datos.ok_or_else(|| Fallo::protocolo("un códec sin su búfer de datos"))?.id;
        let cpu = bufers.dar_mut(id)?.cpu()?;
        for p in parches {
            // SEGURIDAD: cada parche cae dentro del cuadro ya copiado ahí.
            unsafe { core::ptr::write((cpu as *mut u8).add(p), 0) };
        }
    }

    let actual = ses.imagen(regs, bufers, hueco)?;
    let m = medidas(&s, ancho, alto, c.forma);
    let (mbs_ancho, mbs_alto) = (m.ancho as u32, m.alto as u32);

    // Intra, filtro y BSD, uno detrás de otro.
    let largos = [64u64, 7 * 64, 96].map(|por| (u64::from(marco.ancho) * por).next_multiple_of(4096));
    let filas = Interno::asegurar(&mut ses.filas, regs, bufers, largos.iter().sum())?;
    // Los planos de cada campo, en su mitad.
    let paso_de_plano = marco.ancho.div_ceil(2);
    let bytes_de_plano = (u64::from(paso_de_plano) * u64::from(marco.alto)).next_multiple_of(4096);
    let De::Vc1(estado) = &mut ses.estado else { return Err(Fallo::protocolo("la sesión no es de VC-1")) };
    let planos = Interno::asegurar(&mut estado.planos, regs, bufers, bytes_de_plano * 2)?;

    // Los vectores de la predicción directa: arriba en una mitad del búfer del
    // hueco y abajo en la otra.
    let mitad = u64::from(marco.alto / 2) * 8192;
    let bytes_de_vectores = u64::from(marco.alto) * 8192;
    let mut vectores = [0u64; HUECOS];
    for (h, v) in vectores.iter_mut().enumerate() {
        let donde = ses.vectores.get_mut(h).ok_or_else(|| Fallo::protocolo("un hueco de vectores que no existe"))?;
        *v = Interno::asegurar(donde, regs, bufers, bytes_de_vectores)?.direccion;
    }
    let de_vectores = |q: Option<(usize, usize)>| {
        q.and_then(|(h, campo)| vectores.get(h).map(|v| v + mitad * campo as u64)).unwrap_or(0)
    };

    let mut trabajos = Vec::new();
    for (n, p) in planes.iter().enumerate() {
        let capa = &p.capa;
        let tipo = capa.tipo;
        if tipo != SALTADA && p.rebanadas.is_empty() {
            return Err(leido("una imagen VC-1 sin datos"));
        }
        let mut referencias = [0u64; 4];
        for (d, h) in referencias.iter_mut().zip(p.referencias) {
            *d = ses.imagen(regs, bufers, h)?;
        }
        let mut todas = [0u64; REFERENCIAS];
        for (i, d) in todas.iter_mut().enumerate() {
            *d = referencias[i % 4];
        }

        // El búfer de planos: medio byte por macrobloque.
        let desde_plano = bytes_de_plano * n as u64;
        let paso = mbs_ancho.div_ceil(2);
        if !capa.planos.is_empty() {
            let cpu = bufers.dar_mut(planos.id)?.cpu()?;
            for (y, fila) in capa.planos.chunks(m.ancho.max(1)).take(m.alto).enumerate() {
                for (x, par) in fila.chunks(2).enumerate() {
                    let byte = par.first().copied().unwrap_or(0) | par.get(1).copied().unwrap_or(0) << 4;
                    let donde = desde_plano + y as u64 * u64::from(paso) + x as u64;
                    if donde < bytes_de_plano * 2 {
                        // SEGURIDAD: `donde` cae dentro del búfer propio.
                        unsafe { core::ptr::write_volatile((cpu as *mut u8).add(donde as usize), byte) };
                    }
                }
            }
        }

        let filtro = s.filtro_de_bucle && tipo != SALTADA;
        let salida = if filtro { SALIDA_FILTRADA } else { SALIDA_SIN_FILTRO };
        let d = Direcciones {
            destino: actual,
            referencias: todas,
            fila_intra: filas.direccion,
            fila_filtro: filas.direccion + largos[0],
            fila_bsd: filas.direccion + largos[0] + largos[1],
            fila_mpr: 0,
            planos: if capa.planos.is_empty() { 0 } else { planos.direccion + desde_plano },
            datos,
        };
        let mut o = Vec::with_capacity(160 + p.rebanadas.len() * 5);
        cabecera(&mut o, ordenes, NORMA_VC1, salida, &marco, &d);

        let ptipo = match () {
            _ if c.forma == CAMPOS => c.tipo,
            _ if tipo == SALTADA => P,
            // Sandy Bridge pide las I del perfil avanzado como BI.
            _ if ordenes == Ordenes::Sandy && s.avanzado && tipo == I => BI,
            _ => tipo,
        };
        let fcm = match c.forma {
            CAMPOS => {
                if c.arriba_primero {
                    2
                } else {
                    3
                }
            }
            forma => forma,
        };
        let inter = tipo == P || tipo == B || tipo == SALTADA;
        let con_modo = inter && c.forma != CUADRO_ENTRELAZADO;
        let modo = if con_modo { capa.modo_mv } else { 0 };
        let fraccion = capa.fraccion.or((tipo == B || tipo == BI).then_some(c.fraccion));
        let escala = fraccion.and_then(|f| ESCALAS.get(f as usize)).copied().unwrap_or(0);
        let ac_y = if tipo == I || tipo == BI { capa.ac2 } else { capa.ac };
        let hay_planos = u32::from(!capa.planos.is_empty());
        let implicito = u32::from(s.cuantizador == 0);
        let dmv_valido = u32::from(p.vectores_validos);
        let tabla = hay_planos
            .wrapping_shl(31)
            | capa.crudos
            | capa.mvtab << 20
            | capa.bp4 << 18
            | capa.bp2 << 16
            | capa.ttfrm << 12
            | u32::from(capa.ttmbf) << 11
            | capa.mbmodetab << 8
            | ac_y << 6
            | capa.ac << 4
            | capa.dc << 3
            | capa.cbptab;
        let vectores_mv = modo << 28
            | u32::from(capa.cuatro_vectores) << 27
            | u32::from(s.fastuvmc) << 26
            | p.polaridad << 25
            | u32::from(capa.dos_referencias) << 24
            | capa.dmvrange << 10
            | capa.mvrange << 8;
        let cuantos = capa.alt_bordes << 4 | capa.alt_config << 2;

        if ordenes == Ordenes::Sandy {
            o.extend_from_slice(&[PIC_STATE | 4, mbs_alto << 16 | mbs_ancho]);
            o.push(
                u32::from(s.syncmarker) << 31
                    | 1 << 29
                    | capa.alt_pquant << 24
                    | u32::from(filtro) << 23
                    | u32::from(solapa(&s, capa)) << 22
                    | implicito << 21
                    | capa.pquant << 16
                    | capa.alt_bordes << 12
                    | capa.alt_config << 10
                    | u32::from(capa.medio_qp) << 9
                    | u32::from(capa.uniforme) << 8
                    | capa.condover << 6
                    | ptipo << 2
                    | fcm,
            );
            // Los mismos campos de Ivy Bridge, en otras posiciones.
            o.push(
                hay_planos << 23
                    | capa.crudos >> 8
                    | capa.dmvrange << 14
                    | capa.mvrange << 12
                    | u32::from(capa.cuatro_vectores) << 11
                    | u32::from(s.fastuvmc) << 10
                    | modo << 8,
            );
            o.push(escala << 24 | (tabla & 0x00ff_ffff));
            o.push(dmv_valido << 13 | (mbs_ancho.div_ceil(2) - 1));

            // La interpolación según el modo: cuarto y bicúbica, media y
            // bicúbica, o media y bilineal.
            let interpolacion = match modo {
                BILINEAL => 2,
                2 => 0,
                _ => 1,
            };
            let perfil = match () {
                _ if s.avanzado => 3,
                _ if s.principal => 1,
                _ => 0,
            };
            o.extend_from_slice(&[PRED_PIPE_STATE | 5, u32::from(c.redondeo) << 4 | perfil << 2]);
            // Solo la referencia de adelante: escala y desplazamiento.
            let uno = p.prediccion[1];
            o.extend_from_slice(&[(uno >> 16 & 0x3f) << 16 | (uno & 0x3f), 0, 0, 0]);
            o.push(
                interpolacion << 19
                    | u32::from(s.fastuvmc) << 18
                    | u32::from(c.rango_reducido) << 16
                    | (p.prediccion[0] >> 10 & 1) << 2,
            );
            o.extend_from_slice(&[
                DIRECTMODE_STATE | 1,
                de_vectores(p.vectores_escritos) as u32,
                de_vectores(p.vectores_leidos) as u32,
            ]);
        } else {
            let interpolacion = match () {
                _ if !con_modo => 0,
                _ if modo == BILINEAL => 8 | u32::from(s.fastuvmc),
                _ => u32::from(s.fastuvmc),
            };
            o.extend_from_slice(&[LONG_PIC_STATE | 4, (mbs_alto - 1) << 16 | (mbs_ancho - 1)]);
            o.push(
                (mbs_ancho.div_ceil(2) - 1) << 24
                    | dmv_valido << 15
                    | implicito << 14
                    | u32::from(c.redondeo) << 13
                    | u32::from(s.syncmarker) << 12
                    | interpolacion << 8
                    | u32::from(p.rango && p.rango_subir) << 7
                    | u32::from(p.rango) << 6
                    | u32::from(filtro) << 5
                    | u32::from(solapa(&s, capa)) << 4
                    | u32::from(p.segundo) << 3
                    | u32::from(s.avanzado),
            );
            o.push(capa.condover << 29 | ptipo << 26 | fcm << 24 | capa.alt_pquant << 16 | capa.pquant << 8 | escala);
            o.push(
                vectores_mv
                    | p.distancia_atras.min(15) << 20
                    | p.distancia.min(15) << 16
                    | cuantos
                    | u32::from(capa.medio_qp) << 1
                    | u32::from(capa.uniforme),
            );
            o.push(tabla);

            o.extend_from_slice(&[PRED_PIPE_STATE | 4]);
            o.extend_from_slice(&p.prediccion);
            o.push(0);

            let (escritos, leidos) = (de_vectores(p.vectores_escritos), de_vectores(p.vectores_leidos));
            if ordenes == Ordenes::Ivy {
                o.extend_from_slice(&[DIRECTMODE_STATE | 1, escritos as u32, leidos as u32]);
            } else {
                o.push(DIRECTMODE_STATE | 5);
                for v in [escritos, leidos] {
                    direccion(&mut o, v);
                    o.push(0);
                }
            }
        }

        // Un cuadro saltado no lee macrobloques; se le da lo que llegó.
        let saltada = [Rebanada { fila: 0, desde: 0, largo: cuadro.datos.len() as u32, bit: 0 }];
        let rebanadas: &[Rebanada] = if tipo == SALTADA { &saltada } else { &p.rebanadas };
        for (i, rb) in rebanadas.iter().enumerate() {
            let siguiente = rebanadas.get(i + 1).map_or(mbs_alto, |n| n.fila);
            if siguiente < rb.fila {
                return Err(leido("las rebanadas VC-1 no van en orden"));
            }
            if ordenes == Ordenes::Sandy {
                o.extend_from_slice(&[BSD_OBJECT | 2, rb.largo, rb.desde, rb.fila << 24 | siguiente << 16 | rb.bit]);
            } else {
                o.extend_from_slice(&[BSD_OBJECT | 3, rb.largo, rb.desde, rb.fila << 16 | siguiente, rb.bit]);
            }
        }
        trabajos.push(Trabajo { ordenes: o, hueco });
    }
    Ok(trabajos)
}
