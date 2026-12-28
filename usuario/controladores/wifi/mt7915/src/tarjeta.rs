//! El chip por PCIe: anillos WFDMA, propiedad del firmware, reinicio de la
//! radio e interrupciones.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use controlador::familias::wifi::{Acceso, ErrorTx};
use controlador::pci::{Coherente, Dma, Vectores};
use controlador::{Avisos, Causa, Fallo, espera};
use mediatek_wifi::anillos::{Envios, Recepciones};
use mediatek_wifi::bytes;
use mediatek_wifi::connac::{self, paquete};
use mediatek_wifi::mcu::Mensajero;
use mediatek_wifi::pcie::Pcie;
use mediatek_wifi::registros::{Bus, hubo};

use crate::regs::{self, Mapa};

/// Envíos que el firmware puede tener en su poder a la vez.
const FICHAS: usize = 512;
/// Lo que se reserva para la trama de cada uno: un A-MSDU de 7935 bytes.
const TAM_FICHA: usize = 8192;
/// Fichas por bloque contiguo de memoria (512 KiB cada bloque).
const POR_BLOQUE: usize = 64;
/// El descriptor del chip y la lista de trozos para el firmware.
const TXWI: usize = 32 + 44;
/// El comienzo de la trama que el firmware mira junto al descriptor.
const VISTA: usize = 72;
/// Tramas que se entregan por aviso.
const TANDA: usize = 256;
/// Paquetes que se guardan mientras se espera una respuesta del MCU.
const PENDIENTES: usize = 1024;
/// El informe de envíos terminados de formato antiguo.
const LIBERADOS_V0: u32 = 0x18;

/// Indicaciones al firmware de la lista de trozos.
const CT_APLICAR_TXD: u16 = 1 << 0;
const CT_GESTION: u16 = 1 << 2;
const CT_SIN_CIFRAR: u16 = 1 << 3;
const CT_DEL_ANFITRION: u16 = 1 << 7;

/// Lo recogido tras un aviso.
#[derive(Default)]
pub struct Llegada {
    /// Paquetes del chip, con su descriptor de recepción delante.
    pub paquetes: Vec<Vec<u8>>,
    /// Accesos (bit por `Acceso`) donde volvió a haber lugar.
    pub hay_lugar: u8,
    /// Envíos que el chip soltó sin poder entregarlos.
    pub fallidas: u64,
    /// Quedó más de lo que se entrega de una vez.
    pub quedan: bool,
    /// El firmware dio un error del que no sale solo.
    pub grave: Option<u32>,
}

/// Cómo mandar una trama.
pub struct Salida<'a> {
    pub banda: u8,
    pub txd: &'a [u32; 16],
    pub trama: &'a [u8],
    pub acceso: Acceso,
    /// El BSS de la interfaz.
    pub bss: u8,
    /// La trama la cifra el chip.
    pub cifrada: bool,
    pub gestion: bool,
}

pub struct Tarjeta {
    pcie: Pcie,
    vectores: Vectores,
    pub mapa: Mapa,
    /// 0x7915 o 0x7906 (MT7916).
    pub chip: u16,
    /// Un anillo de datos por banda.
    datos: [Envios; 2],
    ordenes: Envios,
    ordenes_wa: Envios,
    descarga: Envios,
    /// Los del MCU (eventos y envíos terminados) y después los de datos.
    rx: Vec<Recepciones>,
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

/// Las fichas que un informe de envíos terminados devuelve, y si fallaron.
fn leer_liberados(p: &[u8], clase: u32, mut hecho: impl FnMut(u16, bool)) {
    let Some(control) = bytes::le16(p, 2) else { return };
    let mut o = 8;
    if clase == LIBERADOS_V0 {
        for _ in 0..control & 0x7f {
            let Some(ficha) = bytes::le16(p, o) else { return };
            hecho(ficha, false);
            o += 2;
        }
        return;
    }
    let total = usize::from(control & 0x3ff);
    // La versión 4 lleva dos fichas por palabra.
    let v3 = bytes::le32(p, 4).is_some_and(|v| (v >> 16) & 7 == 4);
    let mut cuenta = 0;
    while cuenta < total {
        let Some(info) = bytes::le32(p, o) else { return };
        o += 4;
        // Bit 31: de qué estación son las que siguen.
        if info & 1 << 31 != 0 {
            continue;
        }
        if !v3 {
            let fallida = info & 1 << 15 != 0 && (info >> 13) & 3 != 0;
            hecho((info >> 16) as u16 & 0x7fff, fallida);
            cuenta += 1;
            continue;
        }
        // Bit 30: cuántos intentos costó, sin fichas.
        if info & 1 << 30 != 0 {
            continue;
        }
        for i in 0..2 {
            let ficha = (info >> (15 * i)) as u16 & 0x7fff;
            if ficha != 0x7fff {
                hecho(ficha, false);
                cuenta += 1;
            }
        }
    }
}

impl Tarjeta {
    pub fn abrir(aparato: Aparato, avisos: &Avisos, chip: u16) -> Result<Tarjeta, Fallo> {
        let siete_quince = chip == 0x7915;
        let (mapa, traducir): (Mapa, mediatek_wifi::pcie::Traductor) =
            if siete_quince { (regs::MAPA_7915, regs::traducir_7915) } else { (regs::MAPA_7916, regs::traducir_7916) };
        let pcie = Pcie::abrir(aparato, regs::BAR_MINIMO, traducir)?;
        let vectores = Vectores::pedir(&pcie.aparato, avisos, 0, 1, 1)?;
        let dma = Dma::nuevo(&pcie.aparato, 32)?;
        // El 7915 manda y recibe del MCU por su segundo motor.
        let mcu = if siete_quince { regs::WFDMA1 } else { regs::WFDMA0 };
        let tx = |cola: u32| mcu + regs::ANILLOS_TX + cola * 0x10;
        let rx = |motor: u32, cola: u32| motor + regs::ANILLOS_RX + cola * 0x10;
        let datos = [
            Envios::nuevo(&dma, 512, 256, tx(regs::COLA_BANDA0))?,
            Envios::nuevo(&dma, 512, 256, tx(regs::COLA_BANDA1))?,
        ];
        let ordenes = Envios::nuevo(&dma, 64, 2048, tx(regs::COLA_WM))?;
        let ordenes_wa = Envios::nuevo(&dma, 16, 2048, tx(regs::COLA_WA))?;
        let descarga = Envios::nuevo(&dma, 32, 4096, tx(regs::COLA_DESCARGA))?;
        // Motor, cola y entradas de cada anillo de llegada.
        let llegadas: &[(u32, u32, usize)] = if siete_quince {
            &[(regs::WFDMA1, 0, 128), (regs::WFDMA1, 1, 512), (regs::WFDMA1, 2, 512), (regs::WFDMA0, 0, 512), (regs::WFDMA0, 1, 512)]
        } else {
            &[
                (regs::WFDMA0, 0, 128),
                (regs::WFDMA0, 1, 512),
                (regs::WFDMA0, 2, 512),
                (regs::WFDMA0, 3, 512),
                (regs::WFDMA0, 4, 512),
                (regs::WFDMA0, 5, 512),
            ]
        };
        let mut anillos = Vec::with_capacity(llegadas.len());
        for &(motor, cola, n) in llegadas {
            anillos.push(Recepciones::nuevo(&dma, n, 2048, rx(motor, cola))?);
        }
        let cuerpos = (0..FICHAS / POR_BLOQUE).map(|_| dma.coherente(POR_BLOQUE * TAM_FICHA)).collect::<Result<Vec<_>, _>>()?;
        Ok(Tarjeta {
            pcie,
            vectores,
            mapa,
            chip,
            datos,
            ordenes,
            ordenes_wa,
            descarga,
            rx: anillos,
            cuerpos,
            libres: (0..FICHAS as u16).rev().collect(),
            ocupada: [false; FICHAS],
            pendientes: VecDeque::new(),
            esperando: 0,
            fallidas: 0,
            perdidas_de_guardar: 0,
        })
    }

    fn siete_quince(&self) -> bool {
        self.chip == 0x7915
    }

    fn motores(&self) -> &'static [u32] {
        if self.siete_quince() { &[regs::WFDMA0, regs::WFDMA1] } else { &[regs::WFDMA0] }
    }

    pub fn tomar_propiedad(&mut self) -> Result<(), Fallo> {
        let p = &mut self.pcie;
        p.escribir(regs::LPCR_HOST, regs::LPCR_DRV_OWN);
        if !hubo(p, 500_000, regs::LPCR_HOST, regs::LPCR_FW_OWN_STAT, 0) {
            return Err(Fallo::plazo("el firmware no soltó el chip (LPCR_HOST)"));
        }
        p.escribir(regs::LPCR_HOST_IRQ_STAT, 1);
        Ok(())
    }

    /// Reinicia el subsistema Wi-Fi: su procesador vuelve al código de ROM.
    fn reiniciar_radio(&mut self) -> Result<(), Fallo> {
        let siete_quince = self.siete_quince();
        let p = &mut self.pcie;
        if !siete_quince {
            p.poner(regs::SUBSYS_RST_7916, 1);
            espera::pausa_ms(20);
            p.quitar(regs::SUBSYS_RST_7916, 1);
            espera::pausa_ms(20);
            return Ok(());
        }
        p.escribir(regs::DUMMY_CR, regs::DUMMY_MARCA);
        // Control por programa: reiniciar, soltar y devolverlo al hardware.
        let mut v = regs::PWR_LLAVE | regs::PWR_SW_PWR_ON | regs::PWR_PWR_ON;
        v |= regs::PWR_SW_RST;
        p.escribir(regs::PWR_CTRL, v);
        v &= !regs::PWR_SW_RST;
        p.escribir(regs::PWR_CTRL, v);
        v |= regs::PWR_SW_RST;
        p.escribir(regs::PWR_CTRL, v);
        v = v & !regs::PWR_SW_RST | regs::PWR_HW_CTRL;
        p.escribir(regs::PWR_CTRL, v);
        if !hubo(p, 1_000_000, regs::DUMMY_CR, regs::DUMMY_INICIAL, regs::DUMMY_INICIAL) {
            return Err(Fallo::plazo("el subsistema Wi-Fi no se reinició"));
        }
        p.quitar(regs::TOP_MISC, regs::FW_STATE);
        espera::pausa_ms(100);
        Ok(())
    }

    fn apagar_dma(&mut self) {
        for &motor in self.motores() {
            let bits = regs::RST_LOGICA | regs::RST_DMASHDL;
            self.pcie.quitar(motor + regs::RST, bits);
            self.pcie.poner(motor + regs::RST, bits);
            self.pcie.quitar(
                motor + regs::GLO_CFG,
                regs::GLO_TX_DMA_EN | regs::GLO_RX_DMA_EN | regs::GLO_OMIT_TX_INFO | regs::GLO_OMIT_RX_INFO | regs::GLO_OMIT_RX_INFO_PFET2,
            );
        }
    }

    /// Cuánto puede adelantar el chip de cada anillo, y dónde lo guarda.
    fn precarga(&mut self) {
        let siete_quince = self.siete_quince();
        let mcu = if siete_quince { regs::WFDMA1 } else { regs::WFDMA0 };
        let tx = |cola: u32| mcu + regs::PRECARGA_TX + cola * 4;
        let rx = |motor: u32, cola: u32| motor + regs::PRECARGA_RX + cola * 4;
        let mut lugares = Vec::from([
            (tx(regs::COLA_DESCARGA), 0x000),
            (tx(regs::COLA_WM), 0x040),
            (tx(regs::COLA_BANDA0), 0x080),
            (tx(regs::COLA_BANDA1), 0x0c0),
            (tx(regs::COLA_WA), 0x100),
        ]);
        if siete_quince {
            lugares.extend_from_slice(&[
                (rx(regs::WFDMA1, 0), 0x140),
                (rx(regs::WFDMA1, 1), 0x180),
                (rx(regs::WFDMA1, 2), 0x1c0),
                (rx(regs::WFDMA0, 0), 0x200),
                (rx(regs::WFDMA0, 1), 0x240),
            ]);
        } else {
            for cola in 0..6 {
                // WM, WA, WA de la banda 0, WA de la banda 1, banda 0, banda 1.
                lugares.push((rx(regs::WFDMA0, cola), 0x140 + 0x40 * cola));
            }
        }
        for (registro, base) in lugares {
            self.pcie.escribir(registro, base << 16 | 4);
        }
        if siete_quince {
            // El 7915 pide dejar puesto el anillo que sigue al último usado.
            self.pcie.escribir(tx(regs::COLA_WA + 1), 0x140 << 16);
            self.pcie.escribir(rx(regs::WFDMA1, 3), 0x200 << 16);
            self.pcie.escribir(rx(regs::WFDMA0, 2), 0x280 << 16);
        }
    }

    fn encender_dma(&mut self) {
        let siete_quince = self.siete_quince();
        for &motor in self.motores() {
            self.pcie.escribir(motor + regs::RST_DTX_PTR, u32::MAX);
            self.pcie.escribir(motor + regs::PRI_DLY_INT_CFG0, 0);
        }
        if !siete_quince {
            self.pcie.escribir(regs::WFDMA0 + regs::PRI_DLY_INT_CFG1, 0);
            self.pcie.escribir(regs::WFDMA0 + regs::PRI_DLY_INT_CFG2, 0);
        }
        self.precarga();
        for &motor in self.motores() {
            self.pcie.poner(motor + regs::BUSY_ENA, regs::BUSY_ENA_TODO);
        }
        let _ = hubo(&mut self.pcie, 1_000, regs::HIF_MISC, regs::HIF_MISC_OCUPADO, 0);
        self.pcie.poner(
            regs::WFDMA0 + regs::GLO_CFG,
            regs::GLO_TX_DMA_EN | regs::GLO_RX_DMA_EN | regs::GLO_OMIT_TX_INFO | regs::GLO_OMIT_RX_INFO_PFET2,
        );
        if siete_quince {
            self.pcie.poner(
                regs::WFDMA1 + regs::GLO_CFG,
                regs::GLO_TX_DMA_EN | regs::GLO_RX_DMA_EN | regs::GLO_OMIT_TX_INFO | regs::GLO_OMIT_RX_INFO,
            );
        }
    }

    fn causas(&self) -> u32 {
        if self.siete_quince() { regs::INT_7915 } else { regs::INT_7916 }
    }

    /// Reinicia la radio y deja listos los anillos, antes de cargar el
    /// firmware.
    pub fn preparar(&mut self) -> Result<(), Fallo> {
        self.tomar_propiedad()?;
        self.pcie.escribir(self.mapa.int_mascara, 0);
        self.reiniciar_radio()?;
        self.apagar_dma();
        self.pcie.quitar(regs::HOST_CONFIG, regs::HOST_CONFIG_WED);
        for a in &mut self.datos {
            a.programar(&mut self.pcie);
        }
        self.ordenes.programar(&mut self.pcie);
        self.ordenes_wa.programar(&mut self.pcie);
        self.descarga.programar(&mut self.pcie);
        for r in &mut self.rx {
            r.programar(&mut self.pcie);
        }
        // Tras el reinicio el firmware no conserva ninguna trama.
        self.libres = (0..FICHAS as u16).rev().collect();
        self.ocupada = [false; FICHAS];
        self.pendientes.clear();
        self.esperando = 0;
        self.encender_dma();
        self.pcie.escribir(regs::PCIE_MAC_INT_ENABLE, 0xff);
        // El modo de funcionamiento se fija antes de cargar el firmware.
        self.pcie.escribir(self.mapa.swdef_modo, 0);
        self.tomar_propiedad()?;
        match self.pcie.fallo() {
            Some(f) => Err(Fallo::protocolo(format!("preparar el chip: {}", f))),
            None => Ok(()),
        }
    }

    pub fn pedir_interrupciones(&mut self) {
        let c = self.causas();
        self.pcie.escribir(self.mapa.int_mascara, c);
    }

    fn liberar(&mut self, p: &[u8], clase: u32) {
        let (ocupada, libres, fallidas) = (&mut self.ocupada, &mut self.libres, &mut self.fallidas);
        leer_liberados(p, clase, |ficha, fallida| {
            let f = usize::from(ficha);
            if f < FICHAS && ocupada[f] {
                ocupada[f] = false;
                libres.push(ficha);
                *fallidas = fallidas.saturating_add(u64::from(fallida));
            }
        });
    }

    /// Los avisos de envíos terminados se atienden aquí; lo demás se entrega.
    fn repartir(&mut self, p: Vec<u8>) -> Option<Vec<u8>> {
        match connac::clase(&p) {
            Some(c) if c == paquete::LIBERADOS || c == LIBERADOS_V0 => {
                self.liberar(&p, c);
                None
            }
            _ => Some(p),
        }
    }

    fn guardar(&mut self, p: Vec<u8>) {
        if self.pendientes.len() < PENDIENTES {
            self.pendientes.push_back(p);
        } else {
            self.perdidas_de_guardar = self.perdidas_de_guardar.saturating_add(1);
        }
    }

    fn empujar_recepciones(&mut self) {
        for r in &mut self.rx {
            r.empujar(&mut self.pcie);
        }
    }

    /// El primer evento que haya en los anillos; el resto se guarda.
    fn buscar_evento(&mut self) -> Option<Vec<u8>> {
        let mut hallado = None;
        for cual in 0..self.rx.len() {
            let mut vistos = 0;
            while hallado.is_none() && vistos < 1024 {
                let Some(p) = self.rx.get_mut(cual).and_then(Recepciones::siguiente) else { break };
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

    pub fn transmitir(&mut self, s: &Salida<'_>) -> Result<(), ErrorTx> {
        if self.pcie.ausente() {
            return Err(ErrorTx::Ausente);
        }
        if s.trama.len() > TAM_FICHA || s.trama.len() < 10 {
            return Err(ErrorTx::Medida);
        }
        let banda = usize::from(s.banda & 1);
        let libres = {
            let Some(anillo) = self.datos.get_mut(banda) else { return Err(ErrorTx::NoSoportado) };
            anillo.recuperar(&mut self.pcie);
            anillo.libres()
        };
        let ficha = if libres == 0 { None } else { self.libres.pop() };
        let Some(ficha) = ficha else {
            self.esperando |= 1 << s.acceso as u8;
            return Err(ErrorTx::ColaLlena);
        };
        self.ocupada[usize::from(ficha) % FICHAS] = true;
        let o = usize::from(ficha) % POR_BLOQUE * TAM_FICHA;
        let Some(cuerpos) = self.cuerpos.get(usize::from(ficha) / POR_BLOQUE) else { return Err(ErrorTx::Medida) };
        cuerpos.copiar_a(o, s.trama);
        let trama_en_bus = cuerpos.bus_en(o);

        // El descriptor (8 palabras), la lista de trozos y la vista.
        let mut d = [0u8; TXWI + VISTA];
        for (i, palabra) in s.txd.iter().take(8).enumerate() {
            d[i * 4..i * 4 + 4].copy_from_slice(&palabra.to_le_bytes());
        }
        let mut marcas = CT_APLICAR_TXD | CT_DEL_ANFITRION;
        if !s.cifrada {
            marcas |= CT_SIN_CIFRAR;
        }
        if s.gestion {
            marcas |= CT_GESTION;
        }
        d[32..34].copy_from_slice(&marcas.to_le_bytes());
        d[34..36].copy_from_slice(&ficha.to_le_bytes());
        d[36] = s.bss;
        // Sin reenvío WDS.
        d[37..39].copy_from_slice(&0x3ffu16.to_le_bytes());
        d[39] = 1;
        d[40..44].copy_from_slice(&(trama_en_bus as u32).to_le_bytes());
        d[64..66].copy_from_slice(&(s.trama.len() as u16).to_le_bytes());
        let vista = s.trama.len().min(VISTA);
        d[TXWI..TXWI + vista].copy_from_slice(&s.trama[..vista]);

        let Some(anillo) = self.datos.get_mut(banda) else { return Err(ErrorTx::NoSoportado) };
        if !anillo.poner_partido(0, TXWI, &d[..TXWI + vista]) {
            self.ocupada[usize::from(ficha) % FICHAS] = false;
            self.libres.push(ficha);
            return Err(ErrorTx::Medida);
        }
        anillo.empujar(&mut self.pcie);
        Ok(())
    }

    /// Recoge lo llegado tras el aviso `numero`.
    pub fn recoger(&mut self, numero: u32) -> Llegada {
        let mut llegada = Llegada::default();
        self.pcie.escribir(self.mapa.int_mascara, 0);
        let causas = self.pcie.leer(self.mapa.int_fuente);
        if causas == u32::MAX && !self.pcie.comprobar_presencia() {
            return llegada;
        }
        self.pcie.escribir(self.mapa.int_fuente, causas);
        if causas & regs::INT_MCU_CMD != 0 {
            let c = self.pcie.leer(self.mapa.mcu_cmd);
            self.pcie.escribir(self.mapa.mcu_cmd, c);
            if c & regs::MCU_CMD_GRAVE != 0 {
                llegada.grave = Some(c);
            }
        }
        while llegada.paquetes.len() < TANDA {
            let Some(p) = self.pendientes.pop_front() else { break };
            llegada.paquetes.push(p);
        }
        for cual in 0..self.rx.len() {
            let mut vistos = 0;
            while llegada.paquetes.len() < TANDA && vistos < 1024 {
                let Some(p) = self.rx.get_mut(cual).and_then(Recepciones::siguiente) else { break };
                vistos += 1;
                if let Some(p) = self.repartir(p) {
                    llegada.paquetes.push(p);
                }
            }
        }
        llegada.quedan = llegada.paquetes.len() >= TANDA;
        self.empujar_recepciones();
        self.ordenes.recuperar(&mut self.pcie);
        let mut hueco = false;
        for a in &mut self.datos {
            a.recuperar(&mut self.pcie);
            hueco |= a.libres() > 0;
        }
        if self.esperando != 0 && hueco && !self.libres.is_empty() {
            llegada.hay_lugar = core::mem::take(&mut self.esperando);
        }
        llegada.fallidas = core::mem::take(&mut self.fallidas);
        self.pedir_interrupciones();
        if numero == 0 {
            let _ = self.vectores.confirmar(0);
        }
        llegada
    }

    pub fn hay_pendientes(&self) -> bool {
        !self.pendientes.is_empty()
    }

    /// Deja de mover datos (antes de reiniciar o soltar la memoria).
    pub fn detener(&mut self) {
        self.pcie.escribir(self.mapa.int_mascara, 0);
        self.apagar_dma();
    }

    /// Antes de que el sistema duerma.
    pub fn dormir(&mut self) -> Vec<String> {
        self.detener();
        self.pcie.escribir(regs::LPCR_HOST, regs::LPCR_FW_OWN);
        let mut notas = Vec::new();
        if !hubo(&mut self.pcie, 50_000, regs::LPCR_HOST, regs::LPCR_FW_OWN_STAT, regs::LPCR_FW_OWN_STAT) {
            notas.push(String::from("el firmware no tomó el chip antes de dormir"));
        }
        self.pcie.callar();
        notas
    }

    pub fn despertar(&mut self) -> Result<(), Fallo> {
        self.pcie.despertar()
    }

    pub fn presente(&mut self) -> bool {
        self.pcie.comprobar_presencia()
    }

    pub fn resumen(&self) -> String {
        format!(
            "PCIe, interrupciones {}; {} envíos en poder del firmware, {} paquetes perdidos al esperar{}",
            self.vectores.nombre(),
            FICHAS - self.libres.len(),
            self.perdidas_de_guardar,
            self.pcie.fallo().map(|f| format!(" {}", f)).unwrap_or_default()
        )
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
            return Err(Fallo::protocolo(format!("una orden de {} bytes no cabe en su anillo", mensaje.len())));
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
