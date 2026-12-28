//! Lo que la capa LP se mide a sí misma: el ancho de los filtros de la radio
//! (RC), por un lazo interno con el generador de tonos, y la compensación I/Q
//! en recepción, con el ruido. Para medir se le imponen a la capa la posición
//! del conmutador y las ganancias, y después se le devuelven.

use controlador::espera;

use super::{PUERTA, T_GANANCIA_RX, T_VARIOS, radio, tablas};
use crate::d11::D11;

const AFE_DAC: u16 = 0x0439;
const AFE_IMPUESTO: u16 = 0x043B;
const AFE_IMPUESTO_VALOR: u16 = 0x043C;
pub(super) const CRS: u16 = 0x0410;
const CONTROL_LP: u16 = 0x0448;
const RF_IMPUESTO: u16 = 0x044C;
const RF_VALOR: u16 = 0x044D;
const IQ_ESPERA: u16 = 0x0481;
const IQ_MUESTRAS: u16 = 0x0482;
/// Los acumuladores, palabra alta y baja: producto, potencia en I y en Q.
const IQ_ACUMULADOS: [u16; 3] = [0x0483, 0x0485, 0x0487];
const COMPENSACION_RX: u16 = 0x049E;
const PCTL_ORDEN: u16 = 0x04A4;
const RF2_IMPUESTO: u16 = 0x04B0;
const RF2_VALOR: u16 = 0x04B1;
const ENVIO_GANANCIA: u16 = 0x04B5;
const RX_GANANCIA: u16 = 0x04B6;
const DDFS: u16 = 0x04B7;
const DDFS_PUNTERO: u16 = 0x04B8;
const DDFS_INCREMENTO: u16 = 0x04B9;

/// El modo del control de potencia, en `PCTL_ORDEN`.
const PCTL_MODO: u16 = 0xE000;

/// Ganancias de envío de rev 0 y 1.
#[derive(Clone, Copy)]
pub(super) struct Ganancias {
    pub gm: u16,
    pub pga: u16,
    pub pad: u16,
    pub dac: u16,
}

pub(super) fn multiplicador(d: &D11) -> u16 {
    let mut v = [0u16];
    d.leer_tabla16(PUERTA, T_VARIOS, 87, &mut v);
    v[0] >> 8
}

pub(super) fn poner_multiplicador(d: &D11, v: u16) {
    d.poner_tabla16(PUERTA, T_VARIOS, 87, &[v << 8]);
}

fn ganancias(d: &D11) -> Ganancias {
    let v = d.fis(ENVIO_GANANCIA) & 0x07FF;
    Ganancias { gm: v & 0x0007, pga: (v & 0x0078) >> 3, pad: (v & 0x0780) >> 7, dac: (d.fis(AFE_DAC) & 0x0380) >> 7 }
}

/// Impone las ganancias de envío.
pub(super) fn poner_ganancias(d: &D11, g: Ganancias) {
    d.fis_ms(ENVIO_GANANCIA, 0xF800, g.pad << 7 | g.pga << 3 | g.gm);
    let dac = d.fis(AFE_DAC) & 0x0C7F | g.dac << 7;
    d.fis_ms(AFE_DAC, 0xF000, dac);
    d.fis_o(RF2_IMPUESTO, 0x0100);
    d.fis_o(AFE_IMPUESTO, 0x0040);
}

fn soltar_ganancias_de_envio(d: &D11) {
    d.fis_y(RF2_IMPUESTO, !0x0100);
    d.fis_y(AFE_IMPUESTO, !0x0040);
}

/// Impone la ganancia de recepción `v`, como viene en su tabla.
fn poner_ganancia_rx(d: &D11, v: u16) {
    let lna = (v & 0xFFFC) | (v & 0x000C) >> 2;
    let externo = (v & 0x0002) >> 1;
    d.fis_ms(RF_VALOR, 0xFFFE, v & 0x0001);
    d.fis_ms(RF2_VALOR, 0xFBFF, externo << 10);
    d.fis_ms(RF2_VALOR, 0xF7FF, externo << 11);
    d.pon_fis(RX_GANANCIA, lna);
    d.fis_o(RF_IMPUESTO, 0x0051);
    d.fis_o(RF2_IMPUESTO, 0x0200);
}

fn soltar_ganancias_de_recepcion(d: &D11) {
    d.fis_y(RF_IMPUESTO, !0x0051);
    d.fis_y(RF2_IMPUESTO, !0x0200);
}

fn poner_ganancia_de_tabla(d: &D11, indice: u16) {
    let mut v = [0u16];
    d.leer_tabla16(PUERTA, T_GANANCIA_RX, indice, &mut v);
    poner_ganancia_rx(d, v[0]);
}

fn imponer_conmutador(d: &D11, envio: bool, recepcion: bool) {
    d.fis_ms(RF_VALOR, 0xFFFC, u16::from(envio) << 1 | u16::from(recepcion));
    d.fis_o(RF_IMPUESTO, 0x0003);
}

/// Deja de detectar tramas.
fn ensordecer(d: &D11) {
    d.fis_ms(CRS, 0xFF1F, 0x0080);
}

fn oir(d: &D11) {
    d.fis_ms(CRS, 0xFF1F, 0x0060);
}

/// Sordo y con todo el frente impuesto, para medir por el lazo interno.
fn aislar(d: &D11) {
    ensordecer(d);
    imponer_conmutador(d, false, true);
    for (bit, puesto) in [(0x04u16, false), (0x08, false), (0x10, true), (0x20, false), (0x40, false)] {
        if puesto {
            d.fis_o(RF_VALOR, bit);
        } else {
            d.fis_y(RF_VALOR, !bit);
        }
        d.fis_o(RF_IMPUESTO, bit);
    }
    d.fis_o(RF2_VALOR, 0x0007);
    d.fis_o(RF2_VALOR, 0x0038);
    d.fis_y(RF2_VALOR, !0x00C0);
    d.fis_o(RF2_VALOR, 0x0100);
    d.fis_y(RF2_VALOR, !0x0200);
    d.pon_fis(0x04B2, 0);
    d.pon_fis(0x04B3, 1);
    d.pon_fis(0x04B4, 0x20);
    d.fis_y(RF2_VALOR, !0x0400);
    d.fis_y(RF2_VALOR, !0x0800);
    d.pon_fis(ENVIO_GANANCIA, 0);
    d.pon_fis(RX_GANANCIA, 0x45AF);
    d.pon_fis(RF2_IMPUESTO, 0x03FF);
}

fn volver_a_oir(d: &D11) {
    oir(d);
    d.fis_y(RF_IMPUESTO, 0xFF80);
    d.fis_y(RF2_IMPUESTO, 0xFC00);
}

fn parar_tonos(d: &D11) {
    d.fis_y(DDFS, !0x0002);
    d.fis_y(CONTROL_LP, !0x0020);
}

/// El generador digital de tonos, con los incrementos de fase `i` y `q`.
fn tonos(d: &D11, i: u16, q: u16) {
    parar_tonos(d);
    d.fis_y(DDFS_PUNTERO, 0xFF80);
    d.fis_y(DDFS_PUNTERO, 0x80FF);
    d.fis_ms(DDFS_INCREMENTO, 0xFF80, i);
    d.fis_ms(DDFS_INCREMENTO, 0x80FF, q << 8);
    d.fis_ms(DDFS, 0xFFF7, 1 << 3);
    d.fis_ms(DDFS, 0xFFEF, 1 << 4);
    d.fis_y(DDFS, 0xFF9F);
    d.fis_y(DDFS, !0x0004);
    d.fis_o(DDFS, 0x0002);
    d.fis_o(CONTROL_LP, 0x0020);
}

/// (producto I·Q, potencia en I, potencia en Q) sobre `muestras` muestras.
fn medir_iq(d: &D11, muestras: u16) -> Option<[u32; 3]> {
    d.fis_y(CRS, !0x0008);
    d.pon_fis(IQ_MUESTRAS, muestras);
    d.fis_ms(IQ_ESPERA, 0xFF00, 32);
    d.fis_y(IQ_ESPERA, !0x0100);
    d.fis_o(IQ_ESPERA, 0x0200);
    let listo = espera::hasta(500_000, || d.fis(IQ_ESPERA) & 0x0200 == 0);
    let v = IQ_ACUMULADOS.map(|r| u32::from(d.fis(r)) << 16 | u32::from(d.fis(r + 1)));
    d.fis_o(CRS, 0x0008);
    listo.then_some(v)
}

/// El índice de ganancia de recepción con el que el lazo interno ni satura ni
/// se pierde en el ruido.
fn lazo(d: &D11) -> Option<u16> {
    imponer_conmutador(d, true, true);
    d.fis_o(AFE_IMPUESTO, 0x0001);
    d.fis_y(AFE_IMPUESTO_VALOR, !0x0001);
    for bit in [0x0800u16, 0x0008] {
        d.fis_o(RF_IMPUESTO, bit);
        d.fis_o(RF_VALOR, bit);
    }
    d.pon_rad(radio::TX_CTL_A, 0x80);
    d.fis_o(RF_IMPUESTO, 0x0080);
    d.fis_o(RF_VALOR, 0x0080);
    let mut hallado = None;
    for i in 0..32 {
        poner_ganancia_de_tabla(d, i);
        tonos(d, 5, 5);
        let Some([_, pi, pq]) = medir_iq(d, 1000) else { continue };
        let potencia = pi.wrapping_add(pq) / 1000;
        if potencia > 4000 && potencia < 10000 {
            hallado = Some(i);
            break;
        }
    }
    parar_tonos(d);
    hallado
}

/// El cociente con `bits` bits de fracción, redondeado.
fn cociente(dividendo: u32, divisor: u32, bits: u32) -> u32 {
    if divisor == 0 {
        return 0;
    }
    let v = ((u64::from(dividendo) << bits) * 2 + u64::from(divisor)) / (2 * u64::from(divisor));
    v as u32
}

/// Busca el ajuste de los filtros cuya respuesta a una serie de tonos más se
/// parece a la ideal. La radio tiene que estar en el canal 7. `None` si el lazo
/// interno no da señal.
pub(super) fn rc(d: &D11) -> Option<u8> {
    let impuestas = d.fis(AFE_IMPUESTO) & 0x0040 != 0;
    let antes_multiplicador = multiplicador(d);
    let antes_ganancias = ganancias(d);
    let guardados = [RF_VALOR, RF_IMPUESTO, AFE_IMPUESTO_VALOR, AFE_IMPUESTO, RF2_VALOR, RF2_IMPUESTO, CONTROL_LP];
    let antes = guardados.map(|r| d.fis(r));
    let modo = apagar_control_de_potencia(d);

    aislar(d);
    let mejor = lazo(d).and_then(|indice| {
        poner_ganancia_de_tabla(d, indice);
        d.fis_ms(CONTROL_LP, 0xFFBF, 0x0040);
        d.fis_ms(RF2_VALOR, 0xFFF8, 0x0001);
        d.fis_ms(RF2_VALOR, 0xFFC7, 0x0008);
        d.fis_ms(RF2_VALOR, 0xFF3F, 0x00C0);
        barrer(d)
    });
    parar_tonos(d);

    volver_a_oir(d);
    for (r, v) in guardados.into_iter().zip(antes) {
        d.pon_fis(r, v);
    }
    poner_multiplicador(d, antes_multiplicador);
    if impuestas {
        poner_ganancias(d, antes_ganancias);
    }
    poner_control_de_potencia(d, modo);
    mejor
}

fn barrer(d: &D11) -> Option<u8> {
    let mut mejor: Option<(u8, u64)> = None;
    for ajuste in 128u8..=159 {
        d.pon_rad(radio::RXBB_CALIB2, u16::from(ajuste));
        let mut primera = 0;
        let mut error = 0u64;
        for (tono, &ideal) in (5u16..).zip(&tablas::POTENCIA_IDEAL) {
            tonos(d, tono, tono);
            let [_, pi, pq] = medir_iq(d, 1000)?;
            let potencia = pi.wrapping_add(pq);
            if tono == 5 {
                primera = potencia;
            }
            let ideal = ((ideal >> 3) + 1) >> 1;
            let dif = u64::from(ideal.abs_diff(cociente(potencia, primera, 12)));
            error = error.saturating_add(dif.saturating_mul(dif));
        }
        if mejor.is_none_or(|(_, e)| error < e) {
            mejor = Some((ajuste, error));
        }
    }
    mejor.map(|(a, _)| a)
}

/// Apaga el control de potencia y devuelve el modo que tenía.
pub(super) fn apagar_control_de_potencia(d: &D11) -> u16 {
    let modo = d.fis(PCTL_ORDEN) & PCTL_MODO;
    d.fis_y(PCTL_ORDEN, !PCTL_MODO);
    modo
}

pub(super) fn poner_control_de_potencia(d: &D11, modo: u16) {
    d.fis_ms(PCTL_ORDEN, !PCTL_MODO, modo);
}

/// Los dos coeficientes que deshacen el desajuste entre I y Q a partir de lo
/// medido con ruido. `None` si no hay con qué.
fn coeficientes([producto, pi, pq]: [u32; 3]) -> Option<(i64, i64)> {
    let producto = i64::from(producto as i32);
    let (pi, pq) = (i64::from(pi as i32), i64::from(pq as i32));
    if pi.saturating_add(pq) < 2 || pi <= 0 || pq <= 0 {
        return None;
    }
    let bits = |v: i64| 64 - v.unsigned_abs().leading_zeros() as i64;
    let (bits_producto, bits_q) = (bits(producto), bits(pq));
    let correr = |v: i64, n: i64| if n >= 0 { v << n.min(62) } else { v >> (-n).min(62) };
    let t1 = bits_producto - 20;
    let divisor = correr(pi, -t1);
    if divisor == 0 {
        return None;
    }
    let a = (correr(producto, 30 - bits_producto) + correr(pi, -1 - t1)) / divisor;
    let divisor = correr(pi, -(bits_q - 11));
    if divisor == 0 {
        return None;
    }
    let b = correr(pq, 31 - bits_q) / divisor - a * a;
    let b = -((b.max(0) as u64).isqrt() as i64);
    Some((b >> 4, a >> 3))
}

/// La compensación I/Q en recepción del canal `canal`: parte de los valores de
/// su tabla y los corrige midiendo el ruido. Dice si pudo medir.
pub(super) fn iq_de_recepcion(d: &D11, canal: u8) -> bool {
    let (c1, c0) = tablas::COMPENSACION_IQ.get(usize::from(canal.saturating_sub(1))).copied().unwrap_or(tablas::COMPENSACION_IQ[0]);
    d.fis_ms(COMPENSACION_RX, 0xFF00, u16::from(c1 as u8));
    d.fis_ms(COMPENSACION_RX, 0x00FF, u16::from(c0 as u8) << 8);

    imponer_conmutador(d, true, false);
    d.fis_o(RF_IMPUESTO, 0x0008);
    d.fis_y(RF_VALOR, !0x0008);
    poner_ganancia_rx(d, 0x2D5D);
    d.fis_y(AFE_IMPUESTO, !0x0001);
    d.fis_y(AFE_IMPUESTO_VALOR, !0x0001);
    d.fis_o(RF_IMPUESTO, 0x0800);
    d.fis_o(RF_VALOR, 0x0800);
    ensordecer(d);

    // Sin compensar mientras se mide.
    let anterior = d.fis(COMPENSACION_RX);
    d.pon_fis(COMPENSACION_RX, 0x00C0);
    let nuevos = medir_iq(d, 0xFFF0).and_then(coeficientes);
    let v = match nuevos {
        Some((c1, c0)) => ((c0 as u16) << 8) | (c1 as u16 & 0x00FF),
        None => anterior,
    };
    d.pon_fis(COMPENSACION_RX, v);

    oir(d);
    d.fis_y(RF_IMPUESTO, !0x002B);
    soltar_ganancias_de_recepcion(d);
    d.fis_y(AFE_IMPUESTO, !0x0001);
    d.fis_y(AFE_IMPUESTO_VALOR, !0x0800);
    nuevos.is_some()
}

/// Lo que se le impone al envío antes de tener control de potencia.
pub(super) fn potencia_de_partida(d: &D11) {
    soltar_ganancias_de_envio(d);
    poner_ganancias(d, Ganancias { gm: 4, pga: 12, pad: 12, dac: 0 });
    poner_multiplicador(d, 150);
}
