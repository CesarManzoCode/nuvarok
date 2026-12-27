//! El aparato: sus registros, su memoria DMA y sus direcciones en el bus.

use alloc::format;

use biblioteca as nv;
use controlador::pci::dma::{Coherente, Dma};
use controlador::pci::mmio::Registros;
use controlador::{Causa, Con, Fallo, espera};
use nv::{Aparato, Memoria};

use crate::chip::{Chip, Generacion};

/// Los registros que se usan llegan hasta aquí (la ventana de los Falcon y la
/// de pantalla están antes de los 16 MiB del BAR 0).
const REGISTROS: usize = 0x100_0000;
/// El aparato alcanza más, pero la página de vaciado y la carga de los Falcon
/// llevan direcciones de 40 bits.
const BITS_DMA: u32 = 40;

pub struct Base {
    pub aparato: Aparato,
    pub r: Registros,
    pub dma: Dma,
    pub chip: Chip,
    pub revision: u8,
    pub identificador: u32,
    pub subsistema: u32,
    pub bar0: u64,
    /// Ventana a la memoria de video.
    pub bar1: u64,
    pub bar1_largo: u64,
    pub video: Memoria,
    pub bar2: u64,
    /// A dónde escribe la gráfica para vaciar lo que mandó a memoria del sistema.
    vaciado: Coherente,
}

impl Base {
    pub fn tomar(aparato: Aparato) -> Result<Base, Fallo> {
        let r = Registros::bar(&aparato, 0, REGISTROS)?;
        let chip = Chip::leer(r.leer32(0))?;
        let conf = |o: u32, ancho: u32| aparato.config_leer(o, ancho).con(&format!("AparatoConfigLeer({:#x})", o));
        let ancho64 = |o: u32| -> Result<u64, Fallo> {
            let bajo = conf(o, 4)?;
            let alto = if bajo & 6 == 4 { conf(o + 4, 4)? } else { 0 };
            Ok(bajo & !0xf | alto << 32)
        };
        let (bar0, bar1) = (ancho64(0x10)? & 0xffff_ffff, ancho64(0x14)?);
        // El BAR 1 es de 64 bits en estas generaciones y ocupa dos lugares.
        let bar2 = ancho64(0x1c)?;
        let (video, bar1_largo) = aparato.bar(1).con("AparatoBar(1)")?;
        let video = video.ok_or_else(|| Fallo::nuevo(Causa::NoSoportado, "el BAR 1, el de la memoria de video, no es de memoria"))?;
        let identificador = conf(0, 4)? as u32;
        let revision = conf(8, 1)? as u8;
        let subsistema = conf(0x2c, 4)? as u32;
        let dma = Dma::nuevo(&aparato, BITS_DMA)?;
        let vaciado = dma.coherente(4096)?;
        Ok(Base { aparato, r, dma, chip, revision, identificador, subsistema, bar0, bar1, bar1_largo, video, bar2, vaciado })
    }

    /// Después de encenderse, la gráfica se prepara sola con el programa de su
    /// BIOS. Las que tienen FSP lo dicen por él (`fsp::esperar`).
    pub fn esperar_encendido(&self) -> Result<(), Fallo> {
        if self.chip.con_fsp() {
            return Ok(());
        }
        // El segundo registro solo se puede leer cuando el primero lo permite.
        let listo = || self.r.leer32(0x11_8128) & 1 != 0 && self.r.leer32(0x11_8234) & 0xff == 0xff;
        espera::exigir("que la gráfica termine de prepararse con su BIOS", 4_000_000, listo)
    }

    /// Le dice al concentrador de memoria a dónde escribir para vaciar. Se repone
    /// después de un reinicio.
    pub fn fijar_vaciado(&self) {
        let bus = self.vaciado.bus();
        let (alto, bajo) = ((bus >> 32) as u32, bus as u32);
        match self.chip.generacion {
            Generacion::Gb10x => {
                self.r.escribir32(0x870e54, alto);
                self.r.escribir32(0x870e50, bajo);
                self.r.escribir32(0x8706c4, alto);
                self.r.escribir32(0x8706c0, bajo);
            }
            Generacion::Gb20x => {
                self.r.escribir32(0x8a1d5c, alto);
                self.r.escribir32(0x8a1d58, bajo);
            }
            _ => self.r.escribir32(0x100c10, (bus >> 8) as u32),
        }
    }

    /// Bytes de memoria de video.
    pub fn memoria_total(&self) -> Result<u64, Fallo> {
        let total = if self.chip.generacion <= Generacion::Ga100 {
            let v = self.r.leer32(0x100ce0);
            let total = u64::from((v & 0x3f0) >> 4) << ((v & 0xf) + 20);
            // Con corrección de errores, un dieciseisavo es para los códigos.
            if v & 0x4000_0000 != 0 { total / 16 * 15 } else { total }
        } else {
            u64::from(self.r.leer32(0x1183a4)) << 20
        };
        // Con menos no entra ni lo que reserva el GSP.
        if !(1 << 29..=1 << 40).contains(&total) {
            return Err(Fallo::protocolo(format!("la gráfica dice tener {:#x} bytes de memoria de video", total)));
        }
        Ok(total)
    }

    pub fn ausente(&self) -> bool {
        self.r.ausente(0)
    }

    /// Lee memoria de video por la ventana de los registros: sirve sin tablas.
    pub fn leer_video(&self, desde: u64, destino: &mut [u8]) {
        for (n, trozo) in destino.chunks_mut(4).enumerate() {
            let d = desde.wrapping_add(4 * n as u64);
            let palabra = self.r.leer32(self.ventana(d)).to_le_bytes();
            let largo = trozo.len();
            trozo.copy_from_slice(&palabra[..largo]);
        }
    }

    pub fn escribir_video32(&self, d: u64, valor: u32) {
        let en = self.ventana(d);
        self.r.escribir32(en, valor);
    }

    pub fn leer_video32(&self, d: u64) -> u32 {
        self.r.leer32(self.ventana(d))
    }

    /// Mueve la ventana de 1 MiB si hace falta y da el registro de `d`.
    fn ventana(&self, d: u64) -> usize {
        let registro = if self.chip.con_fsp() { 0x10fd40 } else { 0x1700 };
        let base = ((d & !0xf_ffff) >> 16) as u32;
        if self.r.leer32(registro) != base {
            self.r.escribir32(registro, base);
            self.r.asentar(registro);
        }
        0x70_0000 + (d & 0xf_fffc) as usize
    }

    /// Hace visible para la gráfica lo escrito por los BAR.
    pub fn asentar_video(&self) {
        controlador::pci::dma::barrera();
        self.r.asentar(0);
    }
}
