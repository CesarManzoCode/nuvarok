//! La capa física N de las revisiones 1 y 2 con la radio 2055 (BCM4321), en
//! 2,4 GHz. Los registros y el orden son los de brcmsmac (licencia ISC); las
//! tablas y los valores de la radio están en `tablas.rs`.

use controlador::{Fallo, espera};

use super::{FisicaN, PUERTA, T_IQLOCAL, T_POTENCIA, T_SECUENCIA_RF, iniciar_cck, tablas};
use crate::d11::{D11, shm};

/// El control de la radio desde la capa física y el bit que la alimenta.
const CONTROL_DE_RADIO: u16 = 0x78;
const RADIO_ALIMENTADA: u16 = 0x0400;

/// Registros de la radio que cambian con el canal, en el orden de la tabla.
const DEL_CANAL: [u16; 22] = [
    0x35, 0x3B, 0x3C, 0x51, 0x40, 0x41, 0x32, 0x36, 0x34, 0x55, 0x56, 0x57, 0x5F, 0x60, 0x67, 0x7F, 0x82, 0x8E,
    0x8F, 0x96, 0xAE, 0xB1,
];

/// La radio tiene una sola revisión de placa que pide plazos más cortos.
const PLACA_CON_PLAZOS_CORTOS: u16 = 0x008B;
/// Segundas banderas de la placa.
const PLAZOS_CORTOS: u32 = 0x0000_0100;
const SIN_REGULADOR_DE_RECEPCION: u32 = 0x0000_0001;

/// El índice de la tabla de ganancias con que se envía.
const INDICE_DE_POTENCIA: usize = 91;
/// La bandera del microcódigo para el detector de las revisiones 1.
const ARREGLO_DEL_DETECTOR: u64 = 0x0010 << 32;

/// El fin de una secuencia de órdenes de la radio en estas revisiones.
const FIN: u8 = 0x0F;

impl FisicaN {
    pub(super) fn iniciar_rev12(&mut self, d: &D11) -> Result<(), Fallo> {
        self.encender_2055(d)?;
        self.encendida = true;
        for (id, desde, datos) in &tablas::ESTATICAS_REV0 {
            self.tabla(d, *id, *desde, datos);
        }
        for reg in [0xEC, 0x91, 0x92, 0x93, 0x94] {
            d.pon_fis(reg, 0);
        }
        d.fis_y(0xA1, !3);
        d.pon_fis(0xA5, 0);
        d.fis_ms(0xDC, !0x00FF, if self.rev == 2 { 0x3B } else { 0x40 });
        d.pon_fis(0x203, 32);
        d.pon_fis(0x201, 32);
        d.pon_fis(0x20D, if self.placa.banderas2 & PLAZOS_CORTOS != 0 { 160 } else { 184 });
        d.pon_fis(0x13A, 200);
        d.pon_fis(0x70, 80);
        d.pon_fis(0x1FF, 48);
        // Preámbulo mixto.
        d.fis_ms(0xED, !0x0004, 0x0100);
        // Con una sola cadena se le dice cuál a la detección.
        match self.placa.cadenas_de_envio {
            1 => d.fis_y(0xA0, !0x0020),
            2 => d.fis_o(0xA0, 0x0020),
            _ => {}
        }
        self.cadenas_activas(d);
        if self.rev < 2 {
            d.pon_fis(0x180, 0x0AA8);
            d.pon_fis(0x181, 0x09A4);
        }
        self.ajustes_rev12(d);
        self.reiniciar_deteccion(d)?;
        d.marcas_del_nucleo(!0, crate::d11::TMS_RELOJ_MAC_FISICA)?;
        let antes = (d.fis(0x91), d.fis(0x92));
        d.pon_fis(0x91, 0x0120);
        d.pon_fis(0x92, 0x0120);
        self.forzar_secuencia(d, 0x0001)?;
        self.forzar_secuencia(d, 0x0020)?;
        d.pon_fis(0x91, antes.0);
        d.pon_fis(0x92, antes.1);
        iniciar_cck(d);
        self.potencia_por_tabla_rev12(d);
        self.potencia_fija_rev12(d);
        for id in T_POTENCIA {
            d.poner_tabla32(PUERTA, id, 192, &tablas::GANANCIAS_REV0);
        }
        if self.placa.cadenas_de_recepcion != 3 {
            d.fis_ms(0xA2, !0x00F0, u16::from(self.placa.cadenas_de_recepcion) << 4);
        }
        // Los plazos de la MAC tras cada trama.
        d.pon_fis(0x77, 0x15);
        d.pon_fis(0xB4, 0x320);
        self.sintonizar_rev12(d, self.canal)
    }

    /// Alimenta la radio 2055, le pone sus valores de partida, calibra su
    /// resistencia y la deja en el canal actual.
    pub(super) fn encender_2055(&self, d: &D11) -> Result<(), Fallo> {
        d.fis_y(CONTROL_DE_RADIO, !0x0040);
        d.fis_o(CONTROL_DE_RADIO, RADIO_ALIMENTADA | 0x0080);
        d.fis_o(CONTROL_DE_RADIO, 0x0040);
        for &(reg, v) in &tablas::RADIO_2055 {
            d.pon_rad(reg, v);
        }
        d.rad_y(0x11, !0x000C);
        if self.placa.banderas2 & SIN_REGULADOR_DE_RECEPCION == 0 {
            d.rad_y(0x77, 0x007F);
            d.rad_y(0xA6, 0x007F);
        }
        d.rad_ms(0x23, !0x003F, 0x002C);
        d.pon_rad(0x24, 0x003C);
        d.rad_y(0x24, !0x0041);
        d.rad_o(0x29, 0x0080);
        d.rad_o(0x24, 0x0001);
        espera::pausa_us(1000);
        d.rad_o(0x24, 0x0040);
        if !espera::hasta(2_000, || d.rad(0x26) & 0x0080 != 0) {
            return Err(Fallo::protocolo("la radio 2055 no acabó la calibración de su resistencia"));
        }
        d.rad_y(0x29, !0x0080);
        self.radio_2055_al_canal(d, self.canal);
        d.pon_rad(0x6B, 9);
        d.pon_rad(0x9A, 9);
        d.pon_rad(0x6C, 0x83);
        d.pon_rad(0x9B, 0x83);
        d.rad_ms(0xCD, !0x0007, 0x0006);
        d.rad_ms(0xD9, !0x0007, 0x0006);
        // Con la ganancia extra de la entrada.
        d.rad_y(0x66, !0x0002);
        d.rad_y(0x95, !0x0002);
        espera::pausa_us(2);
        Ok(())
    }

    pub(super) fn apagar_2055(&self, d: &D11) {
        d.fis_y(CONTROL_DE_RADIO, !RADIO_ALIMENTADA);
    }

    fn radio_2055_al_canal(&self, d: &D11, canal: u8) {
        let Some(c) = tablas::CANALES_2055.get(usize::from(canal.saturating_sub(1))) else {
            return;
        };
        // Banda de 2,4 GHz.
        d.rad_ms(0x11, !0x0070, 0x0050);
        for (reg, &v) in DEL_CANAL.into_iter().zip(&c.radio) {
            d.pon_rad(reg, u16::from(v));
        }
        espera::pausa_us(50);
        for v in [0x05, 0x45, 0x65] {
            d.pon_rad(0x49, v);
        }
        espera::pausa_us(300);
    }

    pub(super) fn sintonizar_rev12(&mut self, d: &D11, canal: u8) -> Result<(), Fallo> {
        let Some(c) = usize::from(canal).checked_sub(1).and_then(|i| tablas::CANALES_2055.get(i)) else {
            return Err(Fallo::protocolo("canal sin datos para la radio 2055"));
        };
        self.radio_2055_al_canal(d, canal);
        if d.fis(0x09) & 0x0001 != 0 {
            d.fis_y(0x09, !0x0001);
            let cabecera = d.r16(crate::d11::PARAMETRO_DE_CABECERA);
            d.w16(crate::d11::PARAMETRO_DE_CABECERA, cabecera | 0x0004);
            d.fis_y(0xC00 + 0x01, !0xC000);
            d.w16(crate::d11::PARAMETRO_DE_CABECERA, cabecera);
        }
        for (reg, &v) in (0x1CE..).zip(&c.banda) {
            d.pon_fis(reg, v);
        }
        if canal == 14 {
            self.clasificar(d, 0x2, 0);
            d.fis_o(0xC00 + 0x0A, 0x0800);
        } else {
            self.clasificar(d, 0x2, 0x2);
            d.fis_y(0xC00 + 0x0A, !0x0840);
        }
        self.potencia_fija_rev12(d);
        ganancia_de_la_entrada(d);
        d.escribir_compartida(shm::CANAL, u16::from(canal));
        Ok(())
    }

    /// Las secuencias de la radio, las ganancias de recepción y los filtros.
    fn ajustes_rev12(&self, d: &D11) {
        self.clasificar(d, 0x1, 0x1);
        d.fis_o(0xB1, 0x0011);

        let cortos = self.placa.banderas2 & PLAZOS_CORTOS != 0 || self.placa.modelo == PLACA_CON_PLAZOS_CORTOS;
        let a_envio: [u8; 7] = if cortos { [1, 6, 6, 2, 4, 20, 1] } else { [8, 6, 6, 2, 4, 60, 1] };
        d.rad_o(0x86, 0x0008);
        d.rad_o(0xB5, 0x0008);
        for (desde, v) in [(0x00, 0x000A), (0x02, 0xCDAA)] {
            d.poner_tabla16(PUERTA, 8, desde, &[v]);
            d.poner_tabla16(PUERTA, 8, desde + 0x10, &[v]);
        }
        if self.rev < 2 {
            for (desde, v) in [(0x08, 0x0000), (0x07, 0x7AAB), (0x06, 0x0800)] {
                d.poner_tabla16(PUERTA, 8, desde, &[v]);
                d.poner_tabla16(PUERTA, 8, desde + 0x10, &[v]);
            }
        }
        for (reg, v) in (0xF8..).zip([0x02D8, 0x0301, 0x02D8, 0x0301]) {
            d.pon_fis(reg, v);
        }
        // A envío y a recepción: pasos y plazos.
        ordenes(d, 0, &[0, 1, 2, 8, 4, 5, 3], &a_envio);
        ordenes(d, 1, &[0, 3, 5, 4, 2, 1, 8], &[8, 6, 2, 4, 4, 6, 1]);
        self.ganancias_de_recepcion_rev12(d);

        if self.rev < 2 {
            if d.fis(0xA0) & 0x0002 != 0 {
                d.bandera(ARREGLO_DEL_DETECTOR, true);
            }
            d.fis_y(0x90, !0x0080);
        } else {
            d.pon_fis(0x1E3, 0);
            d.pon_fis(0x1E4, 0);
        }
        for (reg, v) in (0x145..).zip([293, 435, 261, 366, 205, 32]) {
            d.pon_fis(reg, v);
        }
        d.fis_y(0x142, !0xF000);
        d.pon_fis(0x192, 0x00B5);
        d.pon_fis(0x193, 0x00A4);
        d.pon_fis(0x194, 0);
        if self.rev == 2 {
            d.fis_o(0x221, 0x0008);
        }
    }

    fn ganancias_de_recepcion_rev12(&self, d: &D11) {
        d.fis_o(0x1C, 1 << 13);
        d.fis_o(0x32, 1 << 13);
        d.pon_fis(0x2B, 0x84);
        d.pon_fis(0x41, 0x84);
        for (reg, v) in [(0x6B, 0x2B), (0x6C, 0x2B), (0x6D, 0x09), (0x6E, 0x09)] {
            d.pon_fis(reg, v);
        }
        d.fis_ms(0x27, !0x003F, 21);
        d.fis_ms(0x3D, !0x003F, 21);
        for reg in [0x1C, 0x32, 0x1D, 0x33] {
            d.fis_ms(reg, !0x001F, 0x01);
        }
        d.pon_fis(0x150, 0x809C);
        // El corte del filtro paso alto con la ganancia extra, a 20 MHz.
        const CORTE: u16 = 5;
        d.fis_ms(0x20, !(0x1F << 7), CORTE << 7);
        d.fis_ms(0x36, !(0x1F << 7), CORTE << 7);
        d.poner_tabla16(PUERTA, T_SECUENCIA_RF, 0x106, &[CORTE << 8 | 0x7C; 4]);
        ganancia_de_la_entrada(d);
        if self.rev == 2 {
            let mut triples = [0u16; 21];
            let mut unos = [0u16; 21];
            for (i, (a, b)) in (0u16..).zip(triples.iter_mut().zip(unos.iter_mut())) {
                *a = 3 * i;
                *b = i;
            }
            for (id, datos) in [(0, &triples), (1, &triples), (2, &unos), (3, &unos)] {
                d.poner_tabla16(PUERTA, id, 32, datos);
            }
        }
        ordenes(d, 5, &[6, 8, 7], &[10, 30, 1]);
        d.fis_ms(0x153, !0xFF00, 90 << 8);
        d.fis_ms(0xC00 + 0x5D, !0x007F, 0x0004);
    }

    /// Quita el control de potencia del chip.
    fn potencia_por_tabla_rev12(&self, d: &D11) {
        for id in T_POTENCIA {
            d.poner_tabla16(PUERTA, id, 64, &[0; 84]);
        }
        d.fis_y(0x1E7, !0x6000);
        d.fis_o(0xA5, 0x4000);
        d.fis_ms(0xDC, !0x00FF, if self.rev == 2 { 0x53 } else { 0x5A });
    }

    /// Las ganancias de cada cadena en el índice de potencia fijo.
    fn potencia_fija_rev12(&self, d: &D11) {
        let ganancia = tablas::GANANCIAS_REV0.get(INDICE_DE_POTENCIA).copied().unwrap_or(0);
        let radio = ((ganancia >> 16) & 0x1FFF) as u16;
        let dac = ((ganancia >> 8) & 0x3F) as u16;
        let banda_base = (ganancia & 0xFF) as u16;
        for core in 0..2u16 {
            d.fis_o(0xA5, 0x4000);
            d.pon_fis(0xAA + core, dac);
            d.poner_tabla16(PUERTA, T_SECUENCIA_RF, 0x110 + core, &[radio]);
            let mut palabra = [0u16];
            d.leer_tabla16(PUERTA, T_IQLOCAL, 87, &mut palabra);
            let nueva = if core == 0 {
                (palabra[0] & 0x00FF) | banda_base << 8
            } else {
                (palabra[0] & 0xFF00) | banda_base
            };
            d.poner_tabla16(PUERTA, T_IQLOCAL, 87, &[nueva]);
        }
    }
}

/// Las ganancias de la primera etapa de cada cadena en 2,4 GHz con la ganancia
/// extra de la entrada.
fn ganancia_de_la_entrada(d: &D11) {
    const ETAPAS: [u16; 4] = [4, 16, 25, 31];
    d.poner_tabla16(PUERTA, 0, 8, &ETAPAS);
    d.poner_tabla16(PUERTA, 1, 8, &ETAPAS);
    d.fis_ms(0x1E, !0x00FF, 29);
    d.fis_ms(0x34, !0x00FF, 29);
}

/// Las órdenes y plazos de la secuencia `cual`; lo que sobra se cierra.
fn ordenes(d: &D11, cual: u16, pasos: &[u8], plazos: &[u8]) {
    let mut todas = [FIN; 16];
    let mut esperas = [1u8; 16];
    for (a, &b) in todas.iter_mut().zip(pasos) {
        *a = b;
    }
    for (a, &b) in esperas.iter_mut().zip(plazos) {
        *a = b;
    }
    d.poner_tabla8(PUERTA, T_SECUENCIA_RF, cual << 4, &todas);
    d.poner_tabla8(PUERTA, T_SECUENCIA_RF, (cual << 4) + 0x80, &esperas);
}
