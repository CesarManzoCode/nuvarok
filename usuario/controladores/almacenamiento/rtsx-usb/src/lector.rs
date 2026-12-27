//! El lector por USB: registros por el punto de control, colas de órdenes y
//! datos por los puntos bulk, arranque y reloj.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use controlador::buses::usb::{AparatoUsb, Pedido, TipoPunto, tipo};
use controlador::espera;
use controlador::{Causa, Fallo};

use crate::registros::*;

/// Plazo de una petición corta.
const PLAZO_CORTO: u32 = 100;

/// Órdenes para registros, en el formato del lector.
pub struct Lote {
    bytes: Vec<u8>,
    ordenes: usize,
    respuestas: usize,
}

impl Lote {
    pub fn nuevo() -> Lote {
        let mut bytes = vec![0u8; ENCABEZADO];
        bytes[..4].copy_from_slice(&MARCA);
        bytes[4] = PAQUETE_LOTE;
        Lote { bytes, ordenes: 0, respuestas: 0 }
    }

    fn anotar(&mut self, clase: u8, registro: u16, mascara: u8, dato: u8) {
        let [alto, bajo] = registro.to_be_bytes();
        self.bytes.extend_from_slice(&[(clase << 6) | (alto & 0x3F), bajo, mascara, dato]);
        self.ordenes += 1;
        if clase != ESCRIBIR_REGISTRO {
            self.respuestas += 1;
        }
    }

    pub fn escribir(&mut self, registro: u16, mascara: u8, dato: u8) {
        self.anotar(ESCRIBIR_REGISTRO, registro, mascara, dato);
    }

    pub fn comprobar(&mut self, registro: u16, mascara: u8, dato: u8) {
        self.anotar(COMPROBAR_REGISTRO, registro, mascara, dato);
    }

    pub fn leer(&mut self, registro: u16) {
        self.anotar(LEER_REGISTRO, registro, 0, 0);
    }

    /// Bytes que contesta el lector: uno por lectura o comprobación.
    pub fn respuestas(&self) -> usize {
        self.respuestas
    }
}

/// Encapsulado del chip: cambia las resistencias de las patas.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Encapsulado {
    Qfn24,
    Lqfp48,
}

pub struct Lector {
    pub usb: Box<dyn AparatoUsb>,
    salida: u8,
    entrada: u8,
    pub encapsulado: Encapsulado,
    pub version: u8,
    pub es_5179: bool,
}

impl Lector {
    pub fn nuevo(usb: Box<dyn AparatoUsb>) -> Result<Lector, Fallo> {
        let interfaces = usb.interfaces();
        let interfaz = interfaces.first().ok_or_else(|| Fallo::protocolo("el lector no muestra su interfaz"))?;
        let salida = interfaz.punto(TipoPunto::Bulk, false).map(|p| p.direccion);
        let entrada = interfaz.punto(TipoPunto::Bulk, true).map(|p| p.direccion);
        let (Some(salida), Some(entrada)) = (salida, entrada) else {
            return Err(Fallo::protocolo("al lector le faltan los puntos bulk"));
        };
        Ok(Lector { usb, salida, entrada, encapsulado: Encapsulado::Qfn24, version: 0, es_5179: false })
    }

    // ---- registros por el punto de control -----------------------------------

    fn pedido(operacion: u16, registro: u16, indice: u16) -> Pedido {
        Pedido {
            tipo: tipo::FABRICANTE | tipo::APARATO,
            pedido: PEDIDO_REGISTRO,
            valor: (registro | operacion).swap_bytes(),
            indice,
        }
    }

    pub fn ep0_poner(&self, registro: u16, mascara: u8, dato: u8) -> Result<(), Fallo> {
        let indice = u16::from(mascara) | u16::from(dato) << 8;
        self.usb.control_salida(Self::pedido(EP0_ESCRIBIR, registro, indice), &[], PLAZO_CORTO)
    }

    pub fn ep0_leer(&self, registro: u16) -> Result<u8, Fallo> {
        let mut b = [0u8; 1];
        let n = self.usb.control_entrada(Self::pedido(EP0_LEER, registro, 0), &mut b, PLAZO_CORTO)?;
        if n != 1 {
            return Err(Fallo::protocolo(format!("el registro {:#06x} contestó {} bytes", registro, n)));
        }
        Ok(b[0])
    }

    // ---- colas -----------------------------------------------------------------

    pub fn limpiar_automata(&self) -> Result<(), Fallo> {
        self.ep0_poner(SFSM_ED, 0xF8, 0xF8)
    }

    pub fn limpiar_dma(&self) -> Result<(), Fallo> {
        self.ep0_poner(MC_FIFO_CTL, FIFO_FLUSH, FIFO_FLUSH)?;
        self.ep0_poner(MC_DMA_RST, DMA_RESET, DMA_RESET)
    }

    /// Manda la cola con las etapas que van detrás.
    pub fn mandar(&self, lote: &mut Lote, etapas: u8, plazo_ms: u32) -> Result<(), Fallo> {
        if lote.bytes.len() > BYTES_DE_LOTE {
            return Err(Fallo::protocolo("la cola del lector no da para tantas órdenes"));
        }
        let [alto, bajo] = (lote.ordenes as u16).to_be_bytes();
        lote.bytes[5] = alto;
        lote.bytes[6] = bajo;
        lote.bytes[7] = etapas;
        let r = self.usb.escribir(self.salida, &lote.bytes, plazo_ms.max(600));
        if r.is_err() {
            let _ = self.limpiar_automata();
        }
        r
    }

    /// Lee la respuesta de una cola: `largo` bytes (el lector manda de a 4).
    pub fn respuesta(&self, largo: usize, plazo_ms: u32) -> Result<Vec<u8>, Fallo> {
        let mut b = vec![0u8; largo.max(1).div_ceil(4) * 4];
        let n = self.usb.leer(self.entrada, &mut b, plazo_ms.max(600))?;
        if n < largo {
            return Err(Fallo::protocolo(format!("el lector contestó {} de {} bytes", n, largo)));
        }
        b.truncate(largo);
        Ok(b)
    }

    /// Una cola con respuesta.
    pub fn consultar(&self, mut lote: Lote, plazo_ms: u32) -> Result<Vec<u8>, Fallo> {
        let n = lote.respuestas();
        self.mandar(&mut lote, ETAPA_RESPUESTA, plazo_ms)?;
        self.respuesta(n, plazo_ms)
    }

    /// Una cola sin respuesta.
    pub fn ordenar(&self, mut lote: Lote) -> Result<(), Fallo> {
        self.mandar(&mut lote, 0, PLAZO_CORTO)
    }

    pub fn poner(&self, registro: u16, mascara: u8, dato: u8) -> Result<(), Fallo> {
        let mut l = Lote::nuevo();
        l.escribir(registro, mascara, dato);
        self.ordenar(l)
    }

    pub fn leer(&self, registro: u16) -> Result<u8, Fallo> {
        let mut l = Lote::nuevo();
        l.leer(registro);
        Ok(self.consultar(l, PLAZO_CORTO)?[0])
    }

    // ---- la memoria del motor SD -----------------------------------------------

    fn encabezado_seguido(clase: u8, registro: u16, largo: u16, etapas: u8) -> Vec<u8> {
        let mut b = vec![0u8; DATOS_DE_ESCRITURA_SEGUIDA];
        b[..4].copy_from_slice(&MARCA);
        b[4] = clase;
        [b[5], b[6]] = largo.to_be_bytes();
        b[7] = etapas;
        [b[8], b[9]] = registro.to_be_bytes();
        b
    }

    /// Lee `destino.len()` bytes (512 como mucho) de la memoria de ida y vuelta.
    pub fn leer_memoria(&self, destino: &mut [u8]) -> Result<(), Fallo> {
        let n = destino.len().min(512);
        let parejo = n & !3;
        if parejo != 0 {
            let e = Self::encabezado_seguido(PAQUETE_LECTURA_SEGUIDA, PPBUF_BASE2, parejo as u16, ETAPA_RESPUESTA);
            self.usb.escribir(self.salida, &e, 600)?;
            let leido = self.usb.leer(self.entrada, &mut destino[..parejo], 600)?;
            if leido != parejo {
                return Err(Fallo::protocolo(format!("la memoria del lector dio {} de {} bytes", leido, parejo)));
            }
        }
        for i in parejo..n {
            destino[i] = self.leer(PPBUF_BASE2 + i as u16)?;
        }
        Ok(())
    }

    pub fn escribir_memoria(&self, datos: &[u8]) -> Result<(), Fallo> {
        let n = datos.len().min(512);
        let mut e = Self::encabezado_seguido(PAQUETE_ESCRITURA_SEGUIDA, PPBUF_BASE2, n as u16, 0);
        e.extend_from_slice(&datos[..n]);
        e.resize(e.len().div_ceil(4) * 4, 0);
        self.usb.escribir(self.salida, &e, 600)
    }

    pub fn recibir(&self, destino: &mut [u8], plazo_ms: u32) -> Result<(), Fallo> {
        let mut hecho = 0;
        while hecho < destino.len() {
            let n = self.usb.leer(self.entrada, &mut destino[hecho..], plazo_ms)?;
            if n == 0 {
                return Err(Fallo::protocolo(format!("el lector cortó los datos en {} de {} bytes", hecho, destino.len())));
            }
            hecho += n;
        }
        Ok(())
    }

    pub fn enviar(&self, datos: &[u8], plazo_ms: u32) -> Result<(), Fallo> {
        self.usb.escribir(self.salida, datos, plazo_ms)
    }

    /// Quita el rechazo de los puntos tras un fallo.
    pub fn despejar(&self) -> Result<(), Fallo> {
        self.usb.despejar(self.salida)?;
        self.usb.despejar(self.entrada)
    }

    // ---- estado, arranque y reloj ----------------------------------------------

    /// Detección, seguro y sobrecorriente.
    pub fn estado(&self) -> Result<u16, Fallo> {
        let mut l = Lote::nuevo();
        l.leer(CARD_EXIST);
        l.leer(OCPSTAT);
        let r = self.consultar(l, PLAZO_CORTO)?;
        Ok(u16::from((r[0] >> 2) & 0x0F) | u16::from(r[1] & 0x03) << 4)
    }

    fn phy_escribir(&self, direccion: u8, valor: u8) -> Result<(), Fallo> {
        let mut l = Lote::nuevo();
        l.escribir(HS_VSTAIN, 0xFF, valor);
        for mitad in [direccion & 0x0F, direccion >> 4] {
            l.escribir(HS_VCONTROL, 0xFF, mitad);
            l.escribir(HS_VLOADM, 0xFF, 0x00);
            l.escribir(HS_VLOADM, 0xFF, 0x00);
            l.escribir(HS_VLOADM, 0xFF, 0x01);
        }
        self.ordenar(l)
    }

    /// Reconoce el chip y lo deja listo.
    pub fn arrancar(&mut self) -> Result<(), Fallo> {
        self.limpiar_automata()?;
        self.poner(FPDCTL, SSC_POWER_MASK, SSC_POWER_ON)?;
        espera::pausa_us(200);
        self.poner(CLK_DIV, CLK_CHANGE, 0)?;
        self.version = self.leer(HW_VERSION)? & HW_VER_MASK;
        self.encapsulado = if self.leer(CARD_SHARE_MODE)? & CARD_SHARE_LQFP_SEL != 0 {
            Encapsulado::Lqfp48
        } else {
            Encapsulado::Qfn24
        };
        self.es_5179 = self.leer(CFG_MODE_1)? & RTS5179 != 0;
        self.reiniciar_chip()
    }

    /// Los valores de partida del chip; hace falta también al volver del sueño.
    pub fn reiniciar_chip(&mut self) -> Result<(), Fallo> {
        let mut l = Lote::nuevo();
        if self.encapsulado == Encapsulado::Lqfp48 {
            l.escribir(CARD_PWR_CTL, LDO3318_PWR_MASK, LDO_SUSPEND);
            l.escribir(CARD_PWR_CTL, FORCE_LDO_POWERB, FORCE_LDO_POWERB);
            l.escribir(CARD_PULL_CTL1, 0x30, 0x10);
            l.escribir(CARD_PULL_CTL5, 0x03, 0x01);
            l.escribir(CARD_PULL_CTL6, 0x0C, 0x04);
        }
        l.escribir(SYS_DUMMY0, NYET_MASK, NYET_EN);
        l.escribir(CD_DEGLITCH_WIDTH, 0xFF, 0x08);
        l.escribir(CD_DEGLITCH_EN, XD_CD_DEGLITCH_EN, 0);
        l.escribir(SD30_DRIVE_SEL, SD30_DRIVE_MASK, DRIVER_TYPE_D);
        l.escribir(CARD_DRIVE_SEL, SD20_DRIVE_MASK, 0);
        l.escribir(LDO_POWER_CFG, 0xE0, 0);
        if self.es_5179 {
            l.escribir(CARD_PULL_CTL5, 0x03, 0x01);
        }
        l.escribir(CARD_DMA1_CTL, EXTEND_DMA1_ASYNC_SIGNAL, EXTEND_DMA1_ASYNC_SIGNAL);
        l.escribir(CARD_INT_PEND, CARD_INTS, CARD_INTS);
        self.ordenar(l)?;
        // Sobrecorriente.
        self.poner(OCPCTL, MS_OCP_DETECT_EN, MS_OCP_DETECT_EN)?;
        self.poner(OCPPARA1, 0xF0, 0x50)?;
        self.poner(OCPPARA2, 0x07, 0x03)?;
        // Sin cristal hay que ajustar el PHY de USB.
        let modo = self.leer(CFG_MODE)?;
        if modo & XTAL_FREE != 0 || modo & CLK_MODE_MASK == CLK_MODE_NON_XTAL {
            self.phy_escribir(0xC2, 0x7C)?;
        }
        Ok(())
    }

    /// Programa el PLL a `mhz` (el reloj interno) con esa profundidad de
    /// espectro ensanchado.
    pub fn pll(&self, mhz: u32, profundidad: u8, doble: bool, fases: bool) -> Result<(), Fallo> {
        let mut n = mhz.saturating_sub(2);
        if mhz <= 2 || n > MAX_DIV_N {
            return Err(Fallo::protocolo(format!("el PLL del lector no da {} MHz", mhz)));
        }
        let mcu = (60 / mhz + 3).min(15) as u8;
        // 0, 1 y 2 dividen por 1, 2 y 4.
        let mut divisor = 0u8;
        while n < MIN_DIV_N && divisor < 2 {
            n = (n + 2) * 2 - 2;
            divisor += 1;
        }
        let mut ensanche = profundidad;
        if doble && ensanche > 1 {
            ensanche -= 1;
        }
        if divisor > 0 {
            ensanche = if ensanche > divisor - 1 { ensanche - (divisor - 1) } else { SSC_DEPTH_2M };
        }
        let mut l = Lote::nuevo();
        l.escribir(CLK_DIV, CLK_CHANGE, CLK_CHANGE);
        l.escribir(CLK_DIV, 0x3F, (divisor << 4) | mcu);
        l.escribir(SSC_CTL1, SSC_RSTB, 0);
        l.escribir(SSC_CTL2, SSC_DEPTH_MASK, ensanche);
        l.escribir(SSC_DIV_N_0, 0xFF, n as u8);
        l.escribir(SSC_CTL1, SSC_RSTB, SSC_RSTB);
        if fases {
            l.escribir(SD_VPCLK0_CTL, PHASE_NOT_RESET, 0);
            l.escribir(SD_VPCLK0_CTL, PHASE_NOT_RESET, PHASE_NOT_RESET);
        }
        self.mandar(&mut l, 0, 2000)?;
        self.poner(SSC_CTL1, 0xFF, SSC_RSTB | SSC_8X_EN | SSC_SEL_4M)?;
        espera::pausa_us(100);
        self.poner(CLK_DIV, CLK_CHANGE, 0)
    }

    pub fn describir_chip(&self) -> String {
        let (fabricante, producto) = (self.usb.fabricante(), self.usb.producto());
        format!(
            "{:04x}:{:04x} versión {:#x}, {:?}{}",
            fabricante,
            producto,
            self.version,
            self.encapsulado,
            if self.es_5179 { ", RTS5179" } else { "" }
        )
    }

    /// `true` si el fallo es porque el lector ya no está.
    pub fn desenchufado(&self, f: &Fallo) -> bool {
        f.causa == Causa::Ausente || self.usb.ausente()
    }
}
