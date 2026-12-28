//! El compresor del cable (DSC): se usa solo cuando un modo no cabe entero por
//! el enlace DisplayPort y el monitor sabe descomprimir. Los parámetros los
//! calcula la biblioteca `pantalla`; aquí se elige cuánto apretar y se ponen
//! en los registros.

use alloc::vec::Vec;

use pantalla::dsc::{self, Admite, Color, Parametros, Pedido};

use super::conector::Conexion;
use super::dp::{self, Capacidades};
use super::flujo;
use super::hpo;
use super::registros::*;
use super::salida::Camino;
use crate::dcn::tabla::Sitio;
use crate::interfaz::{Modo, R};

/// Lo más ancho que comprime de una vez el aparato.
const CORTE_MAXIMO: u32 = 5184;
/// Por debajo, los cortes rinden mal.
const CORTE_ALTO_MINIMO: u32 = 108;
/// El reloj del cuarto compresor va aparte de los otros tres.
const RELOJ_CUARTO: Sitio = Sitio(1, 0x45, 0);
const COMPRESORES: usize = 4;

/// El compresor de una salida y con qué parámetros.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Compresion {
    pub cual: usize,
    pub parametros: Parametros,
}

/// Los que se pueden usar.
pub fn cuantos(p: Puerto) -> usize {
    p.g.compresores.min(COMPRESORES)
}

/// `None` si el modo cabe sin comprimir; si no, cómo hay que comprimirlo.
/// Con `altos` cuentan también los enlaces de 128b/132b.
pub fn necesaria(p: Puerto, c: &Conexion, m: &Modo, bits: u8, altos: bool) -> R<Option<Parametros>> {
    let cap = dp::capacidades(p, c)?;
    if cap.maximo.alcanza(m.reloj_khz, u32::from(bits) * 48, false) || altos && hpo::cabe(p, &cap, m, bits) {
        return Ok(None);
    }
    elegir(p, c, m, bits, &cap)
        .map(Some)
        .map_err(|f| falla!("{} kHz de {} bits por color no caben en el enlace DP más rápido posible ({:?}), y comprimidos: {}", m.reloj_khz, bits, cap.maximo, f))
}

fn elegir(p: Puerto, c: &Conexion, m: &Modo, bits: u8, cap: &Capacidades) -> R<Parametros> {
    let fec = !c.es_panel();
    if fec && !cap.fec {
        return Err(falla!("no soportado: el monitor no corrige errores del enlace, y comprimir lo exige"));
    }
    let v = c.dpcd_leer(p, 0x60, 16)?;
    let admite = <&[u8; 16]>::try_from(&v[..]).ok().and_then(Admite::leer).ok_or_else(|| falla!("no soportado: el monitor no descomprime"))?;
    // Millones de puntos por segundo que descomprime en cada corte.
    let tasa = match v[0xb] & 0xf {
        0 => return Err(falla!("no soportado: el monitor no dice a qué velocidad descomprime RGB")),
        1 => 340,
        15 => 170,
        n => 300 + 50 * u32::from(n),
    };
    let cortes = [1u8, 2, 4]
        .into_iter()
        .find(|&n| {
            let k = u32::from(n);
            admite.cortes.contains(&n)
                && m.ancho % k == 0
                && m.ancho / k <= CORTE_MAXIMO
                && (admite.corte_ancho_maximo == 0 || m.ancho / k <= admite.corte_ancho_maximo)
                && m.reloj_khz <= k * tasa * 1000
        })
        .ok_or_else(|| falla!("no soportado: con hasta 4 cortes no alcanza; el monitor hace {:?} de {} millones de puntos por segundo", admite.cortes, tasa))?;
    let corte_alto = (CORTE_ALTO_MINIMO..=m.alto).step_by(2).find(|h| m.alto % h == 0).unwrap_or(m.alto);
    let mut ultimo = falla!("ni a 8 bits por punto caben");
    for bpp in [12u16, 10, 8] {
        if u32::from(bpp) >= 3 * u32::from(bits) || !cap.maximo.alcanza(m.reloj_khz, u32::from(bpp) * 16, fec) {
            continue;
        }
        let pedido = Pedido { ancho: m.ancho, alto: m.alto, color: Color::Rgb, bits, bpp_16: bpp * 16, cortes, corte_alto };
        match dsc::parametros(&admite, &pedido) {
            Ok(k) => return Ok(k),
            Err(f) => ultimo = falla!("{}", f),
        }
    }
    Err(ultimo)
}

/// Enciende o apaga la energía del compresor `i`.
fn energia(p: Puerto, i: usize, si: bool) -> R<()> {
    let dominio = match p.g.propios {
        // La 2.1 los tiene en el mismo lugar que la 2.0.
        None => Sitio(2, 0xa1, 2),
        Some(x) if x.dominio_dsc != Sitio(0, 0, 0) => x.dominio_dsc,
        Some(_) => return Ok(()),
    };
    let quiere = if si { 0 } else { 2 << 30 };
    if p.lx(dominio, 1, i) & 3 << 30 == quiere {
        return Ok(());
    }
    let permiso = p.l(PETICION_IP);
    p.c(PETICION_IP, 1, 1);
    p.cx(dominio, 0, i, 1 << 8, u32::from(!si) << 8);
    let r = p.esperax("cambiar la energía de un compresor", dominio, 1, i, 3 << 30, quiere, 1_000);
    p.e(PETICION_IP, permiso);
    r.map(drop)
}

/// El reloj del compresor `i`: entero, o la referencia lenta.
fn reloj(p: Puerto, i: usize, si: bool) {
    /// Las compuertas de estos relojes (3.5 en adelante).
    const COMPUERTAS: Sitio = Sitio(1, 0xa9, 0);
    let divisor = if i < 3 { Sitio(1, 0x6c + i as u32, 0) } else { RELOJ_CUARTO };
    let nuevo = p.g.desde((3, 5, 0));
    if nuevo && si {
        p.cx(COMPUERTAS, 0, 0, 1 << (8 + i), 1 << (8 + i));
    }
    let parte = match (p.g.version.0, si) {
        (4, true) => 1 | 1 << 16,
        (3, false) if nuevo => 1 << 16,
        _ => 0,
    };
    p.cx(divisor, 0, 0, 0xff | 0xff << 16, parte);
    // Antes de la 3.5 el divisor encendido es para frenarlo.
    p.cr(COMPRESOR_DTO_CONTROL, 1 << i, u32::from(nuevo && si) << i);
    if nuevo && !si {
        p.cx(COMPUERTAS, 0, 0, 1 << (8 + i), 0);
    }
}

/// Bytes por punto con 28 bits de fracción.
fn bytes_por_punto(k: &Parametros) -> u32 {
    let ancho = u64::from(k.corte_ancho).max(1);
    ((u64::from(k.trozo) << 28) + ancho - 1).checked_div(ancho).unwrap_or(0) as u32
}

fn registros(k: &Parametros) -> [u32; 23] {
    let par = |bajo: u16, alto: u16| u32::from(bajo) | u32::from(alto) << 16;
    let tramo = |i: usize| {
        let (minimo, maximo, desvio) = k.tramos[i];
        u32::from(minimo & 0x1f) | u32::from(maximo & 0x1f) << 5 | u32::from(desvio as u8 & 0x3f) << 10
    };
    let umbral = |i: usize| u32::from(k.umbrales[i]);
    let cuatro = |i: usize| umbral(i) | umbral(i + 1) << 8 | umbral(i + 2) << 16 | umbral(i + 3) << 24;
    let limite = u32::from(k.limite_cuantizador);
    let mut r = [0; 23];
    r[0] = u32::from(k.menor) | u32::from(k.linea_bits & 0xf) << 24 | u32::from(k.bits) << 28;
    r[1] = u32::from(k.bpp_16 & 0x3ff) | u32::from(k.color == Color::Rgb) << 12 | u32::from(k.prediccion) << 13 | u32::from(k.trozo) << 16;
    r[2] = par(k.ancho, k.alto);
    r[3] = par(k.corte_ancho, k.corte_alto);
    r[4] = u32::from(k.retraso_inicial & 0x3ff);
    r[5] = par(u16::from(k.escala_inicial & 0x3f), k.escala_sube);
    r[6] = u32::from(k.escala_baja & 0xfff) | u32::from(k.primera_linea & 0x1f) << 16 | u32::from(k.segunda_linea.0 & 0x1f) << 24;
    r[7] = par(k.otras_lineas, k.corte_desvio);
    r[8] = par(k.segunda_linea.1, k.segunda_linea.2);
    r[9] = par(k.desplazamiento_inicial, k.desplazamiento_final);
    r[10] = u32::from(k.plano_minimo & 0x1f) | u32::from(k.plano_maximo & 0x1f) << 8 | dsc::MODELO << 16;
    r[11] = u32::from(dsc::FACTOR_DE_BORDE) | limite << 8 | limite << 16 | u32::from(dsc::DESVIO_OBJETIVO) << 24 | u32::from(dsc::DESVIO_OBJETIVO) << 28;
    r[12] = cuatro(0);
    r[13] = cuatro(4);
    r[14] = cuatro(8);
    r[15] = umbral(12) | umbral(13) << 8 | tramo(0) << 16;
    for (n, v) in r[16..].iter_mut().enumerate() {
        *v = tramo(2 * n + 1) | tramo(2 * n + 2) << 16;
    }
    r
}

/// Pone el compresor de `c`, si lleva, entre su ajuste final y su codificador,
/// y manda los parámetros al monitor en cada cuadro. Va con los tiempos
/// andando y el enlace entrenado, antes de mandar video.
pub fn poner(p: Puerto, c: &Camino) -> R<()> {
    let Some(x) = &c.compresion else {
        return quitar(p, c);
    };
    let (i, k) = (x.cual, &x.parametros);
    c.conexion.dpcd_escribir(p, 0x160, &[1])?;
    energia(p, i, true)?;
    reloj(p, i, true);
    let d = |r| inst(r, PASO_COMPRESOR, i);
    if p.g.desde((3, 5, 0)) && p.g.version.0 == 3 {
        p.c(d(COMPRESOR_MEMORIA), 3 << 4 | 1 << 8, 0);
    }
    let cortes = u32::from(k.ancho.div_ceil(k.corte_ancho.max(1)));
    let filas = u32::from(k.alto / k.corte_alto.max(1));
    p.e(d(COMPRESOR_DEPURAR), 0);
    // El 0 del formato es RGB.
    p.e(d(COMPRESOR_ENTRADA), u32::from(k.bits) << 16);
    if p.g.version.0 != 4 {
        p.e(d(COMPRESOR_ENTRADA + 1), u32::from(k.ancho) | u32::from(k.alto) << 16);
    }
    let reiniciar = if cortes > 1 { 0xf } else { 0 };
    p.e(d(COMPRESOR_CORTES), reiniciar | cortes.saturating_sub(1) << 4 | u32::from(k.menor >= 2) << 8 | filas.saturating_sub(1) << 16);
    p.e(d(COMPRESOR_CORTES + 1), k.memoria_bits & 0x3_ffff);
    for (n, v) in registros(k).into_iter().enumerate() {
        p.e(d(COMPRESOR_PPS + n as u32), v);
    }
    p.c(d(COMPRESOR_CONTROL), 1, 1);
    p.c(COMPRESOR_DE_QUIEN + i as u32, 1 | 7 << 4, 1 | (c.opp as u32) << 4);

    let o = |r| inst(r, PASO_ODM, c.otg);
    let bytes = bytes_por_punto(k);
    p.c(o(OPTC_FORMATO), 3 << 4, 1 << 4);
    p.e(o(OPTC_BYTES), bytes);
    p.c(o(OPTC_ANCHO), 0x1fff << 16, u32::from(k.corte_ancho) << 16);
    let e = |r| inst(r, PASO_DIG, c.fe);
    match p.g.version {
        // Lo saca del ajuste de los tiempos.
        (4, ..) => {}
        v if v >= (3, 1, 4) && !matches!(v, (3, 1, 5 | 6)) => p.c(e(DP_COMPRIMIDO), 1, 1),
        _ => {
            p.c(e(DP_COMPRIMIDO), 3 | 0x1fff << 16, 1 | u32::from(k.corte_ancho) << 16);
            p.e(e(DP_COMPRIMIDO_BYTES), bytes);
        }
    }
    mandar_parametros(p, c.fe, &k.pps())
}

/// Dónde se pide el paquete 11, desde la 3.0.
fn paquete_11(p: Puerto) -> Sitio {
    if p.g.desde((3, 5, 0)) { Sitio(2, 0x2177, 0x124) } else { Sitio(2, 0x2161, 0x100) }
}

fn mandar_parametros(p: Puerto, fe: usize, pps: &[u8; 128]) -> R<()> {
    let d = |r| inst(r, PASO_DIG, fe);
    // Este paquete lleva 128 bytes, en cuatro lugares seguidos.
    p.c(d(DP_SECUNDARIOS2), 1 << 28, 1 << 28);
    let partes: Vec<[u8; 32]> = pps.chunks_exact(32).filter_map(|b| b.try_into().ok()).collect();
    let linea = 2;
    if p.g.desde((3, 0, 0)) {
        for (n, datos) in (11u32..).zip(&partes) {
            flujo::guardar_paquete(p, fe, n, dsc::CABECERA_DP, datos)?;
        }
        p.cx(paquete_11(p), 0, fe, 0xffff << 16, linea << 16);
    } else {
        p.c(d(AFMT_CONTROL), 1, 1);
        p.espera("escribir los parámetros de la compresión", d(AFMT_VBI), 1 << 16, 0, 1_000)?;
        p.c(d(AFMT_VBI), 1 << 17 | 0xf << 28, 1 << 17 | 7 << 28);
        p.e(d(AFMT_CABECERA), u32::from_le_bytes(dsc::CABECERA_DP));
        for (n, datos) in (7u32..).zip(&partes) {
            p.c(d(AFMT_VBI), 0xf << 28, n << 28);
            for (k, b) in datos.chunks_exact(4).enumerate() {
                p.e(d(AFMT_DATOS + k as u32), u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
            }
        }
        p.c(d(AFMT_ACTUALIZAR), 1 << 30, 1 << 30);
        p.c(d(DP_SECUNDARIOS6), 0xffff, linea);
    }
    // El aviso de que viene comprimido, después del paquete.
    p.c(d(DP_AVISO_VBID), 1 << 15 | 0xffff << 16, (linea + 1) << 16);
    if p.g.desde((3, 0, 0)) {
        p.cx(paquete_11(p), 0, fe, 1 << 4, 1 << 4);
        p.c(d(DP_SECUNDARIOS), 1, 1);
    } else {
        p.c(d(DP_SECUNDARIOS), 1 | 1 << 27, 1 | 1 << 27);
    }
    Ok(())
}

/// Deja pasar los puntos sin comprimir por el camino de `c`.
fn quitar(p: Puerto, c: &Camino) -> R<()> {
    let o = inst(OPTC_FORMATO, PASO_ODM, c.otg);
    if p.l(o) & 3 << 4 == 0 {
        return Ok(());
    }
    p.c(o, 3 << 4, 0);
    p.e(inst(OPTC_BYTES, PASO_ODM, c.otg), 0);
    p.c(inst(OPTC_ANCHO, PASO_ODM, c.otg), 0x1fff << 16, 0);
    let e = |r| inst(r, PASO_DIG, c.fe);
    if p.g.version.0 != 4 {
        p.c(e(DP_COMPRIMIDO), 3, 0);
    }
    if p.g.desde((3, 0, 0)) {
        p.cx(paquete_11(p), 0, c.fe, 1 << 4, 0);
    } else {
        p.c(e(DP_SECUNDARIOS), 1 << 27, 0);
    }
    p.c(e(DP_SECUNDARIOS2), 1 << 28, 0);
    Ok(())
}

/// Con la salida ya detenida: suelta su compresor y lo apaga.
pub fn soltar(p: Puerto, c: &Camino) -> R<()> {
    let Some(x) = &c.compresion else { return Ok(()) };
    let r = quitar(p, c);
    p.c(COMPRESOR_DE_QUIEN + x.cual as u32, 1, 0);
    p.c(inst(COMPRESOR_CONTROL, PASO_COMPRESOR, x.cual), 1, 0);
    reloj(p, x.cual, false);
    r.and(energia(p, x.cual, false))
}
