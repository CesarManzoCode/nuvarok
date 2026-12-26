//! Los anillos de descriptores de 16 bytes y sus búferes de 2 KiB.
//!
//! Tres formas de descriptor: la clásica (8254x), la extendida de recepción
//! (PCIe 1.0: 8257x e ICH/PCH) y la avanzada (82575 en adelante). La escritura
//! de vuelta de las dos últimas pone estado, largo y VLAN en el mismo lugar.
//! En envío, las tres dicen «terminado» en el bit 0 del byte 12.

use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::red::{Suma, Trama};
use controlador::pci::dma::{publicar, recoger};
use controlador::pci::{Anillo, Coherente, Dma, Tramos};

pub const DESCRIPTORES: usize = 256;
pub const BUFER: usize = 2048;
const LARGO_DESC: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Formato {
    Clasico,
    Extendido,
    Avanzado,
}

struct Buferes {
    memoria: Tramos,
    bus: Vec<u64>,
}

impl Buferes {
    fn nuevos(dma: &Dma) -> Result<Buferes, Fallo> {
        let memoria = dma.tramos(DESCRIPTORES * BUFER)?;
        let mut bus = Vec::with_capacity(DESCRIPTORES);
        for n in 0..DESCRIPTORES {
            bus.push(memoria.bus_en(n * BUFER).ok_or_else(|| Fallo::protocolo("un búfer DMA quedó sin dirección de bus"))?);
        }
        Ok(Buferes { memoria, bus })
    }
}

/// Lo que dejó una recogida de la cola de recepción.
#[derive(Default)]
pub struct Recogido {
    pub bytes: u64,
    pub errores: u64,
}

pub struct ColaRx {
    desc: Coherente,
    buferes: Buferes,
    formato: Formato,
    /// El próximo descriptor que el chip va a devolver.
    proximo: usize,
    /// Trama a medio juntar, repartida en varios descriptores.
    parcial: Vec<u8>,
    descartar: bool,
}

impl ColaRx {
    pub fn nueva(dma: &Dma, formato: Formato) -> Result<ColaRx, Fallo> {
        let mut c = ColaRx {
            desc: dma.coherente(DESCRIPTORES * LARGO_DESC)?,
            buferes: Buferes::nuevos(dma)?,
            formato,
            proximo: 0,
            parcial: Vec::new(),
            descartar: false,
        };
        c.vaciar();
        Ok(c)
    }

    fn entregar(&mut self, n: usize) {
        let d = n * LARGO_DESC;
        self.desc.escribir(d, self.buferes.bus[n]);
        // Borra la escritura de vuelta anterior antes de devolverlo.
        self.desc.escribir(d + 8, 0u64);
    }

    pub fn vaciar(&mut self) {
        for n in 0..DESCRIPTORES {
            self.entregar(n);
        }
        self.proximo = 0;
        self.parcial.clear();
        self.descartar = false;
        publicar();
    }

    pub fn bus(&self) -> u64 {
        self.desc.bus()
    }

    pub const fn bytes_anillo() -> u32 {
        (DESCRIPTORES * LARGO_DESC) as u32
    }

    /// Recoge hasta `tope` tramas. Devuelve el índice que hay que escribir en
    /// `RDT` (el último devuelto al chip) si devolvió alguno.
    pub fn recoger(&mut self, cola: u16, tope: usize, maximo: usize, tramas: &mut Vec<Trama>, cuenta: &mut Recogido) -> Option<u32> {
        let mut ultimo = None;
        let mut dadas = 0;
        for _ in 0..DESCRIPTORES {
            if dadas >= tope {
                break;
            }
            let n = self.proximo;
            let d = n * LARGO_DESC;
            let (terminado, fin, error, ip_l4, largo, vlan) = match self.formato {
                Formato::Clasico => {
                    let a = self.desc.leer32(d + 8);
                    let b = self.desc.leer32(d + 12);
                    let estado = b as u8;
                    let errores = (b >> 8) as u8;
                    // CE, SE, SEQ, CXE y RXE son de la trama; TCPE e IPE, de sus sumas.
                    let malas = errores & 0x97 != 0;
                    let sumas = estado & 0x04 == 0 && estado & 0x30 != 0 && errores & 0x60 == 0;
                    let vlan = (estado & 0x08 != 0).then_some((b >> 16) as u16);
                    (estado & 1 != 0, estado & 2 != 0, malas, sumas, a as u16, vlan)
                }
                Formato::Extendido | Formato::Avanzado => {
                    let estado = self.desc.leer32(d + 8);
                    let resto = self.desc.leer32(d + 12);
                    // Avanzado: solo RXE (bit 31). Extendido: además CE, SE, SEQ, CXE.
                    let malas = if self.formato == Formato::Avanzado { estado & 0x8000_0000 != 0 } else { estado & 0x9700_0000 != 0 };
                    let sumas = estado & 0x04 == 0 && estado & 0x30 != 0 && estado & 0x6000_0000 == 0;
                    let vlan = (estado & 0x08 != 0).then_some((resto >> 16) as u16);
                    (estado & 1 != 0, estado & 2 != 0, malas, sumas, resto as u16, vlan)
                }
            };
            if !terminado {
                break;
            }
            recoger();
            let largo = usize::from(largo);
            if largo > BUFER || self.parcial.len().saturating_add(largo) > maximo {
                self.descartar = true;
            }
            if !self.descartar {
                let inicio = self.parcial.len();
                self.parcial.resize(inicio + largo, 0);
                self.buferes.memoria.copiar_de(n * BUFER, &mut self.parcial[inicio..]);
            }
            if fin {
                let datos = core::mem::take(&mut self.parcial);
                if self.descartar || error || datos.len() < 14 {
                    cuenta.errores = cuenta.errores.saturating_add(1);
                } else {
                    cuenta.bytes = cuenta.bytes.saturating_add(datos.len() as u64);
                    let suma = if ip_l4 { Suma::Bien } else { Suma::SinComprobar };
                    tramas.push(Trama { datos, suma, vlan, cola });
                    dadas += 1;
                }
                self.descartar = false;
            }
            self.entregar(n);
            ultimo = Some(n as u32);
            self.proximo = (n + 1) % DESCRIPTORES;
        }
        if ultimo.is_some() {
            publicar();
        }
        ultimo
    }

    /// `true` si el chip ya devolvió el próximo.
    pub fn hay(&self) -> bool {
        self.desc.leer32(self.proximo * LARGO_DESC + if self.formato == Formato::Clasico { 12 } else { 8 }) & 1 != 0
    }
}

/// Lo que se le pide al chip para una trama.
#[derive(Clone, Copy, Debug, Default)]
pub struct Encargo {
    /// Etiqueta que pone el chip.
    pub vlan: Option<u16>,
    /// Suma de L4: desde, lugar y si es TCP.
    pub suma: Option<(u16, u16, bool)>,
    /// Segmentar: tamaño, cabeceras (mac, ip, tcp) e IPv6.
    pub segmentar: Option<(u16, u8, u16, u8, bool)>,
}

/// Erratas que obligan a cortar distinto los descriptores de envío.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Trocear {
    /// 8254x: al partir en TCP, los últimos 4 bytes van en su propio
    /// descriptor, y también en el paquete que sigue a uno partido.
    pub centinela: bool,
    /// 8254x en PCI-X: el primer descriptor no pasa de 2015 bytes.
    pub primero_corto: bool,
    /// 82544 en PCI-X: un búfer no termina en los 4 bytes bajos de una
    /// palabra de 8.
    pub fin_de_palabra: bool,
}

impl Trocear {
    /// Los largos de cada descriptor de datos. Cada uno va en su búfer, que
    /// empieza alineado.
    fn largos(self, total: usize, centinela: bool) -> Vec<usize> {
        let mut v = Vec::new();
        let mut queda = total;
        while queda > 0 {
            let tope = if v.is_empty() && self.primero_corto { 2015 } else { BUFER };
            let mut largo = queda.min(tope);
            if self.fin_de_palabra && largo > 4 && (largo - 1) & 4 == 0 {
                largo -= 4;
            }
            if centinela && largo == queda && largo > 8 {
                largo -= 4;
            }
            v.push(largo);
            queda -= largo;
        }
        v
    }
}

pub struct ColaTx {
    desc: Coherente,
    buferes: Buferes,
    indices: Anillo,
    /// Para el primer descriptor de cada trama, el último.
    fin: [u16; DESCRIPTORES],
    /// 82575: el contexto se numera por cola.
    indice_contexto: u32,
    /// El paquete anterior se partió (errata del centinela).
    partido: bool,
}

impl ColaTx {
    pub fn nueva(dma: &Dma, indice_contexto: u32) -> Result<ColaTx, Fallo> {
        Ok(ColaTx {
            desc: dma.coherente(DESCRIPTORES * LARGO_DESC)?,
            buferes: Buferes::nuevos(dma)?,
            indices: Anillo::nuevo(DESCRIPTORES),
            fin: [0; DESCRIPTORES],
            indice_contexto,
            partido: false,
        })
    }

    pub fn vaciar(&mut self) {
        self.indices.vaciar();
        self.desc.poner_cero(0, DESCRIPTORES * LARGO_DESC);
        publicar();
    }

    pub fn bus(&self) -> u64 {
        self.desc.bus()
    }

    pub fn pendientes(&self) -> usize {
        self.indices.en_uso()
    }

    /// Suelta las tramas que el chip ya envió; `true` si soltó alguna.
    pub fn reclamar(&mut self) -> bool {
        let mut alguna = false;
        while let Some(primero) = self.indices.cola() {
            let ultimo = usize::from(self.fin[primero]);
            if self.desc.leer32(ultimo * LARGO_DESC + 12) & 1 == 0 {
                break;
            }
            while let Some(n) = self.indices.soltar() {
                alguna = true;
                if n == ultimo {
                    break;
                }
            }
        }
        alguna
    }

    fn escribir(&self, n: usize, a: u64, c: u32, d: u32) {
        let base = n * LARGO_DESC;
        self.desc.escribir(base, a);
        self.desc.escribir(base + 8, c);
        self.desc.escribir(base + 12, d);
    }

    /// Escribe en `punta` un descriptor de 512 bytes del propio anillo (para
    /// vaciar el I219) y devuelve el `TDT` siguiente.
    pub fn falso(&self, punta: u32) -> u32 {
        let n = punta as usize % DESCRIPTORES;
        // Descriptor clásico con IFCS.
        self.escribir(n, self.desc.bus(), 512 | (0x02 << 24), 0);
        publicar();
        ((n + 1) % DESCRIPTORES) as u32
    }

    /// Pone la trama en el anillo. Devuelve el valor para `TDT`, o `None` si no
    /// cabe. `datos` va sin vacío y de menos de 128 KiB.
    pub fn poner(&mut self, avanzado: bool, datos: &[u8], e: &Encargo, trocear: Trocear) -> Option<u32> {
        // La suma del descriptor clásico solo sirve con una trama de un descriptor
        // y posiciones de un byte; si no, va con contexto.
        let centinela = trocear.centinela && (e.segmentar.is_some() || self.partido);
        let largos = trocear.largos(datos.len(), centinela);
        let con_contexto = e.segmentar.is_some()
            || (avanzado && (e.suma.is_some() || e.vlan.is_some()))
            || (!avanzado && e.suma.is_some_and(|(d, l, _)| d > 255 || l > 255 || largos.len() > 1));
        let trozos = largos.len();
        let hacen_falta = trozos + usize::from(con_contexto);
        if trozos == 0 || hacen_falta > self.indices.libres() {
            return None;
        }
        let primero = self.indices.cabeza();
        if con_contexto {
            let n = self.indices.tomar()?;
            self.contexto(n, avanzado, e, datos.len() as u32);
        }
        let mut ultimo = primero;
        let mut inicio = 0;
        for (i, &cuanto) in largos.iter().enumerate() {
            let trozo = &datos[inicio..inicio + cuanto];
            inicio += cuanto;
            let n = self.indices.tomar()?;
            ultimo = n;
            let fin = i + 1 == trozos;
            self.buferes.memoria.copiar_a(n * BUFER, trozo);
            let largo = trozo.len() as u32;
            let (c, d) = if avanzado {
                // DTYP de datos avanzado, DEXT, IFCS; EOP y RS en el último.
                let mut c = largo | 0x0030_0000 | 0x2000_0000 | 0x0200_0000;
                if fin {
                    c |= 0x0100_0000 | 0x0800_0000;
                }
                if e.vlan.is_some() {
                    c |= 0x4000_0000;
                }
                let mut total = datos.len() as u32;
                let mut popts = 0;
                if let Some((_, mac, ip, tcp, ipv6)) = e.segmentar {
                    c |= 0x8000_0000;
                    total = total.saturating_sub(u32::from(mac) + u32::from(ip) + u32::from(tcp));
                    popts = 0x200 | if ipv6 { 0 } else { 0x100 };
                } else if e.suma.is_some() {
                    popts = 0x200;
                }
                (c, (total << 14) | popts | (self.indice_contexto << 4))
            } else if con_contexto {
                // Descriptor de datos TCP/IP: DTYP 1, DEXT, IFCS.
                let mut c = largo | 0x0010_0000 | 0x2000_0000 | 0x0200_0000;
                if e.segmentar.is_some() {
                    c |= 0x0400_0000;
                }
                if fin {
                    c |= 0x0100_0000 | 0x0800_0000;
                }
                let mut popts = 0x2u32;
                if e.segmentar.is_some_and(|s| !s.4) {
                    popts |= 0x1;
                }
                let mut d = popts << 8;
                if let Some(v) = e.vlan {
                    c |= 0x4000_0000;
                    d |= u32::from(v) << 16;
                }
                (c, d)
            } else {
                let mut cmd = 0x02u32;
                let mut cso = 0;
                let mut css = 0;
                if let Some((desde, lugar, _)) = e.suma {
                    cmd |= 0x04;
                    cso = u32::from(lugar) & 0xff;
                    css = u32::from(desde) & 0xff;
                }
                if fin {
                    cmd |= 0x01 | 0x08;
                }
                let mut d = css << 8;
                if let Some(v) = e.vlan {
                    cmd |= 0x40;
                    d |= u32::from(v) << 16;
                }
                (largo | (cso << 16) | (cmd << 24), d)
            };
            self.escribir(n, self.buferes.bus[n], c, d);
        }
        self.fin[primero] = ultimo as u16;
        self.partido = e.segmentar.is_some();
        publicar();
        Some(self.indices.cabeza() as u32)
    }

    fn contexto(&self, n: usize, avanzado: bool, e: &Encargo, total: u32) {
        if avanzado {
            let (mac, ip, l4, mss, tcp) = match (e.segmentar, e.suma) {
                (Some((mss, mac, ip, l4, _)), _) => (u32::from(mac), u32::from(ip), u32::from(l4), u32::from(mss), true),
                (None, Some((desde, _, tcp))) => (14, u32::from(desde).saturating_sub(14), 0, 0, tcp),
                (None, None) => (14, 0, 0, 0, false),
            };
            let vlan = u32::from(e.vlan.unwrap_or(0));
            let ipv4 = match e.segmentar {
                Some(s) => !s.4,
                // Sin partir, IPv4 o IPv6 solo cambia la suma de la cabecera, que no se pide.
                None => false,
            };
            let lens = (ip & 0x1ff) | ((mac & 0x7f) << 9) | (vlan << 16);
            let tipo = 0x0020_0000 | 0x2000_0000 | if ipv4 { 0x400 } else { 0 } | if tcp && (e.suma.is_some() || e.segmentar.is_some()) { 0x800 } else { 0 };
            let mss = ((l4 & 0xff) << 8) | (mss << 16) | (self.indice_contexto << 4);
            self.escribir(n, u64::from(lens), tipo, mss);
            return;
        }
        match e.segmentar {
            Some((mss, mac, ip, l4, ipv6)) => {
                let mac = u64::from(mac);
                let desde = mac + u64::from(ip);
                let ip_suma = if ipv6 { 0 } else { mac | ((mac + 10) << 8) | ((desde - 1) << 16) };
                let l4_suma = desde | ((desde + 16) << 8);
                let cabeceras = desde + u64::from(l4);
                // PAYLEN: los datos de TCP, sin las cabeceras.
                let carga = total.saturating_sub(cabeceras as u32) & 0x000f_ffff;
                let cmd = 0x2000_0000u32 | 0x0400_0000 | 0x0100_0000 | if ipv6 { 0 } else { 0x0200_0000 };
                let base = n * LARGO_DESC;
                self.desc.escribir(base, ip_suma | (l4_suma << 32));
                self.desc.escribir(base + 8, cmd | carga);
                self.desc.escribir(base + 12, ((cabeceras as u32) << 8) | (u32::from(mss) << 16));
            }
            None => {
                if let Some((desde, lugar, tcp)) = e.suma {
                    let l4 = u64::from(desde & 0xff) | (u64::from(lugar & 0xff) << 8);
                    let cmd = 0x2000_0000u32 | if tcp { 0x0100_0000 } else { 0 };
                    self.escribir(n, l4 << 32, cmd, 0);
                }
            }
        }
    }
}
