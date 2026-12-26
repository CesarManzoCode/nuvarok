//! Marvell 88SX50xx, 60xx y 70xx (y los HighPoint y Adaptec que los llevan):
//! registros ATA sombra para las órdenes sueltas y, para leer y escribir, el
//! motor EDMA con su cola de pedidos y de respuestas.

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

mod greg {
    pub const PCI_CAUSA_MASCARA: usize = 0x1d64;
    pub const PCI_ORDEN: usize = 0xd30;
    pub const LUCES: usize = 0x1046c;
    pub const GPIO: usize = 0x104f0;
    pub const HC: usize = 0x20000;
    pub const HC_PASO: usize = 0x10000;
}

mod preg {
    pub const CFG: usize = 0x00;
    pub const CAUSA: usize = 0x08;
    pub const MASCARA: usize = 0x0c;
    pub const PEDIDOS_ALTA: usize = 0x10;
    pub const PEDIDOS_ENTRA: usize = 0x14;
    pub const PEDIDOS_SALE: usize = 0x18;
    pub const RESPUESTAS_ALTA: usize = 0x1c;
    pub const RESPUESTAS_ENTRA: usize = 0x20;
    pub const RESPUESTAS_SALE: usize = 0x24;
    pub const ORDEN: usize = 0x28;
    pub const PLAZO_IORDY: usize = 0x34;
    pub const IFCFG: usize = 0x50;
    pub const SOMBRA: usize = 0x100;
    pub const ALTERNO: usize = 0x120;
    pub const SCR_II: usize = 0x300;
}

const EDMA_ENCENDER: u32 = 1;
const EDMA_APAGAR: u32 = 2;
const EDMA_REINICIAR: u32 = 4;

/// Causas de error que son del enlace y no paran el aparato.
const CAUSA_ENLACE: u32 = 0x20;
const CAUSA_APARATO: u32 = 0x04;
const CAUSA_ENCHUFE: u32 = 0x08 | 0x10;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Generacion {
    I,
    II,
    IIe,
}

struct CanalMv {
    r: Registros,
    base: usize,
}

impl Canal for CanalMv {
    fn leer(&self, registro: u8) -> u8 {
        self.r.leer8(self.base + preg::SOMBRA + 4 * usize::from(registro & 7))
    }
    fn escribir(&self, registro: u8, valor: u8) {
        self.r.escribir8(self.base + preg::SOMBRA + 4 * usize::from(registro & 7), valor);
    }
    fn leer_dato(&self) -> u16 {
        self.r.leer16(self.base + preg::SOMBRA)
    }
    fn escribir_dato(&self, valor: u16) {
        self.r.escribir16(self.base + preg::SOMBRA, valor);
    }
    fn estado_alterno(&self) -> u8 {
        self.r.leer8(self.base + preg::ALTERNO)
    }
    fn control(&self, valor: u8) {
        self.r.escribir8(self.base + preg::ALTERNO, valor);
    }
    // El DMA lo lleva EDMA, no el bus maestro.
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

struct ScrMv<'a>(&'a Registros, usize);

impl Scr for ScrMv<'_> {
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

struct PuertoMv {
    sff: Sff<CanalMv>,
    base: usize,
    scr: usize,
    pedidos: Coherente,
    respuestas: Coherente,
    prd: Coherente,
    datos: Coherente,
    /// Posición en las dos colas de 32.
    indice: u32,
    encendido: bool,
    habia: bool,
}

pub struct Marvell {
    aparato: Aparato,
    r: Registros,
    puertos: Vec<PuertoMv>,
    generacion: Generacion,
    id: u16,
}

impl Marvell {
    pub fn nuevo(aparato: Aparato, fabricante: u16, id: u16) -> Result<Marvell, Fallo> {
        let generacion = match (fabricante, id) {
            (0x11ab, 0x5040 | 0x5041 | 0x5080 | 0x5081) => Generacion::I,
            (0x11ab, 0x6040 | 0x6041 | 0x6080 | 0x6081) | (0x9005, 0x0241) => Generacion::II,
            _ => Generacion::IIe,
        };
        let cuantos: usize = if matches!(id, 0x5080 | 0x5081 | 0x6080 | 0x6081) { 8 } else { 4 };
        let largo = greg::HC + cuantos.div_ceil(4) * greg::HC_PASO;
        let r = Registros::bar(&aparato, 0, largo)?;
        let dma = Dma::nuevo(&aparato, 64)?;
        let mut puertos = Vec::new();
        for n in 0..cuantos {
            let hc = greg::HC + n / 4 * greg::HC_PASO;
            let base = hc + 0x2000 + (n & 3) * 0x2000;
            let scr = if generacion == Generacion::I { hc + ((n & 3) + 1) * 0x100 } else { base + preg::SCR_II };
            let canal = CanalMv { r: Registros::bar(&aparato, 0, largo)?, base };
            puertos.push(PuertoMv {
                sff: Sff::nuevo(canal, None)?,
                base,
                scr,
                pedidos: dma.coherente(4096)?,
                respuestas: dma.coherente(4096)?,
                prd: dma.coherente(4096)?,
                datos: dma.coherente(MAX_TRANSFERENCIA)?,
                indice: 0,
                encendido: false,
                habia: false,
            });
        }
        let mut m = Marvell { aparato, r, puertos, generacion, id };
        m.iniciar()?;
        m.aparato.bus_maestro(true).con("AparatoBusMaestro")?;
        Ok(m)
    }

    fn iniciar(&mut self) -> Result<(), Fallo> {
        let c = Capacidades::de(&self.aparato);
        let orden = c.leer16(0x04)?;
        c.escribir16(0x04, orden | 0x400)?;
        if self.generacion == Generacion::I {
            for i in 0..self.puertos.len() {
                self.reiniciar_canal(i)?;
                let b = self.puertos[i].base;
                self.r.escribir32(b + preg::CFG, 0x11f);
                for d in [preg::CAUSA, preg::MASCARA, preg::PEDIDOS_ALTA, preg::PEDIDOS_ENTRA, preg::PEDIDOS_SALE, preg::RESPUESTAS_ALTA, preg::RESPUESTAS_SALE, preg::RESPUESTAS_ENTRA, 0x04] {
                    self.r.escribir32(b + d, 0);
                }
                self.r.escribir32(b + preg::PLAZO_IORDY, 0xbc);
                self.r.escribir32(b + preg::ORDEN, 0);
            }
        } else {
            // Parar el maestro PCI antes del reinicio general.
            self.r.cambiar32(greg::PCI_ORDEN, 0, 4);
            espera::bits("marvell: vaciar el maestro PCI", 1_000, 8, 8, || self.r.leer32(greg::PCI_ORDEN))?;
            self.r.cambiar32(greg::PCI_ORDEN, 0, 0x10);
            espera::pausa_us(1_000);
            self.r.cambiar32(greg::PCI_ORDEN, 0x10 | 4, 0);
            let _ = self.r.leer32(greg::PCI_ORDEN);
            if self.generacion == Generacion::II {
                self.r.escribir32(greg::GPIO, 0x60);
            }
            self.r.escribir32(greg::LUCES, 0x0fcf_ffff);
            for i in 0..self.puertos.len() {
                self.reiniciar_canal(i)?;
            }
        }
        self.r.escribir32(greg::PCI_CAUSA_MASCARA, 0);
        for i in 0..self.puertos.len().div_ceil(4) {
            let hc = greg::HC + i * greg::HC_PASO;
            self.r.escribir32(hc + 0x0c, 0);
            self.r.escribir32(hc + 0x14, 0);
        }
        Ok(())
    }

    fn apagar_edma(&mut self, i: usize) -> Result<(), Fallo> {
        let Some(p) = self.puertos.get_mut(i) else { return Ok(()) };
        if !p.encendido {
            return Ok(());
        }
        p.encendido = false;
        let d = p.base + preg::ORDEN;
        self.r.escribir32(d, EDMA_APAGAR);
        if espera::hasta(100_000, || self.r.leer32(d) & EDMA_ENCENDER == 0) {
            return Ok(());
        }
        Err(Fallo::plazo("marvell: el EDMA no se detiene"))
    }

    fn reiniciar_canal(&mut self, i: usize) -> Result<(), Fallo> {
        let Some(p) = self.puertos.get_mut(i) else { return Ok(()) };
        p.encendido = false;
        p.indice = 0;
        let b = p.base;
        let d = b + preg::ORDEN;
        self.r.escribir32(d, EDMA_APAGAR);
        espera::hasta(100_000, || self.r.leer32(d) & EDMA_ENCENDER == 0);
        self.r.escribir32(d, EDMA_REINICIAR);
        if self.generacion != Generacion::I {
            let v = self.r.leer32(b + preg::IFCFG);
            self.r.escribir32(b + preg::IFCFG, v & 0xf7f | 0x9b_1000 | 1 << 7);
        }
        self.r.escribir32(d, EDMA_REINICIAR);
        espera::pausa_us(25);
        self.r.escribir32(d, 0);
        espera::pausa_ms(1);
        Ok(())
    }

    /// Configura las colas y enciende el EDMA del puerto.
    fn encender_edma(&mut self, i: usize) -> Result<(), Fallo> {
        let generacion = self.generacion;
        let Some(p) = self.puertos.get_mut(i) else { return Err(Fallo::ausente("el puerto")) };
        if p.encendido {
            return Ok(());
        }
        let cfg = 0x1f
            | match generacion {
                Generacion::I => 1 << 8,
                Generacion::II => 1 << 11 | 1 << 13,
                Generacion::IIe => 1 << 23 | 1 << 22 | 1 << 18,
            };
        let (r, b) = (&self.r, p.base);
        r.escribir32(b + preg::CFG, cfg);
        let pedidos = p.pedidos.bus();
        let respuestas = p.respuestas.bus();
        r.escribir32(b + preg::PEDIDOS_ALTA, (pedidos >> 32) as u32);
        r.escribir32(b + preg::PEDIDOS_ENTRA, pedidos as u32 & 0xffff_fc00 | p.indice << 5);
        r.escribir32(b + preg::PEDIDOS_SALE, p.indice << 5);
        r.escribir32(b + preg::RESPUESTAS_ALTA, (respuestas >> 32) as u32);
        r.escribir32(b + preg::RESPUESTAS_ENTRA, p.indice << 3);
        r.escribir32(b + preg::RESPUESTAS_SALE, respuestas as u32 & 0xffff_ff00 | p.indice << 3);
        r.escribir32(b + preg::CAUSA, 0);
        r.escribir32(b + preg::ORDEN, EDMA_ENCENDER);
        p.encendido = true;
        Ok(())
    }

    fn por_edma(&mut self, i: usize, t: &Tarea, datos: &mut [u8]) -> Result<RegistrosAta, FalloOrden> {
        // READ/WRITE DMA, sus formas de 48 bits y WRITE DMA FUA EXT.
        if !matches!(t.r.orden, 0xc8 | 0xca | 0x25 | 0x35 | 0x3d) {
            return Err(FalloOrden::no_soportado("este chip solo lee y escribe con DMA"));
        }
        if datos.is_empty() || datos.len() > MAX_TRANSFERENCIA {
            return Err(FalloOrden::nuevo(ClaseFallo::Argumento, "largo de DMA inválido"));
        }
        self.encender_edma(i)?;
        let generacion = self.generacion;
        let Some(p) = self.puertos.get_mut(i) else { return Err(Fallo::ausente("el puerto").into()) };
        if t.protocolo.escribe() {
            p.datos.copiar_a(0, datos);
        }
        let trozos = dma::partir(&[dma::Tramo { bus: p.datos.bus(), largo: datos.len() }], 0x1_0000, 0x1_0000);
        let n = trozos.len();
        for (k, z) in trozos.iter().enumerate() {
            let fin = if k + 1 == n { 1u32 << 31 } else { 0 };
            p.prd.escribir::<u32>(k * 16, z.bus as u32);
            p.prd.escribir::<u32>(k * 16 + 4, z.largo as u32 & 0xffff | fin);
            p.prd.escribir::<u32>(k * 16 + 8, (z.bus >> 32) as u32);
            p.prd.escribir::<u32>(k * 16 + 12, 0);
        }
        let d = p.indice as usize * 32;
        let prd = p.prd.bus();
        let lee = u16::from(!t.protocolo.escribe());
        let lba = t.r.lba.to_le_bytes();
        let cuenta = t.r.cuenta.to_le_bytes();
        let aparato = 0xa0 | t.r.aparato & 0x4f;
        p.pedidos.escribir::<u32>(d, prd as u32);
        p.pedidos.escribir::<u32>(d + 4, (prd >> 32) as u32);
        let (alto_cuenta, alto_lba) = if t.extendida { (cuenta[1], [lba[3], lba[4], lba[5]]) } else { (0, [0; 3]) };
        if generacion == Generacion::IIe {
            p.pedidos.escribir::<u32>(d + 8, u32::from(lee));
            p.pedidos.escribir::<u32>(d + 12, u32::from(t.r.orden) << 16);
            p.pedidos.escribir::<u32>(d + 16, u32::from(lba[0]) | u32::from(lba[1]) << 8 | u32::from(lba[2]) << 16 | u32::from(aparato) << 24);
            p.pedidos.escribir::<u32>(d + 20, u32::from(alto_lba[0]) | u32::from(alto_lba[1]) << 8 | u32::from(alto_lba[2]) << 16);
            p.pedidos.escribir::<u32>(d + 24, u32::from(cuenta[0]) | u32::from(alto_cuenta) << 8);
        } else {
            p.pedidos.escribir::<u16>(d + 8, lee);
            // Cada palabra: valor, registro << 8, CS = 2 y la marca de última.
            let mut registros: Vec<(u8, u8)> = Vec::with_capacity(11);
            registros.push((alto_cuenta, 2));
            registros.push((cuenta[0], 2));
            for (k, alto) in alto_lba.into_iter().enumerate() {
                registros.push((alto, 3 + k as u8));
                registros.push((lba[k], 3 + k as u8));
            }
            registros.push((aparato, 6));
            registros.push((t.r.orden, 7));
            for (k, &(valor, registro)) in registros.iter().enumerate() {
                let ultima = if k + 1 == registros.len() { 1u16 << 15 } else { 0 };
                p.pedidos.escribir::<u16>(d + 10 + k * 2, u16::from(valor) | u16::from(registro) << 8 | 2 << 11 | ultima);
            }
        }
        dma::publicar();
        let r = &self.r;
        let b = p.base;
        let pedidos = p.pedidos.bus() as u32 & 0xffff_fc00;
        let esperado = (p.indice + 1) & 31;
        r.escribir32(b + preg::PEDIDOS_ENTRA, pedidos | esperado << 5);
        let acabo = espera::hasta(u64::from(t.plazo_ms.max(1000)) * 1000, || {
            r.leer32(b + preg::RESPUESTAS_ENTRA) >> 3 & 31 == esperado || r.leer32(b + preg::CAUSA) & !CAUSA_ENLACE != 0
        });
        dma::recoger();
        let llego = r.leer32(b + preg::RESPUESTAS_ENTRA) >> 3 & 31 == esperado;
        let causa = r.leer32(b + preg::CAUSA);
        // La respuesta son 8 bytes: etiqueta, estado (en el byte alto) y marca de tiempo.
        let estado_ata = (p.respuestas.leer32(p.indice as usize * 8) >> 24) as u8;
        let regs = RegistrosAta {
            orden: if llego { estado_ata } else { r.leer8(b + preg::ALTERNO) },
            caracteristicas: u16::from(r.leer8(b + preg::SOMBRA + 4)),
            lba: t.r.lba,
            ..RegistrosAta::default()
        };
        if llego {
            p.indice = esperado;
            let respuestas = p.respuestas.bus() as u32 & 0xffff_ff00;
            r.escribir32(b + preg::RESPUESTAS_SALE, respuestas | esperado << 3);
        }
        r.escribir32(b + preg::CAUSA, causa & CAUSA_ENLACE);
        if llego && causa & !CAUSA_ENLACE == 0 && regs.orden & (estado::ERR | estado::DF) == 0 {
            if !t.protocolo.escribe() {
                p.datos.copiar_de(0, datos);
            }
            return Ok(regs);
        }
        self.reiniciar_canal(i)?;
        if causa & CAUSA_APARATO != 0 || regs.orden & (estado::ERR | estado::DF) != 0 {
            return Err(fallo_ata("orden con EDMA", regs));
        }
        let clase = if causa & CAUSA_ENCHUFE != 0 {
            ClaseFallo::Enlace
        } else if !acabo {
            ClaseFallo::Plazo
        } else {
            ClaseFallo::Aparato
        };
        Err(FalloOrden::nuevo(clase, format!("marvell: causa {:#010x}, estado {:#04x}", causa, regs.orden)))
    }
}

impl Chip for Marvell {
    fn puertos(&self) -> usize {
        self.puertos.len()
    }

    fn detectar(&mut self, puerto: usize) -> Result<Clase, Fallo> {
        if puerto >= self.puertos.len() {
            return Ok(Clase::Nada);
        }
        self.reiniciar_canal(puerto)?;
        let Some(p) = self.puertos.get_mut(puerto) else { return Ok(Clase::Nada) };
        let hay = sata::reiniciar(&ScrMv(&self.r, p.scr));
        p.habia = hay;
        if !hay {
            return Ok(Clase::Nada);
        }
        p.sff.detectar(false)
    }

    fn orden(&mut self, puerto: usize, t: &Tarea, datos: &mut [u8]) -> Result<RegistrosAta, FalloOrden> {
        if t.protocolo.dma() {
            return self.por_edma(puerto, t, datos);
        }
        self.apagar_edma(puerto)?;
        let Some(p) = self.puertos.get(puerto) else { return Err(Fallo::ausente("el puerto").into()) };
        p.sff.orden(false, t, datos)
    }

    fn paquete(&mut self, puerto: usize, cdb: &[u8], sentido: Sentido, datos: &mut [u8], _dma: bool, plazo_ms: u32) -> Result<Final, FalloOrden> {
        self.apagar_edma(puerto)?;
        let Some(p) = self.puertos.get(puerto) else { return Err(Fallo::ausente("el puerto").into()) };
        p.sff.paquete(false, cdb, sentido, datos, false, plazo_ms)
    }

    fn preparar(&mut self, puerto: usize, identificacion: &[u8], clase: Clase) -> Vec<String> {
        let mut notas = Vec::new();
        if clase != Clase::Ata {
            return notas;
        }
        for codigo in sata::modos(identificacion, 6) {
            if let Err(f) = self.orden(puerto, &sata::tarea_modo(codigo), &mut []) {
                notas.push(format!("modo {:#04x} no aceptado: {}", codigo, f));
            }
        }
        notas
    }

    fn usa_dma(&self, _puerto: usize) -> bool {
        true
    }

    // TRIM no pasa por EDMA.
    fn sin_trim(&self, _puerto: usize) -> bool {
        true
    }

    fn cambios(&mut self) -> Vec<usize> {
        let r = &self.r;
        self.puertos.iter().enumerate().filter(|(_, p)| sata::presente(&ScrMv(r, p.scr)) != p.habia).map(|(i, _)| i).collect()
    }

    fn enchufable(&self, _puerto: usize) -> bool {
        true
    }

    fn velocidad(&self, puerto: usize) -> u32 {
        self.puertos.get(puerto).map_or(0, |p| sata::velocidad(self.r.leer32(p.scr)))
    }

    fn ausente(&self) -> bool {
        Capacidades::de(&self.aparato).leer16(0).is_ok_and(|v| v == 0xffff)
    }

    fn describir(&self) -> String {
        format!("Marvell 88SX (id {:04x}), {} puertos", self.id, self.puertos.len())
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        for i in 0..self.puertos.len() {
            if let Err(f) = self.apagar_edma(i) {
                notas.push(format!("puerto {}: {}", i, f));
            }
        }
        notas
    }

    fn reanudar(&mut self) -> Result<bool, Fallo> {
        self.aparato.bus_maestro(true).con("AparatoBusMaestro")?;
        self.iniciar()?;
        Ok(true)
    }
}
