//! PCIe: anillos de descriptores de búfer para cada cola y uno de recepción en
//! memoria coherente, con la interrupción del aparato.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use controlador::Avisos;
use controlador::fallo::{Causa, Con, Fallo};
use controlador::pci::{Coherente, Dma, Registros, Vectores, dma};
use realtek_wifi::pcie::Mmio;
use realtek_wifi::{Camino, Cola, Via};

use crate::transporte::{AVISO_IRQ, Transporte};

const BAR: u32 = 2;
/// Control del motor de DMA.
const PCI_CTRL: u32 = 0x300;
const RST_TRXDMA: u32 = 1 << 20;
const RX_TAG_EN: u32 = 1 << 15;
/// El octeto alto de ese control donde se piden las balizas.
const BCN_WORK: u32 = 0x383;
const BCN_FLAG: u8 = 1 << 4;
const RWPTR_CLR: u32 = 0x39c;
const H2CQ_CSR: u32 = 0x1330;
const H2CQ_RESET: u32 = (1 << 16) | (1 << 8);
/// Máscaras y estados de interrupción.
const HIMR0: u32 = 0x0b0;
const HISR0: u32 = 0x0b4;
const HIMR1: u32 = 0x0b8;
const HISR1: u32 = 0x0bc;
const HIMR3: u32 = 0x10b8;
const HISR3: u32 = 0x10bc;
const IMR0: u32 = (1 << 0) | (1 << 2) | (1 << 3) | (1 << 4) | (1 << 5) | (1 << 6) | (1 << 7) | (1 << 10) | (1 << 14);
const IMR1: u32 = 1 << 9;
const IMR3: u32 = 1 << 16;

/// Los registros de cada anillo de envío: base, número e índice.
struct Puerto {
    base: u32,
    numero: u32,
    indice: u32,
    entradas: usize,
    ranura: usize,
}

/// En el orden de las colas del chip: fondo, normal, video, voz, balizas,
/// gestión, altas y órdenes.
const PUERTOS: [Puerto; 8] = [
    Puerto { base: 0x330, numero: 0x38a, indice: 0x3ac, entradas: 128, ranura: 2560 },
    Puerto { base: 0x328, numero: 0x388, indice: 0x3a8, entradas: 256, ranura: 2560 },
    Puerto { base: 0x320, numero: 0x386, indice: 0x3a4, entradas: 128, ranura: 2560 },
    Puerto { base: 0x318, numero: 0x384, indice: 0x3a0, entradas: 128, ranura: 2560 },
    Puerto { base: 0x308, numero: 0, indice: 0, entradas: 1, ranura: 8192 },
    Puerto { base: 0x310, numero: 0x380, indice: 0x3b0, entradas: 64, ranura: 4096 },
    Puerto { base: 0x340, numero: 0x38c, indice: 0x3b8, entradas: 64, ranura: 2560 },
    Puerto { base: 0x1320, numero: 0x1328, indice: 0x132c, entradas: 64, ranura: 512 },
];
const BALIZA: usize = 4;
const ORDENES: usize = 7;

const RX_BASE: u32 = 0x338;
const RX_NUMERO: u32 = 0x382;
const RX_INDICE: u32 = 0x3b4;
const RX_ENTRADAS: usize = 256;
const RX_BUFER: usize = 11_478;

struct Anillo {
    /// Dos descriptores de 8 bytes por entrada: el del chip y el de los datos.
    descriptores: Coherente,
    datos: Coherente,
    escribe: usize,
    lee: usize,
}

pub struct Pcie {
    aparato: Aparato,
    mmio: Mmio,
    vectores: Vectores,
    anillos: Vec<Anillo>,
    rx_descriptores: Coherente,
    rx_buferes: Vec<Coherente>,
    rx_lee: usize,
    es_3081: bool,
    andando: bool,
    pub interrupciones: u64,
    rx_malos: u64,
}

fn carril(cola: Cola) -> usize {
    match cola {
        Cola::Fondo => 0,
        Cola::Normal => 1,
        Cola::Video => 2,
        Cola::Voz => 3,
        Cola::Baliza => BALIZA,
        Cola::Gestion => 5,
        Cola::Alta => 6,
        Cola::Orden => ORDENES,
    }
}

impl Pcie {
    pub fn nuevo(aparato: Aparato, avisos: &Avisos, es_3081: bool) -> Result<Pcie, Fallo> {
        let mmio = Mmio(Registros::bar(&aparato, BAR, 0x10000)?);
        let asignador = Dma::nuevo(&aparato, 32)?;
        let mut anillos = Vec::new();
        for p in &PUERTOS {
            anillos.push(Anillo {
                descriptores: asignador.coherente(p.entradas * 16)?,
                datos: asignador.coherente(p.entradas * p.ranura)?,
                escribe: 0,
                lee: 0,
            });
        }
        let rx_descriptores = asignador.coherente(RX_ENTRADAS * 8)?;
        let mut rx_buferes = Vec::new();
        for _ in 0..RX_ENTRADAS {
            rx_buferes.push(asignador.coherente(RX_BUFER)?);
        }
        let vectores = Vectores::pedir(&aparato, avisos, AVISO_IRQ, 1, 1)?;
        aparato.bus_maestro(true).con("encender el bus maestro")?;
        Ok(Pcie {
            aparato,
            mmio,
            vectores,
            anillos,
            rx_descriptores,
            rx_buferes,
            rx_lee: 0,
            es_3081,
            andando: false,
            interrupciones: 0,
            rx_malos: 0,
        })
    }

    fn e(&self, d: u32, ancho: usize, v: u32) -> Result<(), Fallo> {
        self.mmio.escribir(d, ancho, v)
    }

    fn entregar_rx(&mut self, i: usize) {
        let Some(b) = self.rx_buferes.get(i) else { return };
        self.rx_descriptores.escribir::<u32>(i * 8, RX_BUFER as u32);
        self.rx_descriptores.escribir::<u32>(i * 8 + 4, b.bus() as u32);
    }

    /// Cuántas entradas del anillo `n` ya salieron.
    fn recoger_envios(&mut self, n: usize) -> Result<usize, Fallo> {
        let p = &PUERTOS[n];
        let hw = ((self.mmio.leer(p.indice, 4)? >> 16) & 0xfff) as usize;
        let a = &mut self.anillos[n];
        if hw >= p.entradas {
            return Ok(0);
        }
        let hechas = (hw + p.entradas - a.lee) % p.entradas;
        a.lee = hw;
        Ok(hechas)
    }

    fn recibir(&mut self, recibido: &mut Vec<Vec<u8>>) -> Result<(), Fallo> {
        let hw = ((self.mmio.leer(RX_INDICE, 4)? >> 16) & 0xfff) as usize;
        if hw >= RX_ENTRADAS {
            return Ok(());
        }
        while self.rx_lee != hw {
            let i = self.rx_lee;
            dma::recoger();
            let b = &self.rx_buferes[i];
            let w0 = b.leer32(0);
            let pkt = (w0 & 0x3fff) as usize;
            let info = ((w0 >> 16) & 0xf) as usize * 8;
            let corrido = ((w0 >> 24) & 3) as usize;
            let largo = 24 + info + corrido + pkt;
            if largo <= RX_BUFER {
                let mut v = alloc::vec![0u8; largo];
                b.copiar_de(0, &mut v);
                recibido.push(v);
            } else {
                self.rx_malos = self.rx_malos.saturating_add(1);
            }
            self.entregar_rx(i);
            self.rx_lee = (i + 1) % RX_ENTRADAS;
        }
        dma::publicar();
        self.e(RX_INDICE, 2, self.rx_lee as u32)
    }

    fn mascaras(&mut self, encender: bool) -> Result<(), Fallo> {
        let de = |v| if encender { v } else { 0 };
        self.e(HIMR0, 4, de(IMR0))?;
        self.e(HIMR1, 4, de(IMR1))?;
        if self.es_3081 {
            self.e(HIMR3, 4, de(IMR3))?;
        }
        Ok(())
    }

    fn atender_irq(&mut self, recibido: &mut Vec<Vec<u8>>) -> Result<bool, Fallo> {
        self.mascaras(false)?;
        let s0 = self.mmio.leer(HISR0, 4)?;
        let s1 = self.mmio.leer(HISR1, 4)?;
        if s0 != u32::MAX {
            self.e(HISR0, 4, s0 & IMR0)?;
            self.e(HISR1, 4, s1 & IMR1)?;
            if self.es_3081 {
                let s3 = self.mmio.leer(HISR3, 4)?;
                self.e(HISR3, 4, s3 & IMR3)?;
            }
        }
        let mut lugar = false;
        for n in [0, 1, 2, 3, 5, 6, ORDENES] {
            if n != ORDENES || self.es_3081 {
                lugar |= self.recoger_envios(n)? > 0;
            }
        }
        self.recibir(recibido)?;
        self.mascaras(true)?;
        Ok(lugar)
    }
}

impl Camino for Pcie {
    fn via(&self) -> Via {
        Via::Pcie
    }

    fn leer(&mut self, dir: u32, ancho: usize) -> Result<u32, Fallo> {
        self.mmio.leer(dir, ancho)
    }

    fn escribir(&mut self, dir: u32, ancho: usize, valor: u32) -> Result<(), Fallo> {
        self.mmio.escribir(dir, ancho, valor)
    }
}

impl Transporte for Pcie {
    fn preparar(&mut self) -> Result<(), Fallo> {
        let v = self.mmio.leer(PCI_CTRL + 3, 1)?;
        self.e(PCI_CTRL + 3, 1, v | 0xf7)?;
        for (n, p) in PUERTOS.iter().enumerate() {
            let a = &mut self.anillos[n];
            a.escribe = 0;
            a.lee = 0;
            a.descriptores.poner_cero(0, p.entradas * 16);
            let base = a.descriptores.bus() as u32;
            if n == ORDENES && !self.es_3081 {
                continue;
            }
            if p.numero != 0 {
                self.mmio.escribir(p.numero, 2, p.entradas as u32 & 0xfff)?;
            }
            self.mmio.escribir(p.base, 4, base)?;
        }
        self.rx_lee = 0;
        for i in 0..RX_ENTRADAS {
            self.entregar_rx(i);
        }
        dma::publicar();
        self.e(RX_NUMERO, 2, RX_ENTRADAS as u32 & 0xfff)?;
        self.e(RX_BASE, 4, self.rx_descriptores.bus() as u32)?;
        self.e(RWPTR_CLR, 4, 0xffff_ffff)?;
        if self.es_3081 {
            let v = self.mmio.leer(H2CQ_CSR, 4)?;
            self.e(H2CQ_CSR, 4, v | H2CQ_RESET)?;
        }
        let v = self.mmio.leer(PCI_CTRL, 4)?;
        self.e(PCI_CTRL, 4, v | RST_TRXDMA | RX_TAG_EN)
    }

    fn arrancar(&mut self) -> Result<(), Fallo> {
        self.andando = true;
        self.mascaras(true)
    }

    fn parar(&mut self) {
        self.andando = false;
        let _ = self.mascaras(false);
    }

    fn enviar(&mut self, cola: Cola, paquete: Vec<u8>, descriptor: usize) -> Result<(), Fallo> {
        let n = carril(cola);
        let p = &PUERTOS[n];
        if paquete.len() > p.ranura || paquete.len() < descriptor {
            return Err(Fallo::nuevo(Causa::Argumento, format!("paquete de {} bytes para una ranura de {}", paquete.len(), p.ranura)));
        }
        if n != BALIZA {
            self.recoger_envios(n)?;
        }
        let a = &mut self.anillos[n];
        if n != BALIZA {
            let libres = (a.lee + p.entradas - a.escribe - 1) % p.entradas;
            if libres == 0 {
                return Err(Fallo::nuevo(Causa::Lleno, "el anillo de envío está lleno"));
            }
        }
        let i = a.escribe;
        let desde = i * p.ranura;
        a.datos.copiar_a(desde, &paquete);
        let bus = a.datos.bus_en(desde) as u32;
        let mut paginas = ((paquete.len() - 1) / 128 + 1) as u32;
        if n == BALIZA {
            paginas |= 1 << 15;
        }
        let d = i * 16;
        // {tamaño u16, páginas u16}, dirección.
        a.descriptores.escribir::<u32>(d, descriptor as u32 | (paginas << 16));
        a.descriptores.escribir::<u32>(d + 4, bus);
        a.descriptores.escribir::<u32>(d + 8, (paquete.len() - descriptor) as u32);
        a.descriptores.escribir::<u32>(d + 12, bus + descriptor as u32);
        dma::publicar();
        if n == BALIZA {
            let v = self.mmio.leer(BCN_WORK, 1)? as u8;
            return self.e(BCN_WORK, 1, u32::from(v | BCN_FLAG));
        }
        a.escribe = (i + 1) % p.entradas;
        let w = a.escribe as u32;
        self.e(p.indice, 2, w & 0xfff)
    }

    fn atender(&mut self, numero: u32, _datos: [u64; 4], recibido: &mut Vec<Vec<u8>>) -> bool {
        if numero != AVISO_IRQ || !self.andando {
            return false;
        }
        self.interrupciones = self.interrupciones.saturating_add(1);
        let r = self.atender_irq(recibido);
        if self.vectores.es_linea() {
            let _ = self.vectores.confirmar(0);
        }
        r.unwrap_or(false)
    }

    fn ausente(&mut self) -> bool {
        self.mmio.leer(0x100, 4).map_or(true, |v| v == u32::MAX)
    }

    fn describir(&self) -> String {
        format!(
            "PCIe: interrupción {}, {} atendidas, {} recepciones de largo imposible",
            self.vectores.nombre(),
            self.interrupciones,
            self.rx_malos
        )
    }
}

impl Drop for Pcie {
    fn drop(&mut self) {
        let _ = self.mascaras(false);
        let _ = self.aparato.bus_maestro(false);
    }
}
