//! El acceso al MT76x2 por sus dos buses: registros, órdenes al MCU (formato
//! «inband»), envío y recepción de tramas.
//!
//! Los registros «CFG» (control de energía y reloj) van en USB por un pedido
//! aparte y en PCIe en el BAR a partir de 0x10000.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use controlador::buses::usb::{AparatoUsb, Pedido, tipo};
use controlador::familias::wifi::{Acceso, ErrorTx};
use controlador::pci::{Dma, Registros, Vectores};
use controlador::{Avisos, Causa, Con, Fallo};
use mediatek_wifi::anillos::{Envios, Recepciones};
use mediatek_wifi::pcie::Pcie;
use mediatek_wifi::registros::{Bus, esperar};
use mediatek_wifi::usb::Usb;

use crate::regs as r;

/// El puerto del MCU en la cabecera de envío.
const PUERTO_MCU: u32 = 2 << 27;
/// La cabecera es una orden.
const ES_ORDEN: u32 = 1 << 30;
/// La trama es 802.11 y va sin IV puesto por el equipo.
pub const INFO_80211: u32 = 1 << 19;
pub const INFO_SIN_IV: u32 = 1 << 24;
/// La cola del planificador: EDCA.
pub const INFO_EDCA: u32 = 2 << 25;
/// Plazo de una respuesta del MCU.
const PLAZO_MCU_US: u64 = 1_000_000;
const AVISO_RX: u32 = 1;
const AVISO_TX: u32 = 2;
/// Trozos de firmware por USB.
const CABECERA_FCE: usize = 4;

/// La cola del chip de cada acceso (Fondo, Normal, Video, Voz).
pub fn cola_de(a: Acceso) -> usize {
    [1, 0, 2, 3][a as usize]
}

/// Lo recogido tras un aviso: cada trama con su RXWI delante.
#[derive(Default)]
pub struct Llegada {
    pub tramas: Vec<Vec<u8>>,
    pub hay_lugar: u8,
    pub quedan: bool,
}

pub trait Medio: Bus + Send + 'static {
    fn es_usb(&self) -> bool;
    fn cfg_leer(&mut self, registro: u32) -> u32;
    fn cfg_escribir(&mut self, registro: u32, valor: u32);
    /// Una orden al MCU; con `esperar` se aguarda su confirmación.
    fn orden(&mut self, orden: u8, datos: &[u8], esperar: bool) -> Result<(), Fallo>;
    /// `trama`: el TXWI y la trama ya rellenada; `info`: las marcas de la cabecera.
    fn transmitir(&mut self, trama: &[u8], info: u32, acceso: Acceso) -> Result<(), ErrorTx>;
    fn recoger(&mut self, numero: u32) -> Llegada;
    fn hay_pendientes(&self) -> bool;
    /// Carga el parche de ROM (si hace falta) y el firmware.
    fn cargar(&mut self, parche: &[u8], firmware: &[u8], revision: u16, chip: u16) -> Result<(), Fallo>;
    /// Arranca el movimiento de datos.
    fn abrir_dma(&mut self) -> Result<(), Fallo>;
    /// Carga el firmware de un MT76x0 (sin parche de ROM).
    fn cargar0(&mut self, firmware: &[u8], chip: u16) -> Result<(), Fallo>;
    /// Un registro de la radio del MT76x0 (banco<<16 | registro).
    fn rf_escribir(&mut self, registro: u32, valor: u8) -> Result<(), Fallo>;
    fn rf_leer(&mut self, registro: u32) -> Result<u8, Fallo>;
    fn detener(&mut self);
    fn presente(&mut self) -> bool;
    fn despertar_bus(&mut self) -> Result<(), Fallo>;
    fn resumen(&mut self) -> String;
}

fn le32(d: &[u8], o: usize) -> u32 {
    mediatek_wifi::bytes::le32(d, o).unwrap_or(0)
}

/// Comprueba la forma de los dos archivos y da los tramos del firmware (ILM, DLM).
fn partir<'a>(parche: &'a [u8], firmware: &'a [u8]) -> Result<(&'a [u8], &'a [u8], &'a [u8]), Fallo> {
    let cuerpo = parche.get(30..).filter(|c| !c.is_empty()).ok_or_else(|| Fallo::protocolo("el parche de ROM está truncado"))?;
    let ilm = le32(firmware, 0) as usize;
    let dlm = le32(firmware, 4) as usize;
    let fin = ilm.checked_add(dlm).and_then(|n| n.checked_add(32));
    if fin != Some(firmware.len()) || ilm == 0 {
        return Err(Fallo::protocolo("los largos de la cabecera del firmware no cuadran con el archivo"));
    }
    let resto = &firmware[32..];
    Ok((cuerpo, &resto[..ilm], &resto[ilm..]))
}

/// La parte de los vectores del firmware del MT76x0.
const IVB: usize = 0x40;
const MEMORIA_RF: u32 = 0x8000_0000;
/// El acceso a la radio por registros (PCIe).
const RF_CSR: u32 = 0x500;
const RF_CSR_ESCRIBIR: u32 = 1 << 30;
const RF_CSR_EN_MARCHA: u32 = 1 << 31;

/// El banco y el registro en la posición del acceso por registros.
fn rf_csr(registro: u32) -> Result<u32, Fallo> {
    let (banco, n) = (registro >> 16, registro & 0xffff);
    if banco > 7 || n > 127 {
        return Err(Fallo::protocolo(format!("registro de radio fuera de rango: banco {} registro {}", banco, n)));
    }
    Ok(banco << 15 | n << 8)
}

/// Los dos tramos (instrucciones y datos) de un firmware del MT76x0.
fn partir0(firmware: &[u8]) -> Result<(&[u8], &[u8]), Fallo> {
    let ilm = le32(firmware, 0) as usize;
    let dlm = le32(firmware, 4) as usize;
    let fin = ilm.checked_add(dlm).and_then(|n| n.checked_add(32));
    if fin != Some(firmware.len()) || ilm <= IVB {
        return Err(Fallo::protocolo("los largos de la cabecera del firmware no cuadran con el archivo"));
    }
    let resto = &firmware[32..];
    Ok((&resto[..ilm], &resto[ilm..]))
}

/// Dónde se comprueba que el parche quedó puesto, según la revisión.
fn marca_del_parche(revision: u16) -> (u32, u32) {
    if revision >= 0x22 { (r::MCU_CLOCK_CTL, 1) } else { (r::MCU_COM_REG0, 2) }
}

// --- PCIe ---------------------------------------------------------------------------

const ANILLO_TX: u32 = 0x300;
const ANILLO_RX: u32 = 0x3c0;
const COLA_MCU: u32 = 8;
const TAM_TX: usize = 4096;
const TAM_RX: usize = 2048;
const TANDA: usize = 128;

fn identidad(_r: &Registros, registro: u32) -> Option<usize> {
    Some(registro as usize)
}

pub struct Tarjeta {
    pcie: Pcie,
    vectores: Vectores,
    datos: [Envios; 4],
    mcu: Envios,
    rx_datos: Recepciones,
    rx_mcu: Recepciones,
    pendientes: VecDeque<Vec<u8>>,
    secuencia: u8,
    esperando: u8,
}

impl Tarjeta {
    pub fn abrir(aparato: Aparato, avisos: &Avisos) -> Result<Tarjeta, Fallo> {
        let pcie = Pcie::abrir(aparato, 0xa_0000, identidad)?;
        let vectores = Vectores::pedir(&pcie.aparato, avisos, 0, 1, 1).con("pedir la interrupción")?;
        let dma = Dma::nuevo(&pcie.aparato, 32).con("preparar el DMA")?;
        let tx = |n: usize, cola: u32| Envios::nuevo(&dma, n, TAM_TX, ANILLO_TX + cola * 16);
        Ok(Tarjeta {
            datos: [tx(128, 0)?, tx(128, 1)?, tx(128, 2)?, tx(128, 3)?],
            mcu: tx(16, COLA_MCU)?,
            rx_datos: Recepciones::nuevo(&dma, 256, TAM_RX, ANILLO_RX)?,
            rx_mcu: Recepciones::nuevo(&dma, 32, TAM_RX, ANILLO_RX + 16)?,
            pcie,
            vectores,
            pendientes: VecDeque::new(),
            secuencia: 0,
            esperando: 0,
        })
    }

    fn vaciar_datos(&mut self) {
        while self.pendientes.len() < 512 {
            let Some(p) = self.rx_datos.siguiente() else { break };
            self.pendientes.push_back(p);
        }
        self.rx_datos.empujar(&mut self.pcie);
    }

    /// Copia `datos` a la memoria del MCU a través de la ventana del BAR.
    fn copiar(&mut self, destino: u32, datos: &[u8]) {
        for (i, c) in datos.chunks(4).enumerate() {
            let mut p = [0u8; 4];
            p[..c.len()].copy_from_slice(c);
            self.pcie.escribir(destino + (i * 4) as u32, u32::from_le_bytes(p));
        }
    }
}

impl Bus for Tarjeta {
    fn leer(&mut self, registro: u32) -> u32 {
        self.pcie.leer(registro)
    }

    fn escribir(&mut self, registro: u32, valor: u32) {
        self.pcie.escribir(registro, valor);
    }

    fn ausente(&self) -> bool {
        self.pcie.ausente()
    }

    fn fallo(&self) -> Option<String> {
        self.pcie.fallo()
    }
}

impl Medio for Tarjeta {
    fn es_usb(&self) -> bool {
        false
    }

    fn cfg_leer(&mut self, registro: u32) -> u32 {
        self.pcie.leer(0x1_0000 | registro)
    }

    fn cfg_escribir(&mut self, registro: u32, valor: u32) {
        self.pcie.escribir(0x1_0000 | registro, valor);
    }

    fn orden(&mut self, orden: u8, datos: &[u8], esperar_respuesta: bool) -> Result<(), Fallo> {
        self.secuencia = self.secuencia % 15 + 1;
        let secuencia = self.secuencia;
        let info = ES_ORDEN | u32::from(orden) << 20 | u32::from(secuencia) << 16 | PUERTO_MCU | datos.len() as u32;
        self.mcu.recuperar(&mut self.pcie);
        if !self.mcu.poner_con(info, datos) {
            return Err(Fallo::nuevo(Causa::Lleno, "el anillo de órdenes está lleno"));
        }
        self.mcu.empujar(&mut self.pcie);
        if !esperar_respuesta {
            return Ok(());
        }
        let hasta = crate::chip::ahora().saturating_add(PLAZO_MCU_US as i64 * 1000);
        loop {
            while let Some((_, info)) = self.rx_mcu.siguiente_con() {
                self.rx_mcu.empujar(&mut self.pcie);
                if info >> 16 & 0xf == u32::from(secuencia) {
                    return Ok(());
                }
            }
            self.vaciar_datos();
            if crate::chip::ahora() >= hasta || !self.pcie.comprobar_presencia() {
                return Err(Fallo::nuevo(Causa::PlazoVencido, format!("el MCU no contestó la orden {:#04x}", orden)));
            }
            controlador::espera::pausa_us(20);
        }
    }

    fn transmitir(&mut self, trama: &[u8], info: u32, acceso: Acceso) -> Result<(), ErrorTx> {
        let n = cola_de(acceso);
        self.datos[n].recuperar(&mut self.pcie);
        if trama.len() > TAM_TX {
            return Err(ErrorTx::Medida);
        }
        if !self.datos[n].poner_con(info, trama) {
            self.esperando |= 1 << acceso as u8;
            return Err(ErrorTx::ColaLlena);
        }
        self.datos[n].empujar(&mut self.pcie);
        Ok(())
    }

    fn recoger(&mut self, numero: u32) -> Llegada {
        let mut l = Llegada::default();
        self.pcie.escribir(r::INT_MASK_CSR, 0);
        let causas = self.pcie.leer(r::INT_SOURCE_CSR);
        if causas == u32::MAX && !self.pcie.comprobar_presencia() {
            return l;
        }
        self.pcie.escribir(r::INT_SOURCE_CSR, causas);
        self.vaciar_datos();
        while l.tramas.len() < TANDA {
            let Some(p) = self.pendientes.pop_front() else { break };
            l.tramas.push(p);
        }
        // Respuestas que nadie esperaba.
        while self.rx_mcu.siguiente_con().is_some() {}
        self.rx_mcu.empujar(&mut self.pcie);
        l.quedan = !self.pendientes.is_empty();
        self.mcu.recuperar(&mut self.pcie);
        for a in Acceso::TODOS {
            let anillo = &mut self.datos[cola_de(a)];
            anillo.recuperar(&mut self.pcie);
            if self.esperando & (1 << a as u8) != 0 && anillo.libres() > 8 {
                l.hay_lugar |= 1 << a as u8;
            }
        }
        self.esperando &= !l.hay_lugar;
        self.pcie.escribir(r::INT_MASK_CSR, r::INT_RX_DONE_ALL | r::INT_TX_DONE_ALL);
        if numero == 0 {
            let _ = self.vectores.confirmar(0);
        }
        l
    }

    fn hay_pendientes(&self) -> bool {
        !self.pendientes.is_empty()
    }

    fn cargar(&mut self, parche: &[u8], firmware: &[u8], revision: u16, chip: u16) -> Result<(), Fallo> {
        let (cuerpo, ilm, dlm) = partir(parche, firmware)?;
        let protegido = chip != 0x7612;
        if protegido {
            esperar(&mut self.pcie, "el semáforo del parche de ROM", 600_000, r::MCU_SEMAPHORE_03, 1, 1)?;
        }
        let (registro, mascara) = marca_del_parche(revision);
        if !protegido || self.pcie.leer(registro) & mascara == 0 {
            // La ventana 4 del MCU apunta a donde se copia.
            self.pcie.escribir(r::MCU_PCIE_REMAP_BASE4, 0x8_0000);
            self.copiar(0x9_0000, cuerpo);
            self.pcie.escribir(r::MCU_PCIE_REMAP_BASE4, 0);
            self.pcie.escribir(r::MCU_INT_LEVEL, 4);
            esperar(&mut self.pcie, "que se aplique el parche de ROM", 2_000_000, registro, mascara, mascara)?;
        }
        if protegido {
            self.pcie.escribir(r::MCU_SEMAPHORE_03, 1);
        }
        self.pcie.escribir(r::MCU_PCIE_REMAP_BASE4, 0x8_0000);
        self.copiar(0x8_0000, ilm);
        self.pcie.escribir(r::MCU_PCIE_REMAP_BASE4, 0x10_0000);
        self.copiar(if revision >= 0x22 { 0x9_0800 } else { 0x9_0000 }, dlm);
        self.pcie.escribir(r::MCU_PCIE_REMAP_BASE4, 0);
        self.pcie.escribir(r::MCU_INT_LEVEL, 2);
        esperar(&mut self.pcie, "que arranque el firmware", 500_000, r::MCU_COM_REG0, 1, 1)?;
        Ok(())
    }

    fn abrir_dma(&mut self) -> Result<(), Fallo> {
        self.pcie.escribir(r::INT_MASK_CSR, 0);
        self.pcie.escribir(r::WPDMA_RST_IDX, u32::MAX);
        for a in &mut self.datos {
            a.programar(&mut self.pcie);
        }
        self.mcu.programar(&mut self.pcie);
        self.rx_datos.programar(&mut self.pcie);
        self.rx_mcu.programar(&mut self.pcie);
        self.pendientes.clear();
        self.esperando = 0;
        // Ráfaga 3, envío y recepción activos.
        self.pcie.poner(r::WPDMA_GLO_CFG, 3 << 4 | r::WPDMA_GLO_CFG_TX_DMA_EN | r::WPDMA_GLO_CFG_RX_DMA_EN);
        self.pcie.escribir(r::INT_SOURCE_CSR, u32::MAX);
        self.pcie.escribir(r::INT_MASK_CSR, r::INT_RX_DONE_ALL | r::INT_TX_DONE_ALL);
        let _ = self.vectores.confirmar(0);
        Ok(())
    }

    fn detener(&mut self) {
        self.pcie.escribir(r::INT_MASK_CSR, 0);
        self.pcie.quitar(r::WPDMA_GLO_CFG, r::WPDMA_GLO_CFG_TX_DMA_EN | r::WPDMA_GLO_CFG_RX_DMA_EN);
        let _ = controlador::espera::hasta(100_000, || {
            self.pcie.leer(r::WPDMA_GLO_CFG) & (r::WPDMA_GLO_CFG_TX_DMA_BUSY | r::WPDMA_GLO_CFG_RX_DMA_BUSY) == 0
        });
    }

    fn presente(&mut self) -> bool {
        self.pcie.comprobar_presencia()
    }

    fn cargar0(&mut self, firmware: &[u8], chip: u16) -> Result<(), Fallo> {
        let (ilm, dlm) = partir0(firmware)?;
        // Los de dos radios llevan los vectores aparte, al final de la memoria.
        let doble = chip != 0x7610;
        if doble && self.pcie.regs.largo() < 0xd_4000 {
            return Err(Fallo::no_soportado("la ventana de registros no alcanza la memoria del firmware"));
        }
        if doble {
            esperar(&mut self.pcie, "el semáforo del firmware", 600_000, r::MCU_SEMAPHORE_00, 1, 1)?;
        }
        self.pcie.escribir(r::MCU_PCIE_REMAP_BASE4, 0);
        if doble {
            self.copiar(0x8_0000 + IVB as u32, &ilm[IVB..]);
            self.copiar(0x8_0000 + 0x5_4000 - IVB as u32, &ilm[..IVB]);
        } else {
            self.copiar(0x8_0000, ilm);
        }
        self.pcie.escribir(r::MCU_PCIE_REMAP_BASE4, 0x8_0000);
        self.copiar(0x8_0000, dlm);
        self.pcie.escribir(r::MCU_PCIE_REMAP_BASE4, 0);
        if doble {
            self.pcie.escribir(r::MCU_INT_LEVEL, 3);
        } else {
            self.pcie.escribir(r::MCU_RESET_CTL, 0x300);
        }
        let arranque = esperar(&mut self.pcie, "que arranque el firmware", 1_000_000, r::MCU_COM_REG0, 1, 1);
        if doble {
            self.pcie.escribir(r::MCU_SEMAPHORE_00, 1);
        }
        arranque.map(|_| ())
    }

    fn rf_escribir(&mut self, registro: u32, valor: u8) -> Result<(), Fallo> {
        let destino = rf_csr(registro)?;
        esperar(&mut self.pcie, "la radio (escritura)", 1_000, RF_CSR, RF_CSR_EN_MARCHA, 0)?;
        self.pcie.escribir(RF_CSR, destino | u32::from(valor) | RF_CSR_ESCRIBIR | RF_CSR_EN_MARCHA);
        Ok(())
    }

    fn rf_leer(&mut self, registro: u32) -> Result<u8, Fallo> {
        let destino = rf_csr(registro)?;
        esperar(&mut self.pcie, "la radio (lectura)", 1_000, RF_CSR, RF_CSR_EN_MARCHA, 0)?;
        self.pcie.escribir(RF_CSR, destino | RF_CSR_EN_MARCHA);
        let v = esperar(&mut self.pcie, "la radio (lectura)", 1_000, RF_CSR, RF_CSR_EN_MARCHA, 0)?;
        if v & 0x3_ff00 != destino {
            return Err(Fallo::protocolo("la radio contestó por otro registro"));
        }
        Ok(v as u8)
    }

    fn despertar_bus(&mut self) -> Result<(), Fallo> {
        self.pcie.despertar()
    }

    fn resumen(&mut self) -> String {
        format!(
            "PCIe: GLO_CFG {:#010x}, INT {:#010x}, COM0 {:#010x}",
            self.pcie.leer(r::WPDMA_GLO_CFG),
            self.pcie.leer(r::INT_SOURCE_CSR),
            self.pcie.leer(r::MCU_COM_REG0)
        )
    }
}

impl Drop for Tarjeta {
    fn drop(&mut self) {
        self.detener();
        self.pcie.callar();
    }
}

// --- USB ----------------------------------------------------------------------------

const PEDIDO_MODO: u8 = 0x01;
const ORDEN_LEER_REGISTROS: u8 = 10;
const ORDEN_ESCRIBIR_REGISTROS: u8 = 12;
/// El registro del DMA por USB del MT76x0.
const DMA_X0: u32 = 0x238;
const PEDIDO_ESCRIBIR: u8 = 0x06;
const PEDIDO_LEER: u8 = 0x07;
const PEDIDO_LEER_EEPROM: u8 = 0x09;
const PEDIDO_FCE: u8 = 0x42;
const PEDIDO_ESCRIBIR_CFG: u8 = 0x46;
const PEDIDO_LEER_CFG: u8 = 0x47;

/// Puntos de salida: órdenes y los cuatro accesos.
const SALIDA_ORDENES: usize = 0;

pub struct Llave {
    usb: Usb,
    /// Es un MT76x0: el DMA se configura en otro registro.
    cero: bool,
    secuencia: u8,
    pendientes: VecDeque<Vec<u8>>,
    esperando: u8,
}

/// Quita la cabecera de 4 bytes y la cola de una transferencia recibida.
fn desenvolver(mut d: Vec<u8>) -> Option<Vec<u8>> {
    let largo = usize::from(mediatek_wifi::bytes::le16(&d, 0)?);
    let fin = largo.checked_add(4)?;
    if largo < 32 || largo % 4 != 0 || fin > d.len() {
        return None;
    }
    d.truncate(fin);
    d.drain(..4);
    Some(d)
}

impl Llave {
    pub fn abrir(aparato: Box<dyn AparatoUsb>, avisos: Avisos) -> Result<Llave, Fallo> {
        let usb = Usb::abrir(aparato, avisos, AVISO_RX, AVISO_TX, 2, 6)?;
        Ok(Llave { usb, cero: false, secuencia: 0, pendientes: VecDeque::new(), esperando: 0 })
    }

    fn modo(&mut self, valor: u16) -> Result<(), Fallo> {
        self.usb.control_escribir(PEDIDO_MODO, 0, valor, 0, &[])
    }

    /// Una orden de la ROM (WMT) por un pedido de clase.
    fn wmt(&mut self, datos: &[u8]) -> Result<(), Fallo> {
        let p = Pedido { tipo: tipo::CLASE, pedido: 0x12, valor: 0, indice: 0 };
        self.usb.aparato.control_salida(p, datos, 500)
    }

    /// Escribe un registro de la FCE en dos mitades.
    fn fce(&mut self, registro: u16, valor: u32) -> Result<(), Fallo> {
        self.usb.control_escribir(PEDIDO_FCE, 0, valor as u16, registro, &[])?;
        self.usb.control_escribir(PEDIDO_FCE, 0, (valor >> 16) as u16, registro + 2, &[])
    }

    fn preparar_descarga(&mut self) {
        // Bulk activo en los dos sentidos.
        self.cfg_escribir(r::USB_U3DMA_CFG, r::USB_DMA_CFG_RX_BULK_EN | r::USB_DMA_CFG_TX_BULK_EN | 0x20);
        self.escribir(r::FCE_PSE_CTRL, 1);
        self.escribir(r::TX_CPU_FROM_FCE_BASE_PTR, 0x40_0230);
        self.escribir(r::TX_CPU_FROM_FCE_MAX_COUNT, 1);
        self.escribir(r::FCE_PDMA_GLOBAL_CONF, 0x44);
        self.escribir(r::FCE_SKIP_FS, 3);
    }

    fn descargar(&mut self, datos: &[u8], destino: u32, carga: usize) -> Result<(), Fallo> {
        let tope = carga - 8;
        for (n, trozo) in datos.chunks(tope).enumerate() {
            let mut p = Vec::with_capacity(carga + CABECERA_FCE);
            let info = PUERTO_MCU | ES_ORDEN | trozo.len() as u32;
            p.extend_from_slice(&info.to_le_bytes());
            p.extend_from_slice(trozo);
            p.resize(4 + trozo.len().next_multiple_of(4) + 4, 0);
            self.fce(0x0230, destino + (n * tope) as u32)?;
            self.fce(0x0234, (trozo.len().next_multiple_of(4) as u32) << 16)?;
            self.usb.mandar(SALIDA_ORDENES, &p, 1000).map_err(|f| f.en("subir el firmware"))?;
            let i = self.usb.leer32(PEDIDO_LEER, 0x80, 0x09a8);
            self.escribir(0x09a8, i.wrapping_add(1));
            controlador::espera::pausa_us(5000);
        }
        Ok(())
    }
}

impl Bus for Llave {
    fn leer(&mut self, registro: u32) -> u32 {
        self.usb.leer32(PEDIDO_LEER, 0, registro)
    }

    fn escribir(&mut self, registro: u32, valor: u32) {
        self.usb.escribir32(PEDIDO_ESCRIBIR, 0, registro, valor);
    }

    fn ausente(&self) -> bool {
        self.usb.ausente()
    }

    fn fallo(&self) -> Option<String> {
        self.usb.ultimo_fallo()
    }
}

impl Llave {
    /// Manda una orden y, si se pide, devuelve la respuesta del MCU.
    fn orden_usb(&mut self, orden: u8, datos: &[u8], esperar_respuesta: bool) -> Result<Vec<u8>, Fallo> {
        let secuencia = if esperar_respuesta {
            self.secuencia = self.secuencia % 15 + 1;
            self.secuencia
        } else {
            0
        };
        let largo = datos.len().next_multiple_of(4);
        let info = ES_ORDEN | u32::from(orden) << 20 | u32::from(secuencia) << 16 | PUERTO_MCU | largo as u32;
        let mut p = Vec::with_capacity(largo + 8);
        p.extend_from_slice(&info.to_le_bytes());
        p.extend_from_slice(datos);
        p.resize(largo + 8, 0);
        self.usb.mandar(SALIDA_ORDENES, &p, 500)?;
        if !esperar_respuesta {
            return Ok(Vec::new());
        }
        let punto = self.usb.entradas.get(1).copied().ok_or_else(|| Fallo::protocolo("falta el punto de respuestas"))?;
        for _ in 0..5 {
            let mut resp = [0u8; 512];
            match self.usb.aparato.leer(punto, &mut resp, 300) {
                Ok(n) if n >= 4 && le32(&resp, 0) >> 16 & 0xf == u32::from(secuencia) => return Ok(resp[..n.min(resp.len())].to_vec()),
                Ok(_) => {}
                Err(f) if f.causa == Causa::PlazoVencido => {}
                Err(f) => return Err(f.en("leer la respuesta del MCU")),
            }
        }
        Err(Fallo::nuevo(Causa::PlazoVencido, format!("el MCU no contestó la orden {:#04x}", orden)))
    }
}

impl Llave {
    pub fn leer_eeprom(&mut self, direccion: u32) -> u32 {
        self.usb.leer32(PEDIDO_LEER_EEPROM, 0, direccion)
    }
}

impl Medio for Llave {
    fn es_usb(&self) -> bool {
        true
    }

    fn cfg_leer(&mut self, registro: u32) -> u32 {
        self.usb.leer32(PEDIDO_LEER_CFG, 0, registro & 0xffff)
    }

    fn cfg_escribir(&mut self, registro: u32, valor: u32) {
        self.usb.escribir32(PEDIDO_ESCRIBIR_CFG, 0, registro & 0xffff, valor);
    }

    fn orden(&mut self, orden: u8, datos: &[u8], esperar_respuesta: bool) -> Result<(), Fallo> {
        self.orden_usb(orden, datos, esperar_respuesta).map(|_| ())
    }

    fn cargar0(&mut self, firmware: &[u8], _chip: u16) -> Result<(), Fallo> {
        self.cero = true;
        self.escribir(DMA_X0, r::USB_DMA_CFG_RX_BULK_EN | r::USB_DMA_CFG_TX_BULK_EN);
        // Si quedó corriendo de un arranque anterior, sigue valiendo.
        if self.leer(r::MCU_COM_REG0) == 1 {
            return Ok(());
        }
        let (ilm, dlm) = partir0(firmware)?;
        self.escribir(r::MAC_SYS_CTRL, 0x2c);
        self.poner(DMA_X0, r::USB_DMA_CFG_RX_BULK_EN | r::USB_DMA_CFG_TX_BULK_EN | 0x20);
        self.modo(1)?;
        controlador::espera::pausa_us(5000);
        self.escribir(r::FCE_PSE_CTRL, 1);
        self.escribir(r::TX_CPU_FROM_FCE_BASE_PTR, 0x40_0230);
        self.escribir(r::TX_CPU_FROM_FCE_MAX_COUNT, 1);
        self.escribir(r::FCE_PDMA_GLOBAL_CONF, 0x44);
        self.escribir(r::FCE_SKIP_FS, 3);
        let v = self.leer(DMA_X0);
        self.escribir(DMA_X0, v | 1 << 16);
        self.escribir(DMA_X0, v & !(1 << 16));
        self.descargar(&ilm[IVB..], IVB as u32, 0x38f8)?;
        self.descargar(dlm, 0x8_0000, 0x38f8)?;
        // Los vectores van por un pedido de control, que además arranca.
        self.usb.control_escribir(PEDIDO_MODO, 0, 0x12, 0, &ilm[..IVB])?;
        esperar(self, "que arranque el firmware", 1_000_000, r::MCU_COM_REG0, 1, 1)?;
        self.escribir(r::FCE_PSE_CTRL, 1);
        Ok(())
    }

    fn rf_escribir(&mut self, registro: u32, valor: u8) -> Result<(), Fallo> {
        let mut p = [0u8; 8];
        p[..4].copy_from_slice(&(MEMORIA_RF | registro).to_le_bytes());
        p[4..].copy_from_slice(&u32::from(valor).to_le_bytes());
        self.orden_usb(ORDEN_ESCRIBIR_REGISTROS, &p, true).map(|_| ())
    }

    fn rf_leer(&mut self, registro: u32) -> Result<u8, Fallo> {
        let mut p = [0u8; 8];
        p[..4].copy_from_slice(&(MEMORIA_RF | registro).to_le_bytes());
        let resp = self.orden_usb(ORDEN_LEER_REGISTROS, &p, true)?;
        // Cabecera, dirección y valor.
        match (mediatek_wifi::bytes::le32(&resp, 4), mediatek_wifi::bytes::le32(&resp, 8)) {
            (Some(d), Some(v)) if d == MEMORIA_RF | registro => Ok(v as u8),
            _ => Err(Fallo::protocolo("respuesta de la radio que no corresponde")),
        }
    }

    fn transmitir(&mut self, trama: &[u8], info: u32, acceso: Acceso) -> Result<(), ErrorTx> {
        let largo = trama.len().next_multiple_of(4);
        let mut p = Vec::with_capacity(largo + 8);
        p.extend_from_slice(&(info | largo as u32).to_le_bytes());
        p.extend_from_slice(trama);
        p.resize(largo + 8, 0);
        let salida = 1 + cola_de(acceso);
        if !self.usb.hay_lugar(salida) {
            self.esperando |= 1 << acceso as u8;
            return Err(ErrorTx::ColaLlena);
        }
        if self.usb.enviar(salida, p) { Ok(()) } else { Err(ErrorTx::Ausente) }
    }

    fn recoger(&mut self, _numero: u32) -> Llegada {
        let mut l = Llegada::default();
        while let Some(p) = self.pendientes.pop_front() {
            l.tramas.push(p);
        }
        for (punto, d) in self.usb.recibidos() {
            if punto == 0
                && let Some(t) = desenvolver(d)
            {
                l.tramas.push(t);
            }
        }
        if !self.usb.recoger_envios().is_empty() && self.esperando != 0 {
            for a in Acceso::TODOS {
                if self.esperando & (1 << a as u8) != 0 && self.usb.hay_lugar(1 + cola_de(a)) {
                    l.hay_lugar |= 1 << a as u8;
                }
            }
            self.esperando &= !l.hay_lugar;
        }
        l
    }

    fn hay_pendientes(&self) -> bool {
        !self.pendientes.is_empty()
    }

    fn cargar(&mut self, parche: &[u8], firmware: &[u8], revision: u16, chip: u16) -> Result<(), Fallo> {
        let (cuerpo, ilm, dlm) = partir(parche, firmware)?;
        let protegido = chip != 0x7612;
        if protegido {
            esperar(self, "el semáforo del parche de ROM", 600_000, r::MCU_SEMAPHORE_03, 1, 1)?;
        }
        let (registro, mascara) = marca_del_parche(revision);
        if !protegido || self.leer(registro) & mascara == 0 {
            self.preparar_descarga();
            self.modo(1)?;
            controlador::espera::pausa_us(5000);
            self.preparar_descarga();
            self.descargar(cuerpo, 0x9_0000, 2048)?;
            // Activar el parche y reiniciar el WMT.
            self.wmt(&[0x6f, 0xfc, 0x08, 0x01, 0x20, 0x04, 0x00, 0x00, 0x00, 0x09, 0x00])?;
            self.wmt(&[0x6f, 0xfc, 0x05, 0x01, 0x07, 0x01, 0x00, 0x04])?;
            controlador::espera::pausa_ms(20);
            esperar(self, "que se aplique el parche de ROM", 100_000, registro, mascara, mascara)?;
        }
        if protegido {
            self.escribir(r::MCU_SEMAPHORE_03, 1);
        }
        self.modo(1)?;
        controlador::espera::pausa_us(5000);
        self.preparar_descarga();
        self.descargar(ilm, 0x8_0000, 0x3900)?;
        self.descargar(dlm, if revision >= 0x22 { 0x11_0800 } else { 0x11_0000 }, 0x3900)?;
        // Cargar los vectores y arrancar.
        self.modo(0x12)?;
        esperar(self, "que arranque el firmware", 100_000, r::MCU_COM_REG0, 1, 1)?;
        self.poner(r::MCU_COM_REG0, 2);
        self.escribir(r::FCE_PSE_CTRL, 1);
        Ok(())
    }

    fn abrir_dma(&mut self) -> Result<(), Fallo> {
        // Una trama por transferencia.
        let preparar = |v: u32| (v | r::USB_DMA_CFG_RX_BULK_EN | r::USB_DMA_CFG_TX_BULK_EN) & !r::USB_DMA_CFG_RX_BULK_AGG_EN;
        if self.cero {
            let v = preparar(self.leer(DMA_X0));
            self.escribir(DMA_X0, v | r::USB_DMA_CFG_RX_DROP_OR_PAD);
            self.escribir(DMA_X0, v);
        } else {
            let v = preparar(self.cfg_leer(r::USB_U3DMA_CFG));
            self.cfg_escribir(r::USB_U3DMA_CFG, v | r::USB_DMA_CFG_RX_DROP_OR_PAD);
        }
        self.usb.cancelar_todo();
        self.pendientes.clear();
        self.esperando = 0;
        self.usb.escuchar(1, 16, 4096);
        Ok(())
    }

    fn detener(&mut self) {
        self.usb.cancelar_todo();
    }

    fn presente(&mut self) -> bool {
        !self.usb.ausente()
    }

    fn despertar_bus(&mut self) -> Result<(), Fallo> {
        Ok(())
    }

    fn resumen(&mut self) -> String {
        format!("USB: {} fallos al recibir, {} al enviar. {}", self.usb.errores_rx, self.usb.errores_tx, self.usb.ultimo_fallo().unwrap_or_default())
    }
}
