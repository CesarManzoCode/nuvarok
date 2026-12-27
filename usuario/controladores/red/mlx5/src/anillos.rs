//! Las colas del camino de datos: terminaciones (CQ), envío (SQ, WQE de
//! Ethernet con las cabeceras dentro) y recepción (RQ cíclica con un búfer por
//! WQE). Formatos del PRM, «Work Queues» y «Completion Queues».

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use controlador::Fallo;
use controlador::familias::red::{ErrorTx, Suma, Trama};
use controlador::pci::{Coherente, Dma, Registros, dma};

use crate::campos::{be16, be32};

pub const CQE: usize = 64;
/// Timbres dentro de la página UAR: CQ y envío (registro «Blue Flame» 0).
const TIMBRE_CQ: usize = 0x20;
const TIMBRE_SQ: usize = 0x800;
/// Bloque básico de una WQE de envío.
pub const WQEBB: usize = 64;
/// Lo que admite como mucho el campo `DS`.
pub const MAXIMO_DS: usize = 63;
/// Trozo de memoria de envío.
pub const TROZO: usize = 2048;
const BLOQUE: usize = 65536;
/// Trozos de envío por cola (2 MiB).
const TROZOS: usize = 1024;

/// Códigos de operación de una terminación (cuatro bits altos de `op_own`).
const CQE_ERROR_ENVIO: u8 = 13;
const CQE_ERROR_RECEPCION: u8 = 14;
const CQE_SIN_DUENNO: u8 = 0x0f;
/// Recepción terminada: envío del otro lado, con o sin inmediato.
const CQE_RECIBIDA: u8 = 2;
const CQE_ENVIADA: u8 = 0;

/// Operaciones de una WQE de envío.
pub const ENVIAR: u8 = 0x0a;
pub const SEGMENTAR: u8 = 0x0e;
/// Que escriba las sumas de IPv4 y de TCP o UDP.
pub const SUMA_L3: u8 = 1 << 6;
pub const SUMA_L4: u8 = 1 << 7;
/// Que escriba una terminación por esta WQE.
const PEDIR_CQE: u8 = 2 << 2;

pub struct Cqe(pub [u8; CQE]);

impl Cqe {
    pub fn operacion(&self) -> u8 {
        self.0[63] >> 4
    }

    fn contador(&self) -> u16 {
        be16(&self.0, 60)
    }

    fn largo(&self) -> usize {
        be32(&self.0, 44) as usize
    }

    /// Qué dijo de un error.
    pub fn texto_error(&self) -> String {
        format!(
            "operación {}, síndrome {:#04x}, del fabricante {:#04x}, WQE {}",
            self.operacion(),
            self.0[55],
            self.0[54],
            self.contador()
        )
    }
}

pub struct Cq {
    pub anillo: Coherente,
    pub registro: Coherente,
    pub log: u32,
    cc: u32,
    pub numero: u32,
    /// Sucesos recibidos: el timbre de armado lleva sus dos bits bajos.
    pub avisos: u32,
}

impl Cq {
    pub fn nueva(dma: &Dma, log: u32) -> Result<Cq, Fallo> {
        let anillo = dma.coherente(CQE << log)?;
        for i in 0..1usize << log {
            anillo.escribir(i * CQE + 63, 0xf1u8);
        }
        dma::publicar();
        Ok(Cq { anillo, registro: dma.coherente(4096)?, log, cc: 0, numero: 0, avisos: 0 })
    }

    fn hay(&self) -> bool {
        let en = (self.cc & ((1 << self.log) - 1)) as usize * CQE;
        // SEGURIDAD: cualquier contenido es un `u8`.
        let op: u8 = unsafe { self.anillo.leer(en + 63) };
        op >> 4 != CQE_SIN_DUENNO && u32::from(op & 1) == (self.cc >> self.log) & 1
    }

    fn siguiente(&mut self) -> Option<Cqe> {
        if !self.hay() {
            return None;
        }
        dma::recoger();
        let mut e = [0u8; CQE];
        self.anillo.copiar_de((self.cc & ((1 << self.log) - 1)) as usize * CQE, &mut e);
        self.cc = self.cc.wrapping_add(1);
        Some(Cqe(e))
    }

    fn guardar(&self) {
        self.registro.escribir(0, (self.cc & 0x00ff_ffff).to_be());
        dma::publicar();
    }

    /// Pide un suceso en cuanto haya una terminación sin leer.
    pub fn armar(&self, regs: &Registros, uar: usize) {
        let orden = (self.avisos & 3) << 28 | self.cc & 0x00ff_ffff;
        self.registro.escribir(4, orden.to_be());
        dma::barrera();
        let mut t = [0u8; 8];
        t[..4].copy_from_slice(&orden.to_be_bytes());
        t[4..].copy_from_slice(&self.numero.to_be_bytes());
        regs.escribir64(uar + TIMBRE_CQ, u64::from_le_bytes(t));
    }
}

/// Una WQE puesta y sin terminar.
struct Pendiente {
    indice: u16,
    bloques: u16,
    trozos: u16,
}

pub struct Sq {
    pub anillo: Coherente,
    pub registro: Coherente,
    pub log: u32,
    pub numero: u32,
    memoria: Vec<Coherente>,
    pc: u16,
    cc: u16,
    trozo_pc: u32,
    trozo_cc: u32,
    pendientes: VecDeque<Pendiente>,
    /// Terminadas desde que existe.
    pub hechas: u64,
    pub errores: u64,
    pub cq: Cq,
}

/// Lo que va en una WQE de envío además de los datos.
pub struct Descargas {
    pub operacion: u8,
    pub sumas: u8,
    pub mss: u16,
}

impl Sq {
    pub fn nueva(dma: &Dma, log: u32, log_cq: u32) -> Result<Sq, Fallo> {
        let mut memoria = Vec::new();
        for _ in 0..TROZOS * TROZO / BLOQUE {
            memoria.push(dma.coherente(BLOQUE)?);
        }
        Ok(Sq {
            anillo: dma.coherente(WQEBB << log)?,
            registro: dma.coherente(4096)?,
            log,
            numero: 0,
            memoria,
            pc: 0,
            cc: 0,
            trozo_pc: 0,
            trozo_cc: 0,
            pendientes: VecDeque::new(),
            hechas: 0,
            errores: 0,
            cq: Cq::nueva(dma, log_cq)?,
        })
    }

    pub fn pendientes(&self) -> usize {
        self.pendientes.len()
    }

    fn copiar_al_anillo(&self, desde: usize, datos: &[u8]) {
        let total = WQEBB << self.log;
        let en = desde & (total - 1);
        let primero = datos.len().min(total - en);
        self.anillo.copiar_a(en, &datos[..primero]);
        if primero < datos.len() {
            self.anillo.copiar_a(0, &datos[primero..]);
        }
    }

    /// Pone una trama: `cabeceras` van dentro de la WQE y `resto` se copia a la
    /// memoria de envío. `llave` es la clave de memoria.
    pub fn poner(
        &mut self,
        regs: &Registros,
        uar: usize,
        llave: u32,
        cabeceras: &[u8],
        resto: &[u8],
        d: &Descargas,
    ) -> Result<(), ErrorTx> {
        let extra = cabeceras.len().saturating_sub(2).div_ceil(16);
        let datos = resto.len().div_ceil(TROZO);
        let ds = 2 + extra + datos;
        if ds > MAXIMO_DS || cabeceras.len() < 2 {
            return Err(ErrorTx::Medida);
        }
        let bloques = ds.div_ceil(4) as u16;
        let libres = (1u32 << self.log).saturating_sub(u32::from(self.pc.wrapping_sub(self.cc)));
        let trozos_libres = TROZOS as u32 - self.trozo_pc.wrapping_sub(self.trozo_cc).min(TROZOS as u32);
        if u32::from(bloques) > libres || datos as u32 > trozos_libres {
            return Err(ErrorTx::ColaLlena);
        }

        let mut wqe = [0u8; MAXIMO_DS * 16];
        let primera = u32::from(self.pc) << 8 | u32::from(d.operacion);
        wqe[0..4].copy_from_slice(&primera.to_be_bytes());
        wqe[4..8].copy_from_slice(&(self.numero << 8 | ds as u32).to_be_bytes());
        wqe[11] = PEDIR_CQE;
        // Segmento Ethernet.
        wqe[20] = d.sumas;
        wqe[22..24].copy_from_slice(&d.mss.to_be_bytes());
        wqe[28..30].copy_from_slice(&(cabeceras.len() as u16).to_be_bytes());
        let Some(hueco) = wqe.get_mut(30..30 + cabeceras.len()) else { return Err(ErrorTx::Medida) };
        hueco.copy_from_slice(cabeceras);

        let mut en = (2 + extra) * 16;
        for trozo in resto.chunks(TROZO) {
            let i = self.trozo_pc as usize % TROZOS;
            let Some(bloque) = self.memoria.get(i / (BLOQUE / TROZO)) else { return Err(ErrorTx::ColaLlena) };
            let dentro = i % (BLOQUE / TROZO) * TROZO;
            bloque.copiar_a(dentro, trozo);
            wqe[en..en + 4].copy_from_slice(&(trozo.len() as u32).to_be_bytes());
            wqe[en + 4..en + 8].copy_from_slice(&llave.to_be_bytes());
            wqe[en + 8..en + 16].copy_from_slice(&bloque.bus_en(dentro).to_be_bytes());
            en += 16;
            self.trozo_pc = self.trozo_pc.wrapping_add(1);
        }

        let desde = usize::from(self.pc) * WQEBB;
        self.copiar_al_anillo(desde, &wqe[..ds * 16]);
        dma::publicar();
        self.pendientes.push_back(Pendiente { indice: self.pc, bloques, trozos: datos as u16 });
        self.pc = self.pc.wrapping_add(bloques);
        self.registro.escribir(4, u32::from(self.pc).to_be());
        dma::barrera();
        let mut t = [0u8; 8];
        t.copy_from_slice(&wqe[..8]);
        regs.escribir64(uar + TIMBRE_SQ, u64::from_le_bytes(t));
        Ok(())
    }

    /// Recoge las terminaciones de envío. `Err` si una no corresponde a nada o
    /// dice que la cola se rompió.
    pub fn recoger(&mut self) -> Result<(), String> {
        let mut falla = None;
        let mut hubo = false;
        for _ in 0..1usize << self.cq.log {
            let Some(c) = self.cq.siguiente() else { break };
            hubo = true;
            match c.operacion() {
                CQE_ENVIADA => {}
                CQE_ERROR_ENVIO => {
                    self.errores = self.errores.saturating_add(1);
                    falla = Some(format!("error de envío: {}", c.texto_error()));
                }
                _ => falla = Some(format!("terminación inesperada en el envío: {}", c.texto_error())),
            }
            let hasta = c.contador();
            if !self.pendientes.iter().any(|p| p.indice == hasta) {
                falla = Some(format!("terminó la WQE {}, que no estaba pendiente", hasta));
                continue;
            }
            while let Some(p) = self.pendientes.pop_front() {
                self.cc = self.cc.wrapping_add(p.bloques);
                self.trozo_cc = self.trozo_cc.wrapping_add(u32::from(p.trozos));
                self.hechas = self.hechas.wrapping_add(1);
                if p.indice == hasta {
                    break;
                }
            }
        }
        if hubo {
            self.cq.guardar();
        }
        falla.map_or(Ok(()), Err)
    }
}

pub struct Rq {
    pub anillo: Coherente,
    pub registro: Coherente,
    pub log: u32,
    pub numero: u32,
    memoria: Vec<Coherente>,
    /// Bytes de cada búfer.
    pub tam: usize,
    pc: u16,
    pub errores: u64,
    pub cq: Cq,
}

impl Rq {
    /// `tam`: 2048, 4096 o 16384. La CQ tiene tantas entradas como la cola.
    pub fn nueva(dma: &Dma, log: u32, tam: usize) -> Result<Rq, Fallo> {
        let mut memoria = Vec::new();
        for _ in 0..((tam << log).div_ceil(BLOQUE)) {
            memoria.push(dma.coherente(BLOQUE)?);
        }
        Ok(Rq {
            anillo: dma.coherente(16 << log)?,
            registro: dma.coherente(4096)?,
            log,
            numero: 0,
            memoria,
            tam,
            pc: 0,
            errores: 0,
            cq: Cq::nueva(dma, log)?,
        })
    }

    fn bufer(&self, i: usize) -> Option<(&Coherente, usize)> {
        let por_bloque = BLOQUE / self.tam;
        Some((self.memoria.get(i / por_bloque)?, i % por_bloque * self.tam))
    }

    /// Escribe todas las WQE y las da al aparato. La cola ya tiene que estar
    /// lista (RDY).
    pub fn llenar(&mut self, llave: u32) {
        for i in 0..1usize << self.log {
            let Some((bloque, dentro)) = self.bufer(i) else { return };
            let bus = bloque.bus_en(dentro);
            self.anillo.escribir(i * 16, (self.tam as u32).to_be());
            self.anillo.escribir(i * 16 + 4, llave.to_be());
            self.anillo.escribir(i * 16 + 8, bus.to_be());
        }
        dma::publicar();
        self.pc = 1u16 << self.log;
        self.registro.escribir(0, u32::from(self.pc).to_be());
        dma::barrera();
    }

    pub fn hay_trabajo(&self) -> bool {
        self.cq.hay()
    }

    /// Recoge hasta `tope` tramas.
    pub fn recoger(&mut self, cola: u16, tope: usize, tramas: &mut Vec<Trama>) -> Result<(), String> {
        let mut falla = None;
        let mut hubo = false;
        while tramas.len() < tope {
            let Some(c) = self.cq.siguiente() else { break };
            hubo = true;
            let i = usize::from(c.contador()) & ((1 << self.log) - 1);
            if c.operacion() == CQE_RECIBIDA {
                let largo = c.largo();
                match self.bufer(i) {
                    Some((bloque, dentro)) if largo <= self.tam && largo >= 14 => {
                        let mut datos = alloc::vec![0u8; largo];
                        bloque.copiar_de(dentro, &mut datos);
                        // l2_ok, l3_ok y l4_ok; l4_hdr_type 1 a 4: TCP o UDP.
                        let bien = c.0[28] & 0x07 == 0x07 && matches!(c.0[29] >> 4 & 7, 1..=4);
                        let suma = if bien { Suma::Bien } else { Suma::SinComprobar };
                        let vlan = (c.0[29] & 1 != 0).then(|| be16(&c.0, 30));
                        tramas.push(Trama { datos, suma, vlan, cola });
                    }
                    _ => self.errores = self.errores.saturating_add(1),
                }
            } else {
                self.errores = self.errores.saturating_add(1);
                if c.operacion() == CQE_ERROR_RECEPCION {
                    falla = Some(format!("error de recepción: {}", c.texto_error()));
                }
            }
            // El búfer vuelve a la cola: su WQE no cambia.
            self.pc = self.pc.wrapping_add(1);
        }
        if hubo {
            self.cq.guardar();
            self.registro.escribir(0, u32::from(self.pc).to_be());
            dma::publicar();
        }
        falla.map_or(Ok(()), Err)
    }
}
