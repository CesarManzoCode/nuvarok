//! La ranura del lector USB vista por el protocolo de las tarjetas.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use controlador::espera;
use controlador::{Causa, Fallo};
use sdmmc::{Ancho, Anfitrion, Capacidades, Carga, Clase, Comando, ErrorBus, Formato, Modo, Senal, Sucesos};

use crate::lector::{Encapsulado, Lector, Lote};
use crate::registros::*;

/// Bloques de 512 bytes por orden, como mucho.
const BLOQUES: u32 = 128;
/// Vueltas de afinación y fases que se prueban en cada una.
const VUELTAS_DE_AFINACION: u32 = 3;
const FASES: u32 = 16;
/// Fase de envío fija durante la afinación.
const FASE_DE_ENVIO: u8 = 0x01;
const AFINAR_SD: u8 = 19;
const BYTES_DEL_PATRON: usize = 64;
/// CMD8: en eMMC trae el EXT_CSD, que va por la memoria corta.
const EXT_CSD: u8 = 8;

/// Resistencias de CARD_PULL_CTL1 a 6, con la ranura alimentada y sin ella.
const PATAS_LQFP48: ([u8; 6], [u8; 6]) = ([0xAA, 0xAA, 0xA9, 0x55, 0x55, 0xA5], [0x55, 0x55, 0x95, 0x55, 0x55, 0xA5]);
const PATAS_QFN24: ([u8; 6], [u8; 6]) = ([0xA5, 0x9A, 0xA5, 0x9A, 0x65, 0x5A], [0x65, 0x55, 0x95, 0x55, 0x56, 0x59]);

pub struct Ranura {
    l: Lector,
    nombre: String,
    encendida: bool,
    hz: u32,
    /// Reloj interno del PLL en MHz; 0 si hay que reprogramarlo.
    pll: u32,
    modo: Modo,
    /// Última detección, para avisar de los cambios.
    habia: bool,
    sobrecorriente: bool,
    ausente: bool,
    errores: u32,
}

fn respuesta(f: Formato) -> u8 {
    match f {
        Formato::Nada => SD_RSP_TYPE_R0,
        Formato::R1 | Formato::R5 | Formato::R6 | Formato::R7 => SD_RSP_TYPE_R1,
        Formato::R1b => SD_RSP_TYPE_R1B,
        Formato::R2 => SD_RSP_TYPE_R2,
        Formato::R3 | Formato::R4 => SD_RSP_TYPE_R3,
    }
}

fn anotar_orden(l: &mut Lote, c: &Comando) {
    l.escribir(SD_CMD0, 0xFF, 0x40 | c.indice);
    for (i, b) in c.argumento.to_be_bytes().into_iter().enumerate() {
        l.escribir(SD_CMD1 + i as u16, 0xFF, b);
    }
}

fn anotar_largo(l: &mut Lote, bloques: u16, bytes: u16) {
    let [b0, b1] = bloques.to_le_bytes();
    let [t0, t1] = bytes.to_le_bytes();
    l.escribir(SD_BYTE_CNT_L, 0xFF, t0);
    l.escribir(SD_BYTE_CNT_H, 0xFF, t1);
    l.escribir(SD_BLOCK_CNT_L, 0xFF, b0);
    l.escribir(SD_BLOCK_CNT_H, 0xFF, b1);
}

fn anotar_transferencia(l: &mut Lote, forma: u8) {
    l.escribir(SD_TRANSFER, 0xFF, SD_TRANSFER_START | forma);
    l.comprobar(SD_TRANSFER, SD_TRANSFER_END, SD_TRANSFER_END);
}

/// La tanda más larga de fases buenas, en círculo, y su centro.
fn mejor_fase(mapa: u32) -> Option<u8> {
    if mapa == 0 {
        return None;
    }
    let tanda = |desde: u32| (0..FASES).take_while(|i| mapa & (1 << ((desde + i) % FASES)) != 0).count() as u32;
    let (mut inicio, mut largo, mut i) = (0, 0, 0);
    while i < FASES {
        let n = tanda(i);
        if n > largo {
            (inicio, largo) = (i, n);
        }
        i += n.max(1);
    }
    Some(((inicio + largo / 2) % FASES) as u8)
}

impl Ranura {
    pub fn nueva(l: Lector, nombre: String) -> Ranura {
        Ranura {
            l,
            nombre,
            encendida: false,
            hz: 0,
            pll: 0,
            modo: Modo::Antiguo,
            habia: false,
            sobrecorriente: false,
            ausente: false,
            errores: 0,
        }
    }

    fn de_inicio(&self) -> bool {
        self.hz != 0 && self.hz <= 1_000_000
    }

    /// Traduce un fallo de USB a lo que significa para la tarjeta.
    fn fallo(&mut self, c: &Comando, f: &Fallo, datos: bool) -> ErrorBus {
        self.errores = self.errores.saturating_add(1);
        let clase = if self.l.desenchufado(f) {
            self.ausente = true;
            Clase::Anfitrion
        } else {
            // Para saber por qué no terminó la transferencia.
            let estado = self.l.ep0_leer(SD_STAT1).unwrap_or(0);
            self.limpiar_error();
            if estado & (SD_CRC16_ERR | SD_CRC_WRITE_ERR) != 0 {
                Clase::Datos
            } else if estado & SD_CRC7_ERR != 0 {
                Clase::Respuesta
            } else if !datos {
                Clase::SinRespuesta
            } else if f.causa == Causa::PlazoVencido {
                Clase::Plazo
            } else {
                Clase::Datos
            }
        };
        ErrorBus::nuevo(clase, format!("CMD{} ({:#010x}): {}", c.indice, c.argumento, f.texto))
    }

    fn limpiar_error(&mut self) {
        let _ = self.l.despejar();
        let v = SD_STOP | SD_CLR_ERR;
        let r = self
            .l
            .ep0_poner(CARD_STOP, v, v)
            .and_then(|()| self.l.limpiar_dma())
            .and_then(|()| self.l.limpiar_automata());
        if let Err(f) = r
            && self.l.desenchufado(&f)
        {
            self.ausente = true;
        }
    }

    fn hecho(&mut self, c: &Comando, r: Result<(), Fallo>) -> Result<(), ErrorBus> {
        r.map_err(|f| self.fallo(c, &f, false))
    }

    /// La respuesta de una transferencia: el primer byte es `SD_TRANSFER`.
    fn revisar_transferencia(&mut self, c: &Comando, estado: u8, datos: bool) -> Result<(), ErrorBus> {
        if estado & SD_TRANSFER_ERR == 0 {
            return Ok(());
        }
        let f = Fallo::protocolo(format!("el motor SD falló (SD_TRANSFER {:#04x})", estado));
        Err(self.fallo(c, &f, datos))
    }

    fn orden(&mut self, c: &Comando) -> Result<[u32; 4], ErrorBus> {
        let cambio_de_voltaje = c.indice == 11 && c.formato == Formato::R1;
        if cambio_de_voltaje {
            let r = self.l.poner(SD_BUS_STAT, SD_CLK_TOGGLE_EN | SD_CLK_FORCE_STOP, SD_CLK_TOGGLE_EN);
            self.hecho(c, r)?;
        }
        let tipo = respuesta(c.formato);
        let mut l = Lote::nuevo();
        anotar_orden(&mut l, c);
        l.escribir(SD_CFG2, 0xFF, tipo);
        l.escribir(CARD_DATA_SOURCE, 0x01, PINGPONG_BUFFER);
        l.escribir(SD_TRANSFER, 0xFF, SD_TM_CMD_RSP | SD_TRANSFER_START);
        l.comprobar(SD_TRANSFER, SD_TRANSFER_END | SD_STAT_IDLE, SD_TRANSFER_END | SD_STAT_IDLE);
        let estado = match c.formato {
            Formato::R2 => {
                for i in 0..16 {
                    l.leer(PPBUF_BASE2 + i);
                }
                16
            }
            Formato::Nada => 0,
            _ => {
                for i in 0..5 {
                    l.leer(SD_CMD0 + i);
                }
                5
            }
        };
        l.leer(SD_STAT1);
        let plazo = match c.formato {
            Formato::R1b if c.plazo_ms == 0 => 3000,
            _ => c.plazo_ms.max(100),
        };
        let b = self.l.consultar(l, plazo).map_err(|f| self.fallo(c, &f, false))?;
        self.revisar_transferencia(c, b[0], false)?;
        if c.formato == Formato::Nada {
            return Ok([0; 4]);
        }
        let mut r = [0u8; 18];
        for (d, o) in r.iter_mut().zip(b.iter().skip(1)) {
            *d = *o;
        }
        let mal = if r[0] & 0xC0 != 0 {
            Some("los bits de inicio de la respuesta no son cero")
        } else if tipo & SD_NO_CHECK_CRC7 == 0 && r[estado] & SD_CRC7_ERR != 0 {
            Some("CRC7 de la respuesta equivocado")
        } else {
            None
        };
        if let Some(m) = mal {
            self.errores = self.errores.saturating_add(1);
            self.limpiar_error();
            return Err(ErrorBus::nuevo(Clase::Respuesta, format!("CMD{}: {}", c.indice, m)));
        }
        if c.formato == Formato::R2 {
            // El lector se queda el último byte (CRC7 y bit de parada).
            let mut largo = [0u8; 16];
            largo.copy_from_slice(&r[1..17]);
            largo[15] = 1;
            let mut p = [0u32; 4];
            for (i, v) in p.iter_mut().enumerate() {
                *v = u32::from_be_bytes([largo[i * 4], largo[i * 4 + 1], largo[i * 4 + 2], largo[i * 4 + 3]]);
            }
            Ok(p)
        } else {
            Ok([u32::from_be_bytes([r[1], r[2], r[3], r[4]]), 0, 0, 0])
        }
    }

    /// Una transferencia corta por la memoria del motor, con la orden y la
    /// respuesta en la misma cola.
    fn corta(&mut self, c: &Comando, largo: usize, forma: u8) -> Result<[u32; 4], ErrorBus> {
        let n = u16::try_from(largo).map_err(|_| ErrorBus::nuevo(Clase::Anfitrion, format!("CMD{}: demasiado largo", c.indice)))?;
        let mut l = Lote::nuevo();
        anotar_orden(&mut l, c);
        anotar_largo(&mut l, 1, n);
        // CRC7 y CRC16 comprobados, respuesta de 6 bytes.
        l.escribir(SD_CFG2, 0xFF, SD_RSP_LEN_6);
        if forma != SD_TM_AUTO_TUNING {
            l.escribir(CARD_DATA_SOURCE, 0x01, PINGPONG_BUFFER);
        }
        anotar_transferencia(&mut l, forma);
        for i in 0..4 {
            l.leer(SD_CMD1 + i);
        }
        let plazo = if forma == SD_TM_AUTO_TUNING { 100 } else { c.plazo_ms.max(200) };
        let b = self.l.consultar(l, plazo).map_err(|f| self.fallo(c, &f, true))?;
        self.revisar_transferencia(c, b[0], true)?;
        Ok([u32::from_be_bytes([b[1], b[2], b[3], b[4]]), 0, 0, 0])
    }

    fn leer_corto(&mut self, c: &Comando, destino: &mut [u8]) -> Result<[u32; 4], ErrorBus> {
        // Los datos van a la velocidad del PLL sin el divisor de identificación.
        if self.de_inicio() {
            let r = self.l.poner(SD_CFG1, SD_CLK_DIVIDE_MASK, SD_CLK_DIVIDE_0);
            self.hecho(c, r)?;
        }
        let r = self.corta(c, destino.len(), SD_TM_NORMAL_READ).and_then(|r| {
            self.l.leer_memoria(destino).map_err(|f| self.fallo(c, &f, true))?;
            Ok(r)
        });
        if self.de_inicio() {
            let vuelta = self.l.poner(SD_CFG1, SD_CLK_DIVIDE_MASK, SD_CLK_DIVIDE_128);
            self.hecho(c, vuelta)?;
        }
        r
    }

    fn escribir_corto(&mut self, c: &Comando, datos: &[u8]) -> Result<[u32; 4], ErrorBus> {
        let r = self.l.escribir_memoria(datos);
        self.hecho(c, r)?;
        self.corta(c, datos.len(), SD_TM_AUTO_WRITE_2)
    }

    /// Cola de una transferencia de bloques de 512 bytes por los puntos bulk.
    fn preparar_bloques(&mut self, c: &Comando, bytes: usize, leer: bool) -> Result<(), ErrorBus> {
        if c.bloque != 512 || bytes == 0 || bytes != c.bloques as usize * 512 {
            return Err(ErrorBus::nuevo(
                Clase::Anfitrion,
                format!("CMD{}: {} bytes en bloques de {}", c.indice, bytes, c.bloque),
            ));
        }
        let bloques = u16::try_from(c.bloques).map_err(|_| ErrorBus::nuevo(Clase::Anfitrion, "demasiados bloques"))?;
        let total = u32::try_from(bytes).map_err(|_| ErrorBus::nuevo(Clase::Anfitrion, "demasiados bytes"))?;
        let mut l = Lote::nuevo();
        anotar_largo(&mut l, bloques, 512);
        l.escribir(CARD_DATA_SOURCE, 0x01, RING_BUFFER);
        for (registro, b) in [MC_DMA_TC3, MC_DMA_TC2, MC_DMA_TC1, MC_DMA_TC0].into_iter().zip(total.to_be_bytes()) {
            l.escribir(registro, 0xFF, b);
        }
        let sentido = if leer { DMA_DIR_FROM_CARD } else { DMA_DIR_TO_CARD };
        l.escribir(MC_DMA_CTL, 0x03 | DMA_PACK_SIZE_MASK, sentido | DMA_EN | DMA_512);
        let cfg2 = if leer { 0 } else { SD_NO_CALCULATE_CRC7 | SD_NO_CHECK_CRC7 };
        l.escribir(SD_CFG2, 0xFF, cfg2);
        anotar_transferencia(&mut l, if leer { SD_TM_AUTO_READ_3 } else { SD_TM_AUTO_WRITE_3 });
        let etapas = ETAPA_RESPUESTA | if leer { ETAPA_ENTRADA } else { ETAPA_SALIDA };
        self.l.mandar(&mut l, etapas, 100).map_err(|f| self.fallo(c, &f, true))
    }

    fn terminar_bloques(&mut self, c: &Comando) -> Result<(), ErrorBus> {
        let b = self.l.respuesta(1, c.plazo_ms.max(2000)).map_err(|f| self.fallo(c, &f, true))?;
        self.revisar_transferencia(c, b[0], true)
    }

    fn leer_bloques(&mut self, c: &Comando, destino: &mut [u8]) -> Result<[u32; 4], ErrorBus> {
        let r = self.orden(c)?;
        self.preparar_bloques(c, destino.len(), true)?;
        self.l.recibir(destino, c.plazo_ms.max(10_000)).map_err(|f| self.fallo(c, &f, true))?;
        self.terminar_bloques(c)?;
        Ok(r)
    }

    fn escribir_bloques(&mut self, c: &Comando, datos: &[u8]) -> Result<[u32; 4], ErrorBus> {
        let r = self.orden(c)?;
        self.preparar_bloques(c, datos.len(), false)?;
        self.l.enviar(datos, c.plazo_ms.max(10_000)).map_err(|f| self.fallo(c, &f, true))?;
        self.terminar_bloques(c)?;
        Ok(r)
    }

    /// Va por los puntos bulk lo que mide bloques enteros de 512 (salvo el
    /// EXT_CSD, que comparte número con CMD8 de SD) y las órdenes múltiples.
    fn por_bloques(c: &Comando, largo: usize) -> bool {
        (largo % 512 == 0 && c.indice != EXT_CSD) || matches!(c.indice, 18 | 25)
    }

    fn fase(&mut self, fase: u8, envio: bool) -> Result<(), Fallo> {
        let registro = if envio { SD_VPCLK0_CTL } else { SD_VPCLK1_CTL };
        let mut l = Lote::nuevo();
        l.escribir(CLK_DIV, CLK_CHANGE, CLK_CHANGE);
        l.escribir(registro, PHASE_MASK, fase);
        l.escribir(SD_VPCLK0_CTL, PHASE_NOT_RESET, 0);
        l.escribir(SD_VPCLK0_CTL, PHASE_NOT_RESET, PHASE_NOT_RESET);
        l.escribir(CLK_DIV, CLK_CHANGE, 0);
        l.escribir(SD_CFG1, SD_ASYNC_FIFO_RST, 0);
        self.l.ordenar(l)
    }

    fn probar_fase(&mut self, c: &Comando, fase: u8) -> Result<(), ErrorBus> {
        let r = self.fase(fase, false);
        self.hecho(c, r)?;
        let r = self.corta(c, BYTES_DEL_PATRON, SD_TM_AUTO_TUNING);
        if r.is_err() && !self.ausente {
            let l = &self.l;
            let _ = espera::hasta(10_000, || l.ep0_leer(SD_DATA_STATE).map_or(true, |v| v & SD_DATA_IDLE != 0));
            self.limpiar_error();
        }
        r.map(|_| ())
    }

    fn patas(&self, encendida: bool) -> [u8; 6] {
        let (con, sin) = match self.l.encapsulado {
            Encapsulado::Lqfp48 => PATAS_LQFP48,
            Encapsulado::Qfn24 => PATAS_QFN24,
        };
        if encendida { con } else { sin }
    }

    fn anotar_patas(&self, l: &mut Lote, encendida: bool) {
        let registros = [CARD_PULL_CTL1, CARD_PULL_CTL2, CARD_PULL_CTL3, CARD_PULL_CTL4, CARD_PULL_CTL5, CARD_PULL_CTL6];
        for (r, v) in registros.into_iter().zip(self.patas(encendida)) {
            l.escribir(r, 0xFF, v);
        }
    }

    fn alimentar(&mut self) -> Result<(), Fallo> {
        let mut l = Lote::nuevo();
        // Se empieza a 3,3 V.
        l.escribir(SD_PAD_CTL, SD_IO_USING_1V8, 0);
        l.escribir(LDO_POWER_CFG, TUNE_SD18_MASK, TUNE_SD18_3V3);
        l.escribir(CARD_SELECT, 0x07, SD_MOD_SEL);
        l.escribir(CARD_SHARE_MODE, CARD_SHARE_MASK, CARD_SHARE_SD);
        l.escribir(CARD_CLK_EN, SD_CLK_EN, SD_CLK_EN);
        self.anotar_patas(&mut l, true);
        self.l.ordenar(l)?;
        self.l.poner(CARD_PWR_CTL, POWER_MASK, PARTIAL_POWER_ON)?;
        espera::pausa_us(900);
        let mut l = Lote::nuevo();
        // Encender del todo (también tras una sobrecorriente) con el PLL parado.
        l.escribir(CARD_PWR_CTL, POWER_MASK, POWER_ON);
        l.escribir(FPDCTL, SSC_POWER_MASK, SSC_POWER_DOWN);
        self.l.ordenar(l)?;
        espera::pausa_ms(20);
        self.l.poner(FPDCTL, SSC_POWER_MASK, SSC_POWER_ON)?;
        espera::pausa_us(200);
        self.pll = 0;
        let mut l = Lote::nuevo();
        l.escribir(CARD_PWR_CTL, LDO3318_PWR_MASK, LDO_ON);
        l.escribir(CARD_OE, SD_OUTPUT_EN, SD_OUTPUT_EN);
        self.l.ordenar(l)
    }

    fn cortar(&mut self) -> Result<(), Fallo> {
        let mut l = Lote::nuevo();
        l.escribir(CARD_CLK_EN, SD_CLK_EN, 0);
        l.escribir(CARD_OE, SD_OUTPUT_EN, 0);
        l.escribir(CARD_PWR_CTL, POWER_MASK, POWER_OFF);
        l.escribir(CARD_PWR_CTL, POWER_MASK | LDO3318_PWR_MASK, POWER_OFF | LDO_SUSPEND);
        self.l.ordenar(l)?;
        let mut l = Lote::nuevo();
        self.anotar_patas(&mut l, false);
        self.l.ordenar(l)
    }

    /// La luz va por el punto de control para no estorbar una transferencia.
    fn luz(&mut self, si: bool) {
        // Solo adorno: si falla, la orden siguiente dirá por qué.
        let _ = self.l.ep0_poner(CARD_GPIO, 0x03, if si { 0x02 } else { 0x03 });
    }

    /// Lee la detección; `None` si no se pudo.
    fn mirar(&mut self) -> Option<u16> {
        match self.l.estado() {
            Ok(v) => Some(v),
            Err(f) => {
                if self.l.desenchufado(&f) {
                    self.ausente = true;
                } else {
                    self.limpiar_error();
                }
                None
            }
        }
    }

    fn sucesos(&mut self) -> Sucesos {
        if self.ausente || self.l.usb.ausente() {
            let antes = self.habia;
            self.ausente = true;
            self.habia = false;
            return Sucesos { cambio_tarjeta: antes, ..Sucesos::default() };
        }
        let hay = self.presente();
        let cambio = hay != self.habia;
        self.habia = hay;
        Sucesos { cambio_tarjeta: cambio, ..Sucesos::default() }
    }
}

impl Anfitrion for Ranura {
    fn nombre(&self) -> String {
        self.nombre.clone()
    }

    fn capacidades(&self) -> Capacidades {
        Capacidades {
            ocr: sdmmc::ocr::V330,
            reloj_min: 250_000,
            reloj_max: 100_000_000,
            cuatro: true,
            alta: true,
            uhs: sdmmc::uhs::SDR12 | sdmmc::uhs::SDR25 | sdmmc::uhs::SDR50,
            senal_180: true,
            corriente_180: 800,
            bloques: BLOQUES,
            cmd12: true,
            cmd23: false,
            extraible: true,
            tipos: sdmmc::tipos::SD | sdmmc::tipos::MMC,
            ..Capacidades::default()
        }
    }

    fn describir(&self) -> Vec<String> {
        vec![
            self.l.describir_chip(),
            format!("PLL {} MHz, {} errores de bus", self.pll, self.errores),
            String::from(if self.sobrecorriente { "hubo sobrecorriente en la ranura" } else { "sin sobrecorriente" }),
        ]
    }

    fn encender(&mut self, ventanas: u32) -> Result<(), Fallo> {
        if ventanas & sdmmc::ocr::V330 == 0 {
            return Err(Fallo::no_soportado("una alimentación distinta de 3,3 V"));
        }
        if self.sobrecorriente {
            // Se vuelve a permitir cuando se saca la tarjeta.
            return Err(Fallo::protocolo("la ranura cortó por sobrecorriente; saque la tarjeta"));
        }
        self.alimentar()?;
        self.encendida = true;
        self.modo(Modo::Antiguo)?;
        self.ancho(Ancho::Uno)?;
        self.reloj(400_000)?;
        // Al menos 74 ciclos de reloj antes de la primera orden.
        self.l.poner(SD_BUS_STAT, SD_CLK_TOGGLE_EN, SD_CLK_TOGGLE_EN)?;
        espera::pausa_ms(2);
        self.l.poner(SD_BUS_STAT, SD_CLK_TOGGLE_EN, 0)
    }

    fn apagar(&mut self) -> Result<(), Fallo> {
        if self.ausente {
            return Ok(());
        }
        self.encendida = false;
        self.cortar()
    }

    fn reloj(&mut self, hz: u32) -> Result<u32, Fallo> {
        if hz == 0 {
            self.l.poner(SD_BUS_STAT, SD_CLK_TOGGLE_EN | SD_CLK_FORCE_STOP, SD_CLK_FORCE_STOP)?;
            self.hz = 0;
            return Ok(0);
        }
        self.l.poner(SD_BUS_STAT, SD_CLK_TOGGLE_EN | SD_CLK_FORCE_STOP, 0)?;
        let de_inicio = hz <= 1_000_000;
        // Al identificar, 30 MHz divididos por 128 dan unos 234 kHz.
        let (divisor, frecuencia) = if de_inicio { (SD_CLK_DIVIDE_128, 30_000_000) } else { (SD_CLK_DIVIDE_0, hz) };
        self.l.poner(SD_CFG1, SD_CLK_DIVIDE_MASK, divisor)?;
        let (profundidad, doble, fases) = match self.modo {
            Modo::Sdr50 => (SSC_DEPTH_2M, false, true),
            Modo::Sdr25 | Modo::Ddr50 => (SSC_DEPTH_1M, true, false),
            _ => (SSC_DEPTH_512K, true, false),
        };
        let tarjeta = frecuencia / 1_000_000;
        let interno = if !de_inicio && doble { tarjeta.saturating_mul(2) } else { tarjeta };
        if interno != self.pll {
            self.pll = 0;
            self.l.pll(interno, profundidad, doble, fases)?;
            self.pll = interno;
        }
        self.hz = hz;
        Ok(if de_inicio { 234_375 } else { tarjeta * 1_000_000 })
    }

    fn ancho(&mut self, ancho: Ancho) -> Result<(), Fallo> {
        let v = match ancho {
            Ancho::Uno => SD_BUS_WIDTH_1BIT,
            Ancho::Cuatro => SD_BUS_WIDTH_4BIT,
            Ancho::Ocho => return Err(Fallo::no_soportado("ocho líneas en este lector")),
        };
        self.l.poner(SD_CFG1, SD_BUS_WIDTH_MASK, v)
    }

    fn modo(&mut self, modo: Modo) -> Result<(), Fallo> {
        let lenta = CRC_FIX_CLK | SD30_VAR_CLK0 | SAMPLE_VAR_CLK1;
        let rapida = CRC_VAR_CLK0 | SD30_FIX_CLK | SAMPLE_VAR_CLK1;
        let mut l = Lote::nuevo();
        match modo {
            Modo::Sdr50 => {
                l.escribir(SD_CFG1, SD_MODE_MASK | SD_ASYNC_FIFO_RST, SD_30_MODE | SD_ASYNC_FIFO_RST);
                l.escribir(CARD_CLK_SOURCE, 0xFF, rapida);
            }
            Modo::Ddr50 => {
                l.escribir(SD_CFG1, SD_MODE_MASK | SD_ASYNC_FIFO_RST, SD_DDR_MODE | SD_ASYNC_FIFO_RST);
                l.escribir(CARD_CLK_SOURCE, 0xFF, rapida);
                l.escribir(SD_PUSH_POINT_CTL, DDR_VAR_TX_CMD_DAT, DDR_VAR_TX_CMD_DAT);
                l.escribir(SD_SAMPLE_POINT_CTL, DDR_VAR_RX_DAT | DDR_VAR_RX_CMD, DDR_VAR_RX_DAT | DDR_VAR_RX_CMD);
            }
            Modo::SdAlta | Modo::MmcAlta => {
                l.escribir(SD_CFG1, SD_MODE_MASK, SD_20_MODE);
                l.escribir(CARD_CLK_SOURCE, 0xFF, lenta);
                l.escribir(SD_PUSH_POINT_CTL, SD20_TX_SEL_MASK, SD20_TX_14_AHEAD);
                l.escribir(SD_SAMPLE_POINT_CTL, SD20_RX_SEL_MASK, SD20_RX_14_DELAY);
            }
            Modo::Antiguo | Modo::Sdr12 | Modo::Sdr25 => {
                l.escribir(SD_CFG1, SD_MODE_MASK, SD_20_MODE);
                l.escribir(CARD_CLK_SOURCE, 0xFF, lenta);
                l.escribir(SD_PUSH_POINT_CTL, 0xFF, 0);
                l.escribir(SD_SAMPLE_POINT_CTL, SD20_RX_SEL_MASK, 0);
            }
            Modo::Sdr104 | Modo::Ddr52 | Modo::Hs200 | Modo::Hs400 | Modo::Hs400Es => {
                return Err(Fallo::no_soportado("esa temporización en un lector Realtek por USB"));
            }
        }
        self.l.ordenar(l)?;
        self.modo = modo;
        Ok(())
    }

    fn senal(&mut self, senal: Senal) -> Result<(), Fallo> {
        let mut l = Lote::nuevo();
        match senal {
            Senal::V330 => {
                l.escribir(SD_PAD_CTL, SD_IO_USING_1V8, 0);
                l.escribir(LDO_POWER_CFG, TUNE_SD18_MASK, TUNE_SD18_3V3);
            }
            Senal::V180 => {
                l.escribir(SD_BUS_STAT, SD_CLK_TOGGLE_EN | SD_CLK_FORCE_STOP, SD_CLK_FORCE_STOP);
                l.escribir(SD_PAD_CTL, SD_IO_USING_1V8, SD_IO_USING_1V8);
                l.escribir(LDO_POWER_CFG, TUNE_SD18_MASK, TUNE_SD18_1V8);
            }
            Senal::V120 => return Err(Fallo::no_soportado("señales a 1,2 V")),
        }
        self.l.ordenar(l)
    }

    fn ocupada(&mut self) -> Option<bool> {
        let mascara = SD_CLK_TOGGLE_EN | SD_CLK_FORCE_STOP;
        self.l.poner(SD_BUS_STAT, mascara, SD_CLK_TOGGLE_EN).ok()?;
        espera::pausa_ms(1);
        let estado = self.l.leer(SD_BUS_STAT).ok();
        let _ = self.l.poner(SD_BUS_STAT, mascara, 0);
        estado.map(|v| v & SD_DAT0_STATUS == 0)
    }

    fn ejecutar(&mut self, c: &Comando, carga: Carga<'_>) -> Result<[u32; 4], ErrorBus> {
        if self.ausente {
            return Err(ErrorBus::nuevo(Clase::Anfitrion, "el lector se desenchufó"));
        }
        if self.sobrecorriente {
            return Err(ErrorBus::nuevo(Clase::Anfitrion, "la ranura cortó por sobrecorriente"));
        }
        let r = match carga {
            Carga::Nada => self.orden(c),
            Carga::Leer(d) if Self::por_bloques(c, d.len()) => self.leer_bloques(c, d),
            Carga::Leer(d) => self.leer_corto(c, d),
            Carga::Escribir(d) if Self::por_bloques(c, d.len()) => self.escribir_bloques(c, d),
            Carga::Escribir(d) => self.escribir_corto(c, d),
            Carga::LeerDma(_) | Carga::EscribirDma(_) => {
                Err(ErrorBus::nuevo(Clase::Anfitrion, "un lector USB no mueve datos por DMA"))
            }
        }?;
        if c.detener && c.bloques > 1 {
            let parar = Comando { indice: 12, argumento: 0, formato: Formato::R1b, bloques: 0, bloque: 0, detener: false, ..*c };
            self.orden(&parar)?;
            let v = self.l.poner(MC_FIFO_CTL, FIFO_FLUSH, FIFO_FLUSH);
            self.hecho(&parar, v)?;
        }
        Ok(r)
    }

    fn afinar(&mut self, orden: u8, modo: Modo, _ancho: Ancho) -> Result<(), ErrorBus> {
        if modo != Modo::Sdr50 {
            return Ok(());
        }
        if orden != AFINAR_SD {
            return Err(ErrorBus::nuevo(Clase::Anfitrion, format!("afinar con CMD{} en un lector Realtek", orden)));
        }
        let c = Comando {
            indice: orden,
            argumento: 0,
            formato: Formato::R1,
            bloque: BYTES_DEL_PATRON as u16,
            bloques: 1,
            detener: false,
            plazo_ms: 100,
        };
        let r = self.fase(FASE_DE_ENVIO, true);
        self.hecho(&c, r)?;
        let mut comun = u32::MAX;
        for _ in 0..VUELTAS_DE_AFINACION {
            let mut mapa = 0u32;
            for fase in (0..FASES).rev() {
                match self.probar_fase(&c, fase as u8) {
                    Ok(()) => mapa |= 1 << fase,
                    Err(e) if e.clase == Clase::Anfitrion => return Err(e),
                    Err(_) => {}
                }
            }
            comun &= mapa;
            if comun == 0 {
                break;
            }
        }
        let Some(fase) = mejor_fase(comun) else {
            return Err(ErrorBus::nuevo(Clase::Datos, format!("ninguna fase de muestreo sirve en {}", modo.nombre())));
        };
        let r = self.fase(fase, false);
        self.hecho(&c, r)
    }

    fn recuperar(&mut self) -> Result<(), Fallo> {
        if self.ausente || self.l.usb.ausente() {
            self.ausente = true;
            return Err(Fallo::nuevo(Causa::Ausente, "el lector se desenchufó"));
        }
        self.limpiar_error();
        let l = &self.l;
        let libre = espera::hasta(10_000, || l.ep0_leer(SD_DATA_STATE).map_or(true, |v| v & SD_DATA_IDLE != 0));
        if !libre {
            return Err(Fallo::plazo("que el motor SD quede libre"));
        }
        Ok(())
    }

    fn presente(&mut self) -> bool {
        if self.ausente {
            return false;
        }
        let Some(v) = self.mirar() else {
            // Un fallo suelto del USB no quiere decir que sacaron la tarjeta.
            return !self.ausente && self.habia;
        };
        let hay = v & SD_CD != 0;
        if self.encendida && v & OCP_HUBO != 0 {
            self.sobrecorriente = true;
            self.encendida = false;
            if let Err(f) = self.cortar()
                && self.l.desenchufado(&f)
            {
                self.ausente = true;
            }
        }
        if !hay && self.sobrecorriente {
            // Sin tarjeta se borra la sobrecorriente.
            if self.l.poner(OCPCTL, MS_OCP_CLEAR, MS_OCP_CLEAR).is_ok() {
                self.sobrecorriente = false;
            }
        }
        hay
    }

    fn protegida(&mut self) -> bool {
        !self.ausente && self.mirar().is_some_and(|v| v & SD_WP != 0)
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Sucesos {
        // El único aviso es el del desenchufe.
        self.sucesos()
    }

    fn revisar(&mut self) -> Sucesos {
        self.sucesos()
    }

    fn suspender(&mut self) -> Vec<String> {
        if self.ausente {
            return Vec::new();
        }
        self.luz(false);
        match self.l.usb.suspender(false) {
            Ok(()) => Vec::new(),
            Err(f) => vec![f.texto],
        }
    }

    fn reanudar(&mut self) -> Result<Vec<String>, Fallo> {
        if self.ausente {
            return Ok(vec![String::from("el lector se desenchufó mientras el sistema dormía")]);
        }
        self.l.usb.reanudar()?;
        self.encendida = false;
        self.pll = 0;
        self.l.reiniciar_chip()?;
        Ok(Vec::new())
    }

    fn reposar(&mut self, si: bool) {
        if !self.ausente && self.encendida {
            self.luz(!si);
        }
    }

    fn ausente(&self) -> bool {
        self.ausente
    }
}
