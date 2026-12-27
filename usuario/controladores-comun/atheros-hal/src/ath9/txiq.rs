//! La calibración de IQ de envío y del detector de pico de los AR9003 (I-096).
//! El chip mide con varias ganancias y el equipo calcula las correcciones.

use super::Ath9;
use super::version::V9485;

const CONTROL_3: u32 = 0x98b0;
const CONTROL_3_IQCORR_EN: u32 = 0x8000_0000;
const RX_IQCAL_CORR_B0: u32 = 0x98dc;
const LOOPBACK_IQCORR_EN: u32 = 0x2000_0000;
const CHAN_INFO_MEMORY: u32 = 0xa370;
const CHAN_INFO_S2_READ: u32 = 0x0000_0008;
const CHAN_INFO_TAB: [u32; 3] = [0x9b00, 0xab00, 0xbb00];
const FORCED_GAIN: u32 = 0xa458;
const FORCE_GAIN: u32 = 0x0000_0001;
const DELPT_MASCARA: u32 = 0x01fc_0000;
const ENABLE_TXIQ: u32 = 0x8000_0000;
const DO_CAL: u32 = 0x0000_0001;
const FALLIDA: u32 = 0x0000_0001;
/// Cuántas medidas completó (bits 1 a 5 del estado).
const HECHAS: u32 = 0x0000_003e;
const COEFF_00: u32 = 0x0000_3fff;
const COEFF_01: u32 = 0x0fff_c000;
const MEDIDAS: usize = 8;
const DELPT: i32 = 32;
const DESVIO_MAGNITUD: i32 = 11;
const DESVIO_FASE: i32 = 10;
const ESCALA: i64 = 1 << 15;
const PLAZO_US: u64 = 100_000;

const BASE_65NM: u32 = 0x1_6000;
const RX_OVERRIDE: u32 = 0x8000_0000;
const LNAON_CALDC: u32 = 0x0000_0002;
const LNA2G_GAIN_OVR: u32 = 0x7000_0000;
const LNA5G_GAIN_OVR: u32 = 0x0380_0000;
const RXON_OVR: u32 = 0x0000_1000;
const RXON: u32 = 0x0000_0800;
const AGC_OVERRIDE: u32 = 0x8000_0000;
const AGC_ON_OVR: u32 = 0x4000_0000;
const AGC_CAL_OVR: u32 = 0x2000_0000;
const DBDAC_2G: u32 = 0x1e00_0000;
const DBDAC_5G: u32 = 0x0007_8000;
const CALDAC_2G: u32 = 0x01f8_0000;
const CALDAC_5G: u32 = 0x0000_7e00;
const AGC_OUT: u32 = 0x0000_0004;

fn magnitud_aproximada(a: i64, b: i64) -> i64 {
    let (a, b) = (a.abs(), b.abs());
    let (mayor, menor) = if a > b { (a, b) } else { (b, a) };
    mayor - mayor / 32 + menor / 8 + menor / 4
}

/// Un campo de 12 bits con signo, con el redondeo que usa el chip.
fn doce(v: u32) -> i64 {
    let v = i64::from(v & 0xfff);
    if v > 0x800 { v - 0x1000 } else { v }
}

/// Las palabras de corrección de envío y de recepción por bucle que salen de
/// las seis palabras medidas; `None` si la medida no sirve.
fn correccion(res: &[u32; 6]) -> Option<(u32, u32)> {
    // Cada terna es (i² - q², i² + q², correlación) para una fase (a) y un
    // retardo (d).
    let crudo = [
        [res[0] & 0xfff, res[0] >> 12 & 0xfff, (res[0] >> 24 & 0xff) + ((res[1] & 0xf) << 8)],
        [res[1] >> 4 & 0xfff, res[2] & 0xfff, res[2] >> 12 & 0xfff],
        [(res[2] >> 24 & 0xff) + ((res[3] & 0xf) << 8), res[3] >> 4 & 0xfff, res[4] & 0xfff],
        [res[4] >> 12 & 0xfff, (res[4] >> 24 & 0xff) + ((res[5] & 0xf) << 8), res[5] >> 4 & 0xfff],
    ];
    let mut magnitud = [0i64; 4];
    let mut fase = [0i64; 4];
    for (n, t) in crudo.iter().enumerate() {
        let resta = doce(t[0]);
        // La suma de la segunda terna es la única sin signo.
        let suma = if n == 1 { i64::from(t[1]) } else { doce(t[1]) };
        let correlacion = doce(t[2]);
        if suma == 0 || suma <= resta || suma <= correlacion {
            return None;
        }
        if n == 0 && !(1024..=2047).contains(&suma) || n >= 2 && suma < 0 {
            return None;
        }
        magnitud[n] = resta * ESCALA / suma;
        fase[n] = correlacion * ESCALA / suma;
    }

    let paso = i64::from((1 << 8) / DELPT);
    let mut sen = [(magnitud[0] - magnitud[1]) * paso, (magnitud[2] - magnitud[3]) * paso];
    let mut cos = [(fase[1] - fase[0]) * paso, (fase[3] - fase[2]) * paso];
    for k in 0..2 {
        let m = magnitud_aproximada(cos[k], sen[k]);
        if m == 0 {
            return None;
        }
        sen[k] = sen[k] * ESCALA / m;
        cos[k] = cos[k] * ESCALA / m;
    }

    let (mag0, fase0, mag1, fase1) = (magnitud[0], fase[0], magnitud[2], fase[2]);
    let f1 = cos[0] - cos[1];
    let f3 = sen[0] - sen[1];
    let f2 = ((f1 >> 3) * (f1 >> 3) + (f3 >> 3) * (f3 >> 3)) >> 9;
    if f2 == 0 {
        return None;
    }
    let mag_tx = (f1 * (mag0 - mag1) + f3 * (fase0 - fase1)) / f2;
    let fase_tx = (f3 * (mag1 - mag0) + f1 * (fase0 - fase1)) / f2;
    let mag_rx = mag0 - (cos[0] * mag_tx + sen[0] * fase_tx) / ESCALA;
    let fase_rx = fase0 + (sen[0] * mag_tx - cos[0] * fase_tx) / ESCALA;

    let empaquetar = |magnitud: i64, fase: i64| {
        let q_q = (magnitud * 128 / ESCALA).clamp(-63, 63);
        let q_i = (fase * 256 / ESCALA).clamp(-63, 63);
        (q_q * 128 + (q_i & 0x7f)) as u32
    };
    if mag_tx == ESCALA || -mag_rx == ESCALA {
        return None;
    }
    let tx = empaquetar(mag_tx * ESCALA / (ESCALA - mag_tx), -fase_tx);
    let rx = empaquetar(-mag_rx * ESCALA / (ESCALA + mag_rx), -fase_rx);
    Some((tx, rx))
}

/// Cambia la medida que más se aparta por la media de las demás.
fn quitar_extrema(v: &mut [i32], desvio: i32) {
    let (mut maximo, mut en_maximo) = (-64, 0);
    let (mut minimo, mut en_minimo) = (63, 0);
    for (i, &x) in v.iter().enumerate() {
        if x > maximo {
            (maximo, en_maximo) = (x, i);
        } else if x < minimo {
            (minimo, en_minimo) = (x, i);
        }
    }
    let (mut suma, mut n) = (0, 0);
    for &x in v.iter() {
        if x.abs() < i32::abs(maximo) || x.abs() < i32::abs(minimo) {
            suma += x;
            n += 1;
        }
    }
    let Some(&ultimo) = v.last() else { return };
    let media = if n != 0 { suma / n } else { ultimo };
    if (maximo - minimo).abs() > desvio {
        let cual = if (maximo - media).abs() > (minimo - media).abs() { en_maximo } else { en_minimo };
        if let Some(x) = v.get_mut(cual) {
            *x = media;
        }
    }
}

impl Ath9 {
    fn regs_iq(&self) -> (u32, u32, u32, u32) {
        // CONTROL_0, CONTROL_1, START y STATUS de la cadena 0.
        if self.v.es_9485() {
            (0xa5c4, 0xa5c8, 0xa5c4, 0xa5f0)
        } else {
            (0xa644, 0xa648, 0xa640, 0xa68c)
        }
    }

    /// Antes de la calibración del AGC. Contesta si habrá medidas que recoger.
    pub(crate) fn pedir_iq_de_envio(&mut self) -> bool {
        let (control_0, control_1, arranque, _) = self.regs_iq();
        self.r.fijar_campo(control_1, DELPT_MASCARA, DELPT as u32);
        // Desde el AR9485 se mide dentro de la calibración del AGC.
        if self.v.mac >= V9485 {
            self.r.poner(control_0, ENABLE_TXIQ);
            return true;
        }
        self.r.quitar(FORCED_GAIN, FORCE_GAIN);
        self.r.poner(arranque, DO_CAL);
        let hecha = self.r.esperar("la calibración de IQ de envío", arranque, DO_CAL, 0, PLAZO_US);
        self.r.escribir(super::regs::p3::AR_PHY_ACTIVE, super::regs::p3::AR_PHY_ACTIVE_DIS);
        self.r.pausa_us(5);
        self.r.escribir(super::regs::p3::AR_PHY_ACTIVE, super::regs::p3::AR_PHY_ACTIVE_EN);
        match hecha {
            Ok(()) => true,
            Err(f) => {
                self.anotar(f.texto);
                false
            }
        }
    }

    /// Lee las medidas, calcula las correcciones y las escribe.
    pub(crate) fn aplicar_iq_de_envio(&mut self) {
        let (.., estado_0) = self.regs_iq();
        let estados = [estado_0, 0xb68c, 0xc68c];
        for cadena in 0..3 {
            if self.caps.tx >> cadena & 1 == 0 {
                continue;
            }
            let n = (self.r.campo(estado_0, HECHAS) as usize).min(MEDIDAS);
            let mut magnitud = [0i32; MEDIDAS];
            let mut fase = [0i32; MEDIDAS];
            for m in 0..n {
                if self.r.leer(estados[cadena]) & FALLIDA != 0 {
                    self.anotar("falló la calibración de IQ de envío".into());
                    return;
                }
                let mut res = [0u32; 6];
                for j in 0..3 {
                    let reg = CHAN_INFO_TAB[cadena] + 4 * (3 * m + j) as u32;
                    self.r.quitar(CHAN_INFO_MEMORY, CHAN_INFO_S2_READ);
                    res[2 * j] = self.r.leer(reg);
                    self.r.poner(CHAN_INFO_MEMORY, CHAN_INFO_S2_READ);
                    res[2 * j + 1] = self.r.leer(reg) & 0xffff;
                }
                let Some((tx, _)) = correccion(&res) else {
                    self.anotar("una medida de IQ de envío no sirve".into());
                    return;
                };
                // Siete bits con signo cada una.
                let con_signo = |v: u32| if v > 63 { v as i32 - 128 } else { v as i32 };
                fase[m] = con_signo(tx & 0x7f);
                magnitud[m] = con_signo(tx >> 7 & 0x7f);
            }
            if n > 1 {
                quitar_extrema(&mut magnitud[..n], DESVIO_MAGNITUD);
                quitar_extrema(&mut fase[..n], DESVIO_FASE);
            }
            for m in 0..n {
                let base = match cadena {
                    0 if self.v.es_9485() => 0xa5d0,
                    0 => 0xa650,
                    // El AR9485 tiene una sola cadena.
                    1 => 0xb650,
                    _ => 0xc650,
                };
                let reg = base + 4 * (m / 2) as u32;
                let v = (fase[m] as u32 & 0x7f) | (magnitud[m] as u32 & 0x7f) << 7;
                self.r.fijar_campo(reg, if m % 2 == 0 { COEFF_00 } else { COEFF_01 }, v);
            }
        }
        self.r.poner(CONTROL_3, CONTROL_3_IQCORR_EN);
        self.r.poner(RX_IQCAL_CORR_B0, LOOPBACK_IQCORR_EN);
    }

    /// Busca a mano, bit a bit, el ajuste del detector de pico de una cadena.
    pub(crate) fn pico_manual(&mut self, cadena: u32, dos_ghz: bool) {
        let base = BASE_65NM + cadena * 0x400;
        let (etapas, agc, rxtx2) = (base + 0x8, base + 0xc, base + 0x104);
        self.r.poner(etapas, RX_OVERRIDE);
        self.r.quitar(etapas, LNAON_CALDC);
        if self.v.es_9485() || self.v.es_9462() || self.v.es_9565() {
            self.r.quitar(etapas, if dos_ghz { LNA2G_GAIN_OVR } else { LNA5G_GAIN_OVR });
        }
        self.r.poner(rxtx2, RXON_OVR);
        self.r.quitar(rxtx2, RXON);
        self.r.poner(agc, AGC_OVERRIDE | AGC_ON_OVR | AGC_CAL_OVR);
        self.r.quitar(agc, if dos_ghz { DBDAC_2G } else { DBDAC_5G });
        let caldac = if dos_ghz { CALDAC_2G } else { CALDAC_5G };
        let mut total = 0u32;
        for i in (1..=6u32).rev() {
            self.r.fijar_campo(agc, caldac, total + (1 << (i - 1)));
            self.r.pausa_us(100);
            if self.r.leer(agc) & AGC_OUT == 0 {
                total += 1 << (i - 1);
            }
        }
        self.r.fijar_campo(agc, caldac, total);
        self.r.quitar(etapas, RX_OVERRIDE);
        self.r.quitar(rxtx2, RXON_OVR);
        self.r.quitar(agc, AGC_CAL_OVR);
    }
}
