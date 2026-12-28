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
use mediatek_wifi::connac3;
use mediatek_wifi::mcu::Mensajero;
use mediatek_wifi::pcie::Pcie;
use mediatek_wifi::registros::{Bus, esperar};

use crate::bus::{Llegada, Transporte, es_siete};
use crate::regs;

/// Envíos que el firmware puede tener en su poder a la vez.
const FICHAS: usize = 256;
/// Lo que se reserva para la trama de cada uno: un A-MSDU de 7935 bytes.
const TAM_FICHA: usize = 8192;
/// Fichas por bloque contiguo de memoria (512 KiB cada bloque).
const POR_BLOQUE: usize = 64;
/// Lo más que cabe en un trozo de la lista del hardware, múltiplo de cuatro.
const TROZO_MAXIMO: usize = 4092;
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

/// Las del MT7925: otra distribución y otro registro de ventana móvil.
const VENTANAS_7925: [(u32, u32, u32); 30] = [
    (0x830c_0000, 0x0_0000, 0x1000),
    (0x5400_0000, 0x0_2000, 0x1000),
    (0x5500_0000, 0x0_3000, 0x1000),
    (0x5700_0000, 0x0_5000, 0x1000),
    (0x820c_0000, 0x0_8000, 0x4000),
    (0x820c_8000, 0x0_c000, 0x2000),
    (0x820c_c000, 0x0_e000, 0x2000),
    (0x7403_0000, 0x1_0000, 0x1000),
    (0x820e_0000, 0x2_0000, 0x0400),
    (0x820e_4000, 0x2_1000, 0x0400),
    (0x820e_5000, 0x2_1400, 0x0800),
    (0x820e_7000, 0x2_1e00, 0x0200),
    (0x820e_9000, 0x2_3400, 0x0200),
    (0x820e_d000, 0x2_4800, 0x0800),
    (0x820c_a000, 0x2_6000, 0x2000),
    (0x820d_0000, 0x3_0000, 0x10000),
    (0x820f_0000, 0xa_0000, 0x0400),
    (0x820f_4000, 0xa_1000, 0x0400),
    (0x820f_5000, 0xa_1400, 0x0800),
    (0x820f_7000, 0xa_1e00, 0x0200),
    (0x820f_9000, 0xa_3400, 0x0200),
    (0x820f_d000, 0xa_4800, 0x0800),
    (0x820c_4000, 0xa_8000, 0x4000),
    (0x820b_0000, 0xa_e000, 0x1000),
    (0x8002_0000, 0xb_0000, 0x10000),
    (0x8102_0000, 0xc_0000, 0x10000),
    (0x7c02_0000, 0xd_0000, 0x10000),
    (0x7c06_0000, 0xe_0000, 0x10000),
    (0x7c00_0000, 0xf_0000, 0x10000),
    (0x7002_0000, 0x1f_0000, 0x10000),
];
const REMAP_L1_7925: usize = 0x15_5024;
const REMAP_L1_BASE_7925: usize = 0x13_0000;

fn traducir_7925(r: &Registros, direccion: u32) -> Option<usize> {
    if direccion < 0x20_0000 {
        return Some(direccion as usize);
    }
    for (chip, bar, tam) in VENTANAS_7925 {
        if let Some(o) = direccion.checked_sub(chip)
            && o < tam
        {
            return Some(bar.saturating_add(o) as usize);
        }
    }
    let movil = (0x1800_0000..0x18c0_0000).contains(&direccion)
        || (0x7000_0000..0x7800_0000).contains(&direccion)
        || (0x7c00_0000..0x7c40_0000).contains(&direccion);
    if !movil || r.largo() <= REMAP_L1_7925 + 4 {
        return None;
    }
    let v = (r.leer32(REMAP_L1_7925) & 0x0000_ffff) | (direccion & 0xffff_0000);
    r.escribir32(REMAP_L1_7925, v);
    let _ = r.leer32(REMAP_L1_7925);
    Some(REMAP_L1_BASE_7925 + (direccion & 0xffff) as usize)
}

pub struct Tarjeta {
    pcie: Pcie,
    /// Es un MT7925 o un MT7927.
    siete: bool,
    /// Es un MT7927: otros anillos de recepción y otro reinicio.
    veintisiete: bool,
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
    cuerpos: Vec<Coherente>,
    libres: Vec<u16>,
    ocupada: [bool; FICHAS],
    pendientes: VecDeque<Vec<u8>>,
    /// Accesos que se quedaron sin lugar.
    esperando: u8,
    fallidas: u64,
    perdidas_de_guardar: u64,
}

/// El anillo del MCU y la distribución de la precarga cambian con el chip.
fn cola_de_ordenes(chip: u16) -> u32 {
    if matches!(chip, 0x7902 | 0x7925 | 0x7927) { 15 } else { 17 }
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
    /// `siete`: identificador PCI de MT7925; `veintisiete`: de MT7927.
    pub fn abrir(aparato: Aparato, avisos: &Avisos, siete: bool, veintisiete: bool) -> Result<Tarjeta, Fallo> {
        let siete = siete || veintisiete;
        let (minimo, mapa): (usize, mediatek_wifi::pcie::Traductor) = match (siete, veintisiete) {
            // El reinicio del MT7927 usa registros más allá de 0x1f8000.
            (_, true) => (0x20_0000, traducir_7925),
            (true, false) => (0x16_0000, traducir_7925),
            _ => (0x10_0000, traducir),
        };
        let mut pcie = Pcie::abrir(aparato, minimo, mapa)?;
        tomar_propiedad(&mut pcie)?;
        let mut chip = pcie.leer(regs::HW_CHIPID) as u16;
        if pcie.ausente() || chip == 0xffff {
            return Err(Fallo::ausente("el chip no contesta a la lectura de su identificador"));
        }
        if chip == 0x7961 && pcie.leer(regs::HW_BOUND) & 1 << 7 != 0 {
            chip = 0x7920;
        }
        if veintisiete {
            chip = 0x7927;
        }
        if siete {
            if !es_siete(chip) {
                return Err(Fallo::no_soportado(&alloc::format!("un MediaTek {:04x} con el identificador PCI del MT7925", chip)));
            }
            // Sin esto el chip no protege sus accesos al dormir.
            pcie.poner(regs::HW_EMI_CTL, regs::HW_EMI_SLPPROT_EN);
        }
        let rev = pcie.leer(regs::HW_REV) as u8;
        let vectores = Vectores::pedir(&pcie.aparato, avisos, 0, 1, 1)?;
        let dma = Dma::nuevo(&pcie.aparato, 32)?;
        let en = |base: u32, cola: u32| base + cola * 0x10;
        let datos = Envios::nuevo(&dma, 256, 64, en(regs::TX_RING, 0))?;
        let ordenes = Envios::nuevo(&dma, 64, 2048, en(regs::TX_RING, cola_de_ordenes(chip)))?;
        let descarga = Envios::nuevo(&dma, 32, 4096, en(regs::TX_RING, 16))?;
        let solo_uno = matches!(chip, 0x7902 | 0x7925);
        // El MT7927: eventos en el anillo 6, datos en el 4 y más datos en el 7.
        let (rx_mcu, rx_mcu_2, rx_datos) = if veintisiete {
            (
                Recepciones::nuevo(&dma, 512, 2048, en(regs::RX_RING, 6))?,
                Some(Recepciones::nuevo(&dma, 512, 2048, en(regs::RX_RING, 7))?),
                Recepciones::nuevo(&dma, 512, 2048, en(regs::RX_RING, 4))?,
            )
        } else {
            (
                Recepciones::nuevo(&dma, if solo_uno { 512 } else { 64 }, 2048, en(regs::RX_RING, 0))?,
                if solo_uno { None } else { Some(Recepciones::nuevo(&dma, 256, 2048, en(regs::RX_RING, 4))?) },
                Recepciones::nuevo(&dma, 512, 2048, en(regs::RX_RING, 2))?,
            )
        };
        let cuerpos = (0..FICHAS / POR_BLOQUE).map(|_| dma.coherente(POR_BLOQUE * TAM_FICHA)).collect::<Result<Vec<_>, _>>()?;
        Ok(Tarjeta {
            pcie,
            siete,
            veintisiete,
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

    /// El MT7927 reinicia la radio por su bloque de reinicios y espera a que su
    /// ROM quede ociosa, mirando antes y después el semáforo de propiedad.
    fn reiniciar_radio_7927(&mut self) -> Result<(), Fallo> {
        let semaforo = |p: &mut Pcie, registro: u32| {
            let antes = p.leer(regs::PCIE2AP_REMAP_WF_0_54);
            p.escribir(regs::PCIE2AP_REMAP_WF_0_54, (antes & 0xffff_0000) | 0x1807);
            espera::pausa_us(15);
            let _ = p.leer(registro);
            p.escribir(regs::PCIE2AP_REMAP_WF_0_54, antes);
            espera::pausa_us(15);
        };
        let p = &mut self.pcie;
        semaforo(p, regs::SEMA_OWN_STA);
        p.poner(regs::CBINFRA_RGU_WF_RST, regs::CBINFRA_WF_SUBSYS);
        espera::pausa_ms(2);
        p.quitar(regs::CBINFRA_RGU_WF_RST, regs::CBINFRA_WF_SUBSYS);
        espera::pausa_ms(8);
        p.escribir(regs::CBINFRA_MCU_OWN_SET, 1);
        esperar(p, "el reinicio del subsistema Wi-Fi", 200_000, regs::ROMCODE_INDEX, 0xffff, regs::MCU_OCIOSO)?;
        semaforo(p, regs::SEMA_OWN_STA_REP);
        Ok(())
    }

    fn reiniciar_radio(&mut self) -> Result<(), Fallo> {
        if self.veintisiete {
            return self.reiniciar_radio_7927();
        }
        let registro = if self.siete { regs::WFSYS_SW_RST_B_7925 } else { regs::WFSYS_SW_RST_B };
        let p = &mut self.pcie;
        p.quitar(registro, regs::WFSYS_RST_B);
        espera::pausa_ms(50);
        p.poner(registro, regs::WFSYS_RST_B);
        esperar(p, "el reinicio del subsistema Wi-Fi", 500_000, registro, regs::WFSYS_INIT_DONE, regs::WFSYS_INIT_DONE)?;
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
        if self.veintisiete {
            p.escribir(regs::RST_DTX_PTR, u32::MAX);
            p.escribir(regs::RST_DRX_PTR, u32::MAX);
        }
        Ok(())
    }

    /// Cuánto puede adelantar el chip de cada anillo, y dónde lo guarda.
    fn precarga(&mut self) {
        if self.veintisiete {
            let p = &mut self.pcie;
            let v = p.leer(regs::PREFETCH_CTRL);
            p.escribir(regs::PREFETCH_CTRL, v);
            for (i, v) in [0x0066_0077u32, 0x1100, 0x0030_004f, 0x0054_2200].into_iter().enumerate() {
                p.escribir(regs::PREFETCH_CFG0 + i as u32 * 4, v);
            }
            for (anillo, base, cuanto) in [(4u32, 0u32, 8u32), (6, 0x80, 8), (7, 0x100, 4)] {
                p.escribir(regs::RX_EXT_CTRL + anillo * 4, base << 16 | cuanto);
            }
            for (anillo, base, cuanto) in [(16u32, 0x140u32, 4u32), (15, 0x180, 0x10), (0, 0x280, 4)] {
                p.escribir(regs::TX_EXT_CTRL + anillo * 4, base << 16 | cuanto);
            }
            return;
        }
        if self.siete {
            for (anillo, base) in [(0u32, 0u32), (1, 0x40), (2, 0x80), (3, 0xc0)] {
                self.pcie.escribir(regs::RX_EXT_CTRL + anillo * 4, base << 16 | 4);
            }
            for (anillo, base, cuanto) in [(0u32, 0x100u32, 0x10u32), (1, 0x200, 0x10), (2, 0x300, 0x10), (3, 0x400, 0x10), (15, 0x500, 4), (16, 0x540, 4)] {
                self.pcie.escribir(regs::TX_EXT_CTRL + anillo * 4, base << 16 | cuanto);
            }
            return;
        }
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
        if self.veintisiete {
            self.pcie.cambiar(regs::GLO_CFG, regs::GLO_CSR_LBK_RX_Q_SEL_EN, regs::GLO_ADDR_EXT_EN | regs::GLO_FW_DWLD_BYPASS_DMASHDL);
        }
        if self.siete {
            // Prioridades de los anillos.
            self.pcie.poner(regs::UWFDMA0_GLO_CFG_EXT1, 1 << 28);
            self.pcie.poner(regs::INT_RX_PRI, 0x0f00);
            self.pcie.poner(regs::INT_TX_PRI, 0x7f00);
        }
        self.pcie.poner(regs::DUMMY_CR, regs::NEED_REINIT);
        let causas = self.causas();
        self.pcie.escribir(regs::INT_ENA, causas);
        self.pcie.poner(regs::MCU2HOST_SW_INT_ENA, regs::MCU_CMD_WAKE_RX);
    }

    /// Las interrupciones que se atienden.
    fn causas(&self) -> u32 {
        if self.veintisiete {
            regs::INT_TODAS_7927
        } else if self.siete {
            regs::INT_TODAS_7925
        } else {
            regs::INT_TODAS
        }
    }

    fn clase(&self, p: &[u8]) -> Option<u32> {
        if self.siete { connac3::clase(p) } else { connac::clase(p) }
    }

    fn liberar(&mut self, p: &[u8]) {
        let liberados = if self.siete { connac3::leer_liberados(p) } else { connac::leer_liberados(p) };
        for l in liberados {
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
        if self.clase(&p) == Some(paquete::LIBERADOS) {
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
                    if self.clase(&p) == Some(paquete::EVENTO) {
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
        if self.siete {
            self.pcie.escribir(regs::RST_DRX_PTR, u32::MAX);
        }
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
        let o = usize::from(ficha) % POR_BLOQUE * TAM_FICHA;
        let Some(cuerpos) = self.cuerpos.get(usize::from(ficha) / POR_BLOQUE) else { return Err(ErrorTx::Medida) };
        cuerpos.copiar_a(o, trama);
        let bus = cuerpos.bus_en(o) as u32;
        // El descriptor (8 palabras) y la lista de trozos.
        let mut d = [0u8; 64];
        for (i, palabra) in txd.iter().take(8).enumerate() {
            d[i * 4..i * 4 + 4].copy_from_slice(&palabra.to_le_bytes());
        }
        d[32..34].copy_from_slice(&(ficha | FICHA_VALIDA).to_le_bytes());
        // El largo de cada trozo va en 12 bits: una trama larga va en dos.
        let primero = trama.len().min(TROZO_MAXIMO);
        let resto = trama.len() - primero;
        d[40..44].copy_from_slice(&bus.to_le_bytes());
        if resto == 0 {
            d[44..46].copy_from_slice(&(primero as u16 | ULTIMO_TROZO).to_le_bytes());
        } else {
            d[44..46].copy_from_slice(&(primero as u16).to_le_bytes());
            d[46..48].copy_from_slice(&(resto as u16 | ULTIMO_TROZO).to_le_bytes());
            d[48..52].copy_from_slice(&(bus + primero as u32).to_le_bytes());
        }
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
        let causas = self.causas();
        self.pcie.escribir(regs::INT_ENA, causas);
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
