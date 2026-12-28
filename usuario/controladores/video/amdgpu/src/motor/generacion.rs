//! Lo que las piezas compartidas preguntan (`gpu::generacion::Generacion`),
//! contestado con las tablas de este módulo.

use super::acceso::Acceso;
use super::dorados;
use super::gfx;
use super::hubs::{Hub, hub};
use super::nbio::Puente;
use super::paquetes;
use super::perfil::{Gen, Perfil};
use super::sdma;
use super::tablas::gc;
use crate::gmc::v9::concentrador::{Vaciado, Video};
use crate::gmc::v9::gart::{PTE_EJECUTAR, PTE_ESCRIBIR, PTE_ESPIADA, PTE_GART, PTE_HOJA, PTE_LEER, PTE_SISTEMA, PTE_VALIDA};
use crate::gpu::anillo::{AnilloMotor, CAMPANA_COMPUTO, CAMPANA_GRAFICOS};
use crate::gpu::generacion::{Aviso, Generacion, Mapa, Parte, Trabajo, aviso_soc15};
use crate::gpu::paquetes::*;
use crate::gpu::registros::{HDP_BASE, HDP_BASE_ALTA, HDP_VARIOS, invalidar_hdp, vaciar_hdp};
use crate::ih::v4::{self as ih, Entrada};
use crate::interfaz::{Anillo, Falla, Motor, R, Registros};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;
use core::fmt::Write;

/// En RDNA 4, toda entrada que ya es una página lo dice en este bit.
const PTE_ES_PAGINA: u64 = 1 << 63;
/// RDNA 3 y 4: el motor gráfico avisa como un cliente aparte.
const CLIENTE_GRAFICO: u8 = 0x0a;
/// La segunda instancia del SDMA antes de RDNA 3.
const CLIENTE_SDMA1: u8 = 0x09;
const FALLO_GRAFICO: u8 = 0;
const FIN_DE_COPIAS: u8 = 49;

pub struct General {
    pub perfil: Perfil,
    pub puente: Puente,
    general: Hub,
    grafico: Hub,
    /// En RDNA 3 y 4 el concentrador gráfico no contesta hasta que el RLC ha
    /// repartido el microcódigo.
    abierto: Cell<bool>,
}

impl General {
    pub fn nueva(perfil: Perfil) -> R<General> {
        Ok(General {
            puente: Puente::de(&perfil)?,
            general: hub(&perfil, Parte::General)?,
            grafico: hub(&perfil, Parte::Grafico)?,
            abierto: Cell::new(perfil.gen_ < Gen::G11),
            perfil,
        })
    }

    /// El motor gráfico ya contesta (o dejó de hacerlo).
    pub fn abrir_grafico(&self, si: bool) {
        self.abierto.set(si || self.perfil.gen_ < Gen::G11);
    }

    pub fn acceso<'a>(&self, regs: &'a dyn Registros) -> Acceso<'a> {
        Acceso { regs, gen_: self.perfil.gen_ }
    }

    fn hub(&self, parte: Parte) -> &Hub {
        match parte {
            Parte::General => &self.general,
            Parte::Grafico => &self.grafico,
        }
    }
}

impl Generacion for General {
    fn video(&self, regs: &dyn Registros) -> R<Video> {
        self.general.video(regs)
    }

    fn preparar_bus(&self, regs: &dyn Registros, video: &Video) {
        self.puente.preparar(regs);
        dorados::memoria(regs, &self.perfil);
        if matches!(self.perfil.hdp, (4, _, _) | (5, 0, _)) {
            HDP_VARIOS.cambiar(regs, 1, 1);
        }
        if self.perfil.hdp.0 == 4 {
            HDP_BASE.escribir(regs, (video.desde >> 8) as u32);
            HDP_BASE_ALTA.escribir(regs, (video.desde >> 40) as u32);
        }
        self.vaciar_hdp(regs);
        self.invalidar_hdp(regs);
    }

    fn programar(&self, regs: &dyn Registros, parte: Parte, mapa: &Mapa) -> R<()> {
        if parte == Parte::Grafico && !self.abierto.get() {
            return Err(Falla::nueva("el motor gráfico no tiene todavía su microcódigo"));
        }
        self.hub(parte).programar(regs, mapa)
    }

    fn vaciar(&self, regs: &dyn Registros, parte: Parte, vmid: u32, modo: Vaciado) -> R<()> {
        self.hub(parte).vaciar(regs, vmid, modo)
    }

    fn fijar_tabla(&self, regs: &dyn Registros, parte: Parte, vmid: u32, fisica: u64) {
        self.hub(parte).fijar_tabla(regs, vmid, fisica);
    }

    fn quitar_tabla(&self, regs: &dyn Registros, parte: Parte, vmid: u32) {
        self.hub(parte).quitar_tabla(regs, vmid);
    }

    fn tomar_estado_fallo(&self, regs: &dyn Registros, parte: Parte) -> u32 {
        self.hub(parte).tomar_estado_fallo(regs)
    }

    fn informe(&self, regs: &dyn Registros, parte: Parte) -> String {
        self.hub(parte).informe(regs)
    }

    fn vaciar_hdp(&self, regs: &dyn Registros) {
        vaciar_hdp(regs);
    }

    /// Desde HDP 5.2 no hay caché de lectura que descartar.
    fn invalidar_hdp(&self, regs: &dyn Registros) {
        if (self.perfil.hdp.0, self.perfil.hdp.1) < (5, 2) {
            invalidar_hdp(regs);
        }
    }

    fn pte_gart(&self) -> u64 {
        const COMUN: u64 = PTE_VALIDA | PTE_SISTEMA | PTE_ESPIADA | PTE_EJECUTAR | PTE_LEER | PTE_ESCRIBIR;
        // Sin caché (tipo de memoria 3), que cada generación pone en otros bits.
        match self.perfil.gen_ {
            Gen::G9 => PTE_GART,
            Gen::G10 | Gen::G103 | Gen::G11 => COMUN | 3 << 48,
            Gen::G12 => COMUN | 3 << 54 | PTE_ES_PAGINA,
        }
    }

    fn pte(&self, pte: u64) -> u64 {
        if self.perfil.gen_ == Gen::G12 { pte | PTE_ES_PAGINA } else { pte }
    }

    /// Una página que falta, no una tabla rota, como en Renoir (E-208).
    fn pte_vacia(&self, nivel: u32) -> u64 {
        match (self.perfil.gen_, nivel) {
            (Gen::G12, 0) => PTE_EJECUTAR | PTE_ES_PAGINA,
            (Gen::G12, _) => PTE_ES_PAGINA,
            (_, 0) => PTE_EJECUTAR,
            _ => PTE_HOJA,
        }
    }

    fn campana(&self, motor: Motor) -> u32 {
        match motor {
            Motor::Graficos => CAMPANA_GRAFICOS,
            Motor::Computo => CAMPANA_COMPUTO,
            Motor::Copias => sdma::campanas(&self.perfil).0,
        }
    }

    fn cerrar(&self, v: &mut Vec<u32>, motor: Motor, direccion: u64, valor: u64) {
        match (motor, self.perfil.gen_) {
            (Motor::Copias, g) => paquetes::valla_copias(v, g, direccion, valor),
            (_, Gen::G9) => pm4_valla(v, direccion, valor),
            (_, g) => paquetes::valla(v, g, direccion, valor),
        }
    }

    fn trabajo(&self, v: &mut Vec<u32>, t: &Trabajo) {
        let v9 = self.perfil.gen_ == Gen::G9;
        if t.motor == Motor::Copias {
            if !v9 {
                paquetes::caches_copias(v);
            }
            sdma_ib(v, t.puesto, t.ib, t.palabras, t.vmid);
            return;
        }
        let grafico = t.motor == Motor::Graficos;
        pm4_esperar(v, t.valla, t.anterior as u32, grafico);
        if v9 {
            pm4_tomar_memoria(v);
        } else {
            paquetes::tomar_memoria(v);
        }
        if grafico {
            pm4_sincronizar_pfp(v);
            pm4_contexto(v);
        }
        pm4_ib(v, t.ib, t.palabras, t.vmid, grafico);
    }

    /// Desde RDNA 3 no hay dos búferes de constantes que alternar.
    fn tras_valla(&self, v: &mut Vec<u32>) {
        if self.perfil.gen_ < Gen::G11 {
            pm4_cambiar_bufer(v);
        }
    }

    fn volcado(&self, regs: &dyn Registros, anillo: &AnilloMotor) -> String {
        let (escrito, leido) = anillo.punteros();
        let mut s = format!("Estado: {}; escrito {escrito:#x}, leído {leido:#x}; ", anillo.informe());
        let a = self.acceso(regs);
        if anillo.motor() == Motor::Copias {
            let copiador = sdma::Copiador::nuevo(a, &self.perfil, anillo.instancia());
            for (nombre, r) in [
                ("SDMA0_STATUS_REG", gc::SDMA0_STATUS_REG),
                ("SDMA0_F32_CNTL", gc::SDMA0_F32_CNTL),
                ("SDMA0_MCU_CNTL", gc::SDMA0_MCU_CNTL),
                ("SDMA0_GFX_RB_CNTL", gc::SDMA0_GFX_RB_CNTL),
                ("SDMA0_GFX_IB_CNTL", gc::SDMA0_GFX_IB_CNTL),
                ("SDMA0_GFX_RB_RPTR", gc::SDMA0_GFX_RB_RPTR),
                ("SDMA0_GFX_RB_WPTR", gc::SDMA0_GFX_RB_WPTR),
            ] {
                if r.existe(a.gen_) {
                    let _ = write!(s, "{nombre}={:#x} ", copiador.leer(r));
                }
            }
        } else {
            s += &gfx::estado(&a);
        }
        // Dónde se quedó leyendo: el SDMA cuenta en bytes.
        let palabra = if anillo.motor() == Motor::Copias { leido / 4 } else { leido };
        let _ = write!(s, "; anillo desde ocho palabras antes: {:x?}", anillo.alrededor(palabra));
        s
    }

    fn aviso(&self, e: &Entrada) -> Aviso {
        if self.perfil.gen_ < Gen::G11 {
            if (e.cliente, e.fuente) == (CLIENTE_SDMA1, ih::SDMA_AVISO) {
                return Aviso::Fin(Motor::Copias);
            }
            return aviso_soc15(e);
        }
        match (e.cliente, e.fuente) {
            (CLIENTE_GRAFICO, FALLO_GRAFICO) => Aviso::Fallo(Parte::Grafico),
            (CLIENTE_GRAFICO, FIN_DE_COPIAS) => Aviso::Fin(Motor::Copias),
            // Estos números, en la tabla nueva, son de otros bloques.
            (ih::CLIENTE_SDMA0 | ih::CLIENTE_GFXHUB, _) => Aviso::Otro,
            _ => aviso_soc15(e),
        }
    }
}
