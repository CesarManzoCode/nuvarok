//! La cola de órdenes de un ENA, su cola de sucesos (AENQ) y las
//! características que se leen y fijan con ellas.

use alloc::format;

use controlador::pci::{Coherente, Dma, dma};
use controlador::{Causa, Fallo, espera};

use crate::regs::{self, Regs};

const ENTRADA: usize = 64;
const PROFUNDIDAD: u16 = 32;
const PROFUNDIDAD_SUCESOS: u16 = 16;

pub mod op {
    pub const CREAR_SQ: u8 = 1;
    pub const DESTRUIR_SQ: u8 = 2;
    pub const CREAR_CQ: u8 = 3;
    pub const DESTRUIR_CQ: u8 = 4;
    pub const LEER_CARACTERISTICA: u8 = 8;
    pub const FIJAR_CARACTERISTICA: u8 = 9;
    pub const LEER_ESTADISTICAS: u8 = 11;
}

/// Identificadores de característica.
pub mod car {
    pub const ATRIBUTOS: u8 = 1;
    pub const COLAS: u8 = 2;
    pub const PISTAS: u8 = 3;
    pub const LLQ: u8 = 4;
    pub const COLAS_EXT: u8 = 7;
    pub const RSS_FUNCION: u8 = 10;
    pub const DESCARGAS: u8 = 11;
    pub const RSS_TABLA: u8 = 12;
    pub const MTU: u8 = 14;
    pub const RSS_ENTRADA: u8 = 18;
    pub const SUCESOS: u8 = 26;
    pub const ENLACE: u8 = 27;
    pub const ANFITRION: u8 = 28;
}

/// Una orden de 64 bytes. Los desplazamientos son dentro de ella.
pub struct Orden([u8; ENTRADA]);

impl Orden {
    pub fn nueva(codigo: u8) -> Orden {
        let mut o = [0; ENTRADA];
        o[2] = codigo;
        Orden(o)
    }

    fn poner(mut self, en: usize, bytes: &[u8]) -> Orden {
        if let Some(d) = self.0.get_mut(en..en + bytes.len()) {
            d.copy_from_slice(bytes);
        }
        self
    }

    pub fn u8(self, en: usize, v: u8) -> Orden {
        self.poner(en, &[v])
    }

    pub fn u16(self, en: usize, v: u16) -> Orden {
        self.poner(en, &v.to_le_bytes())
    }

    pub fn u32(self, en: usize, v: u32) -> Orden {
        self.poner(en, &v.to_le_bytes())
    }

    /// Una dirección de bus: 32 bits bajos y 16 altos.
    pub fn direccion(self, en: usize, bus: u64) -> Orden {
        self.u32(en, bus as u32).u16(en + 4, (bus >> 32) as u16)
    }

    /// Fija una característica; lo suyo va desde el byte 20.
    pub fn fijar(id: u8) -> Orden {
        Orden::nueva(op::FIJAR_CARACTERISTICA).u8(17, id)
    }

    /// Los datos de la característica van en memoria aparte.
    pub fn con_memoria(self, bus: u64, largo: u32) -> Orden {
        self.u8(3, 1 << 2).u32(4, largo).direccion(8, bus)
    }
}

/// Lo que contesta una orden. Los desplazamientos son dentro de sus datos.
pub struct Respuesta([u8; ENTRADA]);

impl Respuesta {
    pub fn u8(&self, en: usize) -> u8 {
        self.0.get(8 + en).copied().unwrap_or(0)
    }

    pub fn u16(&self, en: usize) -> u16 {
        u16::from(self.u8(en)) | u16::from(self.u8(en + 1)) << 8
    }

    pub fn u32(&self, en: usize) -> u32 {
        u32::from(self.u16(en)) | u32::from(self.u16(en + 2)) << 16
    }

    pub fn u64(&self, en: usize) -> u64 {
        u64::from(self.u32(en)) | u64::from(self.u32(en + 4)) << 32
    }
}

/// Algo que el aparato avisa por su cuenta.
#[derive(Clone, Copy, Debug)]
pub enum Suceso {
    Enlace(bool),
    Latido { perdidas_rx: u64, perdidas_tx: u64, desbordes: u64 },
    PideReinicio,
    Otro { grupo: u16, sindrome: u16 },
}

/// Los grupos de sucesos que se piden: enlace, error fatal, advertencia, aviso,
/// latido, avisos de configuración y pedido de reinicio.
pub const GRUPOS: u32 = 1 << 0 | 1 << 1 | 1 << 2 | 1 << 3 | 1 << 4 | 1 << 6 | 1 << 7;
pub const GRUPO_LATIDO: u32 = 1 << 4;

pub struct Admin {
    ordenes: Coherente,
    respuestas: Coherente,
    sucesos: Coherente,
    cola: u16,
    cabeza: u16,
    fase_orden: u8,
    fase_respuesta: u8,
    cabeza_sucesos: u16,
    fase_sucesos: u8,
    plazo_us: u64,
    /// Una orden no contestó: solo sirve reiniciar.
    pub rota: bool,
}

impl Admin {
    /// Da al aparato las tres colas. Las respuestas se sondean.
    pub fn nueva(regs: &Regs, dma: &Dma, plazo_us: u64) -> Result<Admin, Fallo> {
        let a = Admin {
            ordenes: dma.coherente(usize::from(PROFUNDIDAD) * ENTRADA)?,
            respuestas: dma.coherente(usize::from(PROFUNDIDAD) * ENTRADA)?,
            sucesos: dma.coherente(usize::from(PROFUNDIDAD_SUCESOS) * ENTRADA)?,
            cola: 0,
            cabeza: 0,
            fase_orden: 1,
            fase_respuesta: 1,
            // La cola de sucesos empieza dada entera al aparato.
            cabeza_sucesos: PROFUNDIDAD_SUCESOS,
            fase_sucesos: 1,
            plazo_us,
            rota: false,
        };
        regs.escribir(regs::TAPA_AVISOS, 1);
        for (registro, bus) in
            [(regs::AQ_BASE, a.ordenes.bus()), (regs::ACQ_BASE, a.respuestas.bus()), (regs::AENQ_BASE, a.sucesos.bus())]
        {
            regs.escribir(registro, bus as u32);
            regs.escribir(registro + 4, (bus >> 32) as u32);
        }
        let forma = |n: u16| u32::from(n) | (ENTRADA as u32) << 16;
        regs.escribir(regs::AQ_CAPS, forma(PROFUNDIDAD));
        regs.escribir(regs::ACQ_CAPS, forma(PROFUNDIDAD));
        regs.escribir(regs::AENQ_CAPS, forma(PROFUNDIDAD_SUCESOS));
        Ok(a)
    }

    /// Enciende los avisos del vector de gestión y da la cola de sucesos.
    pub fn activar_avisos(&self, regs: &Regs) {
        regs.escribir(regs::TAPA_AVISOS, 0);
        regs.escribir(regs::AENQ_TIMBRE, u32::from(PROFUNDIDAD_SUCESOS));
    }

    pub fn ejecutar(&mut self, regs: &Regs, mut orden: Orden, que: &str) -> Result<Respuesta, Fallo> {
        if self.rota {
            return Err(Fallo::protocolo(format!("{}: la cola de órdenes dejó de contestar", que)));
        }
        let id = self.cola % PROFUNDIDAD;
        orden.0[..2].copy_from_slice(&id.to_le_bytes());
        orden.0[3] |= self.fase_orden;
        let en = usize::from(id) * ENTRADA;
        // La palabra con la fase va al final: es la que entrega la orden.
        self.ordenes.copiar_a(en + 4, &orden.0[4..]);
        dma::publicar();
        self.ordenes.escribir(en, u32::from_le_bytes([orden.0[0], orden.0[1], orden.0[2], orden.0[3]]));
        dma::publicar();
        self.cola = self.cola.wrapping_add(1);
        if self.cola % PROFUNDIDAD == 0 {
            self.fase_orden ^= 1;
        }
        regs.escribir(regs::AQ_TIMBRE, u32::from(self.cola));

        let en = usize::from(self.cabeza % PROFUNDIDAD) * ENTRADA;
        let fase = self.fase_respuesta;
        let respuestas = &self.respuestas;
        if !espera::hasta(self.plazo_us, || (respuestas.leer32(en) >> 24) as u8 & 1 == fase) {
            self.rota = true;
            return Err(Fallo::plazo(&format!("la respuesta a «{}»", que)));
        }
        dma::recoger();
        let mut r = Respuesta([0; ENTRADA]);
        self.respuestas.copiar_de(en, &mut r.0);
        self.cabeza = self.cabeza.wrapping_add(1);
        if self.cabeza % PROFUNDIDAD == 0 {
            self.fase_respuesta ^= 1;
        }
        let devuelta = u16::from_le_bytes([r.0[0], r.0[1]]) & 0x0fff;
        if devuelta != id {
            self.rota = true;
            return Err(Fallo::protocolo(format!("{}: contestó la orden {} y se esperaba la {}", que, devuelta, id)));
        }
        let estado = r.0[2];
        let (causa, texto) = match estado {
            0 => return Ok(r),
            1 => (Causa::Rechazado, "no le quedan recursos"),
            2 => (Causa::NoSoportado, "no conoce esa orden"),
            3 => (Causa::NoSoportado, "no lo soporta"),
            4 => (Causa::Protocolo, "orden mal formada"),
            5 => (Causa::Rechazado, "parámetro inválido"),
            7 => (Causa::Rechazado, "ocupado"),
            _ => (Causa::Rechazado, "error sin especificar"),
        };
        Err(Fallo::nuevo(causa, format!("{}: el aparato contestó {} ({})", que, estado, texto)))
    }

    /// Lee una característica. `memoria`: (bus, largo) para las que la piden.
    pub fn leer(&mut self, regs: &Regs, id: u8, version: u8, memoria: Option<(u64, u32)>, que: &str) -> Result<Respuesta, Fallo> {
        let mut orden = Orden::nueva(op::LEER_CARACTERISTICA).u8(17, id).u8(18, version);
        if let Some((bus, largo)) = memoria {
            orden = orden.con_memoria(bus, largo);
        }
        self.ejecutar(regs, orden, que)
    }

    /// El siguiente suceso, si hay. Tras sacarlos va `acusar_sucesos`.
    pub fn suceso(&mut self) -> Option<Suceso> {
        let en = usize::from(self.cabeza_sucesos % PROFUNDIDAD_SUCESOS) * ENTRADA;
        if (self.sucesos.leer32(en + 4) & 1) as u8 != self.fase_sucesos {
            return None;
        }
        dma::recoger();
        let cabecera = self.sucesos.leer32(en);
        let (grupo, sindrome) = (cabecera as u16, (cabecera >> 16) as u16);
        let doble = |d: usize| u64::from(self.sucesos.leer32(en + d)) | u64::from(self.sucesos.leer32(en + d + 4)) << 32;
        let suceso = match grupo {
            0 => Suceso::Enlace(self.sucesos.leer32(en + 16) & 1 != 0),
            4 => Suceso::Latido { perdidas_rx: doble(16), perdidas_tx: doble(24), desbordes: doble(32) },
            7 => Suceso::PideReinicio,
            _ => Suceso::Otro { grupo, sindrome },
        };
        self.cabeza_sucesos = self.cabeza_sucesos.wrapping_add(1);
        if self.cabeza_sucesos % PROFUNDIDAD_SUCESOS == 0 {
            self.fase_sucesos ^= 1;
        }
        Some(suceso)
    }

    pub fn acusar_sucesos(&self, regs: &Regs) {
        dma::barrera();
        regs.escribir(regs::AENQ_TIMBRE, u32::from(self.cabeza_sucesos));
    }
}
