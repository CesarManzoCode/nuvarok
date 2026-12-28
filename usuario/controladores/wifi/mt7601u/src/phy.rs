//! La radio del MT7601U: canal, calibraciones, temperatura, potencia medida
//! (TSSI), ganancia de recepción y ajuste del cristal.

use controlador::familias::wifi::{Ancho, Banda, Canal};
use controlador::{Causa, Fallo};
use mediatek_wifi::registros::Bus;

use crate::chip::Chip;
use crate::eeprom::{a_s6, s6};
use crate::regs as r;
use crate::tablas;

// Calibraciones del MCU.
const CAL_R: u32 = 1;
const CAL_LOFT: u32 = 4;
const CAL_TXIQ: u32 = 5;
const CAL_ANCHO: u32 = 6;
const CAL_DPD: u32 = 7;
const CAL_RXIQ: u32 = 8;
const CAL_TXDCOC: u32 = 9;
/// La función del MCU que arma una lectura de potencia.
const FUNCION_TSSI: u32 = 5;
/// Cambio de temperatura (en 1/39 de grado) que pide recalibrar.
const SALTO_DPD: i32 = 450;
const PENDIENTE_TEMPERATURA: i32 = 39;

/// Valores del PLL de cada canal (registros 17 a 20 del banco 0).
const PLL: [[u8; 4]; 14] = [
    [0x99, 0x99, 0x09, 0x50],
    [0x46, 0x44, 0x0a, 0x50],
    [0xec, 0xee, 0x0a, 0x50],
    [0x99, 0x99, 0x0b, 0x50],
    [0x46, 0x44, 0x08, 0x51],
    [0xec, 0xee, 0x08, 0x51],
    [0x99, 0x99, 0x09, 0x51],
    [0x46, 0x44, 0x0a, 0x51],
    [0xec, 0xee, 0x0a, 0x51],
    [0x99, 0x99, 0x0b, 0x51],
    [0x46, 0x44, 0x08, 0x52],
    [0xec, 0xee, 0x08, 0x52],
    [0x99, 0x99, 0x09, 0x52],
    [0x33, 0x33, 0x0b, 0x52],
];

/// El estado de la radio entre calibraciones.
#[derive(Default)]
pub struct Fisica {
    temperatura_cruda: i8,
    temperatura: i32,
    temperatura_dpd: i32,
    /// 0 normal, 1 alta, 2 baja.
    modo: usize,
    cuarenta: bool,
    secundario_abajo: bool,
    /// El canal central puesto (1 a 14).
    pub numero: u8,
    pa: [u32; 2],
    pll_protegido: bool,
    /// El máximo del país en el canal puesto, en medios dBm.
    tope: i32,
    tssi_inicial: i8,
    tssi_inicial_hvga: i8,
    tssi_hvga_db: i32,
    tssi_pedido: bool,
    diferencia_previa: i32,
    agc_guardado: u8,
    pub cristal: u8,
    ajustando_cristal: bool,
}

/// 10·log10(x) en 1/64 de dB, con enteros.
fn decibelios(x: u32) -> i32 {
    let x = x.max(1);
    let entero = 31 - x.leading_zeros();
    // La mantisa en [1, 2) con 15 bits de fracción; su log2 sale bit a bit.
    let mut m = (u64::from(x) << 15) >> entero;
    let mut log = entero << 15;
    for bit in (0..15).rev() {
        m = (m * m) >> 15;
        if m >= 2 << 15 {
            m >>= 1;
            log |= 1 << bit;
        }
    }
    // 10·log10(2)·64 = 192,66.
    ((i64::from(log) * 19_266 / 100) >> 15) as i32
}

impl Chip {
    fn temperatura_por_r47(&mut self, r47: u8, cual: u8) -> Result<u8, Fallo> {
        self.m.bbp_escribir(47, r47 & !7 | cual)?;
        controlador::espera::pausa_us(600);
        self.m.bbp_leer(49)
    }

    /// Espera a que el BBP baje su bit de medida en curso (no siempre lo hace).
    fn esperar_medida(&mut self) -> Result<u8, Fallo> {
        let mut v = self.m.bbp_leer(47)?;
        for _ in 0..100 {
            if v & 0x10 == 0 {
                break;
            }
            v = self.m.bbp_leer(47)?;
        }
        Ok(v)
    }

    fn temperatura_de_arranque(&mut self) -> Result<i8, Fallo> {
        let ajuste = self.m.leer(r::RF_SETTING_0);
        let desvio = self.m.leer(r::RF_BYPASS_0);
        self.m.escribir(r::RF_BYPASS_0, 0);
        self.m.escribir(r::RF_SETTING_0, 0x10);
        self.m.escribir(r::RF_BYPASS_0, 0x10);
        self.m.bbp_cambiar(47, 0, 0x10)?;
        self.m.bbp_escribir(22, 0x40)?;
        let v = self.esperar_medida()?;
        let t = self.temperatura_por_r47(v, 4)?;
        self.m.bbp_escribir(22, 0)?;
        let v = self.m.bbp_leer(21)?;
        self.m.bbp_escribir(21, v | 2)?;
        self.m.bbp_escribir(21, v & !2)?;
        self.m.escribir(r::RF_BYPASS_0, 0);
        self.m.escribir(r::RF_SETTING_0, ajuste);
        self.m.escribir(r::RF_BYPASS_0, desvio);
        Ok(t as i8)
    }

    fn calibrar_vco(&mut self) -> Result<(), Fallo> {
        self.m.rf_escribir(0, 4, 0x0a)?;
        self.m.rf_escribir(0, 5, 0x20)?;
        self.m.rf_cambiar(0, 4, 0, 0x80)?;
        controlador::espera::pausa_us(2000);
        Ok(())
    }

    /// El filtro del ancho de banda, para enviar y para recibir.
    fn filtro_de_ancho(&mut self, calibrar: bool) -> Result<(), Fallo> {
        let mut v = 0;
        if !calibrar {
            v |= 0x1_0000;
        }
        if self.f.cuarenta {
            v |= 0x100;
        }
        self.m.calibrar(CAL_ANCHO, v | 1)?;
        self.m.calibrar(CAL_ANCHO, v)
    }

    /// Cancela la continua de recepción.
    fn calibrar_continua_rx(&mut self) -> Result<(), Fallo> {
        let mac = self.m.leer(r::MAC_SYS_CTRL);
        self.m.escribir(r::MAC_SYS_CTRL, r::MAC_SYS_CTRL_ENABLE_RX);
        let hecho = self.m.bbp_tabla(&[(158, 0x8d), (159, 0xfc), (158, 0x8c), (159, 0x4c)]).and_then(|()| {
            for _ in 0..20 {
                controlador::espera::pausa_us(400);
                self.m.bbp_escribir(158, 0x8c)?;
                if self.m.bbp_leer(159)? == 0x0c {
                    return Ok(());
                }
            }
            Err(Fallo::nuevo(Causa::PlazoVencido, "la calibración de continua en recepción no terminó"))
        });
        self.m.escribir(r::MAC_SYS_CTRL, 0);
        let salida = self.m.bbp_tabla(&[(158, 0x8d), (159, 0xe0)]);
        self.m.escribir(r::MAC_SYS_CTRL, mac);
        if let Err(f) = hecho {
            // Sin ella se recibe peor, pero se recibe.
            self.diario.avisar(alloc::format!("{}", f));
        }
        salida
    }

    /// Mide el cero del medidor de potencia con dos ganancias.
    fn cero_de_tssi(&mut self) -> Result<(), Fallo> {
        self.m.escribir(r::RF_SETTING_0, 0x30);
        self.m.escribir(r::RF_BYPASS_0, 0x000c_0030);
        self.m.escribir(r::MAC_SYS_CTRL, 0);
        self.m.bbp_tabla(&[(58, 0), (241, 2), (23, 8)])?;
        let r47 = self.m.bbp_leer(47)?;
        let vga = self.m.rf_leer(5, 3)?;
        self.m.rf_escribir(5, 3, 8)?;
        let mezclador = self.m.rf_leer(4, 39)?;
        self.m.rf_escribir(4, 39, 0)?;
        let mut medidas = [0i8; 4];
        for (i, medida) in medidas.iter_mut().enumerate() {
            let impar = i & 1 != 0;
            self.m.rf_escribir(4, 39, if impar { mezclador } else { 0 })?;
            self.m.bbp_escribir(23, if i < 2 { 0x08 } else { 0x02 })?;
            self.m.rf_escribir(5, 3, if i < 2 { 0x08 } else { 0x11 })?;
            self.m.bbp_tabla(&[(22, 0), (244, 0), (21, 1)])?;
            self.m.bbp_escribir(21, 0)?;
            self.m.bbp_escribir(47, 0x50)?;
            if impar {
                self.m.bbp_escribir(244, 0x31)?;
            } else {
                self.m.bbp_escribir(22, 0x40)?;
            }
            for _ in 0..20 {
                if self.m.bbp_leer(47)? & 0x10 == 0 {
                    break;
                }
            }
            self.m.bbp_escribir(47, 0x40)?;
            *medida = self.m.bbp_leer(49)? as i8;
        }
        let db = decibelios((i32::from(medidas[1]) - i32::from(medidas[0])).max(1) as u32);
        let db_hvga = decibelios(((i32::from(medidas[3]) - i32::from(medidas[2])) * 4).max(1) as u32);
        self.f.tssi_inicial = medidas[0];
        self.f.tssi_inicial_hvga = medidas[2];
        self.f.tssi_hvga_db = db_hvga - db;

        self.m.bbp_tabla(&[(22, 0), (244, 0), (21, 1)])?;
        self.m.bbp_escribir(21, 0)?;
        self.m.escribir(r::RF_BYPASS_0, 0);
        self.m.escribir(r::RF_SETTING_0, 0);
        self.m.rf_escribir(5, 3, vga)?;
        self.m.rf_escribir(4, 39, mezclador)?;
        self.m.bbp_escribir(47, r47)?;
        if self.ee.tssi {
            let inicial = -((db * i32::from(self.ee.tssi_pendiente) + i32::from(self.ee.tssi_grupos[1] as u8)) / 4096) + 10;
            self.m.cambiar(r::TX_ALC_CFG_1, 0x3f, a_s6(inicial));
        }
        Ok(())
    }

    fn tabla_de_temperatura(&mut self, modo: usize) -> Result<(), Fallo> {
        if self.f.modo == modo {
            return Ok(());
        }
        self.f.modo = modo;
        let ancho = usize::from(self.f.cuarenta);
        self.m.bbp_tabla(tablas::BBP_TEMPERATURA[modo][2])?;
        self.m.bbp_tabla(tablas::BBP_TEMPERATURA[modo][ancho])
    }

    /// Lo que pide la temperatura actual: recalibrar, proteger el PLL y cambiar
    /// los registros del BBP.
    fn compensar_temperatura(&mut self) -> Result<(), Fallo> {
        let t = (i32::from(self.f.temperatura_cruda) - i32::from(self.ee.temperatura)) * PENDIENTE_TEMPERATURA;
        self.f.temperatura = t;
        if (t - self.f.temperatura_dpd).abs() > SALTO_DPD {
            self.f.temperatura_dpd = t;
            self.m.calibrar(CAL_DPD, t as u32)?;
            self.calibrar_vco()?;
        }
        // Por debajo de unos 20 °C y por encima de unos 30 °C.
        if t < -50 && !self.f.pll_protegido {
            self.f.pll_protegido = true;
            self.m.rf_escribir(4, 4, 6)?;
            self.m.rf_cambiar(4, 10, 0x30, 0)?;
        } else if t > 50 && self.f.pll_protegido {
            self.f.pll_protegido = false;
            self.m.rf_escribir(4, 4, 0)?;
            self.m.rf_cambiar(4, 10, 0x30, 0x10)?;
        }
        let modo = if t > 350 {
            1
        } else if t > -250 {
            0
        } else {
            2
        };
        self.tabla_de_temperatura(modo)
    }

    /// El ancho de banda, con el MAC quieto mientras cambia.
    fn poner_ancho(&mut self, cuarenta: bool) -> Result<(), Fallo> {
        let bits = if cuarenta { 0x10 } else { 0 };
        if cuarenta == self.f.cuarenta {
            return self.m.bbp_cambiar(4, 0x18, bits).map(|_| ());
        }
        self.f.cuarenta = cuarenta;
        let antes = self.m.leer(r::MAC_SYS_CTRL);
        self.m.escribir(r::MAC_SYS_CTRL, antes & !(r::MAC_SYS_CTRL_ENABLE_TX | r::MAC_SYS_CTRL_ENABLE_RX));
        let _ = mediatek_wifi::registros::hubo(&mut self.m, 500_000, r::MAC_STATUS, r::MAC_STATUS_TX | r::MAC_STATUS_RX, 0);
        self.m.bbp_cambiar(4, 0x18, bits)?;
        self.m.escribir(r::MAC_SYS_CTRL, antes);
        let modo = self.f.modo;
        self.m.bbp_tabla(tablas::BBP_TEMPERATURA[modo][usize::from(cuarenta)])
    }

    fn agc_de_partida(&self) -> u8 {
        (i16::from(self.ee.ganancia_lna) * 2 - 16 + 0x34).clamp(0, 0xff) as u8
    }

    pub fn guardar_agc(&mut self) -> Result<(), Fallo> {
        self.f.agc_guardado = self.m.bbp_leer(66)?;
        Ok(())
    }

    pub fn reponer_agc(&mut self) -> Result<(), Fallo> {
        let v = self.f.agc_guardado;
        self.m.bbp_escribir(66, v)
    }

    /// Cambia al canal. `buscando`: la ganancia vuelve a la de partida.
    pub fn poner_canal(&mut self, canal: &Canal, buscando: bool) -> Result<(), Fallo> {
        let numero = canal.numero();
        if canal.banda != Banda::G2 || !(1..=14).contains(&numero) {
            return Err(Fallo::no_soportado("un canal fuera de 2,4 GHz en el MT7601U"));
        }
        let cuarenta = canal.ancho == Ancho::M40;
        let abajo = cuarenta && !canal.secundario_arriba();
        let mut centro = numero;
        if cuarenta {
            centro = if abajo { numero.saturating_sub(2) } else { numero + 2 };
            if !(1..=14).contains(&centro) {
                return Err(Fallo::nuevo(Causa::Argumento, "un canal de 40 MHz que se sale de la banda"));
            }
        }
        if cuarenta != self.f.cuarenta || abajo != self.f.secundario_abajo {
            self.poner_ancho(cuarenta)?;
            self.m.bbp_cambiar(3, 0x20, if abajo { 0x20 } else { 0 })?;
            self.m.cambiar(r::TX_BAND_CFG, 1, u32::from(abajo));
            self.f.secundario_abajo = abajo;
        }
        let i = usize::from(centro - 1);
        for (k, v) in PLL[i].into_iter().enumerate() {
            self.m.rf_escribir(0, 17 + k as u8, v)?;
        }
        let potencia = self.limitar_potencia(canal, self.ee.potencia_canal[i]);
        self.f.tope = i32::from(self.limitar_potencia(canal, 63));
        // Lo que una tasa puede sumar sobre la potencia del canal sin pasar del país.
        let sobra = (self.f.tope - i32::from(potencia)).clamp(0, 31);
        self.m.cambiar(r::TX_ALC_CFG_0, 0x3f3f, u32::from(potencia));
        let ganancia = (0x37 - i16::from(self.ee.ganancia_lna)) as u8;
        self.m.bbp_tabla(&[(62, ganancia), (63, ganancia), (64, ganancia)])?;
        self.calibrar_vco()?;
        self.poner_ancho(cuarenta)?;
        self.filtro_de_ancho(false)?;

        // El canal 14 solo admite 802.11b con un espectro más angosto.
        let mut cck = [self.ee.potencias[0].bw20, self.ee.potencias[1].bw20];
        if numero != 14 || cuarenta {
            self.m.bbp_cambiar(4, 0x20, 0)?;
            self.m.bbp_escribir(178, 0xff)?;
        } else {
            self.m.bbp_escribir(4, 0x60)?;
            self.m.bbp_escribir(178, 0)?;
            cck = [cck[0].saturating_sub(2), cck[1].saturating_sub(2)];
        }
        let p = |v: i8| a_s6(i32::from(v).min(sobra));
        let ofdm = [self.ee.potencias[2].bw20, self.ee.potencias[3].bw20];
        self.m.escribir(r::TX_PWR_CFG_0, p(cck[0]) | p(cck[1]) << 8 | p(ofdm[0]) << 16 | p(ofdm[1]) << 24);
        self.acotar_tasas(sobra);
        if buscando {
            let v = self.agc_de_partida();
            self.m.bbp_escribir(66, v)?;
        }
        self.f.numero = centro;
        Ok(())
    }

    /// Calibraciones y tablas de la radio tras cargar el firmware.
    pub fn iniciar_radio(&mut self) -> Result<(), Fallo> {
        self.f = Fisica { cristal: self.ee.cristal, diferencia_previa: 100, ..Fisica::default() };
        self.f.pa = [self.m.leer(r::RF_PA_MODE_CFG0), self.m.leer(r::RF_PA_MODE_CFG1)];
        self.m.rf_escribir(0, 12, self.ee.cristal)?;
        for (banco, n, v) in tablas::RF {
            self.m.rf_escribir(banco, n, v)?;
        }
        self.f.temperatura_cruda = self.temperatura_de_arranque()?;
        self.f.temperatura = (i32::from(self.f.temperatura_cruda) - i32::from(self.ee.temperatura)) * PENDIENTE_TEMPERATURA;
        self.f.temperatura_dpd = self.f.temperatura;
        let mac = self.m.leer(r::MAC_SYS_CTRL);
        self.m.calibrar(CAL_R, 0)?;
        self.m.rf_cambiar(0, 4, 0, 0x80)?;
        controlador::espera::pausa_us(2000);
        self.m.calibrar(CAL_TXDCOC, 0)?;
        self.calibrar_continua_rx()?;
        self.filtro_de_ancho(true)?;
        self.m.calibrar(CAL_LOFT, 0)?;
        self.m.calibrar(CAL_TXIQ, 0)?;
        self.m.calibrar(CAL_RXIQ, 0)?;
        self.m.calibrar(CAL_DPD, self.f.temperatura_dpd as u32)?;
        self.calibrar_continua_rx()?;
        self.cero_de_tssi()?;
        self.m.escribir(r::MAC_SYS_CTRL, mac);
        self.compensar_temperatura()
    }

    pub fn recalibrar_al_asociar(&mut self) -> Result<(), Fallo> {
        let t = self.f.temperatura;
        self.m.calibrar(CAL_DPD, t as u32)?;
        self.calibrar_continua_rx()
    }

    /// Los registros de potencia de las tasas HT, con cada tasa acotada.
    fn acotar_tasas(&mut self, sobra: i32) {
        let acotar = |v: u32| (0..4).fold(0u32, |a, k| a | a_s6(i32::from(s6(v >> (8 * k))).min(sobra)) << (8 * k));
        let mut puestas = [0u32; 5];
        for (i, v) in self.ee.registros.iter().enumerate().skip(1) {
            if let (Some(v), Some(x)) = (v, puestas.get_mut(i)) {
                *x = acotar(*v);
                self.m.escribir(r::TX_PWR_CFG_0 + i as u32 * 4, *x);
            }
        }
        // HT con un flujo, repetidas donde el MAC las busca.
        self.m.escribir(r::TX_PWR_CFG_7, (puestas[1] & 0xff00) >> 8 | (puestas[2] & 0xff00) << 8);
        self.m.escribir(r::TX_PWR_CFG_9, (puestas[4] & 0xff00) >> 8);
    }

    /// Lee la potencia medida y corrige el ajuste.
    fn corregir_potencia(&mut self) -> Result<(), Fallo> {
        let i = usize::from(self.f.numero.clamp(1, 14) - 1);
        let hvga = self.ee.potencia_canal[i] <= 20;
        if !self.f.tssi_pedido {
            self.m.funcion(FUNCION_TSSI, u32::from(hvga))?;
            self.f.tssi_pedido = true;
            return Ok(());
        }
        if self.m.bbp_leer(47)? & 0x10 != 0 {
            return Ok(());
        }
        // Lo que se pidió del último paquete enviado.
        let r47 = self.m.bbp_leer(47)?;
        let medida = self.temperatura_por_r47(r47, 0)? as i8;
        self.f.temperatura_cruda = self.temperatura_por_r47(r47, 4)? as i8;
        let paquete = self.temperatura_por_r47(r47, 1)?;
        let modo = paquete & 3;
        let (tasa, base) = match modo {
            0 => (usize::from(paquete >> 4 & 3), 0),
            1 => (usize::from([6u8, 4, 2, 0, 7, 5, 3, 1][usize::from(paquete >> 4 & 7)]), 2),
            _ => (usize::from(self.temperatura_por_r47(r47, 2)? & 0x7f), 6),
        };
        let grupos = [2usize, 4, 4][usize::from(modo.min(2))];
        let potencia = self.ee.potencias.get(base + (tasa / 2).min(grupos - 1)).copied().unwrap_or_default();
        let mut objetivo = i32::from(self.ee.potencia_canal[i]);
        objetivo += i32::from(if self.f.cuarenta { potencia.bw40 } else { potencia.bw20 });
        objetivo = objetivo.min(self.f.tope) << 12;
        // El modo del amplificador de esa tasa.
        let (registro, k) = match modo {
            0 => (self.f.pa[0], tasa),
            1 => (self.f.pa[0], tasa + 4),
            _ => (self.f.pa[1], tasa),
        };
        objetivo += [0, 8847, -5734, -5734][(registro >> ((k * 2) & 31) & 3) as usize];
        if modo == 0 {
            let ancho_14 = self.m.bbp_leer(4)? & 0x20 != 0;
            let filtrado = self.m.bbp_leer(178)? != 0;
            objetivo += match (ancho_14, filtrado) {
                (true, true) => 18022,
                (true, false) => 9830,
                (false, true) => 819,
                (false, false) => 24576,
            };
        }
        objetivo += [0, -49152, -98304, 49152][usize::from(self.m.bbp_leer(1)? & 3)];
        objetivo += self.ee.tssi_desvio;

        let cero = if hvga { self.f.tssi_inicial_hvga } else { self.f.tssi_inicial };
        let neta = i32::from(medida) - i32::from(cero);
        let mut db = decibelios(neta.max(1) as u32);
        if hvga {
            db -= self.f.tssi_hvga_db;
        }
        let canal = self.f.numero;
        let grupo = self.ee.tssi_grupos[if canal < 5 {
            0
        } else if canal < 9 {
            1
        } else {
            2
        }];
        let actual = db * i32::from(self.ee.tssi_pendiente) + (i32::from(grupo) << 9);
        let mut diferencia = objetivo - actual;
        // Saturaciones del medidor.
        if (medida > 126 && diferencia > 0) || (neta < 1 && diferencia < 0) {
            diferencia = 0;
        }
        // Que no oscile alrededor del objetivo.
        let previa = self.f.diferencia_previa;
        if (previa ^ diferencia) < 0 && diferencia.abs() < 4096 && (diferencia.abs() > previa.abs() || (diferencia > 0 && diferencia == -previa)) {
            diferencia = 0;
        } else {
            self.f.diferencia_previa = diferencia;
        }
        diferencia += if diferencia > 0 { 2048 } else { -2048 };
        diferencia /= 4096;
        let v = self.m.leer(r::TX_ALC_CFG_1);
        let nuevo = diferencia + i32::from(s6(v & 0x3f));
        self.m.escribir(r::TX_ALC_CFG_1, v & !0x3f | a_s6(nuevo));
        self.m.funcion(FUNCION_TSSI, u32::from(hvga))
    }

    /// Sube o baja la ganancia de entrada según la señal de la red (0: sin dato).
    fn ajustar_ganancia(&mut self, senal: i8) -> Result<(), Fallo> {
        if senal == 0 {
            return Ok(());
        }
        let mut v = self.agc_de_partida();
        if senal <= -70 {
            v = v.saturating_sub(0x20);
        } else if senal <= -60 {
            v = v.saturating_sub(0x10);
        }
        if v != self.m.bbp_leer(66)? {
            self.m.bbp_escribir(66, v)?;
        }
        Ok(())
    }

    /// Lo periódico, cada pocos segundos.
    pub fn mantener(&mut self, senal: i8) -> Result<(), Fallo> {
        self.ajustar_ganancia(senal)?;
        if self.ee.tssi {
            self.corregir_potencia()?;
        } else {
            let v = self.m.bbp_cambiar(47, 0x7f, 0x10)?;
            let v = self.esperar_medida().unwrap_or(v);
            self.f.temperatura_cruda = self.temperatura_por_r47(v, 4)? as i8;
        }
        self.compensar_temperatura()
    }

    /// Acerca el cristal a la frecuencia del punto de acceso, según el desvío de
    /// su última baliza. Devuelve si conviene volver a mirar pronto.
    pub fn ajustar_cristal(&mut self, desvio: i8, modo: u8) -> Result<bool, Fallo> {
        let (entra, sale): (i16, i16) = match modo {
            0 => (19, 5),
            1 => (102, 32),
            _ => (82, 20),
        };
        let d = i16::from(desvio);
        if d.abs() >= entra {
            self.f.ajustando_cristal = true;
        } else if d.abs() <= sale {
            self.f.ajustando_cristal = false;
        }
        if !self.f.ajustando_cristal {
            return Ok(false);
        }
        if d > sale && self.f.cristal > 0 {
            self.f.cristal -= 1;
        } else if d < -sale && self.f.cristal < 0xbf {
            self.f.cristal += 1;
        } else {
            self.f.ajustando_cristal = false;
            return Ok(false);
        }
        let v = self.f.cristal;
        self.m.rf_escribir(0, 12, v)?;
        self.calibrar_vco()?;
        Ok(true)
    }
}
