//! Registros de un ENA: lectura normal o sin lectura de bus (el aparato deja la
//! respuesta en memoria) y el reinicio con su motivo.

use alloc::format;
use core::cell::Cell;

use controlador::pci::{Coherente, Registros, dma};
use controlador::{Fallo, espera};

pub const VERSION: usize = 0x00;
pub const VERSION_CONTROLADOR: usize = 0x04;
pub const CAPS: usize = 0x08;
pub const AQ_BASE: usize = 0x10;
pub const AQ_CAPS: usize = 0x18;
pub const ACQ_BASE: usize = 0x20;
pub const ACQ_CAPS: usize = 0x28;
pub const AQ_TIMBRE: usize = 0x2c;
pub const AENQ_CAPS: usize = 0x34;
pub const AENQ_BASE: usize = 0x38;
pub const AENQ_TIMBRE: usize = 0x40;
pub const TAPA_AVISOS: usize = 0x4c;
const DEV_CTL: usize = 0x54;
pub const DEV_STS: usize = 0x58;
const LECTURA: usize = 0x5c;
const RESPUESTA: usize = 0x60;
pub const LARGO: usize = 0x68;

pub const STS_LISTO: u32 = 1 << 0;
const STS_REINICIANDO: u32 = 1 << 3;
pub const STS_FATAL: u32 = 1 << 5;

/// Plazo de una lectura sin lectura de bus.
const PLAZO_LECTURA_US: u64 = 200_000;

/// Motivos de reinicio que el aparato registra.
pub mod motivo {
    pub const NORMAL: u32 = 0;
    pub const SIN_LATIDO: u32 = 1;
    pub const ORDEN_SIN_RESPUESTA: u32 = 2;
    pub const ENVIO_SIN_TERMINAR: u32 = 3;
    pub const RECEPCION_DESCONOCIDA: u32 = 4;
    pub const ENVIO_DESCONOCIDO: u32 = 5;
    pub const DEMASIADOS_DESCRIPTORES: u32 = 6;
    pub const ESTADO_INVALIDO: u32 = 8;
    pub const APAGADO: u32 = 11;
    pub const GENERICO: u32 = 13;
    pub const LO_PIDE_EL_APARATO: u32 = 19;
}

pub struct Regs {
    mmio: Registros,
    /// Donde el aparato escribe lo pedido sin lectura de bus: pedido, registro y valor.
    respuesta: Coherente,
    sin_lectura: bool,
    secuencia: Cell<u16>,
}

impl Regs {
    /// `sin_lectura`: si la revisión del aparato la admite.
    pub fn nuevos(mmio: Registros, respuesta: Coherente, sin_lectura: bool) -> Regs {
        let r = Regs { mmio, respuesta, sin_lectura, secuencia: Cell::new(0) };
        r.dar_respuesta();
        r
    }

    fn dar_respuesta(&self) {
        let bus = self.respuesta.bus();
        self.mmio.escribir32(RESPUESTA, bus as u32);
        self.mmio.escribir32(RESPUESTA + 4, (bus >> 32) as u32);
    }

    pub fn escribir(&self, registro: usize, valor: u32) {
        self.mmio.escribir32(registro, valor);
    }

    /// El BAR de registros, para los timbres que da el aparato.
    pub fn mmio(&self) -> &Registros {
        &self.mmio
    }

    /// Todo unos si el aparato no contesta.
    pub fn leer(&self, registro: usize) -> u32 {
        if !self.sin_lectura {
            return self.mmio.leer32(registro);
        }
        let n = self.secuencia.get().wrapping_add(1);
        self.secuencia.set(n);
        // Un número distinto del pedido, para ver cuándo llega.
        self.respuesta.escribir::<u16>(0, n.wrapping_add(0xdead));
        dma::publicar();
        self.mmio.escribir32(LECTURA, (registro as u32) << 16 | u32::from(n));
        let llego = espera::hasta(PLAZO_LECTURA_US, || self.respuesta.leer32(0) as u16 == n);
        if !llego {
            return u32::MAX;
        }
        dma::recoger();
        if (self.respuesta.leer32(0) >> 16) as usize != registro {
            return u32::MAX;
        }
        self.respuesta.leer32(4)
    }

    fn esperar_reinicio(&self, reiniciando: bool, plazo_us: u64) -> Result<(), Fallo> {
        let mut visto = 0;
        let bien = espera::hasta(plazo_us, || {
            visto = self.leer(DEV_STS);
            visto != u32::MAX && (visto & STS_REINICIANDO != 0) == reiniciando
        });
        if bien {
            return Ok(());
        }
        Err(Fallo::plazo(&format!(
            "el reinicio del aparato ({}; estado {:#x})",
            if reiniciando { "que empiece" } else { "que termine" },
            visto
        )))
    }

    /// Reinicia el aparato y devuelve el plazo de una orden de administración en
    /// microsegundos. `extendidos`: el aparato admite motivos de más de 4 bits.
    pub fn reiniciar(&self, causa: u32, extendidos: bool) -> Result<u64, Fallo> {
        // Tras dormir o un reinicio ajeno el aparato no recuerda dónde contestar.
        self.dar_respuesta();
        let estado = self.leer(DEV_STS);
        let caps = self.leer(CAPS);
        if estado == u32::MAX || caps == u32::MAX {
            return Err(Fallo::protocolo("el aparato no contesta sus registros"));
        }
        if estado & STS_LISTO == 0 {
            return Err(Fallo::protocolo(format!("el aparato no está listo (estado {:#x})", estado)));
        }
        let pasos = u64::from(caps >> 1 & 0x1f);
        if pasos == 0 {
            return Err(Fallo::protocolo(format!("el aparato no dice cuánto tarda en reiniciarse (capacidades {:#x})", caps)));
        }
        let plazo = pasos * 100_000;
        let causa = if causa > 0xf && !extendidos { motivo::GENERICO } else { causa };
        self.mmio.escribir32(DEV_CTL, 1 | (causa & 0xf) << 28 | (causa >> 4 & 0xf) << 24);
        // El reinicio olvida dónde dejar las respuestas.
        self.dar_respuesta();
        self.esperar_reinicio(true, plazo)?;
        self.mmio.escribir32(DEV_CTL, 0);
        self.esperar_reinicio(false, plazo)?;
        let orden = u64::from(caps >> 16 & 0xf) * 100_000;
        Ok(if orden == 0 { 3_000_000 } else { orden })
    }
}
