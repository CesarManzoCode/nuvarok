//! El MT7663 por USB: registros por pedidos de fabricante, órdenes y tramas por
//! los puntos bulk y el reparto de páginas de su DMA.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::buses::usb::AparatoUsb;
use controlador::familias::wifi::{Acceso, ErrorTx};
use controlador::{Avisos, Causa, Fallo, espera};
use mediatek_wifi::mcu::Mensajero;
use mediatek_wifi::registros::{Bus, esperar, hubo};
use mediatek_wifi::usb::Usb;

use super::enlace::descriptor_largo;
use super::regs::{self as r, MAPA_7663_USB};
use super::tarjeta::{self, DatosEnvio, Llegada};

const AVISO_RX: u32 = 1;
const AVISO_TX: u32 = 2;

const PEDIDO_ENCENDER: u8 = 0x04;
const PEDIDO_LEER: u8 = 0x63;
const PEDIDO_ESCRIBIR: u8 = 0x66;
const PEDIDO_FUNCION: u8 = 0x91;
/// El destinatario de los pedidos: el aparato.
const DESTINO: u8 = 0;

/// Los puntos de salida en el orden del descriptor: órdenes, y uno por acceso.
const SALIDA_ORDENES: usize = 0;
/// La descarga del firmware va por el del acceso normal.
const SALIDA_DESCARGA: usize = 1;
const PENDIENTES: usize = 1024;

/// El punto de cada acceso: el hueco del quinto es la voz.
fn salida_de(acceso: Acceso) -> usize {
    match acceso {
        Acceso::Fondo => 1,
        Acceso::Normal => 2,
        Acceso::Video => 3,
        Acceso::Voz => 5,
    }
}

pub struct Llave {
    usb: Usb,
    pendientes: VecDeque<Vec<u8>>,
    esperando: u8,
    perdidas: u64,
}

/// El largo, los datos y el relleno con sus cuatro bytes de cola.
fn envolver(partes: &[&[u8]]) -> Vec<u8> {
    let largo: usize = partes.iter().map(|p| p.len()).sum();
    let mut v = Vec::with_capacity(largo + 12);
    v.extend_from_slice(&(largo as u32 & 0xffff).to_le_bytes());
    for p in partes {
        v.extend_from_slice(p);
    }
    v.resize(v.len().next_multiple_of(4) + 4, 0);
    v
}

impl Llave {
    pub fn abrir(aparato: Box<dyn AparatoUsb>, avisos: Avisos) -> Result<Llave, Fallo> {
        // Dos entradas (tramas y eventos) y seis salidas.
        let usb = Usb::abrir(aparato, avisos, AVISO_RX, AVISO_TX, 2, 6)?;
        let mut l = Llave { usb, pendientes: VecDeque::new(), esperando: 0, perdidas: 0 };
        let chip = l.leer(MAPA_7663_USB.hw + r::HW_CHIPID);
        if chip == u32::MAX || l.usb.ausente() {
            return Err(Fallo::ausente("el chip no contesta a la lectura de su identificador"));
        }
        Ok(l)
    }

    fn encender(&mut self) -> Result<(), Fallo> {
        self.usb.control_escribir(PEDIDO_ENCENDER, DESTINO, 0, 1, &[])?;
        esperar(self, "que el chip se encienda", 500_000, MAPA_7663_USB.conn_on_misc, r::FW_ENCENDIDO, r::FW_ENCENDIDO)?;
        Ok(())
    }

    /// El reparto de páginas entre colas y el DMA del USB.
    fn preparar_dma(&mut self) {
        let s = r::SHDL_USB;
        self.cambiar(s + r::SHDL_PKT_MAX, 0x0fff_0fff, 1 | 8 << 16);
        self.escribir(s + r::SHDL_REFILL, 0xffe0_0006);
        self.quitar(s + r::SHDL_PAGINA, 1 << 16);
        for g in 0..5 {
            self.escribir(s + r::SHDL_GRUPO + g * 4, 3 | 0x1ff << 16);
        }
        for (i, v) in [0x4210_4210u32, 0x4210_4210, 0x4444].into_iter().enumerate() {
            self.escribir(s + r::SHDL_Q_MAP + i as u32 * 4, v);
        }
        self.escribir(s + r::SHDL_SET0, 0x6501_234f);
        self.escribir(s + r::SHDL_SET1, 0xedcb_a987);
        self.escribir(s + r::SHDL_OPTIONAL, 0x7004_801c);
        // Una trama por transferencia.
        self.escribir(r::UDMA_WLCFG_1, 80_000 << 8 | 1);
        self.quitar(r::UDMA_WLCFG_0, r::WL_RX_FLUSH);
        self.poner(r::HIF_RST_USB, r::HIF_LOGICA);
        self.poner(
            r::UDMA_WLCFG_0,
            r::WL_RX_AGG_EN | r::WL_RX_EN | r::WL_TX_EN | r::WL_RX_MPSZ_PAD0 | r::WL_TICK_1US_EN | r::WL_TX_TMOUT_FUNC_EN,
        );
        self.cambiar(r::UDMA_WLCFG_0, r::WL_RX_AGG_TO_LMT, 32 << 8 | 100);
    }

    pub fn preparar(&mut self) -> Result<(), Fallo> {
        self.usb.cancelar_todo();
        self.pendientes.clear();
        self.esperando = 0;
        let estado = self.leer(MAPA_7663_USB.conn_on_misc);
        if estado == u32::MAX && self.usb.ausente() {
            return Err(Fallo::nuevo(Causa::Ausente, "el adaptador se desconectó"));
        }
        // Encendido, el firmware que corra se reinicia después por una orden.
        if estado & r::FW_ENCENDIDO == 0 {
            self.encender()?;
        }
        self.preparar_dma();
        self.poner(r::UDMA_TX_QSEL, r::UDMA_FW_DL_EN);
        self.usb.errores_rx = 0;
        self.usb.escuchar(2, 8, 4096);
        match self.usb.ultimo_fallo() {
            Some(f) if self.usb.ausente() => Err(Fallo::nuevo(Causa::Ausente, f)),
            _ => Ok(()),
        }
    }

    pub fn tras_reinicio(&mut self) -> Result<(), Fallo> {
        let registro = MAPA_7663_USB.conn_on_misc;
        if !hubo(self, 500_000, registro, r::FW_ENCENDIDO, 0) {
            return Err(Fallo::plazo("el chip no se apagó tras reiniciar el firmware"));
        }
        self.encender()?;
        self.preparar_dma();
        self.poner(r::UDMA_TX_QSEL, r::UDMA_FW_DL_EN);
        Ok(())
    }

    pub fn firmware_listo(&mut self) -> Result<(), Fallo> {
        self.quitar(r::UDMA_TX_QSEL, r::UDMA_FW_DL_EN);
        Ok(())
    }

    pub fn transmitir(&mut self, txd: &[u32; 8], trama: &[u8], datos: &DatosEnvio) -> Result<(), ErrorTx> {
        if self.usb.ausente() {
            return Err(ErrorTx::Ausente);
        }
        if trama.len() > 0x2000 || trama.len() < 10 {
            return Err(ErrorTx::Medida);
        }
        let salida = salida_de(if datos.gestion { Acceso::Normal } else { datos.acceso });
        if !self.usb.hay_lugar(salida) {
            self.esperando |= 1 << datos.acceso as u8;
            return Err(ErrorTx::ColaLlena);
        }
        let d = descriptor_largo(txd, trama.len());
        if self.usb.enviar(salida, envolver(&[&d, trama])) {
            Ok(())
        } else if self.usb.ausente() {
            Err(ErrorTx::Ausente)
        } else {
            Err(ErrorTx::ColaLlena)
        }
    }

    fn guardar(&mut self, p: Vec<u8>) {
        if self.pendientes.len() < PENDIENTES {
            self.pendientes.push_back(p);
        } else {
            self.perdidas = self.perdidas.saturating_add(1);
        }
    }

    pub fn recoger(&mut self) -> Llegada {
        let mut l = Llegada::default();
        l.paquetes.extend(self.pendientes.drain(..));
        l.paquetes.extend(self.usb.recibidos().into_iter().map(|(_, p)| p));
        if !self.usb.recoger_envios().is_empty() {
            for a in Acceso::TODOS {
                if self.esperando & (1 << a as u8) != 0 && self.usb.hay_lugar(salida_de(a)) {
                    l.hay_lugar |= 1 << a as u8;
                }
            }
            self.esperando &= !l.hay_lugar;
        }
        l
    }

    pub fn detener(&mut self) {
        self.usb.cancelar_todo();
    }

    pub fn dormir(&mut self) -> Vec<String> {
        self.usb.cancelar_todo();
        Vec::new()
    }

    pub fn despertar(&mut self) -> Result<(), Fallo> {
        if self.usb.ausente() {
            return Err(Fallo::nuevo(Causa::Ausente, "el adaptador ya no está"));
        }
        espera::pausa_ms(10);
        self.usb.control_escribir(PEDIDO_FUNCION, DESTINO, 5, 0, &[])
    }

    pub fn presente(&mut self) -> bool {
        !self.usb.ausente()
    }

    pub fn resumen(&self) -> String {
        format!(
            "MT7663 por USB; errores de recepción {}, de envío {}, paquetes perdidos al esperar {}{}",
            self.usb.errores_rx,
            self.usb.errores_tx,
            self.perdidas,
            self.usb.ultimo_fallo().map(|f| format!("; último fallo: {}", f)).unwrap_or_default()
        )
    }
}

impl Bus for Llave {
    fn leer(&mut self, registro: u32) -> u32 {
        self.usb.leer32(PEDIDO_LEER, DESTINO, registro)
    }

    fn escribir(&mut self, registro: u32, valor: u32) {
        self.usb.escribir32(PEDIDO_ESCRIBIR, DESTINO, registro, valor);
    }

    fn ausente(&self) -> bool {
        self.usb.ausente()
    }

    fn fallo(&self) -> Option<String> {
        self.usb.ultimo_fallo()
    }
}

impl Mensajero for Llave {
    fn mandar_mcu(&mut self, mensaje: Vec<u8>, descarga: bool) -> Result<(), Fallo> {
        let salida = if descarga { SALIDA_DESCARGA } else { SALIDA_ORDENES };
        self.usb.mandar(salida, &envolver(&[&mensaje]), 1000)
    }

    fn evento_mcu(&mut self, plazo_us: u64) -> Result<Option<Vec<u8>>, Fallo> {
        let mut hallado = None;
        espera::hasta(plazo_us, || {
            for (_, p) in self.usb.recibidos() {
                if hallado.is_none() && tarjeta::clase(&p) == Some(tarjeta::CLASE_EVENTO) {
                    hallado = Some(p);
                } else {
                    self.guardar(p);
                }
            }
            hallado.is_some() || self.usb.ausente()
        });
        if hallado.is_none() && self.usb.ausente() {
            return Err(Fallo::nuevo(Causa::Ausente, "el adaptador se desconectó"));
        }
        Ok(hallado)
    }
}
