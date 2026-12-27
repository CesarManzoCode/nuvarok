//! DisplayPort MST en Haswell y Broadwell: un concentrador en un puerto DDI y
//! cada monitor en su tubería, con sus ranuras de tiempo del mismo enlace.
//!
//! El protocolo con los concentradores es de `pantalla::mst`; aquí está lo de
//! la gráfica: el transcodificador en modo MST, su unidad de transferencia (las
//! ranuras), el aviso de cambio de tabla (ACT) y el enlace, que se entrena con
//! el primer monitor y se apaga con el último.
//!
//! Cada monitor es un conector aparte (`EstadoConector::rama`). Los que se van
//! quedan marcados y su número no se vuelve a usar.

use alloc::boxed::Box;
use alloc::format;
use alloc::vec::Vec;

use controlador::familias::video::tipos::Modo;
use controlador::{Fallo, espera};
use pantalla::enlace::{self, Capacidades, Enlace};
use pantalla::mst::{self, Red};

use super::dp::{DdiDp, preparar_ddi};
use super::{Conector, Pantalla, Puesta, modeset, planos, superpuesto, tiempos};
use crate::chip::Plataforma;
use crate::mmio::Mmio;

const DP_TP_STATUS: usize = 0x6_4044;
const ACT_MANDADO: u32 = 1 << 24;
const TRANS_DDI: usize = 0x400;
const TRANS_CLK_SEL: usize = 0x4_6140;
const PIPE_MISC: usize = 0x7_0030;
const WM_LINETIME: usize = 0x4_5270;
const CON_RANURAS: u32 = 1 << 8;
const MODO_MST: u32 = 3 << 24;

/// Lo que cuelga de un conector con MST.
pub(super) struct Mst {
    red: Red,
    capacidades: Capacidades,
    /// El enlace entrenado; `None` sin ningún monitor encendido.
    enlace: Option<Enlace>,
    /// Los flujos, en el orden de sus ranuras.
    flujos: Vec<Flujo>,
}

#[derive(Clone)]
struct Flujo {
    conector: usize,
    canal: u8,
    ranuras: u8,
}

/// Un monitor de la red.
#[derive(Clone, Debug)]
pub(super) struct Rama {
    pub padre: usize,
    pub camino: Vec<u8>,
}

struct Plan {
    enlace: Enlace,
    bpp: u32,
    pbn: u16,
    ranuras: u8,
}

impl Mst {
    fn ocupadas(&self, menos: usize) -> u32 {
        self.flujos.iter().filter(|f| f.conector != menos).map(|f| u32::from(f.ranuras)).sum()
    }

    /// La primera ranura de un flujo nuevo: la 0 es de la cabecera.
    fn siguiente(&self) -> u8 {
        1u8.saturating_add(self.flujos.iter().map(|f| f.ranuras).fold(0, u8::saturating_add))
    }
}

impl Pantalla {
    /// Si el conector puede tener un concentrador MST detrás: un DisplayPort
    /// externo en un DDI que no sea el A de Haswell o Broadwell.
    fn admite_mst(&self, i: usize) -> bool {
        let s = &self.conectores[i].salida;
        matches!(self.chip.plataforma, Plataforma::Haswell | Plataforma::Broadwell)
            && self.conectores[i].rama.is_none()
            && s.dp
            && !s.interna()
            && s.letra != 0
            && s.aux.is_some()
    }

    pub fn hay_mst(&self) -> bool {
        (0..self.conectores.len()).any(|i| self.admite_mst(i))
    }

    /// Mira los puertos que pueden tener concentrador: abre su red al
    /// enchufarlo, la quita al sacarlo y sigue sus avisos.
    pub(super) fn vigilar_redes(&mut self, regs: &Mmio) {
        for i in 0..self.conectores.len() {
            if !self.admite_mst(i) {
                continue;
            }
            if !self.cables.conectada(regs, &self.conectores[i].salida) {
                if self.conectores[i].mst.is_some() {
                    self.quitar_red(regs, i);
                }
                self.conectores[i].mirado = false;
                continue;
            }
            if !self.conectores[i].mirado {
                self.conectores[i].mirado = true;
                if let Err(f) = self.abrir_red(regs, i) {
                    self.ultimo_fallo = Some(format!("MST en el conector {}: {}", i, f.texto));
                }
                continue;
            }
            let Some(canal) = self.conectores[i].salida.aux else { continue };
            let mut aux = self.cables.aux(regs, canal);
            let Some(m) = self.conectores[i].mst.as_mut() else { continue };
            match m.red.atender(&mut aux) {
                Ok(true) => self.repasar_ramas(regs, i),
                Ok(false) => {}
                Err(f) => self.ultimo_fallo = Some(format!("MST en el conector {}: {}", i, f.texto)),
            }
        }
    }

    fn abrir_red(&mut self, regs: &Mmio, i: usize) -> Result<(), Fallo> {
        let Some(canal) = self.conectores[i].salida.aux else { return Ok(()) };
        let mut aux = self.cables.aux(regs, canal);
        let capacidades = Capacidades::leer(&mut aux, false)?;
        if !capacidades.mst {
            return Ok(());
        }
        // Lo que el puerto muestre en un solo flujo se apaga antes de pasar el
        // concentrador a varios.
        self.apagar(regs, i)?;
        let red = Red::abrir(&mut aux)?;
        self.conectores[i].mst = Some(Box::new(Mst { red, capacidades, enlace: None, flujos: Vec::new() }));
        self.repasar_ramas(regs, i);
        Ok(())
    }

    /// Ajusta los conectores a los monitores que hay en la red.
    fn repasar_ramas(&mut self, regs: &Mmio, padre: usize) {
        let caminos: Vec<Vec<u8>> =
            self.conectores[padre].mst.as_ref().map_or_else(Vec::new, |m| m.red.monitores().map(|p| p.camino.clone()).collect());
        for i in 0..self.conectores.len() {
            let se_fue = !self.conectores[i].muerto
                && self.conectores[i].rama.as_ref().is_some_and(|r| r.padre == padre && !caminos.contains(&r.camino));
            if se_fue {
                if let Err(f) = self.apagar(regs, i) {
                    self.ultimo_fallo = Some(format!("MST: al quitar el conector {}: {}", i, f.texto));
                }
                self.conectores[i].muerto = true;
            }
        }
        for camino in caminos {
            let esta = self
                .conectores
                .iter()
                .any(|c| !c.muerto && c.rama.as_ref().is_some_and(|r| r.padre == padre && r.camino == camino));
            if !esta {
                let salida = self.conectores[padre].salida.clone();
                self.conectores.push(Conector {
                    salida,
                    panel: None,
                    dsi: None,
                    nativo: None,
                    rama: Some(Rama { padre, camino }),
                    mst: None,
                    mirado: false,
                    muerto: false,
                });
                self.puestas.push(None);
                self.cambiados.push(false);
            }
        }
    }

    /// El concentrador ya no está: se apagan sus monitores y el enlace.
    fn quitar_red(&mut self, regs: &Mmio, padre: usize) {
        for i in 0..self.conectores.len() {
            if !self.conectores[i].muerto && self.conectores[i].rama.as_ref().is_some_and(|r| r.padre == padre) {
                if let Err(f) = self.apagar(regs, i) {
                    self.ultimo_fallo = Some(format!("MST: al quitar el conector {}: {}", i, f.texto));
                }
                self.conectores[i].muerto = true;
            }
        }
        self.conectores[padre].mst = None;
    }

    /// Vuelve el puerto a un solo flujo (para devolver la pantalla).
    pub(super) fn cerrar_redes(&mut self, regs: &Mmio) -> Vec<Fallo> {
        let mut fallos = Vec::new();
        for i in 0..self.conectores.len() {
            if self.conectores[i].mst.is_none() {
                continue;
            }
            for r in 0..self.conectores.len() {
                if self.conectores[r].rama.as_ref().is_some_and(|x| x.padre == i) {
                    if let Err(f) = self.apagar(regs, r) {
                        fallos.push(f);
                    }
                    self.conectores[r].muerto = true;
                }
            }
            if let (Some(m), Some(canal)) = (self.conectores[i].mst.take(), self.conectores[i].salida.aux)
                && let Err(f) = m.red.cerrar(&mut self.cables.aux(regs, canal))
            {
                fallos.push(f);
            }
            self.conectores[i].mirado = false;
        }
        fallos
    }

    /// Tras dormir, el concentrador olvidó todo: se abre la red otra vez.
    pub(super) fn reanudar_redes(&mut self, regs: &Mmio) -> Vec<Fallo> {
        let mut fallos = Vec::new();
        for i in 0..self.conectores.len() {
            let Some(canal) = self.conectores[i].salida.aux else { continue };
            let Some(m) = self.conectores[i].mst.as_mut() else { continue };
            m.enlace = None;
            m.flujos.clear();
            match Red::abrir(&mut self.cables.aux(regs, canal)) {
                Ok(red) => {
                    m.red = red;
                    self.repasar_ramas(regs, i);
                }
                Err(f) => fallos.push(f),
            }
        }
        fallos
    }

    pub(super) fn edid_de_rama(&mut self, regs: &Mmio, i: usize) -> Result<Vec<u8>, Fallo> {
        let rama = self.conectores[i].rama.clone().ok_or_else(|| Fallo::protocolo("no es una rama MST"))?;
        let canal = self.conectores[rama.padre].salida.aux.ok_or_else(|| Fallo::protocolo("MST sin canal AUX"))?;
        let mut aux = self.cables.aux(regs, canal);
        let m = self.conectores[rama.padre].mst.as_mut().ok_or_else(|| Fallo::protocolo("la red MST ya no está"))?;
        m.red.edid(&mut aux, &rama.camino)
    }

    fn plan_de_flujo(&self, regs: &Mmio, i: usize, modo: &Modo) -> Result<Plan, Fallo> {
        let rama = self.conectores[i].rama.as_ref().ok_or_else(|| Fallo::protocolo("no es una rama MST"))?;
        let padre = &self.conectores[rama.padre];
        let m = padre.mst.as_ref().ok_or_else(|| Fallo::protocolo("la red MST ya no está"))?;
        let limites = self.limites(regs, &padre.salida);
        // El enlace va al máximo: lo comparten todos los monitores.
        let enlace = match m.enlace {
            Some(e) => e,
            None => {
                let velocidad = m
                    .capacidades
                    .velocidades
                    .iter()
                    .copied()
                    .find(|v| v.simbolo_khz <= limites.simbolo_khz)
                    .ok_or_else(|| Fallo::no_soportado("ninguna velocidad del concentrador en este puerto"))?;
                Enlace { carriles: m.capacidades.carriles.min(limites.carriles).max(1), velocidad, fec: false }
            }
        };
        let paso = (4 / enlace.carriles.max(1)).max(1);
        for bpp in [24, 18] {
            let pbn = mst::ancho(modo.reloj_khz, bpp * 16);
            let Some(ranuras) = mst::ranuras(pbn, &enlace).map(|r| r.next_multiple_of(paso)) else { continue };
            if m.ocupadas(i) + u32::from(ranuras) <= u32::from(mst::RANURAS) {
                return Ok(Plan { enlace, bpp, pbn, ranuras });
            }
        }
        Err(Fallo::no_soportado(&format!(
            "{} kHz no caben en lo que queda del enlace MST ({} de 63 ranuras ocupadas)",
            modo.reloj_khz,
            m.ocupadas(i)
        )))
    }

    /// Si el modo cabe en el enlace junto a lo que ya hay.
    pub(super) fn comprobar_flujo(&self, regs: &Mmio, i: usize, modo: &Modo) -> Result<(), Fallo> {
        self.plan_de_flujo(regs, i, modo).map(|_| ())
    }

    /// Enciende el monitor de una rama en una tubería libre.
    pub(super) fn encender_flujo(&mut self, regs: &Mmio, i: usize, modo: Modo, fuente: (u32, u32)) -> Result<(), Fallo> {
        let plan = self.plan_de_flujo(regs, i, &modo)?;
        self.apagar(regs, i)?;
        let t = self.tuberia_libre(i)?;
        let rama = self.conectores[i].rama.clone().ok_or_else(|| Fallo::protocolo("no es una rama MST"))?;
        let salida = self.conectores[rama.padre].salida.clone();
        let canal_aux = salida.aux.ok_or_else(|| Fallo::protocolo("MST sin canal AUX"))?;
        let mut aux = self.cables.aux(regs, canal_aux);
        let chip = self.chip;
        let puerto = usize::from(salida.letra);
        let m = self.conectores[rama.padre].mst.as_mut().ok_or_else(|| Fallo::protocolo("la red MST ya no está"))?;

        if m.enlace.is_none() {
            preparar_ddi(&chip, regs, salida.letra, false, false, salida.nivel_hdmi);
            let mut ddi = DdiDp::nuevo(regs, salida.letra, salida.carriles_invertidos);
            ddi.mst = true;
            enlace::despertar(&mut aux)?;
            enlace::entrenar_uno(&mut aux, &mut ddi, &m.capacidades, &plan.enlace)?;
            m.enlace = Some(plan.enlace);
        }
        m.red.energia(&mut aux, &rama.camino, true)?;

        // El canal de un flujo es el de su tubería (de 1 en adelante).
        let canal = t as u8 + 1;
        let desde = m.siguiente();
        self.cambiados[i] = true;

        regs.escribir(TRANS_CLK_SEL + 4 * t, (puerto as u32 + 1) << 29);
        tiempos::fijar_fuente(regs, &chip, t, fuente.0, fuente.1);
        let tramado = plan.bpp == 18;
        if chip.plataforma == Plataforma::Broadwell {
            regs.escribir(PIPE_MISC + 0x1000 * t, if tramado { 2 << 5 | 1 << 4 } else { 0 });
        }
        let (datos, l) = modeset::repartos(
            modo.reloj_khz,
            plan.bpp,
            plan.enlace.velocidad.simbolo_khz,
            u32::from(plan.enlace.carriles),
        );
        let base = modeset::bloque(&chip, t);
        regs.escribir(base + 0x30, u32::from(plan.ranuras.saturating_sub(1)) << 25 | datos.0);
        regs.escribir(base + 0x34, datos.1);
        regs.escribir(base + 0x40, l.0);
        regs.escribir(base + 0x44, l.1);
        tiempos::escribir(regs, base, &modo);
        tiempos::corrimiento(regs, base, &modo, false);
        planos::ajustar(&chip, regs, t, fuente, (modo.ancho, modo.alto));
        planos::apagar(&chip, regs, t);
        let reg = modeset::conf(&chip, t);
        let valor = if tramado && chip.plataforma == Plataforma::Haswell { 1 << 4 } else { 0 };
        regs.escribir(reg, valor);
        let linea = (u64::from(modo.h_total) * 8000 / u64::from(modo.reloj_khz.max(1))).min(0x1ff);
        regs.escribir(WM_LINETIME + 4 * t, linea as u32);
        modeset::marcas(&chip, regs, t, &modo, planos::lado_cursor(&chip));
        modeset::msa(regs, base, plan.bpp);

        let mut ctl = 1u32 << 31 | (puerto as u32) << 28 | MODO_MST | if tramado { 2 << 20 } else { 0 };
        ctl |= if modo.v_positivo { 1 << 17 } else { 0 } | if modo.h_positivo { 1 << 16 } else { 0 };
        ctl |= u32::from(plan.enlace.carriles.saturating_sub(1)) << 1;
        regs.escribir(base + TRANS_DDI, ctl);

        m.flujos.push(Flujo { conector: i, canal, ranuras: plan.ranuras });
        let r = (|| -> Result<(), Fallo> {
            mst::repartir(&mut aux, canal, desde, plan.ranuras)?;
            let estado = DP_TP_STATUS + 0x100 * puerto;
            regs.gt_escribir(estado, ACT_MANDADO);
            regs.cambiar(base + TRANS_DDI, 0, CON_RANURAS);
            espera::bits("el cambio de tabla (ACT)", 10_000, ACT_MANDADO, ACT_MANDADO, || regs.gt_leer(estado))?;
            mst::esperar_cambio(&mut aux)?;
            m.red.reservar_camino(&mut aux, &rama.camino, canal, plan.pbn, true)?;
            regs.escribir(reg, valor | tiempos::PIPECONF_ENCENDER);
            regs.esperar("que arranque la tubería", reg, tiempos::PIPECONF_ENCENDIDA, tiempos::PIPECONF_ENCENDIDA, 100_000)
        })();
        self.puestas[i] = Some(Puesta { tuberia: t, trans: t, modo, fuente, imagen: None, cursor: None, posicion: (0, 0), encima: None, matriz: None });
        if let Err(f) = r {
            let mut texto = format!("no se pudo encender {}×{} por MST: {}", modo.ancho, modo.alto, f.texto);
            if let Err(a) = self.apagar(regs, i) {
                texto.push_str(&format!("; y al apagar: {}", a.texto));
            }
            return Err(Fallo::protocolo(texto));
        }
        Ok(())
    }

    /// Apaga el flujo de una rama: la tubería, sus ranuras, y el enlace si era
    /// el último. Lo que el concentrador no conteste (porque se fue) no impide
    /// apagar la gráfica.
    pub(super) fn apagar_flujo(&mut self, regs: &Mmio, i: usize, p: &Puesta) -> Result<(), Fallo> {
        let rama = self.conectores[i].rama.clone().ok_or_else(|| Fallo::protocolo("no es una rama MST"))?;
        let salida = self.conectores[rama.padre].salida.clone();
        let canal_aux = salida.aux.ok_or_else(|| Fallo::protocolo("MST sin canal AUX"))?;
        let mut aux = self.cables.aux(regs, canal_aux);
        let chip = self.chip;
        let (t, puerto) = (p.tuberia, usize::from(salida.letra));

        planos::apagar(&chip, regs, t);
        planos::quitar_cursor(&chip, regs, t);
        superpuesto::apagar(&chip, regs, t);
        let reg = modeset::conf(&chip, t);
        regs.cambiar(reg, tiempos::PIPECONF_ENCENDER, 0);
        let parada = regs.esperar("que se detenga la tubería", reg, tiempos::PIPECONF_ENCENDIDA, 0, 100_000);
        planos::ajustar(&chip, regs, t, (0, 0), (0, 0));

        let base = modeset::bloque(&chip, t);
        let Some(m) = self.conectores[rama.padre].mst.as_mut() else { return parada };
        let mut fallo = None;
        if let Some(n) = m.flujos.iter().position(|f| f.conector == i) {
            let flujo = m.flujos.remove(n);
            let desde = 1u8.saturating_add(m.flujos.iter().take(n).map(|f| f.ranuras).fold(0, u8::saturating_add));
            let _ = m.red.reservar_camino(&mut aux, &rama.camino, flujo.canal, 0, false);
            let _ = mst::repartir(&mut aux, flujo.canal, desde, 0);
            let estado = DP_TP_STATUS + 0x100 * puerto;
            regs.gt_escribir(estado, ACT_MANDADO);
            regs.cambiar(base + TRANS_DDI, CON_RANURAS, 0);
            if let Err(f) = espera::bits("el cambio de tabla (ACT)", 10_000, ACT_MANDADO, ACT_MANDADO, || regs.gt_leer(estado)) {
                fallo = Some(f);
            }
            let _ = mst::esperar_cambio(&mut aux);
        }
        regs.cambiar(base + TRANS_DDI, 1 << 31 | 7 << 28 | 7 << 24, 0);
        regs.escribir(TRANS_CLK_SEL + 4 * t, 0);
        let _ = m.red.energia(&mut aux, &rama.camino, false);
        if m.flujos.is_empty() && m.enlace.take().is_some() {
            let mut ddi = DdiDp::nuevo(regs, salida.letra, salida.carriles_invertidos);
            enlace::Transmisor::apagar(&mut ddi)?;
        }
        match fallo {
            Some(f) => Err(f),
            None => parada,
        }
    }

    /// La red del conector, para el informe.
    pub(super) fn describir_red(&self, i: usize) -> Option<alloc::string::String> {
        self.conectores[i].mst.as_ref().map(|m| m.red.describir())
    }
}
