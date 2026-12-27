//! La MMU de la NPU: una SMMU de Arm (versión 3) con un solo flujo y un
//! contexto (SSID) por cliente. Tabla de flujos, tabla de descriptores de
//! contexto, cola de órdenes y cola de eventos.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::pci::dma::{Coherente, Dma};
use controlador::pci::mmio::Registros;
use controlador::{Fallo, espera};

const BASE: usize = 0x20_0000;
const CR0: usize = BASE + 0x20;
const CR0ACK: usize = BASE + 0x24;
const CR1: usize = BASE + 0x28;
const IRQ_CTRL: usize = BASE + 0x50;
const IRQ_CTRLACK: usize = BASE + 0x54;
const GERROR: usize = BASE + 0x60;
const GERRORN: usize = BASE + 0x64;
const STRTAB_BASE: usize = BASE + 0x80;
const STRTAB_BASE_CFG: usize = BASE + 0x88;
const CMDQ_BASE: usize = BASE + 0x90;
const CMDQ_PROD: usize = BASE + 0x98;
const CMDQ_CONS: usize = BASE + 0x9c;
const EVTQ_BASE: usize = BASE + 0xa0;
/// Los punteros de la cola de eventos que usa el host (página segura).
const EVTQ_PROD: usize = BASE + 0x1_00a8;
const EVTQ_CONS: usize = BASE + 0x1_00ac;

const CR0_SMMU: u32 = 1;
const CR0_EVENTOS: u32 = 1 << 2;
const CR0_ORDENES: u32 = 1 << 3;
const CR0_ATSCHK: u32 = 1 << 4;
/// Tablas y colas: compartidas «inner», con escritura diferida.
const CR1_ATRIBUTOS: u32 = 3 << 10 | 1 << 8 | 1 << 6 | 3 << 4 | 1 << 2 | 1;
const IRQ_ERROR_Y_EVENTOS: u32 = 1 | 1 << 2;

const CONTEXTOS: usize = 128;
const FLUJOS: usize = 4;
const LOG2_COLA: u32 = 4;
const COLA: u32 = 1 << LOG2_COLA;
/// Índice más el bit de vuelta.
const VUELTA: u32 = (COLA << 1) - 1;

const ORDEN_CFGI_TODO: u64 = 0x04;
const ORDEN_TLBI_ASID: u64 = 0x11;
const ORDEN_TLBI_TODO: u64 = 0x30;
const ORDEN_SYNC: u64 = 0x46;

const PLAZO_REGISTRO: u64 = 10_000;
const PLAZO_COLA: u64 = 100_000;

/// Descriptor de contexto: válido.
const CD_VALIDO: u64 = 1 << 31;
/// Registrar los fallos de este contexto como eventos.
const CD_REGISTRAR: u64 = 1 << 45;

/// Un fallo que la MMU apuntó en su cola.
pub struct Evento {
    pub codigo: u8,
    pub ssid: u32,
    pub direccion: u64,
}

impl Evento {
    pub fn describir(&self) -> String {
        let que = match self.codigo {
            0x02 => "flujo desconocido",
            0x04 => "entrada de flujo mal formada",
            0x08 => "contexto desconocido",
            0x0a => "descriptor de contexto mal formado",
            0x0b => "fallo al recorrer las tablas",
            0x10 => "dirección sin página",
            0x11 => "dirección fuera de tamaño",
            0x12 => "página sin marca de acceso",
            0x13 => "sin permiso",
            _ => "fallo de traducción",
        };
        format!("MMU: {} (código {:#04x}) en el contexto {}, dirección {:#x}", que, self.codigo, self.ssid, self.direccion)
    }
}

pub struct Mmu {
    flujos: Coherente,
    contextos: Coherente,
    ordenes: Coherente,
    eventos: Coherente,
    prod: u32,
    cons_eventos: u32,
    encendida: bool,
}

impl Mmu {
    pub fn nueva(dma: &Dma) -> Result<Mmu, Fallo> {
        let m = Mmu {
            flujos: dma.coherente(FLUJOS * 64)?,
            contextos: dma.coherente(CONTEXTOS * 64)?,
            ordenes: dma.coherente(COLA as usize * 16)?,
            eventos: dma.coherente(COLA as usize * 32)?,
            prod: 0,
            cons_eventos: 0,
            encendida: false,
        };
        m.contextos.vaciar_cache(0, CONTEXTOS * 64);
        m.flujos.vaciar_cache(0, FLUJOS * 64);
        // Los flujos 0 y 3 son los de la NPU; los dos van a la tabla de contextos.
        for flujo in [0usize, 3] {
            // Etapa 1, 2^7 contextos en tabla lineal, válida.
            let d0 = 5u64 << 1 | 7u64 << 59 | 1 | (m.contextos.bus() & 0x000f_ffff_ffff_ffc0);
            // Sin contexto no hay traducción; no privilegiado, datos, eventos.
            let d1 = 2u64 << 48 | 2u64 << 50 | 2u64 << 13 | 1 << 19 | 1 << 27;
            m.flujos.escribir(flujo * 64 + 8, d1);
            m.flujos.escribir(flujo * 64, d0);
            m.flujos.vaciar_cache(flujo * 64, 64);
        }
        Ok(m)
    }

    fn cr0(&self, r: &Registros, valor: u32) -> Result<(), Fallo> {
        r.escribir32(CR0, valor);
        espera::bits("que la MMU tome CR0", PLAZO_REGISTRO, u32::MAX, valor, || r.leer32(CR0ACK)).map(|_| ())
    }

    fn irq(&self, r: &Registros, valor: u32) -> Result<(), Fallo> {
        r.escribir32(IRQ_CTRL, valor);
        espera::bits("que la MMU tome IRQ_CTRL", PLAZO_REGISTRO, u32::MAX, valor, || r.leer32(IRQ_CTRLACK)).map(|_| ())
    }

    fn poner_orden(&mut self, d0: u64, d1: u64) {
        let i = (self.prod & (COLA - 1)) as usize * 16;
        self.ordenes.escribir(i, d0);
        self.ordenes.escribir(i + 8, d1);
        self.prod = (self.prod + 1) & VUELTA;
    }

    /// Las órdenes van de a pocas: se publican y se espera a que las consuma.
    fn entregar(&mut self, r: &Registros) -> Result<(), Fallo> {
        self.poner_orden(ORDEN_SYNC, 0);
        self.ordenes.vaciar_cache(0, COLA as usize * 16);
        r.escribir32(CMDQ_PROD, self.prod);
        let prod = self.prod;
        let bien = espera::hasta(PLAZO_COLA, || r.leer32(CMDQ_CONS) & 0x00ff_ffff == prod);
        if bien {
            return Ok(());
        }
        let cons = r.leer32(CMDQ_CONS);
        Err(Fallo::plazo(&format!("la cola de órdenes de la MMU (cons {:#x}, prod {:#x}, error {})", cons & 0xff_ffff, prod, (cons >> 24) & 0x7f)))
    }

    /// La deja en marcha, con la tabla de contextos como esté.
    pub fn encender(&mut self, r: &Registros) -> Result<(), Fallo> {
        self.encendida = false;
        self.ordenes.poner_cero(0, COLA as usize * 16);
        self.ordenes.vaciar_cache(0, COLA as usize * 16);
        self.eventos.poner_cero(0, COLA as usize * 32);
        self.eventos.vaciar_cache(0, COLA as usize * 32);
        self.prod = 0;
        self.cons_eventos = 0;
        self.cr0(r, 0)?;
        r.escribir32(CR1, CR1_ATRIBUTOS);
        r.escribir64(STRTAB_BASE, 1 << 62 | (self.flujos.bus() & 0x000f_ffff_ffff_ffc0));
        r.escribir32(STRTAB_BASE_CFG, 2);
        r.escribir64(CMDQ_BASE, 1 << 62 | (self.ordenes.bus() & 0x000f_ffff_ffff_ffe0) | u64::from(LOG2_COLA));
        r.escribir32(CMDQ_PROD, 0);
        r.escribir32(CMDQ_CONS, 0);
        self.cr0(r, CR0_ORDENES)?;
        self.poner_orden(ORDEN_CFGI_TODO, 0x1f);
        self.poner_orden(ORDEN_TLBI_TODO, 0);
        self.entregar(r)?;
        r.escribir64(EVTQ_BASE, 1 << 62 | (self.eventos.bus() & 0x000f_ffff_ffff_ffe0) | u64::from(LOG2_COLA));
        r.escribir32(EVTQ_PROD, 0);
        r.escribir32(EVTQ_CONS, 0);
        self.cr0(r, CR0_ORDENES | CR0_EVENTOS)?;
        self.cr0(r, CR0_ORDENES | CR0_EVENTOS | CR0_ATSCHK)?;
        self.irq(r, 0)?;
        self.irq(r, IRQ_ERROR_Y_EVENTOS)?;
        self.cr0(r, CR0_ORDENES | CR0_EVENTOS | CR0_ATSCHK | CR0_SMMU)?;
        self.encendida = true;
        self.invalidar_todo(r)
    }

    /// El aparato se va a apagar: no hay a quién mandarle órdenes.
    pub fn apagada(&mut self) {
        self.encendida = false;
    }

    pub fn invalidar_todo(&mut self, r: &Registros) -> Result<(), Fallo> {
        if !self.encendida {
            return Ok(());
        }
        self.poner_orden(ORDEN_CFGI_TODO, 0x1f);
        self.poner_orden(ORDEN_TLBI_TODO, 0);
        self.entregar(r)
    }

    /// Olvida las traducciones guardadas de un contexto.
    pub fn invalidar(&mut self, r: &Registros, ssid: u32) -> Result<(), Fallo> {
        if !self.encendida {
            return Ok(());
        }
        self.poner_orden(ORDEN_TLBI_ASID | u64::from(ssid) << 48, 0);
        self.entregar(r)
    }

    fn descartar_configuracion(&mut self, r: &Registros) -> Result<(), Fallo> {
        if !self.encendida {
            return Ok(());
        }
        self.poner_orden(ORDEN_CFGI_TODO, 0x1f);
        self.entregar(r)
    }

    /// Da de alta el contexto `ssid` con sus tablas. A los dos primeros (el del
    /// firmware y el reservado) además se les permite abortar.
    pub fn poner_contexto(&mut self, r: &Registros, ssid: u32, raiz: u64) -> Result<(), Fallo> {
        let en = (ssid as usize % CONTEXTOS) * 64;
        // Direcciones de 48 bits, gránulo de 4 KiB, sin TTB1, AArch64, ASID propio.
        let mut d0 = 16u64 | 1 << 30 | 5u64 << 32 | 1 << 41 | CD_REGISTRAR | 1 << 47 | u64::from(ssid) << 48 | CD_VALIDO;
        if ssid < 2 {
            d0 |= 1 << 46;
        }
        self.contextos.escribir(en + 8, raiz & 0x000f_ffff_ffff_fff0);
        self.contextos.escribir(en + 16, 0u64);
        // Atributos de memoria (MAIR).
        self.contextos.escribir(en + 24, 0x7444u64);
        self.contextos.escribir(en, d0);
        self.contextos.vaciar_cache(en, 64);
        self.descartar_configuracion(r)
    }

    pub fn quitar_contexto(&mut self, r: &Registros, ssid: u32) -> Result<(), Fallo> {
        let en = (ssid as usize % CONTEXTOS) * 64;
        self.contextos.escribir(en, 0u64);
        self.contextos.vaciar_cache(en, 64);
        self.descartar_configuracion(r)?;
        self.invalidar(r, ssid)
    }

    /// Deja de apuntar los fallos de un contexto que se está abortando.
    pub fn callar(&mut self, r: &Registros, ssid: u32) -> Result<(), Fallo> {
        let en = (ssid as usize % CONTEXTOS) * 64;
        let d0 = self.contextos.leer64(en);
        self.contextos.escribir(en, d0 & !CD_REGISTRAR);
        self.contextos.vaciar_cache(en, 64);
        self.descartar_configuracion(r)
    }

    /// Lo que haya en la cola de eventos.
    pub fn leer_eventos(&mut self, r: &Registros) -> Vec<Evento> {
        let mut lista = Vec::new();
        let prod = r.leer32(EVTQ_PROD);
        if prod == u32::MAX {
            return lista;
        }
        let prod = prod & VUELTA;
        for _ in 0..COLA {
            if self.cons_eventos == prod {
                break;
            }
            let en = (self.cons_eventos & (COLA - 1)) as usize * 32;
            self.eventos.vaciar_cache(en, 32);
            let primero = self.eventos.leer32(en);
            let direccion = self.eventos.leer64(en + 16);
            lista.push(Evento { codigo: primero as u8, ssid: primero >> 12, direccion });
            self.cons_eventos = (self.cons_eventos + 1) & VUELTA;
        }
        r.escribir32(EVTQ_CONS, self.cons_eventos);
        lista
    }

    /// Tira los eventos pendientes para que vuelva a avisar.
    pub fn descartar_eventos(&mut self, r: &Registros) -> Result<(), Fallo> {
        let cr0 = r.leer32(CR0);
        self.cr0(r, cr0 & !CR0_EVENTOS)?;
        self.cons_eventos = r.leer32(EVTQ_PROD) & VUELTA;
        r.escribir32(EVTQ_CONS, self.cons_eventos);
        self.cr0(r, cr0 | CR0_EVENTOS)
    }

    /// Los errores globales pendientes, reconocidos.
    pub fn errores(&self, r: &Registros) -> Option<String> {
        let gerror = r.leer32(GERROR);
        let activos = gerror ^ r.leer32(GERRORN);
        if activos & 0xfd == 0 {
            return None;
        }
        r.escribir32(GERRORN, gerror);
        Some(format!("MMU: errores globales {:#x} (1 cola de órdenes, 4 cola de eventos, 0x80 aviso abortado)", activos))
    }
}
