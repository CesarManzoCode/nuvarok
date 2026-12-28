//! Las listas de pedidos: la de un solo timbre y la de colas (MCQ), con una sola
//! ranura en vuelo, y la de gestión de tareas.

use alloc::format;

use controlador::espera;
use controlador::pci::dma::{self, Coherente};
use controlador::pci::{Dma, Registros};
use controlador::{Causa, Fallo};

use crate::anfitrion::Anfitrion;
use crate::reg::{self, is};

pub const MAX_DATOS: usize = 128 * 1024;

/// Dónde va cada cosa en el descriptor de la orden.
pub const RESPUESTA: usize = 1024;
const PRDT: usize = 3072;
/// Entradas de cada cola MCQ, de 32 bytes.
const ENTRADAS: usize = 32;

/// Dirección de los datos de una orden.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Via {
    Ninguna = 0,
    AlAparato = 1,
    DelAparato = 2,
}

/// Los registros de operación de la cola 0, como desplazamientos en el BAR.
struct Mcq {
    sq_cola: usize,
    cq_cabeza: usize,
    cq_cola: usize,
    envio: Coherente,
    fin: Coherente,
    siguiente: usize,
    leida: usize,
}

pub struct Cola {
    lista: Coherente,
    tareas: Coherente,
    /// UPIU de la orden, su respuesta y la lista de memoria.
    pub orden: Coherente,
    pub datos: Coherente,
    mcq: Option<Mcq>,
}

impl Cola {
    pub fn nueva(dma: &Dma) -> Result<Cola, Fallo> {
        Ok(Cola {
            lista: dma.coherente(4096)?,
            tareas: dma.coherente(4096)?,
            orden: dma.coherente(4096)?,
            datos: dma.coherente(MAX_DATOS)?,
            mcq: None,
        })
    }

    /// Pone las listas en el anfitrión recién enlazado. Con `mcq` y si el chip
    /// la tiene, usa la cola 0 de MCQ.
    pub fn arrancar(&mut self, anf: &Anfitrion, dma: &Dma, intel: bool) -> Result<(), Fallo> {
        let r = &anf.r;
        self.lista.poner_cero(0, 4096);
        self.tareas.poner_cero(0, 4096);
        r.escribir32(reg::UTRIACR, 0);
        r.escribir32(reg::UTRLBA, self.lista.bus() as u32);
        r.escribir32(reg::UTRLBAU, (self.lista.bus() >> 32) as u32);
        r.escribir32(reg::UTMRLBA, self.tareas.bus() as u32);
        r.escribir32(reg::UTMRLBAU, (self.tareas.bus() >> 32) as u32);
        let listas = reg::hcs::UTRL_LISTA | reg::hcs::UTMRL_LISTA;
        if !espera::hasta(500_000, || r.leer32(reg::HCS) & listas == listas) {
            return Err(Fallo::plazo(&format!("UFS: las listas no quedan listas: {}", anf.errores())));
        }
        r.escribir32(reg::UTRLRSR, 1);
        r.escribir32(reg::UTMRLRSR, 1);
        self.mcq = None;
        if anf.cap & reg::cap::MCQ != 0 {
            match self.arrancar_mcq(anf, dma, intel) {
                Ok(()) => return Ok(()),
                Err(f) if anf.cap & reg::cap::SIN_LSDB != 0 => return Err(f),
                Err(_) => {}
            }
        }
        if anf.cap & reg::cap::SIN_LSDB != 0 {
            return Err(Fallo::no_soportado("UFS: este anfitrión no tiene ninguna lista que se sepa usar"));
        }
        Ok(())
    }

    fn arrancar_mcq(&mut self, anf: &Anfitrion, dma: &Dma, intel: bool) -> Result<(), Fallo> {
        let r = &anf.r;
        let largo = r.largo();
        // Bits 23:16 de la capacidad MCQ: dónde empieza la configuración.
        let cfg = (r.leer32(reg::CAPMCQ) >> 16 & 0xff) as usize * 0x200;
        if cfg == 0 || cfg + 0x40 > largo {
            return Err(Fallo::no_soportado("UFS: la configuración de colas queda fuera del BAR"));
        }
        // SQ: LBA 04, UBA 08, DAO 0c, ISAO 10, ATTR 00. CQ: lo mismo desde 20.
        let dao = if anf.qcom.is_some() {
            reg::qcom::COLAS
        } else if intel { [0x2800u32, 0x2814, 0x281c, 0x2824] } else { [r.leer32(cfg + 0x0c), r.leer32(cfg + 0x10), r.leer32(cfg + 0x2c), r.leer32(cfg + 0x30)] };
        let (sqd, cqd, cqis) = (dao[0] as usize, dao[2] as usize, dao[3] as usize);
        if [sqd, cqd, cqis].iter().any(|&d| d == 0 || d % 4 != 0 || d + 8 > largo) {
            return Err(Fallo::protocolo(format!("UFS: registros de colas en {:#x?}", dao)));
        }
        let envio = dma.coherente(4096)?;
        let fin = dma.coherente(4096)?;
        r.cambiar32(reg::MCQ_CFG, 0x1_ff00, ((ENTRADAS - 1) as u32) << 8);
        r.escribir32(cfg + 0x04, envio.bus() as u32);
        r.escribir32(cfg + 0x08, (envio.bus() >> 32) as u32);
        r.escribir32(cfg + 0x0c, dao[0]);
        r.escribir32(cfg + 0x10, dao[1]);
        r.escribir32(cfg + 0x24, fin.bus() as u32);
        r.escribir32(cfg + 0x28, (fin.bus() >> 32) as u32);
        r.escribir32(cfg + 0x2c, dao[2]);
        r.escribir32(cfg + 0x30, dao[3]);
        // Habilitada, con el tamaño en palabras de 4 bytes menos una.
        let atributos = 1u32 << 31 | (ENTRADAS * 8 - 1) as u32;
        r.escribir32(cqis + 4, 1);
        r.escribir32(cfg + 0x20, atributos);
        r.escribir32(cfg, atributos);
        r.cambiar32(reg::MEM_CFG, 0, 1);
        self.mcq = Some(Mcq { sq_cola: sqd + 4, cq_cabeza: cqd, cq_cola: cqd + 4, envio, fin, siguiente: 0, leida: 0 });
        Ok(())
    }

    pub fn con_colas(&self) -> bool {
        self.mcq.is_some()
    }

    /// Envía la UPIU que está en `orden` y espera. `bytes` de datos van en
    /// `datos`. Devuelve el OCS.
    pub fn enviar(&mut self, anf: &Anfitrion, via: Via, bytes: usize, plazo_ms: u32) -> Result<u8, Fallo> {
        let r: &Registros = &anf.r;
        let mut entradas = 0u16;
        if bytes > 0 {
            if bytes > MAX_DATOS {
                return Err(Fallo::nuevo(Causa::Argumento, "UFS: más de 128 KiB en una orden"));
            }
            entradas = 1;
            self.orden.escribir::<u64>(PRDT, self.datos.bus());
            self.orden.escribir::<u32>(PRDT + 8, 0);
            self.orden.escribir::<u32>(PRDT + 12, bytes.next_multiple_of(4) as u32 - 1);
        }
        self.orden.poner_cero(RESPUESTA, 512);
        let mut utrd = [0u8; 32];
        // Tipo de orden 1 (almacenamiento UFS), dirección y aviso al terminar.
        utrd[0..4].copy_from_slice(&(1u32 << 28 | (via as u32) << 25 | 1 << 24).to_le_bytes());
        utrd[8] = 0x0f;
        utrd[16..24].copy_from_slice(&self.orden.bus().to_le_bytes());
        utrd[24..26].copy_from_slice(&512u16.to_le_bytes());
        utrd[26..28].copy_from_slice(&((RESPUESTA / 4) as u16).to_le_bytes());
        utrd[28..30].copy_from_slice(&entradas.to_le_bytes());
        utrd[30..32].copy_from_slice(&((PRDT / 4) as u16).to_le_bytes());
        let plazo = u64::from(plazo_ms) * 1000;
        r.escribir32(reg::IS, is::FATALES | is::UIC_ERROR | 1);
        let ocs = match &mut self.mcq {
            None => {
                self.lista.copiar_a(0, &utrd);
                dma::publicar();
                r.escribir32(reg::UTRLDBR, 1);
                espera::hasta(plazo, || r.leer32(reg::UTRLDBR) & 1 == 0 || r.leer32(reg::IS) & is::FATALES != 0);
                dma::recoger();
                if r.leer32(reg::UTRLDBR) & 1 != 0 {
                    r.escribir32(reg::UTRLCLR, !1);
                    espera::hasta(1_000_000, || r.leer32(reg::UTRLDBR) & 1 == 0);
                    None
                } else {
                    let mut b = [0u8; 1];
                    self.lista.copiar_de(8, &mut b);
                    Some(b[0] & 0x0f)
                }
            }
            Some(m) => {
                m.envio.copiar_a(m.siguiente * 32, &utrd);
                m.siguiente = (m.siguiente + 1) % ENTRADAS;
                dma::publicar();
                r.escribir32(m.sq_cola, (m.siguiente * 32) as u32);
                let cabeza = (m.leida * 32) as u32;
                let llego = espera::hasta(plazo, || r.leer32(m.cq_cola) != cabeza || r.leer32(reg::IS) & is::FATALES != 0);
                dma::recoger();
                if llego && r.leer32(m.cq_cola) != cabeza {
                    let mut b = [0u8; 1];
                    m.fin.copiar_de(m.leida * 32 + 16, &mut b);
                    m.leida = (m.leida + 1) % ENTRADAS;
                    r.escribir32(m.cq_cabeza, (m.leida * 32) as u32);
                    Some(b[0] & 0x0f)
                } else {
                    None
                }
            }
        };
        let avisos = r.leer32(reg::IS);
        if avisos & is::FATALES != 0 {
            return Err(Fallo::protocolo(format!("UFS: error fatal: {}", anf.errores())));
        }
        match ocs {
            Some(o) => Ok(o),
            None => Err(Fallo::plazo(&format!("UFS: la orden no termina en {} ms: {}", plazo_ms, anf.errores()))),
        }
    }

    /// Una función de gestión de tareas (0x08 reinicia una unidad lógica).
    /// Devuelve el código de servicio.
    pub fn tarea(&mut self, anf: &Anfitrion, lun: u8, funcion: u8) -> Result<u8, Fallo> {
        let r = &anf.r;
        let mut d = [0u8; 80];
        d[0..4].copy_from_slice(&(1u32 << 24).to_le_bytes());
        d[8] = 0x0f;
        d[16] = 0x04;
        d[18] = lun;
        d[21] = funcion;
        d[28..32].copy_from_slice(&u32::from(lun).to_be_bytes());
        self.tareas.copiar_a(0, &d);
        dma::publicar();
        r.escribir32(reg::UTMRLDBR, 1);
        if !espera::hasta(100_000, || r.leer32(reg::UTMRLDBR) & 1 == 0) {
            return Err(Fallo::plazo(&format!("UFS: la gestión de tareas no contesta: {}", anf.errores())));
        }
        dma::recoger();
        let mut fin = [0u8; 80];
        self.tareas.copiar_de(0, &mut fin);
        if fin[8] & 0x0f != 0 {
            return Err(Fallo::protocolo(format!("UFS: gestión de tareas con OCS {:#x}", fin[8])));
        }
        Ok(fin[63])
    }
}
