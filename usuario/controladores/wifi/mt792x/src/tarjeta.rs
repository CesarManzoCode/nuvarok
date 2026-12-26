//! El chip por PCIe: anillos WFDMA, propiedad del firmware e interrupciones.

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use controlador::familias::wifi::{Acceso, ErrorTx};
use controlador::pci::{Coherente, Dma, Registros, Vectores};
use controlador::{Avisos, Causa, Fallo, espera};
use mediatek_wifi::anillos::{Envios, Recepciones};
use mediatek_wifi::connac::{self, paquete};
use mediatek_wifi::mcu::Mensajero;
use mediatek_wifi::pcie::Pcie;
use mediatek_wifi::registros::{Bus, esperar};

use crate::bus::{Llegada, Transporte};
use crate::regs;

/// Envíos que el firmware puede tener en su poder a la vez.
const FICHAS: usize = 256;
/// Lo que se reserva para la trama de cada uno.
const TAM_FICHA: usize = 2560;
/// El identificador de envío va marcado como válido; y el último trozo también.
const FICHA_VALIDA: u16 = 1 << 15;
const ULTIMO_TROZO: u16 = 1 << 15;
/// Tramas que se entregan por aviso.
const TANDA: usize = 256;
/// Paquetes que se guardan mientras se espera una respuesta del MCU.
const PENDIENTES: usize = 1024;

/// Las ventanas fijas del BAR: dirección del chip, desplazamiento y tamaño.
const VENTANAS: [(u32, u32, u32); 44] = [
    (0x820d_0000, 0x30000, 0x10000),
    (0x820e_d000, 0x24800, 0x0800),
    (0x820e_4000, 0x21000, 0x0400),
    (0x820e_7000, 0x21e00, 0x0200),
    (0x820e_b000, 0x24200, 0x0400),
    (0x820e_2000, 0x20800, 0x0400),
    (0x820e_3000, 0x20c00, 0x0400),
    (0x820e_5000, 0x21400, 0x0800),
    (0x0040_0000, 0x80000, 0x10000),
    (0x0041_0000, 0x90000, 0x10000),
    (0x4000_0000, 0x70000, 0x10000),
    (0x5400_0000, 0x02000, 0x1000),
    (0x5500_0000, 0x03000, 0x1000),
    (0x5800_0000, 0x06000, 0x1000),
    (0x5900_0000, 0x07000, 0x1000),
    (0x7c00_0000, 0xf0000, 0x10000),
    (0x7c02_0000, 0xd0000, 0x10000),
    (0x7c06_0000, 0xe0000, 0x10000),
    (0x8002_0000, 0xb0000, 0x10000),
    (0x8102_0000, 0xc0000, 0x10000),
    (0x820c_0000, 0x08000, 0x4000),
    (0x820c_8000, 0x0c000, 0x2000),
    (0x820c_c000, 0x0e000, 0x1000),
    (0x820c_d000, 0x0f000, 0x1000),
    (0x7403_0000, 0x10000, 0x10000),
    (0x820c_e000, 0x21c00, 0x0200),
    (0x820c_f000, 0x22000, 0x1000),
    (0x820e_0000, 0x20000, 0x0400),
    (0x820e_1000, 0x20400, 0x0200),
    (0x820e_9000, 0x23400, 0x0200),
    (0x820e_a000, 0x24000, 0x0200),
    (0x820e_c000, 0x24600, 0x0200),
    (0x820f_0000, 0xa0000, 0x0400),
    (0x820f_1000, 0xa0600, 0x0200),
    (0x820f_2000, 0xa0800, 0x0400),
    (0x820f_3000, 0xa0c00, 0x0400),
    (0x820f_4000, 0xa1000, 0x0400),
    (0x820f_5000, 0xa1400, 0x0800),
    (0x820f_7000, 0xa1e00, 0x0200),
    (0x820f_9000, 0xa3400, 0x0200),
    (0x820f_a000, 0xa4000, 0x0200),
    (0x820f_b000, 0xa4200, 0x0400),
    (0x820f_c000, 0xa4600, 0x0200),
    (0x820f_d000, 0xa4800, 0x0800),
];

/// Lo que cabe en el BAR se usa tal cual; el resto, por una ventana fija o por
/// la móvil.
fn traducir(r: &Registros, direccion: u32) -> Option<usize> {
    if direccion < 0x10_0000 {
        return Some(direccion as usize);
    }
    for (chip, bar, tam) in VENTANAS {
        if let Some(o) = direccion.checked_sub(chip)
            && o < tam
        {
            return Some(bar.saturating_add(o) as usize);
        }
    }
    let movil = (0x1800_0000..0x18c0_0000).contains(&direccion)
        || (0x7000_0000..0x7800_0000).contains(&direccion)
        || (0x7c00_0000..0x7c40_0000).contains(&direccion);
    if !movil || r.largo() <= regs::REMAP_L1 as usize + 4 {
        return None;
    }
    let ventana = regs::REMAP_L1 as usize;
    let v = (r.leer32(ventana) & 0xffff_0000) | (direccion >> 16);
    r.escribir32(ventana, v);
    // La lectura asienta la escritura antes de usar la ventana.
    let _ = r.leer32(ventana);
    Some(regs::REMAP_L1_BASE + (direccion & 0xffff) as usize)
}

pub struct Tarjeta {
    pcie: Pcie,
    vectores: Vectores,
    chip: (u16, u8),
    datos: Envios,
    ordenes: Envios,
    descarga: Envios,
    rx_mcu: Recepciones,
    /// El segundo anillo del MCU (el 7902 no lo tiene).
    rx_mcu_2: Option<Recepciones>,
    rx_datos: Recepciones,
    /// Las tramas en poder del firmware.
    cuerpos: Coherente,
    libres: Vec<u16>,
    ocupada: [bool; FICHAS],
    pendientes: VecDeque<Vec<u8>>,
    /// Accesos que se quedaron sin lugar.
    esperando: u8,
    fallidas: u64,
    perdidas_de_guardar: u64,
}

/// El anillo del MCU y la distribución de la precarga cambian en el 7902.
fn cola_de_ordenes(chip: u16) -> u32 {
    if chip == 0x7902 { 15 } else { 17 }
}

fn tomar_propiedad(pcie: &mut Pcie) -> Result<(), Fallo> {
    // Primero se le deja al firmware, para partir de un estado conocido.
    pcie.escribir(regs::CONN_ON_LPCTL, regs::LPCTL_SET_OWN);
    let _ = mediatek_wifi::registros::hubo(pcie, 50_000, regs::CONN_ON_LPCTL, regs::LPCTL_OWN_SYNC, regs::LPCTL_OWN_SYNC);
    for _ in 0..10 {
        pcie.escribir(regs::CONN_ON_LPCTL, regs::LPCTL_CLR_OWN);
        if mediatek_wifi::registros::hubo(pcie, 50_000, regs::CONN_ON_LPCTL, regs::LPCTL_OWN_SYNC, 0) {
            return Ok(());
        }
    }
    Err(Fallo::plazo("el firmware no soltó el chip (CONN_ON_LPCTL)"))
}

impl Tarjeta {
    pub fn abrir(aparato: Aparato, avisos: &Avisos) -> Result<Tarjeta, Fallo> {
        let mut pcie = Pcie::abrir(aparato, 0x10_0000, traducir)?;
        tomar_propiedad(&mut pcie)?;
        let mut chip = pcie.leer(regs::HW_CHIPID) as u16;
        if pcie.ausente() || chip == 0xffff {
            return Err(Fallo::ausente("el chip no contesta a la lectura de su identificador"));
        }
        if chip == 0x7961 && pcie.leer(regs::HW_BOUND) & 1 << 7 != 0 {
            chip = 0x7920;
        }
        let rev = pcie.leer(regs::HW_REV) as u8;
        let vectores = Vectores::pedir(&pcie.aparato, avisos, 0, 1, 1)?;
        let dma = Dma::nuevo(&pcie.aparato, 32)?;
        let en = |base: u32, cola: u32| base + cola * 0x10;
        let datos = Envios::nuevo(&dma, 256, 64, en(regs::TX_RING, 0))?;
        let ordenes = Envios::nuevo(&dma, 64, 2048, en(regs::TX_RING, cola_de_ordenes(chip)))?;
        let descarga = Envios::nuevo(&dma, 32, 4096, en(regs::TX_RING, 16))?;
        let rx_mcu = Recepciones::nuevo(&dma, if chip == 0x7902 { 512 } else { 64 }, 2048, en(regs::RX_RING, 0))?;
        let rx_mcu_2 = if chip == 0x7902 { None } else { Some(Recepciones::nuevo(&dma, 256, 2048, en(regs::RX_RING, 4))?) };
        let rx_datos = Recepciones::nuevo(&dma, 512, 2048, en(regs::RX_RING, 2))?;
        let cuerpos = dma.coherente(FICHAS * TAM_FICHA)?;
        Ok(Tarjeta {
            pcie,
            vectores,
            chip: (chip, rev),
            datos,
            ordenes,
            descarga,
            rx_mcu,
            rx_mcu_2,
            rx_datos,
            cuerpos,
            libres: (0..FICHAS as u16).rev().collect(),
            ocupada: [false; FICHAS],
            pendientes: VecDeque::new(),
            esperando: 0,
            fallidas: 0,
            perdidas_de_guardar: 0,
        })
    }

    fn reiniciar_radio(&mut self) -> Result<(), Fallo> {
        let p = &mut self.pcie;
        p.quitar(regs::WFSYS_SW_RST_B, regs::WFSYS_RST_B);
        espera::pausa_ms(50);
        p.poner(regs::WFSYS_SW_RST_B, regs::WFSYS_RST_B);
        esperar(p, "el reinicio del subsistema Wi-Fi", 500_000, regs::WFSYS_SW_RST_B, regs::WFSYS_INIT_DONE, regs::WFSYS_INIT_DONE)?;
        Ok(())
    }

    fn apagar_dma(&mut self) -> Result<(), Fallo> {
        let p = &mut self.pcie;
        p.quitar(
            regs::GLO_CFG,
            regs::GLO_TX_DMA_EN
                | regs::GLO_RX_DMA_EN
                | regs::GLO_BASE_PTR_CHAIN_EN
                | regs::GLO_OMIT_TX_INFO
                | regs::GLO_OMIT_RX_INFO
                | regs::GLO_OMIT_RX_INFO_PFET2,
        );
        esperar(p, "que el DMA termine", 100_000, regs::GLO_CFG, regs::GLO_TX_DMA_BUSY | regs::GLO_RX_DMA_BUSY, 0)?;
        p.quitar(regs::GLO_CFG_EXT0, regs::EXT0_TX_DMASHDL_EN);
        p.poner(regs::DMASHDL_SW_CONTROL, regs::DMASHDL_BYPASS);
        p.quitar(regs::RST, regs::RST_LOGICA | regs::RST_DMASHDL);
        p.poner(regs::RST, regs::RST_LOGICA | regs::RST_DMASHDL);
        Ok(())
    }

    /// Cuánto puede adelantar el chip de cada anillo, y dónde lo guarda.
    fn precarga(&mut self) {
        let siete = self.chip.0 == 0x7902;
        let rx: [u32; 5] = if siete { [0, 1, 2, 3, 3] } else { [0, 2, 3, 4, 5] };
        let mut base = 0u32;
        for (n, anillo) in rx.into_iter().enumerate() {
            if siete && n == 4 {
                break;
            }
            self.pcie.escribir(regs::RX_EXT_CTRL + anillo * 4, base << 16 | 4);
            base += 0x40;
        }
        let ultimos: [u32; 2] = if siete { [15, 16] } else { [16, 17] };
        for anillo in (0..7).chain(ultimos) {
            self.pcie.escribir(regs::TX_EXT_CTRL + anillo * 4, base << 16 | 4);
            base += 0x40;
        }
    }

    fn encender_dma(&mut self) {
        self.precarga();
        self.pcie.escribir(regs::PRI_DLY_INT_CFG0, 0);
        self.pcie.poner(
            regs::GLO_CFG,
            regs::GLO_TX_WB_DDONE
                | regs::GLO_LITTLE_ENDIAN
                | regs::GLO_CLK_GAT_DIS
                | regs::GLO_OMIT_TX_INFO
                | regs::GLO_DMA_SIZE_3
                | regs::GLO_FIFO_DIS_CHECK
                | regs::GLO_RX_WB_DDONE
                | regs::GLO_BASE_PTR_CHAIN_EN
                | regs::GLO_OMIT_RX_INFO_PFET2,
        );
        self.pcie.poner(regs::GLO_CFG, regs::GLO_TX_DMA_EN | regs::GLO_RX_DMA_EN);
        self.pcie.poner(regs::DUMMY_CR, regs::NEED_REINIT);
        self.pcie.escribir(regs::INT_ENA, regs::INT_TODAS);
        self.pcie.poner(regs::MCU2HOST_SW_INT_ENA, regs::MCU_CMD_WAKE_RX);
    }

    fn liberar(&mut self, p: &[u8]) {
        for l in connac::leer_liberados(p) {
            let f = usize::from(l.ficha);
            if f < FICHAS && self.ocupada[f] {
                self.ocupada[f] = false;
                self.libres.push(l.ficha);
                if l.fallida {
                    self.fallidas = self.fallidas.saturating_add(1);
                }
            }
        }
    }

    /// Los avisos de envíos terminados se atienden aquí; lo demás se entrega.
    fn repartir(&mut self, p: Vec<u8>) -> Option<Vec<u8>> {
        if connac::clase(&p) == Some(paquete::LIBERADOS) {
            self.liberar(&p);
            None
        } else {
            Some(p)
        }
    }

    fn guardar(&mut self, p: Vec<u8>) {
        if self.pendientes.len() < PENDIENTES {
            self.pendientes.push_back(p);
        } else {
            self.perdidas_de_guardar = self.perdidas_de_guardar.saturating_add(1);
        }
    }

    fn siguiente(&mut self, cual: usize) -> Option<Vec<u8>> {
        match cual {
            0 => self.rx_mcu.siguiente(),
            1 => self.rx_mcu_2.as_mut().and_then(Recepciones::siguiente),
            _ => self.rx_datos.siguiente(),
        }
    }

    fn empujar_recepciones(&mut self) {
        self.rx_mcu.empujar(&mut self.pcie);
        if let Some(r) = &mut self.rx_mcu_2 {
            r.empujar(&mut self.pcie);
        }
        self.rx_datos.empujar(&mut self.pcie);
    }

    /// El primer evento que haya en los anillos; el resto se guarda.
    fn buscar_evento(&mut self) -> Option<Vec<u8>> {
        let mut hallado = None;
        for cual in 0..3 {
            let mut vistos = 0;
            while hallado.is_none() && vistos < 1024 {
                let Some(p) = self.siguiente(cual) else { break };
                vistos += 1;
                if let Some(p) = self.repartir(p) {
                    if connac::clase(&p) == Some(paquete::EVENTO) {
                        hallado = Some(p);
                    } else {
                        self.guardar(p);
                    }
                }
            }
        }
        self.empujar_recepciones();
        hallado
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

impl Mensajero for Tarjeta {
    fn mandar_mcu(&mut self, mensaje: Vec<u8>, descarga: bool) -> Result<(), Fallo> {
        if self.pcie.ausente() {
            return Err(Fallo::ausente("el chip"));
        }
        let anillo = if descarga { &mut self.descarga } else { &mut self.ordenes };
        if mensaje.len() > anillo.tope() {
            return Err(Fallo::protocolo(alloc::format!("una orden de {} bytes no cabe en su anillo", mensaje.len())));
        }
        let pcie = &mut self.pcie;
        espera::exigir("lugar en la cola de órdenes del MCU", 1_000_000, || {
            anillo.recuperar(pcie);
            anillo.libres() > 0
        })?;
        anillo.poner_datos(&mensaje);
        anillo.empujar(pcie);
        Ok(())
    }

    fn evento_mcu(&mut self, plazo_us: u64) -> Result<Option<Vec<u8>>, Fallo> {
        let mut hallado = None;
        espera::hasta(plazo_us, || {
            hallado = self.buscar_evento();
            hallado.is_some() || !self.pcie.comprobar_presencia()
        });
        if self.pcie.ausente() {
            return Err(Fallo::nuevo(Causa::Ausente, "el chip salió del bus"));
        }
        Ok(hallado)
    }
}

impl Transporte for Tarjeta {
    fn es_usb(&self) -> bool {
        false
    }

    fn chip(&self) -> (u16, u8) {
        self.chip
    }

    fn preparar(&mut self) -> Result<(), Fallo> {
        tomar_propiedad(&mut self.pcie)?;
        self.pcie.escribir(regs::INT_ENA, 0);
        self.apagar_dma()?;
        self.reiniciar_radio()?;
        self.pcie.escribir(regs::PCIE_MAC_INT_ENABLE, 0xff);
        self.apagar_dma()?;
        self.pcie.escribir(regs::RST_DTX_PTR, u32::MAX);
        self.datos.programar(&mut self.pcie);
        self.ordenes.programar(&mut self.pcie);
        self.descarga.programar(&mut self.pcie);
        self.rx_mcu.programar(&mut self.pcie);
        if let Some(r) = &mut self.rx_mcu_2 {
            r.programar(&mut self.pcie);
        }
        self.rx_datos.programar(&mut self.pcie);
        // Tras el reinicio el firmware no conserva ninguna trama.
        self.libres = (0..FICHAS as u16).rev().collect();
        self.ocupada = [false; FICHAS];
        self.pendientes.clear();
        self.esperando = 0;
        self.encender_dma();
        self.pcie.escribir(regs::SWDEF_MODE, 0);
        match self.pcie.fallo() {
            Some(f) => Err(Fallo::protocolo(alloc::format!("preparar el chip: {}", f))),
            None => Ok(()),
        }
    }

    fn firmware_listo(&mut self) {}

    fn transmitir(&mut self, txd: &[u32; 16], trama: &[u8], acceso: Acceso) -> Result<(), ErrorTx> {
        if self.pcie.ausente() {
            return Err(ErrorTx::Ausente);
        }
        // El largo del trozo va en 12 bits.
        if trama.len() > TAM_FICHA {
            return Err(ErrorTx::Medida);
        }
        self.datos.recuperar(&mut self.pcie);
        if self.datos.libres() == 0 {
            self.esperando |= 1 << acceso as u8;
            return Err(ErrorTx::ColaLlena);
        }
        let Some(ficha) = self.libres.pop() else {
            self.esperando |= 1 << acceso as u8;
            return Err(ErrorTx::ColaLlena);
        };
        self.ocupada[usize::from(ficha)] = true;
        let o = usize::from(ficha) * TAM_FICHA;
        self.cuerpos.copiar_a(o, trama);
        // El descriptor (8 palabras) y la lista de trozos.
        let mut d = [0u8; 64];
        for (i, palabra) in txd.iter().take(8).enumerate() {
            d[i * 4..i * 4 + 4].copy_from_slice(&palabra.to_le_bytes());
        }
        d[32..34].copy_from_slice(&(ficha | FICHA_VALIDA).to_le_bytes());
        d[40..44].copy_from_slice(&(self.cuerpos.bus_en(o) as u32).to_le_bytes());
        d[44..46].copy_from_slice(&(trama.len() as u16 | ULTIMO_TROZO).to_le_bytes());
        self.datos.poner_datos(&d);
        self.datos.empujar(&mut self.pcie);
        Ok(())
    }

    fn recoger(&mut self, numero: u32) -> Llegada {
        let mut llegada = Llegada::default();
        self.pcie.escribir(regs::INT_ENA, 0);
        let causas = self.pcie.leer(regs::INT_STA);
        if causas == u32::MAX && !self.pcie.comprobar_presencia() {
            return llegada;
        }
        self.pcie.escribir(regs::INT_STA, causas);
        if causas & regs::INT_MCU != 0 {
            let c = self.pcie.leer(regs::MCU_CMD);
            self.pcie.escribir(regs::MCU_CMD, c);
        }
        while llegada.paquetes.len() < TANDA {
            let Some(p) = self.pendientes.pop_front() else { break };
            llegada.paquetes.push(p);
        }
        for cual in 0..3 {
            let mut vistos = 0;
            while llegada.paquetes.len() < TANDA && vistos < 1024 {
                let Some(p) = self.siguiente(cual) else { break };
                vistos += 1;
                if let Some(p) = self.repartir(p) {
                    llegada.paquetes.push(p);
                }
            }
        }
        llegada.quedan = llegada.paquetes.len() >= TANDA;
        self.empujar_recepciones();
        self.ordenes.recuperar(&mut self.pcie);
        self.datos.recuperar(&mut self.pcie);
        if self.esperando != 0 && self.datos.libres() > 0 && !self.libres.is_empty() {
            llegada.hay_lugar = core::mem::take(&mut self.esperando);
        }
        llegada.fallidas = core::mem::take(&mut self.fallidas);
        self.pcie.escribir(regs::INT_ENA, regs::INT_TODAS);
        if numero == 0 {
            let _ = self.vectores.confirmar(0);
        }
        llegada
    }

    fn hay_pendientes(&self) -> bool {
        !self.pendientes.is_empty()
    }

    fn detener(&mut self) {
        self.pcie.escribir(regs::INT_ENA, 0);
        let _ = self.apagar_dma();
    }

    fn dormir(&mut self) -> Vec<String> {
        self.detener();
        self.pcie.escribir(regs::CONN_ON_LPCTL, regs::LPCTL_SET_OWN);
        let mut notas = Vec::new();
        if !mediatek_wifi::registros::hubo(&mut self.pcie, 50_000, regs::CONN_ON_LPCTL, regs::LPCTL_OWN_SYNC, regs::LPCTL_OWN_SYNC) {
            notas.push(String::from("el firmware no tomó el chip antes de dormir"));
        }
        self.pcie.callar();
        notas
    }

    fn despertar(&mut self) -> Result<(), Fallo> {
        self.pcie.despertar()
    }

    fn presente(&mut self) -> bool {
        self.pcie.comprobar_presencia()
    }

    fn resumen(&self) -> String {
        alloc::format!(
            "PCIe, interrupciones {}; {} envíos en poder del firmware, {} paquetes perdidos al esperar{}",
            self.vectores.nombre(),
            FICHAS - self.libres.len(),
            self.perdidas_de_guardar,
            self.pcie.fallo().map(|f| alloc::format!(" {}", f)).unwrap_or_default()
        )
    }
}
