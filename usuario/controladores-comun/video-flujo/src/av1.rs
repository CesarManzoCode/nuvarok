//! AV1 (AV1 Bitstream & Decoding Process): la cabecera de secuencia, la de cada
//! cuadro y dónde está cada tesela, con lo que se hereda entre cuadros. Solo el
//! formato de OBU con su largo (no Annex B); las teselas las lee el motor.

use alloc::vec::Vec;

use crate::Res;
use crate::bits::Lector;

const RANURAS: usize = 8;
/// Referencias que puede usar un cuadro.
pub const REFERENCIAS: usize = 7;
const SIN_PRINCIPAL: u8 = 7;
const TESELAS_POR_LADO: usize = 64;

const SECUENCIA: u32 = 1;
const CABECERA: u32 = 3;
const GRUPO: u32 = 4;
const CUADRO: u32 = 6;

pub const CLAVE: u8 = 0;
pub const INTER: u8 = 1;
pub const SOLO_INTRA: u8 = 2;
pub const CAMBIO: u8 = 3;

const DELTAS_DE_REFERENCIA: [i8; RANURAS] = [1, 0, 0, 0, -1, 0, -1, -1];
/// Movimiento global que no mueve nada, en coma fija de 16 bits.
const QUIETO: [i32; 6] = [0, 0, 1 << 16, 0, 0, 1 << 16];

#[derive(Clone, Default)]
pub struct Secuencia {
    pub perfil: u8,
    pub bits: u8,
    pub monocromo: bool,
    pub submuestreo: (bool, bool),
    pub ancho_maximo: u32,
    pub alto_maximo: u32,
    pub bloque_128: bool,
    pub filtro_intra: bool,
    pub bordes_intra: bool,
    pub inter_intra: bool,
    pub compuesto_con_mascara: bool,
    pub deformado: bool,
    pub doble_filtro: bool,
    /// 0 si el flujo no usa orden de cuadros.
    pub bits_de_orden: u32,
    pub compuesto_ponderado: bool,
    pub movimiento_de_referencias: bool,
    pub grano: bool,
    reducida: bool,
    superres: bool,
    cdef: bool,
    restauracion: bool,
    uv_aparte: bool,
    /// 2 si cada cuadro lo dice.
    pantalla: u8,
    mv_enteros: u8,
    bits_de_ancho: u32,
    bits_de_alto: u32,
    /// Largo del número de cuadro y de sus diferencias.
    numeros: Option<(u32, u32)>,
    /// Largos del modelo de decodificador: el de quitar y el de presentar.
    modelo: Option<(u32, u32)>,
    intervalo_igual: bool,
    /// De cada punto de operación: sus capas y si lleva modelo.
    puntos: Vec<(u32, bool)>,
}

#[derive(Clone, Copy, Default)]
pub struct Segmentacion {
    pub encendida: bool,
    pub cambia_mapa: bool,
    pub temporal: bool,
    pub cambia_datos: bool,
    /// Qué funciones usa cada segmento, un bit por función.
    pub funciones: [u8; 8],
    pub datos: [[i16; 8]; 8],
}

#[derive(Clone, Copy, Default)]
pub struct Movimiento {
    /// 0 quieto, 1 traslación, 2 giro y escala, 3 afín.
    pub tipo: u8,
    pub parametros: [i32; 6],
}

#[derive(Clone)]
pub struct Cuadro {
    /// El cuadro repite el de esta ranura: no hay nada que decodificar.
    pub ya_hecho: Option<u8>,
    pub tipo: u8,
    pub mostrar: bool,
    pub mostrable: bool,
    pub sin_actualizar_cdf: bool,
    pub sin_actualizar_contexto: bool,
    pub pantalla: bool,
    pub mv_enteros: bool,
    pub orden: u32,
    pub principal: u8,
    pub refresca: u8,
    pub referencias: [u8; REFERENCIAS],
    /// Ancho antes de agrandar (superres) y después.
    pub ancho: u32,
    pub ancho_final: u32,
    pub alto: u32,
    pub usa_superres: bool,
    pub divisor_superres: u8,
    pub intra_copia: bool,
    pub mv_precisos: bool,
    pub filtro: u8,
    pub modo_cambiable: bool,
    pub movimiento_de_referencias: bool,
    pub columnas: u32,
    pub filas: u32,
    /// Primer bloque grande de cada columna y fila, con el final detrás.
    pub inicio_columnas: [u16; TESELAS_POR_LADO + 1],
    pub inicio_filas: [u16; TESELAS_POR_LADO + 1],
    pub tesela_del_contexto: u32,
    pub q_base: u8,
    pub q_y_dc: i8,
    pub q_u_dc: i8,
    pub q_u_ac: i8,
    pub q_v_dc: i8,
    pub q_v_ac: i8,
    /// Las matrices de cuantización de Y, U y V, si se usan.
    pub matrices: Option<[u8; 3]>,
    pub segmentacion: Segmentacion,
    pub hay_delta_q: bool,
    pub escala_delta_q: u8,
    pub hay_delta_lf: bool,
    pub escala_delta_lf: u8,
    pub delta_lf_multiple: bool,
    pub niveles: [u8; 4],
    pub nitidez: u8,
    pub deltas_encendidos: bool,
    pub deltas_cambiados: bool,
    pub deltas_de_referencia: [i8; RANURAS],
    pub deltas_de_modo: [i8; 2],
    pub cdef_amortiguacion: u8,
    pub cdef_bits: u8,
    /// Fuerza primaria por 4 más la secundaria.
    pub cdef_y: [u8; 8],
    pub cdef_uv: [u8; 8],
    /// Restauración de cada plano (0 ninguna, 1 Wiener, 2 guiada, 3 a elegir)
    /// y el logaritmo de su unidad menos 5.
    pub restauracion: [u8; 3],
    pub unidad: [u8; 3],
    pub modo_de_transformada: u8,
    pub referencia_a_elegir: bool,
    pub salto_de_modo: bool,
    pub deformado: bool,
    pub transformadas_reducidas: bool,
    pub global: [Movimiento; RANURAS],
    /// El flujo pide añadir grano a la imagen.
    pub grano: bool,
    /// Dónde está cada tesela dentro del dato y cuánto mide, por filas.
    pub teselas: Vec<(u32, u32)>,
}

impl Default for Cuadro {
    fn default() -> Cuadro {
        Cuadro {
            ya_hecho: None,
            tipo: CLAVE,
            mostrar: true,
            mostrable: false,
            sin_actualizar_cdf: false,
            sin_actualizar_contexto: true,
            pantalla: false,
            mv_enteros: false,
            orden: 0,
            principal: SIN_PRINCIPAL,
            refresca: 0xff,
            referencias: [0; REFERENCIAS],
            ancho: 0,
            ancho_final: 0,
            alto: 0,
            usa_superres: false,
            divisor_superres: 8,
            intra_copia: false,
            mv_precisos: false,
            filtro: 0,
            modo_cambiable: false,
            movimiento_de_referencias: false,
            columnas: 1,
            filas: 1,
            inicio_columnas: [0; TESELAS_POR_LADO + 1],
            inicio_filas: [0; TESELAS_POR_LADO + 1],
            tesela_del_contexto: 0,
            q_base: 0,
            q_y_dc: 0,
            q_u_dc: 0,
            q_u_ac: 0,
            q_v_dc: 0,
            q_v_ac: 0,
            matrices: None,
            segmentacion: Segmentacion::default(),
            hay_delta_q: false,
            escala_delta_q: 0,
            hay_delta_lf: false,
            escala_delta_lf: 0,
            delta_lf_multiple: false,
            niveles: [0; 4],
            nitidez: 0,
            deltas_encendidos: false,
            deltas_cambiados: false,
            deltas_de_referencia: DELTAS_DE_REFERENCIA,
            deltas_de_modo: [0; 2],
            cdef_amortiguacion: 3,
            cdef_bits: 0,
            cdef_y: [0; 8],
            cdef_uv: [0; 8],
            restauracion: [0; 3],
            unidad: [1; 3],
            modo_de_transformada: 0,
            referencia_a_elegir: false,
            salto_de_modo: false,
            deformado: false,
            transformadas_reducidas: false,
            global: [Movimiento { tipo: 0, parametros: QUIETO }; RANURAS],
            grano: false,
            teselas: Vec::new(),
        }
    }
}

/// Lo que se recuerda de la imagen de cada ranura.
#[derive(Clone, Copy)]
struct Guardado {
    hay: bool,
    tipo: u8,
    orden: u32,
    ancho: u32,
    ancho_final: u32,
    alto: u32,
    deltas_de_referencia: [i8; RANURAS],
    deltas_de_modo: [i8; 2],
    funciones: [u8; 8],
    datos: [[i16; 8]; 8],
    global: [Movimiento; RANURAS],
}

impl Default for Guardado {
    fn default() -> Guardado {
        Guardado {
            hay: false,
            tipo: CLAVE,
            orden: 0,
            ancho: 0,
            ancho_final: 0,
            alto: 0,
            deltas_de_referencia: DELTAS_DE_REFERENCIA,
            deltas_de_modo: [0; 2],
            funciones: [0; 8],
            datos: [[0; 8]; 8],
            global: [Movimiento { tipo: 0, parametros: QUIETO }; RANURAS],
        }
    }
}

#[derive(Default)]
pub struct Flujo {
    secuencia: Option<Secuencia>,
    ranuras: [Guardado; RANURAS],
    /// Bytes de la cuenta de cada tesela y bits de su índice en los grupos.
    bytes_de_tesela: u32,
    bits_columnas: u32,
    bits_filas: u32,
}

fn leb128(datos: &[u8]) -> Res<(usize, usize)> {
    let mut valor = 0u64;
    for i in 0..8 {
        let b = *datos.get(i).ok_or("AV1: un largo cortado")?;
        valor |= u64::from(b & 0x7f) << (7 * i);
        if b & 0x80 == 0 {
            let valor = usize::try_from(valor).map_err(|_| "AV1: un largo imposible")?;
            return Ok((valor, i + 1));
        }
    }
    Err("AV1: un largo de más de 8 bytes")
}

/// Entero sin signo menor que `n` con los códigos cortos primero.
fn sin_signo_hasta(l: &mut Lector<'_>, n: u32) -> u32 {
    if n <= 1 {
        return 0;
    }
    let w = 32 - n.leading_zeros();
    let cortos = (1u64 << w) as u32 - n;
    let v = l.bits(w - 1);
    if v < cortos { v } else { (v << 1).wrapping_sub(cortos).wrapping_add(l.bit()) }
}

fn delta(l: &mut Lector<'_>) -> i8 {
    if l.si() { l.con_signo(7) as i8 } else { 0 }
}

fn log2_para(bloque: u32, meta: u32) -> u32 {
    (0..31).find(|k| u64::from(bloque) << k >= u64::from(meta)).unwrap_or(31)
}

fn descentrar(r: i32, v: i32) -> i32 {
    if v > 2 * r {
        v
    } else if v & 1 != 0 {
        r - ((v + 1) >> 1)
    } else {
        r + (v >> 1)
    }
}

/// Un parámetro de movimiento, alrededor del que tenía la referencia.
fn alrededor(l: &mut Lector<'_>, bajo: i32, alto: i32, referencia: i32) -> i32 {
    let n = alto - bajo;
    let r = (referencia - bajo).clamp(0, n - 1);
    // Código exponencial por tramos.
    let (mut i, mut hecho) = (0, 0i32);
    let v = loop {
        let b = if i > 0 { 3 + i - 1 } else { 3 };
        let a = 1i32 << b.min(24);
        if n <= hecho + 3 * a {
            break sin_signo_hasta(l, (n - hecho).max(0) as u32) as i32 + hecho;
        }
        if l.si() {
            i += 1;
            hecho += a;
        } else {
            break l.bits(b) as i32 + hecho;
        }
    };
    let u = if (r << 1) <= n { descentrar(r, v) } else { n - 1 - descentrar(n - 1 - r, v) };
    u + bajo
}

impl Flujo {
    pub fn nuevo() -> Flujo {
        Flujo::default()
    }

    pub fn secuencia(&self) -> Option<&Secuencia> {
        self.secuencia.as_ref()
    }

    fn leer_secuencia(&mut self, datos: &[u8]) -> Res<()> {
        let mut l = Lector::nuevo(datos);
        let mut s = Secuencia { perfil: l.bits(3) as u8, ..Secuencia::default() };
        if s.perfil > 2 {
            return Err("AV1: un perfil que no existe");
        }
        // still_picture
        l.bit();
        s.reducida = l.si();
        if s.reducida {
            l.bits(5);
            s.puntos.push((0, false));
        } else {
            let mut largo_del_modelo = 0;
            if l.si() {
                l.bits(32);
                l.bits(32);
                s.intervalo_igual = l.si();
                if s.intervalo_igual {
                    // num_ticks_per_picture_minus_1, en uvlc.
                    let mut ceros = 0;
                    while !l.si() && ceros < 32 {
                        ceros += 1;
                    }
                    if ceros < 32 {
                        l.bits(ceros);
                    }
                }
                if l.si() {
                    largo_del_modelo = l.bits(5) + 1;
                    l.bits(32);
                    let quitar = l.bits(5) + 1;
                    s.modelo = Some((quitar, l.bits(5) + 1));
                }
            }
            let retraso_inicial = l.si();
            for _ in 0..=l.bits(5) {
                let capas = l.bits(12);
                if l.bits(5) > 7 {
                    l.bit();
                }
                let mut con_modelo = false;
                if s.modelo.is_some() {
                    con_modelo = l.si();
                    if con_modelo {
                        l.bits(largo_del_modelo);
                        l.bits(largo_del_modelo);
                        l.bit();
                    }
                }
                if retraso_inicial && l.si() {
                    l.bits(4);
                }
                s.puntos.push((capas, con_modelo));
            }
        }
        s.bits_de_ancho = l.bits(4) + 1;
        s.bits_de_alto = l.bits(4) + 1;
        s.ancho_maximo = l.bits(s.bits_de_ancho) + 1;
        s.alto_maximo = l.bits(s.bits_de_alto) + 1;
        if !s.reducida && l.si() {
            let diferencia = l.bits(4) + 2;
            let mas = l.bits(3) + 1;
            s.numeros = Some((mas + diferencia, diferencia));
        }
        s.bloque_128 = l.si();
        s.filtro_intra = l.si();
        s.bordes_intra = l.si();
        s.pantalla = 2;
        s.mv_enteros = 2;
        if !s.reducida {
            s.inter_intra = l.si();
            s.compuesto_con_mascara = l.si();
            s.deformado = l.si();
            s.doble_filtro = l.si();
            let con_orden = l.si();
            if con_orden {
                s.compuesto_ponderado = l.si();
                s.movimiento_de_referencias = l.si();
            }
            s.pantalla = if l.si() { 2 } else { l.bit() as u8 };
            s.mv_enteros = if s.pantalla > 0 && !l.si() { l.bit() as u8 } else { 2 };
            if con_orden {
                s.bits_de_orden = l.bits(3) + 1;
            }
        }
        s.superres = l.si();
        s.cdef = l.si();
        s.restauracion = l.si();

        // color_config
        let alta = l.si();
        s.bits = if s.perfil == 2 && alta {
            if l.si() { 12 } else { 10 }
        } else if alta {
            10
        } else {
            8
        };
        s.monocromo = s.perfil != 1 && l.si();
        let color = if l.si() { (l.bits(8), l.bits(8), l.bits(8)) } else { (2, 2, 2) };
        if s.monocromo {
            l.bit();
            s.submuestreo = (true, true);
        } else {
            if color == (1, 13, 0) {
                s.submuestreo = (false, false);
            } else {
                l.bit();
                s.submuestreo = match s.perfil {
                    0 => (true, true),
                    1 => (false, false),
                    _ if s.bits == 12 => {
                        let x = l.si();
                        (x, x && l.si())
                    }
                    _ => (true, false),
                };
                if s.submuestreo == (true, true) {
                    l.bits(2);
                }
            }
            s.uv_aparte = l.si();
        }
        s.grano = l.si();
        l.fin()?;
        self.secuencia = Some(s);
        Ok(())
    }

    fn distancia(s: &Secuencia, a: u32, b: u32) -> i32 {
        if s.bits_de_orden == 0 {
            return 0;
        }
        let diferencia = a as i32 - b as i32;
        let m = 1i32 << (s.bits_de_orden - 1);
        (diferencia & (m - 1)) - (diferencia & m)
    }

    fn guardado(&self, ranura: u8) -> Guardado {
        self.ranuras.get(usize::from(ranura)).copied().unwrap_or_default()
    }

    /// Reparte las 7 referencias a partir de la última y la dorada
    /// (set_frame_refs de la norma).
    fn referencias_cortas(&self, s: &Secuencia, orden: u32, ultima: u8, dorada: u8) -> [u8; REFERENCIAS] {
        let centro = 1i32 << s.bits_de_orden.saturating_sub(1);
        let mut pistas = [0i32; RANURAS];
        for (p, r) in pistas.iter_mut().zip(&self.ranuras) {
            *p = centro + Self::distancia(s, r.orden, orden);
        }
        let mut salida: [Option<u8>; REFERENCIAS] = [None; REFERENCIAS];
        let mut usada = [false; RANURAS];
        salida[0] = Some(ultima);
        salida[3] = Some(dorada);
        usada[usize::from(ultima) % RANURAS] = true;
        usada[usize::from(dorada) % RANURAS] = true;
        let libre = |usada: &[bool; RANURAS], vale: &dyn Fn(i32) -> bool, mayor: bool| {
            let mut elegida: Option<(usize, i32)> = None;
            for i in 0..RANURAS {
                let p = pistas[i];
                if !usada[i] && vale(p) && elegida.is_none_or(|(_, q)| if mayor { p >= q } else { p < q }) {
                    elegida = Some((i, p));
                }
            }
            elegida.map(|(i, _)| i)
        };
        // ALTREF la más adelantada; BWDREF y ALTREF2, las más cercanas.
        for (destino, mayor) in [(6, true), (4, false), (5, false)] {
            if let Some(i) = libre(&usada, &|p| p >= centro, mayor) {
                salida[destino] = Some(i as u8);
                usada[i] = true;
            }
        }
        // Las que falten, de las anteriores, de la más cercana a la más vieja.
        for destino in [1, 2, 4, 5, 6] {
            if salida[destino].is_none()
                && let Some(i) = libre(&usada, &|p| p < centro, true)
            {
                salida[destino] = Some(i as u8);
                usada[i] = true;
            }
        }
        let vieja = (0..RANURAS).min_by_key(|&i| pistas[i]).unwrap_or(0) as u8;
        salida.map(|r| r.unwrap_or(vieja))
    }

    fn teselas(&mut self, s: &Secuencia, l: &mut Lector<'_>, c: &mut Cuadro) -> Res<()> {
        let (bloques_x, bloques_y) = (2 * c.ancho.div_ceil(8), 2 * c.alto.div_ceil(8));
        let desplazamiento = if s.bloque_128 { 5 } else { 4 };
        let en_x = bloques_x.div_ceil(1 << desplazamiento);
        let en_y = bloques_y.div_ceil(1 << desplazamiento);
        let lado = desplazamiento + 2;
        let ancho_maximo = 4096 >> lado;
        let area_maxima = (4096 * 2304) >> (2 * lado);
        let minimo_x = log2_para(ancho_maximo, en_x);
        let maximo_x = log2_para(1, en_x.min(64));
        let maximo_y = log2_para(1, en_y.min(64));
        let minimo = minimo_x.max(log2_para(area_maxima, en_y * en_x));
        let inicios = |inicio: &mut [u16; TESELAS_POR_LADO + 1], n: usize, v: u32| {
            if let Some(h) = inicio.get_mut(n) {
                *h = v as u16;
            }
        };
        if l.si() {
            // Repartidas por igual.
            let mut x = minimo_x;
            while x < maximo_x && l.si() {
                x += 1;
            }
            let paso = en_x.div_ceil(1 << x.min(6)).max(1);
            c.columnas = 0;
            for desde in (0..en_x).step_by(paso as usize) {
                inicios(&mut c.inicio_columnas, c.columnas as usize, desde);
                c.columnas += 1;
            }
            let mut y = minimo.saturating_sub(x);
            while y < maximo_y && l.si() {
                y += 1;
            }
            let paso = en_y.div_ceil(1 << y.min(6)).max(1);
            c.filas = 0;
            for desde in (0..en_y).step_by(paso as usize) {
                inicios(&mut c.inicio_filas, c.filas as usize, desde);
                c.filas += 1;
            }
            (self.bits_columnas, self.bits_filas) = (x, y);
        } else {
            let (mut desde, mut n, mut mas_ancha) = (0, 0, 1);
            while desde < en_x && n < TESELAS_POR_LADO {
                inicios(&mut c.inicio_columnas, n, desde);
                let ancho = sin_signo_hasta(l, (en_x - desde).min(ancho_maximo)) + 1;
                mas_ancha = mas_ancha.max(ancho);
                desde += ancho;
                n += 1;
            }
            c.columnas = n as u32;
            let area = if minimo > 0 { (en_y * en_x) >> (minimo + 1) } else { en_y * en_x };
            let alto_maximo = (area / mas_ancha).max(1);
            let (mut desde, mut n) = (0, 0);
            while desde < en_y && n < TESELAS_POR_LADO {
                inicios(&mut c.inicio_filas, n, desde);
                desde += sin_signo_hasta(l, (en_y - desde).min(alto_maximo)) + 1;
                n += 1;
            }
            c.filas = n as u32;
            (self.bits_columnas, self.bits_filas) = (log2_para(1, c.columnas), log2_para(1, c.filas));
        }
        if c.columnas == 0 || c.filas == 0 || c.columnas > 64 || c.filas > 64 {
            return Err("AV1: un reparto de teselas imposible");
        }
        inicios(&mut c.inicio_columnas, c.columnas as usize, en_x);
        inicios(&mut c.inicio_filas, c.filas as usize, en_y);
        self.bytes_de_tesela = 4;
        if self.bits_columnas + self.bits_filas > 0 {
            c.tesela_del_contexto = l.bits(self.bits_columnas + self.bits_filas);
            self.bytes_de_tesela = l.bits(2) + 1;
        }
        Ok(())
    }

    fn medidas(s: &Secuencia, l: &mut Lector<'_>, c: &mut Cuadro, explicitas: bool) {
        let (ancho, alto) = if explicitas {
            (l.bits(s.bits_de_ancho) + 1, l.bits(s.bits_de_alto) + 1)
        } else {
            (s.ancho_maximo, s.alto_maximo)
        };
        c.ancho_final = ancho;
        c.alto = alto;
        Self::superres(s, l, c);
    }

    fn superres(s: &Secuencia, l: &mut Lector<'_>, c: &mut Cuadro) {
        c.usa_superres = s.superres && l.si();
        c.divisor_superres = if c.usa_superres { l.bits(3) as u8 + 9 } else { 8 };
        let d = u32::from(c.divisor_superres);
        c.ancho = (c.ancho_final.saturating_mul(8) + d / 2) / d;
    }

    /// render_size: lo que se sugiere mostrar no cambia la decodificación.
    fn medida_de_muestra(l: &mut Lector<'_>) {
        if l.si() {
            l.bits(16);
            l.bits(16);
        }
    }

    fn grano(s: &Secuencia, l: &mut Lector<'_>, c: &mut Cuadro) {
        if !s.grano || (!c.mostrar && !c.mostrable) {
            return;
        }
        c.grano = l.si();
        if !c.grano {
            return;
        }
        l.bits(16);
        if c.tipo == INTER && !l.si() {
            l.bits(3);
            return;
        }
        let y = l.bits(4).min(14);
        l.saltar(y * 16);
        let de_luz = !s.monocromo && l.si();
        let (mut cb, mut cr) = (0, 0);
        if !(s.monocromo || de_luz || (s.submuestreo == (true, true) && y == 0)) {
            cb = l.bits(4).min(10);
            l.saltar(cb * 16);
            cr = l.bits(4).min(10);
            l.saltar(cr * 16);
        }
        l.bits(2);
        let retardo = l.bits(2);
        let mut posiciones = 2 * retardo * (retardo + 1);
        if y > 0 {
            l.saltar(posiciones * 8);
            posiciones += 1;
        }
        if de_luz || cb > 0 {
            l.saltar(posiciones * 8);
        }
        if de_luz || cr > 0 {
            l.saltar(posiciones * 8);
        }
        l.bits(2);
        l.bits(2);
        if cb > 0 {
            l.saltar(25);
        }
        if cr > 0 {
            l.saltar(25);
        }
        l.bits(2);
    }

    /// uncompressed_header. `capas` es la temporal y la espacial de su OBU.
    fn cabecera(&mut self, l: &mut Lector<'_>, capas: (u32, u32)) -> Res<Cuadro> {
        let s = self.secuencia.clone().ok_or("AV1: un cuadro antes de la cabecera de secuencia")?;
        let mut c = Cuadro::default();
        let mut resistente = false;
        if !s.reducida {
            if l.si() {
                let ranura = l.bits(3) as u8;
                if s.modelo.is_some() && !s.intervalo_igual {
                    l.bits(s.modelo.map_or(0, |m| m.1));
                }
                if let Some((largo, _)) = s.numeros {
                    l.bits(largo);
                }
                let r = self.guardado(ranura);
                if !r.hay {
                    return Err("AV1: se pide mostrar una imagen que no está");
                }
                c.ya_hecho = Some(ranura);
                c.tipo = r.tipo;
                c.refresca = if r.tipo == CLAVE { 0xff } else { 0 };
                (c.ancho, c.ancho_final, c.alto) = (r.ancho, r.ancho_final, r.alto);
                if c.refresca != 0 {
                    self.ranuras = [r; RANURAS];
                }
                return Ok(c);
            }
            c.tipo = l.bits(2) as u8;
            c.mostrar = l.si();
            if c.mostrar && !s.intervalo_igual {
                l.bits(s.modelo.map_or(0, |m| m.1));
            }
            c.mostrable = if c.mostrar { c.tipo != CLAVE } else { l.si() };
            resistente = c.tipo == CAMBIO || (c.tipo == CLAVE && c.mostrar) || l.si();
        }
        let intra = c.tipo == CLAVE || c.tipo == SOLO_INTRA;
        if c.tipo == CLAVE && c.mostrar {
            for r in &mut self.ranuras {
                r.hay = false;
                r.orden = 0;
            }
        }
        c.sin_actualizar_cdf = l.si();
        c.pantalla = if s.pantalla == 2 { l.si() } else { s.pantalla == 1 };
        c.mv_enteros = c.pantalla && if s.mv_enteros == 2 { l.si() } else { s.mv_enteros == 1 };
        if let Some((largo, _)) = s.numeros {
            l.bits(largo);
        }
        let medida_propia = if c.tipo == CAMBIO { true } else { !s.reducida && l.si() };
        c.orden = l.bits(s.bits_de_orden);
        c.principal = if intra || resistente { SIN_PRINCIPAL } else { l.bits(3) as u8 };
        if let Some((quitar, _)) = s.modelo
            && l.si()
        {
            for &(idc, con_modelo) in &s.puntos {
                if con_modelo && (idc == 0 || (idc >> capas.0 & 1 != 0 && idc >> (capas.1 + 8) & 1 != 0)) {
                    l.bits(quitar);
                }
            }
        }
        c.refresca = if c.tipo == CAMBIO || (c.tipo == CLAVE && c.mostrar) { 0xff } else { l.bits(8) as u8 };
        if (!intra || c.refresca != 0xff) && s.bits_de_orden > 0 && resistente {
            for r in &mut self.ranuras {
                let orden = l.bits(s.bits_de_orden);
                if orden != r.orden {
                    r.orden = orden;
                    r.hay = false;
                }
            }
        }
        if intra {
            Self::medidas(&s, l, &mut c, medida_propia);
            Self::medida_de_muestra(l);
            c.intra_copia = c.pantalla && c.ancho_final == c.ancho && l.si();
        } else {
            let cortas = s.bits_de_orden > 0 && l.si();
            if cortas {
                let ultima = l.bits(3) as u8;
                let dorada = l.bits(3) as u8;
                c.referencias = self.referencias_cortas(&s, c.orden, ultima, dorada);
            }
            for i in 0..REFERENCIAS {
                if !cortas {
                    c.referencias[i] = l.bits(3) as u8;
                }
                if let Some((_, diferencia)) = s.numeros {
                    l.bits(diferencia);
                }
            }
            if medida_propia && !resistente {
                let hallada = c.referencias.iter().find(|_| l.si()).copied();
                match hallada {
                    Some(r) => {
                        let r = self.guardado(r);
                        if !r.hay {
                            return Err("AV1: falta la referencia de la que se toma el tamaño");
                        }
                        (c.ancho_final, c.alto) = (r.ancho_final, r.alto);
                        Self::superres(&s, l, &mut c);
                    }
                    None => {
                        Self::medidas(&s, l, &mut c, true);
                        Self::medida_de_muestra(l);
                    }
                }
            } else {
                Self::medidas(&s, l, &mut c, medida_propia);
                Self::medida_de_muestra(l);
            }
            c.mv_precisos = !c.mv_enteros && l.si();
            c.filtro = if l.si() { 4 } else { l.bits(2) as u8 };
            c.modo_cambiable = l.si();
            c.movimiento_de_referencias = !resistente && s.movimiento_de_referencias && l.si();
        }
        c.sin_actualizar_contexto = s.reducida || c.sin_actualizar_cdf || l.si();

        // Lo que se hereda de la referencia principal.
        let heredado = if c.principal == SIN_PRINCIPAL {
            Guardado::default()
        } else {
            let r = self.guardado(c.referencias.get(usize::from(c.principal)).copied().unwrap_or(0));
            if !r.hay {
                return Err("AV1: falta la referencia principal");
            }
            r
        };
        c.deltas_de_referencia = heredado.deltas_de_referencia;
        c.deltas_de_modo = heredado.deltas_de_modo;

        self.teselas(&s, l, &mut c)?;
        let planos = if s.monocromo { 1 } else { 3 };

        // quantization_params
        c.q_base = l.bits(8) as u8;
        c.q_y_dc = delta(l);
        if planos > 1 {
            let distintas = s.uv_aparte && l.si();
            c.q_u_dc = delta(l);
            c.q_u_ac = delta(l);
            (c.q_v_dc, c.q_v_ac) = if distintas { (delta(l), delta(l)) } else { (c.q_u_dc, c.q_u_ac) };
        }
        if l.si() {
            let y = l.bits(4) as u8;
            let u = l.bits(4) as u8;
            c.matrices = Some([y, u, if s.uv_aparte { l.bits(4) as u8 } else { u }]);
        }

        // segmentation_params
        let seg = &mut c.segmentacion;
        seg.encendida = l.si();
        if seg.encendida {
            if c.principal == SIN_PRINCIPAL {
                (seg.cambia_mapa, seg.temporal, seg.cambia_datos) = (true, false, true);
            } else {
                seg.cambia_mapa = l.si();
                seg.temporal = seg.cambia_mapa && l.si();
                seg.cambia_datos = l.si();
            }
            if seg.cambia_datos {
                const BITS: [u32; 8] = [8, 6, 6, 6, 6, 3, 0, 0];
                const CON_SIGNO: [bool; 8] = [true, true, true, true, true, false, false, false];
                const TOPE: [i32; 8] = [255, 63, 63, 63, 63, 7, 0, 0];
                for segmento in 0..8 {
                    for f in 0..8 {
                        if !l.si() {
                            continue;
                        }
                        seg.funciones[segmento] |= 1 << f;
                        let v = if BITS[f] == 0 {
                            0
                        } else if CON_SIGNO[f] {
                            l.con_signo(BITS[f] + 1).clamp(-TOPE[f], TOPE[f])
                        } else {
                            (l.bits(BITS[f]) as i32).min(TOPE[f])
                        };
                        seg.datos[segmento][f] = v as i16;
                    }
                }
            } else {
                seg.funciones = heredado.funciones;
                seg.datos = heredado.datos;
            }
        }

        // delta_q_params y delta_lf_params
        c.hay_delta_q = c.q_base > 0 && l.si();
        if c.hay_delta_q {
            c.escala_delta_q = l.bits(2) as u8;
            c.hay_delta_lf = !c.intra_copia && l.si();
            if c.hay_delta_lf {
                c.escala_delta_lf = l.bits(2) as u8;
                c.delta_lf_multiple = l.si();
            }
        }

        let sin_perdida = (0..8).all(|i| {
            let mut q = i32::from(c.q_base);
            if c.segmentacion.encendida && c.segmentacion.funciones[i] & 1 != 0 {
                q = (q + i32::from(c.segmentacion.datos[i][0])).clamp(0, 255);
            }
            q == 0 && c.q_y_dc == 0 && c.q_u_dc == 0 && c.q_u_ac == 0 && c.q_v_dc == 0 && c.q_v_ac == 0
        });

        // loop_filter_params
        if !(sin_perdida || c.intra_copia) {
            c.niveles[0] = l.bits(6) as u8;
            c.niveles[1] = l.bits(6) as u8;
            if planos > 1 && (c.niveles[0] != 0 || c.niveles[1] != 0) {
                c.niveles[2] = l.bits(6) as u8;
                c.niveles[3] = l.bits(6) as u8;
            }
            c.nitidez = l.bits(3) as u8;
            c.deltas_encendidos = l.si();
            if c.deltas_encendidos {
                c.deltas_cambiados = l.si();
                if c.deltas_cambiados {
                    for d in &mut c.deltas_de_referencia {
                        if l.si() {
                            *d = l.con_signo(7) as i8;
                        }
                    }
                    for d in &mut c.deltas_de_modo {
                        if l.si() {
                            *d = l.con_signo(7) as i8;
                        }
                    }
                }
            }
        } else {
            c.deltas_de_referencia = DELTAS_DE_REFERENCIA;
            c.deltas_de_modo = [0; 2];
        }

        // cdef_params
        if !(sin_perdida || c.intra_copia || !s.cdef) {
            c.cdef_amortiguacion = l.bits(2) as u8 + 3;
            c.cdef_bits = l.bits(2) as u8;
            for i in 0..1usize << c.cdef_bits {
                c.cdef_y[i] = l.bits(6) as u8;
                if planos > 1 {
                    c.cdef_uv[i] = l.bits(6) as u8;
                }
            }
        }

        // lr_params
        let todo_sin_perdida = sin_perdida && c.ancho == c.ancho_final;
        if !(todo_sin_perdida || c.intra_copia || !s.restauracion) {
            const TIPOS: [u8; 4] = [0, 3, 1, 2];
            for i in 0..planos {
                c.restauracion[i] = TIPOS[l.bits(2) as usize & 3];
            }
            if c.restauracion.iter().any(|&t| t != 0) {
                let mut mas = l.bit() as u8;
                if s.bloque_128 {
                    mas += 1;
                } else if mas != 0 {
                    mas += l.bit() as u8;
                }
                let color = c.restauracion[1] != 0 || c.restauracion[2] != 0;
                let menos = if s.submuestreo == (true, true) && color { l.bit() as u8 } else { 0 };
                c.unidad = [1 + mas, (1 + mas).saturating_sub(menos), (1 + mas).saturating_sub(menos)];
            }
        }

        // read_tx_mode, frame_reference_mode y skip_mode_params
        c.modo_de_transformada = if sin_perdida { 0 } else { 1 + l.bit() as u8 };
        c.referencia_a_elegir = !intra && l.si();
        if !intra && c.referencia_a_elegir && s.bits_de_orden > 0 && self.hay_salto(&s, &c) {
            c.salto_de_modo = l.si();
        }
        c.deformado = !(intra || resistente || !s.deformado) && l.si();
        c.transformadas_reducidas = l.si();

        // global_motion_params
        if !intra {
            for referencia in 1..RANURAS {
                let tipo = if !l.si() {
                    0
                } else if l.si() {
                    2
                } else if l.si() {
                    1
                } else {
                    3
                };
                let previo = heredado.global[referencia].parametros;
                let mut p = QUIETO;
                let leer = |l: &mut Lector<'_>, i: usize| {
                    let (bits, precision) = if i >= 2 {
                        (12, 15)
                    } else if tipo == 1 {
                        let menos = u32::from(!c.mv_precisos);
                        (9 - menos, 3 - menos)
                    } else {
                        (12, 6)
                    };
                    let diferencia = 16 - precision;
                    let diagonal = i % 3 == 2;
                    let centro = if diagonal { 1 << 16 } else { 0 };
                    let resta = if diagonal { 1 << precision } else { 0 };
                    let maximo = 1i32 << bits;
                    let r = (previo[i] >> diferencia) - resta;
                    (alrededor(l, -maximo, maximo + 1, r) << diferencia) + centro
                };
                if tipo >= 2 {
                    p[2] = leer(l, 2);
                    p[3] = leer(l, 3);
                    if tipo == 3 {
                        p[4] = leer(l, 4);
                        p[5] = leer(l, 5);
                    } else {
                        p[4] = -p[3];
                        p[5] = p[2];
                    }
                }
                if tipo >= 1 {
                    p[0] = leer(l, 0);
                    p[1] = leer(l, 1);
                }
                c.global[referencia] = Movimiento { tipo, parametros: p };
            }
        }
        Self::grano(&s, l, &mut c);
        l.fin()?;
        Ok(c)
    }

    /// Si hay dos referencias con las que saltarse el modo.
    fn hay_salto(&self, s: &Secuencia, c: &Cuadro) -> bool {
        let ordenes = c.referencias.map(|r| self.guardado(r).orden);
        let mut delante: Option<u32> = None;
        let mut detras: Option<u32> = None;
        for o in ordenes {
            let d = Self::distancia(s, o, c.orden);
            if d < 0 && delante.is_none_or(|a| Self::distancia(s, o, a) > 0) {
                delante = Some(o);
            } else if d > 0 && detras.is_none_or(|a| Self::distancia(s, o, a) < 0) {
                detras = Some(o);
            }
        }
        match (delante, detras) {
            (None, _) => false,
            (Some(_), Some(_)) => true,
            (Some(a), None) => ordenes.iter().any(|&o| Self::distancia(s, o, a) < 0),
        }
    }

    /// Guarda lo del cuadro en las ranuras que refresca.
    fn guardar(&mut self, c: &Cuadro) {
        if c.ya_hecho.is_some() {
            return;
        }
        let nuevo = Guardado {
            hay: true,
            tipo: c.tipo,
            orden: c.orden,
            ancho: c.ancho,
            ancho_final: c.ancho_final,
            alto: c.alto,
            deltas_de_referencia: c.deltas_de_referencia,
            deltas_de_modo: c.deltas_de_modo,
            funciones: c.segmentacion.funciones,
            datos: c.segmentacion.datos,
            global: c.global,
        };
        for (i, r) in self.ranuras.iter_mut().enumerate() {
            if c.refresca & 1 << i != 0 {
                *r = nuevo;
            }
        }
    }

    /// Un grupo de teselas: anota dónde está cada una. `base` es el lugar del
    /// grupo en el dato. Devuelve si ya están todas.
    fn grupo(&self, datos: &[u8], base: usize, c: &mut Cuadro) -> Res<bool> {
        let total = (c.columnas * c.filas) as usize;
        let mut l = Lector::nuevo(datos);
        let con_limites = total > 1 && l.si();
        let (desde, hasta) = if con_limites {
            let bits = self.bits_columnas + self.bits_filas;
            (l.bits(bits) as usize, l.bits(bits) as usize)
        } else {
            (0, total.saturating_sub(1))
        };
        l.alinear();
        l.fin()?;
        if desde != c.teselas.len() || hasta >= total || hasta < desde {
            return Err("AV1: las teselas no llegan en orden");
        }
        let mut en = l.posicion() / 8;
        for t in desde..=hasta {
            let largo = if t == hasta {
                datos.len().saturating_sub(en)
            } else {
                let cuenta = self.bytes_de_tesela as usize;
                let bytes = datos.get(en..en + cuenta).ok_or("AV1: una tesela cortada")?;
                en += cuenta;
                1 + bytes.iter().enumerate().fold(0usize, |v, (i, &b)| v | usize::from(b) << (8 * i))
            };
            if largo == 0 || en.checked_add(largo).is_none_or(|fin| fin > datos.len()) {
                return Err("AV1: una tesela se sale de su grupo");
            }
            let lugar = u32::try_from(base + en).map_err(|_| "AV1: el dato es demasiado grande")?;
            c.teselas.push((lugar, largo as u32));
            en += largo;
        }
        Ok(c.teselas.len() == total)
    }

    /// Los cuadros de una unidad temporal (o de un trozo de ella que traiga
    /// cuadros enteros).
    pub fn cuadros(&mut self, datos: &[u8]) -> Res<Vec<Cuadro>> {
        let mut salida = Vec::new();
        let mut en_curso: Option<Cuadro> = None;
        let mut en = 0;
        while en < datos.len() {
            let primero = datos[en];
            if primero & 0x80 != 0 {
                return Err("AV1: un OBU mal formado");
            }
            let tipo = u32::from(primero >> 3 & 0xf);
            let mut inicio = en + 1;
            let mut capas = None;
            if primero & 4 != 0 {
                let e = *datos.get(inicio).ok_or("AV1: un OBU cortado")?;
                capas = Some((u32::from(e >> 5), u32::from(e >> 3 & 3)));
                inicio += 1;
            }
            let largo = if primero & 2 != 0 {
                let (largo, bytes) = leb128(datos.get(inicio..).unwrap_or_default())?;
                inicio += bytes;
                largo
            } else {
                datos.len().saturating_sub(inicio)
            };
            let fin = inicio.checked_add(largo).filter(|f| *f <= datos.len()).ok_or("AV1: un OBU se sale del dato")?;
            let cuerpo = datos.get(inicio..fin).ok_or("AV1: un OBU cortado")?;
            en = fin;
            // De un flujo con capas se decodifica su primer punto de operación.
            if tipo != SECUENCIA
                && let (Some((t, e)), Some(s)) = (capas, &self.secuencia)
                && let Some(&(idc, _)) = s.puntos.first()
                && idc != 0
                && (idc >> t & 1 == 0 || idc >> (e + 8) & 1 == 0)
            {
                continue;
            }
            match tipo {
                SECUENCIA => self.leer_secuencia(cuerpo)?,
                CABECERA | CUADRO => {
                    // Una cabecera repetida del cuadro en curso no dice nada nuevo.
                    if en_curso.is_some() {
                        continue;
                    }
                    let mut l = Lector::nuevo(cuerpo);
                    let mut c = self.cabecera(&mut l, capas.unwrap_or_default())?;
                    if c.ya_hecho.is_some() {
                        salida.push(c);
                        continue;
                    }
                    if tipo == CUADRO {
                        l.alinear();
                        let desde = l.posicion() / 8;
                        let grupo = cuerpo.get(desde..).ok_or("AV1: un cuadro sin teselas")?;
                        if self.grupo(grupo, inicio + desde, &mut c)? {
                            self.guardar(&c);
                            salida.push(c);
                            continue;
                        }
                    }
                    en_curso = Some(c);
                }
                GRUPO => {
                    let Some(mut c) = en_curso.take() else { return Err("AV1: teselas sin su cabecera") };
                    if self.grupo(cuerpo, inicio, &mut c)? {
                        self.guardar(&c);
                        salida.push(c);
                    } else {
                        en_curso = Some(c);
                    }
                }
                _ => {}
            }
        }
        if en_curso.is_some() {
            return Err("AV1: faltan teselas del último cuadro");
        }
        Ok(salida)
    }
}
