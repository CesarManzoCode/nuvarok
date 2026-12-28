//! El chip por USB: registros por pedidos de fabricante, órdenes y tramas por
//! los puntos bulk, y el arranque propio de este bus.

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::buses::usb::AparatoUsb;
use controlador::familias::wifi::{Acceso, ErrorTx};
use controlador::{Avisos, Causa, Fallo, espera};
use mediatek_wifi::connac::{self, paquete};
use mediatek_wifi::connac3;
use mediatek_wifi::mcu::Mensajero;
use mediatek_wifi::registros::{Bus, esperar};
use mediatek_wifi::usb::Usb;

use crate::bus::{Llegada, Transporte, es_siete};
use crate::regs;

pub const AVISO_RX: u32 = 1;
pub const AVISO_TX: u32 = 2;

/// Los pedidos de fabricante y sus destinatarios.
const PEDIDO_LEER_UHW: u8 = 0x01;
const PEDIDO_ESCRIBIR_UHW: u8 = 0x02;
const PEDIDO_ENCENDER: u8 = 0x04;
const PEDIDO_LEER: u8 = 0x63;
const PEDIDO_ESCRIBIR: u8 = 0x66;
const DESTINO: u8 = 0x1f;
const DESTINO_UHW: u8 = 0x1e;

/// Los puntos de salida en el orden del descriptor: órdenes, y uno por acceso.
const SALIDA_ORDENES: usize = 0;
/// La descarga del firmware va por el de la categoría normal.
const SALIDA_DESCARGA: usize = 1;

const PENDIENTES: usize = 1024;

fn salida_de(acceso: Acceso) -> usize {
    match acceso {
        Acceso::Normal => 1,
        Acceso::Fondo => 2,
        Acceso::Video => 3,
        Acceso::Voz => 4,
    }
}

pub struct Llave {
    usb: Usb,
    chip: (u16, u8),
    pendientes: VecDeque<Vec<u8>>,
    esperando: u8,
    perdidas_de_guardar: u64,
}

/// Cabecera de 4 bytes (largo y tipo 0), los datos y el relleno final.
fn envolver(partes: &[&[u8]]) -> Vec<u8> {
    let largo: usize = partes.iter().map(|p| p.len()).sum();
    let total = largo + 4;
    let relleno = ((total + 3) & !3) - total + 4;
    let mut v = Vec::with_capacity(total + relleno);
    v.extend_from_slice(&(largo as u32 & 0xffff).to_le_bytes());
    for p in partes {
        v.extend_from_slice(p);
    }
    v.resize(total + relleno, 0);
    v
}

impl Llave {
    pub fn abrir(aparato: alloc::boxed::Box<dyn AparatoUsb>, avisos: Avisos) -> Result<Llave, Fallo> {
        // Dos entradas (tramas y eventos) y seis salidas.
        let usb = Usb::abrir(aparato, avisos, AVISO_RX, AVISO_TX, 2, 6)?;
        let mut l = Llave { usb, chip: (0, 0), pendientes: VecDeque::new(), esperando: 0, perdidas_de_guardar: 0 };
        let mut chip = l.leer(regs::HW_CHIPID) as u16;
        if chip == 0xffff || l.usb.ausente() {
            return Err(Fallo::ausente("el chip no contesta a la lectura de su identificador"));
        }
        if chip == 0x7961 && l.leer(regs::HW_BOUND) & 1 << 7 != 0 {
            chip = 0x7920;
        }
        // El MT7927 dice el número de su núcleo.
        if chip == 0x6639 {
            chip = 0x7927;
        }
        let rev = l.leer(regs::HW_REV) as u8;
        l.chip = (chip, rev);
        Ok(l)
    }

    fn leer_uhw(&mut self, registro: u32) -> u32 {
        self.usb.leer32(PEDIDO_LEER_UHW, DESTINO_UHW, registro)
    }

    fn escribir_uhw(&mut self, registro: u32, valor: u32) {
        self.usb.escribir32(PEDIDO_ESCRIBIR_UHW, DESTINO_UHW, registro, valor);
    }

    fn sin_reinicio_de_puntos(&mut self) {
        let v = self.leer_uhw(regs::EPCTL_RST_OPT);
        self.escribir_uhw(regs::EPCTL_RST_OPT, v & !regs::EPCTL_RST_OPT_BITS);
    }

    /// El MT7925 reinicia la radio por otro registro y avisa en otro.
    fn reiniciar_radio_7925(&mut self) -> Result<(), Fallo> {
        let v = self.leer_uhw(regs::CBTOP_WF_SUBSYS_RST_7925);
        self.escribir_uhw(regs::CBTOP_WF_SUBSYS_RST_7925, v | regs::CBTOP_WF_WHOLE_PATH);
        espera::pausa_ms(20);
        let v = self.leer_uhw(regs::CBTOP_WF_SUBSYS_RST_7925);
        self.escribir_uhw(regs::CBTOP_WF_SUBSYS_RST_7925, v & !regs::CBTOP_WF_WHOLE_PATH);
        for _ in 0..5 {
            if self.leer_uhw(regs::WFSYS_HECHO_7925) == regs::WFSYS_HECHO_7925_VALOR {
                return Ok(());
            }
            espera::pausa_ms(100);
        }
        Err(Fallo::plazo("el subsistema Wi-Fi no terminó de reiniciarse por USB"))
    }

    fn reiniciar_radio(&mut self) -> Result<(), Fallo> {
        // Se vacía lo que haya en vuelo antes de reiniciar.
        self.poner(regs::UDMA_WLCFG_0, regs::WL_RX_FLUSH);
        let _ = mediatek_wifi::registros::hubo(self, 1_000_000, regs::UDMA_WLCFG_0, regs::WL_RX_BUSY | regs::WL_TX_BUSY, 0);
        self.sin_reinicio_de_puntos();
        if es_siete(self.chip.0) {
            return self.reiniciar_radio_7925();
        }
        let v = self.leer_uhw(regs::CBTOP_WF_SUBSYS_RST);
        self.escribir_uhw(regs::CBTOP_WF_SUBSYS_RST, v | regs::CBTOP_WF_WHOLE_PATH);
        espera::pausa_us(20);
        let v = self.leer_uhw(regs::CBTOP_WF_SUBSYS_RST);
        self.escribir_uhw(regs::CBTOP_WF_SUBSYS_RST, v & !regs::CBTOP_WF_WHOLE_PATH);
        self.escribir_uhw(regs::UDMA_CONN_INFRA_STATUS_SEL, 0);
        for _ in 0..5 {
            let v = self.leer_uhw(regs::UDMA_CONN_INFRA_STATUS);
            if v != u32::MAX && v & regs::CONN_WFSYS_INIT_DONE != 0 {
                return Ok(());
            }
            espera::pausa_ms(100);
        }
        Err(Fallo::plazo("el subsistema Wi-Fi no terminó de reiniciarse por USB"))
    }

    fn encender_chip(&mut self) -> Result<(), Fallo> {
        self.usb.control_escribir(PEDIDO_ENCENDER, DESTINO, 0, 1, &[])?;
        esperar(self, "que el chip se encienda", 500_000, regs::CONN_ON_MISC, regs::MISC_FW_PWR_ON, regs::MISC_FW_PWR_ON)?;
        Ok(())
    }

    fn preparar_dma(&mut self) -> Result<(), Fallo> {
        // Precarga de las colas de salida que se usan.
        for (cola, base) in [(0u32, 0x80u32), (1, 0xc0), (2, 0x100), (3, 0x140), (4, 0x180), (16, 0x280), (17, 0x2c0)] {
            self.cambiar(regs::UW_TX_EXT_CTRL + cola * 4, 0x0fff_00ff, base << 16 | 4);
        }
        self.quitar(regs::UW_GLO_CFG, regs::GLO_OMIT_RX_INFO);
        self.poner(
            regs::UW_GLO_CFG,
            regs::GLO_OMIT_TX_INFO | regs::GLO_OMIT_RX_INFO_PFET2 | regs::GLO_FW_DWLD_BYPASS_DMASHDL | regs::GLO_TX_DMA_EN | regs::GLO_RX_DMA_EN,
        );
        // El reparto de páginas entre las colas.
        self.cambiar(regs::DMASHDL_REFILL, 0xffff_0000, 0xffe0_0000);
        self.quitar(regs::DMASHDL_PAGE, regs::DMASHDL_GROUP_SEQ_ORDER);
        self.cambiar(regs::DMASHDL_PKT_MAX_SIZE, 0x0fff_0fff, 1);
        for i in 0..16u32 {
            self.escribir(regs::DMASHDL_GROUP_QUOTA + i * 4, if i < 5 { 0x0fff_0003 } else { 0 });
        }
        for (i, v) in [0x3201_3201u32, 0x3201_3201, 0x5555_5444, 0x5555_5444].into_iter().enumerate() {
            self.escribir(regs::DMASHDL_Q_MAP + i as u32 * 4, v);
        }
        self.escribir(regs::DMASHDL_SCHED_SET, 0x7654_0132);
        self.escribir(regs::DMASHDL_SCHED_SET + 4, 0xfedc_ba98);
        self.poner(regs::DUMMY_CR, regs::NEED_REINIT);

        self.quitar(regs::UDMA_WLCFG_0, regs::WL_RX_FLUSH);
        self.poner(regs::UDMA_WLCFG_0, regs::WL_RX_EN | regs::WL_TX_EN | regs::WL_RX_MPSZ_PAD0 | regs::WL_TICK_1US_EN);
        self.cambiar(regs::UDMA_WLCFG_1, regs::WL_TX_TMOUT_LMT, regs::TX_TMOUT << 8);
        self.poner(regs::UDMA_WLCFG_0, regs::WL_TX_TMOUT_FUNC_EN);
        // Sin agregar en recepción: una trama por transferencia.
        self.quitar(regs::UDMA_WLCFG_0, regs::WL_RX_AGG_TO_LMT);
        self.quitar(regs::UDMA_WLCFG_1, regs::WL_RX_AGG_PKT_LMT);
        // Los eventos del MCU salen por el segundo punto de entrada.
        esperar(self, "que termine la recepción del DMA", 100_000, regs::UW_GLO_CFG, regs::GLO_RX_DMA_BUSY, 0)?;
        self.quitar(regs::UW_GLO_CFG, regs::GLO_RX_DMA_EN);
        self.poner(regs::WFDMA_HOST_CONFIG, regs::USB_RXEVT_EP4_EN);
        self.poner(regs::UW_GLO_CFG, regs::GLO_RX_DMA_EN);
        self.sin_reinicio_de_puntos();
        Ok(())
    }

    fn guardar(&mut self, p: Vec<u8>) {
        if self.pendientes.len() < PENDIENTES {
            self.pendientes.push_back(p);
        } else {
            self.perdidas_de_guardar = self.perdidas_de_guardar.saturating_add(1);
        }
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
        let siete = es_siete(self.chip.0);
        espera::hasta(plazo_us, || {
            for (_, p) in self.usb.recibidos() {
                let clase = if siete { connac3::clase(&p) } else { connac::clase(&p) };
                if hallado.is_none() && clase == Some(paquete::EVENTO) {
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

impl Transporte for Llave {
    fn es_usb(&self) -> bool {
        true
    }

    fn chip(&self) -> (u16, u8) {
        self.chip
    }

    fn preparar(&mut self) -> Result<(), Fallo> {
        self.usb.cancelar_todo();
        self.pendientes.clear();
        self.esperando = 0;
        // Con un firmware ya corriendo hay que reiniciar la radio antes.
        let estado = self.leer(regs::CONN_ON_MISC);
        if estado == u32::MAX && self.usb.ausente() {
            return Err(Fallo::nuevo(Causa::Ausente, "el adaptador se desconectó"));
        }
        if estado & regs::MISC_FW_N9_RDY != 0 {
            self.reiniciar_radio()?;
        }
        self.encender_chip()?;
        self.preparar_dma()?;
        self.poner(regs::UDMA_TX_QSEL, regs::UDMA_FW_DL_EN);
        self.usb.errores_rx = 0;
        self.usb.escuchar(2, 8, 4096);
        match self.usb.ultimo_fallo() {
            Some(f) if self.usb.ausente() => Err(Fallo::nuevo(Causa::Ausente, f)),
            _ => Ok(()),
        }
    }

    fn firmware_listo(&mut self) {
        self.quitar(regs::UDMA_TX_QSEL, regs::UDMA_FW_DL_EN);
    }

    fn transmitir(&mut self, txd: &[u32; 16], trama: &[u8], acceso: Acceso) -> Result<(), ErrorTx> {
        if self.usb.ausente() {
            return Err(ErrorTx::Ausente);
        }
        if trama.len() > 0x2000 {
            return Err(ErrorTx::Medida);
        }
        let salida = salida_de(acceso);
        if !self.usb.hay_lugar(salida) {
            self.esperando |= 1 << acceso as u8;
            return Err(ErrorTx::ColaLlena);
        }
        let mut d = [0u8; 64];
        for (i, palabra) in txd.iter().enumerate() {
            d[i * 4..i * 4 + 4].copy_from_slice(&palabra.to_le_bytes());
        }
        if self.usb.enviar(salida, envolver(&[&d, trama])) {
            Ok(())
        } else if self.usb.ausente() {
            Err(ErrorTx::Ausente)
        } else {
            Err(ErrorTx::ColaLlena)
        }
    }

    fn recoger(&mut self, _numero: u32) -> Llegada {
        let mut llegada = Llegada::default();
        while let Some(p) = self.pendientes.pop_front() {
            llegada.paquetes.push(p);
        }
        llegada.paquetes.extend(self.usb.recibidos().into_iter().map(|(_, p)| p));
        if !self.usb.recoger_envios().is_empty() && self.esperando != 0 {
            for a in Acceso::TODOS {
                if self.esperando & (1 << a as u8) != 0 && self.usb.hay_lugar(salida_de(a)) {
                    llegada.hay_lugar |= 1 << a as u8;
                }
            }
            self.esperando &= !llegada.hay_lugar;
        }
        llegada
    }

    fn hay_pendientes(&self) -> bool {
        !self.pendientes.is_empty()
    }

    fn detener(&mut self) {
        self.usb.cancelar_todo();
    }

    fn dormir(&mut self) -> Vec<String> {
        self.usb.cancelar_todo();
        Vec::new()
    }

    fn despertar(&mut self) -> Result<(), Fallo> {
        if self.usb.ausente() {
            return Err(Fallo::nuevo(Causa::Ausente, "el adaptador ya no está"));
        }
        Ok(())
    }

    fn presente(&mut self) -> bool {
        !self.usb.ausente()
    }

    fn resumen(&self) -> String {
        alloc::format!(
            "USB; errores de recepción {}, de envío {}, paquetes perdidos al esperar {}{}",
            self.usb.errores_rx,
            self.usb.errores_tx,
            self.perdidas_de_guardar,
            self.usb.ultimo_fallo().map(|f| alloc::format!("; último fallo: {}", f)).unwrap_or_default()
        )
    }
}
