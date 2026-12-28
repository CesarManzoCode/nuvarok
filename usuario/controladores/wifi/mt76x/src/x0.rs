//! Lo propio del MT76x0 (MT7610, MT7630 y MT7650): una sola antena, otra radio
//! (registros de RF por bancos), otro arranque del BBP, sus calibraciones y su
//! potencia. El MAC, el DMA y el MCU son los del MT76x2.

use alloc::format;

use controlador::familias::wifi::{Ancho, Banda, Canal};
use controlador::{Fallo, espera};
use mediatek_wifi::registros::{esperar, hubo};

use crate::chip::Chip;
use crate::eeprom::{LeerEeprom, Recepcion};
use crate::medio::Medio;
use crate::regs as r;
use crate::tablas0 as t;

const ORDEN_FUNCION: u8 = 1;
const ORDEN_CALIBRAR: u8 = 31;

// Calibraciones.
const CAL_R: u32 = 1;
const CAL_RXDCOC: u32 = 2;
const CAL_LC: u32 = 3;
const CAL_VCO: u32 = 12;
const CAL_COMPLETA: u32 = 0xff;

const CMB_CTRL: u32 = 0x20;
const COEXCFG3: u32 = 0x4c;
const CSR_EE_CFG1: u32 = 0x104;
const WMM_CTRL: u32 = 0x230;
const RF_MISC: u32 = 0x518;
const TXOP_CTRL: u32 = 0x1340;
const TX0_RF_GAIN_ATTEN: u32 = 0x13a8;

// Bancos del BBP.
const BBP_CORE_0: u32 = 0x2000;
const BBP_CORE_1: u32 = 0x2004;
const BBP_CORE_4: u32 = 0x2010;
const BBP_CORE_34: u32 = 0x2088;
const BBP_CORE_35: u32 = 0x208c;
const BBP_IBI_9: u32 = 0x2124;
const BBP_AGC_0: u32 = 0x2300;
const BBP_AGC_8: u32 = 0x2320;
const BBP_AGC_9: u32 = 0x2324;
const BBP_TXBE_0: u32 = 0x2700;
const BBP_TXBE_4: u32 = 0x2710;
const BBP_TXBE_5: u32 = 0x2714;
const BBP_TXBE_6: u32 = 0x2718;

const RF_G: u16 = 0x0100;
const RF_A: u16 = 0x0200;
const BW_20: u16 = 1;
const BW_40: u16 = 2;
const BW_80: u16 = 8;

/// El registro `n` del banco `banco` de la radio.
const fn rf(banco: u32, n: u32) -> u32 {
    banco << 16 | n
}

/// Lo que se recuerda entre calibraciones.
#[derive(Default)]
pub struct Estado0 {
    calibrado: bool,
    correccion_frecuencia: u8,
    ajuste_temperatura: i8,
    tssi_dc: i16,
    tssi_objetivo: i32,
    temperatura: i16,
    temperatura_vco: i16,
    ganancia_inicial: u8,
    ajuste_agc: i16,
    /// -1 sin medir; 0, 1 o 2 según la señal.
    nivel: i8,
    /// Las potencias por tasa puestas, sin la del canal.
    potencias: [i8; 30],
}

/// Signo y magnitud: el bit `bits-1` dice que es positivo.
fn con_signo(v: u32, bits: u32) -> i8 {
    let m = (v & ((1 << (bits - 1)) - 1)) as i8;
    if v >> (bits - 1) & 1 != 0 { m } else { m.wrapping_neg() }
}

fn valido(v: u8) -> bool {
    v != 0 && v != 0xff
}

/// Seis bits en complemento a dos.
fn s6(v: u16) -> i8 {
    let v = (v & 0x3f) as i8;
    if v & 0x20 != 0 { v - 0x40 } else { v }
}

/// El logaritmo del detector de potencia, en pasos de 1/32 de dB aprox.
fn lineal_a_db(v: u16) -> i32 {
    let mut mantisa = u32::from(v) << 4;
    let mut exp: i32 = -4;
    while mantisa < 1 << 15 {
        mantisa <<= 1;
        exp -= 1;
        if exp < -20 {
            return -10_000;
        }
    }
    while mantisa > 0xffff {
        mantisa >>= 1;
        exp += 1;
        if exp > 20 {
            return -10_000;
        }
    }
    let m = mantisa as i32;
    let dato = if m <= 47104 { m + (m >> 3) + (m >> 4) - 38400 } else { m - (m >> 3) - (m >> 6) - 23040 };
    let v = ((15 + exp) << 15) + dato.max(0);
    ((v << 2) + (v << 1) + (v >> 6) + (v >> 7)) >> 10
}

impl<M: Medio + LeerEeprom> Chip<M> {
    fn es_7630(&self) -> bool {
        self.chip == 0x7630
    }

    /// Es un MT7610 en una tarjeta PCIe.
    fn es_7610e(&self) -> bool {
        self.chip == 0x7610 && !self.m.es_usb()
    }

    fn rf_escribir(&mut self, registro: u32, valor: u8) -> Result<(), Fallo> {
        self.m.rf_escribir(registro, valor)
    }

    fn rf_leer(&mut self, registro: u32) -> Result<u8, Fallo> {
        self.m.rf_leer(registro)
    }

    /// Quita `mascara` y pone `valor`.
    fn rf_cambiar(&mut self, registro: u32, mascara: u8, valor: u8) -> Result<(), Fallo> {
        let v = self.rf_leer(registro)?;
        self.rf_escribir(registro, v & !mascara | valor)
    }

    fn calibrar0(&mut self, cual: u32, parametro: u32) -> Result<(), Fallo> {
        let mut e = [0u8; 8];
        e[..4].copy_from_slice(&cual.to_le_bytes());
        e[4..].copy_from_slice(&parametro.to_le_bytes());
        self.m.orden(ORDEN_CALIBRAR, &e, true)
    }

    fn funcion(&mut self, cual: u32, valor: u32, esperar: bool) -> Result<(), Fallo> {
        let mut e = [0u8; 8];
        e[..4].copy_from_slice(&cual.to_le_bytes());
        e[4..].copy_from_slice(&valor.to_le_bytes());
        self.m.orden(ORDEN_FUNCION, &e, esperar)
    }

    /// Apaga o enciende el dominio Wi-Fi; `reiniciar` además lo reinicia.
    pub fn energia0(&mut self, encender: bool, reiniciar: bool) -> Result<(), Fallo> {
        let m = &mut self.m;
        let mut v = m.leer(r::WLAN_FUN_CTRL);
        if reiniciar {
            // Salida de GPIO y sin forzar la antena.
            v |= 0xff00_0000;
            v &= !r::WLAN_FUN_CTRL_FRC_WL_ANT_SEL;
            if v & r::WLAN_FUN_CTRL_WLAN_EN != 0 {
                let reinicios = r::WLAN_FUN_CTRL_WLAN_RESET_RF | 1 << 3;
                m.escribir(r::WLAN_FUN_CTRL, v | reinicios);
                espera::pausa_us(20);
                v &= !reinicios;
            }
        }
        m.escribir(r::WLAN_FUN_CTRL, v);
        espera::pausa_us(20);
        if encender {
            v |= r::WLAN_FUN_CTRL_WLAN_EN | r::WLAN_FUN_CTRL_WLAN_CLK_EN;
        } else {
            v &= !r::WLAN_FUN_CTRL_WLAN_EN;
        }
        m.escribir(r::WLAN_FUN_CTRL, v);
        espera::pausa_us(20);
        if encender {
            let listo = 1 << 22 | 1 << 23;
            if !hubo(m, 2_000, CMB_CTRL, listo, listo) {
                self.diario.avisar("el cristal o el PLL del chip no se asentaron");
            }
        }
        Ok(())
    }

    /// Todo lo que sigue a cargar el firmware: MAC, BBP y radio.
    pub fn iniciar0(&mut self) -> Result<(), Fallo> {
        esperar(&mut self.m, "que se calme el DMA", 100_000, r::WPDMA_GLO_CFG, r::WPDMA_GLO_CFG_TX_DMA_BUSY | r::WPDMA_GLO_CFG_RX_DMA_BUSY, 0)?;
        let reinicio = r::MAC_SYS_CTRL_RESET_CSR | r::MAC_SYS_CTRL_RESET_BBP;
        self.m.escribir(r::MAC_SYS_CTRL, reinicio);
        espera::pausa_ms(200);
        self.m.quitar(r::MAC_SYS_CTRL, reinicio);
        // La cola de las órdenes del MCU.
        self.funcion(1, 1, false)?;
        let m = &mut self.m;
        for (registro, valor) in t::MAC_COMUN.into_iter().chain(t::MAC_PROPIOS) {
            m.escribir(registro, valor);
        }
        m.quitar(r::MAC_SYS_CTRL, reinicio);
        m.poner(r::EXT_CCA_CFG, 0xf000);
        m.quitar(r::FCE_L2_STUFF, r::FCE_L2_STUFF_WR_MPDU_LEN_EN);
        m.cambiar(WMM_CTRL, 0x3ff, 0x201);
        esperar(m, "que el MAC quede quieto", 100_000, r::MAC_STATUS, r::MAC_STATUS_TX | r::MAC_STATUS_RX, 0)?;
        if !espera::hasta(20_000, || !matches!(m.leer(BBP_CORE_0), 0 | u32::MAX)) {
            return Err(Fallo::plazo("el BBP no responde"));
        }
        for (registro, valor) in t::BBP_INICIALES {
            m.escribir(registro, valor);
        }
        for (marcas, registro, valor) in t::BBP_POR_CANAL {
            if marcas & (RF_G | BW_20) == RF_G | BW_20 {
                m.escribir(registro, valor);
            }
        }
        for (registro, valor) in t::BBP_DCOC {
            m.escribir(registro, valor);
        }
        self.vaciar_tablas();
        self.c0 = Estado0::default();
        self.leer_ajustes0();
        self.antena0();
        self.iniciar_radio().map_err(|f| f.en("arrancar la radio"))?;
        // Una sola cadena.
        self.m.quitar(BBP_AGC_0, 1 << 3 | 1 << 4);
        self.m.quitar(BBP_TXBE_5, 3);
        if self.m.es_usb() {
            self.m.cambiar(r::US_CYC_CFG, 0xff, 0x1e);
            self.m.escribir(TXOP_CTRL, 0x3f | 0x58 << 8);
        } else {
            if self.chip == 0x7610 {
                self.m.quitar(r::COEXCFG0, 1);
                if self.ee.palabra(0x34) & 1 << 10 == 0 {
                    self.m.poner(r::XO_CTRL7, 0xc03);
                }
            }
            self.m.quitar(0x110, 1 << 9);
            self.m.poner(r::MAX_LEN_CFG, 1 << 13);
        }
        Ok(())
    }

    fn leer_ajustes0(&mut self) {
        let v = self.ee.palabra(0x3a) as u8;
        let frecuencia = if valido(v) { v } else { 0 };
        let v = (self.ee.palabra(0xda) >> 8) as u8;
        let compensacion = if valido(v) { con_signo(u32::from(v), 8) } else { 0 };
        self.c0.correccion_frecuencia = frecuencia.wrapping_sub(compensacion as u8);
        let v = (self.ee.palabra(0xd0) >> 8) as u8;
        self.c0.ajuste_temperatura = if valido(v) { con_signo(u32::from(v), 8) } else { -10 };
    }

    /// Qué antena usa, y la convivencia con Bluetooth.
    fn antena0(&mut self) {
        let mut antena = self.ee.palabra(0x22) & !(1 << 14 | 1 << 12);
        let configuracion = self.ee.palabra(0x24);
        let conf2 = self.ee.palabra(0x42);
        let (g2, g5) = self.ee.bandas();
        let es_7630 = self.es_7630();
        let m = &mut self.m;
        let mut wlan = m.leer(r::WLAN_FUN_CTRL) & !(1 << 5 | 1 << 6);
        let mut coex = m.leer(COEXCFG3) & !0x3c;
        if antena & 1 << 15 != 0 {
            // Dos antenas: diversidad si la placa la admite.
            if conf2 & 1 << 3 == 0 && conf2 & 1 << 4 != 0 {
                antena |= 1 << 12;
            } else {
                coex |= 1 << 4;
            }
            coex |= 1 << 3;
            if g2 {
                wlan |= 1 << 6;
            }
        } else if g5 && !es_7630 {
            coex |= 1 << 3 | 1 << 4;
        } else {
            wlan |= 1 << 6;
            coex |= 1 << 1;
        }
        if es_7630 {
            antena |= 1 << 14 | 1 << 11;
        }
        m.escribir(r::WLAN_FUN_CTRL, wlan);
        m.cambiar(CMB_CTRL, 0xffff, u32::from(antena));
        m.cambiar(CSR_EE_CFG1, 0xffff, u32::from(configuracion));
        m.quitar(r::COEXCFG0, 1 << 2);
        m.escribir(COEXCFG3, coex);
    }

    fn iniciar_radio(&mut self) -> Result<(), Fallo> {
        let (usb, es_7630, es_7610e) = (self.m.es_usb(), self.es_7630(), self.es_7610e());
        for (registro, mut valor) in t::RF_CENTRAL.into_iter().chain(t::RF_2G) {
            if registro == rf(0, 3) {
                valor = if usb { 0x73 } else if es_7630 { 0x70 } else { 0x63 };
            } else if registro == rf(0, 21) {
                valor = if es_7610e { 0x10 } else { 0x12 };
            } else if registro == rf(5, 2) {
                valor = if es_7630 { 0x1d } else if es_7610e { 0 } else { 0x0c };
            }
            self.rf_escribir(registro, valor)?;
        }
        for (registro, valor) in t::RF_5G.into_iter().chain(t::RF_VGA) {
            self.rf_escribir(registro, valor)?;
        }
        for (registro, marcas, valor) in t::RF_POR_ANCHO {
            if marcas == BW_20 || marcas & (RF_G | BW_20) == RF_G | BW_20 {
                self.rf_escribir(registro, valor)?;
            }
        }
        for (registro, marcas, valor) in t::RF_POR_BANDA {
            if marcas & RF_G != 0 {
                self.rf_escribir(registro, valor)?;
            }
        }
        // Corrección del cristal.
        self.rf_escribir(rf(0, 22), self.c0.correccion_frecuencia.min(0xbf))?;
        self.rf_leer(rf(0, 22))?;
        // Reinicio del DAC y calibración del VCO.
        self.rf_cambiar(rf(0, 73), 0, 0x80)?;
        self.rf_cambiar(rf(0, 73), 0x80, 0)?;
        self.rf_cambiar(rf(0, 73), 0, 0x80)?;
        self.rf_cambiar(rf(0, 4), 0, 0x80)
    }

    /// El PLL y los registros de la radio de un canal (el central).
    fn radio_del_canal(&mut self, canal: u8, ancho: u16, mut banda: u16) -> Result<(), Fallo> {
        let sdm = t::SDM_CANALES.contains(&canal);
        let plan: &[t::Frecuencia] = if sdm { &t::PLAN_SDM } else { &t::PLAN };
        if let Some(f) = plan.iter().find(|f| f.canal == canal) {
            banda = f.banda;
            let v = f.r;
            for (i, registro) in [37u32, 36, 35, 34, 33].into_iter().enumerate() {
                self.rf_escribir(rf(0, registro), v[i])?;
            }
            self.rf_cambiar(rf(0, 32), 0xe0, v[5])?;
            self.rf_cambiar(rf(0, 32), 0x1f, v[6])?;
            self.rf_cambiar(rf(0, 31), 0xe0, v[7])?;
            self.rf_cambiar(rf(0, 31), 0x1f, v[8])?;
            if sdm {
                self.rf_cambiar(rf(0, 30), 0x80, 0)?;
                self.rf_cambiar(rf(0, 30), 0, 0x80)?;
            } else {
                self.rf_cambiar(rf(0, 30), 0x80, v[9])?;
            }
            self.rf_cambiar(rf(0, 30), 0x7c, v[10])?;
            self.rf_cambiar(rf(0, 30), 0x02, v[11] << 1)?;
            self.rf_escribir(rf(0, 29), f.n as u8)?;
            self.rf_cambiar(rf(0, 30), 0x01, (f.n >> 8) as u8 & 1)?;
            self.rf_cambiar(rf(0, 28), 0xc0, f.r28[0])?;
            self.rf_cambiar(rf(0, 28), 0x30, f.r28[1])?;
            self.rf_cambiar(rf(0, 28), 0x0c, f.r28[2])?;
            self.rf_escribir(rf(0, 26), f.k as u8)?;
            self.rf_escribir(rf(0, 27), (f.k >> 8) as u8)?;
            self.rf_cambiar(rf(0, 28), 0x03, (f.k >> 16) as u8 & 3)?;
            self.rf_cambiar(rf(0, 24), 0x03, f.xo)?;
        }
        for (registro, marcas, valor) in t::RF_POR_ANCHO {
            if ancho == marcas || (ancho == marcas & 0xff && banda & marcas != 0) {
                self.rf_escribir(registro, valor)?;
            }
        }
        for (registro, marcas, valor) in t::RF_POR_BANDA {
            if marcas & banda != 0 {
                self.rf_escribir(registro, valor)?;
            }
        }
        // Amplificadores externos.
        self.m.quitar(RF_MISC, 0xc);
        let interno = if banda & RF_G != 0 { 1 << 8 } else { 1 << 9 };
        if self.ee.palabra(0x34) & interno == 0 {
            self.m.poner(RF_MISC, if banda & RF_A != 0 { 1 << 2 } else { 1 << 3 });
            for (registro, marcas, valor) in t::RF_PA_EXTERNO {
                if marcas & banda != 0 {
                    self.rf_escribir(registro, valor)?;
                }
            }
        }
        if banda & RF_G != 0 {
            self.m.escribir(TX0_RF_GAIN_ATTEN, 0x6370_7400);
            let v = self.m.leer(r::TX_ALC_CFG_1);
            self.m.escribir(r::TX_ALC_CFG_1, v & 0x8964_00ff);
        } else {
            self.m.escribir(TX0_RF_GAIN_ATTEN, 0x686a_7800);
            let v = self.m.leer(r::TX_ALC_CFG_1);
            self.m.escribir(r::TX_ALC_CFG_1, v & 0x8904_00ff);
        }
        Ok(())
    }

    /// LNA y corrección de la señal recibida para el canal.
    fn recepcion0(&self, cinco: bool, canal: u8) -> Recepcion {
        let v = self.ee.palabra(0x44);
        let lna_2g = v as u8;
        let mut lna_5g = [(v >> 8) as u8, (self.ee.palabra(0x48) >> 8) as u8, (self.ee.palabra(0x4c) >> 8) as u8];
        for i in 1..3 {
            if !valido(lna_5g[i]) {
                lna_5g[i] = lna_5g[0];
            }
        }
        let lna = match (cinco, canal) {
            (false, _) => lna_2g,
            (true, 0..=64) => lna_5g[0],
            (true, 65..=128) => lna_5g[1],
            _ => lna_5g[2],
        };
        let rssi = self.ee.palabra(if cinco { 0x4a } else { 0x46 });
        let correccion = [rssi as u8 as i8, (rssi >> 8) as u8 as i8].map(|v| if (-10..=10).contains(&v) { v } else { 0 });
        Recepcion { correccion_rssi: correccion, lna: if lna == 0xff { 0 } else { lna as i8 }, ..Recepcion::default() }
    }

    /// La diferencia de potencia del ancho, si la placa no mide.
    fn delta_de_ancho(&self, canal: &Canal) -> i8 {
        let v = match canal.ancho {
            Ancho::M80 => (self.ee.palabra(0xd2) >> 8) as u8,
            Ancho::M40 => {
                let v = self.ee.palabra(0x50);
                if canal.banda != Banda::G2 { (v >> 8) as u8 } else { v as u8 }
            }
            _ => return 0,
        };
        if valido(v) && v & 0x80 != 0 { con_signo(u32::from(v), 7) } else { 0 }
    }

    /// Las potencias por tasa de la placa, en medios dBm.
    fn potencias_por_tasa(&self, canal: &Canal) -> [i8; 30] {
        let g2 = canal.banda == Banda::G2;
        let mut p = [0i8; 30];
        let cuatro = |p: &mut [i8; 30], desde: usize, direccion: usize| {
            let v = self.ee.palabra(direccion);
            let (a, b) = (s6(v), s6(v >> 8));
            p[desde..desde + 4].copy_from_slice(&[a, a, b, b]);
        };
        cuatro(&mut p, 0, 0xde);
        cuatro(&mut p, 4, if g2 { 0xe0 } else { 0x120 });
        cuatro(&mut p, 8, if g2 { 0xe2 } else { 0x122 });
        cuatro(&mut p, 12, if g2 { 0xe4 } else { 0x124 });
        cuatro(&mut p, 16, if g2 { 0xe6 } else { 0x126 });
        let v = self.ee.palabra(0x12c);
        p[28] = s6(v);
        p[29] = s6(v >> 8);
        if !self.ee.tssi() {
            let delta = self.delta_de_ancho(canal);
            for x in &mut p {
                *x = x.saturating_add(delta);
            }
        }
        p
    }

    /// La potencia del canal (la base a la que se suman las de cada tasa).
    fn potencia_del_canal(&self, canal: &Canal, tasas: &[i8; 30]) -> i8 {
        let g2 = canal.banda == Banda::G2;
        if self.ee.tssi() {
            let objetivo = self.ee.palabra(if g2 { 0xd0 } else { 0xd2 }) as u8 as i8;
            return objetivo.wrapping_sub(tasas[11]).wrapping_add(self.delta_de_ancho(canal));
        }
        const MAPA: [(u8, usize); 27] = [
            (2, 0), (4, 2), (6, 4), (8, 6), (10, 8), (12, 10), (14, 12), (38, 0), (44, 2), (48, 4), (54, 6), (60, 8), (64, 10), (102, 12),
            (108, 14), (112, 16), (118, 18), (124, 20), (128, 22), (134, 24), (140, 26), (151, 28), (157, 30), (161, 32), (167, 34),
            (171, 36), (175, 38),
        ];
        let numero = canal.numero();
        let (mut desplazamiento, alto) = MAPA.iter().find(|(c, _)| numero <= *c).map(|(c, o)| (*o, numero == *c)).unwrap_or((0, false));
        let direccion = if g2 {
            0x52 + desplazamiento
        } else {
            desplazamiento = match numero {
                42 => 2,
                58 => 8,
                106 => 14,
                122 => 20,
                155 => 30,
                _ => desplazamiento,
            };
            0x78 + desplazamiento
        };
        let v = self.ee.palabra(direccion);
        let p = if alto { (v >> 8) as u8 } else { v as u8 } as i8;
        if !(0..=0x3f).contains(&p) { 5 } else { p }
    }

    pub fn poner_potencia0(&mut self, canal: &Canal) {
        let tasas = self.potencias_por_tasa(canal);
        let base = self.potencia_del_canal(canal, &tasas);
        let limite = self.limite(canal);
        let mut c = [0u32; 30];
        let mut puestas = [0i8; 30];
        let mut mayor = 0i8;
        for i in 0..30 {
            let total = tasas[i].saturating_add(base).min(limite);
            mayor = mayor.max(total);
            puestas[i] = total.saturating_sub(base);
            c[i] = puestas[i] as u32 & 0x3f;
        }
        self.potencia_actual = mayor;
        self.c0.potencias = puestas;
        let base = base as u32 & 0x3f;
        self.m.cambiar(r::TX_ALC_CFG_0, 0x3f3f, base | base << 8);
        self.repartir_potencias(&c);
    }

    /// Cambia al canal. `buscando`: sin calibrar ni fijar potencias.
    pub fn poner_canal0(&mut self, canal: &Canal, buscando: bool) -> Result<(), Fallo> {
        let cinco = canal.banda != Banda::G2;
        let primario = canal.numero();
        let mut numero = primario;
        let (ancho, grupo): (u16, u32) = match canal.ancho {
            Ancho::M40 => {
                let arriba = canal.secundario_arriba();
                numero = if arriba { numero.saturating_add(2) } else { numero.saturating_sub(2) };
                (BW_40, u32::from(!arriba))
            }
            Ancho::M80 => {
                let g = ((i32::from(canal.primario) - i32::from(canal.centro) + 30) / 20).clamp(0, 3) as u8;
                numero = numero.saturating_add(6).saturating_sub(g * 4);
                (BW_80, u32::from(g))
            }
            _ => (BW_20, 0),
        };
        let banda = if cinco { RF_A } else { RF_G };
        if self.m.es_usb() {
            let codigo = match ancho {
                BW_80 => 2,
                BW_40 => 1,
                _ => 0,
            };
            self.funcion(2, codigo, true)?;
        } else {
            self.m.escribir(r::TX_SW_CFG0, if ancho == BW_20 { 0x601 } else { 0x201 });
        }
        let (nucleo, agc): (u32, u32) = match ancho {
            BW_80 => (3, 7),
            BW_40 => (2, 3),
            _ => (0, 1),
        };
        self.m.cambiar(BBP_CORE_1, 0x18, nucleo << 3);
        self.m.cambiar(BBP_AGC_0, 0x7000 | 0x300, agc << 12 | grupo << 8);
        self.m.cambiar(BBP_TXBE_0, 0x3, grupo);
        self.m.quitar(r::TX_BAND_CFG, r::TX_BAND_CFG_2G | r::TX_BAND_CFG_5G);
        self.m.poner(r::TX_BAND_CFG, if cinco { r::TX_BAND_CFG_5G } else { r::TX_BAND_CFG_2G });
        self.m.cambiar(r::TX_BAND_CFG, 1, grupo & 1);
        let (c0, c1, c2, c3) = [(0u32, 1u32, 2u32, 3u32), (1, 0, 2, 3), (2, 3, 1, 0), (3, 2, 1, 0)][(grupo & 3) as usize];
        self.m.cambiar(r::EXT_CCA_CFG, 0xfff, c0 | c1 << 2 | c2 << 4 | c3 << 6 | 1 << (8 + (grupo & 3)));

        // La parte de la radio propia de la banda.
        let (tabla, r5, r6, vga, correccion): (&[(u32, u8)], u8, u8, u32, u32) =
            if cinco { (&t::RF_5G, 0x44, 0x45, 0x0000_0005, 0x0101_0102) } else { (&t::RF_2G, 0x45, 0x44, 0x0005_0007, 0x003e_0002) };
        for (registro, valor) in tabla {
            self.rf_escribir(*registro, *valor)?;
        }
        self.rf_escribir(rf(5, 0), r5)?;
        self.rf_escribir(rf(6, 0), r6)?;
        self.m.escribir(r::TX_ALC_VGA3, vga);
        self.m.escribir(r::TX0_RF_GAIN_CORR, correccion);
        self.radio_del_canal(numero, ancho, banda).map_err(|f| f.en("cambiar de canal"))?;
        // El filtro del canal 14.
        if numero == 14 {
            self.m.poner(BBP_CORE_1, 0x20);
        } else {
            self.m.quitar(BBP_CORE_1, 0x20);
        }
        self.rx = self.recepcion0(cinco, primario);
        for (marcas, registro, mut valor) in t::BBP_POR_CANAL {
            if (banda | ancho) & marcas != banda | ancho {
                continue;
            }
            if registro == BBP_AGC_8 {
                let g = ((valor >> 8) as u8 & 0x7f).wrapping_sub((self.rx.lna as u8).wrapping_mul(2));
                valor = valor & !0x7f00 | u32::from(g & 0x7f) << 8;
            }
            self.m.escribir(registro, valor);
        }
        self.rf_cambiar(rf(0, 4), 0, 0x80)?;
        if buscando {
            // Las sondas también salen con el máximo del país en este canal.
            self.poner_potencia0(canal);
            return Ok(());
        }
        self.c0.ganancia_inicial = (self.m.leer(BBP_AGC_8) >> 8) as u8 & 0x7f;
        self.c0.ajuste_agc = 0;
        self.c0.nivel = -1;
        let _ = self.m.leer(BBP_AGC_9);
        if !self.solo_escuchar(canal) && !self.oyendo(canal) {
            // La primera vez, además, las de encendido.
            let primera = !self.c0.calibrado;
            self.calibrar_canal(canal, primera)?;
            self.c0.calibrado = true;
        }
        self.poner_potencia0(canal);
        Ok(())
    }

    fn calibrar_canal(&mut self, canal: &Canal, encendido: bool) -> Result<(), Fallo> {
        if self.es_7630() {
            return Ok(());
        }
        let cinco = canal.banda != Banda::G2;
        let numero = canal.numero();
        if encendido {
            self.calibrar0(CAL_R, 0)?;
            self.calibrar0(CAL_VCO, u32::from(numero))?;
            espera::pausa_us(20);
            if self.ee.tssi() {
                self.calibrar_continua_tssi(cinco)?;
            }
        }
        let tx = self.m.leer(r::TX_ALC_CFG_0);
        self.m.escribir(r::TX_ALC_CFG_0, 0);
        espera::pausa_us(700);
        let ibi = self.m.leer(BBP_IBI_9);
        self.m.escribir(BBP_IBI_9, 0xffff_ff7e);
        let tramo = match (cinco, numero) {
            (false, _) => 0x600,
            (true, 0..=99) => 0x701,
            (true, 100..=139) => 0x801,
            _ => 0x901,
        };
        let r = self.calibrar0(CAL_COMPLETA, tramo).and_then(|()| self.calibrar0(CAL_LC, u32::from(cinco)));
        espera::pausa_ms(20);
        self.m.escribir(BBP_IBI_9, ibi);
        self.m.escribir(r::TX_ALC_CFG_0, tx);
        r?;
        self.calibrar0(CAL_RXDCOC, 1)
    }

    fn reiniciar_bbp(&mut self) {
        self.m.poner(BBP_CORE_4, 1);
        espera::pausa_us(1000);
        self.m.quitar(BBP_CORE_4, 1);
    }

    /// Mide la continua del detector de potencia.
    fn calibrar_continua_tssi(&mut self, cinco: bool) -> Result<(), Fallo> {
        if cinco {
            self.rf_cambiar(rf(0, 67), 0x0f, 0)?;
        }
        let mac = self.m.leer(r::MAC_SYS_CTRL);
        self.m.escribir(r::MAC_SYS_CTRL, r::MAC_SYS_CTRL_ENABLE_RX);
        self.m.escribir(r::RF_SETTING_0, 0x6000_2237);
        self.m.escribir(r::RF_BYPASS_0, u32::MAX);
        self.reiniciar_bbp();
        self.m.escribir(BBP_CORE_34, if cinco { 0x8_0055 } else { 0x8_0050 });
        self.m.escribir(BBP_TXBE_6, 1 << 31);
        let _ = hubo(&mut self.m, 200_000, BBP_CORE_34, 1 << 4, 0);
        self.c0.tssi_dc = (self.m.leer(BBP_CORE_35) & 0xff) as i16;
        self.m.escribir(r::RF_BYPASS_0, 0);
        self.m.escribir(BBP_TXBE_6, 0);
        self.reiniciar_bbp();
        self.m.escribir(r::MAC_SYS_CTRL, mac);
        if cinco {
            self.rf_cambiar(rf(0, 67), 0x0f, 0x04)?;
        }
        Ok(())
    }

    /// Compara la potencia medida de la última trama con la pedida y corrige.
    fn compensar_potencia(&mut self, canal: &Canal) -> Result<(), Fallo> {
        let cinco = canal.banda != Banda::G2;
        self.m.escribir(BBP_CORE_34, if cinco { 0x8_0055 } else { 0x8_0050 });
        if !hubo(&mut self.m, 200_000, BBP_CORE_34, 1 << 4, 0) {
            self.m.quitar(BBP_CORE_34, 1 << 4);
            return Ok(());
        }
        let mut medida = (self.m.leer(BBP_CORE_35) & 0xff) as i32;
        if cinco {
            medida += 128;
        }
        let mut dato = [0u8; 3];
        for (i, v) in dato.iter_mut().enumerate() {
            self.m.escribir(BBP_CORE_34, 0x8_0041 + i as u32);
            *v = self.m.leer(BBP_CORE_35) as u8;
        }
        // La potencia que se pidió para esa tasa, y su modo del amplificador.
        let base = (self.m.leer(r::TX_ALC_CFG_0) & 0x3f) as i8;
        let p = self.c0.potencias;
        let modo = dato[0] & 7;
        let (extra, registro, tasa) = match modo {
            0 => {
                let i = usize::from((dato[0] & 0x60) >> 5);
                (p[i], r::RF_PA_MODE_CFG0, i)
            }
            1 => {
                let i = match dato[0] >> 4 {
                    0xb => 0,
                    0xf => 1,
                    0xa => 2,
                    0xe => 3,
                    0x9 => 4,
                    0xd => 5,
                    0x8 => 6,
                    0xc => 7,
                    _ => return Ok(()),
                };
                (p[4 + i], r::RF_PA_MODE_CFG0, i + 4)
            }
            _ => {
                let i = usize::from(dato[1] & if modo == 4 { 0x0f } else { 0x7f });
                if i > 9 {
                    return Ok(());
                }
                let extra = if modo == 4 && i > 7 { p[28 + i - 8] } else { p[12 + i] };
                (extra, r::RF_PA_MODE_CFG1, i)
            }
        };
        let modo_pa = self.m.leer(registro) >> (tasa * 2) & 3;
        let mut objetivo = i32::from(base.wrapping_add(extra)) << 12;
        // La pendiente y el desplazamiento del detector, según el tramo.
        let palabra = if cinco {
            let mut i = 0;
            while i < 7 {
                let limite = (self.ee.palabra(0xd4 + i) & 0xff) as u8;
                if canal.numero() <= limite || limite == 0 {
                    break;
                }
                i += 1;
            }
            self.ee.palabra(0xf0 + i * 2)
        } else {
            self.ee.palabra(0x6e)
        };
        let pendiente = i32::from(palabra & 0xff);
        let mut desplazamiento = i32::from(palabra >> 8);
        if (cinco && (64..=127).contains(&desplazamiento)) || desplazamiento & 0x80 != 0 {
            desplazamiento -= 0x100;
        }
        match modo_pa {
            0 => {}
            1 => {
                if !cinco {
                    objetivo += 29491;
                }
            }
            _ => objetivo += 4424,
        }
        if modo == 0 {
            let v = self.m.leer(BBP_CORE_1);
            if self.es_7630() && !self.m.es_usb() {
                objetivo += if v & 1 << 5 != 0 { 18841 } else { 12288 };
            } else if v & 1 << 5 != 0 {
                objetivo += 6554;
            }
        }
        match self.m.leer(BBP_TXBE_4) & 3 {
            1 => objetivo -= 49152,
            2 => objetivo -= 98304,
            3 => objetivo += 49152,
            _ => {}
        }
        let mut db = lineal_a_db((medida - i32::from(self.c0.tssi_dc)).clamp(0, 0xffff) as u16).saturating_mul(pendiente);
        if cinco {
            db = db.saturating_add((desplazamiento - 50) << 10);
            objetivo = objetivo.saturating_sub(db);
            if medida > 254 && objetivo > 0 {
                objetivo = 0;
            }
        } else {
            db = db.saturating_add(desplazamiento << 9);
            objetivo = objetivo.saturating_sub(db);
            if (medida > 126 && objetivo > 0) || (medida - i32::from(self.c0.tssi_dc) < 1 && objetivo < 0) {
                objetivo = 0;
            }
        }
        let anterior = self.c0.tssi_objetivo;
        if (anterior ^ objetivo) < 0 && anterior.unsigned_abs() < 4096 && objetivo.unsigned_abs() < 4096 {
            if (objetivo < 0 && objetivo + anterior > 0) || (objetivo > 0 && objetivo + anterior <= 0) {
                objetivo = 0;
            } else {
                self.c0.tssi_objetivo = objetivo;
            }
        } else {
            self.c0.tssi_objetivo = objetivo;
        }
        objetivo = objetivo.saturating_add(if objetivo > 0 { 2048 } else { -2048 }) >> 12;
        let mut puesto = (self.m.leer(r::TX_ALC_CFG_1) & 0x3f) as i32;
        if puesto & 0x20 != 0 {
            puesto -= 0x40;
        }
        let v = puesto.saturating_add(objetivo).clamp(-32, 31);
        self.m.cambiar(r::TX_ALC_CFG_1, 0x3f, v as u32 & 0x3f);
        Ok(())
    }

    /// Sin detector de potencia: recalibra cuando cambia la temperatura.
    fn vigilar_temperatura(&mut self, canal: &Canal) -> Result<(), Fallo> {
        let guardados = [self.rf_leer(rf(7, 73))?, self.rf_leer(rf(0, 66))?, self.rf_leer(rf(0, 67))?];
        self.rf_escribir(rf(7, 73), 0x02)?;
        self.rf_escribir(rf(0, 66), 0x23)?;
        self.rf_escribir(rf(0, 67), 0x01)?;
        self.m.escribir(BBP_CORE_34, 0x0008_0055);
        let medida = if hubo(&mut self.m, 200_000, BBP_CORE_34, 1 << 4, 0) {
            Some(self.m.leer(BBP_CORE_35) as u8 as i8)
        } else {
            self.m.quitar(BBP_CORE_34, 1 << 4);
            None
        };
        if let Some(v) = medida {
            let grados = 35 * (i16::from(v) - i16::from(self.c0.ajuste_temperatura)) / 10 + 25;
            if (grados - self.c0.temperatura_vco).abs() > 20 {
                self.calibrar0(CAL_VCO, u32::from(canal.numero()))?;
                self.c0.temperatura_vco = grados;
            }
            if (grados - self.c0.temperatura).abs() > 30 {
                self.calibrar_canal(canal, false)?;
                self.c0.temperatura = grados;
            }
        }
        self.rf_escribir(rf(7, 73), guardados[0])?;
        self.rf_escribir(rf(0, 66), guardados[1])?;
        self.rf_escribir(rf(0, 67), guardados[2])
    }

    /// La ganancia de recepción según la señal y las falsas detecciones.
    fn ganancia0(&mut self, canal: &Canal, senal: i8) {
        let (alta, baja) = match canal.ancho {
            Ancho::M80 => (-62, -76),
            Ancho::M40 => (-65, -79),
            _ => (-68, -82),
        };
        let nivel = i8::from(senal > alta) + i8::from(senal > baja);
        let cambia = self.c0.nivel < 0 || (self.c0.nivel & 2) != (nivel & 2);
        self.c0.nivel = nivel;
        if !cambia {
            let tope = if nivel > 0 { 16 } else { 4 };
            let falsas = self.m.leer(r::RX_STAT_1) & 0xffff;
            if falsas > 800 && self.c0.ajuste_agc < tope {
                self.c0.ajuste_agc += 2;
            } else if (falsas < 10 && self.c0.ajuste_agc > 0) || (self.c0.ajuste_agc >= tope && falsas < 500) {
                self.c0.ajuste_agc -= 2;
            } else {
                return;
            }
        } else {
            self.c0.ajuste_agc = if nivel == 2 { 0 } else { 10 };
        }
        let resta = if nivel == 2 { 10 } else { 0 };
        let g = (i16::from(self.c0.ganancia_inicial) - resta - self.c0.ajuste_agc).clamp(0, 0x7f) as u32;
        self.m.cambiar(BBP_AGC_8, 0x7f00, g << 8);
        if cambia {
            let _ = self.m.leer(r::RX_STAT_1);
        }
    }

    /// Lo periódico del canal.
    pub fn mantener0(&mut self, canal: &Canal, senal: i8) -> Result<(), Fallo> {
        self.ganancia0(canal, senal);
        if self.es_7630() || self.solo_escuchar(canal) || self.oyendo(canal) {
            return Ok(());
        }
        let r = if self.ee.tssi() { self.compensar_potencia(canal) } else { self.vigilar_temperatura(canal) };
        r.map_err(|f| f.en(&format!("ajustar el canal {}", canal.numero())))
    }
}
