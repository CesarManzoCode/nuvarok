//! Los anillos de vmxnet3: descriptores con un bit de generación, que dice de
//! quién es cada uno y cambia en cada vuelta.

use alloc::vec;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::pci::dma::{publicar, recoger};
use controlador::pci::{Coherente, Dma};

pub const DESCRIPTOR: usize = 16;
pub const TX: usize = 256;
pub const RANURA: usize = 4096;
/// Descriptores de cada anillo de recepción: cabezas y cuerpos.
pub const RX: usize = 256;
pub const CABEZA: usize = 2048;
pub const CUERPO: usize = 4096;
const GEN_INICIAL: u32 = 1;

const TX_GEN: u32 = 1 << 14;
const TX_FIN: u32 = 1 << 12;
const TX_PIDE_AVISO: u32 = 1 << 13;
const TX_CON_VLAN: u32 = 1 << 15;
/// `offload_mode`.
pub const OM_SUMA: u32 = 2;
pub const OM_TSO: u32 = 3;
const RX_CUERPO: u32 = 1 << 14;
const RX_GEN: u32 = 1 << 31;
const COMP_GEN: u32 = 1 << 31;

/// Lo que se pide al aparato para una trama.
#[derive(Clone, Copy, Default)]
pub struct Ayudas {
    pub modo: u32,
    /// Con suma, dónde empieza; con TSO, el largo de todas las cabeceras.
    pub cabeceras: u32,
    /// Con suma, dónde se escribe; con TSO, el tamaño de segmento.
    pub posicion: u32,
    pub vlan: Option<u16>,
}

pub struct Envios {
    pub descriptores: Coherente,
    pub completados: Coherente,
    ranuras: Coherente,
    productor: usize,
    fase: u32,
    consumidor: usize,
    siguiente_completado: usize,
    gen_completado: u32,
    libres: usize,
}

impl Envios {
    pub fn nuevos(dma: &Dma) -> Result<Envios, Fallo> {
        Ok(Envios {
            descriptores: dma.coherente(TX * DESCRIPTOR)?,
            completados: dma.coherente(TX * DESCRIPTOR)?,
            ranuras: dma.coherente(TX * RANURA)?,
            productor: 0,
            fase: GEN_INICIAL,
            consumidor: 0,
            siguiente_completado: 0,
            gen_completado: GEN_INICIAL,
            libres: TX,
        })
    }

    /// Deja los anillos como recién armados (el aparato está detenido).
    pub fn reiniciar(&mut self) {
        self.descriptores.poner_cero(0, TX * DESCRIPTOR);
        self.completados.poner_cero(0, TX * DESCRIPTOR);
        self.productor = 0;
        self.fase = GEN_INICIAL;
        self.consumidor = 0;
        self.siguiente_completado = 0;
        self.gen_completado = GEN_INICIAL;
        self.libres = TX;
    }

    pub fn en_vuelo(&self) -> usize {
        TX - self.libres
    }

    pub fn recoger(&mut self) {
        for _ in 0..TX {
            let en = self.siguiente_completado * DESCRIPTOR;
            // SEGURIDAD: dentro del anillo y alineado.
            let ultima = unsafe { self.completados.leer::<u32>(en + 12) };
            if ultima >> 31 != self.gen_completado {
                return;
            }
            recoger();
            // SEGURIDAD: igual.
            let fin = (unsafe { self.completados.leer::<u32>(en) } & 0xFFF) as usize;
            if fin < TX {
                let sueltos = (fin + TX - self.consumidor) % TX + 1;
                self.libres = (self.libres + sueltos).min(TX);
                self.consumidor = (fin + 1) % TX;
            }
            self.siguiente_completado = (self.siguiente_completado + 1) % TX;
            if self.siguiente_completado == 0 {
                self.gen_completado ^= 1;
            }
        }
    }

    /// Copia la trama a ranuras y la deja al aparato. Devuelve el índice que va
    /// en el timbre, o `None` si no hay lugar.
    pub fn poner(&mut self, datos: &[u8], ayudas: Ayudas) -> Option<u32> {
        let n = datos.len().div_ceil(RANURA);
        if n == 0 || n > self.libres {
            return None;
        }
        let primero = self.productor;
        let gen_primero = self.fase;
        for (i, parte) in datos.chunks(RANURA).enumerate() {
            let pos = self.productor;
            self.ranuras.copiar_a(pos * RANURA, parte);
            let en = pos * DESCRIPTOR;
            // El primero queda con la generación contraria hasta el final.
            let fase = if i == 0 { self.fase ^ 1 } else { self.fase };
            let mut palabra2 = (parte.len() as u32 & 0x3FFF) | if fase == 1 { TX_GEN } else { 0 };
            let mut palabra3 = if i + 1 == n { TX_FIN | TX_PIDE_AVISO } else { 0 };
            if i == 0 {
                palabra2 |= (ayudas.posicion & 0x3FFF) << 18;
                palabra3 |= (ayudas.cabeceras & 0x3FF) | (ayudas.modo & 3) << 10;
                if let Some(v) = ayudas.vlan {
                    palabra3 |= TX_CON_VLAN | u32::from(v) << 16;
                }
            }
            self.descriptores.escribir(en, self.ranuras.bus_en(pos * RANURA));
            self.descriptores.escribir(en + 12, palabra3);
            self.descriptores.escribir(en + 8, palabra2);
            self.productor += 1;
            if self.productor == TX {
                self.productor = 0;
                self.fase ^= 1;
            }
        }
        self.libres -= n;
        publicar();
        let en = primero * DESCRIPTOR + 8;
        // SEGURIDAD: dentro del anillo y alineado.
        let palabra2 = unsafe { self.descriptores.leer::<u32>(en) };
        let entregada = if gen_primero == 1 { palabra2 | TX_GEN } else { palabra2 & !TX_GEN };
        self.descriptores.escribir(en, entregada);
        Some(self.productor as u32)
    }
}

/// Un anillo de órdenes de recepción con sus búferes (uno por descriptor).
pub struct Ordenes {
    pub descriptores: Coherente,
    bufer: Coherente,
    tam: usize,
    cuerpo: bool,
    pub llenar: usize,
    fase: u32,
}

impl Ordenes {
    fn nuevas(dma: &Dma, tam: usize, cuerpo: bool) -> Result<Ordenes, Fallo> {
        Ok(Ordenes {
            descriptores: dma.coherente(RX * DESCRIPTOR)?,
            bufer: dma.coherente(RX * tam)?,
            tam,
            cuerpo,
            llenar: 0,
            fase: GEN_INICIAL,
        })
    }

    fn armar(&mut self) {
        let i = self.llenar;
        let en = i * DESCRIPTOR;
        self.descriptores.escribir(en, self.bufer.bus_en(i * self.tam));
        let palabra = (self.tam as u32 & 0x3FFF) | if self.cuerpo { RX_CUERPO } else { 0 } | if self.fase == 1 { RX_GEN } else { 0 };
        publicar();
        self.descriptores.escribir(en + 8, palabra);
        self.llenar += 1;
        if self.llenar == RX {
            self.llenar = 0;
            self.fase ^= 1;
        }
    }

    fn reiniciar(&mut self) {
        self.descriptores.poner_cero(0, RX * DESCRIPTOR);
        self.llenar = 0;
        self.fase = GEN_INICIAL;
        for _ in 0..RX {
            self.armar();
        }
    }

    /// Vuelve a dar al aparato los descriptores hasta `indice` inclusive.
    fn reponer_hasta(&mut self, indice: usize) {
        let cuantos = (indice + RX - self.llenar) % RX + 1;
        for _ in 0..cuantos {
            self.armar();
        }
    }
}

/// Lo que dijo el aparato de un búfer recibido.
pub struct Completado {
    pub anillo: usize,
    pub primero: bool,
    pub ultimo: bool,
    pub error: bool,
    pub datos: Vec<u8>,
    pub vlan: Option<u16>,
    pub suma_bien: bool,
}

pub struct Recepcion {
    pub ordenes: [Ordenes; 2],
    pub completados: Coherente,
    siguiente: usize,
    fase: u32,
}

impl Recepcion {
    pub fn nueva(dma: &Dma) -> Result<Recepcion, Fallo> {
        Ok(Recepcion {
            ordenes: [Ordenes::nuevas(dma, CABEZA, false)?, Ordenes::nuevas(dma, CUERPO, true)?],
            completados: dma.coherente(2 * RX * DESCRIPTOR)?,
            siguiente: 0,
            fase: GEN_INICIAL,
        })
    }

    pub fn reiniciar(&mut self) {
        self.completados.poner_cero(0, 2 * RX * DESCRIPTOR);
        self.siguiente = 0;
        self.fase = GEN_INICIAL;
        self.ordenes.iter_mut().for_each(Ordenes::reiniciar);
    }

    /// El siguiente búfer terminado: copia sus datos y lo devuelve al aparato.
    pub fn siguiente(&mut self) -> Option<Completado> {
        let en = self.siguiente * DESCRIPTOR;
        // SEGURIDAD: dentro del anillo y alineado.
        let w3 = unsafe { self.completados.leer::<u32>(en + 12) };
        if (w3 & COMP_GEN != 0) != (self.fase == 1) {
            return None;
        }
        recoger();
        // SEGURIDAD: igual.
        let (w0, w2) = unsafe { (self.completados.leer::<u32>(en), self.completados.leer::<u32>(en + 8)) };
        self.siguiente = (self.siguiente + 1) % (2 * RX);
        if self.siguiente == 0 {
            self.fase ^= 1;
        }
        let indice = (w0 & 0xFFF) as usize;
        // Con una cola, los anillos de cabezas son la cola 0 y los de cuerpos la 1.
        let anillo = usize::from((w0 >> 16) & 0x3FF != 0);
        let ordenes = &mut self.ordenes[anillo];
        let largo = (w2 & 0x3FFF) as usize;
        let mut datos = Vec::new();
        if indice < RX {
            datos = vec![0u8; largo.min(ordenes.tam)];
            ordenes.bufer.copiar_de(indice * ordenes.tam, &mut datos);
            ordenes.reponer_hasta(indice);
        }
        let (sin_sumas, fragmento) = (w0 & 1 << 30 != 0, w3 & 1 << 22 != 0);
        let tcp_o_udp = w3 & (1 << 17 | 1 << 18) != 0;
        let ipv4_bien = w3 & 1 << 21 == 0 || w3 & 1 << 19 != 0;
        Some(Completado {
            anillo,
            primero: w0 & 1 << 15 != 0,
            ultimo: w0 & 1 << 14 != 0,
            error: w2 & 1 << 14 != 0 || indice >= RX,
            datos,
            vlan: (w2 & 1 << 15 != 0).then_some((w2 >> 16) as u16),
            suma_bien: !sin_sumas && !fragmento && tcp_o_udp && w3 & 1 << 16 != 0 && ipv4_bien,
        })
    }
}
