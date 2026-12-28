//! VP8 (RFC 6386) en Broadwell y Cherryview: el módulo lee la cabecera del
//! cuadro, lleva las probabilidades, la segmentación y las tres referencias, y
//! le deja a la unidad el decodificador aritmético donde se quedó.

use alloc::boxed::Box;
use alloc::vec::Vec;

use controlador::familias::video::Decodificar;
use controlador::Fallo;
use video_flujo::Huecos;

use super::vp8_tablas::{
    AC, CAMBIO_COEFICIENTES, CAMBIO_VECTORES, COEFICIENTES, DC, MODOS_UV, MODOS_Y, VECTORES,
};
use super::{
    Direcciones, Estado as De, Interno, MFX_WAIT, NORMA_VP8, Ordenes, REFERENCIAS, SALIDA_FILTRADA, SALIDA_SIN_FILTRO,
    Sesion, Trabajo, cabecera, direccion, leido,
};
use crate::memoria::Bufers;
use crate::mmio::Mmio;

/// Las tres referencias y la que se escribe.
pub const HUECOS: usize = 4;

const PIC_STATE: u32 = 0x7400_0000;
const BSD_OBJECT: u32 = 0x7428_0000;

/// Lo que dura de un cuadro a otro.
#[derive(Clone, Copy)]
struct Probabilidades {
    coeficientes: [u8; 1056],
    modos_y: [u8; 4],
    modos_uv: [u8; 3],
    vectores: [u8; 38],
}

impl Probabilidades {
    fn de_fabrica() -> Probabilidades {
        Probabilidades { coeficientes: COEFICIENTES, modos_y: MODOS_Y, modos_uv: MODOS_UV, vectores: VECTORES }
    }
}

#[derive(Clone, Copy, Default)]
struct Segmentacion {
    activa: bool,
    /// Este cuadro trae el mapa.
    mapa: bool,
    absoluta: bool,
    cuantizador: [i32; 4],
    filtro: [i32; 4],
    arbol: [u8; 3],
}

pub struct Estado {
    probabilidades: Box<Probabilidades>,
    segmentacion: Segmentacion,
    /// Las diferencias del filtro por referencia y por modo.
    por_referencia: [i32; 4],
    por_modo: [i32; 4],
    /// Las referencias: la anterior, la dorada y la alterna.
    referencias: [Option<u32>; 3],
    huecos: Huecos<()>,
    /// La tabla de coeficientes que lee la unidad y el mapa de segmentos.
    pub(super) tabla: Option<Interno>,
    pub(super) mapa: Option<Interno>,
}

impl Estado {
    pub fn nuevo() -> Estado {
        Estado {
            probabilidades: Box::new(Probabilidades::de_fabrica()),
            segmentacion: Segmentacion::default(),
            por_referencia: [0; 4],
            por_modo: [0; 4],
            referencias: [None; 3],
            huecos: Huecos::nuevo(HUECOS),
            tabla: None,
            mapa: None,
        }
    }
}

/// El decodificador aritmético de la RFC (sección 7).
struct Aritmetico<'a> {
    datos: &'a [u8],
    /// El siguiente byte que entra en la ventana.
    pos: usize,
    valor: u32,
    rango: u32,
    bits: u32,
}

impl<'a> Aritmetico<'a> {
    fn nuevo(datos: &'a [u8]) -> Aritmetico<'a> {
        let b = |i: usize| u32::from(datos.get(i).copied().unwrap_or(0));
        Aritmetico { datos, pos: 2, valor: b(0) << 8 | b(1), rango: 255, bits: 0 }
    }

    fn con(&mut self, probabilidad: u8) -> bool {
        let corte = 1 + ((self.rango - 1) * u32::from(probabilidad) >> 8);
        let alto = corte << 8;
        let uno = self.valor >= alto;
        if uno {
            self.rango -= corte;
            self.valor -= alto;
        } else {
            self.rango = corte;
        }
        while self.rango < 128 {
            self.valor = (self.valor << 1) & 0xffff;
            self.rango <<= 1;
            self.bits += 1;
            if self.bits == 8 {
                self.bits = 0;
                self.valor |= u32::from(self.datos.get(self.pos).copied().unwrap_or(0));
                self.pos += 1;
            }
        }
        uno
    }

    fn bit(&mut self) -> bool {
        self.con(128)
    }

    fn literal(&mut self, n: u32) -> u32 {
        (0..n).fold(0, |v, _| v << 1 | u32::from(self.bit()))
    }

    /// Un valor de `n` bits seguido de su signo, o cero si no está.
    fn cambio(&mut self, n: u32) -> i32 {
        if !self.bit() {
            return 0;
        }
        let v = self.literal(n) as i32;
        if self.bit() { -v } else { v }
    }

    fn byte(&mut self) -> u8 {
        self.literal(8) as u8
    }
}

/// Lo que dice la cabecera de un cuadro.
struct Cabecera {
    intra: bool,
    version: u32,
    /// Bytes antes de la primera partición, y su largo.
    comienzo: usize,
    primera: usize,
    filtro_simple: bool,
    nivel: u32,
    nitidez: u32,
    ajustes: bool,
    particiones: u32,
    /// El índice base y las diferencias de y_dc, y2_dc, y2_ac, uv_dc y uv_ac.
    cuantizador: i32,
    diferencias: [i32; 5],
    nueva_dorada: bool,
    nueva_alterna: bool,
    /// 0: nada; 1: la anterior; 2: la otra.
    copia_dorada: u32,
    copia_alterna: u32,
    signo_dorada: bool,
    signo_alterna: bool,
    nueva_anterior: bool,
    saltos: bool,
    probabilidad_salto: u8,
    intra_p: u8,
    anterior_p: u8,
    dorada_p: u8,
    /// Dónde quedó el decodificador: valor, rango, bits gastados y el
    /// siguiente byte, desde el comienzo de la primera partición.
    estado: (u32, u32, u32, usize),
}

/// Lee la cabecera y deja en `e` lo que cambia. Devuelve además las
/// probabilidades que hay que recuperar después del cuadro, si no duran.
fn leer(e: &mut Estado, datos: &[u8], ancho: u32, alto: u32) -> Result<(Cabecera, Option<Box<Probabilidades>>), Fallo> {
    let corto = || leido("el cuadro VP8 está cortado");
    let marca = datos.get(..3).ok_or_else(corto)?;
    let marca = u32::from(marca[0]) | u32::from(marca[1]) << 8 | u32::from(marca[2]) << 16;
    let intra = marca & 1 == 0;
    let version = marca >> 1 & 7;
    let primera = (marca >> 5) as usize;
    let comienzo = if intra {
        let c = datos.get(3..10).ok_or_else(corto)?;
        if c[..3] != [0x9d, 0x01, 0x2a] {
            return Err(leido("el cuadro clave VP8 no trae su marca de inicio"));
        }
        let medida = |a: u8, b: u8| u32::from(u16::from_le_bytes([a, b]) & 0x3fff);
        if (medida(c[3], c[4]), medida(c[5], c[6])) != (ancho, alto) {
            return Err(leido("el tamaño del video no es el del códec"));
        }
        10
    } else {
        3
    };
    let particion = datos.get(comienzo..comienzo + primera).filter(|p| p.len() > 2).ok_or_else(corto)?;
    if intra {
        // Un cuadro clave empieza de cero.
        *e.probabilidades = Probabilidades::de_fabrica();
        e.segmentacion = Segmentacion::default();
        e.por_referencia = [0; 4];
        e.por_modo = [0; 4];
    }
    let mut a = Aritmetico::nuevo(particion);
    if intra {
        a.literal(2); // color_space y clamping_type
    }
    let s = &mut e.segmentacion;
    s.activa = a.bit();
    s.mapa = false;
    if s.activa {
        s.mapa = a.bit();
        if a.bit() {
            s.absoluta = a.bit();
            for v in &mut s.cuantizador {
                *v = a.cambio(7);
            }
            for v in &mut s.filtro {
                *v = a.cambio(6);
            }
        }
        if s.mapa {
            for p in &mut s.arbol {
                *p = if a.bit() { a.byte() } else { 255 };
            }
        }
    }
    let filtro_simple = a.bit();
    let nivel = a.literal(6);
    let nitidez = a.literal(3);
    let ajustes = a.bit();
    if ajustes && a.bit() {
        for v in e.por_referencia.iter_mut().chain(&mut e.por_modo) {
            if a.bit() {
                let m = a.literal(6) as i32;
                *v = if a.bit() { -m } else { m };
            }
        }
    }
    let particiones = 1u32 << a.literal(2);
    let cuantizador = a.literal(7) as i32;
    let mut diferencias = [0; 5];
    for d in &mut diferencias {
        *d = a.cambio(4);
    }
    let (mut nueva_dorada, mut nueva_alterna, mut copia_dorada, mut copia_alterna) = (intra, intra, 0, 0);
    let (mut signo_dorada, mut signo_alterna, mut nueva_anterior) = (false, false, true);
    let guardadas;
    if intra {
        guardadas = (!a.bit()).then(|| e.probabilidades.clone());
    } else {
        nueva_dorada = a.bit();
        nueva_alterna = a.bit();
        if !nueva_dorada {
            copia_dorada = a.literal(2);
        }
        if !nueva_alterna {
            copia_alterna = a.literal(2);
        }
        signo_dorada = a.bit();
        signo_alterna = a.bit();
        guardadas = (!a.bit()).then(|| e.probabilidades.clone());
        nueva_anterior = a.bit();
    }
    let p = &mut e.probabilidades;
    for (v, &cambio) in p.coeficientes.iter_mut().zip(&CAMBIO_COEFICIENTES) {
        if a.con(cambio) {
            *v = a.byte();
        }
    }
    let saltos = a.bit();
    let probabilidad_salto = if saltos { a.byte() } else { 0 };
    let (mut intra_p, mut anterior_p, mut dorada_p) = (0, 0, 0);
    if !intra {
        intra_p = a.byte();
        anterior_p = a.byte();
        dorada_p = a.byte();
        if a.bit() {
            for v in &mut p.modos_y {
                *v = a.byte();
            }
        }
        if a.bit() {
            for v in &mut p.modos_uv {
                *v = a.byte();
            }
        }
        for (v, &cambio) in p.vectores.iter_mut().zip(&CAMBIO_VECTORES) {
            if a.con(cambio) {
                let x = a.literal(7) as u8;
                *v = if x != 0 { x << 1 } else { 1 };
            }
        }
    }
    if a.pos > particion.len() + 1 {
        return Err(corto());
    }
    let cabecera = Cabecera {
        intra,
        version,
        comienzo,
        primera,
        filtro_simple,
        nivel,
        nitidez,
        ajustes,
        particiones,
        cuantizador,
        diferencias,
        nueva_dorada,
        nueva_alterna,
        copia_dorada,
        copia_alterna,
        signo_dorada,
        signo_alterna,
        nueva_anterior,
        saltos,
        probabilidad_salto,
        intra_p,
        anterior_p,
        dorada_p,
        estado: (a.valor >> 8, a.rango, a.bits, a.pos),
    };
    Ok((cabecera, guardadas))
}

/// Las tres palabras de cuantización de un segmento.
fn cuantizacion(c: &mut Vec<u32>, base: i32, d: &[i32; 5]) {
    let de = |t: &[u16; 128], v: i32| u32::from(t.get(v.clamp(0, 127) as usize).copied().unwrap_or(0));
    let y1ac = de(&AC, base);
    let y1dc = de(&DC, base + d[0]);
    let y2dc = 2 * de(&DC, base + d[1]);
    // 101581 / 65536 es 155 / 100.
    let y2ac = (101_581 * de(&AC, base + d[2]) >> 16).max(8);
    let uvdc = de(&DC, base + d[3]).min(132);
    let uvac = de(&AC, base + d[4]);
    c.extend_from_slice(&[y1ac << 16 | y1dc, uvac << 16 | uvdc, y2ac << 16 | y2dc]);
}

fn cuatro(v: &[u8]) -> u32 {
    v.iter().take(4).enumerate().fold(0, |p, (i, &b)| p | u32::from(b) << (8 * i))
}

pub fn preparar(
    s: &mut Sesion,
    regs: &Mmio,
    bufers: &mut Bufers,
    cuadro: &Decodificar<'_>,
    datos: u64,
) -> Result<Vec<Trabajo>, Fallo> {
    let (marco, ordenes) = (s.marco, s.ordenes);
    if ordenes != Ordenes::Broadwell {
        return Err(leido("no soportado: VP8 en esta gráfica"));
    }
    let De::Vp8(e) = &mut s.estado else { return Err(Fallo::protocolo("la sesión no es de VP8")) };
    let (h, guardadas) = leer(e, cuadro.datos, s.ancho, s.alto)?;
    let destino = cuadro.destino;

    // Las referencias de antes de este cuadro; sin ellas (se empezó a mitad
    // del video), la que haya.
    let [anterior, dorada, alterna] = e.referencias;
    if !h.intra && anterior.is_none() {
        return Err(leido("el video VP8 no empieza con un cuadro clave"));
    }
    let quedan: Vec<u32> = e.referencias.iter().flatten().copied().filter(|b| *b != destino).collect();
    e.huecos.retener(&quedan);
    let hueco = e.huecos.ocupar(destino, ()).map_err(leido)?;
    let de = |e: &Estado, b: Option<u32>| b.and_then(|b| e.huecos.buscar(b)).map(|x| x.0);
    let [hueco_anterior, hueco_dorada, hueco_alterna] = [anterior, dorada, alterna].map(|b| de(e, b));

    // Cómo quedan las referencias después; las copias toman las de antes.
    let copiada = |modo: u32, otra: Option<u32>, propia: Option<u32>| match modo {
        1 => anterior,
        2 => otra,
        _ => propia,
    };
    e.referencias = [
        if h.nueva_anterior { Some(destino) } else { anterior },
        if h.nueva_dorada { Some(destino) } else { copiada(h.copia_dorada, alterna, dorada) },
        if h.nueva_alterna { Some(destino) } else { copiada(h.copia_alterna, dorada, alterna) },
    ];

    let segmentacion = e.segmentacion;
    let (por_referencia, por_modo) = (e.por_referencia, e.por_modo);
    let probabilidades = *e.probabilidades;
    if let Some(p) = guardadas {
        e.probabilidades = p;
    }
    let tabla = Interno::asegurar(&mut e.tabla, regs, bufers, 4096)?;
    let cpu = bufers.dar_mut(tabla.id)?.cpu()?;
    // SEGURIDAD: el búfer propio mide 4096 bytes y la tabla 1056.
    unsafe { core::ptr::copy_nonoverlapping(probabilidades.coeficientes.as_ptr(), cpu as *mut u8, 1056) };
    // El mapa: 64 bytes por cada cuatro macrobloques de ancho y fila.
    let bytes_de_mapa = u64::from(marco.ancho.div_ceil(4)) * 64 * u64::from(marco.alto);
    let mapa = Interno::asegurar(&mut e.mapa, regs, bufers, bytes_de_mapa)?;

    let actual = s.imagen(regs, bufers, hueco)?;
    let primera_ref = match hueco_anterior {
        Some(h) => s.imagen(regs, bufers, h)?,
        None => actual,
    };
    let mut tres = [primera_ref; 3];
    for (d, h) in tres.iter_mut().skip(1).zip([hueco_dorada, hueco_alterna]) {
        if let Some(h) = h {
            *d = s.imagen(regs, bufers, h)?;
        }
    }
    let mut referencias = [actual; REFERENCIAS];
    for (i, r) in referencias.iter_mut().enumerate() {
        *r = if i < 3 { tres[i] } else { tres[i % 2] };
    }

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
    let salida = if h.nivel == 0 { SALIDA_SIN_FILTRO } else { SALIDA_FILTRADA };
    let mut c = Vec::with_capacity(256);
    cabecera(&mut c, ordenes, NORMA_VP8, salida, &marco, &d);

    let log2 = h.particiones.trailing_zeros();
    c.push(PIC_STATE | 36);
    c.push((marco.alto - 1) << 16 | (marco.ancho - 1));
    c.push(
        log2 << 24
            | h.nitidez << 16
            | u32::from(h.signo_alterna) << 13
            | u32::from(h.signo_dorada) << 12
            | u32::from(h.ajustes) << 11
            | u32::from(h.saltos) << 10
            | u32::from(segmentacion.activa && segmentacion.mapa) << 9
            | u32::from(segmentacion.activa) << 8
            | u32::from(segmentacion.activa && !segmentacion.mapa) << 7
            | u32::from(segmentacion.activa && segmentacion.mapa) << 6
            | u32::from(h.intra) << 5
            | u32::from(h.filtro_simple) << 4
            | u32::from(h.version == 3) << 1
            | u32::from(h.version != 0),
    );
    let de_segmento = |base: i32, propio: i32| match (segmentacion.activa, segmentacion.absoluta) {
        (false, _) => base,
        (true, true) => propio,
        (true, false) => base + propio,
    };
    let niveles = segmentacion.filtro.map(|f| de_segmento(h.nivel as i32, f).clamp(0, 63) as u8);
    c.push(cuatro(&niveles));
    for q in segmentacion.cuantizador {
        cuantizacion(&mut c, de_segmento(h.cuantizador, q).clamp(0, 127), &h.diferencias);
    }
    direccion(&mut c, tabla.direccion);
    c.push(0);
    c.push(cuatro(&segmentacion.arbol));
    c.push(
        u32::from(h.probabilidad_salto) << 24
            | u32::from(h.intra_p) << 16
            | u32::from(h.anterior_p) << 8
            | u32::from(h.dorada_p),
    );
    c.push(cuatro(&probabilidades.modos_y));
    c.push(cuatro(&probabilidades.modos_uv));
    // Las de los vectores, diez palabras: en cada fila la última va sola.
    for fila in probabilidades.vectores.chunks_exact(19) {
        for grupo in fila.chunks(4) {
            c.push(cuatro(grupo));
        }
    }
    for tabla in [por_referencia, por_modo] {
        c.push(cuatro(&tabla.map(|v| (v & 0x7f) as u8)));
    }
    if segmentacion.activa {
        direccion(&mut c, mapa.direccion);
        c.push(0);
    } else {
        c.extend_from_slice(&[0; 3]);
    }

    // El decodificador, donde quedó al acabar la cabecera.
    let (valor, rango, gastados, siguiente) = h.estado;
    // El bit del flujo que sigue al último que cabe en `valor`, desde el
    // comienzo de los datos.
    let desde = h.comienzo + siguiente;
    let bit = (desde - 1) * 8 + gastados as usize;
    let fin_de_primera = h.comienzo + h.primera;
    let largo_restante = fin_de_primera.checked_sub(desde).ok_or_else(|| leido("la primera partición VP8 no alcanza"))?;
    c.push(BSD_OBJECT | 20);
    c.push(gastados << 16 | rango << 8 | log2 << 4 | (bit as u32 & 7));
    c.push(valor << 24);
    c.push(largo_restante as u32 + 1);
    c.push(desde as u32);
    // Tras la primera partición van los largos de las demás, de tres bytes.
    let cuantas = h.particiones as usize;
    let tabla_de_largos = fin_de_primera;
    let mut inicio = tabla_de_largos + 3 * (cuantas - 1);
    for i in 0..8 {
        if i >= cuantas {
            c.extend_from_slice(&[0, 0]);
            continue;
        }
        let largo = if i + 1 < cuantas {
            let t = cuadro
                .datos
                .get(tabla_de_largos + 3 * i..tabla_de_largos + 3 * i + 3)
                .ok_or_else(|| leido("faltan los largos de las particiones VP8"))?;
            usize::from(t[0]) | usize::from(t[1]) << 8 | usize::from(t[2]) << 16
        } else {
            cuadro.datos.len().saturating_sub(inicio)
        };
        if inicio + largo > cuadro.datos.len() {
            return Err(leido("una partición VP8 se sale del cuadro"));
        }
        c.extend_from_slice(&[largo as u32 + 1, inicio as u32]);
        inicio += largo;
    }
    c.push(0);
    c.push(MFX_WAIT);
    Ok(alloc::vec![Trabajo { ordenes: c, hueco }])
}
