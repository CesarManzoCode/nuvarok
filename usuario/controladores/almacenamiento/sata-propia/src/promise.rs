//! Promise SATA150/300 y FastTrak TX (2037x, 2057x, 20319, 40518) y el PATA
//! 20619: registros ATA en memoria y, para el DMA, un paquete que el chip lee.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca::Aparato;
use controlador::espera;
use controlador::familias::almacenamiento::{ClaseFallo, FalloOrden, RegistrosAta, Sentido};
use controlador::pci::dma::{self, Coherente};
use controlador::pci::{Capacidades, Dma, Registros};
use controlador::{Con, Fallo};
use disco_ata::sata::{self, Scr};
use disco_ata::sff::{Canal, Sff};
use disco_ata::{Chip, Clase, Final, MAX_TRANSFERENCIA, Protocolo, Tarea, estado, fallo_ata};

mod hreg {
    pub const FIN_SECUENCIAS: usize = 0x40;
    pub const FLASH: usize = 0x44;
    pub const ENCHUFE_II: usize = 0x60;
    pub const ENCHUFE_I: usize = 0x6c;
    pub const TBG: usize = 0x41c;
    pub const SLEW: usize = 0x470;
}

mod areg {
    pub const ALTERNO: usize = 0x38;
    pub const ENVIAR: usize = 0x40;
    pub const GLOBAL: usize = 0x48;
    pub const CONTROL: usize = 0x60;
}

const DMA_ENCENDIDO: u32 = 1 << 7;
const SIN_AVISOS: u32 = 1 << 10;
const REINICIAR_DMA: u32 = 1 << 11;

/// Errores de GLOBAL comunes a las dos generaciones.
const ERRORES: u32 = 0x100 | 0x200 | 0x400 | 1 << 19 | 1 << 20 | 1 << 21 | 1 << 22;
/// Los propios de la primera y de la segunda.
const ERRORES_I: u32 = 1 << 23;
const ERRORES_II: u32 = 0x1000 | 0x2000 | 0x4000;

const PAQUETE_LEE: u32 = 1 << 2;
const PAQUETE_SIN_DATOS: u32 = 1 << 3;
/// La última entrada del PRD.
const PRD_FIN: u32 = 1 << 31;
/// El chip falla si la última entrada pasa de esto.
const COLA_PRD: usize = 41 * 4;

const LARGO_BAR: usize = 0x800;

struct CanalPr {
    r: Registros,
    base: usize,
}

impl Canal for CanalPr {
    fn leer(&self, registro: u8) -> u8 {
        self.r.leer8(self.base + 4 * usize::from(registro & 7))
    }
    fn escribir(&self, registro: u8, valor: u8) {
        self.r.escribir8(self.base + 4 * usize::from(registro & 7), valor);
    }
    fn leer_dato(&self) -> u16 {
        self.r.leer16(self.base)
    }
    fn escribir_dato(&self, valor: u16) {
        self.r.escribir16(self.base, valor);
    }
    fn estado_alterno(&self) -> u8 {
        self.r.leer8(self.base + areg::ALTERNO)
    }
    fn control(&self, valor: u8) {
        self.r.escribir8(self.base + areg::ALTERNO, valor);
    }
    // El DMA no es el de bus maestro: lo lleva el paquete.
    fn hay_dma(&self) -> bool {
        false
    }
    fn dma_preparar(&self, _tabla: u32, _al_leer: bool) {}
    fn dma_arrancar(&self, _al_leer: bool) {}
    fn dma_parar(&self) {}
    fn dma_estado(&self) -> u8 {
        0
    }
}

struct ScrPr<'a>(&'a Registros, usize);

impl Scr for ScrPr<'_> {
    fn estado(&self) -> u32 {
        self.0.leer32(self.1)
    }
    fn control(&self, valor: u32) {
        self.0.escribir32(self.1 + 8, valor);
    }
    fn borrar_errores(&self) {
        self.0.escribir32(self.1 + 4, 0xffff_ffff);
    }
}

struct PuertoPr {
    sff: Sff<CanalPr>,
    /// El número de puerto del chip, que da la secuencia del paquete.
    numero: usize,
    /// Dónde están sus SCR; los PATA no tienen.
    scr: Option<usize>,
    esclavo: bool,
    habia: bool,
}

pub struct Promise {
    aparato: Aparato,
    r: Registros,
    puertos: Vec<PuertoPr>,
    paquete: Coherente,
    prd: Coherente,
    datos: Coherente,
    segunda: bool,
    id: u16,
}

impl Promise {
    pub fn nuevo(aparato: Aparato, id: u16) -> Result<Promise, Fallo> {
        let segunda = matches!(id, 0x3570 | 0x3571 | 0x3574 | 0x3577 | 0x3d73 | 0x3d75 | 0x3515 | 0x3519 | 0x3d17 | 0x3d18);
        let cuatro = matches!(id, 0x3318 | 0x3319 | 0x3515 | 0x3519 | 0x3d17 | 0x3d18 | 0x6629);
        let todo_pata = id == 0x6629;
        let con_pata = matches!(id, 0x3371 | 0x3373 | 0x3375 | 0x3376 | 0x3570 | 0x3571 | 0x3574 | 0x3577 | 0x3d73 | 0x3d75);
        let r = Registros::bar(&aparato, 3, LARGO_BAR)?;
        // (número de puerto, número de registros ATA, es PATA)
        let mut lista: Vec<(usize, usize, bool)> = Vec::new();
        for n in 0..if cuatro { 4 } else { 2 } {
            // El SATAII TX4 tiene los puertos cruzados.
            let ata = if segunda && cuatro { [3, 1, 0, 2][n] } else { n };
            lista.push((n, ata, todo_pata));
        }
        if con_pata && r.leer8(hreg::FLASH + 1) & 0x80 == 0 {
            lista.push((2, 2, true));
        }
        let dma = Dma::nuevo(&aparato, 32)?;
        let mut puertos = Vec::new();
        for (numero, ata, pata) in lista {
            let base = 0x200 + ata * 0x80;
            for esclavo in [false, true] {
                if esclavo && !pata {
                    continue;
                }
                let canal = CanalPr { r: Registros::bar(&aparato, 3, LARGO_BAR)?, base };
                puertos.push(PuertoPr {
                    sff: Sff::nuevo(canal, None)?,
                    numero,
                    scr: (!pata).then_some(0x400 + ata * 0x100),
                    esclavo,
                    habia: false,
                });
            }
        }
        let p = Promise {
            r,
            puertos,
            paquete: dma.coherente(128)?,
            prd: dma.coherente(4096)?,
            datos: dma.coherente(MAX_TRANSFERENCIA)?,
            segunda,
            id,
            aparato,
        };
        p.iniciar()?;
        p.aparato.bus_maestro(true).con("AparatoBusMaestro")?;
        Ok(p)
    }

    fn iniciar(&self) -> Result<(), Fallo> {
        // Sin interrupción de línea: aquí se sondea.
        let c = Capacidades::de(&self.aparato);
        let orden = c.leer16(0x04)?;
        c.escribir16(0x04, orden | 0x400)?;
        let r = &self.r;
        r.cambiar32(hreg::FLASH, 0, if self.segunda { 0x2000 } else { 0x1_2000 });
        let enchufe = if self.segunda { hreg::ENCHUFE_II } else { hreg::ENCHUFE_I };
        r.cambiar32(enchufe, 0, 0xff);
        if self.segunda {
            r.cambiar32(enchufe, 0x00ff_0000, 0);
        } else {
            r.cambiar32(enchufe, 0, 0x00ff_0000);
            r.cambiar32(hreg::TBG, 0x3_0000, 0x1_0000);
            espera::pausa_ms(10);
            r.cambiar32(hreg::SLEW, 0x0fc0, 0x0900);
        }
        for p in &self.puertos {
            self.reiniciar_motor(p);
        }
        Ok(())
    }

    /// Reinicia el motor de DMA del puerto y olvida la orden que tuviera.
    fn reiniciar_motor(&self, p: &PuertoPr) {
        let d = p.sff.canal.base + areg::CONTROL;
        let mut v = self.r.leer32(d) | REINICIAR_DMA;
        self.r.escribir32(d, v);
        for _ in 0..11 {
            v = self.r.leer32(d);
            if v & REINICIAR_DMA != 0 {
                break;
            }
            espera::pausa_us(100);
            v |= REINICIAR_DMA;
            self.r.escribir32(d, v);
        }
        self.r.escribir32(d, v & !(REINICIAR_DMA | SIN_AVISOS | DMA_ENCENDIDO));
        let _ = self.r.leer32(d);
    }

    fn puerto(&self, puerto: usize) -> Result<&PuertoPr, FalloOrden> {
        self.puertos.get(puerto).ok_or_else(|| FalloOrden::from(Fallo::ausente("el puerto")))
    }

    /// Las entradas del PRD: direcciones de 32 bits sin cruzar 64 KiB.
    fn armar_prd(&self, largo: usize) -> Result<(), Fallo> {
        let mut trozos = dma::partir(&[dma::Tramo { bus: self.datos.bus(), largo }], 0x1_0000, 0x1_0000);
        if let Some(u) = trozos.pop() {
            if u.largo > COLA_PRD {
                trozos.push(dma::Tramo { bus: u.bus, largo: u.largo - COLA_PRD });
                trozos.push(dma::Tramo { bus: u.bus + (u.largo - COLA_PRD) as u64, largo: COLA_PRD });
            } else {
                trozos.push(u);
            }
        }
        let n = trozos.len();
        for (i, t) in trozos.iter().enumerate() {
            let fin = if i + 1 == n { PRD_FIN } else { 0 };
            self.prd.escribir::<u32>(i * 8, disco_ata::bajo32(t.bus)?);
            self.prd.escribir::<u32>(i * 8 + 4, t.largo as u32 & 0xffff | fin);
        }
        Ok(())
    }

    /// Escribe el paquete de una orden con DMA o sin datos; devuelve nada más que
    /// bytes en la memoria que el chip lee.
    fn armar_paquete(&self, t: &Tarea, esclavo: bool, secuencia: u8) -> Result<(), Fallo> {
        let banderas = match t.protocolo {
            Protocolo::DmaLeer => PAQUETE_LEE,
            Protocolo::DmaEscribir => 0,
            _ => PAQUETE_SIN_DATOS,
        };
        let mut b: Vec<u8> = Vec::with_capacity(64);
        b.extend_from_slice(&(banderas | u32::from(secuencia) << 16).to_le_bytes());
        b.extend_from_slice(&disco_ata::bajo32(self.prd.bus())?.to_le_bytes());
        b.extend_from_slice(&0u32.to_le_bytes());
        // Cada registro va como (cuántos << 5 | registro) y sus valores.
        let dev = 0xa0 | u8::from(esclavo) << 4;
        b.extend_from_slice(&[1 << 5 | 0x10 | 6, dev, 1 << 5 | 0x0e, 0x08]);
        let lba = t.r.lba.to_le_bytes();
        let car = t.r.caracteristicas.to_le_bytes();
        let cuenta = t.r.cuenta.to_le_bytes();
        let pares = [(1u8, car[0], car[1]), (2, cuenta[0], cuenta[1]), (3, lba[0], lba[3]), (4, lba[1], lba[4]), (5, lba[2], lba[5])];
        for (registro, bajo, alto) in pares {
            if t.extendida {
                b.extend_from_slice(&[2 << 5 | registro, alto, bajo]);
            } else {
                b.extend_from_slice(&[1 << 5 | registro, bajo]);
            }
        }
        b.extend_from_slice(&[1 << 5 | 6, dev | (t.r.aparato & 0x4f)]);
        b.extend_from_slice(&[1 << 5 | 0x08 | 7, t.r.orden]);
        self.paquete.poner_cero(0, 128);
        self.paquete.copiar_a(0, &b);
        Ok(())
    }

    fn por_paquete(&self, puerto: usize, t: &Tarea, datos: &mut [u8]) -> Result<RegistrosAta, FalloOrden> {
        let p = self.puerto(puerto)?;
        let con_datos = t.protocolo.dma();
        if con_datos && (datos.is_empty() || datos.len() > MAX_TRANSFERENCIA) {
            return Err(FalloOrden::nuevo(ClaseFallo::Argumento, "largo de DMA inválido"));
        }
        if con_datos {
            if t.protocolo.escribe() {
                self.datos.copiar_a(0, datos);
            }
            self.armar_prd(datos.len())?;
        }
        let secuencia = p.numero as u8 + 1;
        self.armar_paquete(t, p.esclavo, secuencia)?;
        let bit = 1u32 << secuencia;
        let base = p.sff.canal.base;
        self.r.escribir32(hreg::FIN_SECUENCIAS, bit);
        self.r.escribir32(usize::from(secuencia) * 4, 1);
        let _ = self.r.leer32(usize::from(secuencia) * 4);
        dma::publicar();
        self.r.escribir32(base + areg::ENVIAR, disco_ata::bajo32(self.paquete.bus())?);
        let _ = self.r.leer32(base + areg::ENVIAR);
        let errores = ERRORES | if self.segunda { ERRORES_II } else { ERRORES_I };
        let acabo = espera::hasta(u64::from(t.plazo_ms.max(1000)) * 1000, || {
            self.r.leer32(hreg::FIN_SECUENCIAS) & bit != 0 || self.r.leer32(base + areg::GLOBAL) & errores != 0
        });
        self.r.escribir32(hreg::FIN_SECUENCIAS, bit);
        let global = self.r.leer32(base + areg::GLOBAL);
        let listo = acabo && espera::hasta(1_000_000, || p.sff.canal.estado_alterno() & (estado::BSY | estado::DRQ) == 0);
        dma::recoger();
        let regs = RegistrosAta {
            orden: p.sff.canal.leer(7),
            caracteristicas: u16::from(p.sff.canal.leer(1)),
            cuenta: u16::from(p.sff.canal.leer(2)),
            lba: t.r.lba,
            ..RegistrosAta::default()
        };
        if !listo || global & errores != 0 || regs.orden & (estado::ERR | estado::DF) != 0 {
            self.reiniciar_motor(p);
            if regs.orden & (estado::ERR | estado::DF) != 0 {
                return Err(fallo_ata("orden", regs));
            }
            let clase = if !listo {
                ClaseFallo::Plazo
            } else if global & 0x3000 != 0 {
                ClaseFallo::Enlace
            } else {
                ClaseFallo::Aparato
            };
            return Err(FalloOrden::nuevo(clase, format!("promise: global {:#010x}, estado {:#04x}", global, regs.orden)));
        }
        if con_datos && !t.protocolo.escribe() {
            self.datos.copiar_de(0, datos);
        }
        Ok(regs)
    }
}

impl Chip for Promise {
    fn puertos(&self) -> usize {
        self.puertos.len()
    }

    fn detectar(&mut self, puerto: usize) -> Result<Clase, Fallo> {
        let Some(p) = self.puertos.get(puerto) else { return Ok(Clase::Nada) };
        self.reiniciar_motor(p);
        let hay = match p.scr {
            Some(s) => sata::reiniciar(&ScrPr(&self.r, s)),
            None => true,
        };
        let clase = if hay { p.sff.detectar(p.esclavo)? } else { Clase::Nada };
        if let Some(p) = self.puertos.get_mut(puerto) {
            p.habia = hay && p.scr.is_some();
        }
        Ok(clase)
    }

    fn orden(&mut self, puerto: usize, t: &Tarea, datos: &mut [u8]) -> Result<RegistrosAta, FalloOrden> {
        match t.protocolo {
            Protocolo::DmaLeer | Protocolo::DmaEscribir => self.por_paquete(puerto, t, datos),
            _ => {
                let p = self.puerto(puerto)?;
                p.sff.orden(p.esclavo, t, datos)
            }
        }
    }

    fn paquete(&mut self, puerto: usize, cdb: &[u8], sentido: Sentido, datos: &mut [u8], _dma: bool, plazo_ms: u32) -> Result<Final, FalloOrden> {
        let p = self.puerto(puerto)?;
        p.sff.paquete(p.esclavo, cdb, sentido, datos, false, plazo_ms)
    }

    fn preparar(&mut self, puerto: usize, identificacion: &[u8], clase: Clase) -> Vec<String> {
        let mut notas = Vec::new();
        let Some(p) = self.puertos.get(puerto) else { return notas };
        // Un cable de 40 hilos limita a UDMA2.
        let tope = match p.scr {
            None if p.sff.canal.r.leer8(p.sff.canal.base + areg::CONTROL + 3) & 1 != 0 => 2,
            _ => 6,
        };
        if clase == Clase::Ata {
            for codigo in sata::modos(identificacion, tope) {
                if let Err(f) = p.sff.orden(p.esclavo, &sata::tarea_modo(codigo), &mut []) {
                    notas.push(format!("modo {:#04x} no aceptado: {}", codigo, f));
                }
            }
        }
        notas
    }

    fn usa_dma(&self, _puerto: usize) -> bool {
        true
    }

    fn cambios(&mut self) -> Vec<usize> {
        let r = &self.r;
        self.puertos
            .iter()
            .enumerate()
            .filter(|(_, p)| p.scr.is_some_and(|s| sata::presente(&ScrPr(r, s)) != p.habia))
            .map(|(i, _)| i)
            .collect()
    }

    fn enchufable(&self, puerto: usize) -> bool {
        self.puertos.get(puerto).is_some_and(|p| p.scr.is_some())
    }

    fn velocidad(&self, puerto: usize) -> u32 {
        self.puertos.get(puerto).and_then(|p| p.scr).map_or(0, |s| sata::velocidad(self.r.leer32(s)))
    }

    fn ausente(&self) -> bool {
        Capacidades::de(&self.aparato).leer16(0).is_ok_and(|v| v == 0xffff)
    }

    fn describir(&self) -> String {
        format!("Promise {:04x}, {} puertos", self.id, self.puertos.len())
    }

    fn reanudar(&mut self) -> Result<bool, Fallo> {
        self.aparato.bus_maestro(true).con("AparatoBusMaestro")?;
        self.iniciar()?;
        Ok(true)
    }
}
