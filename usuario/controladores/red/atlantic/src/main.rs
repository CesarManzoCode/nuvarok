//! Módulo de los Aquantia / Marvell AQtion: AQC100, 107, 108, 109, 111 y 112
//! (primera generación) y AQC113 a 116 (segunda). Anillos de descriptores de 16
//! bytes, una cola de envío y otra de recepción por vector, con reparto RSS.
//! El enlace lo lleva el firmware de la tarjeta. Fuentes: investigación I-080.

#![no_std]
#![no_main]

extern crate alloc;

mod fw;
mod regs;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use biblioteca::interfaz::{ModoInterrupcion, Paquete};
use controlador::familias::Comun;
use controlador::familias::red::{
    Capacidades, Contadores, ControladorRed, Despertar, Envio, ErrorTx, EstadoEnlace, Filtro, Negociar, Novedades,
    Reanudacion, Red, Suma, Trama, velocidades,
};
use controlador::modulo::Diario;
use controlador::pci::{Anillo, Capacidades as Pci, Coherente, Dma, Registros, Vectores, dma};
use controlador::{Avisos, Con, Contexto, Fallo, Regla, espera};
use ethernet_comun::{Buferes, Cabeceras, SOBRECARGA, TRAMAS_POR_VUELTA, Vigia, cabeceras, energia, mac};

use fw::Firmware;
use regs::*;

controlador::modulo! {
    nombre: "ctl-red-atlantic",
    familia: Red,
    reglas: &[
        // dato: lo que alcanza el modelo en Mb/s; 1 más si es de segunda generación.
        Regla::pci(0x1d6a, 0x00b1).dato(10_000), Regla::pci(0x1d6a, 0x80b1).dato(10_000),
        Regla::pci(0x1d6a, 0x07b1).dato(10_000), Regla::pci(0x1d6a, 0x87b1).dato(10_000),
        Regla::pci(0x1d6a, 0xd100).dato(10_000), Regla::pci(0x1d6a, 0xd107).dato(10_000),
        Regla::pci(0x1d6a, 0x08b1).dato(5000), Regla::pci(0x1d6a, 0x88b1).dato(5000),
        Regla::pci(0x1d6a, 0xd108).dato(5000), Regla::pci(0x1d6a, 0x11b1).dato(5000),
        Regla::pci(0x1d6a, 0x91b1).dato(5000),
        Regla::pci(0x1d6a, 0x09b1).dato(2500), Regla::pci(0x1d6a, 0x89b1).dato(2500),
        Regla::pci(0x1d6a, 0xd109).dato(2500), Regla::pci(0x1d6a, 0x12b1).dato(2500),
        Regla::pci(0x1d6a, 0x92b1).dato(2500),
        Regla::pci(0x1d6a, 0x04c0).dato(10_001), Regla::pci(0x1d6a, 0x14c0).dato(10_001),
        Regla::pci(0x1d6a, 0x34c0).dato(10_001), Regla::pci(0x1d6a, 0x94c0).dato(10_001),
        Regla::pci(0x1d6a, 0x93c0).dato(10_001), Regla::pci(0x1d6a, 0x12c0).dato(2501),
        Regla::pci(0x1d6a, 0x11c0).dato(1001),
    ],
    firmware: &[],
    iniciar: iniciar,
}

const DESCRIPTORES: usize = 512;
const BUFER: usize = 2048;
const COLAS_MAX: usize = 4;
const MTU_MAXIMO: usize = 9000;

struct Cola {
    tx_desc: Coherente,
    rx_desc: Coherente,
    tx_buf: Buferes,
    rx_buf: Buferes,
    tx: Anillo,
    rx_sig: usize,
    /// Trama que viene en varios búferes.
    parcial: Vec<u8>,
    mala: bool,
    vigia: Vigia,
}

impl Cola {
    fn nueva(dma: &Dma) -> Result<Cola, Fallo> {
        Ok(Cola {
            tx_desc: dma.coherente(DESCRIPTORES * 16)?,
            rx_desc: dma.coherente(DESCRIPTORES * 16)?,
            tx_buf: Buferes::nuevos(dma, DESCRIPTORES, BUFER)?,
            rx_buf: Buferes::nuevos(dma, DESCRIPTORES, BUFER)?,
            tx: Anillo::nuevo(DESCRIPTORES),
            rx_sig: 0,
            parcial: Vec::new(),
            mala: false,
            vigia: Vigia::default(),
        })
    }

    fn descriptor_tx(&self, i: usize, dir: u64, ctl1: u32, ctl2: u32) {
        self.tx_desc.escribir(i * 16, dir);
        self.tx_desc.escribir(i * 16 + 8, ctl1);
        self.tx_desc.escribir(i * 16 + 12, ctl2);
    }

    fn descriptor_rx(&self, i: usize) {
        self.rx_desc.escribir(i * 16, self.rx_buf.bus(i));
        self.rx_desc.escribir(i * 16 + 8, 0u64);
    }
}

struct Atlantic {
    regs: Registros,
    a2: bool,
    fw: Firmware,
    maximo_megas: u32,
    vectores: Option<Vectores>,
    aparato: Aparato,
    avisos: Avisos,
    diario: Diario,
    colas: Vec<Cola>,
    mac: [u8; 6],
    clave_rss: [u8; 40],
    enlace: EstadoEnlace,
    mtu: usize,
    filtro: Filtro,
    vlan: Option<Vec<u16>>,
    negociar: Negociar,
    despertar: Despertar,
    /// Lo sumado por los contadores del chip antes de cada reinicio.
    acumulado: [u64; 5],
    contadores: Contadores,
    reinicios: u64,
    suspendido: bool,
    ausente: bool,
}

/// Un vector para el enlace y uno por cola, o uno solo para todo.
fn pedir_vectores(aparato: &Aparato, avisos: &Avisos) -> Result<Vectores, Fallo> {
    Vectores::pedir_de(
        aparato,
        avisos,
        0,
        COLAS_MAX as u32 + 1,
        1,
        &[ModoInterrupcion::MsiX, ModoInterrupcion::Msi, ModoInterrupcion::Linea],
    )
}

fn colas_para(vectores: u32) -> usize {
    match vectores.saturating_sub(1) {
        0 | 1 => 1,
        2 | 3 => 2,
        _ => COLAS_MAX,
    }
}

fn iniciar(contexto: Contexto) -> Result<Box<dyn ControladorRed>, Fallo> {
    let Contexto { aparato, avisos, mut diario, dato, .. } = contexto;
    let aparato = aparato.pci()?;
    let pci = Pci::de(&aparato);
    pci.despertar()?;
    let a2 = dato % 10 == 1;
    let regs = Registros::bar(&aparato, 0, if a2 { 0x15000 } else { 0x9000 })?;
    if regs.leer32(FW_VERSION) == u32::MAX {
        return Err(Fallo::ausente("leer la versión del firmware"));
    }
    let firmware = fw::reiniciar(&regs, a2)?;
    let dma = Dma::nuevo(&aparato, 64)?;
    let vectores = pedir_vectores(&aparato, &avisos)?;
    let mut colas = Vec::new();
    for _ in 0..colas_para(vectores.cantidad()) {
        colas.push(Cola::nueva(&dma)?);
    }
    let mac = match fw::mac(&regs, &firmware)? {
        Some(m) if mac::valida(&m) => m,
        _ => {
            let m = mac::al_azar();
            diario.avisar(format!("la tarjeta no trae una MAC válida: se usa {}", mac::texto(&m)));
            m
        }
    };
    let mut clave_rss = [0u8; 40];
    for trozo in clave_rss.chunks_mut(6) {
        let azar = mac::al_azar();
        trozo.copy_from_slice(&azar[..trozo.len()]);
    }
    diario.anotar(format!(
        "AQtion de {} generación, {}: MAC {}, {} colas",
        if a2 { "segunda" } else { "primera" },
        firmware.texto(),
        mac::texto(&mac),
        colas.len()
    ));
    let mut chip = Atlantic {
        regs,
        a2,
        fw: firmware,
        maximo_megas: dato as u32 / 10 * 10,
        vectores: Some(vectores),
        aparato,
        avisos,
        diario,
        colas,
        mac,
        clave_rss,
        enlace: EstadoEnlace::default(),
        mtu: 1500,
        filtro: Filtro { todos_los_grupos: true, ..Filtro::default() },
        vlan: None,
        negociar: Negociar::Todo,
        despertar: Despertar::default(),
        acumulado: [0; 5],
        contadores: Contadores::default(),
        reinicios: 0,
        suspendido: false,
        ausente: false,
    };
    chip.aparato.bus_maestro(true).con("encender el bus maestro")?;
    chip.arrancar()?;
    Ok(Box::new(chip))
}

impl Atlantic {
    /// Cambia solo los bits de `mascara`, poniendo `valor` desde el primero.
    fn campo(&self, reg: usize, mascara: u32, valor: u32) {
        let v = (valor << mascara.trailing_zeros()) & mascara;
        self.regs.cambiar32(reg, mascara, v);
    }

    fn varios_vectores(&self) -> bool {
        self.vectores.as_ref().is_some_and(|v| v.cantidad() >= 2)
    }

    fn irq_enlace(&self) -> u32 {
        if self.varios_vectores() { 0 } else { IRQ_ENLACE_UNICA }
    }

    fn irq_cola(&self, q: usize) -> u32 {
        if self.varios_vectores() { q as u32 + 1 } else { 0 }
    }

    fn contadores_chip(&self) -> [u64; 5] {
        let r = &self.regs;
        let par = |reg| u64::from(r.leer32(reg)) | u64::from(r.leer32(reg + 4)) << 32;
        [
            par(DMA_RX_TRAMAS),
            par(DMA_RX_BYTES),
            par(DMA_TX_TRAMAS),
            par(DMA_TX_BYTES),
            u64::from(r.leer32(DMA_RX_PERDIDAS)),
        ]
    }

    /// Filtros de la segunda generación.
    fn filtro_art(&mut self, i: usize, etiqueta: u32, mascara: u32, accion: u32) {
        let r = &self.regs;
        if let Err(f) = espera::exigir("tomar la tabla de filtros", 10_000, || r.leer32(SEM_ART) == 1) {
            self.diario.avisar(format!("{}", f));
            return;
        }
        let i = i + self.fw.art_base;
        r.escribir32(art(i, 0), etiqueta);
        r.escribir32(art(i, 4), mascara);
        r.escribir32(art(i, 8), accion);
        r.escribir32(SEM_ART, 1);
    }

    fn poner_mac(&self, i: usize, m: Option<&[u8; 6]>) {
        self.campo(uc_alto(i), UC_EN, 0);
        let Some(m) = m else { return };
        self.regs.escribir32(uc_bajo(i), u32::from_be_bytes([m[2], m[3], m[4], m[5]]));
        self.campo(uc_alto(i), 0xffff, u32::from(u16::from_be_bytes([m[0], m[1]])));
        // Acción: al equipo.
        self.campo(uc_alto(i), 0x7_0000, 1);
        if self.a2 {
            self.campo(uc_alto(i), 0x03c0_0000, 1);
        }
        self.campo(uc_alto(i), UC_EN, 1);
    }

    fn aplicar_filtro(&mut self) {
        let grupos = self.filtro.grupos.len() + self.filtro.direcciones.len();
        let promiscuo = self.filtro.promiscuo;
        if self.a2 {
            // Sin la regla de descarte entra todo.
            let accion = if promiscuo { 0 } else { 1 };
            self.filtro_art(0, 0, 0x2f | 0x40, accion);
            self.filtro_art(1, 0, 0x4000 | 0x3c00, accion);
        }
        self.campo(L2BC, L2BC_PROMISC, u32::from(promiscuo));
        let todos = self.filtro.todos_los_grupos || grupos >= FILTROS_MAC;
        if !todos {
            let mut i = 1;
            for m in self.filtro.grupos.iter().chain(&self.filtro.direcciones) {
                self.poner_mac(i, Some(m));
                i += 1;
            }
            for j in i..FILTROS_MAC {
                self.poner_mac(j, None);
            }
        }
        self.campo(MCAST_MASCARA, MCAST_TODOS, u32::from(todos));
        self.campo(mcast(0), MCAST_EN, u32::from(todos));
    }

    fn camino_envio(&self) {
        self.campo(TPB_TX, 1 << 8, 1);
        self.campo(LSO_FLAG1, 0x0fff, 0x0ff6);
        self.campo(LSO_FLAG1, 0x0fff_0000, 0x0ff6);
        self.campo(LSO_FLAG2, 0x0fff, 0x0f7f);
        let tpo2 = self.a2 || self.fw.revision != 1;
        self.regs.escribir32(TPO2, if tpo2 { 1 << 16 } else { 0 });
        self.campo(TDM_DCA, 1 << 31, 0);
        self.campo(TDM_DCA, 0xf, 0);
        self.campo(TPB_TX, 1 << 2, 1);
        if tpo2 {
            self.campo(TPB_TX, 1 << 5, 0);
        }
    }

    fn camino_recepcion(&mut self) {
        let n = self.colas.len();
        self.campo(RPB_RX, 1 << 8, 0);
        self.campo(RPB_RX, 0x30, 0);
        if self.a2 {
            self.campo(REDIR2, 0x1ff, 0x1ff);
        }
        if n > 1 {
            self.campo(RPB_RX, 1 << 8, 1);
            self.campo(RPB_RX, 0x30, 1);
            let bits = if n == 2 { 0x1111_1111 } else { 0x2222_2222 };
            self.regs.escribir32(RSS_CONTROL1, 1 << 31 | bits);
        } else {
            self.regs.escribir32(RSS_CONTROL1, 0);
        }
        if !self.a2 {
            for i in 0..32 {
                self.campo(etype_filtro(i), 1 << 31, 0);
            }
        }
        for i in 0..FILTROS_MAC {
            self.campo(uc_alto(i), UC_EN, 0);
            self.campo(uc_alto(i), 0x7_0000, 1);
        }
        self.regs.escribir32(MCAST_MASCARA, 0);
        self.regs.escribir32(mcast(0), 0x0001_0fff);
        self.campo(VLAN_TPID, 0xffff_0000, 0x88a8);
        self.campo(VLAN_TPID, 0xffff, 0x8100);
        // Las VLAN pasan todas; se filtran al recibirlas.
        self.campo(VLAN_MODO, 1 << 1, 1);
        if self.a2 || self.fw.revision != 1 {
            self.campo(VLAN_MODO, 1 << 2, 1);
            self.campo(VLAN_MODO, 0x38, 1);
        }
        if self.a2 {
            self.campo(REC_TAB, 0xffff, 0xffff);
            self.campo(uc_alto(0), 0x03c0_0000, 1);
            self.campo(L2BC_TAG, 0x3f, 1);
            for i in 0..8u32 {
                // Cada prioridad a su clase: acción de clase, con reparto RSS.
                let tc = i % n as u32;
                self.filtro_art(ART_PCP_A_TC + i as usize, i << 29, 0xe000_0000, 1 << 8 | 0x80 | tc << 2 | 1);
            }
        } else {
            let rpf2 = self.fw.revision != 1;
            self.regs.escribir32(RX_TCP_RSS_HASH, if rpf2 { 0xf << 16 } else { 0 });
            self.campo(RX_TCP_RSS_HASH, 0xffff, 0x001e);
        }
        self.campo(L2BC, L2BC_EN, 1);
        self.campo(L2BC, 0x7000, 1);
        self.campo(L2BC, 0xffff_0000, 0xffff);
        self.campo(RX_DCA, 1 << 31, 0);
        self.campo(RX_DCA, 0xf, 0);
    }

    /// Reparto del búfer del chip y arbitraje, con una sola clase de tráfico.
    fn repartir(&self) {
        self.campo(DESC_RATE, 1 << 31, 0);
        self.campo(DESC_RATE, 0x7ff, 0xa);
        self.campo(DESC_VM_ARB, 1, 0);
        self.campo(DESC_TC_ARB, 3, 0);
        self.campo(DATA_TC_ARB, 1, 0);
        if self.a2 {
            self.campo(DATA_TCT, 0xffff_0000, 0xfff0);
            self.campo(DATA_TCT, 0x7fff, 0x640);
        } else {
            self.campo(DATA_TCT, 0x0fff_0000, 0xfff);
            self.campo(DATA_TCT, 0x1ff, 0x64);
        }
        self.campo(DESC_TCT, 0x0fff_0000, 0x50);
        self.campo(DESC_TCT, 0x1ff, 0x1e);
        let tx: u32 = if self.a2 { 128 } else { 160 };
        self.campo(TXB_TAM, 0xff, tx);
        self.campo(TXB_UMBRAL, 0x1fff_0000, tx * 32 * 66 / 100);
        self.campo(TXB_UMBRAL, 0x1fff, tx * 32 * 50 / 100);
        let rx: u32 = if self.a2 { 192 } else { 320 };
        self.campo(RXB_TAM, 0x1ff, rx);
        self.campo(RXB_XOFF, 1 << 31, 0);
        self.campo(RXB_XOFF, 0x3fff_0000, rx * 32 * 66 / 100);
        self.campo(RXB_XOFF, 0x3fff, rx * 32 * 50 / 100);
        for i in 0..8 {
            self.campo(TC_UPT, 7 << (i * 4), 0);
        }
        if self.a2 {
            self.campo(TPB_TX, 1 << 9, 1);
            let tx_mapa = [0u32, 0, 0x0101_0101, 0x0101_0101, 0x0202_0202, 0x0202_0202, 0x0303_0303, 0x0303_0303];
            for (i, v) in tx_mapa.into_iter().enumerate() {
                self.regs.escribir32(tx_q_tc(i), v);
            }
            for (i, v) in [0u32, 0x1111_1111, 0x2222_2222, 0x3333_3333].into_iter().enumerate() {
                self.regs.escribir32(rx_q_tc(i), v);
            }
        }
    }

    fn repartir_rss(&self) -> Result<(), Fallo> {
        let n = self.colas.len();
        if n == 1 {
            return Ok(());
        }
        if self.a2 {
            self.campo(REDIR2, 1 << 12, 0);
            for i in 0..64 {
                for tc in 0..4 {
                    self.campo(rss_redir2(tc, i), 0x1f << (5 * (tc & 3)), (tc * 8 + i % n) as u32);
                }
            }
        }
        let r = &self.regs;
        for (i, p) in self.clave_rss.chunks_exact(4).enumerate() {
            r.escribir32(RSS_CLAVE_DATO, u32::from_be_bytes([p[0], p[1], p[2], p[3]]));
            self.campo(RSS_CLAVE_DIR, 0x1f, 9 - i as u32);
            self.campo(RSS_CLAVE_DIR, 1 << 5, 1);
            espera::exigir("escribir la clave RSS", 10_000, || r.leer32(RSS_CLAVE_DIR) & 1 << 5 == 0)?;
        }
        // 64 entradas de 3 bits empaquetadas en palabras de 16.
        let (mut bits, mut resto, mut cola) = (0, 0u32, 0);
        for i in 0..12 {
            while bits < 16 {
                resto |= (cola as u32) << bits;
                bits += 3;
                cola = (cola + 1) % n;
            }
            r.escribir32(RSS_REDIR_DATO, resto & 0xffff);
            self.campo(RSS_REDIR_DIR, 0xf, i);
            self.campo(RSS_REDIR_DIR, 1 << 4, 1);
            espera::exigir("escribir el reparto RSS", 10_000, || r.leer32(RSS_REDIR_DIR) & 1 << 4 == 0)?;
            resto >>= 16;
            bits -= 16;
        }
        Ok(())
    }

    fn arrancar_cola(&mut self, q: usize) {
        let irq = self.irq_cola(q);
        // En el registro de reparto, las colas pares van arriba.
        let impar = q & 1 == 1;
        let (tx_irq, tx_en) = if impar { (0x1f << 16, 1 << 23) } else { (0x1f << 24, 1 << 31) };
        let (rx_irq, rx_en) = if impar { (0x1f, 1 << 7) } else { (0x1f << 8, 1 << 15) };
        let c = &mut self.colas[q];
        c.tx.vaciar();
        c.parcial.clear();
        c.mala = false;
        c.vigia.reiniciar();
        c.tx_desc.poner_cero(0, c.tx_desc.largo());
        c.rx_desc.poner_cero(0, c.rx_desc.largo());
        let (tx_bus, rx_bus) = (c.tx_desc.bus(), c.rx_desc.bus());

        let r = &self.regs;
        self.campo(tx_anillo(q, ANILLO_CTRL), TX_ANILLO_EN, 0);
        r.escribir32(tx_anillo(q, BASE_BAJA), tx_bus as u32);
        r.escribir32(tx_anillo(q, BASE_ALTA), (tx_bus >> 32) as u32);
        r.cambiar32(tx_anillo(q, ANILLO_CTRL), TX_ANILLO_LARGO, DESCRIPTORES as u32);
        // El anillo sigue donde el chip lo tenga.
        let donde = r.leer32(tx_anillo(q, COLA)) as usize % DESCRIPTORES;
        r.escribir32(tx_anillo(q, WRWB_UMBRAL), 0);
        self.campo(irq_map(q), tx_irq, irq);
        self.campo(irq_map(q), tx_en, 1);
        self.campo(tx_anillo(q, ANILLO_CTRL), TX_ANILLO_EN, 1);
        self.campo(tdm_dcad(q), 0x7f, 0);
        self.campo(tdm_dcad(q), 1 << 31, 0);

        self.campo(rx_anillo(q, ANILLO_CTRL), RX_ANILLO_EN, 0);
        r.escribir32(rx_anillo(q, BASE_BAJA), rx_bus as u32);
        r.escribir32(rx_anillo(q, BASE_ALTA), (rx_bus >> 32) as u32);
        r.cambiar32(rx_anillo(q, ANILLO_CTRL), RX_ANILLO_LARGO, DESCRIPTORES as u32);
        self.campo(rx_anillo(q, BUF_TAM), 0x000f, (BUFER / 1024) as u32);
        self.campo(rx_anillo(q, BUF_TAM), 0x0ff0, 0);
        r.cambiar32(rx_anillo(q, ANILLO_CTRL), RX_ANILLO_PARTIR, RX_ANILLO_VLAN);
        let cabeza = (r.leer32(rx_anillo(q, CABEZA)) & 0xfff) as usize % DESCRIPTORES;
        r.escribir32(rx_anillo(q, COLA), cabeza as u32);
        self.campo(irq_map(q), rx_irq, irq);
        self.campo(irq_map(q), rx_en, 1);
        for mascara in [0xff, 1 << 29, 1 << 30, 1 << 31] {
            self.campo(rx_dcad(q), mascara, 0);
        }
        self.campo(rx_anillo(q, ANILLO_CTRL), RX_ANILLO_EN, 1);

        // Los índices de los anillos propios se adelantan hasta los del chip.
        let c = &mut self.colas[q];
        for _ in 0..donde {
            c.tx.tomar();
            c.tx.soltar();
        }
        c.rx_sig = cabeza;
        for i in 0..DESCRIPTORES {
            c.descriptor_rx(i);
        }
    }

    fn entregar_recepcion(&self, q: usize) {
        dma::publicar();
        // Queda uno libre entre el final y el principio.
        let fin = (self.colas[q].rx_sig + DESCRIPTORES - 1) % DESCRIPTORES;
        self.regs.escribir32(rx_anillo(q, COLA), fin as u32);
    }

    fn pausar_interrupciones(&self) {
        self.campo(TX_WRWB, 1 << 1, 0);
        self.campo(TX_WRWB, 1 << 4, 1);
        self.campo(RX_WRWB, 1 << 2, 0);
        self.campo(RX_WRWB, 1 << 3, 1);
        for q in 0..self.colas.len() {
            // Mínimo y máximo en unidades de 2 µs.
            let tx = if self.a2 { tx2_moderacion(q) } else { tx_moderacion(q) };
            self.regs.escribir32(tx, 200 << 16 | 20 << 8 | 1 << 1);
            self.regs.escribir32(rx_moderacion(q), 60 << 16 | 6 << 8 | 1 << 1);
        }
    }

    fn velocidades_del_modelo(&self) -> u32 {
        let mut v = velocidades::M100 | velocidades::G1;
        for (megas, bit) in [(2500, velocidades::G2_5), (5000, velocidades::G5), (10_000, velocidades::G10)] {
            if self.maximo_megas >= megas {
                v |= bit;
            }
        }
        if self.a2 {
            v |= velocidades::M10;
        }
        v
    }

    fn pedir_enlace(&self) -> Result<(), Fallo> {
        let todas = self.velocidades_del_modelo();
        let que = match self.negociar {
            Negociar::Todo => todas,
            Negociar::Solo(v) | Negociar::Fijo(v, _) => v & todas,
        };
        fw::pedir_enlace(&self.regs, &self.fw, que, true)
    }

    /// Programa la tarjeta recién reiniciada.
    fn arrancar(&mut self) -> Result<(), Fallo> {
        if !self.a2 {
            self.regs.cambiar32(PCI_CONTROL6, 0x0707, 0x0404);
            self.regs.escribir32(TX_DMA_LIMITE, 24);
        } else {
            let fpga = self.regs.leer32(FPGA_VERSION);
            let razon = match fpga {
                0..0x0100_0000 => 1,
                0x0100_8502.. => 2,
                _ => 4,
            };
            self.campo(LAUNCHTIME, 0xff00, razon);
        }
        self.camino_envio();
        self.camino_recepcion();
        let m = self.mac;
        self.poner_mac(0, Some(&m));
        self.repartir();
        if self.a2 {
            self.campo(RPF_NEW_CTRL, 1 << 11, 1);
        }
        self.repartir_rss()?;

        let modo = match self.vectores.as_ref().map(|v| v.modo()) {
            Some(ModoInterrupcion::MsiX) => 2,
            Some(ModoInterrupcion::Msi) => 1,
            _ => 0,
        };
        self.regs.escribir32(INTR_CTRL, INTR_CTRL_RESET_DIS);
        self.campo(INTR_CTRL, INTR_CTRL_MULTIVEC, u32::from(self.varios_vectores()));
        self.campo(INTR_CTRL, INTR_CTRL_MODO, modo);
        self.regs.escribir32(INTR_AUTOMASK, u32::MAX);
        // Errores al vector 8 y el enlace al suyo.
        self.regs.escribir32(GEN_INTR_MAP0, 8 << 24 | 1 << 31 | 8 << 16 | 1 << 23);
        self.regs.escribir32(GEN_INTR_MAP3, 1 << 7 | self.irq_enlace());

        let cache = self.regs.leer32(RX_DESC_CACHE);
        self.campo(RX_DESC_CACHE, 1, (cache & 1) ^ 1);
        for q in 0..self.colas.len() {
            self.arrancar_cola(q);
        }
        self.pausar_interrupciones();
        for reg in [TPO_SUMA, RPO_SUMA] {
            self.campo(reg, 1 << 1, 1);
            self.campo(reg, 1 << 0, 1);
        }
        self.aplicar_filtro();

        let mut mascara = 1 << self.irq_enlace();
        for q in 0..self.colas.len() {
            mascara |= 1 << self.irq_cola(q);
        }
        self.regs.escribir32(INTR_MASK, mascara);
        self.regs.escribir32(INTR_STATUS_CLR, u32::MAX);
        self.campo(TPB_TX, TPB_TX_EN, 1);
        self.campo(RPB_RX, RPB_RX_EN, 1);
        for q in 0..self.colas.len() {
            self.entregar_recepcion(q);
        }
        self.pedir_enlace()
    }

    fn parar(&mut self) {
        let r = &self.regs;
        r.escribir32(INTR_MASK_CLR, u32::MAX);
        r.asentar(INTR_STATUS);
        self.campo(RPB_RX, RPB_RX_EN, 0);
        for q in 0..self.colas.len() {
            self.campo(tx_anillo(q, ANILLO_CTRL), TX_ANILLO_EN, 0);
            self.campo(rx_anillo(q, ANILLO_CTRL), RX_ANILLO_EN, 0);
        }
        let cache = self.regs.leer32(RX_DESC_CACHE);
        self.campo(RX_DESC_CACHE, 1, (cache & 1) ^ 1);
        espera::pausa_ms(1);
    }

    /// Reinicio entero: firmware, chip y anillos.
    fn rearrancar(&mut self) -> Result<(), Fallo> {
        let hasta_ahora = self.contadores_chip();
        for (a, v) in self.acumulado.iter_mut().zip(hasta_ahora) {
            *a = a.wrapping_add(v);
        }
        self.fw = fw::reiniciar(&self.regs, self.a2)?;
        self.enlace = EstadoEnlace::default();
        self.arrancar()
    }

    fn reiniciar(&mut self, motivo: &str) {
        self.reinicios += 1;
        self.diario.avisar(format!("{}: se reinicia la tarjeta", motivo));
        self.contadores.tx_errores += self.colas.iter().map(|c| c.tx.en_uso() as u64).sum::<u64>();
        self.parar();
        if let Err(f) = self.rearrancar() {
            self.diario.avisar(format!("el reinicio falló: {}", f));
        }
    }

    fn mirar_enlace(&mut self) -> Option<EstadoEnlace> {
        let nuevo = fw::enlace(&self.regs, &self.fw);
        if nuevo == self.enlace {
            return None;
        }
        self.enlace = nuevo;
        self.diario.anotar(nuevo.texto());
        Some(nuevo)
    }

    fn recoger_envios(&mut self, q: usize) {
        let cabeza = (self.regs.leer32(tx_anillo(q, CABEZA)) & 0x0fff) as usize;
        let c = &mut self.colas[q];
        if cabeza >= DESCRIPTORES {
            return;
        }
        while c.tx.cola().is_some_and(|i| i != cabeza) {
            c.tx.soltar();
        }
    }

    /// Recibe lo que haya en la cola; `true` si quedó algo por falta de cupo.
    fn recibir(&mut self, q: usize, tramas: &mut Vec<Trama>) -> bool {
        let cabeza = (self.regs.leer32(rx_anillo(q, CABEZA)) & 0x0fff) as usize;
        let maximo = self.mtu + SOBRECARGA;
        let mut hubo = false;
        let mut quedan = false;
        let c = &mut self.colas[q];
        for _ in 0..DESCRIPTORES {
            let i = c.rx_sig;
            if i == cabeza {
                break;
            }
            if tramas.len() >= TRAMAS_POR_VUELTA {
                quedan = true;
                break;
            }
            let estado = c.rx_desc.leer32(i * 16 + 8);
            let status = estado as u16;
            if status & RXS_LISTO == 0 {
                break;
            }
            dma::recoger();
            let tipo = c.rx_desc.leer32(i * 16);
            let total = (estado >> 16) as usize;
            let etiqueta = (c.rx_desc.leer32(i * 16 + 12) >> 16) as u16;
            let fin = status & RXS_EOP != 0;
            c.mala |= status & RXS_ERROR_MAC != 0 || tipo & RXD_ERROR_DMA != 0 || total > maximo;
            let n = if fin { total.saturating_sub(c.parcial.len()).min(BUFER) } else { BUFER };
            if !c.mala && c.parcial.len() + n <= maximo {
                c.rx_buf.leer(i, 0, n, &mut c.parcial);
            } else {
                c.mala = true;
            }
            if fin {
                let datos = core::mem::take(&mut c.parcial);
                let vlan = (tipo & RXD_VLAN != 0).then_some(etiqueta);
                let admitida = match (&self.vlan, vlan) {
                    (Some(lista), Some(v)) => lista.contains(&(v & 0xfff)),
                    _ => true,
                };
                if core::mem::take(&mut c.mala) || datos.len() < 14 {
                    self.contadores.rx_errores += 1;
                } else if admitida {
                    let bien = tipo & RXD_SUMA_L4 != 0
                        && status & RXS_L4_BIEN != 0
                        && !(tipo & RXD_SUMA_IP != 0 && status & RXS_IP_MAL != 0);
                    let suma = if bien { Suma::Bien } else { Suma::SinComprobar };
                    tramas.push(Trama { datos, suma, vlan, cola: q as u16 });
                }
            }
            // El chip escribió encima: se vuelve a poner la dirección.
            c.descriptor_rx(i);
            c.rx_sig = (i + 1) % DESCRIPTORES;
            hubo = true;
        }
        if hubo {
            self.entregar_recepcion(q);
        }
        quedan
    }
}

impl Drop for Atlantic {
    fn drop(&mut self) {
        if !self.ausente {
            self.parar();
        }
        let _ = self.aparato.bus_maestro(false);
    }
}

impl Comun for Atlantic {
    fn describir(&self) -> String {
        let mut s = format!(
            "AQtion, {}, hasta {} Mb/s\nMAC {}; {}; MTU {}\ninterrupción {} ({} colas); reinicios {}\n",
            self.fw.texto(),
            self.maximo_megas,
            mac::texto(&self.mac),
            self.enlace.texto(),
            self.mtu,
            self.vectores.as_ref().map_or("ninguna", |v| v.nombre()),
            self.colas.len(),
            self.reinicios,
        );
        for (q, c) in self.colas.iter().enumerate() {
            s.push_str(&format!("cola {}: {} descriptores de envío en vuelo\n", q, c.tx.en_uso()));
        }
        s
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        self.suspendido = true;
        if self.ausente {
            return notas;
        }
        self.parar();
        let _ = self.aparato.bus_maestro(false);
        if self.despertar.magico || self.despertar.enlace {
            let hecho = fw::armar_despertar(&self.regs, &self.fw, &self.mac, self.despertar)
                .and_then(|()| energia::pme(&Pci::de(&self.aparato), true));
            match hecho {
                Ok(()) => notas.push(String::from("despertar por red armado")),
                Err(f) => notas.push(format!("despertar por red: {}", f)),
            }
        } else if let Err(f) = fw::pedir_enlace(&self.regs, &self.fw, 0, false) {
            notas.push(format!("bajar el enlace: {}", f));
        }
        notas.push(String::from("colas paradas y bus maestro apagado"));
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        let perdidas = self.colas.iter().map(|c| c.tx.en_uso()).sum();
        Pci::de(&self.aparato).despertar()?;
        if self.regs.leer32(FW_VERSION) == u32::MAX {
            self.ausente = true;
            return Err(Fallo::ausente("reanudar"));
        }
        let _ = energia::pme(&Pci::de(&self.aparato), false);
        self.vectores = None;
        let vectores = pedir_vectores(&self.aparato, &self.avisos)?;
        if colas_para(vectores.cantidad()) < self.colas.len() {
            return Err(Fallo::protocolo("al reanudar hay menos vectores que colas"));
        }
        self.vectores = Some(vectores);
        self.aparato.bus_maestro(true).con("encender el bus maestro al reanudar")?;
        self.rearrancar()?;
        self.suspendido = false;
        Ok(Reanudacion { retomado: true, perdidas, notas: alloc::vec![String::from("tarjeta reiniciada y vuelta a programar")] })
    }
}

impl ControladorRed for Atlantic {
    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn chip(&self) -> String {
        format!("Aquantia AQtion de {} Mb/s", self.maximo_megas)
    }

    fn enlace(&self) -> EstadoEnlace {
        self.enlace
    }

    fn revisar_enlace(&mut self) -> Option<EstadoEnlace> {
        if self.suspendido || self.ausente {
            return None;
        }
        if self.regs.leer32(FW_VERSION) == u32::MAX {
            self.ausente = true;
            self.enlace = EstadoEnlace::default();
            return Some(self.enlace);
        }
        for q in 0..self.colas.len() {
            self.recoger_envios(q);
            let c = &mut self.colas[q];
            let marca = c.tx.cola().unwrap_or(0);
            if self.enlace.arriba && c.vigia.colgado(c.tx.en_uso(), marca) {
                self.reiniciar("una cola de envío no avanza hace 5 s");
                return Some(self.enlace);
            }
        }
        self.mirar_enlace()
    }

    fn atender(&mut self, numero: u32, _paquete: &Paquete) -> Novedades {
        let mut novedades = Novedades::default();
        if self.suspendido || self.ausente {
            return novedades;
        }
        let estado = self.regs.leer32(INTR_STATUS);
        if estado == u32::MAX && self.regs.leer32(FW_VERSION) == u32::MAX {
            self.ausente = true;
            return novedades;
        }
        self.regs.escribir32(INTR_STATUS_CLR, estado);
        self.contadores.interrupciones += 1;
        if estado & 1 << self.irq_enlace() != 0 {
            novedades.enlace = self.mirar_enlace();
        }
        let mut quedan = false;
        for q in 0..self.colas.len() {
            self.recoger_envios(q);
            quedan |= self.recibir(q, &mut novedades.tramas);
        }
        if let Some(v) = &self.vectores {
            if numero < v.cantidad() {
                let _ = v.confirmar(numero);
            }
        }
        if quedan {
            let _ = self.avisos.avisar(0, [0; 4]);
        }
        novedades
    }

    fn enviar(&mut self, envio: &Envio<'_>) -> Result<(), ErrorTx> {
        if self.suspendido {
            return Err(ErrorTx::Suspendido);
        }
        if self.ausente {
            return Err(ErrorTx::Ausente);
        }
        let q = usize::from(envio.cola);
        if q >= self.colas.len() || !cabeceras::envio_coherente(envio) {
            return Err(ErrorTx::NoSoportado);
        }
        let n = envio.datos.len();
        let maximo = if envio.segmentar.is_some() { 0xffff } else { self.mtu + 18 };
        if n < 14 || n > maximo {
            return Err(ErrorTx::Medida);
        }
        let cab = Cabeceras::de(envio.datos);
        let mut datos = Vec::new();
        let mut ctl1 = TXD_DATOS | TXD_FCS;
        let mut ctl2 = 0;
        let mut contexto = 0;
        let mut contexto2 = 0;
        let mut carga = n;
        if let Some(mss) = envio.segmentar {
            let c = cab.ok_or(ErrorTx::NoSoportado)?;
            datos = envio.datos.to_vec();
            if !c.preparar_segmentacion(&mut datos) {
                return Err(ErrorTx::NoSoportado);
            }
            let l2 = c.ip as u32;
            let l3 = (c.transporte - c.ip) as u32;
            let l4 = (c.total - c.transporte) as u32;
            contexto = TXD_CONTEXTO | TXC_TCP | l3 << 31 | l2 << 24;
            if c.ipv6 {
                contexto |= TXC_IPV6;
            }
            contexto2 = u32::from(mss) << 16 | l4 << 8 | l3 >> 1;
            ctl1 |= TXD_LSO | TXD_SUMA_L4 | if c.ipv6 { 0 } else { TXD_SUMA_IP };
            ctl2 |= TXD2_CONTEXTO;
            carga = n.saturating_sub(c.total);
        } else if envio.suma.is_some() {
            let c = cab.ok_or(ErrorTx::NoSoportado)?;
            ctl1 |= TXD_SUMA_L4 | if c.ipv6 { 0 } else { TXD_SUMA_IP };
        }
        if let Some(v) = envio.vlan {
            contexto |= TXD_CONTEXTO | u32::from(v) << 4;
            ctl1 |= TXD_VLAN;
            ctl2 |= TXD2_CONTEXTO;
        }
        ctl2 |= (carga as u32) << 14;
        let datos: &[u8] = if datos.is_empty() { envio.datos } else { &datos };
        let trozos = n.div_ceil(BUFER);
        let c = &mut self.colas[q];
        if c.tx.libres() < trozos + 1 {
            return Err(ErrorTx::ColaLlena);
        }
        if contexto != 0 {
            let i = c.tx.tomar().ok_or(ErrorTx::ColaLlena)?;
            c.descriptor_tx(i, 0, contexto, contexto2);
        }
        for (t, trozo) in datos.chunks(BUFER).enumerate() {
            let i = c.tx.tomar().ok_or(ErrorTx::ColaLlena)?;
            c.tx_buf.escribir(i, 0, trozo);
            let fin = if t + 1 == trozos { TXD_EOP | TXD_WB } else { 0 };
            c.descriptor_tx(i, c.tx_buf.bus(i), ctl1 | fin | (trozo.len() as u32) << 4, ctl2);
        }
        dma::publicar();
        let cabeza = c.tx.cabeza() as u32;
        self.regs.escribir32(tx_anillo(q, COLA), cabeza);
        Ok(())
    }

    fn capacidades(&self) -> Capacidades {
        let colas = self.colas.len() as u16;
        Capacidades {
            mtu_maximo: MTU_MAXIMO as u16,
            colas_envio: colas,
            colas_recepcion: colas,
            suma_envio: true,
            suma_recepcion: true,
            segmentacion: 0xffff,
            vlan: true,
            filtro: true,
            promiscuo: true,
            velocidades: self.velocidades_del_modelo(),
            despierta_magico: self.fw.tipo != fw::Tipo::Fw1,
            despierta_enlace: self.fw.tipo != fw::Tipo::Fw1,
        }
    }

    fn contadores(&self) -> Contadores {
        let mut t = self.acumulado;
        if !self.ausente {
            for (a, v) in t.iter_mut().zip(self.contadores_chip()) {
                *a = a.wrapping_add(v);
            }
        }
        let mut c = self.contadores.clone();
        (c.rx_tramas, c.rx_bytes, c.tx_tramas, c.tx_bytes, c.rx_perdidas) = (t[0], t[1], t[2], t[3], t[4]);
        c.otros.push((String::from("reinicios"), self.reinicios));
        c
    }

    fn fijar_mac(&mut self, m: [u8; 6]) -> Result<(), Fallo> {
        if !mac::valida(&m) {
            return Err(Fallo::no_soportado("usar como propia una dirección de grupo o vacía"));
        }
        self.mac = m;
        self.poner_mac(0, Some(&m));
        Ok(())
    }

    fn fijar_mtu(&mut self, mtu: u16) -> Result<(), Fallo> {
        let mtu = usize::from(mtu);
        if !(68..=MTU_MAXIMO).contains(&mtu) {
            return Err(Fallo::no_soportado("ese MTU"));
        }
        self.mtu = mtu;
        if self.a2 {
            self.regs.escribir32(A2_IN_MTU, (mtu + SOBRECARGA) as u32);
            // El firmware lo toma con el próximo cambio de enlace.
            self.pedir_enlace()?;
        }
        Ok(())
    }

    fn filtrar(&mut self, filtro: &Filtro) -> Result<(), Fallo> {
        self.filtro = filtro.clone();
        self.aplicar_filtro();
        Ok(())
    }

    fn filtrar_vlan(&mut self, vlan: Option<&[u16]>) -> Result<(), Fallo> {
        self.vlan = vlan.map(|v| v.to_vec());
        Ok(())
    }

    fn negociar(&mut self, como: Negociar) -> Result<(), Fallo> {
        if let Negociar::Solo(v) | Negociar::Fijo(v, _) = como {
            if v & self.velocidades_del_modelo() == 0 {
                return Err(Fallo::no_soportado("esas velocidades en este modelo"));
            }
        }
        self.negociar = como;
        self.pedir_enlace()
    }

    fn despertar_con(&mut self, que: Despertar) -> Result<(), Fallo> {
        if self.fw.tipo == fw::Tipo::Fw1 && (que.magico || que.enlace) {
            return Err(Fallo::no_soportado("despertar por red con firmware 1.x"));
        }
        self.despertar = que;
        Ok(())
    }
}
