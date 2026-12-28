//! Los ajustes de la capa N de las revisiones 3 a 6 tras cargar sus tablas:
//! secuencias de la radio, ganancias de recepción en 2,4 GHz y convertidores.

use controlador::Fallo;

use super::{
    CCK_POR_UNA_ANTENA, FisicaN, GPLL, GPLL_2, LNA_EXTERNO, PUERTA, T_ANALOGICA, T_PESOS, T_RUIDO,
    T_SECUENCIA_RF, radio,
};
use crate::d11::{D11, shm};

/// Ganancias y umbrales de recepción de una revisión, en 2,4 GHz.
struct Recepcion {
    lna1: [u8; 4],
    lna2: [u8; 4],
    secuencia: u16,
    inicial: u16,
    recorte_alto: u16,
    recorte_bajo: u16,
    recorte_de_banda: u16,
    umbral_ancho: u16,
}

const fn db(v: [i8; 4]) -> [u8; 4] {
    [v[0] as u8, v[1] as u8, v[2] as u8, v[3] as u8]
}

/// El tope de cada secuencia de órdenes de la radio.
const FIN: u8 = 0x1F;

impl FisicaN {
    fn recepcion(&self) -> Recepcion {
        let externo = self.placa.banderas & LNA_EXTERNO != 0;
        let aislamiento = usize::from(self.placa.aislamiento & 7);
        match self.rev {
            6 if self.radio_rev == 11 => Recepcion {
                lna1: db([10, 14, 19, 27]),
                lna2: db([-5, 6, 10, 15]),
                secuencia: 0x413F,
                inicial: 0x427E,
                recorte_alto: 0x007E,
                recorte_bajo: 0x1074,
                recorte_de_banda: 0x1D0,
                umbral_ancho: 5,
            },
            6 => Recepcion {
                lna1: db([8, 13, 18, 25]),
                lna2: db([-5, 6, 10, 14]),
                secuencia: if externo { 0x113F } else { 0x513F },
                inicial: if externo { 0x127E } else { 0x527E },
                recorte_alto: 0x007E,
                recorte_bajo: [0x106A, 0x106C, 0x1074, 0x107C, 0x007E, 0x107E, 0x207E, 0x307E][aislamiento],
                recorte_de_banda: 0x1D0,
                umbral_ancho: 5,
            },
            5 => Recepcion {
                lna1: db([9, 13, 18, 26]),
                lna2: db([-3, 7, 11, 16]),
                secuencia: if externo { 0x013F } else { 0x413F },
                inicial: if externo { 0x027E } else { 0x427E },
                recorte_alto: 0x1076,
                recorte_bajo: [0x0062, 0x0064, 0x006A, 0x106A, 0x106C, 0x1074, 0x107C, 0x207C][aislamiento],
                recorte_de_banda: 0x1D0,
                umbral_ancho: 9,
            },
            4 => Recepcion {
                lna1: db([8, 12, 17, 25]),
                lna2: db([-5, 6, 10, 14]),
                secuencia: 0x513F,
                inicial: 0x527E,
                recorte_alto: 0x007E,
                recorte_bajo: 0x0074,
                recorte_de_banda: 0x1A1,
                umbral_ancho: 5,
            },
            _ => Recepcion {
                lna1: db([7, 11, 16, 23]),
                lna2: db([-5, 6, 10, 14]),
                secuencia: 0x613F,
                inicial: 0x627E,
                recorte_alto: 0x107E,
                recorte_bajo: 0x0074,
                recorte_de_banda: 0x20D,
                umbral_ancho: 5,
            },
        }
    }

    pub(super) fn ajustes(&mut self, d: &D11) -> Result<(), Fallo> {
        // CCK en 2,4 GHz.
        self.clasificar(d, 0x1, 0x1);
        let con_sordera = self.rev < 6;
        if con_sordera {
            self.sorda(d, true)?;
        }
        d.fis_o(0xB1, 0x0011);
        d.pon_fis(0x23F, 0x1F8);
        d.pon_fis(0x240, 0x1F8);
        let mut peso = [0u32];
        d.leer_tabla32(PUERTA, T_PESOS, 0, &mut peso);
        d.poner_tabla32(PUERTA, T_PESOS, 0, &[peso[0] & 0x00FF_FFFF]);
        for (reg, v) in (0x145..).zip([293, 435, 261, 366, 205, 32]) {
            d.pon_fis(reg, v);
        }
        d.pon_fis(0x38, 0x0C);
        d.pon_fis(0x2AE, 0x0C);
        self.secuencias(d);
        d.pon_fis(0x6A, 0x2);
        d.fis_ms(0x294, !0x0F00, 0x0700);
        for sitio in [3, 127] {
            d.poner_tabla32(PUERTA, T_RUIDO, sitio, &[0x18D]);
        }
        self.ganancias_de_recepcion(d);
        d.poner_tabla16(PUERTA, T_ANALOGICA, 0x00, &[0x0002]);
        d.poner_tabla16(PUERTA, T_ANALOGICA, 0x10, &[0x0002]);
        self.convertidores_auxiliares(d);
        for banco in radio::RECEPCION {
            for (reg, v) in [(0x43, 0x0), (0x41, 0x6), (0x40, 0x7), (0x3D, 0x88), (0x3F, 0x0), (0x49, 0x0)] {
                d.pon_rad(banco | reg, v);
            }
        }
        if self.placa.aislamiento == 7 {
            forzar_conmutador(d, 0);
            forzar_conmutador(d, 1);
        }
        for core in 0..2 {
            if self.placa.cadenas_de_envio & 1 << core == 0 {
                forzar_conmutador(d, core);
            }
        }
        let pesos: u32 = if self.placa.banderas2 & (GPLL | GPLL_2) != 0 { 0x0008_8888 } else { 0x8888_8888 };
        d.poner_tabla32(PUERTA, T_PESOS, 1, &[pesos, pesos, pesos]);
        // Umbrales de detección de energía.
        for (reg, v) in (0x224..).zip([
            0x3EB, 0x3EB, 0x341, 0x341, 0x42B, 0x42B, 0x381, 0x381, 0x42B, 0x42B, 0x381, 0x381,
        ]) {
            d.pon_fis(reg, v);
        }
        if self.rev >= 6 && self.placa.banderas2 & CCK_POR_UNA_ANTENA != 0 {
            let v = d.leer_compartida(shm::ANFITRION_4);
            d.escribir_compartida(shm::ANFITRION_4, v | 0x0080);
        }
        if con_sordera {
            self.sorda(d, false)?;
        }
        Ok(())
    }

    /// El orden en que la radio pasa de envío a recepción y al revés.
    fn secuencias(&self, d: &D11) {
        secuencia(d, 1, &[4, 3, 6, 5, 2, 1, 8, FIN], &[8, 4, 2, 2, 4, 4, 6, 1]);
        if self.amplificador_interno() {
            secuencia(d, 0, &[0, 1, 2, 8, 5, 6, 0xF, 3, FIN], &[8, 6, 6, 4, 4, 16, 43, 1, 1]);
        }
        let (envio, recepcion) = (self.placa.cadenas_de_envio, self.placa.cadenas_de_recepcion);
        if recepcion != 3 && recepcion != envio {
            let mut ordenes = [0, 1, 2, 8, 5, 6, 3, 4, FIN];
            let mut plazos = [8, 6, 6, 4, 4, 18, 42, 1, 1];
            if self.amplificador_interno() {
                plazos[5] = 59;
                plazos[6] = 1;
                ordenes[7] = FIN;
            }
            secuencia(d, 0, &ordenes, &plazos);
        }
    }

    fn ganancias_de_recepcion(&self, d: &D11) {
        let r = self.recepcion();
        d.fis_o(0xA0, 1 << 6);
        d.fis_o(0x1C, 1 << 13);
        d.fis_o(0x32, 1 << 13);
        for banco in radio::RECEPCION {
            for (reg, v) in [(0x37, 0x17), (0x38, 0xF0), (0x29, 0x00), (0x23, 0x50), (0x30, 0x17), (0x31, 0xFF)] {
                d.pon_rad(banco | reg, v);
            }
        }
        for id in [0, 1] {
            d.poner_tabla8(PUERTA, id, 0x08, &r.lna1);
            d.poner_tabla8(PUERTA, id, 0x10, &r.lna2);
            d.poner_tabla8(PUERTA, id, 0x20, &[0x0A; 10]);
            d.poner_tabla8(PUERTA, id, 0x40, &[0x00, 0x06, 0x0C, 0x12, 0x12, 0x12]);
        }
        for id in [2, 3] {
            d.poner_tabla8(PUERTA, id, 0x20, &[0x03; 10]);
            d.poner_tabla8(PUERTA, id, 0x40, &[0x00, 0x01, 0x02, 0x03, 0x03, 0x03]);
        }
        d.pon_fis(0x20, r.inicial);
        d.pon_fis(0x2A7, r.inicial);
        d.poner_tabla16(PUERTA, T_SECUENCIA_RF, 0x106, &[r.secuencia; 2]);
        for (regs, v) in [
            ([0x22, 0x2A9], r.recorte_alto),
            ([0x24, 0x2AB], 0x0066),
            ([0x37, 0x2AD], r.recorte_bajo),
            ([0x2B, 0x41], r.recorte_de_banda),
        ] {
            for reg in regs {
                d.pon_fis(reg, v);
            }
        }
        for reg in [0x27D, 0x280, 0x283] {
            d.fis_ms(reg, !0x00FF, 0x18);
        }
        d.fis_ms(0x27, !0x003F, r.umbral_ancho);
        d.fis_ms(0x3D, !0x003F, r.umbral_ancho);
        d.pon_fis(0x150, 0x809C);
    }

    /// Los convertidores que miden el detector de potencia, según su alcance.
    fn convertidores_auxiliares(&self, d: &D11) {
        // (centro, ganancia) de la cadena 0 y de la 1.
        let escribir = |a: ([u16; 4], [u16; 4]), b: ([u16; 4], [u16; 4])| {
            d.poner_tabla16(PUERTA, T_ANALOGICA, 0x08, &a.0);
            d.poner_tabla16(PUERTA, T_ANALOGICA, 0x18, &b.0);
            d.poner_tabla16(PUERTA, T_ANALOGICA, 0x0C, &a.1);
            d.poner_tabla16(PUERTA, T_ANALOGICA, 0x1C, &b.1);
        };
        let iguales = |centro: u16, ganancia: u16| {
            let par = ([0xA2, 0xB4, 0xB4, centro], [0x02, 0x02, 0x02, ganancia]);
            escribir(par, par);
        };
        match self.placa.rango_del_detector {
            0 => iguales(0x89, 0x00),
            1 => {
                let par = ([0xB4, 0xB4, 0xB4, 0x24], [0x02; 4]);
                escribir(par, par);
            }
            2 => match self.rev {
                6 => iguales(0x94, 0x03),
                5 => iguales(0x84, 0x02),
                _ => iguales(0x74, 0x04),
            },
            3 if self.rev >= 4 => iguales(0x270, 0x00),
            v @ (4 | 5) => {
                let (uno, dos, ganancia) = if v == 4 { (0x89, 0x8B, 2) } else { (0x74, 0x70, 0) };
                escribir(
                    ([0xA2, 0xB4, 0xB4, uno], [0x02, 0x02, 0x02, ganancia]),
                    ([0xA2, 0xB4, 0xB4, dos], [0x02, 0x02, 0x02, ganancia]),
                );
            }
            _ => {}
        }
    }
}

/// Deja el conmutador de envío y recepción de una cadena en el recorte bajo.
fn forzar_conmutador(d: &D11, core: u8) {
    let (umbral, recorte) = if core == 0 { (0x38, 0x37) } else { (0x2AE, 0x2AD) };
    d.pon_fis(umbral, 0x4);
    d.pon_fis(recorte, 0x0060);
}

/// Las órdenes y plazos de la secuencia `cual` (0: a envío; 1: a recepción);
/// lo que sobra hasta las 16 entradas se cierra.
fn secuencia(d: &D11, cual: u16, ordenes: &[u8], plazos: &[u8]) {
    let mut todas = [FIN; 16];
    let mut esperas = [1u8; 16];
    for (a, &b) in todas.iter_mut().zip(ordenes) {
        *a = b;
    }
    for (a, &b) in esperas.iter_mut().zip(plazos) {
        *a = b;
    }
    d.poner_tabla8(PUERTA, T_SECUENCIA_RF, cual << 4, &todas);
    d.poner_tabla8(PUERTA, T_SECUENCIA_RF, (cual << 4) + 0x80, &esperas);
}
