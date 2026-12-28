//! Las calibraciones de la capa LCN: el tono de prueba, la fuga de portadora y
//! el desequilibrio de IQ al enviar, y el desequilibrio de IQ al recibir.

use controlador::{Fallo, espera};

use super::potencia::{Control, Ganancias, T_POTENCIA};
use super::{FisicaLcn, PUERTA, T_IQLOCAL, tablas};
use crate::d11::{D11, shm};

const T_MUESTRAS: u16 = 21;
/// Muestras por segundo del reproductor de tonos, en miles.
const RELOJ_DE_MUESTRAS_KHZ: u32 = 40_000;

/// Los registros de la radio que toca el lazo de envío.
const DEL_LAZO: [u16; 20] = [
    0x036, 0x11A, 0x03A, 0x025, 0x028, 0x005, 0x112, 0x0FF, 0x11F, 0x00B, 0x113, 0x007, 0x0FC, 0x0FD, 0x012, 0x057,
    0x059, 0x05C, 0x078, 0x092,
];
/// Los que toca la calibración de recepción.
const DE_RECEPCION: [u16; 11] = [0x098, 0x116, 0x12C, 0x06A, 0x00B, 0x01B, 0x113, 0x01D, 0x114, 0x02E, 0x12A];
/// Las órdenes de la calibración de envío y sus repeticiones.
const ORDENES: [(u16, u16); 6] =
    [(0x8434, 0x7A97), (0x8334, 0x7A97), (0x8084, 0x7A97), (0x8267, 0x7A87), (0x8056, 0x7A87), (0x8234, 0x7B97)];

/// Seno de `vuelta / 2^16` vueltas, por 2^14.
fn seno(vuelta: u16) -> i32 {
    let cuadrante = vuelta >> 14;
    let dentro = i64::from(vuelta & 0x3FFF);
    let angulo = if cuadrante & 1 == 0 { dentro } else { 0x4000 - dentro };
    // El ángulo en radianes por 2^14 (π/2 = 25736) y la serie de Taylor.
    let x = angulo * 25_736 >> 14;
    let x2 = x * x >> 14;
    let x3 = x2 * x >> 14;
    let x5 = x3 * x2 >> 14;
    let x7 = x5 * x2 >> 14;
    let v = (x - x3 / 6 + x5 / 120 - x7 / 5040).min(1 << 14) as i32;
    if cuadrante < 2 { v } else { -v }
}

/// Raíz cuadrada entera.
fn raiz(v: u64) -> u64 {
    let mut r = 0u64;
    for bit in (0..32).rev() {
        let prueba = r | 1 << bit;
        if prueba.checked_mul(prueba).is_some_and(|c| c <= v) {
            r = prueba;
        }
    }
    r
}

/// Los dos sumandos de un registro de fuga de portadora de la radio.
fn fuga(v: u16) -> i8 {
    ((v & 0x0F) as i8) - (((v & 0xF0) >> 4) as i8)
}

struct Medida {
    cruzada: i32,
    i: u32,
    q: u32,
}

impl FisicaLcn {
    // --- El tono ---

    /// Fuerza las patillas y la cadena para enviar, o las suelta.
    fn envio_forzado(&self, d: &D11, si: bool) {
        if !si {
            d.fis_y(0x43B, !0x0012);
            d.fis_o(0x43C, 0x0002);
            d.fis_y(0x44C, !0x102F);
            d.fis_y(0x44D, !0x4028);
            d.fis_o(0x44D, 0x0004);
            d.fis_ms(0x44D, !0x0003, 0x0001);
            d.fis_y(0x4F9, !0x0007);
            d.fis_y(0x4FA, !0x0007);
            return;
        }
        d.fis_o(0x43B, 0x0002);
        d.fis_y(0x43C, !0x0002);
        d.fis_o(0x43B, 0x0010);
        d.fis_y(0x43C, !0x0040);
        d.fis_o(0x44C, 0x1000);
        d.fis_o(0x44D, 0x4000);
        conmutador_forzado(d, true, false);
        d.fis_y(0x44D, !0x0004);
        d.fis_o(0x44C, 0x0004);
        d.fis_o(0x44C, 0x0008);
        d.fis_o(0x44D, 0x0008);
        d.fis_o(0x44C, 0x0020);
        d.fis_y(0x44D, !0x0020);
        for bit in [0x0002, 0x0004, 0x0001] {
            d.fis_o(0x4F9, bit);
            d.fis_o(0x4FA, bit);
        }
    }

    /// Reproduce sin parar un tono de `khz` con amplitud `amplitud`.
    fn empezar_tono(&self, d: &D11, khz: u32, amplitud: i32, para_calibrar: bool) {
        self.sordera(d, true);
        let mut muestras = [0u32; 64];
        // Las menos que caben en un número entero de vueltas.
        let n = (1..=64u32)
            .find(|k| (RELOJ_DE_MUESTRAS_KHZ * k).is_multiple_of(khz))
            .map_or(2, |k| (RELOJ_DE_MUESTRAS_KHZ * k / khz).min(64));
        let vueltas = khz * n / RELOJ_DE_MUESTRAS_KHZ;
        for (t, m) in muestras.iter_mut().take(n as usize).enumerate() {
            let fase = ((t as u32 * vueltas % n.max(1)) << 16) / n.max(1);
            let redondo = |v: i32| ((v * amplitud + (1 << 13)) >> 14) as u32 & 0x3FF;
            let i = redondo(seno((fase as u16).wrapping_add(0x4000)));
            let q = redondo(seno(fase as u16));
            *m = i << 10 | q;
        }
        d.fis_y(0x6D6, !0x0003);
        d.fis_o(0x6DA, 0x0008);
        d.poner_tabla32(PUERTA, T_MUESTRAS, 0, muestras.get(..n as usize).unwrap_or_default());
        d.fis_o(0x6DA, 0x8080);
        d.fis_ms(0x642, !0x007F, (n as u16).saturating_sub(1) & 0x7F);
        d.pon_fis(0x640, 0xFFFF);
        d.pon_fis(0x641, 0);
        if para_calibrar {
            d.fis_y(0x453, !0x8000);
            d.fis_o(0x453, 0x8000);
        } else {
            d.pon_fis(0x63F, 1);
            self.envio_forzado(d, true);
        }
        d.rad_o(0x112, 0x06);
    }

    fn parar_tono(&self, d: &D11) {
        let estado = d.fis(0x644);
        if estado & 0x0001 != 0 {
            self.envio_forzado(d, false);
            d.fis_o(0x63F, 0x0002);
        } else if estado & 0x0002 != 0 {
            d.fis_y(0x453, !0x8000);
        }
        d.fis_ms(0x6D6, !0x0003, 1);
        d.fis_y(0x6DA, !0x0008);
        d.fis_y(0x6DA, !0x0080);
        d.rad_y(0x112, !0x06);
        self.sordera(d, false);
    }

    // --- Envío: fuga de portadora e IQ ---

    fn lazo_de_envio(&self, d: &D11) -> [u16; 20] {
        let antes = DEL_LAZO.map(|r| d.rad(r));
        d.fis_o(0x44C, 0x1000);
        d.fis_o(0x44D, 0x4000);
        d.fis_o(0x44C, 0x0800);
        d.fis_y(0x44D, !0x2000);
        d.fis_o(0x43B, 0x0002);
        d.fis_y(0x43C, !0x0002);
        d.fis_o(0x43B, 0x0001);
        d.fis_y(0x43C, !0x0001);
        d.rad_y(0x03A, 0xF9);
        d.rad_o(0x11A, 0x01);
        d.rad_o(0x036, 0x01);
        d.rad_o(0x11A, 0x18);
        espera::pausa_us(20);
        d.rad_o(0x03A, 0x03);
        espera::pausa_us(20);
        d.pon_rad(0x025, 0x0F);
        d.rad_ms(0x028, !0x1E, 0x6 << 1);
        espera::pausa_us(20);
        d.pon_rad(0x005, 0x08);
        d.rad_o(0x112, 0x80);
        espera::pausa_us(20);
        d.rad_o(0x0FF, 0x10);
        d.rad_o(0x11F, 0x44);
        espera::pausa_us(20);
        d.rad_o(0x00B, 0x07);
        d.rad_o(0x113, 0x10);
        espera::pausa_us(20);
        d.pon_rad(0x007, 0x01);
        espera::pausa_us(20);
        const MEDIO: u16 = 0x2A6;
        d.rad_ms(0x0FC, !0x03, (MEDIO >> 8) & 0x3);
        d.pon_rad(0x0FD, MEDIO & 0xFF);
        d.rad_o(0x11F, 0x44);
        espera::pausa_us(20);
        d.rad_o(0x0FF, 0x10);
        espera::pausa_us(20);
        d.pon_rad(0x012, 0x02);
        d.rad_o(0x112, 0x06);
        d.pon_rad(0x036, 0x11);
        d.pon_rad(0x059, 0xCC);
        d.pon_rad(0x05C, 0x2E);
        d.pon_rad(0x078, 0xD7);
        d.pon_rad(0x092, 0x15);
        antes
    }

    /// La calibración que hace la propia capa, con unas ganancias dadas.
    fn calibrar_iq_de_envio(&mut self, d: &D11, ganancias: Ganancias) -> Result<(), Fallo> {
        let reloj_rx = d.fis(0x6DB);
        let reloj_cal = d.fis(0x6DA);
        d.fis_o(0x6DA, 0x0040);
        d.fis_o(0x6DB, 0x0003);
        d.poner_tabla16(PUERTA, T_IQLOCAL, 64, &[0; 11]);
        d.pon_fis(0x6DA, 0xFFFF);
        d.fis_o(0x503, 0x0008);
        let control = self.control(d);
        d.fis_o(0x4A4, 0x1000);
        self.control_de_potencia(d, Control::Apagado);
        let entrada_auxiliar = d.fis(0x4DB);
        d.fis_ms(0x4DB, !0x03FF, 0x2A6);
        d.fis_ms(0x4DB, !0x7000, 2 << 12);
        let radio = self.lazo_de_envio(d);
        let forzadas = self.hay_ganancias_forzadas(d);
        let antes = self.ganancias(d);
        self.poner_ganancias(d, ganancias);
        d.pon_fis(0x453, 0x0AA9);
        d.pon_fis(0x93D, 0x00C0);
        d.poner_tabla16(PUERTA, T_IQLOCAL, 0, &tablas::ESCALERA_LOFT);
        d.poner_tabla16(PUERTA, T_IQLOCAL, 32, &tablas::ESCALERA_IQ);
        self.empezar_tono(d, 3750, 88, true);
        d.pon_fis(0x6DA, 0xFFFF);

        let mut resultado = Ok(());
        for (orden, repeticiones) in ORDENES {
            let tipo = (orden & 0x0F00) >> 8;
            d.pon_fis(0x452, repeticiones);
            let mut diferencial = [0u16];
            let aparta = matches!(tipo, 3 | 4);
            if aparta {
                d.leer_tabla16(PUERTA, T_IQLOCAL, 69, &mut diferencial);
                d.poner_tabla16(PUERTA, T_IQLOCAL, 69, &[0]);
            }
            d.pon_fis(0x451, orden);
            if !espera::hasta(50_000, || d.fis(0x451) & 0xC000 == 0) {
                resultado = Err(Fallo::plazo(&alloc::format!("la calibración de envío no termina la orden {orden:#06x}")));
                break;
            }
            let mut mejores = [0u16; 11];
            d.leer_tabla16(PUERTA, T_IQLOCAL, 96, &mut mejores);
            d.poner_tabla16(PUERTA, T_IQLOCAL, 64, &mejores);
            if aparta {
                d.poner_tabla16(PUERTA, T_IQLOCAL, 69, &diferencial);
            }
        }
        if resultado.is_ok() {
            let mut mejores = [0u16; 11];
            d.leer_tabla16(PUERTA, T_IQLOCAL, 96, &mut mejores);
            d.poner_tabla16(PUERTA, T_IQLOCAL, 80, &mejores[0..4]);
            d.poner_tabla16(PUERTA, T_IQLOCAL, 85, &mejores[5..7]);
        }

        d.pon_fis(0x44C, 0);
        d.fis_y(0x43B, 0x000C);
        for (&r, &v) in DEL_LAZO.iter().zip(&radio) {
            d.pon_rad(r, v);
        }
        self.parar_tono(d);
        d.pon_fis(0x4DB, entrada_auxiliar);
        d.pon_fis(0x453, 0);
        if forzadas {
            self.poner_ganancias(d, antes);
        }
        self.control_de_potencia(d, control);
        d.pon_fis(0x6DA, reloj_cal);
        d.pon_fis(0x6DB, reloj_rx);
        resultado
    }

    /// Calibra el envío y reparte el resultado por toda la tabla de potencia.
    fn calibrar_tabla_de_envio(&mut self, d: &D11) -> Result<(), Fallo> {
        let antes = self.ganancias(d);
        let amplificador = self.ganancia_del_amplificador(d);
        let multiplicador = self.multiplicador(d);
        let control = self.control(d);
        let indice = self.indice_en_uso(d);
        self.control_de_potencia(d, Control::Apagado);
        let mut ganancias = Ganancias { gm: 7, pga: 0, pad: 21, dac: 0 };
        self.poner_ganancias(d, ganancias);
        self.potencia_por_indice(d, 30);
        let mut resultado = self.calibrar_iq_de_envio(d, ganancias);
        // Si la fuga quedó al tope, se repite con más ganancia.
        if resultado.is_ok() && fuga(d.rad(0x08B)).unsigned_abs() == 15 && fuga(d.rad(0x08C)).unsigned_abs() == 15 {
            ganancias = Ganancias { gm: 7, pga: 0, pad: 30, dac: 0 };
            self.potencia_por_indice(d, 16);
            resultado = self.calibrar_iq_de_envio(d, ganancias);
        }
        if resultado.is_ok() {
            let mut iq = [0u16; 2];
            d.leer_tabla16(PUERTA, T_IQLOCAL, 80, &mut iq);
            let mut portadora = [0u16];
            d.leer_tabla16(PUERTA, T_IQLOCAL, 85, &mut portadora);
            let correccion = u32::from(iq[0] & 0x3FF) << 10 | u32::from(iq[1] & 0x3FF);
            for i in 0..128u16 {
                let mut v = [0u32];
                d.leer_tabla32(PUERTA, T_POTENCIA, 320 + i, &mut v);
                d.poner_tabla32(PUERTA, T_POTENCIA, 320 + i, &[v[0] & 0xFFF0_0000 | correccion]);
                d.poner_tabla32(PUERTA, T_POTENCIA, 448 + i, &[u32::from(portadora[0])]);
            }
        }
        self.poner_multiplicador(d, multiplicador);
        self.poner_ganancia_del_amplificador(d, amplificador);
        self.poner_ganancias(d, antes);
        if control != Control::Apagado {
            self.control_de_potencia(d, control);
        } else {
            self.potencia_por_indice(d, indice);
        }
        resultado
    }

    // --- Recepción: IQ ---

    fn ganancia_de_recepcion_forzada(&self, d: &D11, si: bool) {
        let v = |bit: u16| if si { bit } else { 0 };
        d.fis_ms(0x4B0, !0x0100, v(0x0100));
        for bit in [0x0001, 0x0010, 0x0040] {
            d.fis_ms(0x44C, !bit, v(bit));
        }
        for bit in [0x0020, 0x0040, 0x0400] {
            d.fis_ms(0x4B0, !bit, v(bit));
        }
        d.fis_ms(0x4E5, !0x0008, v(0x0008));
    }

    fn ganancia_de_recepcion(&self, d: &D11, biq1: u16, tia: u16, lna2: u16) {
        d.pon_fis(0x4B6, (biq1 & 0xF) << 12 | (tia & 0xF) << 8 | (lna2 & 3) << 6 | (lna2 & 3) << 4);
        d.fis_y(0x4B7, !0x000F);
        d.fis_y(0x4B1, !0x1800);
        d.fis_y(0x4B1, !0x0600);
        d.fis_o(0x44D, 0x0001);
    }

    fn medir_iq(&self, d: &D11, muestras: u16) -> Option<Medida> {
        d.fis_o(0x6DA, 0x0020);
        d.fis_y(0x410, !0x0008);
        d.pon_fis(0x482, muestras);
        d.fis_ms(0x481, !0x00FF, 32);
        d.fis_y(0x481, !0x0100);
        d.fis_o(0x481, 0x0200);
        let hecha = espera::hasta(500_000, || d.fis(0x481) & 0x0200 == 0);
        let palabra = |alta: u16| u32::from(d.fis(alta)) << 16 | u32::from(d.fis(alta + 1));
        let medida = hecha.then(|| Medida { cruzada: palabra(0x483) as i32, i: palabra(0x485), q: palabra(0x487) });
        d.fis_o(0x410, 0x0008);
        d.fis_y(0x6DA, !0x0020);
        medida
    }

    fn corregir_iq_de_recepcion(d: &D11, a: u16, b: u16) {
        for reg in [0x645, 0x647, 0x649] {
            d.fis_ms(reg, !0x03FF, a & 0x3FF);
        }
        for reg in [0x646, 0x648, 0x64A] {
            d.fis_ms(reg, !0x03FF, b & 0x3FF);
        }
    }

    fn calcular_iq_de_recepcion(&self, d: &D11) -> bool {
        let (mut a, mut b) = (d.fis(0x645) & 0x3FF, d.fis(0x646) & 0x3FF);
        d.fis_y(0x6D1, !0x0004);
        d.fis_o(0x64B, 0x0040);
        Self::corregir_iq_de_recepcion(d, 0, 0);
        let mut bien = false;
        if let Some(m) = self.medir_iq(d, 1024) {
            let (i, q) = (i64::from(m.i), i64::from(m.q));
            if i > 0 && i + q >= 2 {
                let primero = (-1024 * i64::from(m.cruzada) + i / 2) / i;
                let segundo = (q << 20) / i - primero * primero;
                a = primero as u16 & 0x3FF;
                b = (raiz(segundo.max(0) as u64) as i64 - 1024) as u16 & 0x3FF;
                bien = true;
            }
        }
        Self::corregir_iq_de_recepcion(d, a, b);
        d.fis_o(0x64B, 0x0001);
        d.fis_o(0x64B, 0x0008);
        bien
    }

    /// Prueba una ganancia de recepción: sirve si la señal crece como debe al
    /// doblar el tono.
    fn sirve_la_ganancia(&self, d: &D11, biq1: u16, tia: u16, lna2: u16) -> bool {
        self.ganancia_de_recepcion(d, biq1, tia, lna2);
        self.ganancia_de_recepcion_forzada(d, true);
        let medir = |amplitud: i32| {
            self.empezar_tono(d, 2000, amplitud, false);
            espera::pausa_us(500);
            d.pon_rad(0x112, 0);
            self.medir_iq(d, 1024)
        };
        let Some(floja) = medir(20) else { return false };
        let Some(fuerte) = medir(40) else { return false };
        let entre = |f: u32, v: u32| u64::from(v) > u64::from(f) * 2 && u64::from(v) < u64::from(f) * 5;
        entre(floja.i, fuerte.i) && entre(floja.q, fuerte.q)
    }

    fn calibrar_iq_de_recepcion(&mut self, d: &D11) {
        let control = self.control(d);
        self.control_de_potencia(d, Control::Apagado);
        let radio = DE_RECEPCION.map(|r| d.rad(r));
        let envio = d.fis(0x631);
        d.fis_o(0x631, 0x0015);
        const GUARDADOS: [u16; 12] =
            [0x44C, 0x44D, 0x4B0, 0x4B1, 0x4F9, 0x4FA, 0x938, 0x939, 0x43B, 0x43C, 0x6DA, 0x6DB];
        let capa = GUARDADOS.map(|r| d.fis(r));
        let forzadas = self.hay_ganancias_forzadas(d);
        let indice = self.potencia.indice;
        self.potencia_por_indice(d, 40);
        d.fis_o(0x4F9, 0x0001);
        d.fis_y(0x4FA, !0x0001);
        d.fis_o(0x43B, 0x0002);
        d.fis_y(0x43C, !0x0002);
        for (r, v) in [
            (0x116, 0x06),
            (0x12C, 0x07),
            (0x06A, 0xD3),
            (0x098, 0x03),
            (0x00B, 0x07),
        ] {
            d.pon_rad(r, v);
        }
        d.rad_o(0x113, 0x10);
        for (r, v) in [(0x01D, 0x01), (0x114, 0x01), (0x02E, 0x10), (0x12A, 0x08)] {
            d.pon_rad(r, v);
        }
        for (bit, valor) in [(0x01, false), (0x02, true), (0x04, true), (0x08, true), (0x20, false)] {
            d.fis_o(0x938, bit);
            d.fis_ms(0x939, !bit, if valor { bit } else { 0 });
        }
        d.fis_o(0x43B, 0x0001);
        d.fis_y(0x43C, !0x0001);
        d.pon_fis(0x6DA, 0xFFFF);
        d.fis_o(0x6DB, 0x0003);
        conmutador_forzado(d, true, false);

        'ganancias: for lna2 in (0..=3u16).rev() {
            for tia in (0..=4u16).rev() {
                for biq1 in (0..=6u16).rev() {
                    if self.sirve_la_ganancia(d, biq1, tia, lna2) {
                        self.calcular_iq_de_recepcion(d);
                        break 'ganancias;
                    }
                }
            }
        }

        self.parar_tono(d);
        d.pon_fis(0x631, envio);
        for (&r, &v) in GUARDADOS.iter().zip(&capa) {
            d.pon_fis(r, v);
        }
        d.fis_y(0x44C, !0x0003);
        d.fis_y(0x44C, !0x0004);
        for (&r, &v) in DE_RECEPCION.iter().zip(&radio) {
            d.pon_rad(r, v);
        }
        if forzadas {
            self.potencia_por_indice(d, indice);
        } else {
            self.ganancias_forzadas(d, false);
        }
        self.control_de_potencia(d, control);
        self.ganancia_de_recepcion_forzada(d, false);
    }

    // --- Las calibraciones completas ---

    /// La que se hace al arrancar.
    pub(super) fn calibrar(&mut self, d: &D11) -> Result<(), Fallo> {
        d.escribir_compartida(shm::DURACION_CTS, 10_000);
        d.detener()?;
        self.sordera(d, true);
        let control = self.control(d);
        let indice = self.potencia.indice;
        let resultado = self.calibrar_tabla_de_envio(d);
        self.calibrar_iq_de_recepcion(d);
        if self.por_detector {
            self.medir_detector_en_reposo(d);
            self.tabla_del_detector(d);
        }
        self.potencia_por_indice(d, indice);
        self.control_de_potencia(d, control);
        self.sordera(d, false);
        d.soltar();
        resultado
    }

    /// La que se repite cuando cambia la temperatura.
    pub(super) fn calibrar_envio(&mut self, d: &D11) -> Result<(), Fallo> {
        d.detener()?;
        self.sordera(d, true);
        let control = self.control(d);
        let indice = self.potencia.indice;
        let resultado = self.calibrar_tabla_de_envio(d);
        self.potencia_por_indice(d, indice);
        self.control_de_potencia(d, control);
        self.sordera(d, false);
        d.soltar();
        resultado
    }
}

fn conmutador_forzado(d: &D11, envio: bool, recepcion: bool) {
    let v = u16::from(envio) << 1 | u16::from(recepcion);
    d.fis_ms(0x44D, !0x0003, v);
    d.fis_o(0x44C, 0x0003);
}
