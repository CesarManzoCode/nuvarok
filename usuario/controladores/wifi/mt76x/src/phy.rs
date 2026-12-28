//! El canal del MT76x2: banda, ancho, orden de cambio al MCU, calibraciones,
//! potencia de transmisión y ganancia de recepción.

use controlador::Fallo;
use controlador::familias::wifi::{Ancho, Banda, Canal};
use mediatek_wifi::bytes::Escritor;

use crate::chip::Chip;
use crate::eeprom::{LeerEeprom, Tasas};
use crate::medio::Medio;
use crate::regs as r;

// Órdenes del MCU.
const ORDEN_CARGAR_CR: u8 = 2;
const ORDEN_GANANCIA: u8 = 3;
const ORDEN_CANAL: u8 = 30;
const ORDEN_CALIBRAR: u8 = 31;

// Calibraciones.
const CAL_R: u32 = 1;
const CAL_TEMPERATURA: u32 = 2;
const CAL_RXDCOC: u32 = 3;
const CAL_RC: u32 = 4;
const CAL_LC: u32 = 6;
const CAL_TX_LOFT: u32 = 7;
const CAL_TXIQ: u32 = 8;
const CAL_TSSI: u32 = 9;
const CAL_TSSI_COMP: u32 = 10;
const CAL_DPD: u32 = 11;
const CAL_RXIQC_FI: u32 = 12;
const CAL_TX_SHAPING: u32 = 15;

// Bancos del BBP.
const CORE: u32 = 0x2000;
const AGC: u32 = 0x2300;
const TXO: u32 = 0x2600;
const TXBE: u32 = 0x2700;
const RXO: u32 = 0x2900;

pub const fn bbp(banco: u32, n: u32) -> u32 {
    banco + n * 4
}

/// El estado de las calibraciones del canal puesto.
#[derive(Default)]
pub struct Calibracion {
    pub inicial: bool,
    pub tssi: bool,
    pub tssi_pendiente: bool,
    pub dpd: bool,
    pub ganancia_inicial: [u8; 2],
    pub ganancia: [u8; 2],
    pub ajuste: i16,
    /// -1 sin medir; 0, 1 o 2 según la señal.
    pub banda_baja: i8,
}

impl<M: Medio + LeerEeprom> Chip<M> {
    fn calibrar(&mut self, cual: u32, parametro: u32) -> Result<(), Fallo> {
        let mut e = Escritor::nuevo();
        e.le32(cual).le32(parametro);
        let e = e.fin();
        // En PCIe el MCU avisa que terminó en un registro.
        let pcie = !self.m.es_usb();
        if pcie {
            self.m.quitar(r::MCU_COM_REG0, 1 << 31);
        }
        self.m.orden(ORDEN_CALIBRAR, &e, true)?;
        if pcie {
            mediatek_wifi::registros::esperar(&mut self.m, "que termine una calibración", 100_000, r::MCU_COM_REG0, 1 << 31, 1 << 31)?;
        }
        Ok(())
    }

    /// Carga en el MCU los registros de RF y BBP de la placa.
    pub fn cargar_cr(&mut self) -> Result<(), Fallo> {
        let mut e = Escritor::nuevo();
        // Modo «registros de RF y BBP».
        e.u8(2).u8(0).u8(0).u8(0).le32(self.ee.configuracion_cr());
        self.m.orden(ORDEN_CARGAR_CR, &e.fin(), true)
    }

    fn orden_de_canal(&mut self, canal: u8, ancho: u8, indice: u8, buscando: bool) -> Result<(), Fallo> {
        // Primero sin la posición del secundario y después con ella.
        for extension in [0, 0xe0 + indice] {
            let mut e = Escritor::nuevo();
            e.u8(canal).u8(u8::from(buscando)).u8(ancho).u8(0).le16(0x0202).u8(extension).u8(0);
            self.m.orden(ORDEN_CANAL, &e.fin(), true)?;
            controlador::espera::pausa_us(5000);
        }
        Ok(())
    }

    fn potencia_registros(&mut self, cinco: bool) {
        let pa = self.ee.pa_externo(cinco);
        let m = &mut self.m;
        let modo: [u32; 2];
        if !cinco {
            modo = [0x0100_55ff, 0x0055_0055];
            m.escribir(r::TX_ALC_CFG_2, 0x3516_0a00);
            m.escribir(r::TX_ALC_CFG_3, 0x3516_0a06);
            m.escribir(r::RF_PA_MODE_ADJ0, if pa { 0x0000_ec00 } else { 0xf400_0200 });
            m.escribir(r::RF_PA_MODE_ADJ1, if pa { 0x0000_ec00 } else { 0xfa00_0200 });
        } else {
            modo = [0x0000_ffff, 0x00ff_00ff];
            m.escribir(r::TX_ALC_CFG_2, if pa { 0x2f0f_0400 } else { 0x1b0f_0400 });
            m.escribir(r::TX_ALC_CFG_3, if pa { 0x2f0f_0476 } else { 0x1b0f_0476 });
            let ajuste = if pa { 0x0400_0000 } else { 0 };
            m.escribir(r::RF_PA_MODE_ADJ0, ajuste);
            m.escribir(r::RF_PA_MODE_ADJ1, ajuste);
        }
        m.escribir(r::BB_PA_MODE_CFG0, modo[0]);
        m.escribir(r::BB_PA_MODE_CFG1, modo[1]);
        m.escribir(r::RF_PA_MODE_CFG0, modo[0]);
        m.escribir(r::RF_PA_MODE_CFG1, modo[1]);
        let (g0, g1, c4) = match (pa, cinco) {
            (true, false) => (0x3c3c_023c, 0x3c3c_023c, 0x0000_1818),
            (true, true) => (0x363c_023c, 0x363c_023c, 0x0000_1818),
            (false, false) => (0x0f3c_3c3c, 0x0f3c_3c3c, 0x0000_0606),
            (false, true) => (0x383c_023c, 0x2428_2e28, 0),
        };
        m.escribir(r::TX0_RF_GAIN_CORR, g0);
        m.escribir(r::TX1_RF_GAIN_CORR, g1);
        m.escribir(r::TX_ALC_CFG_4, c4);
    }

    fn retardos(&mut self, cinco: bool, ancho: bool) {
        let pa = self.ee.pa_externo(cinco);
        let (c0, c1) = match (pa, ancho) {
            (true, true) => (0x000b_0c01, 0x0001_1414),
            (true, false) => (0x0010_1101, 0x0001_1414),
            (false, true) => (0x000b_0b01, 0x0002_1414),
            (false, false) => (0x0010_1001, 0x0002_1414),
        };
        self.m.escribir(r::TX_SW_CFG0, c0);
        self.m.escribir(r::TX_SW_CFG1, c1);
        self.m.cambiar(r::XIFS_TIME_CFG, 0xff00, 15 << 8);
    }

    /// Reparte la potencia de cada tasa sin pasar del límite (en medios dBm).
    pub fn poner_potencia(&mut self, canal: &Canal) {
        if self.cero {
            return self.poner_potencia0(canal);
        }
        let cinco = canal.banda != Banda::G2;
        let numero = canal.numero();
        let p = self.ee.potencias(cinco, numero);
        let delta = match canal.ancho {
            Ancho::M40 => p.delta_40,
            Ancho::M80 => p.delta_80,
            _ => 0,
        };
        let limite = self.limite(canal);
        let mut t: Tasas = self.ee.tasas(cinco);
        for v in &mut t {
            *v = (i16::from(*v) + i16::from(p.objetivo) + i16::from(delta)).clamp(-64, i16::from(limite)) as i8;
        }
        self.potencia_actual = t.iter().copied().max().unwrap_or(0);
        let minimo = t.iter().copied().filter(|v| *v != 0).min().unwrap_or(0);
        let mut base = i16::from(minimo);
        let delta = base - i16::from(p.objetivo);
        let mut c0 = i16::from(p.cadena[0].objetivo) + i16::from(p.cadena[0].delta) + delta;
        let mut c1 = i16::from(p.cadena[1].objetivo) + i16::from(p.cadena[1].delta) + delta;
        let ganancia = c0.min(c1);
        if ganancia < 0 {
            base -= ganancia;
            c0 -= ganancia;
            c1 -= ganancia;
        } else if ganancia > 0x2f {
            base -= ganancia - 0x2f;
            c0 = 0x2f;
            c1 = 0x2f;
        }
        let c = |i: usize| (i16::from(t[i]) - base) as u32 & 0x3f;
        let todas: [u32; 30] = core::array::from_fn(c);
        self.m.cambiar(r::TX_ALC_CFG_0, 0x3f3f, (c0.clamp(0, 0x3f) as u32) | (c1.clamp(0, 0x3f) as u32) << 8);
        self.repartir_potencias(&todas);
    }

    /// Los registros de potencia por tasa. Posiciones: CCK 0..4, OFDM 4..12,
    /// HT 12..28, VHT 28..30.
    pub fn repartir_potencias(&mut self, t: &[u32; 30]) {
        let juntar = |a: u32, b: u32, x: u32, y: u32| a | b << 8 | x << 16 | y << 24;
        let c = |i: usize| t[i];
        let m = &mut self.m;
        m.escribir(r::TX_PWR_CFG_0, juntar(c(0), c(2), c(4), c(6)));
        m.escribir(r::TX_PWR_CFG_1, juntar(c(8), c(10), c(12), c(14)));
        m.escribir(r::TX_PWR_CFG_2, juntar(c(16), c(18), c(20), c(22)));
        m.escribir(r::TX_PWR_CFG_3, juntar(c(24), c(26), c(12), c(14)));
        m.escribir(r::TX_PWR_CFG_4, juntar(c(16), c(18), 0, 0));
        m.escribir(r::TX_PWR_CFG_7, juntar(c(11), c(28), c(19), c(29)));
        m.escribir(r::TX_PWR_CFG_8, juntar(c(26), 0, c(28), c(29)));
        m.escribir(r::TX_PWR_CFG_9, juntar(c(19), 0, c(28), c(29)));
    }

    fn ajustar_ganancia_alta(&mut self) {
        for (i, ajuste) in self.rx.ganancia_alta.into_iter().enumerate() {
            let registro = bbp(AGC, 4 + i as u32);
            let v = self.m.leer(registro);
            let g = ((v >> 16 & 0x3f) as i8).wrapping_sub(ajuste / 2);
            self.m.escribir(registro, v & !0x3f_0000 | (g as u32 & 0x3f) << 16);
            let registro = bbp(AGC, 8 + i as u32);
            let v = self.m.leer(registro);
            let g = ((v >> 8 & 0x7f) as i8).wrapping_add(ajuste);
            self.m.escribir(registro, v & !0x7f00 | (g as u32 & 0x7f) << 8);
        }
    }

    /// Cambia al canal y lo calibra. `buscando`: sin las calibraciones largas.
    pub fn poner_canal(&mut self, canal: &Canal, buscando: bool) -> Result<(), Fallo> {
        if self.cero {
            return self.poner_canal0(canal, buscando);
        }
        let cinco = canal.banda != Banda::G2;
        let mut numero = canal.numero();
        // Posición del canal primario de 20 MHz dentro del ancho.
        let (ancho, indice, grupo): (u8, u8, u8) = match canal.ancho {
            Ancho::M40 => {
                let arriba = canal.secundario_arriba();
                numero = if arriba { numero + 2 } else { numero.saturating_sub(2) };
                if arriba { (1, 1, 0) } else { (1, 3, 1) }
            }
            Ancho::M80 => {
                let g = ((i32::from(canal.primario) - i32::from(canal.centro) + 30) / 20).clamp(0, 3) as u8;
                numero = (numero + 6).saturating_sub(g * 4);
                (2, g, g)
            }
            _ => (0, 0, 0),
        };
        let primario = canal.numero();
        self.rx = self.ee.recepcion(cinco, primario);
        self.potencia_registros(cinco);
        self.retardos(cinco, ancho != 0);
        self.poner_potencia(canal);

        // Banda y ancho.
        self.m.quitar(r::TX_BAND_CFG, r::TX_BAND_CFG_2G | r::TX_BAND_CFG_5G);
        self.m.poner(r::TX_BAND_CFG, if cinco { r::TX_BAND_CFG_5G } else { r::TX_BAND_CFG_2G });
        self.m.cambiar(r::TX_BAND_CFG, 1, u32::from(grupo & 1));
        let (nucleo, agc): (u32, u32) = match ancho {
            2 => (3, 7),
            1 => (2, 3),
            _ => (0, 1),
        };
        self.m.cambiar(bbp(CORE, 1), 0x18, nucleo << 3);
        self.m.cambiar(bbp(AGC, 0), 0x7000 | 0x300, agc << 12 | u32::from(grupo) << 8);
        self.m.cambiar(bbp(TXBE, 0), 0x3, u32::from(grupo));
        // Qué subcanal mira cada detector de portadora, y cuál decide.
        let (c0, c1, c2, c3) = [(0u32, 1u32, 2u32, 3u32), (1, 0, 2, 3), (2, 3, 1, 0), (3, 2, 1, 0)][usize::from(grupo & 3)];
        self.m.cambiar(r::EXT_CCA_CFG, 0xfff, c0 | c1 << 2 | c2 << 4 | c3 << 6 | 1 << (8 + u32::from(grupo & 3)));

        self.orden_de_canal(numero, ancho, indice, buscando).map_err(|f| f.en("cambiar de canal"))?;
        let mut e = Escritor::nuevo();
        e.le32(u32::from(numero) | 1 << 31).le32(self.rx.para_mcu);
        self.m.orden(ORDEN_GANANCIA, &e.fin(), true)?;
        if self.rev >= 0x22 {
            // Recibir LDPC.
            self.m.poner(bbp(RXO, 13), 1 << 10);
        }
        if !self.cal.inicial && self.ee.calibrar_bt() {
            self.calibrar(CAL_R, 0)?;
        }
        self.calibrar(CAL_RXDCOC, u32::from(numero))?;
        if !self.cal.inicial {
            self.calibrar(CAL_RC, 0)?;
            self.cal.inicial = true;
        }
        self.m.escribir(bbp(AGC, 61), 0xff64_a4e2);
        self.m.escribir(bbp(AGC, 7), 0x0808_1010);
        self.m.escribir(bbp(AGC, 11), 0x0000_0404);
        self.m.escribir(bbp(AGC, 2), 0x0000_7070);
        self.m.escribir(r::TXOP_CTRL_CFG, 0x0410_1b3f);
        self.m.poner(bbp(TXO, 4), 1 << 25);
        self.m.poner(bbp(RXO, 13), 1 << 8);
        if buscando {
            return Ok(());
        }
        self.cal.tssi = false;
        self.cal.tssi_pendiente = false;
        self.cal.dpd = false;
        if !self.solo_escuchar(canal) && !self.oyendo(canal) {
            if cinco {
                self.calibrar(CAL_LC, 0)?;
            }
            let banda = u32::from(cinco);
            self.calibrar(CAL_TX_LOFT, banda)?;
            self.calibrar(CAL_TXIQ, banda)?;
            self.calibrar(CAL_RXIQC_FI, banda)?;
            self.calibrar(CAL_TEMPERATURA, 0)?;
            self.calibrar(CAL_TX_SHAPING, 0)?;
            self.ajustar_ganancia_alta();
        }
        for i in 0..2 {
            self.cal.ganancia_inicial[i] = (self.m.leer(bbp(AGC, 8 + i as u32)) >> 8 & 0x7f) as u8;
        }
        self.cal.ganancia = self.cal.ganancia_inicial;
        self.cal.banda_baja = -1;
        if self.ee.tssi() {
            // Valores de partida de la compensación por temperatura.
            self.m.cambiar(r::TX_ALC_CFG_1, 0x3f, 0x38);
            self.m.cambiar(r::TX_ALC_CFG_2, 0x3f, 0x38);
            if !self.solo_escuchar(canal) {
                let marcas = u32::from(cinco) | if self.ee.pa_externo(cinco) { 1 << 8 } else { 0 };
                self.calibrar(CAL_TSSI, marcas)?;
                self.cal.tssi = true;
            }
        }
        Ok(())
    }

    fn compensar_tssi(&mut self, canal: &Canal) -> Result<(), Fallo> {
        if !self.cal.tssi {
            return Ok(());
        }
        let cinco = canal.banda != Banda::G2;
        let pa = self.ee.pa_externo(cinco);
        let p = self.ee.potencias(cinco, canal.numero());
        let mut e = Escritor::nuevo();
        e.le32(CAL_TSSI_COMP);
        if !self.cal.tssi_pendiente {
            // Pedir una medida.
            e.u8(0).u8(1).ceros(6);
            self.m.orden(ORDEN_CALIBRAR, &e.fin(), true)?;
            self.cal.tssi_pendiente = true;
            return Ok(());
        }
        if self.m.leer(bbp(CORE, 34)) & 1 << 4 != 0 {
            return Ok(());
        }
        self.cal.tssi_pendiente = false;
        e.u8(u8::from(pa)).u8(2).le16(0);
        e.u8(p.cadena[0].pendiente).u8(p.cadena[1].pendiente);
        e.u8(p.cadena[0].desplazamiento).u8(p.cadena[1].desplazamiento);
        self.m.orden(ORDEN_CALIBRAR, &e.fin(), true)?;
        if !pa && !self.cal.dpd {
            controlador::espera::pausa_us(10_000);
            self.calibrar(CAL_DPD, u32::from(canal.numero()))?;
            self.cal.dpd = true;
        }
        Ok(())
    }

    fn poner_ganancia(&mut self, canal: &Canal) {
        let externo = self.ee.lna_externo(canal.banda != Banda::G2);
        let angosto = canal.ancho.mhz() < 40;
        let base: u32 = if externo && canal.banda == Banda::G2 && angosto {
            0x0f36
        } else if !externo && !angosto {
            0x1e42
        } else {
            0x1836
        };
        for i in 0..2u32 {
            let g = (i16::from(self.cal.ganancia[i as usize]) - self.cal.ajuste).clamp(0, 0x7f) as u32;
            self.m.escribir(bbp(AGC, 8 + i), base << 16 | 0xf8 | g << 8);
        }
    }

    /// Ajusta la ganancia a la señal recibida y a las falsas detecciones.
    fn ajustar_ganancia(&mut self, canal: &Canal, senal: i8) {
        let (alta, baja) = match canal.ancho {
            Ancho::M80 => (-62, -76),
            Ancho::M40 => (-65, -79),
            _ => (-68, -82),
        };
        let nivel = i8::from(senal > alta) + i8::from(senal > baja);
        let cambia = self.cal.banda_baja < 0 || (self.cal.banda_baja & 2) != (nivel & 2);
        self.cal.banda_baja = nivel;
        if !cambia {
            let tope = if nivel > 0 { 16 } else { 4 };
            let falsas = self.m.leer(r::RX_STAT_1) & 0xffff;
            if falsas > 800 && self.cal.ajuste < tope {
                self.cal.ajuste += 2;
            } else if (falsas < 10 && self.cal.ajuste > 0) || (self.cal.ajuste >= tope && falsas < 500) {
                self.cal.ajuste -= 2;
            } else {
                return;
            }
            self.poner_ganancia(canal);
            return;
        }
        let ochenta = canal.ancho == Ancho::M80;
        if ochenta {
            self.m.escribir(bbp(RXO, 14), 0x0056_0211);
            self.m.cambiar(bbp(AGC, 26), 0xf, if nivel == 2 { 3 } else { 5 });
        } else {
            self.m.escribir(bbp(RXO, 14), 0x0056_0423);
        }
        let salto: i16 = if self.ee.lna_externo(canal.banda != Banda::G2) { 10 } else { 14 };
        let mut agc_37 = 0x2121_262c;
        let agc_35 = if canal.banda == Banda::G2 {
            0x1111_1516
        } else if nivel == 2 {
            agc_37 = 0x0808_0808;
            0x0808_0808
        } else if ochenta {
            0x1010_1014
        } else {
            0x1111_1116
        };
        let baja_ganancia;
        if nivel == 2 {
            self.m.escribir(bbp(RXO, 18), 0xf000_a990);
            self.m.escribir(bbp(AGC, 35), 0x0808_0808);
            self.m.escribir(bbp(AGC, 37), 0x0808_0808);
            baja_ganancia = salto;
            self.cal.ajuste = 0;
        } else {
            self.m.escribir(bbp(RXO, 18), 0xf000_a991);
            baja_ganancia = 0;
            self.cal.ajuste = salto;
        }
        self.m.escribir(bbp(AGC, 35), agc_35);
        self.m.escribir(bbp(AGC, 37), agc_37);
        for i in 0..2 {
            self.cal.ganancia[i] = (i16::from(self.cal.ganancia_inicial[i]) - baja_ganancia).clamp(0, 0x7f) as u8;
        }
        self.poner_ganancia(canal);
        // Vaciar la cuenta de falsas detecciones.
        let _ = self.m.leer(r::RX_STAT_1);
    }

    /// Lo periódico del canal: potencia medida y ganancia.
    pub fn mantener(&mut self, canal: &Canal, senal: i8) -> Result<(), Fallo> {
        if self.cero {
            return self.mantener0(canal, senal);
        }
        self.compensar_tssi(canal)?;
        self.ajustar_ganancia(canal, senal);
        Ok(())
    }
}
