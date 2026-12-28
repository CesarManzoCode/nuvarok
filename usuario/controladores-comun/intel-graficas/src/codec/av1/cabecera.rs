//! Las cabeceras de AV1: la de secuencia y la de cuadro, bit a bit como las
//! define la norma (cotejadas con `cbs_av1_syntax_template.c` y `av1dec.c` de
//! FFmpeg). Lo que este decodificador no hace se rechaza aquí.

use alloc::format;
use alloc::vec::Vec;

use controlador::fallo::Fallo;

use crate::codec::bits::{Bits, mal};

/// Ningún cuadro de referencia principal.
pub(crate) const SIN_PRINCIPAL: usize = 7;
const DELTAS_POR_OMISION: [i32; 8] = [1, 0, 0, 0, -1, 0, -1, -1];
/// El lado más largo que se decodifica.
pub(crate) const LADO: u32 = 8192;

/// Lo de la cabecera de secuencia que hace falta después.
#[derive(Clone, Default)]
pub(crate) struct Secuencia {
    reducida: bool,
    /// (bits de la hora de retirada, bits de la de presentación).
    modelo: Option<(u32, u32)>,
    intervalos_iguales: bool,
    /// (capas, si tiene modelo) de cada punto de operación.
    puntos: Vec<(u32, bool)>,
    bits_de_ancho: u32,
    bits_de_alto: u32,
    ancho: u32,
    alto: u32,
    /// (bits del delta, bits del identificador de cuadro).
    identificadores: Option<(u32, u32)>,
    pub sb128: bool,
    pub filtro_intra: bool,
    pub borde_intra: bool,
    pub interintra: bool,
    pub enmascarada: bool,
    movimiento_deformado: bool,
    pub filtro_doble: bool,
    /// Bits del número de orden; 0 si no lo hay.
    pub bits_de_orden: u32,
    pub jnt_comp: bool,
    vectores_de_referencia: bool,
    /// 0, 1, o 2: lo dice cada cuadro.
    pantalla: u32,
    entero: u32,
    superresolucion: bool,
    pub cdef: bool,
    restauracion: bool,
    pub bits: u32,
    uv_aparte: bool,
    grano: bool,
}

fn uvlc(b: &mut Bits<'_>) -> Result<u32, Fallo> {
    let mut ceros = 0;
    while !b.si()? {
        ceros += 1;
        if ceros >= 32 {
            return Ok(u32::MAX);
        }
    }
    Ok((1u32 << ceros) - 1 + b.u(ceros)?)
}

pub(crate) fn secuencia(datos: &[u8]) -> Result<Secuencia, Fallo> {
    let b = &mut Bits::nuevo(datos);
    let mut s = Secuencia::default();
    let perfil = b.u(3)?;
    b.u1()?; // still_picture
    s.reducida = b.si()?;
    if s.reducida {
        b.u(5)?;
        s.puntos.push((0, false));
    } else {
        let mut retraso = None;
        if b.si()? {
            b.saltar(64)?; // unidades y escala del reloj
            s.intervalos_iguales = b.si()?;
            if s.intervalos_iguales {
                uvlc(b)?;
            }
            if b.si()? {
                let n = b.u(5)? + 1;
                b.saltar(32)?;
                let retirada = b.u(5)? + 1;
                let presentacion = b.u(5)? + 1;
                retraso = Some(n);
                s.modelo = Some((retirada, presentacion));
            }
        }
        let demora = b.si()?;
        for _ in 0..=b.u(5)? {
            let capas = b.u(12)?;
            if b.u(5)? > 7 {
                b.u1()?; // seq_tier
            }
            let mut con_modelo = false;
            if let Some(n) = retraso {
                con_modelo = b.si()?;
                if con_modelo {
                    b.saltar(2 * n + 1)?;
                }
            }
            if demora && b.si()? {
                b.u(4)?;
            }
            s.puntos.push((capas, con_modelo));
        }
    }
    s.bits_de_ancho = b.u(4)? + 1;
    s.bits_de_alto = b.u(4)? + 1;
    s.ancho = b.u(s.bits_de_ancho)? + 1;
    s.alto = b.u(s.bits_de_alto)? + 1;
    if !s.reducida && b.si()? {
        let delta = b.u(4)? + 2;
        let extra = b.u(3)? + 1;
        s.identificadores = Some((delta, delta + extra));
    }
    s.sb128 = b.si()?;
    s.filtro_intra = b.si()?;
    s.borde_intra = b.si()?;
    s.pantalla = 2;
    s.entero = 2;
    if !s.reducida {
        s.interintra = b.si()?;
        s.enmascarada = b.si()?;
        s.movimiento_deformado = b.si()?;
        s.filtro_doble = b.si()?;
        let con_orden = b.si()?;
        if con_orden {
            s.jnt_comp = b.si()?;
            s.vectores_de_referencia = b.si()?;
        }
        s.pantalla = if b.si()? { 2 } else { b.u1()? };
        if s.pantalla > 0 {
            s.entero = if b.si()? { 2 } else { b.u1()? };
        }
        if con_orden {
            s.bits_de_orden = b.u(3)? + 1;
        }
    }
    s.superresolucion = b.si()?;
    s.cdef = b.si()?;
    s.restauracion = b.si()?;
    // color_config
    let profunda = b.si()?;
    if perfil != 0 {
        return Err(Fallo::no_soportado(&format!("AV1 de perfil {perfil}: solo el principal (4:2:0 de 8 y 10 bits)")));
    }
    s.bits = if profunda { 10 } else { 8 };
    if b.si()? {
        return Err(Fallo::no_soportado("AV1 sin color (4:0:0)"));
    }
    if b.si()? {
        let (primarios, transferencia, matriz) = (b.u(8)?, b.u(8)?, b.u(8)?);
        if primarios == 1 && transferencia == 13 && matriz == 0 {
            return Err(mal("RGB en el perfil principal"));
        }
    }
    b.u1()?; // color_range
    if b.u(2)? == 3 {
        return Err(mal("una posición del croma reservada"));
    }
    s.uv_aparte = b.si()?;
    s.grano = b.si()?;
    Ok(s)
}

/// Lo que de un cuadro de referencia miran las cabeceras siguientes.
#[derive(Clone, Default)]
pub(crate) struct Referencia {
    pub tipo: u32,
    pub ancho: u32,
    pub alto: u32,
    pub orden: u32,
    /// Los números de orden de sus siete referencias.
    pub ordenes: [u32; 7],
    deltas_de_referencia: [i32; 8],
    deltas_de_modo: [i32; 2],
    rasgos: [[Option<i32>; 8]; 8],
    globales: [[i32; 6]; 8],
    bits: u32,
}

#[derive(Default)]
pub(crate) struct Baldosas {
    pub columnas: u32,
    pub filas: u32,
    pub bits_columnas: u32,
    pub bits_filas: u32,
    /// El primer superbloque de cada columna y fila, y al final el total.
    pub columna: Vec<u32>,
    pub fila: Vec<u32>,
    /// La baldosa de la que se guardan las probabilidades adaptadas.
    pub contexto: u32,
    pub bytes_de_tamano: u32,
}

#[derive(Default)]
pub(crate) struct Cabecera {
    pub tipo: u32,
    pub visible: bool,
    pub resiliente: bool,
    pub sin_adaptar: bool,
    pub pantalla: bool,
    pub entero: bool,
    pub orden: u32,
    pub principal: usize,
    pub refrescar: u32,
    pub intrabc: bool,
    pub ancho: u32,
    pub alto: u32,
    /// El hueco de cada una de las siete referencias.
    pub indices: [usize; 7],
    pub alta_precision: bool,
    pub filtro_de_interpolacion: u32,
    pub modo_conmutable: bool,
    pub usa_vectores_de_referencia: bool,
    pub sin_guardar_probabilidades: bool,
    pub baldosas: Baldosas,
    pub q_base: u32,
    pub dq_y_dc: i32,
    pub dq_u_dc: i32,
    pub dq_u_ac: i32,
    pub dq_v_dc: i32,
    pub dq_v_ac: i32,
    pub matrices: Option<[u32; 3]>,
    pub segmentos: bool,
    pub actualiza_mapa: bool,
    pub prediccion_temporal: bool,
    pub rasgos: [[Option<i32>; 8]; 8],
    pub delta_q: Option<u32>,
    /// (resolución, varios).
    pub delta_lf: Option<(u32, bool)>,
    pub sin_perdida_por_segmento: [bool; 8],
    pub sin_perdida: bool,
    pub niveles: [u32; 4],
    pub nitidez: u32,
    pub deltas_activos: bool,
    pub deltas_de_referencia: [i32; 8],
    pub deltas_de_modo: [i32; 2],
    pub cdef_amortiguacion: u32,
    pub cdef_bits: u32,
    pub cdef_y: [u32; 8],
    pub cdef_uv: [u32; 8],
    /// Como los numera la norma: nada, Wiener, autoguiado, conmutable.
    pub restauracion: [u32; 3],
    pub unidad_de_restauracion: u32,
    pub unidad_menor_en_croma: u32,
    pub modo_de_transformada: u32,
    pub referencias_dobles: bool,
    /// Las dos referencias del modo de salto (1 a 7); 0 si no se usa.
    pub salto: [u32; 2],
    pub con_salto: bool,
    pub deformado: bool,
    pub transformadas_reducidas: bool,
    pub globales_tipo: [u32; 8],
    pub globales: [[i32; 6]; 8],
    pub globales_invalidas: [bool; 8],
}

impl Cabecera {
    pub fn intra(&self) -> bool {
        self.tipo == 0 || self.tipo == 2
    }

    /// Lo que este cuadro deja a las cabeceras siguientes.
    pub fn como_referencia(&self, ordenes: [u32; 7], bits: u32) -> Referencia {
        Referencia {
            tipo: self.tipo,
            ancho: self.ancho,
            alto: self.alto,
            orden: self.orden,
            ordenes,
            deltas_de_referencia: self.deltas_de_referencia,
            deltas_de_modo: self.deltas_de_modo,
            rasgos: self.rasgos,
            globales: self.globales,
            bits,
        }
    }
}

pub(crate) enum Cuadro {
    /// `show_existing_frame`: se enseña el del hueco.
    Repetido(usize),
    Nuevo(Cabecera),
}

/// La distancia entre dos números de orden, con la vuelta del contador.
pub(crate) fn distancia(bits: u32, a: u32, b: u32) -> i32 {
    if bits == 0 {
        return 0;
    }
    let diferencia = a as i32 - b as i32;
    let m = 1i32 << (bits - 1);
    (diferencia & (m - 1)) - (diferencia & m)
}

/// Un entero con signo de `n` bits en complemento a dos.
fn su(b: &mut Bits<'_>, n: u32) -> Result<i32, Fallo> {
    let v = b.u(n)?;
    Ok((v << (32 - n)) as i32 >> (32 - n))
}

fn delta_q(b: &mut Bits<'_>) -> Result<i32, Fallo> {
    if b.si()? { su(b, 7) } else { Ok(0) }
}

/// `ns(n)`: un número menor que `n` sin desperdiciar códigos.
fn ns(b: &mut Bits<'_>, n: u32) -> Result<u32, Fallo> {
    if n == 0 {
        return Err(mal("un intervalo vacío"));
    }
    let w = 32 - n.leading_zeros();
    let m = (1u32 << w) - n;
    let v = b.u(w - 1)?;
    if v < m { Ok(v) } else { Ok((v << 1) - m + b.u1()?) }
}

fn subexp(b: &mut Bits<'_>, tope: u32) -> Result<u32, Fallo> {
    let maximo = (31 - (tope - 1).leading_zeros()).saturating_sub(3);
    let mut largo = 0;
    while largo < maximo && b.si()? {
        largo += 1;
    }
    let (bits, desde) = if largo > 0 { (2 + largo, 1u32 << (2 + largo)) } else { (3, 0) };
    let v = if largo < maximo { b.u(bits)? } else { ns(b, tope.saturating_sub(desde))? };
    Ok(v + desde)
}

/// El entero más pequeño `k` con `bloque << k >= meta`.
fn log2_de(bloque: u32, meta: u32) -> u32 {
    let mut k = 0;
    while (u64::from(bloque) << k) < u64::from(meta) {
        k += 1;
    }
    k
}

fn incremento(b: &mut Bits<'_>, desde: u32, hasta: u32) -> Result<u32, Fallo> {
    let mut v = desde;
    while v < hasta && b.si()? {
        v += 1;
    }
    Ok(v)
}

fn baldosas(b: &mut Bits<'_>, s: &Secuencia, ancho: u32, alto: u32) -> Result<Baldosas, Fallo> {
    let (mi_columnas, mi_filas) = (2 * ((ancho + 7) >> 3), 2 * ((alto + 7) >> 3));
    let corrido = if s.sb128 { 5 } else { 4 };
    let columnas = (mi_columnas + (1 << corrido) - 1) >> corrido;
    let filas = (mi_filas + (1 << corrido) - 1) >> corrido;
    let lado = corrido + 2;
    let ancho_maximo = 4096 >> lado;
    let area_maxima = (4096 * 2304) >> (2 * lado);
    let minimo_columnas = log2_de(ancho_maximo, columnas);
    let maximo_columnas = log2_de(1, columnas.min(64));
    let maximo_filas = log2_de(1, filas.min(64));
    let minimo = minimo_columnas.max(log2_de(area_maxima, filas * columnas));

    let mut t = Baldosas::default();
    if b.si()? {
        t.bits_columnas = incremento(b, minimo_columnas, maximo_columnas)?;
        let paso = (columnas + (1 << t.bits_columnas) - 1) >> t.bits_columnas;
        t.columna = (0..columnas).step_by(paso.max(1) as usize).collect();
        t.bits_filas = incremento(b, minimo.saturating_sub(t.bits_columnas), maximo_filas)?;
        let paso = (filas + (1 << t.bits_filas) - 1) >> t.bits_filas;
        t.fila = (0..filas).step_by(paso.max(1) as usize).collect();
    } else {
        let mut ancha = 1;
        let mut inicio = 0;
        while inicio < columnas && t.columna.len() < 64 {
            t.columna.push(inicio);
            let n = ns(b, (columnas - inicio).min(ancho_maximo))? + 1;
            ancha = ancha.max(n);
            inicio += n;
        }
        t.bits_columnas = log2_de(1, t.columna.len() as u32);
        let area = if minimo > 0 { (filas * columnas) >> (minimo + 1) } else { filas * columnas };
        let alto_maximo = (area / ancha).max(1);
        let mut inicio = 0;
        while inicio < filas && t.fila.len() < 64 {
            t.fila.push(inicio);
            inicio += ns(b, (filas - inicio).min(alto_maximo))? + 1;
        }
        t.bits_filas = log2_de(1, t.fila.len() as u32);
    }
    t.columnas = t.columna.len() as u32;
    t.filas = t.fila.len() as u32;
    t.columna.push(columnas);
    t.fila.push(filas);
    if t.bits_columnas > 0 || t.bits_filas > 0 {
        t.contexto = b.u(t.bits_columnas + t.bits_filas)?;
        t.bytes_de_tamano = b.u(2)? + 1;
    }
    Ok(t)
}

fn segmentacion(b: &mut Bits<'_>, c: &mut Cabecera, principal: Option<&Referencia>) -> Result<(), Fallo> {
    const BITS: [u32; 8] = [8, 6, 6, 6, 6, 3, 0, 0];
    const TOPE: [i32; 8] = [255, 63, 63, 63, 63, 7, 0, 0];
    c.segmentos = b.si()?;
    if !c.segmentos {
        return Ok(());
    }
    let datos = if principal.is_none() {
        c.actualiza_mapa = true;
        true
    } else {
        c.actualiza_mapa = b.si()?;
        if c.actualiza_mapa {
            c.prediccion_temporal = b.si()?;
        }
        b.si()?
    };
    if !datos {
        c.rasgos = principal.map_or(c.rasgos, |p| p.rasgos);
        return Ok(());
    }
    for segmento in &mut c.rasgos {
        for (j, rasgo) in segmento.iter_mut().enumerate() {
            if !b.si()? {
                continue;
            }
            let (bits, tope) = (BITS[j.min(7)], TOPE[j.min(7)]);
            let v = if bits == 0 {
                0
            } else if j < 5 {
                su(b, 1 + bits)?.clamp(-tope, tope)
            } else {
                (b.u(bits)? as i32).min(tope)
            };
            *rasgo = Some(v);
        }
    }
    Ok(())
}

fn filtro(b: &mut Bits<'_>, c: &mut Cabecera, principal: Option<&Referencia>) -> Result<(), Fallo> {
    c.deltas_de_referencia = DELTAS_POR_OMISION;
    if c.sin_perdida || c.intrabc {
        return Ok(());
    }
    c.niveles[0] = b.u(6)?;
    c.niveles[1] = b.u(6)?;
    if c.niveles[0] != 0 || c.niveles[1] != 0 {
        c.niveles[2] = b.u(6)?;
        c.niveles[3] = b.u(6)?;
    }
    c.nitidez = b.u(3)?;
    c.deltas_activos = b.si()?;
    if c.deltas_activos {
        if let Some(p) = principal {
            c.deltas_de_referencia = p.deltas_de_referencia;
            c.deltas_de_modo = p.deltas_de_modo;
        }
        if b.si()? {
            for d in c.deltas_de_referencia.iter_mut().chain(&mut c.deltas_de_modo) {
                if b.si()? {
                    *d = su(b, 7)?;
                }
            }
        }
    }
    Ok(())
}

/// Las referencias de `frame_refs_short_signaling` (§7.8 de la norma).
fn referencias_cortas(
    bits: u32,
    actual: u32,
    huecos: &[Option<&Referencia>; 8],
    ultima: usize,
    dorada: usize,
) -> [usize; 7] {
    let centro = 1i32 << bits.saturating_sub(1);
    let mut pista = [0i32; 8];
    for (p, h) in pista.iter_mut().zip(huecos) {
        *p = centro + distancia(bits, h.map_or(0, |r| r.orden), actual);
    }
    let mut r: [Option<usize>; 7] = [None; 7];
    let mut usado = [false; 8];
    r[0] = Some(ultima);
    r[3] = Some(dorada);
    usado[ultima & 7] = true;
    usado[dorada & 7] = true;
    // La posterior más lejana es ALTREF; las dos más cercanas, BWDREF y ALTREF2.
    let elegir = |usado: &mut [bool; 8], posterior: bool, mayor: bool| {
        let libres = (0..8).filter(|&i| !usado[i] && (pista[i] >= centro) == posterior);
        let i = if mayor {
            libres.max_by_key(|&i| (pista[i], i))
        } else {
            libres.min_by_key(|&i| (pista[i], i))
        };
        if let Some(i) = i {
            usado[i] = true;
        }
        i
    };
    r[6] = elegir(&mut usado, true, true);
    r[4] = elegir(&mut usado, true, false);
    r[5] = elegir(&mut usado, true, false);
    for i in [1, 2, 4, 5, 6] {
        if r[i].is_none() {
            r[i] = elegir(&mut usado, false, true);
        }
    }
    let primera = (0..8).min_by_key(|&i| (pista[i], i)).unwrap_or(0);
    r.map(|i| i.unwrap_or(primera))
}

/// Qué referencias usaría el modo de salto, si se puede usar.
fn salto(bits: u32, actual: u32, ordenes: &[u32; 7]) -> Option<[u32; 2]> {
    let mejor = |vale: &dyn Fn(u32) -> bool, mas_cerca_del_final: bool| {
        let mut hallado: Option<(usize, u32)> = None;
        for (i, &o) in ordenes.iter().enumerate() {
            if !vale(o) {
                continue;
            }
            let gana = hallado.is_none_or(|(_, p)| {
                let d = distancia(bits, o, p);
                if mas_cerca_del_final { d > 0 } else { d < 0 }
            });
            if gana {
                hallado = Some((i, o));
            }
        }
        hallado
    };
    let (delante, pista) = mejor(&|o| distancia(bits, o, actual) < 0, true)?;
    let otra = mejor(&|o| distancia(bits, o, actual) > 0, false).or_else(|| mejor(&|o| distancia(bits, o, pista) < 0, true))?;
    Some([delante.min(otra.0) as u32 + 1, delante.max(otra.0) as u32 + 1])
}

/// Lee un coeficiente de movimiento global respecto del de la referencia principal.
fn global(b: &mut Bits<'_>, anterior: i32, indice: usize, tipo: u32, alta: bool) -> Result<i32, Fallo> {
    let menos = u32::from(!alta);
    let (absolutos, precision) = match (indice < 2, tipo) {
        (true, 1) => (9 - menos, 3 - menos),
        (true, _) => (12, 6),
        _ => (12, 15),
    };
    let diagonal = indice % 3 == 2;
    let resto = 16 - precision;
    let base = if diagonal { 1i32 << precision } else { 0 };
    let mx = 1i32 << absolutos;
    let v = subexp(b, 2 * mx as u32 + 1)? as i32;
    // decode_signed_subexp_with_ref entre -mx y mx + 1.
    let total = 2 * mx + 1;
    let r = ((anterior >> resto) - base).saturating_add(mx).clamp(0, total - 1);
    let descentrar = |r: i32, v: i32| {
        if v > 2 * r {
            v
        } else if v & 1 != 0 {
            r - ((v + 1) >> 1)
        } else {
            r + (v >> 1)
        }
    };
    let x = if 2 * r <= total { descentrar(r, v) } else { total - 1 - descentrar(total - 1 - r, v) };
    Ok(((x - mx) << resto) + if diagonal { 1 << 16 } else { 0 })
}

/// Si las deformaciones de `p` se pueden aplicar (§7.11.3.6).
fn deformacion_valida(p: &[i32; 6]) -> bool {
    if p[2] <= 0 {
        return false;
    }
    let d = p[2].unsigned_abs();
    let corrido = 31 - d.leading_zeros();
    let e = d - (1 << corrido);
    let f = if corrido > 8 { (e + (1 << (corrido - 9))) >> (corrido - 8) } else { e << (8 - corrido) };
    // Div_Lut de la norma: 2^22 / (256 + f), redondeado.
    let divisor = i64::from(((1u32 << 22) + (256 + f) / 2) / (256 + f));
    let desplazamiento = corrido + 14;
    let redondear = |x: i64, n: u32| {
        let medio = if n == 0 { 0 } else { 1i64 << (n - 1) };
        if x < 0 { -((-x + medio) >> n) } else { (x + medio) >> n }
    };
    let acotar = |x: i64| x.clamp(-32768, 32767);
    let alfa = acotar(i64::from(p[2]) - (1 << 16));
    let beta = acotar(i64::from(p[3]));
    let v = i64::from(p[4]) * (1 << 16);
    let gamma = acotar(redondear(v.saturating_mul(divisor), desplazamiento));
    let w = i64::from(p[3]) * i64::from(p[4]);
    let delta = acotar(i64::from(p[5]) - redondear(w.saturating_mul(divisor), desplazamiento) - (1 << 16));
    let fino = |x: i64| redondear(x, 6) << 6;
    let (alfa, beta, gamma, delta) = (fino(alfa), fino(beta), fino(gamma), fino(delta));
    4 * alfa.abs() + 7 * beta.abs() < 1 << 16 && 4 * gamma.abs() + 4 * delta.abs() < 1 << 16
}

fn movimiento_global(b: &mut Bits<'_>, c: &mut Cabecera, principal: Option<&Referencia>) -> Result<(), Fallo> {
    for referencia in 1..8 {
        let tipo = if !b.si()? {
            0
        } else if b.si()? {
            2
        } else if b.si()? {
            1
        } else {
            3
        };
        c.globales_tipo[referencia] = tipo;
        let antes = principal.map_or([0, 0, 1 << 16, 0, 0, 1 << 16], |p| p.globales[referencia]);
        let alta = c.alta_precision;
        let p = &mut c.globales[referencia];
        let leer = |b: &mut Bits<'_>, p: &mut [i32; 6], i: usize| -> Result<(), Fallo> {
            p[i] = global(b, antes[i], i, tipo, alta)?;
            Ok(())
        };
        if tipo >= 2 {
            leer(b, p, 2)?;
            leer(b, p, 3)?;
            if tipo == 3 {
                leer(b, p, 4)?;
                leer(b, p, 5)?;
            } else {
                p[4] = -p[3];
                p[5] = p[2];
            }
        }
        if tipo >= 1 {
            leer(b, p, 0)?;
            leer(b, p, 1)?;
        }
        c.globales_invalidas[referencia] = !deformacion_valida(p);
    }
    Ok(())
}

/// Salta `film_grain_params`; el grano no se aplica.
fn grano(b: &mut Bits<'_>, inter: bool) -> Result<(), Fallo> {
    if !b.si()? {
        return Ok(());
    }
    b.u(16)?; // grain_seed
    if inter && !b.si()? {
        b.u(3)?;
        return Ok(());
    }
    let puntos = |b: &mut Bits<'_>, tope: u32| -> Result<u32, Fallo> {
        let n = b.u(4)?;
        if n > tope {
            return Err(mal("demasiados puntos de grano"));
        }
        b.saltar(16 * n)?;
        Ok(n)
    };
    let y = puntos(b, 14)?;
    let de_luma = b.si()?;
    let (cb, cr) = if de_luma || y == 0 { (0, 0) } else { (puntos(b, 10)?, puntos(b, 10)?) };
    b.u(2)?; // grain_scaling_minus_8
    let retardo = b.u(2)?;
    let mut posiciones = 2 * retardo * (retardo + 1);
    if y != 0 {
        b.saltar(8 * posiciones)?;
        posiciones += 1;
    }
    if de_luma || cb != 0 {
        b.saltar(8 * posiciones)?;
    }
    if de_luma || cr != 0 {
        b.saltar(8 * posiciones)?;
    }
    b.saltar(4)?; // ar_coeff_shift y grain_scale_shift
    for n in [cb, cr] {
        if n != 0 {
            b.saltar(25)?;
        }
    }
    b.saltar(2) // overlap_flag y clip_to_restricted_range
}

/// La `uncompressed_header` de un cuadro. `huecos` son las referencias que hay
/// guardadas; `capa` es (temporal, espacial) de la OBU.
pub(crate) fn cuadro(
    b: &mut Bits<'_>,
    s: &Secuencia,
    huecos: &[Option<&Referencia>; 8],
    capa: (u32, u32),
) -> Result<Cuadro, Fallo> {
    let mut huecos = *huecos;
    let mut c = Cabecera { principal: SIN_PRINCIPAL, ..Default::default() };
    for (i, g) in c.globales.iter_mut().enumerate() {
        *g = if i == 0 { [0; 6] } else { [0, 0, 1 << 16, 0, 0, 1 << 16] };
    }
    let mostrable;
    if s.reducida {
        c.visible = true;
        mostrable = false;
    } else {
        if b.si()? {
            let sitio = b.u(3)? as usize;
            return Ok(Cuadro::Repetido(sitio));
        }
        c.tipo = b.u(2)?;
        c.visible = b.si()?;
        if c.visible
            && let Some((_, presentacion)) = s.modelo
            && !s.intervalos_iguales
        {
            b.saltar(presentacion)?;
        }
        mostrable = if c.visible { c.tipo != 0 } else { b.si()? };
        c.resiliente = c.tipo == 3 || (c.tipo == 0 && c.visible) || b.si()?;
    }
    if c.tipo == 0 && c.visible {
        huecos = [None; 8];
    }
    c.sin_adaptar = b.si()?;
    c.pantalla = if s.pantalla == 2 { b.si()? } else { s.pantalla == 1 };
    if c.pantalla {
        c.entero = if s.entero == 2 { b.si()? } else { s.entero == 1 };
    }
    if let Some((_, largo)) = s.identificadores {
        b.saltar(largo)?;
    }
    let tamano_propio = c.tipo == 3 || (!s.reducida && b.si()?);
    c.orden = b.u(s.bits_de_orden)?;
    if !(c.intra() || c.resiliente) {
        c.principal = b.u(3)? as usize;
    }
    if let Some((retirada, _)) = s.modelo
        && b.si()?
    {
        for &(capas, con_modelo) in &s.puntos {
            let en_capa = capas == 0 || (capas >> capa.0 & 1 != 0 && capas >> (capa.1 + 8) & 1 != 0);
            if con_modelo && en_capa {
                b.saltar(retirada)?;
            }
        }
    }
    c.refrescar = if c.tipo == 3 || (c.tipo == 0 && c.visible) { 0xff } else { b.u(8)? };
    if (!c.intra() || c.refrescar != 0xff) && s.bits_de_orden > 0 && c.resiliente {
        for h in &mut huecos {
            let orden = b.u(s.bits_de_orden)?;
            if h.is_some_and(|r| r.orden != orden) {
                *h = None;
            }
        }
    }

    let tamano = |b: &mut Bits<'_>, c: &mut Cabecera| -> Result<(), Fallo> {
        if tamano_propio {
            c.ancho = b.u(s.bits_de_ancho)? + 1;
            c.alto = b.u(s.bits_de_alto)? + 1;
        } else {
            (c.ancho, c.alto) = (s.ancho, s.alto);
        }
        Ok(())
    };
    let superres = |b: &mut Bits<'_>| -> Result<(), Fallo> {
        if s.superresolucion && b.si()? {
            return Err(Fallo::no_soportado("AV1 con superresolución"));
        }
        Ok(())
    };
    let tamano_de_pintado = |b: &mut Bits<'_>| -> Result<(), Fallo> {
        if b.si()? {
            b.saltar(32)?;
        }
        Ok(())
    };
    let falta = || mal("faltan los cuadros de referencia: hay que empezar en un cuadro clave");

    if c.intra() {
        tamano(b, &mut c)?;
        superres(b)?;
        tamano_de_pintado(b)?;
        if c.pantalla {
            c.intrabc = b.si()?;
        }
    } else {
        let mut cortas = false;
        if s.bits_de_orden > 0 {
            cortas = b.si()?;
            if cortas {
                let ultima = b.u(3)? as usize;
                let dorada = b.u(3)? as usize;
                c.indices = referencias_cortas(s.bits_de_orden, c.orden, &huecos, ultima, dorada);
            }
        }
        for indice in &mut c.indices {
            if !cortas {
                *indice = b.u(3)? as usize;
            }
            if let Some((delta, _)) = s.identificadores {
                b.saltar(delta)?;
            }
        }
        let mut de_referencia = None;
        if tamano_propio && !c.resiliente {
            for &i in &c.indices {
                if b.si()? {
                    let r = huecos[i & 7].ok_or_else(falta)?;
                    de_referencia = Some((r.ancho, r.alto));
                    break;
                }
            }
        }
        match de_referencia {
            Some((ancho, alto)) => {
                (c.ancho, c.alto) = (ancho, alto);
                superres(b)?;
            }
            None => {
                tamano(b, &mut c)?;
                superres(b)?;
                tamano_de_pintado(b)?;
            }
        }
        if !c.entero {
            c.alta_precision = b.si()?;
        }
        c.filtro_de_interpolacion = if b.si()? { 4 } else { b.u(2)? };
        c.modo_conmutable = b.si()?;
        if !c.resiliente && s.vectores_de_referencia {
            c.usa_vectores_de_referencia = b.si()?;
        }
    }
    if c.ancho < 16 || c.alto < 16 || c.ancho > LADO || c.alto > LADO {
        return Err(Fallo::no_soportado(&format!("AV1 de {}×{}", c.ancho, c.alto)));
    }
    c.sin_guardar_probabilidades = s.reducida || c.sin_adaptar || b.si()?;

    let principal = if c.principal == SIN_PRINCIPAL {
        None
    } else {
        Some(huecos[c.indices[c.principal] & 7].ok_or_else(falta)?)
    };
    let mut ordenes = [0; 7];
    if !c.intra() {
        for (o, &i) in ordenes.iter_mut().zip(&c.indices) {
            let r = huecos[i & 7].ok_or_else(falta)?;
            if r.bits != s.bits {
                return Err(mal("una referencia de otra profundidad"));
            }
            *o = r.orden;
        }
    }

    c.baldosas = baldosas(b, s, c.ancho, c.alto)?;

    c.q_base = b.u(8)?;
    c.dq_y_dc = delta_q(b)?;
    let uv_distintas = s.uv_aparte && b.si()?;
    c.dq_u_dc = delta_q(b)?;
    c.dq_u_ac = delta_q(b)?;
    (c.dq_v_dc, c.dq_v_ac) = if uv_distintas { (delta_q(b)?, delta_q(b)?) } else { (c.dq_u_dc, c.dq_u_ac) };
    if b.si()? {
        let y = b.u(4)?;
        let u = b.u(4)?;
        c.matrices = Some([y, u, if s.uv_aparte { b.u(4)? } else { u }]);
    }
    segmentacion(b, &mut c, principal)?;
    if c.q_base > 0 && b.si()? {
        c.delta_q = Some(b.u(2)?);
        if !c.intrabc && b.si()? {
            let resolucion = b.u(2)?;
            c.delta_lf = Some((resolucion, b.si()?));
        }
    }

    let sin_deltas = c.dq_y_dc == 0 && c.dq_u_dc == 0 && c.dq_u_ac == 0 && c.dq_v_dc == 0 && c.dq_v_ac == 0;
    for (i, sin_perdida) in c.sin_perdida_por_segmento.iter_mut().enumerate() {
        let q = (c.q_base as i32 + c.rasgos[i][0].unwrap_or(0)).clamp(0, 255);
        *sin_perdida = q == 0 && sin_deltas;
    }
    c.sin_perdida = c.sin_perdida_por_segmento.iter().all(|&x| x);

    filtro(b, &mut c, principal)?;
    if !(c.sin_perdida || c.intrabc || !s.cdef) {
        c.cdef_amortiguacion = b.u(2)?;
        c.cdef_bits = b.u(2)?;
        for i in 0..1usize << c.cdef_bits {
            c.cdef_y[i] = b.u(6)?;
            c.cdef_uv[i] = b.u(6)?;
        }
    }
    if !(c.sin_perdida || c.intrabc || !s.restauracion) {
        // La lectura da conmutable en 1; la norma lo numera 3.
        const TIPOS: [u32; 4] = [0, 3, 1, 2];
        for t in &mut c.restauracion {
            *t = TIPOS[b.u(2)? as usize & 3];
        }
        if c.restauracion != [0; 3] {
            c.unidad_de_restauracion =
                if s.sb128 { incremento(b, 1, 2)? } else { incremento(b, 0, 2)? };
            if c.restauracion[1] != 0 || c.restauracion[2] != 0 {
                c.unidad_menor_en_croma = b.u1()?;
            }
        }
    }
    if !c.sin_perdida {
        c.modo_de_transformada = if b.si()? { 2 } else { 1 };
    }
    if !c.intra() {
        c.referencias_dobles = b.si()?;
    }
    if c.referencias_dobles
        && s.bits_de_orden > 0
        && let Some(par) = salto(s.bits_de_orden, c.orden, &ordenes)
    {
        c.con_salto = b.si()?;
        c.salto = par;
    }
    if !(c.intra() || c.resiliente || !s.movimiento_deformado) {
        c.deformado = b.si()?;
    }
    c.transformadas_reducidas = b.si()?;
    if !c.intra() {
        movimiento_global(b, &mut c, principal)?;
    }
    if s.grano && (c.visible || mostrable) {
        grano(b, c.tipo == 1)?;
    }
    Ok(Cuadro::Nuevo(c))
}
