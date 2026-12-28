//! El MT7996 y parientes por PCIe: anillos WFDMA, propiedad del firmware,
//! reinicio de la radio e interrupciones. Se usa una sola función PCIe y los
//! anillos normales: sin reordenado por hardware, que necesita otro
//! procesador de la placa.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use controlador::familias::wifi::{Acceso, ErrorTx};
use controlador::pci::{Coherente, Dma, Vectores};
use controlador::{Avisos, Causa, Fallo, espera};
use mediatek_wifi::anillos::{Envios, Recepciones};
use mediatek_wifi::connac::paquete;
use mediatek_wifi::connac3;
use mediatek_wifi::mcu::Mensajero;
use mediatek_wifi::pcie::Pcie;
use mediatek_wifi::registros::{Bus, hubo};

use super::regs::{self, Variante};

/// Envíos que el firmware puede tener en su poder a la vez.
const FICHAS: usize = 512;
/// Lo que se reserva para la trama de cada uno: un A-MSDU de 7935 bytes.
const TAM_FICHA: usize = 8192;
/// Fichas por bloque contiguo de memoria (512 KiB cada bloque).
const POR_BLOQUE: usize = 64;
/// El descriptor del chip y la lista de trozos para el firmware.
const TXWI: usize = 32 + 44;
/// La otra forma de la lista, para las peticiones de agregación.
const TXWI_MAC: usize = 32 + 32;
/// El comienzo de la trama que el firmware mira junto al descriptor.
const VISTA: usize = 72;
/// Tramas que se entregan por aviso.
const TANDA: usize = 256;
/// Paquetes que se guardan mientras se espera una respuesta del MCU.
const PENDIENTES: usize = 1024;

/// Indicaciones al firmware de la lista de trozos.
const CT_APLICAR_TXD: u16 = 1 << 0;
const CT_GESTION: u16 = 1 << 2;
const CT_SIN_CIFRAR: u16 = 1 << 3;
const CT_DEL_ANFITRION: u16 = 1 << 7;
/// Bit del descriptor que pide la lista que lee el MAC.
const TXD7_MAC_TXD: u32 = 1 << 27;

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
    /// La fila de la estación; `None` para las tramas de la interfaz.
    pub estacion: Option<u16>,
    /// El TID de una petición de agregación, que el MT7996 y el MT7992 piden
    /// con su propia lista.
    pub agrega: Option<u8>,
}

pub struct Tarjeta {
    pcie: Pcie,
    vectores: Vectores,
    pub variante: Variante,
    /// Dos anillos de datos; a cuál va cada banda lo dice `anillo_de`.
    datos: [Envios; 2],
    ordenes: Envios,
    ordenes_wa: Envios,
    descarga: Envios,
    /// Los del MCU (eventos y envíos terminados) y después los de datos.
    rx: Vec<Recepciones>,
    /// Las órdenes van al procesador de datos (desde que arranca).
    pub por_wa: bool,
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

/// Las colas de llegada de cada chip y sus entradas.
fn llegadas(v: Variante) -> &'static [(u32, usize)] {
    match v {
        // Eventos del radio y de datos, envíos terminados (dos), datos (dos).
        Variante::Mt7996 | Variante::Mt7992 => &[(0, 128), (1, 512), (2, 512), (3, 512), (4, 512), (5, 512)],
        // Sin procesador de datos: eventos, envíos terminados y datos.
        Variante::Mt7990 => &[(0, 128), (1, 256), (6, 512), (4, 512), (5, 512)],
    }
}

impl Tarjeta {
    pub fn abrir(aparato: Aparato, avisos: &Avisos, variante: Variante) -> Result<Tarjeta, Fallo> {
        let pcie = Pcie::abrir(aparato, variante.bar_minimo(), variante.traductor())?;
        let vectores = Vectores::pedir(&pcie.aparato, avisos, 0, 1, 1)?;
        let dma = Dma::nuevo(&pcie.aparato, 32)?;
        let tx = |cola: u32| regs::WFDMA0 + regs::ANILLOS_TX + cola * 0x10;
        let datos = [Envios::nuevo(&dma, 512, 256, tx(regs::COLA_DATOS0))?, Envios::nuevo(&dma, 512, 256, tx(regs::COLA_DATOS1))?];
        let ordenes = Envios::nuevo(&dma, 32, 2048, tx(regs::COLA_WM))?;
        let ordenes_wa = Envios::nuevo(&dma, 64, 2048, tx(regs::COLA_WA))?;
        let descarga = Envios::nuevo(&dma, 32, 4096, tx(regs::COLA_DESCARGA))?;
        let mut anillos = Vec::new();
        for &(cola, n) in llegadas(variante) {
            let tam = if cola == 0 { 4096 } else { 2048 };
            anillos.push(Recepciones::nuevo(&dma, n, tam, regs::WFDMA0 + regs::ANILLOS_RX + cola * 0x10)?);
        }
        let cuerpos = (0..FICHAS / POR_BLOQUE).map(|_| dma.coherente(POR_BLOQUE * TAM_FICHA)).collect::<Result<Vec<_>, _>>()?;
        Ok(Tarjeta {
            pcie,
            vectores,
            variante,
            datos,
            ordenes,
            ordenes_wa,
            descarga,
            rx: anillos,
            por_wa: false,
            cuerpos,
            libres: (0..FICHAS as u16).rev().collect(),
            ocupada: [false; FICHAS],
            pendientes: VecDeque::new(),
            esperando: 0,
            fallidas: 0,
            perdidas_de_guardar: 0,
        })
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

    /// Reinicia el subsistema Wi-Fi. El MT7990 solo se reinicia si ya se le
    /// había cargado firmware, y por otro camino.
    fn reiniciar_radio(&mut self, cargado: bool) -> Result<(), Fallo> {
        let v = self.variante;
        let p = &mut self.pcie;
        if v != Variante::Mt7990 {
            p.poner(regs::SUBSYS_RST, 1);
            espera::pausa_ms(20);
            p.quitar(regs::SUBSYS_RST, 1);
            espera::pausa_ms(20);
            return Ok(());
        }
        if !cargado {
            return Ok(());
        }
        // Invertir la vuelta por todo el camino sin proteger el sueño del DMA,
        // con 0x20 ciclos.
        p.poner(regs::SUBSYS_RST, 1 << 5 | 1 << 6 | 1 << 16);
        p.cambiar(regs::SUBSYS_RST, 0xff00, 0x20 << 8);
        p.quitar(regs::L05_RST, regs::L05_RST_WF);
        p.poner(regs::SUBSYS_RST, 1);
        espera::pausa_ms(20);
        if !hubo(p, 1_000_000, regs::L05_RST, regs::L05_RST_WF, 0x1a) {
            return Err(Fallo::plazo("el subsistema Wi-Fi no se reinició"));
        }
        Ok(())
    }

    fn apagar_dma(&mut self) {
        let bits = regs::RST_LOGICA | regs::RST_DMASHDL;
        self.pcie.quitar(regs::WFDMA0 + regs::RST, bits);
        self.pcie.poner(regs::WFDMA0 + regs::RST, bits);
        self.pcie.quitar(
            regs::WFDMA0 + regs::GLO_CFG,
            regs::GLO_TX_DMA_EN | regs::GLO_RX_DMA_EN | regs::GLO_OMIT_TX_INFO | regs::GLO_OMIT_RX_INFO | regs::GLO_OMIT_RX_INFO_PFET2,
        );
    }

    /// Cuánto puede adelantar el chip de cada anillo, y dónde lo guarda.
    fn precarga(&mut self) {
        let v = self.variante;
        let wa = v != Variante::Mt7990;
        let chico = if v == Variante::Mt7996 { 2 } else { 4 };
        let tx = |cola: u32| regs::WFDMA0 + regs::PRECARGA_TX + cola * 4;
        let rx = |cola: u32| regs::WFDMA0 + regs::PRECARGA_RX + cola * 4;
        let mut lugares = Vec::from([(tx(regs::COLA_DESCARGA), chico), (tx(regs::COLA_WM), chico)]);
        if wa {
            lugares.push((tx(regs::COLA_WA), chico));
        }
        lugares.extend_from_slice(&[(tx(regs::COLA_DATOS0), 8), (tx(regs::COLA_DATOS1), 8), (rx(0), chico), (rx(1), chico)]);
        if wa {
            lugares.extend_from_slice(&[(rx(2), chico), (rx(3), chico)]);
        } else {
            lugares.push((rx(6), 8));
        }
        lugares.extend_from_slice(&[(rx(4), 0x10), (rx(5), 0x10)]);
        let mut base = 0u32;
        for (registro, hondo) in lugares {
            self.pcie.escribir(registro, base << 16 | hondo);
            base += hondo << 4;
        }
        self.pcie.poner(regs::WFDMA0 + regs::GLO_CFG_EXT1, regs::EXT1_CALC_MODE);
    }

    fn encender_dma(&mut self) {
        let d = regs::WFDMA0;
        self.pcie.escribir(d + regs::RST_DTX_PTR, u32::MAX);
        for r in [regs::PRI_DLY_INT_CFG0, regs::PRI_DLY_INT_CFG1, regs::PRI_DLY_INT_CFG2] {
            self.pcie.escribir(d + r, 0);
        }
        self.precarga();
        self.pcie.poner(d + regs::BUSY_ENA, regs::BUSY_ENA_TODO);
        let _ = hubo(&mut self.pcie, 1_000, regs::HIF_MISC, regs::HIF_MISC_OCUPADO, 0);
        self.pcie.poner(d + regs::GLO_CFG_EXT0, regs::EXT0_RX_WB_RXD | regs::EXT0_WED_MERGE);
        self.pcie.poner(d + regs::GLO_CFG_EXT1, regs::EXT1_TX_FCTRL);
        self.pcie.escribir(d + regs::PAUSA_RX_45, 0x000c_000c);
        self.pcie.escribir(d + regs::PAUSA_RX_67, 0x0001_0008);
        self.pcie.escribir(d + regs::PAUSA_RX_89, 0x0001_0008);
        self.pcie.escribir(d + regs::PAUSA_RX_RRO, 0x20);
        self.pcie.poner(
            d + regs::GLO_CFG,
            regs::GLO_TX_DMA_EN | regs::GLO_RX_DMA_EN | regs::GLO_OMIT_TX_INFO | regs::GLO_OMIT_RX_INFO_PFET2 | regs::GLO_EXT_EN,
        );
    }

    fn causas(&self) -> u32 {
        let comunes = regs::INT_MCU_CMD
            | regs::INT_RX_WM
            | regs::INT_RX_WA
            | regs::INT_RX_BANDA0
            | regs::INT_RX_BANDA_ALTA
            | regs::INT_TX_WM
            | regs::INT_TX_DESCARGA;
        comunes
            | match self.variante {
                Variante::Mt7990 => regs::INT_RX_LIBRES_7990,
                _ => regs::INT_RX_WA_PRINCIPAL | regs::INT_RX_WA_EXTRA | regs::INT_TX_WA,
            }
    }

    /// Reinicia la radio y deja listos los anillos, antes de cargar el
    /// firmware. `cargado`: ya se le había cargado antes.
    pub fn preparar(&mut self, cargado: bool) -> Result<(), Fallo> {
        self.tomar_propiedad()?;
        self.pcie.escribir(regs::INT_MASCARA, 0);
        self.reiniciar_radio(cargado)?;
        self.apagar_dma();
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
        self.por_wa = false;
        self.encender_dma();
        self.pcie.escribir(regs::PCIE_MAC_INT_ENABLE, 0xff);
        // El modo de funcionamiento se fija antes de cargar el firmware.
        self.pcie.escribir(regs::SWDEF_MODE, 0);
        self.tomar_propiedad()?;
        match self.pcie.fallo() {
            Some(f) => Err(Fallo::protocolo(format!("preparar el chip: {}", f))),
            None => Ok(()),
        }
    }

    pub fn pedir_interrupciones(&mut self) {
        let c = self.causas();
        self.pcie.escribir(regs::INT_FUENTE, c);
        self.pcie.escribir(regs::INT_MASCARA, c);
    }

    fn liberar(&mut self, p: &[u8]) {
        for l in connac3::leer_liberados(p) {
            let f = usize::from(l.ficha);
            if f < FICHAS && self.ocupada[f] {
                self.ocupada[f] = false;
                self.libres.push(l.ficha);
                self.fallidas = self.fallidas.saturating_add(u64::from(l.fallida));
            }
        }
    }

    /// Los avisos de envíos terminados se atienden aquí; lo demás se entrega.
    fn repartir(&mut self, p: Vec<u8>) -> Option<Vec<u8>> {
        if connac3::clase(&p) == Some(paquete::LIBERADOS) {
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
                    if connac3::clase(&p) == Some(paquete::EVENTO) {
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

    /// El anillo de envío de una banda del chip.
    fn anillo_de(&self, banda: u8) -> usize {
        match self.variante {
            // Con una sola función PCIe las bandas 0 y 1 comparten anillo.
            Variante::Mt7996 => usize::from(banda == 2),
            _ => usize::from(banda & 1),
        }
    }

    pub fn transmitir(&mut self, s: &Salida<'_>) -> Result<(), ErrorTx> {
        if self.pcie.ausente() {
            return Err(ErrorTx::Ausente);
        }
        if s.trama.len() > TAM_FICHA || s.trama.len() < 10 {
            return Err(ErrorTx::Medida);
        }
        let cual = self.anillo_de(s.banda);
        let libres = {
            let Some(anillo) = self.datos.get_mut(cual) else { return Err(ErrorTx::NoSoportado) };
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
        let agrega = s.agrega.filter(|_| self.variante != Variante::Mt7990);
        let primero = if let Some(tid) = agrega {
            let d7 = s.txd[7] | TXD7_MAC_TXD;
            d[28..32].copy_from_slice(&d7.to_le_bytes());
            // La ficha (marcada válida), el TID, la dirección y el largo.
            d[32..34].copy_from_slice(&(ficha | 1 << 15).to_le_bytes());
            d[36..38].copy_from_slice(&(u16::from(tid & 7) << 12).to_le_bytes());
            d[40..44].copy_from_slice(&(trama_en_bus as u32).to_le_bytes());
            d[44..46].copy_from_slice(&(s.trama.len() as u16 | 1 << 15).to_le_bytes());
            TXWI_MAC
        } else {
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
            d[37..39].copy_from_slice(&s.estacion.unwrap_or(0xfff).to_le_bytes());
            d[39] = 1;
            d[40..44].copy_from_slice(&(trama_en_bus as u32).to_le_bytes());
            d[64..66].copy_from_slice(&(s.trama.len() as u16).to_le_bytes());
            TXWI
        };
        let vista = s.trama.len().min(VISTA);
        d[primero..primero + vista].copy_from_slice(&s.trama[..vista]);

        let Some(anillo) = self.datos.get_mut(cual) else { return Err(ErrorTx::NoSoportado) };
        if !anillo.poner_partido(0, primero, &d[..primero + vista]) {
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
        self.pcie.escribir(regs::INT_MASCARA, 0);
        let causas = self.pcie.leer(regs::INT_FUENTE);
        if causas == u32::MAX && !self.pcie.comprobar_presencia() {
            return llegada;
        }
        self.pcie.escribir(regs::INT_FUENTE, causas);
        if causas & regs::INT_MCU_CMD != 0 {
            let c = self.pcie.leer(regs::MCU_CMD);
            self.pcie.escribir(regs::MCU_CMD, c);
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
        self.ordenes_wa.recuperar(&mut self.pcie);
        let mut hueco = false;
        for a in &mut self.datos {
            a.recuperar(&mut self.pcie);
            hueco |= a.libres() > 0;
        }
        if self.esperando != 0 && hueco && !self.libres.is_empty() {
            llegada.hay_lugar = core::mem::take(&mut self.esperando);
        }
        llegada.fallidas = core::mem::take(&mut self.fallidas);
        let c = self.causas();
        self.pcie.escribir(regs::INT_MASCARA, c);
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
        self.pcie.escribir(regs::INT_MASCARA, 0);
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
        let anillo = if descarga {
            &mut self.descarga
        } else if self.por_wa {
            &mut self.ordenes_wa
        } else {
            &mut self.ordenes
        };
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
