//! Las colas: cada vector lleva una de envío y una de recepción. En la fase 4
//! comparten un anillo de completado; desde la 5 cada una tiene el suyo y el
//! vector escucha un anillo de avisos.

use alloc::format;

use biblioteca::interfaz::ModoInterrupcion;
use controlador::pci::Vectores;
use controlador::pci::dma::Coherente;
use controlador::{Con, Fallo};

use crate::anillos::{COMPLETADOS, Completados, DESCRIPTORES, Envios, Memoria, Recepcion};
use crate::bnxt::{Bnxt, Fase};
use crate::hwrm::Peticion;
use crate::regs::*;

const MAX_VECTORES: u32 = 8;

pub struct Cola {
    /// El que escribe el aviso del vector: de completado (fase 4) o de avisos.
    pub principal: Completados,
    /// Desde la fase 5: el completado de recepción y el de envío.
    pub cq: Option<[Completados; 2]>,
    /// La marca que acompaña al rearme de cada uno (fase 7).
    pub marca: [u32; 2],
    pub envios: Envios,
    pub recepcion: Recepcion,
    pub estadisticas: Coherente,
    pub estadistica: Option<u32>,
    pub grupo: Option<u16>,
    /// Hasta dónde había enviado en la revisión anterior.
    pub visto: u32,
    pub quieta: u32,
}

impl Bnxt {
    /// Lo que mide el bloque de contadores que escribe el chip.
    fn largo_estadisticas(&self) -> u16 {
        match self.fase {
            Fase::P4 => 160,
            Fase::P5 => 168,
            Fase::P7 => 176,
        }
    }

    fn cuantas_colas(&self) -> u32 {
        let por_vector = if self.fase == Fase::P4 { 1 } else { 2 };
        let grupos = if self.fase == Fase::P4 { self.max_grupos } else { MAX_VECTORES };
        MAX_VECTORES
            .min(u32::from(self.max_tx))
            .min(u32::from(self.max_rx))
            .min(u32::from(self.max_cq) / por_vector)
            .min(self.max_stat)
            .min(grupos)
            .max(1)
    }

    /// Aparta para esta función las colas que va a usar.
    fn apartar(&mut self, n: u16) {
        let p4 = self.fase == Fase::P4;
        let cq = if p4 { n } else { n.saturating_mul(2) };
        let grupos = if p4 { n } else { 0 };
        let p = if self.vf {
            let mut p = Peticion::nueva(FUNC_VF_CFG, 72);
            let incluye = 0x10 | 0x20 | 0x40 | 0x80 | 0x200 | 0x400 | if p4 { 0x800 } else { 0 };
            p.u32(16, incluye).u16(36, 1).u16(38, cq).u16(40, n).u16(42, n).u16(46, 1).u16(48, n).u16(50, grupos);
            p
        } else {
            let mut p = Peticion::nueva(FUNC_CFG, 160);
            let incluye = 0x4 | 0x8 | 0x10 | 0x20 | 0x80 | 0x100 | 0x20_0000 | if p4 { 0x8_0000 } else { 0 };
            p.u16(16, 0xffff).u16(18, n).u32(24, incluye).u16(32, 1).u16(34, cq).u16(36, n).u16(38, n);
            p.u16(42, 1).u16(44, n).u16(46, grupos);
            p
        };
        if let Err(f) = self.hwrm.enviar(p) {
            self.diario.avisar(format!("al apartar las colas (se sigue con las asignadas): {}", f));
        }
    }

    fn pedir_anillo(&mut self, tipo: u8, mem: &Memoria, largo: u32, indice: u16, mut p: Peticion) -> Result<u16, Fallo> {
        let (tabla, niveles, pagina) = mem.para_el_firmware();
        p.u8(20, tipo).u64(24, tabla).u8(36, pagina).u8(37, niveles).u32(40, largo).u16(44, indice);
        let r = self.hwrm.enviar(p)?;
        Ok(r.u16(8))
    }

    /// Crea la cola `i` y la guarda; a medias también, para que `bajar` libere
    /// lo que se llegó a pedir.
    fn crear_cola(&mut self, i: u16) -> Result<(), Fallo> {
        let p4 = self.fase == Fase::P4;
        let mut cola = Cola {
            principal: Completados::nuevos(&self.dma)?,
            cq: if p4 { None } else { Some([Completados::nuevos(&self.dma)?, Completados::nuevos(&self.dma)?]) },
            marca: [0; 2],
            envios: Envios::nuevos(&self.dma)?,
            recepcion: Recepcion::nueva(&self.dma, self.mtu)?,
            estadisticas: self.dma.coherente(4096).con("los contadores de una cola")?,
            estadistica: None,
            grupo: None,
            visto: 0,
            quieta: 0,
        };
        let hecho = self.pedir_cola(i, &mut cola);
        self.colas.push(cola);
        hecho
    }

    fn pedir_cola(&mut self, i: u16, cola: &mut Cola) -> Result<(), Fallo> {
        let largo = self.largo_estadisticas();
        let mut p = Peticion::nueva(STAT_CTX_ALLOC, 48);
        p.u64(16, cola.estadisticas.bus()).u32(24, 1000).u16(30, largo);
        let stat = self.hwrm.enviar(p)?.u32(8);
        cola.estadistica = Some(stat);
        let mut p = Peticion::nueva(RING_ALLOC, 96);
        p.u8(76, INT_MSIX);
        let tipo = if self.fase == Fase::P4 { ANILLO_CQ } else { ANILLO_NQ };
        cola.principal.id = self.pedir_anillo(tipo, &cola.principal.mem, COMPLETADOS, i, p)?;
        let nq = cola.principal.id;
        if let Some(cq) = &mut cola.cq {
            for (tipo, c) in cq.iter_mut().enumerate() {
                let mut p = Peticion::nueva(RING_ALLOC, 96);
                // El identificador que vuelve en los avisos: clase y número.
                p.u32(16, ANILLO_CON_NQ).u16(54, nq).u64(80, (tipo as u64) << 24 | u64::from(i));
                c.id = self.pedir_anillo(ANILLO_CQ, &c.mem, COMPLETADOS, i, p)?;
            }
        }
        let (cq_rx, cq_tx) = match &cola.cq {
            Some([rx, tx]) => (rx.id, tx.id),
            None => (nq, nq),
        };
        let mut p = Peticion::nueva(RING_ALLOC, 96);
        p.u16(46, cq_tx).u16(48, self.cola_tx).u32(64, stat);
        cola.envios.id = self.pedir_anillo(ANILLO_TX, &cola.envios.mem, DESCRIPTORES, i, p)?;
        let mut p = Peticion::nueva(RING_ALLOC, 96);
        if self.fase != Fase::P4 {
            p.u32(16, ANILLO_CON_NQ | ANILLO_CON_BUFER).u16(50, cola.recepcion.largo as u16).u16(54, nq).u32(64, stat);
        }
        cola.recepcion.id = self.pedir_anillo(ANILLO_RX, &cola.recepcion.mem, DESCRIPTORES, i, p)?;
        if self.fase == Fase::P4 {
            let mut p = Peticion::nueva(RING_GRP_ALLOC, 24);
            p.u16(16, nq).u16(18, cola.recepcion.id).u16(20, 0xffff).u16(22, stat as u16);
            cola.grupo = Some(self.hwrm.enviar(p)?.u32(8) as u16);
        }
        Ok(())
    }

    /// Pide vectores y colas y deja la recepción andando.
    pub fn levantar(&mut self) -> Result<(), Fallo> {
        if self.vectores.is_none() {
            let quiere = self.cuantas_colas();
            let v = Vectores::pedir_de(&self.aparato, &self.avisos, 0, quiere, 1, &[ModoInterrupcion::MsiX])?;
            self.vectores = Some(v);
        }
        let n = self.vectores.as_ref().map_or(1, |v| v.cantidad()).min(self.cuantas_colas()) as u16;
        self.apartar(n);
        for i in 0..n {
            self.crear_cola(i)?;
        }
        self.avisar_por_la_primera()?;
        self.armar_recepcion()?;
        for i in 0..self.colas.len() {
            self.cebar(i);
        }
        self.reinicio_pedido = false;
        self.revisar_puerto();
        Ok(())
    }

    /// Los avisos del firmware van al anillo principal del primer vector.
    fn avisar_por_la_primera(&mut self) -> Result<(), Fallo> {
        let Some(id) = self.colas.first().map(|c| c.principal.id) else { return Ok(()) };
        let p = if self.vf {
            let mut p = Peticion::nueva(FUNC_VF_CFG, 72);
            p.u32(16, 0x4).u16(24, id);
            p
        } else {
            let mut p = Peticion::nueva(FUNC_CFG, 160);
            p.u16(16, 0xffff).u32(24, 0x4000).u16(80, id);
            p
        };
        self.hwrm.enviar(p)?;
        Ok(())
    }

    fn soltar_anillo(&mut self, tipo: u8, id: u16) {
        if id == 0xffff {
            return;
        }
        let mut p = Peticion::nueva(RING_FREE, 32);
        p.u8(16, tipo).u16(18, id);
        self.soltar(p);
    }

    /// Una orden para deshacer; con el firmware mudo no se insiste.
    pub fn soltar(&mut self, p: Peticion) {
        if self.hwrm.mudo || self.ausente {
            return;
        }
        if let Err(f) = self.hwrm.enviar(p) {
            self.diario.avisar(format!("al liberar: {}", f));
        }
    }

    /// Deshace el VNIC y las colas.
    pub fn bajar(&mut self) {
        self.desarmar_recepcion();
        self.guardar_contadores();
        while let Some(cola) = self.colas.pop() {
            if let Some(g) = cola.grupo {
                let mut p = Peticion::nueva(RING_GRP_FREE, 24);
                p.u32(16, u32::from(g));
                self.soltar(p);
            }
            self.soltar_anillo(ANILLO_RX, cola.recepcion.id);
            self.soltar_anillo(ANILLO_TX, cola.envios.id);
            if let Some(cq) = &cola.cq {
                for c in cq {
                    self.soltar_anillo(ANILLO_CQ, c.id);
                }
            }
            let tipo = if self.fase == Fase::P4 { ANILLO_CQ } else { ANILLO_NQ };
            self.soltar_anillo(tipo, cola.principal.id);
            if let Some(s) = cola.estadistica {
                let mut p = Peticion::nueva(STAT_CTX_FREE, 24);
                p.u32(16, s);
                self.soltar(p);
            }
            // Si el firmware no confirmó, el chip puede seguir escribiendo en
            // esta memoria: no se devuelve.
            if self.hwrm.mudo && !self.ausente {
                core::mem::forget(cola);
            }
        }
    }
}
