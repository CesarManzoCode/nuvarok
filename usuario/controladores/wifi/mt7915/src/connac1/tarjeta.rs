//! El chip connac1 por PCIe: su WPDMA, la memoria de las tramas que el firmware
//! tiene en su poder y las interrupciones.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use controlador::familias::wifi::{Acceso, ErrorTx};
use controlador::pci::{Coherente, Dma, Registros, Vectores};
use controlador::{Avisos, Causa, Fallo, espera};
use mediatek_wifi::anillos::{Envios, Recepciones};
use mediatek_wifi::bytes::{self, Escritor};
use mediatek_wifi::mcu::Mensajero;
use mediatek_wifi::pcie::{Pcie, Traductor};
use mediatek_wifi::registros::{Bus, hubo};

use super::regs::{self as r, Mapa};

/// Tramas en poder del firmware a la vez y lo que cabe en cada una.
const FICHAS: usize = 256;
/// Lo que se reserva para la trama de cada uno: un A-MSDU de 7935 bytes.
const TAM_FICHA: usize = 8192;
/// Fichas por bloque contiguo de memoria (512 KiB cada bloque).
const POR_BLOQUE: usize = 64;
/// Lo más que cabe en un trozo de la lista del hardware, múltiplo de cuatro.
const TROZO_MAXIMO: usize = 4092;
/// El descriptor y la lista de búferes que lee el firmware.
const TXD: usize = 32;
const TXWI: usize = TXD + 44;
/// Lo que el firmware del MT7615 quiere ver de la trama antes de leerla entera.
const CABEZA: usize = 72;

/// Lo que un envío le dice al bus además de su descriptor.
pub struct DatosEnvio {
    pub acceso: Acceso,
    pub vif: u8,
    pub gestion: bool,
    pub cifrada: bool,
}

#[derive(Default)]
pub struct Llegada {
    pub paquetes: Vec<Vec<u8>>,
    pub hay_lugar: u8,
    /// Los errores que señaló el firmware.
    pub errores: u32,
}

pub struct Tarjeta {
    pcie: Pcie,
    vectores: Vectores,
    pub mapa: Mapa,
    /// 0x7615, 0x7663 o 0x7611.
    pub chip: u16,
    /// El MT7615 tiene un anillo de datos; el MT7663, uno por acceso.
    datos: Vec<Envios>,
    /// Solo en el MT7663: el de gestión.
    gestion: Option<Envios>,
    ordenes: Envios,
    descarga: Envios,
    rx_datos: Recepciones,
    rx_mcu: Recepciones,
    cuerpos: Vec<Coherente>,
    libres: Vec<u16>,
    ocupada: [bool; FICHAS],
    pendientes: VecDeque<Vec<u8>>,
    perdidas: u64,
    esperando: u8,
}

/// Lo que queda fuera del BAR se ve por una ventana móvil.
fn traducir_7615(regs: &Registros, a: u32) -> Option<usize> {
    if a < 0x10_0000 {
        return Some(a as usize);
    }
    regs.escribir32(0x2504, a & 0xfff8_0000);
    Some(0x8_0000 + (a & 0x7_ffff) as usize)
}

fn traducir_7663(regs: &Registros, a: u32) -> Option<usize> {
    if a < 0x10_0000 {
        return Some(a as usize);
    }
    regs.escribir32(0x700c, a & 0xffff_0000);
    Some(0x9_0000 + (a & 0xffff) as usize)
}

/// El tipo de un paquete del chip (bits 31:29) y si es una trama que pasó por
/// el MCU.
pub fn clase(p: &[u8]) -> Option<u32> {
    let d = bytes::le32(p, 0)?;
    let tipo = d >> 29;
    Some(if tipo == 7 && (d >> 16) & 0xf == 1 { 8 } else { tipo })
}

pub const CLASE_ESTADO: u32 = 0;
pub const CLASE_DATOS: u32 = 2;
pub const CLASE_LIBERADOS: u32 = 6;
pub const CLASE_EVENTO: u32 = 7;
pub const CLASE_DATOS_DEL_MCU: u32 = 8;

impl Tarjeta {
    pub fn abrir(aparato: Aparato, avisos: &Avisos, chip: u16) -> Result<Tarjeta, Fallo> {
        let es_7663 = chip == 0x7663;
        let (mapa, traducir): (Mapa, Traductor) = if es_7663 { (r::MAPA_7663, traducir_7663) } else { (r::MAPA_7615, traducir_7615) };
        let pcie = Pcie::abrir(aparato, 0x10_0000, traducir)?;
        let vectores = Vectores::pedir(&pcie.aparato, avisos, 0, 1, 1)?;
        let dma = Dma::nuevo(&pcie.aparato, 32)?;
        let tx = |cola: u32| r::ANILLO_TX + cola * 0x10;
        let mut datos = Vec::new();
        let (gestion, ordenes) = if es_7663 {
            for cola in [0, 1, 2, 4] {
                datos.push(Envios::nuevo(&dma, 256, 128, tx(cola))?);
            }
            (Some(Envios::nuevo(&dma, 128, 128, tx(5))?), Envios::nuevo(&dma, 64, 2048, tx(15))?)
        } else {
            datos.push(Envios::nuevo(&dma, 512, TXWI + CABEZA, tx(0))?);
            (None, Envios::nuevo(&dma, 64, 2048, tx(2))?)
        };
        let descarga = Envios::nuevo(&dma, 64, 4096, tx(3))?;
        let rx_datos = Recepciones::nuevo(&dma, 256, 4096, r::ANILLO_RX)?;
        let rx_mcu = Recepciones::nuevo(&dma, 64, 4096, r::ANILLO_RX + 0x10)?;
        let cuerpos = (0..FICHAS / POR_BLOQUE).map(|_| dma.coherente(POR_BLOQUE * TAM_FICHA)).collect::<Result<Vec<_>, _>>()?;
        Ok(Tarjeta {
            pcie,
            vectores,
            mapa,
            chip,
            datos,
            gestion,
            ordenes,
            descarga,
            rx_datos,
            rx_mcu,
            cuerpos,
            libres: (0..FICHAS as u16).rev().collect(),
            ocupada: [false; FICHAS],
            pendientes: VecDeque::new(),
            perdidas: 0,
            esperando: 0,
        })
    }

    /// Le pide el chip al firmware.
    pub fn tomar_propiedad(&mut self) -> Result<(), Fallo> {
        let p = &mut self.pcie;
        let registro = if self.mapa.es_7663 {
            p.escribir(r::TIMBRE_PCIE, r::LPCR_DRV_OWN);
            let _ = hubo(p, 3_000_000, self.mapa.conn_on_misc, r::LPCR_FW_OWN, 0);
            r::LPCR_CONN
        } else {
            r::LPCR_HOST
        };
        p.escribir(registro, r::LPCR_DRV_OWN);
        if !hubo(p, 3_000_000, registro, r::LPCR_FW_OWN, 0) {
            return Err(Fallo::plazo("el firmware no soltó el chip"));
        }
        Ok(())
    }

    fn apagar_dma(&mut self) {
        self.pcie.escribir(r::INT_MASK, 0);
        self.pcie.quitar(r::GLO_CFG, r::GLO_TX_EN | r::GLO_RX_EN | r::GLO_ESCRITURA_HECHA);
        if !hubo(&mut self.pcie, 100_000, r::GLO_CFG, r::GLO_TX_BUSY | r::GLO_RX_BUSY, 0) {
            self.pcie.poner(r::GLO_CFG, r::GLO_SW_RESET);
        }
    }

    fn reparto_7663(&mut self) {
        let p = &mut self.pcie;
        let s = r::SHDL;
        p.cambiar(s + r::SHDL_PKT_MAX, 0xfff | 0xfff << 16, 1 | 8 << 16);
        p.escribir(s + r::SHDL_REFILL, 0xffc8_0000);
        p.escribir(s + r::SHDL_OPTIONAL, 0x7006_8037);
        for g in 0..5 {
            p.escribir(s + r::SHDL_GRUPO + g * 4, 0x40 | 0x800 << 16);
        }
        p.escribir(s + r::SHDL_GRUPO + 5 * 4, 0x40 | 0x40 << 16);
        p.escribir(s + r::SHDL_GRUPO + 15 * 4, 0x20 | 0x20 << 16);
        for (i, v) in [0x4210_4210u32, 0x4210_4210, 0x0005_0005, 0].iter().enumerate() {
            p.escribir(s + r::SHDL_Q_MAP + i as u32 * 4, *v);
        }
        p.escribir(s + r::SHDL_SET0, 0x6012_345f);
        p.escribir(s + r::SHDL_SET1, 0xedcb_a987);
    }

    /// Anillos y DMA desde cero, y las interrupciones.
    pub fn preparar(&mut self) -> Result<(), Fallo> {
        self.tomar_propiedad()?;
        if self.mapa.es_7663 {
            self.pcie.escribir(r::PCIE_IRQ, 1);
            self.pcie.quitar(r::CIRQ_SEL4, 2);
            self.pcie.poner(r::CIRQ_SEL4, 2);
        }
        self.apagar_dma();
        self.pcie.escribir(r::INT_SOURCE, u32::MAX);
        let p = &mut self.pcie;
        p.escribir(r::GLO_CFG, r::GLO_ESCRITURA_HECHA | r::GLO_LITTLE_ENDIAN | r::GLO_SIN_INFO);
        p.poner(r::GLO_CFG, r::GLO_BT_BIT0 | r::GLO_BT_BIT21 | r::GLO_RAFAGA | r::GLO_MULTI_DMA);
        if !self.mapa.es_7663 {
            p.poner(r::GLO_CFG, r::GLO_PRIMERA_FICHA);
            p.escribir(r::GLO_CFG1, 1);
            p.escribir(r::TX_PRE_CFG, 0x000f_0000);
            p.escribir(r::RX_PRE_CFG, 0x0f7f_0000);
            p.escribir(r::ABT_CFG, 0x0400_0026);
            p.escribir(r::ABT_CFG1, 0x1881_1881);
            p.poner(0x7158, 1 << 16);
            p.quitar(0x7000, 1 << 23);
        }
        p.escribir(r::RST_IDX, u32::MAX);
        for a in &mut self.datos {
            a.programar(p);
        }
        if let Some(a) = &mut self.gestion {
            a.programar(p);
        }
        self.ordenes.programar(p);
        self.descarga.programar(p);
        self.rx_mcu.programar(p);
        self.rx_datos.programar(p);
        p.escribir(r::DELAY_INT, 0);
        self.libres = (0..FICHAS as u16).rev().collect();
        self.ocupada = [false; FICHAS];
        self.pendientes.clear();
        if !hubo(p, 100_000, r::GLO_CFG, r::GLO_TX_BUSY | r::GLO_RX_BUSY, 0) {
            return Err(Fallo::plazo("el WPDMA sigue ocupado"));
        }
        p.poner(r::GLO_CFG, r::GLO_TX_EN | r::GLO_RX_EN | r::GLO_ESCRITURA_HECHA);
        if self.mapa.es_7663 {
            self.reparto_7663();
            self.pcie.escribir(r::MCU2HOST_ENABLE, r::MCU_ERRORES_7663);
            // Mientras se descarga el firmware, sin planificador.
            self.pcie.poner(r::GLO_CFG, r::GLO_SIN_PLANIFICADOR);
        }
        self.pcie.escribir(r::INT_MASK, self.mascara());
        let _ = self.vectores.confirmar(0);
        Ok(())
    }

    fn mascara(&self) -> u32 {
        r::INT_RX | r::INT_TX | if self.mapa.es_7663 { r::INT_MCU_7663 } else { r::INT_MCU_7615 }
    }

    pub fn firmware_listo(&mut self) -> Result<(), Fallo> {
        if self.mapa.es_7663 {
            self.pcie.quitar(r::GLO_CFG, r::GLO_SIN_PLANIFICADOR);
        }
        Ok(())
    }

    pub fn transmitir(&mut self, txd: &[u32; 8], trama: &[u8], datos: &DatosEnvio) -> Result<(), ErrorTx> {
        if self.pcie.ausente() {
            return Err(ErrorTx::Ausente);
        }
        if trama.len() > TAM_FICHA || trama.len() < 10 {
            return Err(ErrorTx::Medida);
        }
        let es_7663 = self.mapa.es_7663;
        let pcie = &mut self.pcie;
        let anillo = match &mut self.gestion {
            Some(a) if datos.gestion => a,
            _ => {
                let n = self.datos.len();
                &mut self.datos[(datos.acceso as usize).min(n - 1)]
            }
        };
        if anillo.libres() == 0 {
            anillo.recuperar(pcie);
        }
        let ficha = match self.libres.last() {
            Some(f) if anillo.libres() > 0 => *f,
            _ => {
                self.esperando |= 1 << datos.acceso as u8;
                return Err(ErrorTx::ColaLlena);
            }
        };
        let o = usize::from(ficha) % POR_BLOQUE * TAM_FICHA;
        let Some(cuerpos) = self.cuerpos.get(usize::from(ficha) / POR_BLOQUE) else { return Err(ErrorTx::Medida) };
        cuerpos.copiar_a(o, trama);
        let direccion = cuerpos.bus_en(o) as u32;
        let mut e = Escritor::nuevo();
        for p in txd {
            e.le32(*p);
        }
        if es_7663 {
            // Lista de búferes que lee el hardware: la ficha y un tramo, o dos si
            // la trama no cabe en los 12 bits del largo.
            let primero = trama.len().min(TROZO_MAXIMO);
            let resto = trama.len() - primero;
            e.le16(ficha | 1 << 15).ceros(6);
            if resto == 0 {
                e.le32(direccion).le16(primero as u16 | 1 << 15).le16(0).le32(0).ceros(12);
            } else {
                e.le32(direccion).le16(primero as u16).le16(resto as u16 | 1 << 15).le32(direccion + primero as u32).ceros(12);
            }
            e.ceros(12);
        } else {
            // Lista de búferes que lee el firmware.
            let mut marcas: u16 = 1;
            if !datos.cifrada {
                marcas |= 1 << 3;
            }
            if datos.gestion {
                marcas |= 1 << 2;
            }
            e.le16(marcas).le16(ficha).u8(datos.vif).le16(0x00ff).u8(1);
            e.le32(direccion).ceros(20);
            e.le16(trama.len() as u16).ceros(10);
        }
        let txwi = e.fin();
        let puesta = if es_7663 {
            anillo.poner_datos(&txwi[..TXD + 32])
        } else {
            let mut v = txwi;
            v.truncate(TXWI);
            v.extend_from_slice(&trama[..trama.len().min(CABEZA)]);
            anillo.poner_partido(0, TXWI, &v)
        };
        if !puesta {
            self.esperando |= 1 << datos.acceso as u8;
            return Err(ErrorTx::ColaLlena);
        }
        anillo.empujar(pcie);
        self.libres.pop();
        self.ocupada[usize::from(ficha)] = true;
        Ok(())
    }

    /// El chip terminó con las tramas de un informe.
    fn liberar(&mut self, p: &[u8]) {
        let Some(control) = bytes::le16(p, 2) else { return };
        let ancho = if self.chip == 0x7663 { 4 } else { 2 };
        for i in 0..usize::from(control & 0x7f) {
            let o = 8 + i * ancho;
            let ficha = if ancho == 4 { bytes::le32(p, o) } else { bytes::le16(p, o).map(u32::from) };
            let Some(ficha) = ficha.map(|f| (f & 0x7fff) as usize) else { return };
            if ficha < FICHAS && core::mem::take(&mut self.ocupada[ficha]) {
                self.libres.push(ficha as u16);
            }
        }
    }

    /// Los informes de envíos terminados se atienden aquí; lo demás vuelve.
    fn repartir(&mut self, p: Vec<u8>) -> Option<Vec<u8>> {
        if clase(&p) == Some(CLASE_LIBERADOS) {
            self.liberar(&p);
            return None;
        }
        Some(p)
    }

    fn guardar(&mut self, p: Vec<u8>) {
        if self.pendientes.len() < 512 {
            self.pendientes.push_back(p);
        } else {
            self.perdidas = self.perdidas.saturating_add(1);
        }
    }

    fn buscar_evento(&mut self) -> Option<Vec<u8>> {
        for _ in 0..64 {
            let (p, del_mcu) = match self.rx_mcu.siguiente() {
                Some(p) => (p, true),
                None => (self.rx_datos.siguiente()?, false),
            };
            if del_mcu {
                self.rx_mcu.empujar(&mut self.pcie);
            } else {
                self.rx_datos.empujar(&mut self.pcie);
            }
            let Some(p) = self.repartir(p) else { continue };
            if clase(&p) == Some(CLASE_EVENTO) {
                return Some(p);
            }
            self.guardar(p);
        }
        None
    }

    pub fn recoger(&mut self) -> Llegada {
        let mut l = Llegada::default();
        self.pcie.escribir(r::INT_MASK, 0);
        let causas = self.pcie.leer(r::INT_SOURCE);
        if causas == u32::MAX && !self.pcie.comprobar_presencia() {
            return l;
        }
        self.pcie.escribir(r::INT_SOURCE, causas);
        let errores = if self.mapa.es_7663 {
            if causas & r::INT_MCU_7663 != 0 {
                let e = self.pcie.leer(r::MCU2HOST_STATUS) & r::MCU_ERRORES_7663;
                self.pcie.escribir(r::MCU2HOST_STATUS, e);
                e
            } else {
                0
            }
        } else if causas & r::INT_MCU_7615 != 0 {
            self.pcie.leer(r::MCU_CMD) & r::MCU_CMD_ERRORES
        } else {
            0
        };
        l.errores = errores;
        for a in &mut self.datos {
            a.recuperar(&mut self.pcie);
        }
        if let Some(a) = &mut self.gestion {
            a.recuperar(&mut self.pcie);
        }
        self.ordenes.recuperar(&mut self.pcie);
        l.paquetes.extend(self.pendientes.drain(..));
        for _ in 0..256 {
            let Some(p) = self.rx_mcu.siguiente() else { break };
            if let Some(p) = self.repartir(p) {
                l.paquetes.push(p);
            }
        }
        self.rx_mcu.empujar(&mut self.pcie);
        for _ in 0..512 {
            let Some(p) = self.rx_datos.siguiente() else { break };
            if let Some(p) = self.repartir(p) {
                l.paquetes.push(p);
            }
        }
        self.rx_datos.empujar(&mut self.pcie);
        if !self.libres.is_empty() {
            l.hay_lugar = core::mem::take(&mut self.esperando);
        }
        self.pcie.escribir(r::INT_MASK, self.mascara());
        let _ = self.vectores.confirmar(0);
        l
    }

    /// Envíos en poder del chip.
    pub fn en_vuelo(&self) -> usize {
        FICHAS - self.libres.len()
    }

    pub fn detener(&mut self) {
        self.apagar_dma();
        self.pcie.callar();
    }

    /// Para suspender: el DMA quieto y el chip devuelto al firmware.
    pub fn dormir(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        self.apagar_dma();
        if self.mapa.es_7663 {
            self.pcie.poner(r::PDMA_SLP_PROT, r::PDMA_SLP_PROT_EN);
            if !hubo(&mut self.pcie, 1_000_000, r::PDMA_SLP_PROT, r::PDMA_SLP_PROT_RDY, r::PDMA_SLP_PROT_RDY) {
                notas.push(String::from("la protección de sueño del DMA no contestó"));
            }
        }
        let registro = if self.mapa.es_7663 { r::LPCR_CONN } else { r::LPCR_HOST };
        self.pcie.escribir(registro, r::LPCR_FW_OWN);
        notas
    }

    pub fn despertar(&mut self) -> Result<(), Fallo> {
        self.pcie.despertar()?;
        if self.mapa.es_7663 {
            self.tomar_propiedad()?;
            self.pcie.quitar(r::PDMA_SLP_PROT, r::PDMA_SLP_PROT_EN);
        }
        Ok(())
    }

    pub fn presente(&mut self) -> bool {
        self.pcie.comprobar_presencia() && self.pcie.leer(self.mapa.hw + r::HW_CHIPID) != u32::MAX
    }

    pub fn resumen(&self) -> String {
        format!(
            "MT{:04x} por PCIe, interrupciones {}; {} tramas en poder del chip, {} paquetes perdidos al esperar{}",
            self.chip,
            self.vectores.nombre(),
            self.en_vuelo(),
            self.perdidas,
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
