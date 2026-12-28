//! Las cuentas del motor de pantalla, sin tocar registros: tiempos, plazos de
//! la lectura de memoria, marcas, escalado y curvas. Todo en enteros: los
//! programas de Nuvarok no usan coma flotante.

use alloc::vec::Vec;

use super::registros::*;
use crate::dcn::generacion::{CEZANNE, Generacion};
use crate::interfaz::{Modo, R};

/// Una razón de escalado 1:1 (19 bits de fracción).
pub const UNO: u32 = 1 << 19;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cuadro {
    pub x: u32,
    pub y: u32,
    pub ancho: u32,
    pub alto: u32,
}

/// Los tiempos como los cuenta el OTG: desde el inicio de cada sincronía.
#[derive(Clone, Copy, Debug)]
pub struct Tiempos {
    /// Reloj de referencia del lector de memoria de esta gráfica.
    pub ref_khz: u32,
    /// Memoria intermedia de cada tubería, en bytes.
    pub intermedia: u64,
    pub pixel_khz: u32,
    pub h_total: u32,
    pub h_borrado: u32,
    pub h_activo: u32,
    pub h_sinc: u32,
    pub v_total: u32,
    pub v_borrado: u32,
    pub v_activo: u32,
    pub v_sinc: u32,
}

impl Tiempos {
    pub fn de(g: &Generacion, m: &Modo) -> R<Tiempos> {
        let orden = m.ancho > 0
            && m.alto > 0
            && m.ancho <= m.h_sinc_inicio
            && m.h_sinc_inicio < m.h_sinc_fin
            && m.h_sinc_fin <= m.h_total
            && m.alto <= m.v_sinc_inicio
            && m.v_sinc_inicio < m.v_sinc_fin
            && m.v_sinc_fin <= m.v_total;
        if !orden || m.entrelazado || m.reloj_khz < 13_000 || m.h_total > 0x4000 || m.v_total > 0x4000 {
            return Err(falla!("modo que este motor no puede programar (progresivo, desde 13 MHz, hasta 16384 por lado): {:?}", m));
        }
        let h_borrado = m.h_total - (m.h_sinc_inicio - m.ancho);
        let v_borrado = m.v_total - (m.v_sinc_inicio - m.alto);
        Ok(Tiempos {
            ref_khz: g.ref_khz,
            intermedia: g.intermedia,
            pixel_khz: m.reloj_khz,
            h_total: m.h_total,
            h_borrado,
            h_activo: h_borrado - m.ancho,
            h_sinc: m.h_sinc_fin - m.h_sinc_inicio,
            v_total: m.v_total,
            v_borrado,
            v_activo: v_borrado - m.alto,
            v_sinc: m.v_sinc_fin - m.v_sinc_inicio,
        })
    }

    fn linea_ns(&self) -> u64 {
        u64::from(self.h_total) * 1_000_000 / u64::from(self.pixel_khz)
    }

    /// El blanqueo vertical en ciclos de referencia.
    pub fn blanqueo_ref(&self) -> u64 {
        self.linea_ref() * u64::from(self.v_total - (self.v_borrado - self.v_activo))
    }

    /// Una línea en ciclos de referencia.
    fn linea_ref(&self) -> u64 {
        en_ref(u64::from(self.h_total), self)
    }
}

/// Píxeles de pantalla pasados a ciclos de referencia.
fn en_ref(pixeles: u64, t: &Tiempos) -> u64 {
    pixeles * u64::from(t.ref_khz) / u64::from(t.pixel_khz)
}

#[derive(Clone, Copy, Debug)]
pub struct Relojes {
    pub disp_khz: u32,
    pub dpp_khz: u32,
    /// El reloj de datos más bajo al que baja la memoria estando ociosa.
    pub dormido_khz: u32,
}

/// Cuándo, dentro del blanqueo vertical, se toma lo nuevo y se empieza a leer.
#[derive(Clone, Copy, Debug)]
pub struct Sincronia {
    pub inicio: u32,
    pub cambio: u32,
    pub cambio_ancho: u32,
    pub listo: u32,
    pub fp2: u32,
    pub tras_sinc: bool,
}

pub fn sincronia(t: &Tiempos, r: &Relojes) -> Sincronia {
    let ciclos = |n: u64, khz: u32| (n * u64::from(t.pixel_khz)).div_ceil(u64::from(khz.max(1)));
    let paso = ciclos(16, r.dpp_khz) + ciclos(24, r.disp_khz);
    let cambio = t.h_total.div_ceil(4);
    let cambio_ancho = (ciclos(14, r.dormido_khz) + ciclos(12, r.dpp_khz) + paso).min(0x3ff) as u32;
    let listo = ciclos(150, r.dpp_khz).max(paso + ciclos(20, r.dormido_khz) + ciclos(10, r.dpp_khz)).min(0xffff) as u32;
    // Lo antes posible: deja todo el blanqueo para adelantar la lectura.
    let alto = t.v_borrado - t.v_activo;
    let inicio = (t.v_total - alto).saturating_sub(1).clamp(1, 0x3ff);
    let espera = (cambio + cambio_ancho + listo) / t.h_total;
    Sincronia {
        inicio,
        cambio,
        cambio_ancho,
        listo,
        fp2: inicio.saturating_sub(t.v_activo + 1),
        tras_sinc: inicio.saturating_sub(espera) <= t.v_activo,
    }
}

/// Cómo se escala un eje: razón origen/destino, posición inicial y tomas del filtro.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Eje {
    pub razon: u32,
    pub inicio: u32,
    pub tomas: u32,
}

/// `corte` es la parte no entera del origen que quedó fuera de la pantalla.
fn eje(origen: u32, destino: u32, corte: u32, maximo: u32) -> R<Eje> {
    let razon = ((u64::from(origen) << 19) / u64::from(destino.max(1))) as u32;
    if razon > 4 * UNO || razon < UNO / 16 {
        return Err(falla!("escalar {} a {}: el motor reduce hasta 4 veces y amplía hasta 16", origen, destino));
    }
    let queridas = if razon <= UNO { 4 } else { (2 * razon.div_ceil(UNO)).min(8) };
    let tomas = queridas.min(maximo & !1);
    if tomas < 2 || tomas * UNO < razon {
        return Err(falla!("escalar {} a {}: la memoria de líneas solo alcanza para {} tomas", origen, destino, maximo));
    }
    Ok(Eje { razon, inicio: ((razon + (tomas + 1) * UNO) / 2 + corte) & !0x1f, tomas })
}

/// Un plano ya recortado a la pantalla.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Encaje {
    pub vista: Cuadro,
    pub destino: Cuadro,
    pub h: Eje,
    pub v: Eje,
}

impl Encaje {
    pub fn escala(&self) -> bool {
        self.h.razon != UNO || self.v.razon != UNO
    }
}

/// Recorta `destino` (puede salirse) a la pantalla y calcula el escalado.
/// Devuelve `None` si no se ve nada.
pub fn encajar(origen: Cuadro, x: i32, y: i32, ancho: u32, alto: u32, pantalla: (u32, u32)) -> R<Option<Encaje>> {
    if origen.ancho == 0 || origen.alto == 0 || ancho == 0 || alto == 0 {
        return Err(falla!("plano vacío: origen {:?}, destino {}x{}", origen, ancho, alto));
    }
    // (inicio en pantalla, largo visible, inicio en el origen, fracción, largo en el origen)
    let recortar = |pos: i32, largo: u32, limite: u32, o: u32, o_largo: u32| -> Option<(u32, u32, u32, u32, u32)> {
        let desde = i64::from(pos).max(0);
        let hasta = (i64::from(pos) + i64::from(largo)).min(i64::from(limite));
        if hasta <= desde {
            return None;
        }
        let en_origen = |d: i64| ((d - i64::from(pos)) as u64 * (u64::from(o_largo) << 19)) / u64::from(largo);
        let (a, b) = (en_origen(desde), en_origen(hasta));
        let primero = (a >> 19) as u32;
        let ultimo = (b.div_ceil(1 << 19) as u32).min(o_largo);
        Some((desde as u32, (hasta - desde) as u32, o + primero, (a & 0x7ffff) as u32, (ultimo - primero).max(1)))
    };
    let (Some(h), Some(v)) = (
        recortar(x, ancho, pantalla.0, origen.x, origen.ancho),
        recortar(y, alto, pantalla.1, origen.y, origen.alto),
    ) else {
        return Ok(None);
    };
    // Una línea guardada mide lo menor entre lo leído y lo mostrado, de a 6 píxeles.
    let particiones = (2744 / h.4.min(h.1).div_ceil(6)).min(64);
    let v_razon = (u64::from(origen.alto) << 19).div_ceil(u64::from(alto)) as u32;
    let tomas_v = particiones.saturating_sub(v_razon.div_ceil(UNO)).min(8);
    let mut eh = eje(origen.ancho, ancho, h.3, 8)?;
    let mut ev = eje(origen.alto, alto, v.3, tomas_v)?;
    if eh.razon == UNO && ev.razon == UNO {
        // Sin escalar no hay filtro: una toma por eje.
        eh = Eje { razon: UNO, inicio: 3 * UNO / 2, tomas: 1 };
        ev = eh;
    }
    Ok(Some(Encaje {
        vista: Cuadro { x: h.2, y: v.2, ancho: h.4, alto: v.4 },
        destino: Cuadro { x: h.0, y: v.0, ancho: h.1, alto: v.1 },
        h: eh,
        v: ev,
    }))
}

/// Marcas de agua en ciclos de referencia: con cuánta reserva se pide con
/// urgencia, se deja dormir a la memoria y se le permite cambiar de velocidad.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Marcas {
    pub urgente: u32,
    pub entrar: u32,
    pub salir: u32,
    pub cambio: u32,
}

/// Marcas para `planos` planos. La memoria de Renoir y Cezanne (DDR4 compartida
/// con el procesador) tarda 4 µs en lo urgente y 17 µs en volver de dormir; la
/// de las demás, lo que dice su generación. Se agrega margen y lo que tarda en
/// atenderse cada plano de más.
pub fn marcas(g: &Generacion, planos: u32) -> Marcas {
    let micros = |us: u32| us * g.ref_khz / 1000;
    let mas = micros(2) * planos.saturating_sub(1);
    if let Some(d) = g.demoras {
        return Marcas {
            urgente: micros(d.urgente + 8) + mas,
            entrar: micros(d.entrar + 2) + mas,
            salir: micros(d.salir + 2) + mas,
            cambio: micros(d.cambio + 6) + mas,
        };
    }
    Marcas { urgente: micros(12) + mas, entrar: micros(52) + mas, salir: micros(20) + mas, cambio: micros(46) + mas }
}

/// El reloj de datos mínimo, ociosa la memoria, para no quedarse sin píxeles.
pub fn dormido_khz(t: &Tiempos, anchos: &[u32]) -> u32 {
    let bytes: u64 = anchos.iter().map(|&a| u64::from(a) * 4).sum();
    // 32 bytes por ciclo, con 10 % de margen.
    let khz = bytes * 1_000_000 / t.linea_ns().max(1) / 32 * 11 / 10;
    (khz as u32).max(8_000)
}

fn entrega(e: &Encaje, t: &Tiempos, r: &Relojes, v_razon: u32) -> u64 {
    if v_razon <= UNO {
        return en_ref(u64::from(e.destino.ancho), t);
    }
    // Leyendo más de una línea por línea, el límite es lo que traga el escalador.
    let por_ciclo = if e.h.razon <= UNO { 2 * u64::from(UNO) } else { (2 * u64::from(e.h.razon)).min(4 * u64::from(UNO)) };
    u64::from(e.vista.ancho) * u64::from(t.ref_khz) * u64::from(UNO) / (por_ciclo * u64::from(r.dpp_khz.max(1)))
}

/// Los plazos de lectura de una tubería: registro (instancia 0) y valor.
pub fn plazos(e: &Encaje, t: &Tiempos, r: &Relojes, s: &Sincronia, m: &Marcas, cursor: u32) -> R<Vec<(u32, u32)>> {
    let v_razon = e.v.razon;
    let linea_ref = t.linea_ref();
    let bytes_linea = u64::from(e.vista.ancho) * 4;
    let reserva_ns = t.intermedia / bytes_linea * t.linea_ns() * u64::from(UNO) / u64::from(v_razon.max(UNO));
    let urgente_ns = u64::from(m.urgente) * 1_000_000 / u64::from(t.ref_khz);
    if reserva_ns < urgente_ns * 3 / 2 {
        return Err(falla!(
            "la memoria intermedia aguanta {} ns y lo urgente pide {} ns: {} píxeles por línea a {} kHz con reducción {:#x}",
            reserva_ns, urgente_ns, e.vista.ancho, t.pixel_khz, v_razon
        ));
    }
    let en_pixel = |ciclos: u64, khz: u32| (ciclos * u64::from(t.pixel_khz)).div_ceil(u64::from(khz.max(1)));
    let tras = en_pixel(85 + 6 + if e.escala() { 50 } else { 16 }, r.dpp_khz) + en_pixel(87, r.disp_khz);

    // Cuartos de línea que quedan para adelantar la lectura.
    let cuartos_ns = |ns: u64| (ns * 4).div_ceil(t.linea_ns().max(1));
    let cuartos_px = |px: u64| (px * 4).div_ceil(u64::from(t.h_total));
    let espera_ns = 34_000 + 24_000_000 / u64::from(r.dormido_khz.max(1));
    let gasto = cuartos_ns(espera_ns) + cuartos_px(u64::from(s.cambio + s.cambio_ancho + s.listo)) + cuartos_px(tras);
    let disponible = (u64::from(s.inicio) * 4).saturating_sub(gasto);
    let lineas = u64::from((e.v.inicio - UNO).div_ceil(UNO)) + 2;
    let anticipo = disponible.min((lineas + 6) * 4).min(255);
    // Un cuarto de línea para traducir y medio para la fila; el resto son líneas.
    let utiles = anticipo.saturating_sub(6);
    let v_previa = if utiles == 0 { u64::MAX } else { (lineas * 4 * u64::from(UNO)).div_ceil(utiles) }.max(u64::from(v_razon.max(UNO)));
    if v_previa > 4 * u64::from(UNO) {
        return Err(falla!(
            "el blanqueo vertical es muy corto para leer por adelantado: quedan {} cuartos de línea y hacen falta {} líneas ({:?})",
            disponible, lineas, s
        ));
    }
    let v_previa = v_previa as u32;

    let peticiones = u64::from(e.vista.ancho.div_ceil(64)) + 1;
    let grupos = u64::from(e.vista.ancho.div_ceil(2048));
    let normal = entrega(e, t, r, v_razon);
    let previa = entrega(e, t, r, v_previa);
    let por_peticion = |total: u64| ((total << 10) / peticiones).clamp(1, 0x7f_ffff) as u32;
    let fila = |lineas: u64| ((lineas * 4 * u64::from(UNO)) / u64::from(v_razon)).min(0x1_ffff) as u32;
    let grupo = |lineas: u64| (linea_ref * lineas * 11 / 16 * u64::from(UNO) / u64::from(v_razon) / grupos).min(0x7f_ffff) as u32;
    let en_vblank = (linea_ref / 2 / grupos).clamp(1, 0x7f_ffff) as u32;
    // Una memoria que tarda más en cambiar de velocidad que lo que dura el
    // blanqueo no puede hacerlo ahí: pedirlo dejaría a la tubería sin leer.
    let blanqueo = t.blanqueo_ref();
    let cambio = if u64::from(m.cambio) < blanqueo { m.cambio } else { 0 };
    let minimo = u64::from(cambio.max(m.entrar)) + 24 * u64::from(t.ref_khz) / u64::from(r.dormido_khz.max(1));

    let mut v = Vec::with_capacity(32);
    v.push((HUBP_BORRADO0, en_ref(u64::from(t.h_activo), t) as u32 & 0x1fff | t.v_activo << 16));
    v.push((HUBP_BORRADO1, t.v_borrado * 4));
    v.push((HUBP_LINEA_DESTINO, linea_destino(t)));
    v.push((HUBP_TRAS_ESCALADOR, en_ref(tras, t).min(0x1fff) as u32));
    v.push((HUBP_ANTICIPO, (anticipo as u32) << 24 | v_previa));
    v.push((HUBP_ANTICIPO_C, UNO));
    v.push((HUBP_VBLANK0, 1 | 2 << 8));
    v.push((HUBP_VBLANK1, en_vblank));
    v.push((HUBP_VBLANK3, en_vblank));
    v.push((HUBP_FLIP0, 1 | 2 << 8));
    v.push((HUBP_FLIP1, en_vblank));
    v.push((HUBP_FLIP2, en_vblank));
    v.push((HUBP_NOM0, fila(128)));
    v.push((HUBP_NOM1, grupo(128)));
    v.push((HUBP_NOM4, fila(8)));
    v.push((HUBP_NOM5, grupo(8)));
    v.push((HUBP_ENTREGA_PREVIA, previa.clamp(1, 0x1fff) as u32));
    v.push((HUBP_ENTREGA, normal.clamp(1, 0x1fff) as u32));
    v.push((HUBP_CURSOR_AJUSTE, 3 << 8));
    v.push((HUBP_FRECUENCIAS, frecuencias(t)));
    v.push((HUBP_LIMITE_DRQ, 0x7fff));
    v.push((HUBP_QOS, (4 * linea_ref).min(0x3fff) as u32 * (1 << 16)));
    v.push((HUBP_TTU_GLOBAL, minimo.min(0xff_ffff) as u32 | 14 << 28));
    v.push((HUBP_TTU0, por_peticion(normal) | 8 << 24));
    v.push((HUBP_TTU1, por_peticion(previa)));
    let c = plazo_cursor(e, t, cursor);
    v.push((HUBP_TTU_CURSOR0, c | 8 << 24));
    v.push((HUBP_TTU_CURSOR1, c));
    Ok(v)
}

fn linea_destino(t: &Tiempos) -> u32 {
    (u64::from(t.ref_khz) * u64::from(t.h_total) * 256 / u64::from(t.pixel_khz)).min(0x1f_ffff) as u32
}

fn frecuencias(t: &Tiempos) -> u32 {
    ((u64::from(t.ref_khz) << 19) / u64::from(t.pixel_khz)).min(0x1f_ffff) as u32
}

fn plazo_cursor(e: &Encaje, t: &Tiempos, ancho: u32) -> u32 {
    if ancho == 0 {
        return 0;
    }
    let ciclos = (u64::from(ancho) * u64::from(t.ref_khz) << 10) / u64::from(t.pixel_khz);
    let ciclos = ciclos * u64::from(UNO) / u64::from(e.h.razon.max(UNO));
    (ciclos / u64::from(ancho.div_ceil(64))).clamp(1, 0x7f_ffff) as u32
}

/// Coeficientes de un filtro: 33 fases (el resto es simétrico) de `tomas`
/// valores, con 12 bits de fracción y los dos bits bajos en cero, como los
/// guarda el escalador. Ampliando es un cúbico; reduciendo, un triángulo tan
/// ancho como las tomas, para no perder líneas finas.
pub fn coeficientes(e: &Eje) -> Vec<i32> {
    // Distancias en 1/64 de píxel.
    let cubico = |d: i64| -> i64 {
        let d = d.abs();
        let (d2, d3) = (d * d, d * d * d);
        if d < 64 {
            (3 * d3 - 5 * 64 * d2 + 2 * 262_144) / 128
        } else if d < 128 {
            (-d3 + 5 * 64 * d2 - 8 * 4096 * d + 4 * 262_144) / 128
        } else {
            0
        }
    };
    let n = i64::from(e.tomas);
    let mut salida = Vec::with_capacity(33 * e.tomas as usize);
    for fase in 0..=32i64 {
        let pesos: Vec<i64> = (0..n)
            .map(|i| {
                let d = (i - (n / 2 - 1)) * 64 - fase;
                if n == 4 && e.razon <= UNO { cubico(d) } else { (n * 32 - d.abs()).max(0) }
            })
            .collect();
        let suma: i64 = pesos.iter().sum::<i64>().max(1);
        let mut c: Vec<i32> = pesos.iter().map(|p| ((p * 1024 / suma) * 4) as i32).collect();
        // Lo que se pierde al redondear va a la toma más pesada: la suma es 1 exacto.
        let resto = 4096 - c.iter().sum::<i32>();
        if let Some(mayor) = c.iter_mut().max_by_key(|v| **v) {
            *mayor += resto;
        }
        salida.extend(c);
    }
    salida
}

/// Un valor de 32 bits de fracción en el formato flotante propio de la curva:
/// 6 bits de exponente (sesgo 31) y `mantisa` bits.
pub fn flotante(v: u64, mantisa: u32) -> u32 {
    if v == 0 {
        return 0;
    }
    let bit = 63 - v.leading_zeros();
    // Menores que 2^-31 no se representan: son cero.
    if bit < 2 {
        return 0;
    }
    let exponente = bit - 1;
    let resto = v - (1 << bit);
    let m = if bit >= mantisa { resto >> (bit - mantisa) } else { resto << (mantisa - bit) };
    exponente << mantisa | m as u32
}

/// Puntos que guarda la memoria de la curva.
pub const PUNTOS_CURVA: usize = 194;
/// Exponente donde empieza la primera región.
pub const REGION_INICIAL: u32 = 12;

/// Una curva de `muestras` valores repartidos parejo entre 0 y 1 (65535 = 1),
/// evaluada en los puntos de la memoria: 12 regiones que se duplican, de 16
/// pasos cada una, y el 1. Valores con 32 bits de fracción.
pub fn puntos_curva(muestras: &[u16]) -> Vec<u64> {
    let uno = 1u64 << 32;
    let valor = |i: usize| (u64::from(muestras[i]) << 32) / 65535;
    let en = |x: u64| {
        let p = x * (muestras.len() as u64 - 1);
        let i = (p >> 32) as usize;
        if i + 1 >= muestras.len() {
            return valor(muestras.len() - 1);
        }
        let f = (p & (uno - 1)) as i128;
        let (a, b) = (valor(i) as i128, valor(i + 1) as i128);
        (a + ((b - a) * f >> 32)) as u64
    };
    let mut puntos: Vec<u64> = (0..12u32)
        .flat_map(|region| (0..16u64).map(move |s| (16 + s) << (32 - REGION_INICIAL + region - 4)))
        .map(en)
        .collect();
    puntos.resize(PUNTOS_CURVA, valor(muestras.len() - 1));
    puntos
}

/// Comprueba las cuentas contra lo que se leyó de esta misma gráfica en marcha
/// a 1920×1080 y 75 Hz, y las propiedades de los filtros y la curva.
pub fn comprobar() -> R<()> {
    let m = Modo {
        ancho: 1920,
        alto: 1080,
        reloj_khz: 174_880,
        h_total: 2080,
        h_sinc_inicio: 1968,
        h_sinc_fin: 2000,
        v_total: 1121,
        v_sinc_inicio: 1083,
        v_sinc_fin: 1088,
        ..Modo::default()
    };
    let t = Tiempos::de(&CEZANNE, &m)?;
    let leido = [
        ("línea de destino", linea_destino(&t), 0x23ae7),
        ("frecuencias", frecuencias(&t), 0x2321f),
        ("fin de blanqueo", en_ref(u64::from(t.h_activo), &t) as u32, 0x1e),
        ("inicio de blanqueo", t.v_borrado * 4, 0x1178),
        ("calidad alta", (4 * t.linea_ref()) as u32 / 8, 0x8eb / 8),
        ("1.0", flotante(1 << 32, 12), 0x1f000),
        ("0.5", flotante(1 << 31, 12), 0x1e000),
    ];
    for (que, dio, debe) in leido {
        if dio != debe {
            return Err(falla!("{}: da {:#x} y la gráfica usa {:#x}", que, dio, debe));
        }
    }
    let r = Relojes { disp_khz: 400_000, dpp_khz: 400_000, dormido_khz: dormido_khz(&t, &[1920]) };
    let todo = Cuadro { x: 0, y: 0, ancho: 1920, alto: 1080 };
    let casos = [
        (todo, 0, 0, 1920, 1080),
        (Cuadro { ancho: 640, alto: 360, ..todo }, 100, 50, 1280, 720),
        (todo, 10, 10, 640, 360),
        (Cuadro { ancho: 300, alto: 200, ..todo }, -50, 1000, 300, 200),
    ];
    for (o, x, y, a, b) in casos {
        let Some(e) = encajar(o, x, y, a, b, (1920, 1080))? else { return Err(falla!("{:?} en {},{} no se ve", o, x, y)) };
        plazos(&e, &t, &r, &sincronia(&t, &r), &marcas(&CEZANNE, 2), 64)?;
        if e.destino.x + e.destino.ancho > 1920 || e.destino.y + e.destino.alto > 1080 {
            return Err(falla!("el plano se sale de la pantalla: {:?}", e));
        }
    }
    if encajar(todo, 1920, 0, 10, 10, (1920, 1080))?.is_some() {
        return Err(falla!("un plano fuera de la pantalla quedó visible"));
    }
    for (razon, tomas) in [(UNO / 2, 4), (UNO, 4), (2 * UNO, 4), (3 * UNO, 6), (4 * UNO, 8), (UNO, 2)] {
        let c = coeficientes(&Eje { razon, inicio: 0, tomas });
        for (fase, f) in c.chunks(tomas as usize).enumerate() {
            if f.iter().sum::<i32>() != 4096 || f.iter().any(|v| v % 4 != 0 || !(-8192..8192).contains(v)) {
                return Err(falla!("filtro de {} tomas, fase {}: {:?}", tomas, fase, f));
            }
        }
    }
    let recta: Vec<u16> = (0..=255u16).map(|i| i * 257).collect();
    let p = puntos_curva(&recta);
    if p.len() != PUNTOS_CURVA || p[192] != 1 << 32 || p.windows(2).any(|w| w[1] < w[0]) || p[176].abs_diff(1 << 31) > 1 << 12 {
        return Err(falla!("la curva recta no sale recta: {} puntos, medio {:#x}, último {:#x}", p.len(), p[176], p[192]));
    }
    Ok(())
}
