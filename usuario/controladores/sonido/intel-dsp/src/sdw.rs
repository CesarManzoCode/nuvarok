//! El SoundWire de Intel: el pegamento (SHIM, reloj y energía de cada enlace,
//! reparto de PDI e identificadores ALH) alrededor de los maestros Cadence. En
//! cAVS y ACE 1 todo está en la ventana del DSP; en ACE 2 los enlaces cuelgan
//! de la capacidad multienlace de HD Audio, en el BAR 0.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::pci::Registros;
use controlador::Fallo;
use nv::Aparato;
use nv::tiempo::{Duracion, Instante};
use soundwire::Registros32;
use soundwire::bus::{Bus, Periferico};
use soundwire::cadence::Cadence;

use crate::plataforma::{Gen, Plataforma};
use crate::puerta::Ventana;

const ENLACES_MAXIMOS: usize = 5;
/// PDI de PCM: los dos primeros son de datos sin formato.
const PRIMER_PDI: u8 = 2;
const PDI_MAXIMOS: u8 = 16;

// cAVS y ACE 1.
const SHIM_CAVS: usize = 0x2c000;
const SHIM_ACE1: usize = 0x38000;
const ALH_CAVS: usize = 0x2c800;
const ALH_ACE1: usize = 0x24000;
const ENLACE_BASE: usize = 0x30000;
const ENLACE_PASO: usize = 0x10000;
const LCAP: usize = 0x00;
const LCTL: usize = 0x04;
const SYNC: usize = 0x0c;
const SYNC_CPU: u32 = 1 << 15;
const POR_ENLACE: usize = 0x60;
const PCMSCHM: usize = 0x22;
const IOCTL: usize = 0x6c;
const CTMCTL: usize = 0x6e;

// ACE 2: capacidad multienlace.
const ML_CUENTA: usize = 0x04;
const ML_BASE: usize = 0x40;
const ML_PASO: usize = 0x40;
const ML_LCAP: usize = 0x00;
const ML_LCTL: usize = 0x04;
const ML_LSYNC: usize = 0x1c;
const ML_LEPTR: usize = 0x20;
const LCAP_ALT: u32 = 1 << 28;
const LEPTR_SDW: u32 = 0x00;
const LCTL_INTEN: u32 = 1 << 5;
const LSYNC_PERIODO: u32 = 0xf_ffff;
const LSYNC_SYNCPU: u32 = 1 << 20;
const PASO_ACE2: usize = 0x8000;
const SHIM2: usize = 0x30000;
const IP2: usize = 0x30100;
const VS2: usize = 0x36000;
const PCMSCHM2: usize = 0x16;
const LVSCTL: usize = 0x04;
const VS_IOCTL: usize = 0x0c;
const VS_ACTMCTL: usize = 0x0e;

// `IOCTL` (el mismo en las dos).
const MIF: u16 = 1 << 0;
const COE: u16 = 1 << 2;
const DO: u16 = 1 << 3;
const DOE: u16 = 1 << 4;
const BKE: u16 = 1 << 5;
const WPDD: u16 = 1 << 6;

enum Tipo {
    Cavs { shim: usize, alh: usize },
    Ace2 { bar0: Ventana, ml: usize },
}

pub struct Enlace {
    pub numero: u8,
    pub bus: Bus,
    pub perifericos: Vec<Periferico>,
    pdi_usados: u32,
}

pub struct Sdw {
    dsp: Ventana,
    tipo: Tipo,
    reloj_hz: u32,
    pub enlaces: Vec<Enlace>,
    pub notas: Vec<String>,
}

fn esperar(que: &str, mut condicion: impl FnMut() -> bool) -> Result<(), Fallo> {
    let fin = Instante::ahora().mas(Duracion::desde_ms(20));
    while !condicion() {
        if fin.vencido() {
            return Err(Fallo::plazo(que));
        }
        nv::hilo::dormir(Duracion::desde_us(10));
    }
    Ok(())
}

fn pausa() {
    nv::hilo::dormir(Duracion::desde_us(10));
}

/// Entrega el control de las patas al maestro (salida del modo de espera).
fn al_maestro(v: &Ventana, ioctl: usize) {
    let mut x = v.leer16(ioctl);
    for (quitar, poner) in [(DOE, 0), (DO, 0), (0, MIF), (BKE | COE, 0)] {
        x = x & !quitar | poner;
        v.escribir16(ioctl, x);
        pausa();
    }
}

impl Sdw {
    /// `bar0` y `ml` solo hacen falta en ACE 2: el aparato PCI y el
    /// desplazamiento de su capacidad multienlace.
    pub fn nuevo(dsp: Ventana, plat: &Plataforma, aparato: &Aparato, ml: Option<usize>) -> Result<Sdw, Fallo> {
        let tipo = match plat.gen_ {
            Gen::Ace2 => {
                let bar0 = Ventana(Arc::new(Registros::bar(aparato, 0, VS2 + PASO_ACE2 * ENLACES_MAXIMOS)?));
                let ml = ml.ok_or_else(|| Fallo::no_soportado("el controlador no tiene capacidad multienlace"))?;
                Tipo::Ace2 { bar0, ml }
            }
            Gen::Ace1 => Tipo::Cavs { shim: SHIM_ACE1, alh: ALH_ACE1 },
            Gen::Cavs => Tipo::Cavs { shim: SHIM_CAVS, alh: ALH_CAVS },
            _ => return Err(Fallo::no_soportado("SoundWire en esta generación")),
        };
        // Cannon, Coffee y Comet Lake llevan el cristal de 24 MHz.
        let reloj_hz = if matches!(plat.nombre, "cnl" | "cfl" | "cml") { 24_000_000 } else { 38_400_000 };
        Ok(Sdw { dsp, tipo, reloj_hz, enlaces: Vec::new(), notas: Vec::new() })
    }

    /// El enlace de la capacidad multienlace que es de SoundWire.
    fn ml_sdw(bar0: &Ventana, ml: usize) -> Option<usize> {
        let cuantos = (bar0.leer(ml + ML_CUENTA) & 0xff) as usize + 1;
        (0..cuantos.min(16))
            .map(|i| ml + ML_BASE + ML_PASO * i)
            .find(|&e| bar0.leer(e + ML_LCAP) & LCAP_ALT != 0 && bar0.leer(e + ML_LEPTR) >> 24 == LEPTR_SDW)
    }

    fn cuantos_enlaces(&self) -> usize {
        let n = match &self.tipo {
            Tipo::Cavs { shim, .. } => (self.dsp.leer(shim + LCAP) & 0x7) as usize,
            Tipo::Ace2 { bar0, ml } => {
                Sdw::ml_sdw(bar0, *ml).map_or(0, |e| ((bar0.leer(e + ML_LCAP) >> 20) & 0x7) as usize + 1)
            }
        };
        n.min(ENLACES_MAXIMOS)
    }

    fn encender_enlace(&self, n: usize, primero: bool) -> Result<(), Fallo> {
        let periodo = self.reloj_hz / 1000 / 4 - 1;
        match &self.tipo {
            Tipo::Cavs { shim, .. } => {
                let (v, s) = (&self.dsp, *shim);
                if primero {
                    v.cambiar(s + SYNC, 0x7fff, periodo | SYNC_CPU);
                }
                v.cambiar(s + LCTL, 0, 1 << n);
                esperar("la energía del enlace SoundWire", || v.leer(s + LCTL) & (1 << (8 + n)) != 0)?;
                if primero {
                    esperar("la sincronía del enlace SoundWire", || v.leer(s + SYNC) & SYNC_CPU == 0)?;
                    // El reloj de partida es el del cristal.
                    if v.leer(s + LCAP) & (1 << 8) != 0 {
                        v.cambiar(s + LCTL, 0x7 << 27, 0);
                    }
                }
                let ioctl = s + IOCTL + POR_ENLACE * n;
                let mut x = 0;
                for bit in [BKE, WPDD, DO, DOE] {
                    x |= bit;
                    v.escribir16(ioctl, x);
                    pausa();
                }
                al_maestro(v, ioctl);
                // DOAIS = 1, DACTQE y DODS.
                v.cambiar16(s + CTMCTL + POR_ENLACE * n, 0x18, (1 << 3) | 0x3);
            }
            Tipo::Ace2 { bar0, ml } => {
                let e = Sdw::ml_sdw(bar0, *ml).ok_or_else(|| Fallo::no_soportado("no hay enlaces SoundWire"))?;
                bar0.cambiar(e + ML_LCTL, 0, 1 << (16 + n));
                esperar("la energía del enlace SoundWire", || bar0.leer(e + ML_LCTL) & (1 << (23 + n)) != 0)?;
                let vs = VS2 + PASO_ACE2 * n;
                bar0.cambiar(vs + LVSCTL, 0x7 << 27, 0);
                if primero {
                    bar0.cambiar(e + ML_LSYNC, LSYNC_PERIODO, periodo | LSYNC_SYNCPU);
                    esperar("la sincronía del enlace SoundWire", || bar0.leer(e + ML_LSYNC) & LSYNC_SYNCPU == 0)?;
                    bar0.cambiar(e + ML_LCTL, 0, LCTL_INTEN);
                }
                al_maestro(bar0, vs + VS_IOCTL);
                // DOAISE, DOAIS = 3, DODS y DACTQE.
                bar0.cambiar16(vs + VS_ACTMCTL, 0x003e, (1 << 5) | (3 << 3) | (1 << 1) | 1);
            }
        }
        Ok(())
    }

    fn apagar_enlace(&self, n: usize) {
        match &self.tipo {
            Tipo::Cavs { shim, .. } => {
                let (v, ioctl) = (&self.dsp, shim + IOCTL + POR_ENLACE * n);
                let mut x = v.leer16(ioctl) | BKE | COE;
                v.escribir16(ioctl, x);
                pausa();
                x &= !MIF;
                v.escribir16(ioctl, x);
                v.cambiar(shim + LCTL, 1 << n, 0);
            }
            Tipo::Ace2 { bar0, ml } => {
                if let Some(e) = Sdw::ml_sdw(bar0, *ml) {
                    bar0.cambiar(e + ML_LCTL, 1 << (16 + n), 0);
                }
            }
        }
    }

    fn maestro(&self, n: usize) -> Result<Cadence, Fallo> {
        // Cada enlace es de 38,4 o 24 MHz; el maestro trabaja a la mitad.
        let mclk = self.reloj_hz / 2;
        match &self.tipo {
            Tipo::Cavs { .. } => {
                let regs: Arc<dyn Registros32> = Arc::new(Tramo { ventana: self.dsp.clone(), base: ENLACE_BASE + ENLACE_PASO * n });
                Cadence::nuevo(regs, 0, mclk, false)
            }
            Tipo::Ace2 { bar0, .. } => {
                let regs: Arc<dyn Registros32> = Arc::new(Tramo { ventana: bar0.clone(), base: IP2 + PASO_ACE2 * n });
                Cadence::nuevo(regs, soundwire::cadence::DESPLAZAMIENTO_IP_ACE, mclk, false)
            }
        }
    }

    /// Enciende los enlaces y enumera lo que haya en cada uno; los vacíos se
    /// vuelven a apagar.
    pub fn enumerar(&mut self) {
        let cuantos = self.cuantos_enlaces();
        for n in 0..cuantos {
            let primero = self.enlaces.is_empty();
            let resultado = self.encender_enlace(n, primero).and_then(|()| {
                let bus = Bus::nuevo(Box::new(self.maestro(n)?));
                let perifericos = bus.iniciar()?;
                Ok((bus, perifericos))
            });
            match resultado {
                Ok((bus, perifericos)) if !perifericos.is_empty() => {
                    self.enlaces.push(Enlace { numero: n as u8, bus, perifericos, pdi_usados: 0 });
                }
                Ok(_) => self.apagar_enlace(n),
                Err(f) => {
                    self.notas.push(format!("SoundWire, enlace {n}: {f}"));
                    self.apagar_enlace(n);
                }
            }
        }
    }

    pub fn enlace(&mut self, numero: u8) -> Option<&mut Enlace> {
        self.enlaces.iter_mut().find(|e| e.numero == numero)
    }

    /// Toma un PDI libre del enlace para un flujo de `canales` canales y lo
    /// une a su identificador ALH. Devuelve (PDI, ALH).
    pub fn tomar_pdi(&mut self, numero: u8, entrada: bool, canales: u32) -> Result<(u8, u32), Fallo> {
        let enlace = self.enlaces.iter_mut().find(|e| e.numero == numero).ok_or_else(|| Fallo::ausente("el enlace SoundWire"))?;
        let pdi = (PRIMER_PDI..PDI_MAXIMOS)
            .find(|p| enlace.pdi_usados & (1 << p) == 0)
            .ok_or_else(|| Fallo::no_soportado("más flujos a la vez en este enlace SoundWire"))?;
        enlace.pdi_usados |= 1 << pdi;
        let alh = u32::from(numero) * 16 + u32::from(pdi) + 5;
        // Canales 0 a n-1 del flujo `alh`; el bit 15 marca la captura.
        let mapa = ((canales.clamp(1, 16) as u16 - 1) << 4) | ((alh as u16 & 0x3f) << 8) | (u16::from(entrada) << 15);
        match &self.tipo {
            Tipo::Cavs { shim, alh: base } => {
                self.dsp.escribir16(shim + PCMSCHM + POR_ENLACE * usize::from(numero) + 2 * usize::from(pdi), mapa);
                // Petición de DMA 3 y cuántos canales.
                self.dsp.cambiar(base + 4 * alh as usize, 0x000f_00ff, 0x3 | ((canales.clamp(1, 16) - 1) << 16));
            }
            Tipo::Ace2 { bar0, .. } => {
                bar0.escribir16(SHIM2 + PASO_ACE2 * usize::from(numero) + PCMSCHM2 + 4 * usize::from(pdi), mapa);
            }
        }
        Ok((pdi, alh))
    }

    pub fn soltar_pdi(&mut self, numero: u8, pdi: u8) {
        if let Some(e) = self.enlace(numero) {
            e.pdi_usados &= !1u32.checked_shl(u32::from(pdi)).unwrap_or(0);
        }
    }

    pub fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        for i in 0..self.enlaces.len() {
            if let Err(f) = self.enlaces[i].bus.suspender() {
                notas.push(format!("SoundWire, enlace {}: {f}", self.enlaces[i].numero));
            }
            self.apagar_enlace(usize::from(self.enlaces[i].numero));
        }
        notas
    }

    pub fn reanudar(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        for i in 0..self.enlaces.len() {
            let n = usize::from(self.enlaces[i].numero);
            let r = self.encender_enlace(n, i == 0).and_then(|()| self.enlaces[i].bus.reanudar());
            if let Err(f) = r {
                notas.push(format!("SoundWire, enlace {n}: {f}"));
            }
        }
        notas
    }

    pub fn describir(&self) -> String {
        self.enlaces.iter().map(|e| format!("enlace SoundWire {}: {}\n", e.numero, e.bus.describir())).collect()
    }
}

/// Un tramo de una ventana, como lo quiere el maestro.
struct Tramo {
    ventana: Ventana,
    base: usize,
}

impl Registros32 for Tramo {
    fn leer32(&self, desplazamiento: u32) -> u32 {
        self.ventana.leer(self.base + desplazamiento as usize)
    }

    fn escribir32(&self, desplazamiento: u32, valor: u32) {
        self.ventana.escribir(self.base + desplazamiento as usize, valor);
    }
}
