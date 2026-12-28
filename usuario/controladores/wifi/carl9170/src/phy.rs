//! La banda base y la radio: cambio de canal, calibración de potencia de la
//! EEPROM, límites por norma y ruido (I-096).

use alloc::format;
use alloc::vec::Vec;

use atheros_hal::canal::CanalAth;
use atheros_hal::regulacion::{self, Borde, grupo, modo};
use controlador::Fallo;

use crate::eeprom::{Eeprom, Objetivo};
use crate::enlace::{Transporte, orden};
use crate::firmware::{Ficha, puede};
use crate::tablas::{BANDA_BASE, PENDIENTES, RADIO};

const PHY: u32 = 0x1c_5800;
const TURBO: u32 = PHY + 0x0004;
const RF_CTL3: u32 = PHY + 0x0028;
const RF_CTL4: u32 = PHY + 0x0034;
const SETTLING: u32 = PHY + 0x0044;
const RXGAIN: u32 = PHY + 0x0048;
const DESIRED_SZ: u32 = PHY + 0x0050;
const CCA: u32 = PHY + 0x0064;
const TIMING_CTRL4: u32 = PHY + 0x0120;
const POWER_TX_MAX: u32 = PHY + 0x013c;
const SWITCH_CHAIN_0: u32 = PHY + 0x0160;
const SWITCH_COM: u32 = PHY + 0x0164;
const RX_CHAINMASK: u32 = PHY + 0x01a4;
const HEAVY_CLIP: u32 = PHY + 0x01e0;
const GAIN_2GHZ: u32 = PHY + 0x0a0c;
const TPCRG1: u32 = PHY + 0x0a58;
const CAL_CHAINMASK: u32 = PHY + 0x0b9c;
/// El segundo juego de registros de cadena.
const CADENA_2: u32 = 0x2000;
const PWR_REINICIO: u32 = 0x1d_4004;
const PWR_PLL_ADDAC: u32 = 0x1d_4014;
const REINICIO_BB_FRIO: u32 = 1 << 11;

/// Las potencias (medios dBm) de cada modulación en el canal puesto.
#[derive(Clone, Copy, Default)]
pub struct Potencias {
    pub cck: [u8; 4],
    pub ofdm: [u8; 4],
    pub ofdm_5g: [u8; 4],
    pub ht20: [u8; 8],
    pub ht40: [u8; 8],
    /// Recorte de los bordes que exige la norma.
    pub recorte: u8,
}

/// Interpolación entera con redondeo, en 8.8 bits.
fn interpolar(x: u8, x1: u8, y1: u8, x2: u8, y2: u8) -> u8 {
    let (x, x1, y1, x2, y2) =
        (i32::from(x) << 8, i32::from(x1) << 8, i32::from(y1) << 8, i32::from(x2) << 8, i32::from(y2) << 8);
    let y = if y1 == y2 || x == x1 || x1 == x2 {
        y1
    } else if x == x2 {
        y2
    } else {
        y1 + (y2 - y1).saturating_mul(x - x1) / (x2 - x1)
    };
    ((y >> 8) + ((y >> 7) & 1)).clamp(0, 255) as u8
}

/// El tramo `[i, i+1]` de `n` puntos donde cae `f`.
fn tramo(f: u8, frecuencias: impl Fn(usize) -> u8, n: usize) -> usize {
    (0..n.saturating_sub(1)).rev().find(|&i| f >= frecuencias(i)).unwrap_or(0)
}

fn codificada(mhz: u16) -> u8 {
    if mhz < 3000 { mhz.saturating_sub(2300) as u8 } else { (mhz.saturating_sub(4800) / 5) as u8 }
}

fn objetivo(f: u8, lista: &[Objetivo]) -> [u8; 8] {
    let Some(primero) = lista.first() else { return [0; 8] };
    let i = tramo(f, |k| lista[k].canal, lista.len());
    let a = lista.get(i).unwrap_or(primero);
    let b = lista.get(i + 1).unwrap_or(a);
    core::array::from_fn(|n| interpolar(f, a.canal, a.potencia[n], b.canal, b.potencia[n]))
}

fn cuatro(p: [u8; 8]) -> [u8; 4] {
    [p[0], p[1], p[2], p[3]]
}

/// Las potencias objetivo del canal, recortadas por la norma (solo la FCC
/// limita en este chip).
pub fn potencias(e: &Eeprom, canal: CanalAth, dominio_radar: u8) -> Potencias {
    let es_2g = !canal.es_5g();
    let f = codificada(canal.mhz);
    let mut p = Potencias::default();
    if es_2g {
        p.cck = cuatro(objetivo(f, &e.objetivos_cck()));
        p.ofdm = cuatro(objetivo(f, &e.objetivos_ofdm_2g()));
        p.ht20 = objetivo(f, &e.objetivos_ht_2g(false));
        p.ht40 = objetivo(f, &e.objetivos_ht_2g(true));
    } else {
        p.ofdm_5g = cuatro(objetivo(f, &e.objetivos_legados_5g()));
        p.ht20 = objetivo(f, &e.objetivos_ht_5g(false));
        p.ht40 = objetivo(f, &e.objetivos_ht_5g(true));
    }
    let g = regulacion::grupo(e.dominio(), dominio_radar, !es_2g);
    if g != grupo::FCC && g != grupo::NINGUNO {
        return p;
    }
    let indices = e.indices_ctl();
    let bordes = |tabla: usize| e.bordes(tabla).map(|(canal, dato)| Borde { canal, dato });
    let modos: &[u8] = if es_2g { &[modo::B, modo::G, modo::HT20_2G, modo::HT40_2G] } else { &[modo::A, modo::HT20_5G, modo::HT40_5G] };
    // Sin tabla para un modo, vale la del modo anterior que la tenga.
    let mut anterior = regulacion::MAXIMA;
    for &m in modos {
        let mut maximo = anterior;
        if let Some(t) = indices.iter().position(|&i| i == grupo::FCC | m) {
            let tabla = bordes(t);
            let ancho_40 = m == modo::HT40_2G || m == modo::HT40_5G;
            let mhz = if ancho_40 { canal.centro() } else { canal.mhz };
            maximo = regulacion::maximo_en(mhz, &tabla, es_2g);
            anterior = maximo;
            if m == modo::G {
                let exacto = tabla
                    .iter()
                    .take_while(|b| b.canal != 0xff)
                    .find(|b| regulacion::frecuencia(b.canal, es_2g) == canal.mhz);
                if canal.es_40() {
                    p.recorte |= 0xf0;
                }
                if exacto.is_some_and(|b| b.dato >> 6 == 0) {
                    p.recorte |= 0x0f;
                }
            }
        }
        let limitar = |v: &mut [u8]| v.iter_mut().for_each(|x| *x = (*x).min(maximo));
        match m {
            modo::B => limitar(&mut p.cck),
            modo::G => limitar(&mut p.ofdm),
            modo::A => limitar(&mut p.ofdm_5g),
            modo::HT20_2G | modo::HT20_5G => limitar(&mut p.ht20),
            _ => limitar(&mut p.ht40),
        }
    }
    if p.recorte & 0xf0 != 0 {
        p.ht40[..3].iter_mut().for_each(|x| *x = x.saturating_sub(1));
    }
    if p.recorte & 0x0f != 0 {
        p.ht20[..3].iter_mut().for_each(|x| *x = x.saturating_add(1).min(regulacion::MAXIMA));
    }
    p
}

/// El valor de partida de un registro de la tabla en esta banda y ancho.
fn de_tabla(registro: u32, es_2g: bool, ancho_40: bool) -> u32 {
    let columna = match (es_2g, ancho_40) {
        (false, false) => 1,
        (false, true) => 2,
        (true, true) => 3,
        (true, false) => 4,
    };
    BANDA_BASE.iter().find(|f| f[0] == registro).map_or(0, |f| f[columna])
}

/// Pone `valor` en los bits de `mascara`.
fn con(actual: u32, mascara: u32, valor: u32) -> u32 {
    actual & !mascara | valor << mascara.trailing_zeros() & mascara
}

/// Los ajustes que la EEPROM hace sobre la tabla.
fn de_eeprom(e: &Eeprom, es_2g: bool, ancho_40: bool) -> Vec<(u32, u32)> {
    const XPD_A_PD: [u8; 16] = [0x2, 0x2, 0x2, 0x1, 0x2, 0x2, 0x6, 0x2, 0x2, 0x3, 0x7, 0x2, 0xb, 0x2, 0x2, 0x2];
    let m = e.modal(es_2g);
    let base = |r: u32| de_tabla(r, es_2g, ancho_40);
    let mut v = Vec::with_capacity(24);
    v.push((SWITCH_COM, m.palabra(8)));
    v.push((SWITCH_CHAIN_0, m.palabra(0)));
    v.push((SWITCH_CHAIN_0 + CADENA_2, m.palabra(4)));
    if !ancho_40 {
        v.push((SETTLING, con(base(SETTLING), 0x0000_3f80, u32::from(m.byte(14)))));
    }
    let tam = con(base(DESIRED_SZ), 0x0000_ff00, u32::from(m.byte(20)));
    v.push((DESIRED_SZ, con(tam, 0x0000_00ff, u32::from(m.byte(19)))));
    let (apaga, prende) = (u32::from(m.byte(23)), u32::from(m.byte(25)));
    v.push((RF_CTL4, apaga << 24 | apaga << 16 | prende << 8 | prende));
    v.push((RF_CTL3, con(base(RF_CTL3), 0x00ff_0000, u32::from(m.byte(24)))));
    v.push((0x1c_8864, base(0x1c_8864) & !0x7_f000 | u32::from(m.byte(26)) << 12));
    v.push((RXGAIN, con(base(RXGAIN), 0x0003_f000, u32::from(m.byte(15)))));
    v.push((RXGAIN + CADENA_2, con(base(RXGAIN + CADENA_2), 0x0003_f000, u32::from(m.byte(16)))));
    let mut margen = con(base(GAIN_2GHZ), 0x00fc_0000, u32::from(m.byte(17)));
    if !es_2g {
        margen = con(margen, 0x0000_3c00, u32::from(m.byte(46)));
    }
    v.push((GAIN_2GHZ, margen));
    v.push((GAIN_2GHZ + CADENA_2, con(base(GAIN_2GHZ + CADENA_2), 0x00fc_0000, u32::from(m.byte(18)))));
    for (cadena, desplazamiento) in [(0usize, 0u32), (1, CADENA_2)] {
        let r = TIMING_CTRL4 + desplazamiento;
        let iq = con(base(r), 0x7e0, u32::from(m.byte(31 + cadena)));
        v.push((r, con(iq, 0x01f, u32::from(m.byte(33 + cadena)))));
    }
    let pd = XPD_A_PD[usize::from(m.byte(29) & 0xf)];
    let tpc = con(base(TPCRG1), 0x0003_0000, u32::from(pd & 3));
    v.push((TPCRG1, con(tpc, 0x000c_0000, u32::from(pd >> 2))));
    v.push((RX_CHAINMASK, u32::from(e.cadenas_rx())));
    v.push((CAL_CHAINMASK, u32::from(e.cadenas_rx())));
    v
}

/// Las curvas del detector de potencia para este canal.
fn curvas(e: &Eeprom, canal: CanalAth) -> Vec<(u32, u32)> {
    let es_2g = !canal.es_5g();
    let pilares = e.pilares(es_2g);
    let mut v = Vec::new();
    if pilares.is_empty() {
        return v;
    }
    let f = codificada(canal.mhz);
    let i = tramo(f, |k| pilares[k], pilares.len());
    let j = (i + 1).min(pilares.len() - 1);
    let (a, b) = (pilares[i], pilares[j]);
    for cadena in 0..2usize {
        let (p0, v0) = e.curvas(es_2g, cadena, i);
        let (p1, v1) = e.curvas(es_2g, cadena, j);
        let mut lecturas = [[0u8; 5]; 2];
        let mut potencias = [[0u8; 5]; 2];
        for g in 0..2 {
            for k in 0..5 {
                lecturas[g][k] = interpolar(f, a, v0[g][k], b, v1[g][k]);
                potencias[g][k] = interpolar(f, a, p0[g][k], b, p1[g][k]) / 2;
            }
        }
        let tabla = 0x1c_6280 + cadena as u32 * 0x1000;
        let mut palabra = 0u32;
        for n in 0u8..76 {
            let (x, g) = if n < 25 { (n, 0) } else { (n - 12, 1) };
            let k = (0..3).find(|&k| x <= potencias[g][k + 1]).unwrap_or(3);
            let valor = interpolar(x, potencias[g][k], lecturas[g][k], potencias[g][k + 1], lecturas[g][k + 1]);
            palabra |= u32::from(valor) << ((n & 3) * 8);
            if n & 3 == 3 {
                v.push((tabla + u32::from(n & !3), palabra));
                palabra = 0;
            }
        }
        for n in 19..32 {
            v.push((tabla + n * 4, 0));
        }
    }
    v
}

/// Cambia de canal. `false`: la radio no terminó de calibrar (se puede
/// reintentar).
pub fn sintonizar(
    t: &mut Transporte,
    e: &Eeprom,
    ficha: &Ficha,
    canal: CanalAth,
    p: &Potencias,
) -> Result<bool, Fallo> {
    let es_2g = !canal.es_5g();
    let ancho_40 = canal.es_40();
    let pendiente = PENDIENTES
        .iter()
        .find(|x| x.0 == canal.mhz)
        .ok_or_else(|| Fallo::no_soportado(&format!("el canal de {} MHz", canal.mhz)))?;

    // Reinicio en frío de la banda base.
    t.escribir(&[(PWR_REINICIO, REINICIO_BB_FRIO)])?;
    t.escribir(&[(PWR_REINICIO, 0)])?;

    let columna = |f: &[u32; 5]| match (es_2g, ancho_40) {
        (false, false) => (f[0], f[1]),
        (false, true) => (f[0], f[2]),
        (true, true) => (f[0], f[3]),
        (true, false) => (f[0], f[4]),
    };
    let tabla: Vec<(u32, u32)> = BANDA_BASE.iter().map(columna).collect();
    t.escribir(&tabla)?;
    t.escribir(&de_eeprom(e, es_2g, ancho_40))?;
    let mut maximos = alloc::vec![(POWER_TX_MAX, 0x7f)];
    for r in [0x134, 0x138, 0xa34, 0xa38, 0xb8c, 0xb90, 0xbcc, 0xbd0, 0xbd4] {
        maximos.push((PHY + r, 0x3f3f_3f3f));
    }
    t.escribir(&maximos)?;
    if ficha.capacidades & puede::CONTADORES == 0 {
        t.escribir(&[(PWR_PLL_ADDAC, if es_2g { 0x5163 } else { 0x5143 })])?;
    }
    let radio: Vec<(u32, u32)> = RADIO.iter().map(|f| (f[0], if es_2g { f[2] } else { f[1] })).collect();
    t.escribir(&radio)?;
    t.ordenar(orden::EMPEZAR_FRECUENCIA, &[], 0)?;
    t.escribir(&[(HEAVY_CLIP, 0x200)])?;
    t.escribir(&sintetizador(es_2g, canal.centro()))?;

    let mut turbo = 0x0000_0200 | 0x0000_0040;
    let mut extension = 0u8;
    if ancho_40 {
        turbo |= 0x0000_0004 | 0x0000_0080;
        if canal.extension > 0 {
            turbo |= 0x0000_0010;
            extension = 1;
        } else {
            extension = 3;
        }
    }
    if e.cadenas_tx() != 1 {
        turbo |= 0x0000_0100;
    }
    t.escribir(&[(TURBO, turbo)])?;
    t.escribir(&curvas(e, canal))?;

    let ajustes = if !ancho_40 {
        pendiente.1[0]
    } else if canal.extension < 0 {
        pendiente.1[1]
    } else {
        pendiente.1[2]
    };
    // Bits de HT del firmware: habilitado, 20/40 y dónde va la extensión.
    let mut ht = 0u8;
    if canal.ht {
        ht |= 0x4;
    }
    if ancho_40 {
        ht |= 0x8 | extension << 2 & 0x3 << 2 | extension & 0x3;
    }
    let mut d = Vec::with_capacity(28);
    d.extend_from_slice(&(u32::from(canal.mhz) * 1000).to_le_bytes());
    d.extend_from_slice(&[ht, 0, 0, 0]);
    for v in ajustes {
        d.extend_from_slice(&u32::from(v).to_le_bytes());
    }
    d.extend_from_slice(&2000u32.to_le_bytes());
    let r = t.ordenar(orden::INICIAR_RADIO, &d, 4)?;
    let bien = r.iter().all(|&b| b == 0);
    if bien && p.recorte != 0 {
        t.escribir(&[(HEAVY_CLIP, 0x200 | u32::from(p.recorte))])?;
    }
    Ok(bien)
}

/// El sintetizador (banco 4) para el centro del canal.
fn sintetizador(es_2g: bool, centro: u16) -> [(u32, u32); 2] {
    let f = u32::from(centro);
    let (mut ref0, mut ref1, mut lento) = (1u32, 0u32, 0u32);
    let chansel = if !es_2g {
        let n = f.saturating_sub(4800);
        if f % 10 != 0 {
            n / 5
        } else {
            (ref0, ref1) = (0, 1);
            n / 10 * 2
        }
    } else if f == 2484 {
        lento = 1;
        (10 + f.saturating_sub(2274) / 5) * 4
    } else {
        (16 + f.saturating_sub(2272) / 5) * 4
    };
    let d1 = u32::from((chansel as u8).reverse_bits());
    let d0 = 0x21 | ref0 << 3 | ref1 << 2 | lento << 1;
    let bajo = (d1 & 0x1f) << 5 | d0 & 0x1f;
    let alto = (d1 >> 5 & 7) << 5 | d0 >> 5 & 7;
    [(0x1c_58b0, bajo), (0x1c_58e8, alto)]
}

/// El ruido de fondo de la primera cadena, en dBm.
pub fn ruido(t: &mut Transporte) -> Result<i8, Fallo> {
    let v = t.leer(&[CCA])?.first().copied().unwrap_or(0);
    // Bits 19 a 27, con signo.
    let crudo = ((v << 4) as i32 >> 23) as i16;
    Ok(if (-127..-60).contains(&crudo) { crudo as i8 } else { -95 })
}
