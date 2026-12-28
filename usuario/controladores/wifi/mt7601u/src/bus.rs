//! El acceso al MT7601U por USB: registros, los dos buses internos (BBP y
//! radio), órdenes al MCU, carga del firmware y las tramas.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::buses::usb::AparatoUsb;
use controlador::familias::wifi::{Acceso, ErrorTx};
use controlador::{Avisos, Causa, Fallo};
use mediatek_wifi::bytes;
use mediatek_wifi::registros::{Bus, esperar, hubo};
use mediatek_wifi::usb::Usb;

use crate::regs as r;

// Pedidos de fabricante.
const PEDIDO_MODO: u8 = 1;
const PEDIDO_ESCRIBIR: u8 = 2;
const PEDIDO_LEER: u8 = 7;
const PEDIDO_FCE: u8 = 0x42;

/// El puerto del MCU y el bit de «es una orden» de la cabecera de envío.
const PUERTO_MCU: u32 = 2 << 27;
const ES_ORDEN: u32 = 1 << 30;
/// La trama es 802.11, va sin IV puesto por el equipo, y la cola EDCA.
pub const INFO_80211: u32 = 1 << 19;
pub const INFO_SIN_IV: u32 = 1 << 24;
pub const INFO_EDCA: u32 = 2 << 25;

/// Salida de las órdenes; los cuatro accesos van a las siguientes.
const SALIDA_ORDENES: usize = 0;
const AVISO_RX: u32 = 1;
const AVISO_TX: u32 = 2;
/// Dónde va la memoria de datos del firmware y el trozo de cada envío.
const DESTINO_DLM: u32 = 0x8_0000;
const TROZO: usize = 0x3800;
/// Los vectores de interrupción que encabezan el firmware.
const VECTORES: usize = 0x40;

/// El firmware, ya comprobado: (vectores, instrucciones, datos).
pub fn partir(f: &[u8]) -> Result<(&[u8], &[u8], &[u8]), Fallo> {
    let mal = || Fallo::protocolo("los largos de la cabecera del firmware no cuadran con el archivo");
    let ilm = bytes::le32(f, 0).ok_or_else(mal)? as usize;
    let dlm = bytes::le32(f, 4).ok_or_else(mal)? as usize;
    if ilm <= VECTORES || ilm.checked_add(dlm).and_then(|n| n.checked_add(32)) != Some(f.len()) {
        return Err(mal());
    }
    let cuerpo = &f[32..];
    Ok((&cuerpo[..VECTORES], &cuerpo[VECTORES..ilm], &cuerpo[ilm..]))
}

/// Saca de una transferencia cada trama con su RXWI delante.
fn partir_recibido(d: &[u8], salida: &mut Vec<Vec<u8>>) {
    let mut resto = d;
    while let Some(largo) = bytes::le16(resto, 0).map(usize::from) {
        // Cabecera (4), RXWI y trama (`largo`) e información del motor (4).
        if largo < 32 || largo % 4 != 0 || largo + 8 > resto.len() {
            break;
        }
        salida.push(resto[4..4 + largo].to_vec());
        resto = &resto[largo + 8..];
    }
}

/// Lo recogido tras un aviso.
#[derive(Default)]
pub struct Llegada {
    pub tramas: Vec<Vec<u8>>,
    pub hay_lugar: u8,
}

pub struct Llave {
    usb: Usb,
    secuencia: u8,
    esperando: u8,
}

impl Llave {
    pub fn abrir(aparato: Box<dyn AparatoUsb>, avisos: Avisos) -> Result<Llave, Fallo> {
        let usb = Usb::abrir(aparato, avisos, AVISO_RX, AVISO_TX, 2, 5)?;
        Ok(Llave { usb, secuencia: 0, esperando: 0 })
    }

    fn modo(&mut self, valor: u16, indice: u16, datos: &[u8]) -> Result<(), Fallo> {
        self.usb.control_escribir(PEDIDO_MODO, 0, valor, indice, datos)
    }

    /// Escribe un registro del motor de firmware en dos mitades.
    fn fce(&mut self, registro: u32, valor: u32) -> Result<(), Fallo> {
        let registro = registro as u16;
        self.usb.control_escribir(PEDIDO_FCE, 0, valor as u16, registro, &[])?;
        self.usb.control_escribir(PEDIDO_FCE, 0, (valor >> 16) as u16, registro + 2, &[])
    }

    // --- Órdenes al MCU ---------------------------------------------------------------

    /// Con `esperar` se aguarda la confirmación por su punto de entrada.
    pub fn orden(&mut self, orden: u8, datos: &[u8], esperar_respuesta: bool) -> Result<(), Fallo> {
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
            return Ok(());
        }
        let punto = self.usb.entradas.get(1).copied().ok_or_else(|| Fallo::protocolo("falta el punto de respuestas"))?;
        for _ in 0..5 {
            let mut resp = [0u8; 512];
            match self.usb.aparato.leer(punto, &mut resp, 300) {
                Ok(n) => {
                    let v = bytes::le32(&resp, 0).unwrap_or(0);
                    // Secuencia (19:16) y tipo de evento (23:20): 0 es «hecho».
                    if n >= 4 && v >> 16 & 0xf == u32::from(secuencia) && v >> 20 & 0xf == 0 {
                        return Ok(());
                    }
                }
                Err(f) if f.causa == Causa::PlazoVencido => {}
                Err(f) => return Err(f.en("leer la respuesta del MCU")),
            }
        }
        Err(Fallo::nuevo(Causa::PlazoVencido, format!("el MCU no contestó la orden {}", orden)))
    }

    fn par(&mut self, orden: u8, a: u32, b: u32, esperar_respuesta: bool) -> Result<(), Fallo> {
        let mut d = [0u8; 8];
        d[..4].copy_from_slice(&a.to_le_bytes());
        d[4..].copy_from_slice(&b.to_le_bytes());
        self.orden(orden, &d, esperar_respuesta)
    }

    /// Selecciona una función del MCU (solo la de TSSI contesta).
    pub fn funcion(&mut self, id: u32, valor: u32) -> Result<(), Fallo> {
        self.par(1, id, valor, id == 5)
    }

    pub fn calibrar(&mut self, cual: u32, valor: u32) -> Result<(), Fallo> {
        self.par(31, cual, valor, true).map_err(|f| f.en("calibrar"))
    }

    // --- Firmware ---------------------------------------------------------------------

    fn subir(&mut self, datos: &[u8], destino: u32) -> Result<(), Fallo> {
        for (n, trozo) in datos.chunks(TROZO).enumerate() {
            let redondo = trozo.len().next_multiple_of(4);
            let mut p = Vec::with_capacity(redondo + 8);
            p.extend_from_slice(&(PUERTO_MCU | trozo.len() as u32).to_le_bytes());
            p.extend_from_slice(trozo);
            p.resize(redondo + 8, 0);
            self.fce(r::FCE_DMA_ADDR, destino + (n * TROZO) as u32)?;
            self.fce(r::FCE_DMA_LEN, (redondo as u32) << 16)?;
            self.usb.mandar(SALIDA_ORDENES, &p, 1000).map_err(|f| f.en("subir el firmware"))?;
            let i = self.leer(r::TX_CPU_FROM_FCE_CPU_DESC_IDX);
            self.escribir(r::TX_CPU_FROM_FCE_CPU_DESC_IDX, i.wrapping_add(1));
            esperar(self, "que el chip reciba un trozo del firmware", 500_000, r::MCU_COM_REG1, 1 << 31, 1 << 31)?;
        }
        Ok(())
    }

    /// Carga el firmware y espera a que corra. Si ya corre, no hace nada.
    pub fn cargar(&mut self, firmware: &[u8]) -> Result<(), Fallo> {
        let (vectores, ilm, dlm) = partir(firmware)?;
        let bulk = r::USB_DMA_CFG_RX_BULK_EN | r::USB_DMA_CFG_TX_BULK_EN;
        self.escribir(r::USB_DMA_CFG, bulk);
        if self.leer(r::MCU_COM_REG0) == 1 {
            return Ok(());
        }
        self.escribir(0x094c, 0);
        self.escribir(r::FCE_PSE_CTRL, 0);
        self.modo(1, 0, &[])?;
        controlador::espera::pausa_ms(5);
        self.escribir(0x0a44, 0);
        self.escribir(0x0230, 0x8_4210);
        self.escribir(0x0400, 0x8_0c00);
        self.escribir(0x0800, 1);
        self.poner(r::PBF_CFG, 0xf);
        self.escribir(r::FCE_PSE_CTRL, 1);
        self.escribir(r::USB_DMA_CFG, bulk);
        self.escribir(r::USB_DMA_CFG, bulk | r::USB_DMA_CFG_TX_CLR);
        self.escribir(r::USB_DMA_CFG, bulk);
        self.escribir(r::TX_CPU_FROM_FCE_BASE_PTR, 0x40_0230);
        self.escribir(r::TX_CPU_FROM_FCE_MAX_COUNT, 1);
        self.escribir(r::FCE_PDMA_GLOBAL_CONF, 0x44);
        self.escribir(r::FCE_SKIP_FS, 3);
        self.subir(ilm, VECTORES as u32)?;
        self.subir(dlm, DESTINO_DLM)?;
        // Los vectores arrancan el MCU.
        self.modo(0x12, 0, vectores)?;
        esperar(self, "que arranque el firmware", 1_000_000, r::MCU_COM_REG0, u32::MAX, 1)?;
        Ok(())
    }

    // --- BBP y radio ------------------------------------------------------------------

    pub fn bbp_leer(&mut self, n: u8) -> Result<u8, Fallo> {
        let mal = || Fallo::nuevo(Causa::PlazoVencido, format!("el BBP no contestó al leer su registro {}", n));
        if !hubo(self, 100_000, r::BBP_CSR_CFG, r::BBP_CSR_CFG_BUSY, 0) {
            return Err(mal());
        }
        let v = u32::from(n) << 8 | r::BBP_CSR_CFG_RW_MODE | r::BBP_CSR_CFG_BUSY | r::BBP_CSR_CFG_READ;
        self.escribir(r::BBP_CSR_CFG, v);
        if !hubo(self, 100_000, r::BBP_CSR_CFG, r::BBP_CSR_CFG_BUSY, 0) {
            return Err(mal());
        }
        let v = self.leer(r::BBP_CSR_CFG);
        if (v >> 8 & 0xff) as u8 != n { Err(mal()) } else { Ok(v as u8) }
    }

    pub fn bbp_escribir(&mut self, n: u8, valor: u8) -> Result<(), Fallo> {
        if !hubo(self, 100_000, r::BBP_CSR_CFG, r::BBP_CSR_CFG_BUSY, 0) {
            return Err(Fallo::nuevo(Causa::PlazoVencido, format!("el BBP sigue ocupado al escribir su registro {}", n)));
        }
        let v = u32::from(valor) | u32::from(n) << 8 | r::BBP_CSR_CFG_RW_MODE | r::BBP_CSR_CFG_BUSY;
        self.escribir(r::BBP_CSR_CFG, v);
        Ok(())
    }

    /// Quita `mascara` y pone `valor`; devuelve cómo quedó.
    pub fn bbp_cambiar(&mut self, n: u8, mascara: u8, valor: u8) -> Result<u8, Fallo> {
        let v = self.bbp_leer(n)? & !mascara | valor;
        self.bbp_escribir(n, v)?;
        Ok(v)
    }

    pub fn bbp_tabla(&mut self, tabla: &[(u8, u8)]) -> Result<(), Fallo> {
        for (n, v) in tabla {
            self.bbp_escribir(*n, *v)?;
        }
        Ok(())
    }

    fn rf_libre(&mut self) -> Result<(), Fallo> {
        esperar(self, "la interfaz de la radio", 100_000, r::RF_CSR_CFG, r::RF_CSR_CFG_KICK, 0).map(|_| ())
    }

    fn rf_orden(banco: u8, n: u8) -> u32 {
        u32::from(n & 0x3f) << 8 | u32::from(banco & 0xf) << 14 | r::RF_CSR_CFG_KICK
    }

    pub fn rf_leer(&mut self, banco: u8, n: u8) -> Result<u8, Fallo> {
        self.rf_libre()?;
        self.escribir(r::RF_CSR_CFG, Self::rf_orden(banco, n));
        self.rf_libre()?;
        let v = self.leer(r::RF_CSR_CFG);
        if (v >> 8 & 0x3f) as u8 != n || (v >> 14 & 0xf) as u8 != banco {
            return Err(Fallo::protocolo(format!("la radio contestó otro registro al leer {}:{}", banco, n)));
        }
        Ok(v as u8)
    }

    pub fn rf_escribir(&mut self, banco: u8, n: u8, valor: u8) -> Result<(), Fallo> {
        self.rf_libre()?;
        self.escribir(r::RF_CSR_CFG, u32::from(valor) | Self::rf_orden(banco, n) | r::RF_CSR_CFG_WR);
        Ok(())
    }

    pub fn rf_cambiar(&mut self, banco: u8, n: u8, mascara: u8, valor: u8) -> Result<(), Fallo> {
        let v = self.rf_leer(banco, n)? & !mascara | valor;
        self.rf_escribir(banco, n, v)
    }

    // --- Tramas -----------------------------------------------------------------------

    /// `trama`: TXWI y trama ya rellenada; `info`: las marcas de la cabecera.
    pub fn transmitir(&mut self, trama: &[u8], info: u32, acceso: Acceso) -> Result<(), ErrorTx> {
        let largo = trama.len().next_multiple_of(4);
        if largo > 0xffff {
            return Err(ErrorTx::Medida);
        }
        let salida = 1 + acceso as usize;
        if !self.usb.hay_lugar(salida) {
            self.esperando |= 1 << acceso as u8;
            return Err(ErrorTx::ColaLlena);
        }
        let mut p = Vec::with_capacity(largo + 8);
        p.extend_from_slice(&(info | largo as u32).to_le_bytes());
        p.extend_from_slice(trama);
        p.resize(largo + 8, 0);
        if self.usb.enviar(salida, p) { Ok(()) } else { Err(ErrorTx::Ausente) }
    }

    pub fn recoger(&mut self) -> Llegada {
        let mut l = Llegada::default();
        for (punto, d) in self.usb.recibidos() {
            if punto == 0 {
                partir_recibido(&d, &mut l.tramas);
            }
        }
        if !self.usb.recoger_envios().is_empty() && self.esperando != 0 {
            for a in Acceso::TODOS {
                if self.esperando & (1 << a as u8) != 0 && self.usb.hay_lugar(1 + a as usize) {
                    l.hay_lugar |= 1 << a as u8;
                }
            }
            self.esperando &= !l.hay_lugar;
        }
        l
    }

    pub fn abrir_rx(&mut self) {
        self.usb.cancelar_todo();
        self.esperando = 0;
        self.usb.escuchar(1, 16, 4096);
    }

    pub fn detener(&mut self) {
        self.usb.cancelar_todo();
    }

    pub fn resumen(&self) -> String {
        format!("USB: {} fallos al recibir, {} al enviar. {}", self.usb.errores_rx, self.usb.errores_tx, self.usb.ultimo_fallo().unwrap_or_default())
    }
}

impl Bus for Llave {
    fn leer(&mut self, registro: u32) -> u32 {
        self.usb.leer32(PEDIDO_LEER, 0, registro)
    }

    fn escribir(&mut self, registro: u32, valor: u32) {
        // Dos pedidos de 16 bits; el fallo queda anotado.
        let indice = registro as u16;
        if self.usb.control_escribir(PEDIDO_ESCRIBIR, 0, valor as u16, indice, &[]).is_ok() {
            let _ = self.usb.control_escribir(PEDIDO_ESCRIBIR, 0, (valor >> 16) as u16, indice.wrapping_add(2), &[]);
        }
    }

    fn ausente(&self) -> bool {
        self.usb.ausente()
    }

    fn fallo(&self) -> Option<String> {
        self.usb.ultimo_fallo()
    }
}
