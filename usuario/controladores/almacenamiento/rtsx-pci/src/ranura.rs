//! La ranura del lector vista por el protocolo de las tarjetas: órdenes,
//! datos por el búfer propio o por DMA, temporización y afinación.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca::interfaz::Paquete;
use biblioteca::tiempo::{Duracion, Instante};
use controlador::espera;
use controlador::pci::{Coherente, Dma, Tramo, Vectores};
use controlador::{Causa, Fallo};
use sdmmc::{Ancho, Anfitrion, Capacidades, Carga, Clase, Comando, ErrorBus, Formato, Modo, Senal, Sucesos};

use crate::chip::{Fin, Lote, Puente};
use crate::modelos::Modelo;
use crate::registros::*;
use crate::reloj::Ritmo;

/// Búfer propio para los datos que no vienen con DMA del servicio.
pub const BYTES_DE_REBOTE: usize = 128 * 1024;
/// Lo que cabe en la memoria de ida y vuelta del motor SD.
const BYTES_DEL_MOTOR: usize = 512;
const TRAMOS: usize = 128;
const BYTES_POR_TRAMO: usize = 65_536;
/// Vueltas de afinación y fases que se prueban en cada una.
const VUELTAS_DE_AFINACION: u32 = 3;
const FASES: u32 = 32;
/// Orden de afinación de SD (CMD19) y largo de su patrón.
const AFINAR_SD: u8 = 19;
const BYTES_DEL_PATRON: u16 = 64;

pub struct Ranura {
    p: Puente,
    nombre: String,
    vectores: Arc<Vectores>,
    dma: Dma,
    rebote: Coherente,
    encendida: bool,
    apagada_en: Option<Instante>,
    /// Reloj pedido; 0 con el reloj parado.
    hz: u32,
    /// Frecuencia del PLL en MHz; 0 si hay que reprogramarlo.
    pll: u32,
    modo: Modo,
    en_reposo: bool,
    /// Ya se decidió qué hay puesto (RTL8411).
    tarjeta_resuelta: bool,
    /// Estados de la última sobrecorriente.
    sobrecorriente: Option<(u8, u8, u8)>,
    cortada: bool,
    errores: u32,
    interrupciones: u32,
}

fn fuera(texto: String) -> ErrorBus {
    ErrorBus::nuevo(Clase::Anfitrion, texto)
}

/// Qué respuesta esperar, en los bits de `SD_CFG2`.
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
    l.escribir(SD_CMD0, 0xFF, SD_CMD_START | c.indice);
    for (i, b) in c.argumento.to_be_bytes().into_iter().enumerate() {
        l.escribir(SD_CMD1 + i as u16, 0xFF, b);
    }
}

fn anotar_largo(l: &mut Lote, bloques: u16, bytes: u16) {
    let [b0, b1] = bloques.to_le_bytes();
    let [t0, t1] = bytes.to_le_bytes();
    l.escribir(SD_BLOCK_CNT_L, 0xFF, b0);
    l.escribir(SD_BLOCK_CNT_H, 0xFF, b1);
    l.escribir(SD_BYTE_CNT_L, 0xFF, t0);
    l.escribir(SD_BYTE_CNT_H, 0xFF, t1);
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
    pub fn nueva(p: Puente, nombre: String, vectores: Arc<Vectores>, dma: Dma) -> Result<Ranura, Fallo> {
        let rebote = dma.coherente(BYTES_DE_REBOTE)?;
        Ok(Ranura {
            p,
            nombre,
            vectores,
            dma,
            rebote,
            encendida: false,
            apagada_en: None,
            hz: 0,
            pll: 0,
            modo: Modo::Antiguo,
            en_reposo: false,
            tarjeta_resuelta: false,
            sobrecorriente: None,
            cortada: false,
            errores: 0,
            interrupciones: 0,
        })
    }

    fn uhs(&self) -> bool {
        matches!(self.modo, Modo::Sdr12 | Modo::Sdr25 | Modo::Sdr50 | Modo::Sdr104 | Modo::Ddr50)
    }

    fn ritmo(&self) -> Ritmo {
        match self.modo {
            Modo::Sdr50 | Modo::Sdr104 => Ritmo::RAPIDO,
            Modo::Sdr25 | Modo::Ddr50 | Modo::Ddr52 => Ritmo::MEDIO,
            _ => Ritmo::ANTIGUO,
        }
    }

    fn de_inicio(&self) -> bool {
        self.hz != 0 && self.hz <= 1_000_000
    }

    /// Los datos van a la velocidad del PLL sin el divisor de identificación.
    fn divisor_de_datos(&mut self, datos: bool) {
        if self.de_inicio() {
            let v = if datos { SD_CLK_DIVIDE_0 } else { SD_CLK_DIVIDE_128 };
            self.p.poner(SD_CFG1, SD_CLK_DIVIDE_MASK, v);
        }
    }

    fn limpiar_error(&mut self) {
        self.p.poner(CARD_STOP, SD_STOP | SD_CLR_ERR, SD_STOP | SD_CLR_ERR);
    }

    /// Lo que pasó con una orden que no terminó bien.
    fn fallo_bus(&mut self, c: &Comando, fin: Fin, datos: bool) -> ErrorBus {
        self.errores = self.errores.saturating_add(1);
        let estado = self.p.leer(SD_STAT1);
        let transferencia = self.p.leer(SD_TRANSFER);
        self.p.frenar();
        self.limpiar_error();
        let registro = self.p.comprobar("tras el fallo").err();
        let clase = if fin == Fin::Ausente || self.p.ausente {
            Clase::Anfitrion
        } else if !self.presente() {
            Clase::SinTarjeta
        } else if estado & (SD_CRC16_ERR | SD_CRC_WRITE_ERR) != 0 {
            Clase::Datos
        } else if estado & SD_CRC7_ERR != 0 {
            Clase::Respuesta
        } else if !datos {
            Clase::SinRespuesta
        } else if fin == Fin::Plazo {
            Clase::Plazo
        } else {
            Clase::Datos
        };
        let mut texto = format!(
            "CMD{} ({:#010x}): {:?}, SD_STAT1 {:#04x}, SD_TRANSFER {:#04x}",
            c.indice, c.argumento, fin, estado, transferencia
        );
        if let Some(f) = registro {
            texto = format!("{}; {}", texto, f.texto);
        }
        ErrorBus::nuevo(clase, texto)
    }

    fn registro(&mut self, c: &Comando) -> Result<(), ErrorBus> {
        self.p.comprobar("el lector").map_err(|f| fuera(format!("CMD{}: {}", c.indice, f.texto)))
    }

    /// Una orden sin datos y su respuesta.
    fn orden(&mut self, c: &Comando) -> Result<[u32; 4], ErrorBus> {
        // CMD11: la ranura tiene que seguir dando reloj para ver el cambio.
        let cambio_de_voltaje = c.indice == 11 && c.formato == Formato::R1;
        if cambio_de_voltaje {
            self.p.poner(SD_BUS_STAT, 0xFF, SD_CLK_TOGGLE_EN);
        }
        let tipo = respuesta(c.formato);
        let mut l = Lote::default();
        anotar_orden(&mut l, c);
        l.escribir(SD_CFG2, 0xFF, tipo);
        l.escribir(CARD_DATA_SOURCE, 0x01, PINGPONG_BUFFER);
        l.escribir(SD_TRANSFER, 0xFF, SD_TM_CMD_RSP | SD_TRANSFER_START);
        l.comprobar(SD_TRANSFER, SD_TRANSFER_END | SD_STAT_IDLE, SD_TRANSFER_END | SD_STAT_IDLE);
        // La posición del estado dentro de lo leído.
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
        let fin = self.p.mandar(&l, plazo);
        if fin != Fin::Bien {
            let e = self.fallo_bus(c, fin, false);
            if cambio_de_voltaje {
                self.p.poner(SD_BUS_STAT, SD_CLK_TOGGLE_EN | SD_CLK_FORCE_STOP, 0);
            }
            return Err(e);
        }
        if c.formato == Formato::Nada {
            self.registro(c)?;
            return Ok([0; 4]);
        }
        // El primer byte es el de la comprobación.
        let mut b = [0u8; 18];
        self.p.resultados(&mut b);
        let r = &b[1..];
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
            if cambio_de_voltaje {
                self.p.poner(SD_BUS_STAT, SD_CLK_TOGGLE_EN | SD_CLK_FORCE_STOP, 0);
            }
            return Err(ErrorBus::nuevo(Clase::Respuesta, format!("CMD{}: {}", c.indice, m)));
        }
        self.registro(c)?;
        let palabra = |d: usize| u32::from_be_bytes([r[d], r[d + 1], r[d + 2], r[d + 3]]);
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
            Ok([palabra(1), 0, 0, 0])
        }
    }

    /// Lectura corta por la memoria del motor SD. Devuelve ceros: el lector no
    /// entrega la respuesta de una lectura; los errores salen en CMD13.
    fn leer_corto(&mut self, c: &Comando, destino: &mut [u8], afinando: bool) -> Result<(), ErrorBus> {
        let largo = u16::try_from(destino.len()).map_err(|_| fuera(format!("CMD{}: lectura demasiado larga", c.indice)))?;
        let mut l = Lote::default();
        anotar_orden(&mut l, c);
        anotar_largo(&mut l, 1, largo);
        l.escribir(
            SD_CFG2,
            0xFF,
            SD_CALCULATE_CRC7 | SD_CHECK_CRC16 | SD_NO_WAIT_BUSY_END | SD_CHECK_CRC7 | SD_RSP_LEN_6,
        );
        if !afinando {
            l.escribir(CARD_DATA_SOURCE, 0x01, PINGPONG_BUFFER);
        }
        anotar_transferencia(&mut l, if afinando { SD_TM_AUTO_TUNING } else { SD_TM_NORMAL_READ });
        let plazo = if afinando { 100 } else { c.plazo_ms.max(200) };
        let fin = self.p.mandar(&l, plazo);
        if fin != Fin::Bien {
            return Err(self.fallo_bus(c, fin, true));
        }
        if !afinando {
            self.memoria_del_motor(destino, None)?;
        }
        self.registro(c)
    }

    /// Copia entre la memoria de 512 bytes del motor y `leido` o `escrito`.
    fn memoria_del_motor(&mut self, leido: &mut [u8], escrito: Option<&[u8]>) -> Result<(), ErrorBus> {
        let n = escrito.map_or(leido.len(), <[u8]>::len).min(BYTES_DEL_MOTOR);
        let mut hecho = 0;
        while hecho < n {
            let trozo = (n - hecho).min(256);
            let mut l = Lote::default();
            for i in hecho..hecho + trozo {
                let r = PPBUF_BASE2 + i as u16;
                match escrito {
                    Some(d) => l.escribir(r, 0xFF, d[i]),
                    None => l.leer(r),
                }
            }
            let fin = self.p.mandar(&l, 250);
            if fin != Fin::Bien {
                return Err(fuera(format!("la memoria del motor SD no respondió: {:?}", fin)));
            }
            if escrito.is_none() {
                self.p.resultados(&mut leido[hecho..hecho + trozo]);
            }
            hecho += trozo;
        }
        Ok(())
    }

    fn escribir_corto(&mut self, c: &Comando, datos: &[u8]) -> Result<[u32; 4], ErrorBus> {
        let largo = u16::try_from(datos.len()).map_err(|_| fuera(format!("CMD{}: escritura demasiado larga", c.indice)))?;
        let r = self.orden(c)?;
        self.memoria_del_motor(&mut [], Some(datos))?;
        let mut l = Lote::default();
        anotar_largo(&mut l, 1, largo);
        l.escribir(
            SD_CFG2,
            0xFF,
            SD_CALCULATE_CRC7 | SD_CHECK_CRC16 | SD_NO_WAIT_BUSY_END | SD_CHECK_CRC7 | SD_RSP_LEN_0,
        );
        anotar_transferencia(&mut l, SD_TM_AUTO_WRITE_3);
        let fin = self.p.mandar(&l, c.plazo_ms.max(200));
        if fin != Fin::Bien {
            return Err(self.fallo_bus(c, fin, true));
        }
        self.registro(c)?;
        Ok(r)
    }

    /// Transferencia larga por DMA. `entradas` son `(dirección, largo)`.
    fn largo(&mut self, c: &Comando, entradas: &[(u32, u32)], leer: bool) -> Result<[u32; 4], ErrorBus> {
        let bloques = u16::try_from(c.bloques).map_err(|_| fuera(format!("CMD{}: demasiados bloques", c.indice)))?;
        let total: u64 = entradas.iter().map(|e| u64::from(e.1)).sum();
        if total != u64::from(c.bloques) * u64::from(c.bloque) || total == 0 {
            return Err(fuera(format!("CMD{}: los tramos suman {} bytes y la orden pide otra cosa", c.indice, total)));
        }
        let bytes = u32::try_from(total).map_err(|_| fuera(format!("CMD{}: transferencia demasiado larga", c.indice)))?;
        // Al escribir, la orden va antes y sola.
        let r = if leer { [0; 4] } else { self.orden(c)? };

        let mut l = Lote::default();
        if leer {
            anotar_orden(&mut l, c);
        }
        anotar_largo(&mut l, bloques, c.bloque);
        l.escribir(IRQSTAT0, DMA_DONE_INT, DMA_DONE_INT);
        for (registro, b) in [DMATC3, DMATC2, DMATC1, DMATC0].into_iter().zip(bytes.to_be_bytes()) {
            l.escribir(registro, 0xFF, b);
        }
        let sentido = if leer { DMA_DIR_FROM_CARD } else { DMA_DIR_TO_CARD };
        l.escribir(DMACTL, 0x03 | DMA_PACK_SIZE_MASK, sentido | DMA_EN | DMA_512);
        l.escribir(CARD_DATA_SOURCE, 0x01, RING_BUFFER);
        let espera_crc = if self.uhs() { 0 } else { SD_NO_CHECK_WAIT_CRC_TO };
        let cfg2 = if leer {
            respuesta(c.formato)
        } else {
            SD_NO_CALCULATE_CRC7 | SD_CHECK_CRC16 | SD_NO_WAIT_BUSY_END | SD_NO_CHECK_CRC7 | SD_RSP_LEN_0
        };
        l.escribir(SD_CFG2, 0xFF, cfg2 | espera_crc);
        anotar_transferencia(&mut l, if leer { SD_TM_AUTO_READ_2 } else { SD_TM_AUTO_WRITE_3 });

        let plazo = c.plazo_ms.max(10_000);
        let armado = self.p.lanzar(&l).and_then(|()| self.p.lanzar_dma(entradas, leer));
        if let Err(f) = armado {
            self.p.frenar();
            return Err(fuera(format!("CMD{}: {}", c.indice, f.texto)));
        }
        let fin = self.p.esperar_fin(plazo);
        if fin != Fin::Bien {
            return Err(self.fallo_bus(c, fin, true));
        }
        // Cola y DMA avisan por separado: se esperan los dos.
        let p = &mut self.p;
        let terminado = espera::hasta(u64::from(plazo) * 1000, || {
            let t = p.leer(SD_TRANSFER);
            t & SD_TRANSFER_ERR != 0 || (t & SD_TRANSFER_END != 0 && p.leer(DMACTL) & DMA_BUSY == 0) || p.ausente
        });
        if !terminado || self.p.leer(SD_TRANSFER) & SD_TRANSFER_ERR != 0 {
            let fin = if terminado { Fin::Error } else { Fin::Plazo };
            return Err(self.fallo_bus(c, fin, true));
        }
        espera::pausa_us(10);
        self.p.avisos();
        controlador::pci::dma::recoger();
        self.registro(c)?;
        Ok(r)
    }

    fn es_larga(c: &Comando, largo: usize) -> bool {
        c.bloques > 1 || largo > BYTES_DEL_MOTOR || matches!(c.indice, 17 | 18 | 24 | 25)
    }

    fn rebotar(&mut self, largo: usize) -> Result<Vec<(u32, u32)>, ErrorBus> {
        if largo > BYTES_DE_REBOTE {
            return Err(fuera(format!("{} bytes no caben en el búfer del lector", largo)));
        }
        let mut entradas = Vec::new();
        let mut hecho = 0;
        while hecho < largo {
            let n = (largo - hecho).min(BYTES_POR_TRAMO);
            entradas.push((self.rebote.bus_en(hecho) as u32, n as u32));
            hecho += n;
        }
        Ok(entradas)
    }

    fn entradas(tramos: &[Tramo]) -> Result<Vec<(u32, u32)>, ErrorBus> {
        tramos
            .iter()
            .map(|t| match (u32::try_from(t.bus), u32::try_from(t.largo)) {
                (Ok(b), Ok(l)) if l != 0 && t.largo <= BYTES_POR_TRAMO && b % 4 == 0 => Ok((b, l)),
                _ => Err(fuera(format!("tramo que el lector no admite: {:#x}, {} bytes", t.bus, t.largo))),
            })
            .collect()
    }

    fn datos(&mut self, c: &Comando, carga: Carga<'_>) -> Result<[u32; 4], ErrorBus> {
        match carga {
            Carga::Nada => self.orden(c),
            Carga::Leer(destino) => {
                self.divisor_de_datos(true);
                let r = if Self::es_larga(c, destino.len()) {
                    self.rebotar(destino.len()).and_then(|e| {
                        let r = self.largo(c, &e, true)?;
                        self.rebote.copiar_de(0, destino);
                        Ok(r)
                    })
                } else {
                    self.leer_corto(c, destino, false).map(|()| [0; 4])
                };
                self.divisor_de_datos(false);
                r
            }
            Carga::Escribir(origen) => {
                if Self::es_larga(c, origen.len()) {
                    let e = self.rebotar(origen.len())?;
                    self.rebote.copiar_a(0, origen);
                    self.largo(c, &e, false)
                } else {
                    self.escribir_corto(c, origen)
                }
            }
            Carga::LeerDma(t) => {
                let e = Self::entradas(t)?;
                self.divisor_de_datos(true);
                let r = self.largo(c, &e, true);
                self.divisor_de_datos(false);
                r
            }
            Carga::EscribirDma(t) => {
                let e = Self::entradas(t)?;
                self.largo(c, &e, false)
            }
        }
    }

    // ---- afinación -----------------------------------------------------------

    fn fase(&mut self, fase: u8, muestreo: bool) {
        let registro = if muestreo { SD_VPCLK1_CTL } else { SD_VPCLK0_CTL };
        self.p.poner(CLK_CTL, CHANGE_CLK, CHANGE_CLK);
        self.p.poner(registro, PHASE_SELECT_MASK, fase);
        self.p.poner(registro, PHASE_NOT_RESET, 0);
        self.p.poner(registro, PHASE_NOT_RESET, PHASE_NOT_RESET);
        self.p.poner(CLK_CTL, CHANGE_CLK, 0);
        self.p.poner(SD_CFG1, SD_ASYNC_FIFO_NOT_RST, 0);
    }

    fn probar_fase(&mut self, orden: u8, fase: u8) -> Result<(), ErrorBus> {
        self.fase(fase, true);
        self.p.poner(SD_CFG3, SD_RSP_80CLK_TIMEOUT_EN, SD_RSP_80CLK_TIMEOUT_EN);
        let c = Comando {
            indice: orden,
            argumento: 0,
            formato: Formato::R1,
            bloque: BYTES_DEL_PATRON,
            bloques: 1,
            detener: false,
            plazo_ms: 100,
        };
        let mut patron = [0u8; BYTES_DEL_PATRON as usize];
        let r = self.leer_corto(&c, &mut patron, true);
        if r.is_err() {
            let p = &mut self.p;
            let _ = espera::hasta(10_000, || p.leer(SD_DATA_STATE) & SD_DATA_IDLE != 0 || p.ausente);
            self.limpiar_error();
        }
        self.p.poner(SD_CFG3, SD_RSP_80CLK_TIMEOUT_EN, 0);
        r
    }

    // ---- presencia y avisos --------------------------------------------------

    /// El RTL8411 comparte la detección entre SD y Memory Stick.
    fn resolver_8411(&mut self, v: u32) -> u32 {
        if !self.p.modelo.es_8411() {
            return v;
        }
        let mut hay = v & (SD_EXIST | MS_EXIST);
        if hay == 0 {
            self.p.poner(CD_PAD_CTL, CD_DISABLE_MASK, CD_ENABLE);
            self.p.poner(EFUSE_CONTENT, 0xE0, 0x00);
            self.tarjeta_resuelta = false;
            return v;
        }
        if self.tarjeta_resuelta {
            return v;
        }
        if hay == SD_EXIST | MS_EXIST && !self.encendida {
            self.p.poner(CARD_PWR_CTL, BPP_POWER_MASK, BPP_POWER_5_PERCENT_ON);
            espera::pausa_ms(100);
            hay = self.p.r.leer32(RTSX_BIPR) & (SD_EXIST | MS_EXIST);
            self.p.poner(CARD_PWR_CTL, BPP_POWER_MASK, BPP_POWER_OFF);
        }
        if hay & MS_EXIST != 0 {
            self.p.poner(EFUSE_CONTENT, 0xE0, 0x40);
            self.p.poner(CD_PAD_CTL, CD_DISABLE_MASK, MS_CD_EN_ONLY);
            self.tarjeta_resuelta = true;
            return v & !SD_EXIST;
        }
        if hay & SD_EXIST != 0 {
            self.p.poner(EFUSE_CONTENT, 0xE0, 0x80);
            self.p.poner(CD_PAD_CTL, CD_DISABLE_MASK, SD_CD_EN_ONLY);
            self.tarjeta_resuelta = true;
        }
        v
    }

    fn sucesos(&mut self) -> Sucesos {
        // Recoge lo pendiente, incluido lo que llegó durante una transferencia.
        self.p.avisos();
        let pendiente = core::mem::take(&mut self.p.pendiente);
        let hubo = u32::from(pendiente.tarjeta || pendiente.sobrecorriente);
        self.interrupciones = self.interrupciones.saturating_add(hubo);
        if pendiente.sobrecorriente && self.encendida {
            if let Some(estados) = self.p.revisar_sobrecorriente() {
                self.sobrecorriente = Some(estados);
                self.cortada = true;
                self.encendida = false;
            }
        }
        if pendiente.tarjeta && matches!(self.p.modelo, Modelo::R5261 | Modelo::R5264) {
            // El firmware puede haber cambiado de opinión sobre SD Express.
            let registro = if self.p.modelo == Modelo::R5261 { RTS5261_FW_STATUS } else { RTS5264_FW_STATUS };
            self.p.ajustes.express = self.p.leer(registro) & RTS5261_EXPRESS_LINK_FAIL_MASK == 0;
        }
        Sucesos {
            cambio_tarjeta: pendiente.tarjeta,
            interrupciones: hubo,
            ..Sucesos::default()
        }
    }
}

impl Anfitrion for Ranura {
    fn nombre(&self) -> String {
        self.nombre.clone()
    }

    fn capacidades(&self) -> Capacidades {
        let a = &self.p.ajustes;
        let mut uhs = sdmmc::uhs::SDR12 | sdmmc::uhs::SDR25;
        if a.sdr50 {
            uhs |= sdmmc::uhs::SDR50;
        }
        if a.sdr104 {
            uhs |= sdmmc::uhs::SDR104;
        }
        let mut tipos = sdmmc::tipos::SD;
        if !a.sin_mmc {
            tipos |= sdmmc::tipos::MMC;
        }
        Capacidades {
            ocr: sdmmc::ocr::V330,
            reloj_min: 250_000,
            reloj_max: 208_000_000,
            cuatro: true,
            ocho: a.ocho,
            alta: true,
            uhs,
            senal_180: true,
            corriente_180: 800,
            bloques: (BYTES_DE_REBOTE / 512) as u32,
            tramos: TRAMOS as u32,
            bytes_tramo: BYTES_POR_TRAMO as u32,
            alineacion: 4,
            cmd12: true,
            cmd23: true,
            extraible: true,
            express: a.express,
            tipos,
            ..Capacidades::default()
        }
    }

    fn describir(&self) -> Vec<String> {
        let a = &self.p.ajustes;
        let mut v = vec![
            format!(
                "{} versión {:#x}, BIPR {:#010x}",
                self.p.modelo.nombre(),
                self.p.version,
                if self.p.ausente { u32::MAX } else { self.p.r.leer32(RTSX_BIPR) }
            ),
            format!(
                "PLL {} MHz, fuerzas {}/{} (1,8/3,3 V), RTD3 {}, ranura invertida {}",
                self.pll, a.fuerza_18, a.fuerza_33, a.rtd3, a.ranura_invertida
            ),
            format!("{} errores de bus, {} avisos de tarjeta", self.errores, self.interrupciones),
        ];
        if let Some((a, b, c)) = self.sobrecorriente {
            v.push(format!("alimentación cortada por sobrecorriente: {:#04x} {:#04x} {:#04x}", a, b, c));
        }
        v
    }

    fn dma(&self) -> Option<Dma> {
        Some(self.dma.clone())
    }

    fn encender(&mut self, ventanas: u32) -> Result<(), Fallo> {
        if ventanas & sdmmc::ocr::V330 == 0 {
            return Err(Fallo::no_soportado("una alimentación distinta de 3,3 V"));
        }
        // La tarjeta necesita un rato sin alimentación antes de volver.
        if let Some(t) = self.apagada_en.take() {
            let pasado = t.transcurrido();
            if pasado < Duracion::desde_ms(100) {
                espera::pausa_ms(100);
            }
        }
        self.cortada = false;
        self.sobrecorriente = None;
        self.p.poner(CARD_SELECT, 0x07, SD_MOD_SEL);
        self.p.poner(CARD_SHARE_MODE, CARD_SHARE_MASK, CARD_SHARE_48_SD);
        self.p.poner(CARD_CLK_EN, SD_CLK_EN, SD_CLK_EN);
        self.p.poner_patas(true);
        self.p.alimentar();
        self.encendida = true;
        espera::pausa_ms(1);
        self.p.poner(CARD_OE, SD_OUTPUT_EN, SD_OUTPUT_EN);
        self.modo(Modo::Antiguo)?;
        self.ancho(Ancho::Uno)?;
        self.p.voltaje_de_senal(false);
        // Al menos 74 ciclos de reloj antes de la primera orden.
        self.reloj(400_000)?;
        self.p.poner(SD_BUS_STAT, SD_CLK_TOGGLE_EN, SD_CLK_TOGGLE_EN);
        espera::pausa_ms(2);
        self.p.poner(SD_BUS_STAT, SD_CLK_TOGGLE_EN, 0);
        self.p.comprobar("al alimentar la tarjeta")
    }

    fn apagar(&mut self) -> Result<(), Fallo> {
        if self.p.ausente {
            return Ok(());
        }
        self.p.poner(CARD_CLK_EN, SD_CLK_EN, 0);
        self.p.poner(CARD_OE, SD_OUTPUT_EN, 0);
        self.p.cortar_alimentacion();
        self.p.poner_patas(false);
        if self.encendida {
            self.apagada_en = Some(Instante::ahora());
        }
        self.encendida = false;
        self.p.comprobar("al apagar la ranura")
    }

    fn reloj(&mut self, hz: u32) -> Result<u32, Fallo> {
        if hz == 0 {
            self.p.poner(SD_BUS_STAT, 0xFF, SD_CLK_FORCE_STOP);
            self.p.comprobar("al parar el reloj")?;
            self.hz = 0;
            return Ok(0);
        }
        self.p.poner(SD_BUS_STAT, SD_CLK_TOGGLE_EN | SD_CLK_FORCE_STOP, 0);
        let ritmo = self.ritmo();
        let real = self.p.cambiar_reloj(hz, ritmo, &mut self.pll)?;
        self.hz = hz;
        Ok(real)
    }

    fn ancho(&mut self, ancho: Ancho) -> Result<(), Fallo> {
        let v = match ancho {
            Ancho::Uno => SD_BUS_WIDTH_1BIT,
            Ancho::Cuatro => SD_BUS_WIDTH_4BIT,
            Ancho::Ocho if self.p.ajustes.ocho => SD_BUS_WIDTH_8BIT,
            Ancho::Ocho => return Err(Fallo::no_soportado("ocho líneas en este lector")),
        };
        self.p.poner(SD_CFG1, 0x03, v);
        self.p.comprobar("al cambiar el ancho del bus")
    }

    fn modo(&mut self, modo: Modo) -> Result<(), Fallo> {
        if matches!(modo, Modo::Hs200 | Modo::Hs400 | Modo::Hs400Es | Modo::Ddr52 | Modo::Ddr50) {
            return Err(Fallo::no_soportado("esa temporización en un lector Realtek"));
        }
        let mut l = Lote::default();
        let fuente = |l: &mut Lote, v: u8| {
            l.escribir(CLK_CTL, CLK_LOW_FREQ, CLK_LOW_FREQ);
            l.escribir(CARD_CLK_SOURCE, 0xFF, v);
            l.escribir(CLK_CTL, CLK_LOW_FREQ, 0);
        };
        let lenta = CRC_FIX_CLK | SD30_VAR_CLK0 | SAMPLE_VAR_CLK1;
        match modo {
            Modo::Sdr50 | Modo::Sdr104 => {
                l.escribir(SD_CFG1, SD_MODE_SELECT_MASK | SD_ASYNC_FIFO_NOT_RST, SD_30_MODE | SD_ASYNC_FIFO_NOT_RST);
                fuente(&mut l, CRC_VAR_CLK0 | SD30_FIX_CLK | SAMPLE_VAR_CLK1);
            }
            Modo::SdAlta | Modo::MmcAlta => {
                l.escribir(SD_CFG1, SD_MODE_SELECT_MASK, SD_20_MODE);
                fuente(&mut l, lenta);
                l.escribir(SD_PUSH_POINT_CTL, SD20_TX_SEL_MASK, SD20_TX_14_AHEAD);
                l.escribir(SD_SAMPLE_POINT_CTL, SD20_RX_SEL_MASK, SD20_RX_14_DELAY);
            }
            _ => {
                l.escribir(SD_CFG1, SD_MODE_SELECT_MASK, SD_20_MODE);
                fuente(&mut l, lenta);
                l.escribir(SD_PUSH_POINT_CTL, 0xFF, 0);
                l.escribir(SD_SAMPLE_POINT_CTL, SD20_RX_SEL_MASK, SD20_RX_POS_EDGE);
            }
        }
        let fin = self.p.mandar(&l, 100);
        if fin != Fin::Bien {
            return Err(Fallo::protocolo(format!("el lector no tomó la temporización {}: {:?}", modo.nombre(), fin)));
        }
        self.modo = modo;
        self.p.comprobar("al cambiar la temporización")
    }

    fn senal(&mut self, senal: Senal) -> Result<(), Fallo> {
        let bajo = match senal {
            Senal::V330 => false,
            Senal::V180 => true,
            Senal::V120 => return Err(Fallo::no_soportado("señales a 1,2 V")),
        };
        self.p.voltaje_de_senal(bajo);
        let r = self.p.comprobar("al cambiar el voltaje de las señales");
        if r.is_err() {
            self.p.poner(SD_BUS_STAT, SD_CLK_TOGGLE_EN | SD_CLK_FORCE_STOP, 0);
        }
        r
    }

    fn ocupada(&mut self) -> Option<bool> {
        self.p.poner(SD_BUS_STAT, SD_CLK_TOGGLE_EN | SD_CLK_FORCE_STOP, SD_CLK_TOGGLE_EN);
        espera::pausa_ms(1);
        let estado = self.p.leer(SD_BUS_STAT);
        self.p.poner(SD_BUS_STAT, SD_CLK_TOGGLE_EN | SD_CLK_FORCE_STOP, 0);
        if self.p.ausente {
            return None;
        }
        Some(estado & SD_DAT0_STATUS == 0)
    }

    fn ejecutar(&mut self, c: &Comando, carga: Carga<'_>) -> Result<[u32; 4], ErrorBus> {
        if self.p.ausente {
            return Err(fuera(String::from("el lector ya no está")));
        }
        if let Some((a, b, d)) = self.sobrecorriente
            && self.cortada
        {
            return Err(fuera(format!("alimentación cortada por sobrecorriente ({:#04x} {:#04x} {:#04x})", a, b, d)));
        }
        if !self.presente() {
            return Err(ErrorBus::nuevo(Clase::SinTarjeta, format!("CMD{}: no hay tarjeta", c.indice)));
        }
        let r = self.datos(c, carga)?;
        if c.detener && c.bloques > 1 {
            let parar = Comando { indice: 12, argumento: 0, formato: Formato::R1b, bloques: 0, bloque: 0, detener: false, ..*c };
            self.orden(&parar)?;
        }
        Ok(r)
    }

    fn afinar(&mut self, orden: u8, modo: Modo, _ancho: Ancho) -> Result<(), ErrorBus> {
        let envio = match modo {
            Modo::Sdr104 => self.p.ajustes.fase_sdr104,
            Modo::Sdr50 => self.p.ajustes.fase_sdr50,
            _ => return Ok(()),
        };
        if orden != AFINAR_SD {
            return Err(fuera(format!("afinar con CMD{} en un lector Realtek", orden)));
        }
        self.fase(envio, false);
        let mut comun = u32::MAX;
        for _ in 0..VUELTAS_DE_AFINACION {
            let mut mapa = 0u32;
            for fase in 0..FASES {
                match self.probar_fase(orden, fase as u8) {
                    Ok(()) => mapa |= 1 << fase,
                    Err(e) if matches!(e.clase, Clase::SinTarjeta | Clase::Anfitrion) => return Err(e),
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
        self.fase(fase, true);
        self.p.comprobar("la afinación").map_err(|f| fuera(f.texto))
    }

    fn recuperar(&mut self) -> Result<(), Fallo> {
        if self.p.ausente {
            return Err(Fallo::nuevo(Causa::Ausente, "el lector ya no está"));
        }
        self.p.frenar();
        self.limpiar_error();
        let p = &mut self.p;
        let libre = espera::hasta(10_000, || p.leer(SD_DATA_STATE) & SD_DATA_IDLE != 0 || p.ausente);
        self.p.comprobar("al recuperar el lector")?;
        if !libre {
            return Err(Fallo::plazo("que el motor SD quede libre"));
        }
        Ok(())
    }

    fn presente(&mut self) -> bool {
        if self.p.ausente {
            return false;
        }
        let v = self.p.r.leer32(RTSX_BIPR);
        if v == u32::MAX {
            self.p.ausente = true;
            return false;
        }
        self.resolver_8411(v) & SD_EXIST != 0
    }

    fn protegida(&mut self) -> bool {
        !self.p.ausente && self.p.r.leer32(RTSX_BIPR) & SD_WRITE_PROTECT != 0
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Sucesos {
        let s = self.sucesos();
        // Si no se puede confirmar, el siguiente sondeo lo recoge igual.
        let _ = self.vectores.confirmar(0);
        s
    }

    fn revisar(&mut self) -> Sucesos {
        self.sucesos()
    }

    fn express(&mut self, _senal_120: bool) -> Result<bool, Fallo> {
        if !self.p.ajustes.express || self.protegida() {
            return Ok(false);
        }
        self.p.ceder_a_express();
        self.p.comprobar("al pasar la tarjeta a PCIe")?;
        Ok(true)
    }

    fn suspender(&mut self) -> Vec<String> {
        self.p.dormir();
        match self.p.comprobar("al dormir el lector") {
            Ok(()) => Vec::new(),
            Err(f) => vec![f.texto],
        }
    }

    fn reanudar(&mut self) -> Result<Vec<String>, Fallo> {
        self.p.ausente = false;
        self.pll = 0;
        self.en_reposo = false;
        self.encendida = false;
        self.tarjeta_resuelta = false;
        self.p.despertar();
        self.p.comprobar("al despertar el lector")?;
        Ok(Vec::new())
    }

    fn reposar(&mut self, si: bool) {
        if si == self.en_reposo || self.p.ausente {
            return;
        }
        self.en_reposo = si;
        self.p.parpadeo(!si);
        self.p.reposo_del_enlace(si);
    }

    fn ausente(&self) -> bool {
        self.p.ausente
    }
}
