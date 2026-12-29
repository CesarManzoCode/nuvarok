//! El camino al chip: registros por PCIe o USB, la cola de órdenes (CH12 en
//! PCIe, el tercer punto de salida en USB), por la que se carga el firmware, el
//! envío de tramas (los anillos de datos, o el punto de salida de cada canal) y
//! la recepción (los anillos RXQ y RPQ con la interrupción del aparato, o las
//! lecturas por el punto de entrada).

use alloc::boxed::Box;
use alloc::format;
use alloc::vec::Vec;

use biblioteca::Aparato;
use controlador::Avisos;
use controlador::buses::sdio::AparatoSdio;
use controlador::buses::usb::{AparatoUsb, TipoPunto, Transferencia, Velocidad};
use controlador::espera;
use controlador::fallo::{Causa, Con, Fallo};
use controlador::pci::capacidades::id;
use controlador::pci::{Capacidades, Coherente, Dma, Registros, Vectores, dma};
use realtek_wifi::pcie::Mmio;
use realtek_wifi::usb::Usb;
use realtek_wifi::datos::palabra;
use realtek_wifi::{Camino, Regs, Via};

use crate::anillos::{self, Entrega, Marca, Salidas, TRAMA_MAXIMA};
use crate::chip::Chip;
use crate::descriptor::Descriptor;
use crate::sdio::Sdio;
use crate::{be, enlace, recepcion};

const BAR: u32 = 2;
/// Hasta el puerto de acceso indirecto (`0x40000`).
const BAR_MINIMO: usize = 0x40100;
/// Interrupción por PCIe, o lectura terminada por USB.
pub const AVISO_RECEPCION: u32 = 1;
const AVISO_ENVIO: u32 = 2;

const TAMANO_RANURA: usize = 4096;
const ENTRADAS: usize = 16;
/// Los anillos del 8922D no admiten menos descriptores.
const ENTRADAS_8922D: usize = 64;
const ENTRADAS_RX: usize = 32;
const TAMANO_RX: usize = 12 * 1024;
/// Informes de entrega que el firmware distingue por USB y SDIO (número de 4
/// bits).
const INFORMES: usize = 16;

/// Los registros que cambian entre el PCIe del 8852C y el de los demás.
struct Mapa {
    /// Índices y número de los anillos.
    rx_numero: u32,
    rpq_numero: u32,
    rx_base: u32,
    rpq_base: u32,
    /// Hasta dónde escribió el chip (mitad alta) y hasta dónde se leyó.
    rx_indice: u32,
    rpq_indice: u32,
    ch12_numero: u32,
    ch12_indice: u32,
    ch12_base: u32,
    ch12_bdram: u32,
    txhci: u32,
    rxhci: u32,
    rx_modo: u32,
    /// Bits de los canales de envío; los de «ocupado» son los mismos.
    canales: u32,
    /// Páginas de descriptores de CH12: (desde, máximo, mínimo).
    bdram: (u32, u32, u32),
}

/// Registro y bits que detienen el acceso a memoria del todo.
fn parada_total(chip: Chip) -> (u32, u32) {
    if chip == Chip::R8852c { (0x1000, 1 << 17) } else { (0x1010, 1 << 20) }
}

fn mapa(chip: Chip) -> Mapa {
    if chip.es_be() {
        // Sin reparto de la memoria de descriptores ni los bits de los AX.
        return Mapa {
            rx_numero: 0xb050,
            rpq_numero: 0xb052,
            rx_base: 0xb300,
            rpq_base: 0xb308,
            rx_indice: be::enlace::RX_INDICE,
            rpq_indice: be::enlace::RPQ_INDICE,
            ch12_numero: 0xb048,
            ch12_indice: 0xb130,
            ch12_base: 0xb260,
            ch12_bdram: 0,
            txhci: 0,
            rxhci: 0,
            rx_modo: 0,
            canales: 0,
            bdram: (0, 0, 0),
        };
    }
    let doble = matches!(chip, Chip::R8852a | Chip::R8852c);
    let v1 = chip == Chip::R8852c;
    Mapa {
        rx_numero: if v1 { 0x1210 } else { 0x1020 },
        rpq_numero: if v1 { 0x1212 } else { 0x1022 },
        rx_base: if v1 { 0x1220 } else { 0x1100 },
        rpq_base: if v1 { 0x1228 } else { 0x1108 },
        rx_indice: if v1 { 0x1218 } else { 0x1050 },
        rpq_indice: if v1 { 0x121c } else { 0x1054 },
        ch12_numero: 0x1038,
        ch12_indice: 0x1080,
        ch12_base: if v1 { 0x1280 } else { 0x1160 },
        ch12_bdram: if v1 { 0x1328 } else { 0x1228 },
        txhci: if v1 { 1 << 7 } else { 1 << 11 },
        rxhci: if v1 { 1 << 15 } else { 1 << 13 },
        rx_modo: if v1 { 1 << 14 } else { 1 << 18 },
        canales: if doble { 0x0007_ff00 } else { 0x0007_0f00 },
        bdram: (if doble { 60 } else { 28 }, 4, 1),
    }
}

const CANAL_ORDENES: u32 = 1 << 18;

/// Pone a cero en el chip los índices de todos los anillos.
fn limpiar_indices(r: &mut Regs<Bus>, chip: Chip) {
    let mut indices = 0x0000_070f;
    if matches!(chip, Chip::R8852a | Chip::R8852c) {
        indices |= 0x0000_00f0;
        r.poner32(if chip == Chip::R8852c { 0x11c4 } else { 0x1314 }, 0x3);
    }
    r.poner32(0x1014, indices);
    r.poner32(if chip == Chip::R8852c { 0x1200 } else { 0x1018 }, 0x3);
}

/// El registro y los bits que paran los puntos USB de envío y recepción.
fn reinicio_usb(chip: Chip) -> Result<(u32, u32), Fallo> {
    match chip {
        Chip::R8852a | Chip::R8852b | Chip::R8851b => Ok((0x1174, 1 << 9 | 1 << 8)),
        Chip::R8852c => Ok((0x5174, 1 << 9 | 1 << 8)),
        Chip::R8922a => Ok((0x41bc, 1 << 1 | 1 << 0)),
        _ => Err(Fallo::no_soportado("reiniciar los puntos USB de este chip")),
    }
}

/// Máscaras y estados de interrupción.
const HIMR0: u32 = 0x01a0;
const HISR0: u32 = 0x01a4;
const HIMR_PCIE: u32 = 0x10b0;
const HISR_PCIE: u32 = 0x10b4;
const HIMR_PCIE_10: u32 = 0x13b0;
/// El interruptor general de las interrupciones del 8852C.
const HIMR_V1: u32 = 0x30b0;
/// Las de los 802.11be: la del indicador general, el motor y las dos colas.
const HIMR_BE: u32 = 0x30b0;
const HISR_BE: u32 = 0x30b4;
const HIMR_MOTOR_BE: u32 = 0xb0b0;
const HISR_MOTOR_BE: u32 = 0xb0b4;
const HIMR_COLAS_BE: u32 = 0x30b8;
const HISR_COLAS_BE: u32 = 0x30bc;
/// Del indicador general, la del motor de envío.
const IND_MOTOR: u32 = 1 << 5;
/// Del motor, los anillos sin búferes; de las colas, lo recibido y los informes.
const SIN_BUFERES_BE: u32 = 1 << 25 | 1 << 26;
const COLAS_BE: u32 = 1 << 16 | 1 << 17;
/// En el 8922D, los anillos sin búferes avisan en el mismo registro que las
/// colas.
const SIN_BUFERES_8922D: u32 = 1 << 24 | 1 << 25;

/// Recepción, segunda cola, informes de envío y anillo sin búferes.
const INTERRUPCIONES: u32 = 1 | 1 << 1 | 1 << 2 | 1 << 19;

pub struct Pcie {
    /// Mientras viva, el aparato es de este controlador.
    _aparato: Aparato,
    mmio: Mmio,
    vectores: Vectores,
    chip: Chip,
    salidas: Salidas,
    escuchando: bool,
    rx_lee: usize,
    rpq_lee: usize,
    /// En los 802.11be, la marca de orden que debe traer el búfer siguiente de
    /// cada anillo de recepción.
    rx_marca: u32,
    rpq_marca: u32,
    /// Recepciones de largo imposible.
    rx_malas: u64,
    ranuras: Coherente,
    escribe: usize,
    /// Descriptores del anillo de órdenes; las ranuras son siempre `ENTRADAS`.
    ordenes: usize,
    /// Búferes de cada anillo de recepción.
    entradas_rx: usize,
    /// El anillo de recepción y, seguido, el de informes.
    rx_anillo: Coherente,
    rx_buferes: Vec<Coherente>,
    mapa: Mapa,
}

pub struct UsbAx {
    usb: Usb,
    avisos: Avisos,
    salida: u8,
    informes: Informes,
}

pub struct SdioAx {
    pub tarjeta: Sdio,
    informes: Informes,
}

#[derive(Clone, Copy)]
struct Espera {
    para: Marca,
    edad: u8,
}

/// Las tramas que esperan su informe de entrega, por su número.
#[derive(Default)]
struct Informes {
    esperan: [Option<Espera>; INFORMES],
    siguiente: u8,
}

impl Informes {
    /// Pide el informe en el descriptor de una trama marcada y da su número.
    fn pedir(&mut self, d: &mut Descriptor, para: Marca) -> Option<u8> {
        (para.marca != 0).then(|| {
            let numero = self.siguiente;
            self.siguiente = (numero + 1) % INFORMES as u8;
            d.informe = Some(numero);
            d.intentos = Some(8);
            numero
        })
    }

    fn esperar(&mut self, numero: Option<u8>, para: Marca) {
        if let Some(e) = numero.and_then(|n| self.esperan.get_mut(usize::from(n))) {
            *e = Some(Espera { para, edad: 0 });
        }
    }

    fn cumplir(&mut self, numero: u8, acusada: bool, entregas: &mut Vec<Entrega>) {
        if let Some(e) = self.esperan.get_mut(usize::from(numero)).and_then(Option::take) {
            entregas.push(Entrega { para: e.para, acusada });
        }
    }

    /// Lo que lleva demasiado sin informe se da por perdido.
    fn envejecer(&mut self, entregas: &mut Vec<Entrega>) {
        for e in &mut self.esperan {
            if let Some(v) = e {
                v.edad = v.edad.saturating_add(1);
                if v.edad > 2 {
                    entregas.push(Entrega { para: v.para, acusada: false });
                    *e = None;
                }
            }
        }
    }

    fn abandonar(&mut self, entregas: &mut Vec<Entrega>) {
        for e in &mut self.esperan {
            if let Some(v) = e.take() {
                entregas.push(Entrega { para: v.para, acusada: false });
            }
        }
    }
}

pub enum Bus {
    Pcie(Box<Pcie>),
    Usb(Box<UsbAx>),
    Sdio(Box<SdioAx>),
}

impl Camino for Bus {
    fn via(&self) -> Via {
        match self {
            Bus::Pcie(_) => Via::Pcie,
            Bus::Usb(_) => Via::Usb,
            Bus::Sdio(_) => Via::Sdio,
        }
    }

    fn leer(&mut self, dir: u32, ancho: usize) -> Result<u32, Fallo> {
        match self {
            Bus::Pcie(p) => p.mmio.leer(dir, ancho),
            Bus::Usb(u) => u.usb.leer(dir, ancho),
            Bus::Sdio(s) => s.tarjeta.leer(dir, ancho),
        }
    }

    fn escribir(&mut self, dir: u32, ancho: usize, valor: u32) -> Result<(), Fallo> {
        match self {
            Bus::Pcie(p) => p.mmio.escribir(dir, ancho, valor),
            Bus::Usb(u) => u.usb.escribir(dir, ancho, valor),
            Bus::Sdio(s) => s.tarjeta.escribir(dir, ancho, valor),
        }
    }
}

pub fn pcie(aparato: Aparato, chip: Chip, avisos: &Avisos) -> Result<Bus, Fallo> {
    let vectores = Vectores::pedir(&aparato, avisos, AVISO_RECEPCION, 1, 1)?;
    aparato.bus_maestro(true).con("encender el bus maestro")?;
    let mmio = Mmio(Registros::bar(&aparato, BAR, BAR_MINIMO)?);
    let asignador = Dma::nuevo(&aparato, 32)?;
    let mut rx_buferes = Vec::new();
    let (ordenes, entradas_rx) =
        if chip == Chip::R8922d { (ENTRADAS_8922D, ENTRADAS_8922D) } else { (ENTRADAS, ENTRADAS_RX) };
    for _ in 0..entradas_rx * 2 {
        rx_buferes.push(asignador.coherente(TAMANO_RX)?);
    }
    let salidas = Salidas::nuevas(&asignador, chip)?;
    Ok(Bus::Pcie(Box::new(Pcie {
        _aparato: aparato,
        mmio,
        vectores,
        chip,
        salidas,
        escuchando: false,
        rx_lee: 0,
        rpq_lee: 0,
        rx_marca: 1,
        rpq_marca: 1,
        rx_malas: 0,
        ranuras: asignador.coherente(ENTRADAS * TAMANO_RANURA)?,
        escribe: 0,
        ordenes,
        entradas_rx,
        rx_anillo: asignador.coherente(entradas_rx * 16)?,
        rx_buferes,
        mapa: mapa(chip),
    })))
}

pub fn usb(aparato: Box<dyn AparatoUsb>, avisos: Avisos) -> Result<Bus, Fallo> {
    let salida = aparato
        .interfaces()
        .first()
        .and_then(|i| i.puntos.iter().filter(|p| p.tipo == TipoPunto::Bulk && !p.es_entrada()).nth(2))
        .map(|p| p.direccion)
        .ok_or_else(|| Fallo::protocolo("el aparato USB no tiene un tercer punto de salida para las órdenes"))?;
    let usb = Usb::nuevo(aparato, avisos.duplicar()?, AVISO_RECEPCION, AVISO_ENVIO)?;
    Ok(Bus::Usb(Box::new(UsbAx { usb, avisos, salida, informes: Informes::default() })))
}

pub fn sdio(aparato: Box<dyn AparatoSdio>, avisos: Avisos) -> Result<Bus, Fallo> {
    Ok(Bus::Sdio(Box::new(SdioAx { tarjeta: Sdio::nuevo(aparato, avisos)?, informes: Informes::default() })))
}

impl Pcie {
    /// Deja los anillos vacíos y les da al chip su número y su dirección. Los
    /// canales tienen que estar parados.
    fn montar(&mut self) -> Result<(), Fallo> {
        let Pcie { mmio, escribe, ordenes, entradas_rx, rx_lee, rpq_lee, rx_marca, rpq_marca, rx_anillo, rx_buferes, mapa, salidas, chip, .. } = self;
        *escribe = 0;
        *rx_lee = 0;
        *rpq_lee = 0;
        *rx_marca = 1;
        *rpq_marca = 1;
        let rx = *entradas_rx;
        let desde_ordenes = salidas.ordenes_desde();
        salidas.anillos.poner_cero(desde_ordenes, *ordenes * 8);
        for (i, b) in rx_buferes.iter().enumerate() {
            // La primera palabra del búfer se borra para no leer lo viejo.
            b.escribir::<u32>(0, 0);
            rx_anillo.escribir::<u32>(i * 8, TAMANO_RX as u32);
            rx_anillo.escribir::<u32>(i * 8 + 4, b.bus() as u32);
        }
        dma::publicar();
        // El 8922D solo tiene base por grupo: cada anillo dice su largo y dónde
        // empieza dentro del suyo.
        let grupos = *chip == Chip::R8922d;
        let numero_ordenes = if grupos {
            // El grupo empieza en el anillo del canal 8.
            u32::from(anillos::reparto_de_grupo(*ordenes, desde_ordenes.saturating_sub(salidas.gestion_desde())))
        } else {
            *ordenes as u32
        };
        mmio.escribir(mapa.ch12_numero, 2, numero_ordenes)?;
        if mapa.ch12_bdram != 0 {
            let (desde, maximo, minimo) = mapa.bdram;
            mmio.escribir(mapa.ch12_bdram, 4, desde | maximo << 8 | minimo << 16)?;
        }
        if !grupos {
            mmio.escribir(mapa.ch12_base, 4, salidas.anillos.bus_en(desde_ordenes) as u32)?;
            mmio.escribir(mapa.ch12_base + 4, 4, 0)?;
        }
        let (numero_rx, numero_rpq) = if grupos {
            (u32::from(anillos::reparto_de_grupo(rx, 0)), u32::from(anillos::reparto_de_grupo(rx, rx * 8)))
        } else {
            (rx as u32, rx as u32)
        };
        mmio.escribir(mapa.rx_numero, 2, numero_rx)?;
        mmio.escribir(mapa.rpq_numero, 2, numero_rpq)?;
        mmio.escribir(mapa.rx_base, 4, rx_anillo.bus() as u32)?;
        mmio.escribir(mapa.rx_base + 4, 4, 0)?;
        if !grupos {
            mmio.escribir(mapa.rpq_base, 4, rx_anillo.bus_en(rx * 8) as u32)?;
            mmio.escribir(mapa.rpq_base + 4, 4, 0)?;
        }
        if chip.es_be() {
            // Con el anillo lleno marcado por índices iguales, todos libres es
            // señalar el último.
            mmio.escribir(mapa.rx_indice, 2, rx as u32 - 1)?;
            mmio.escribir(mapa.rpq_indice, 2, rx as u32 - 1)?;
        }
        salidas.montar(mmio, *chip)
    }

    /// Deja quietos todos los canales menos el de órdenes y monta los anillos.
    fn preparar(r: &mut Regs<Bus>, chip: Chip, corte: u8) -> Result<(), Fallo> {
        if chip == Chip::R8922d {
            be::d::enlace::antes(r)?;
            let Bus::Pcie(p) = &mut *r.bus else { return Ok(()) };
            p.montar()?;
            return be::d::enlace::despues(r);
        }
        if chip.es_be() {
            be::enlace::antes(r, ENTRADAS_RX as u16)?;
            let Bus::Pcie(p) = &mut *r.bus else { return Ok(()) };
            p.montar()?;
            return be::enlace::despues(r, corte);
        }
        let (m_hci, m_rx, m_modo, m_canales) = match &*r.bus {
            Bus::Pcie(p) => (p.mapa.txhci, p.mapa.rxhci, p.mapa.rx_modo, p.mapa.canales),
            Bus::Usb(_) | Bus::Sdio(_) => return Ok(()),
        };
        let (dir_total, total) = parada_total(chip);
        enlace::pcie_antes(r, chip, corte)?;
        r.poner32(0x1010, 1 << 19);
        r.poner32(dir_total, total);
        r.quitar32(0x1000, m_hci | m_rx);
        r.esperar32("parar el acceso a memoria", 100, 0x101c, m_canales, 0)?;
        limpiar_indices(r, chip);
        r.quitar32(0x1000, m_modo);
        enlace::pcie_modo(r, chip, corte);
        r.comprobar("preparar el enlace PCIe")?;

        let Bus::Pcie(p) = &mut *r.bus else { return Ok(()) };
        p.montar()?;

        // Poner a cero la memoria de descriptores.
        r.poner32(0x1000, 1 << 3);
        r.esperar32("limpiar la memoria de descriptores", 100, 0x1000, 1 << 3, 0)?;
        r.poner32(0x1010, m_canales);
        // La segunda tanda de canales, en los dos chips que la tienen.
        if matches!(chip, Chip::R8852a | Chip::R8852c) {
            r.poner32(if chip == Chip::R8852c { 0x11c0 } else { 0x1310 }, 0x3);
        }
        r.quitar32(0x1010, CANAL_ORDENES | anillos::BITS_DE_PARADA);
        r.quitar32(dir_total, total);
        r.poner32(0x1000, m_hci | m_rx);
        r.comprobar("abrir las colas de envío")
    }

    fn mandar(&mut self, paquete: &[u8]) -> Result<(), Fallo> {
        if paquete.len() > TAMANO_RANURA {
            return Err(Fallo::nuevo(Causa::Argumento, format!("orden de {} bytes para una ranura de {}", paquete.len(), TAMANO_RANURA)));
        }
        let i = self.escribe;
        // Cada orden se espera antes de la siguiente: las ranuras se repiten.
        let desde = (i % ENTRADAS) * TAMANO_RANURA;
        self.ranuras.copiar_a(desde, paquete);
        // {largo u16, opciones u16 (bit 14: último)}, dirección.
        let entrada = self.salidas.ordenes_desde() + i * 8;
        self.salidas.anillos.escribir::<u32>(entrada, paquete.len() as u32 | (1 << 30));
        self.salidas.anillos.escribir::<u32>(entrada + 4, self.ranuras.bus_en(desde) as u32);
        dma::publicar();
        self.escribe = (i + 1) % self.ordenes;
        let destino = self.escribe as u32;
        let indice = self.mapa.ch12_indice;
        self.mmio.escribir(indice, 2, destino)?;
        // Se espera a que el chip la recoja antes de reutilizar la ranura.
        let mmio = &self.mmio;
        let mut falla = None;
        let listo = espera::hasta(200_000, || match mmio.leer(indice, 4) {
            Ok(v) => (v >> 16) & 0xfff == destino,
            Err(f) => {
                falla = Some(f);
                true
            }
        });
        if let Some(f) = falla {
            return Err(f);
        }
        if listo { Ok(()) } else { Err(Fallo::nuevo(Causa::PlazoVencido, "el chip no recogió una orden de la cola CH12")) }
    }

    fn interrupciones(&self, si: bool) -> Result<(), Fallo> {
        let de = |v| if si { v } else { 0 };
        if self.chip == Chip::R8922d {
            self.mmio.escribir(HIMR0, 4, 0)?;
            self.mmio.escribir(HIMR_COLAS_BE, 4, de(COLAS_BE | SIN_BUFERES_8922D))?;
            return self.mmio.escribir(HIMR_BE, 4, de(1));
        }
        if self.chip.es_be() {
            self.mmio.escribir(HIMR0, 4, 0)?;
            self.mmio.escribir(HIMR_MOTOR_BE, 4, de(SIN_BUFERES_BE))?;
            self.mmio.escribir(HIMR_COLAS_BE, 4, de(COLAS_BE))?;
            return self.mmio.escribir(HIMR_BE, 4, de(IND_MOTOR));
        }
        if self.chip == Chip::R8852c {
            self.mmio.escribir(HIMR_V1, 4, de(1 << 29))?;
        } else {
            self.mmio.escribir(HIMR_PCIE_10, 4, 0)?;
        }
        // Sin avisos de caída del firmware: se mira cada segundo.
        self.mmio.escribir(HIMR0, 4, 0)?;
        self.mmio.escribir(HIMR_PCIE, 4, de(INTERRUPCIONES))
    }

    /// Recoge los dos anillos: lo recibido y los informes de liberación.
    fn recoger(&mut self, bloques: &mut Vec<Vec<u8>>, entregas: &mut Vec<Entrega>) -> Result<(), Fallo> {
        let be = self.chip.es_be();
        // Se borra lo que avisó antes de vaciar los anillos.
        let avisos: &[(u32, u32)] = if self.chip == Chip::R8922d {
            &[(HISR0, u32::MAX), (HISR_COLAS_BE, COLAS_BE | SIN_BUFERES_8922D), (HISR_BE, 1)]
        } else if be {
            &[(HISR0, u32::MAX), (HISR_MOTOR_BE, SIN_BUFERES_BE), (HISR_COLAS_BE, COLAS_BE), (HISR_BE, IND_MOTOR)]
        } else {
            &[(HISR0, u32::MAX), (HISR_PCIE, INTERRUPCIONES)]
        };
        for &(registro, bits) in avisos {
            let estado = self.mmio.leer(registro, 4)?;
            if estado != u32::MAX && estado & bits != 0 {
                self.mmio.escribir(registro, 4, estado & bits)?;
            }
        }

        let Pcie { mmio, mapa, entradas_rx, rx_buferes, rx_lee, rx_marca, rx_malas, .. } = self;
        let rx = rx_buferes.get(..*entradas_rx).unwrap_or(&[]);
        let marca = be.then_some(rx_marca);
        vaciar_anillo(mmio, mapa.rx_indice, rx, rx_lee, marca, rx_malas, &mut |v| bloques.push(v))?;
        self.recoger_informes(entregas)
    }

    /// El anillo RPQ: cada bloque trae una palabra por trama liberada.
    fn recoger_informes(&mut self, entregas: &mut Vec<Entrega>) -> Result<(), Fallo> {
        let Pcie { mmio, mapa, entradas_rx, rx_buferes, rpq_lee, rpq_marca, rx_malas, salidas, chip, .. } = self;
        let rpq = rx_buferes.get(*entradas_rx..).unwrap_or(&[]);
        let marca = chip.es_be().then_some(rpq_marca);
        vaciar_anillo(mmio, mapa.rpq_indice, rpq, rpq_lee, marca, rx_malas, &mut |v| {
            let informes = if chip.es_be() { recepcion::tras_descriptor_be(&v) } else { recepcion::tras_descriptor(&v) };
            if *chip == Chip::R8922d {
                for p in informes.chunks_exact(8) {
                    salidas.informe_8922d(palabra(p, 0), entregas);
                }
            } else {
                for p in informes.chunks_exact(4) {
                    salidas.informe(*chip, palabra(p, 0), entregas);
                }
            }
        })
    }
}

/// Lee los búferes que el chip llenó desde la última vez y le devuelve el
/// índice. Con `marca` (802.11be) cada búfer trae un número de orden que dice
/// que ya está escrito, y el índice que se devuelve es el del último leído.
fn vaciar_anillo(
    mmio: &Mmio,
    indice: u32,
    buferes: &[Coherente],
    lee: &mut usize,
    mut marca: Option<&mut u32>,
    malas: &mut u64,
    entregar: &mut dyn FnMut(Vec<u8>),
) -> Result<(), Fallo> {
    let hasta = ((mmio.leer(indice, 4)? >> 16) & 0xfff) as usize;
    let entradas = buferes.len();
    if hasta >= entradas || hasta == *lee {
        return Ok(());
    }
    while *lee != hasta {
        dma::recoger();
        if let Some(b) = buferes.get(*lee) {
            // Delante va una palabra con lo escrito (contando la propia
            // palabra) y si el paquete empieza y acaba en este búfer.
            let mut info = b.leer32(0);
            if let Some(esperada) = marca.as_deref_mut() {
                // El índice puede adelantarse a los datos: se espera un poco a
                // que la marca sea la que toca.
                espera::hasta(100, || {
                    dma::recoger();
                    info = b.leer32(0);
                    (info >> 16) & 0x1fff == *esperada
                });
                *esperada = ((info >> 16) & 0x1fff) + 1;
            }
            let largo = (info & 0x3fff) as usize;
            // Los AX marcan el principio y el final del paquete; los BE solo el
            // final.
            let entero = if marca.is_some() { 1 << 14 } else { 3 << 14 };
            if info & entero == entero && (4..=TAMANO_RX).contains(&largo) {
                let mut v = alloc::vec![0u8; largo - 4];
                b.copiar_de(4, &mut v);
                entregar(v);
            } else {
                *malas = malas.saturating_add(1);
            }
        }
        *lee = (*lee + 1) % entradas;
    }
    dma::publicar();
    let devuelto = if marca.is_some() { (*lee + entradas - 1) % entradas } else { *lee };
    mmio.escribir(indice, 2, devuelto as u32)
}

impl UsbAx {
    fn mandar(&mut self, paquete: Vec<u8>) -> Result<(), Fallo> {
        let id = self.usb.aparato.encolar(self.salida, Transferencia::Escribir(paquete, true), &self.avisos, AVISO_ENVIO)?;
        let mut resultado = None;
        let listo = espera::hasta(1_000_000, || match self.usb.aparato.recoger(id) {
            Err(ref f) if f.causa == Causa::Lleno => false,
            r => {
                resultado = Some(r.map(|_| ()));
                true
            }
        });
        if !listo {
            let _ = self.usb.aparato.cancelar(self.salida);
            return Err(Fallo::nuevo(Causa::PlazoVencido, "la orden USB no terminó de salir"));
        }
        resultado.unwrap_or(Ok(()))
    }

    /// Una trama con su descriptor delante, por el punto de salida de su canal.
    fn enviar(&mut self, chip: Chip, d: &Descriptor, trama: &[u8], para: Marca) -> Result<(), Fallo> {
        let dos = matches!(chip, Chip::R8852a | Chip::R8852c);
        // Gestión, alta, órdenes (tercero) y las cuatro de acceso. En los
        // 802.11be, gestión y alta de cada banda por un solo punto: la primera
        // y la segunda.
        let n = match d.canal {
            8 => 0,
            10 if chip.es_be() => 1,
            9 if dos || chip.es_be() => 0,
            9 => 1,
            c => 3 + usize::from(c),
        };
        if n >= self.usb.salidas.len() {
            return Err(Fallo::no_soportado("el aparato USB no tiene un punto de salida para ese canal"));
        }
        let mut d = *d;
        let numero = self.informes.pedir(&mut d, para);
        let mut v = Vec::with_capacity(56 + trama.len());
        d.armar(chip, Via::Usb, 0, &mut v);
        v.extend_from_slice(trama);
        self.usb.enviar(n, v)?;
        self.informes.esperar(numero, para);
        Ok(())
    }
}

impl SdioAx {
    fn enviar(&mut self, chip: Chip, d: &Descriptor, trama: &[u8], para: Marca) -> Result<(), Fallo> {
        let mut d = *d;
        let numero = self.informes.pedir(&mut d, para);
        let mut v = Vec::with_capacity(56 + trama.len());
        d.armar(chip, Via::Sdio, 0, &mut v);
        v.extend_from_slice(trama);
        // La cabecera de cifrado que mete el chip.
        let extra = if d.cifrado.is_some_and(|c| c.numero.is_some()) { 8 } else { 0 };
        self.tarjeta.enviar(usize::from(d.canal), v, trama.len(), extra)?;
        self.informes.esperar(numero, para);
        Ok(())
    }
}

impl Bus {
    /// Pone el camino listo para recibir órdenes.
    pub fn preparar(r: &mut Regs<Bus>, chip: Chip, corte: u8) -> Result<(), Fallo> {
        match r.via() {
            Via::Pcie => Pcie::preparar(r, chip, corte),
            Via::Sdio => {
                // Relleno de datos, envío sumando tramas de ocho en ocho bytes,
                // recepción sin máscara de lectura y aviso de errores de suma.
                r.poner32(0x0074, 1 << 19);
                let v = r.l32(0x1000);
                r.e32(0x1000, (v & !(1 << 13)) | 1 << 3);
                r.poner16(0x1084, 1 << 9);
                r.comprobar("preparar el enlace SDIO")
            }
            // En los 802.11be no hay nada propio del enlace USB que preparar.
            _ if chip.es_be() => Ok(()),
            _ => {
                let v1 = chip == Chip::R8852c;
                r.poner32(if v1 { 0x5078 } else { 0x1078 }, 1 << 4);
                r.quitar32(if v1 { 0x5174 } else { 0x1174 }, 0x300);
                let funciones = if v1 { 0x7880 } else { 0x8380 };
                r.quitar32(funciones, 0x3);
                r.poner32(funciones, 0x3);
                r.comprobar("preparar el enlace USB")
            }
        }
    }

    /// La velocidad del bus USB; nada por PCIe.
    pub fn velocidad(&self) -> Option<Velocidad> {
        match self {
            Bus::Pcie(_) | Bus::Sdio(_) => None,
            Bus::Usb(u) => Some(u.usb.aparato.velocidad()),
        }
    }

    /// Puede levantar la señal PCI que despierta al equipo (PME desde D3).
    pub fn puede_despertar(&self) -> bool {
        let Bus::Pcie(p) = self else { return false };
        let caps = Capacidades::de(&p._aparato);
        let Ok(Some(c)) = caps.buscar(id::ENERGIA) else { return false };
        caps.leer16(c + 2).is_ok_and(|v| v & 1 << 14 != 0)
    }

    /// Con `true`, habilita la PME y pasa a D3; con `false`, la quita y vuelve a
    /// D0. Devuelve si la PME estaba levantada.
    pub fn velar(&self, si: bool) -> Result<bool, Fallo> {
        let Bus::Pcie(p) = self else { return Err(Fallo::no_soportado("despertar al equipo por este bus")) };
        let caps = Capacidades::de(&p._aparato);
        let c = caps.buscar(id::ENERGIA)?.ok_or_else(|| Fallo::no_soportado("PME (sin capacidad de energía PCI)"))?;
        // Estado y control: PME_En (bit 8), PME_Status (15, se borra con un uno).
        let v = caps.leer16(c + 4)?;
        let limpio = v & !(1 << 8 | 1 << 15);
        if si {
            // Primero en cero: el paso a uno es lo que se toma como el pedido.
            caps.escribir16(c + 4, limpio)?;
            caps.escribir16(c + 4, limpio | 1 << 15 | 1 << 8 | 3)?;
        } else {
            caps.escribir16(c + 4, limpio | 1 << 15)?;
            caps.despertar()?;
        }
        Ok(v != u16::MAX && v & 1 << 15 != 0)
    }

    /// La sincronía extendida del enlace, en el espacio de configuración del
    /// aparato.
    pub fn sincronia_extendida(&self) -> Result<(), Fallo> {
        let Bus::Pcie(p) = self else { return Ok(()) };
        let config = Capacidades::de(&p._aparato);
        let v = config.leer32(0x80)?;
        config.escribir32(0x80, v | 0x80)
    }

    /// Manda una orden ya con su descriptor delante.
    pub fn mandar(&mut self, paquete: Vec<u8>) -> Result<(), Fallo> {
        match self {
            Bus::Pcie(p) => p.mandar(&paquete),
            Bus::Usb(u) => u.mandar(paquete),
            Bus::Sdio(s) => s.tarjeta.mandar(paquete),
        }
    }

    /// Manda una trama. `Causa::Lleno` si su canal no tiene lugar.
    pub fn enviar(&mut self, chip: Chip, d: &Descriptor, trama: &[u8], para: Marca) -> Result<(), Fallo> {
        if trama.len() > TRAMA_MAXIMA {
            return Err(Fallo::nuevo(Causa::Argumento, "trama más larga de lo que se sabe enviar"));
        }
        match self {
            Bus::Pcie(p) => {
                let Pcie { mmio, salidas, .. } = &mut **p;
                salidas.enviar(mmio, chip, d, trama, para)
            }
            Bus::Usb(u) => u.enviar(chip, d, trama, para),
            Bus::Sdio(s) => s.enviar(chip, d, trama, para),
        }
    }

    /// Antes de encender por SDIO, y al volver de la suspensión: la función de
    /// la tarjeta lista.
    pub fn tomar_tarjeta(&mut self) -> Result<(), Fallo> {
        match self {
            Bus::Sdio(s) => s.tarjeta.tomar(),
            _ => Ok(()),
        }
    }

    /// El MAC se encendió o se va a apagar: cambia cómo se llega a los
    /// registros por SDIO.
    pub fn energia(&mut self, encendido: bool) {
        if let Bus::Sdio(s) = self {
            s.tarjeta.energia(encendido);
        }
    }

    /// El reparto de páginas, que por SDIO cuenta el equipo.
    pub fn repartir_paginas(&mut self, canales: &[(u16, u16, u8); 12], umbral: u16) {
        if let Bus::Sdio(s) = self {
            s.tarjeta.repartir(canales, umbral);
        }
    }

    /// Por SDIO no hay aviso de páginas libres: se mira si ya cabe lo que no
    /// cupo.
    pub fn recupero_lugar(&mut self) -> bool {
        match self {
            Bus::Sdio(s) => s.tarjeta.recupero_lugar(),
            _ => false,
        }
    }

    /// El informe de entrega que llegó del firmware (por USB o SDIO).
    pub fn informe_usb(&mut self, numero: u8, acusada: bool, entregas: &mut Vec<Entrega>) {
        match self {
            Bus::Pcie(_) => {}
            Bus::Usb(u) => u.informes.cumplir(numero, acusada, entregas),
            Bus::Sdio(s) => s.informes.cumplir(numero, acusada, entregas),
        }
    }

    /// Una vuelta de revisión: devuelve `true` si algún canal de PCIe se atascó.
    /// Por USB y SDIO, lo que lleva demasiado sin informe se da por perdido.
    pub fn envejecer(&mut self, entregas: &mut Vec<Entrega>) -> bool {
        match self {
            Bus::Pcie(p) => p.salidas.envejecer(4),
            Bus::Usb(u) => {
                u.informes.envejecer(entregas);
                false
            }
            Bus::Sdio(s) => {
                s.informes.envejecer(entregas);
                false
            }
        }
    }

    /// Da por perdido todo lo que espera informe, antes de apagar.
    pub fn abandonar(&mut self, entregas: &mut Vec<Entrega>) {
        match self {
            Bus::Pcie(p) => p.salidas.abandonar(entregas),
            Bus::Usb(u) => u.informes.abandonar(entregas),
            Bus::Sdio(s) => s.informes.abandonar(entregas),
        }
    }

    /// Espera hasta 200 ms a que salga lo encolado, recogiendo los informes de
    /// liberación; lo recibido se queda en su anillo.
    pub fn vaciar(&mut self, entregas: &mut Vec<Entrega>) -> Result<(), Fallo> {
        match self {
            Bus::Pcie(p) => {
                let mut falla = None;
                espera::hasta(200_000, || match p.recoger_informes(entregas) {
                    Ok(()) => p.salidas.pendientes() == 0,
                    Err(f) => {
                        falla = Some(f);
                        true
                    }
                });
                falla.map_or(Ok(()), Err)
            }
            Bus::Usb(u) => {
                espera::hasta(200_000, || {
                    u.usb.recoger_envios();
                    u.usb.pendientes() == 0
                });
                Ok(())
            }
            Bus::Sdio(s) => s.tarjeta.vaciar(),
        }
    }

    /// Empieza a recibir: activa la interrupción o pone las lecturas.
    pub fn escuchar(&mut self) -> Result<(), Fallo> {
        match self {
            Bus::Pcie(p) => {
                p.escuchando = true;
                p.interrupciones(true)
            }
            Bus::Usb(u) => u.usb.alimentar(),
            Bus::Sdio(s) => s.tarjeta.escuchar(),
        }
    }

    /// Deja de recibir.
    pub fn callar(&mut self) {
        match self {
            Bus::Pcie(p) => {
                p.escuchando = false;
                let _ = p.interrupciones(false);
            }
            Bus::Usb(u) => u.usb.parar(),
            Bus::Sdio(s) => s.tarjeta.callar(),
        }
    }

    /// Recoge a mano lo que haya llegado, para las órdenes cuya contestación
    /// se espera antes de seguir.
    pub fn recibir(&mut self, bloques: &mut Vec<Vec<u8>>, entregas: &mut Vec<Entrega>) -> Result<(), Fallo> {
        match self {
            Bus::Pcie(p) => p.recoger(bloques, entregas),
            Bus::Usb(u) => {
                u.usb.recoger_lecturas(&mut |b| bloques.push(b.to_vec()));
                Ok(())
            }
            Bus::Sdio(s) => s.tarjeta.recibir(bloques),
        }
    }

    /// Atiende un aviso: cada bloque son uno o más paquetes con su descriptor de
    /// recepción delante. Contesta `true` si algún canal de envío pudo quedar
    /// con lugar.
    pub fn atender(
        &mut self,
        numero: u32,
        id: u64,
        bloques: &mut Vec<Vec<u8>>,
        entregas: &mut Vec<Entrega>,
    ) -> Result<bool, Fallo> {
        match self {
            Bus::Pcie(p) => {
                if numero != AVISO_RECEPCION || !p.escuchando {
                    return Ok(false);
                }
                p.interrupciones(false)?;
                let antes = entregas.len();
                let resultado = p.recoger(bloques, entregas);
                p.interrupciones(true)?;
                if p.vectores.es_linea() {
                    p.vectores.confirmar(0)?;
                }
                resultado.map(|()| entregas.len() > antes)
            }
            Bus::Usb(u) => Ok(u.usb.atender(numero, id, &mut |b| bloques.push(b.to_vec()))),
            Bus::Sdio(s) => {
                if numero != AVISO_RECEPCION || !s.tarjeta.escuchando {
                    return Ok(false);
                }
                s.tarjeta.atender(bloques)?;
                Ok(s.tarjeta.recupero_lugar())
            }
        }
    }

    /// Lo que se perdió o falló en el camino desde que se tomó el aparato.
    pub fn errores(&self) -> u64 {
        match self {
            Bus::Pcie(p) => p.rx_malas.saturating_add(p.salidas.raros),
            Bus::Usb(u) => u.usb.errores_rx,
            Bus::Sdio(s) => s.tarjeta.errores,
        }
    }

    pub fn ausente(&self) -> bool {
        match self {
            Bus::Pcie(p) => p.mmio.leer(0x00f0, 4).map_or(true, |v| v == u32::MAX),
            Bus::Usb(u) => u.usb.aparato.ausente(),
            Bus::Sdio(s) => s.tarjeta.ausente(),
        }
    }

    /// Para el envío y la recepción para que el chip reinicie su MAC, y da
    /// por perdido lo que estaba en vuelo.
    pub fn detener_para_reinicio(r: &mut Regs<Bus>, chip: Chip, entregas: &mut Vec<Entrega>) -> Result<(), Fallo> {
        if r.via() == Via::Usb {
            let (registro, bits) = reinicio_usb(chip)?;
            r.poner32(registro, bits);
            espera::pausa_ms(30);
        } else if r.via() == Via::Sdio {
            // No hay anillos ni puntos que parar.
        } else if chip.es_be() {
            be::enlace::detener(r)?;
        } else if chip != Chip::R8852c {
            // El 8852C no pide parar su acceso a memoria: solo rehacer los
            // anillos.
            let (m_hci, m_rx) = match &*r.bus {
                Bus::Pcie(p) => (p.mapa.txhci, p.mapa.rxhci),
                Bus::Usb(_) | Bus::Sdio(_) => return Ok(()),
            };
            let (dir_total, total) = parada_total(chip);
            r.poner32(dir_total, total);
            r.quitar32(0x1000, m_hci | m_rx);
            const OCUPADO: u32 = 7 << 20;
            if r.esperar32("parar el acceso a memoria", 1_000, 0x101c, OCUPADO, 0).is_err() {
                r.quitar32(0x8380, 0x3);
                r.poner32(0x8380, 0x3);
                r.esperar32("parar el acceso a memoria", 1_000, 0x101c, OCUPADO, 0)?;
            }
        }
        r.bus.abandonar(entregas);
        r.comprobar("parar el envío para reiniciar el MAC")
    }

    /// Con el MAC ya reiniciado, rehace los anillos y vuelve a abrir.
    pub fn reanudar_tras_reinicio(r: &mut Regs<Bus>, chip: Chip) -> Result<(), Fallo> {
        if r.via() == Via::Usb {
            let (registro, bits) = reinicio_usb(chip)?;
            r.quitar32(registro, bits);
        } else if r.via() == Via::Sdio {
            // Las cuentas de páginas se vuelven a leer con el próximo envío.
        } else if chip.es_be() {
            let d = chip == Chip::R8922d;
            be::enlace::limpiar(r, if d { be::d::enlace::CANALES } else { 0x7fff })?;
            let Bus::Pcie(p) = &mut *r.bus else { return Ok(()) };
            p.montar()?;
            if d {
                be::d::enlace::reanudar(r);
            } else {
                be::enlace::reanudar(r);
            }
        } else if chip == Chip::R8852c {
            let Bus::Pcie(p) = &mut *r.bus else { return Ok(()) };
            p.montar()?;
        } else {
            let (m_hci, m_rx) = match &*r.bus {
                Bus::Pcie(p) => (p.mapa.txhci, p.mapa.rxhci),
                Bus::Usb(_) | Bus::Sdio(_) => return Ok(()),
            };
            let (dir_total, total) = parada_total(chip);
            r.quitar32(0x8380, 0x3);
            r.poner32(0x8380, 0x3);
            limpiar_indices(r, chip);
            r.poner32(0x1000, 1 << 3);
            r.esperar32("limpiar la memoria de descriptores", 100, 0x1000, 1 << 3, 0)?;
            let Bus::Pcie(p) = &mut *r.bus else { return Ok(()) };
            p.montar()?;
            r.quitar32(dir_total, total);
            r.poner32(0x1000, m_hci | m_rx);
        }
        r.comprobar("reabrir el envío tras reiniciar el MAC")
    }

    pub fn parar(r: &mut Regs<Bus>, chip: Chip) {
        if chip == Chip::R8922d {
            be::d::parar(r);
        } else if chip.es_be() {
            if r.via() == Via::Pcie {
                be::enlace::cerrar(r, ENTRADAS_RX as u16);
            }
        } else if r.via() == Via::Pcie {
            let (dir, total) = parada_total(chip);
            r.poner32(dir, total);
            r.poner32(0x0074, 1 << 5);
            r.quitar32(0x0074, 1 << 5);
        }
    }
}
