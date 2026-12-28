//! La pantalla entera: qué conectores hay, qué está encendido y cómo se cambia.

mod ahorros;
pub mod audio;
pub mod color;
pub mod conectores;
pub mod dp;
pub mod dpio;
pub mod dsi;
pub mod estado;
pub mod modeset;
mod mst;
pub mod panel;
pub mod pch;
pub mod planos;
pub mod pll;
pub mod psr;
pub mod sdvo;
mod superpuesto;
pub mod tiempos;

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::Cell;

use controlador::familias::video::tipos::{
    CambioPantalla, ClasePlano, Encendida, EnPantalla, EstadoConector, EstadoPlano, Formato, FormatoPixel, FormaCursor, Gama,
    Giro, MezclaPlano, Modo, Senal, Superficie, TipoSenal,
};
use controlador::{Causa, Fallo};
use intel_pantalla::mipi;
use intel_pantalla::vbt::Vbt;
use pantalla::canal_aux::{Aux, DdcPorAux};
use pantalla::ddc;
use pantalla::edid::Edid;
use pantalla::enlace::{self, Capacidades, Enlace, Limites};

use crate::chip::{Arquitectura, Chip, Plataforma};
use crate::memoria::Bufers;
use crate::mmio::Mmio;
use conectores::{Cables, Clase, Salida};
use dsi::PanelDsi;
use modeset::{Encendido, Mando};
use mst::{Mst, Rama};
use superpuesto::Superpuesto;
use panel::PanelFijo;

/// Lo que muestra el plano principal.
#[derive(Clone, Copy, Debug)]
struct Imagen {
    bufer: u32,
    direccion: u64,
    paso: u32,
    formato: Formato,
    tam: (u32, u32),
    origen: (u32, u32),
}

#[derive(Clone, Copy, Debug)]
struct Puntero {
    bufer: u32,
    direccion: u64,
    lado: u32,
    punta: (u32, u32),
}

/// Una salida encendida.
#[derive(Clone, Debug)]
struct Puesta {
    tuberia: usize,
    trans: usize,
    modo: Modo,
    fuente: (u32, u32),
    /// `None`: lo que dejó el firmware sigue en el plano.
    imagen: Option<Imagen>,
    cursor: Option<Puntero>,
    posicion: (i32, i32),
    encima: Option<Superpuesto>,
    /// La matriz de color, en coma fija con 32 bits de fracción.
    matriz: Option<[i64; 9]>,
}

struct Conector {
    salida: Salida,
    panel: Option<PanelFijo>,
    /// Un panel MIPI DSI, que no usa el secuenciador de paneles.
    dsi: Option<Box<PanelDsi>>,
    /// El modo propio de un panel interno.
    nativo: Option<Modo>,
    /// Un monitor detrás de un concentrador MST.
    rama: Option<Rama>,
    /// El concentrador que cuelga de este puerto.
    mst: Option<Box<Mst>>,
    /// Ya se miró si lo enchufado es un concentrador.
    mirado: bool,
    /// Una rama que se fue: su número no se usa más.
    muerto: bool,
}

/// Cómo estaba una salida cuando se tomó.
struct Original {
    conector: usize,
    puesta: Puesta,
    plano: planos::Plano,
    ajuste: planos::Ajuste,
}

pub struct Pantalla {
    chip: Chip,
    cables: Cables,
    vbt: Option<Vbt>,
    conectores: Vec<Conector>,
    puestas: Vec<Option<Puesta>>,
    originales: Vec<Original>,
    /// Ya se cambió algún modo: restaurar tiene que volver a encender.
    cambiados: Vec<bool>,
    /// Lo último que falló sin poder contarse a quien pidió, para el informe.
    ultimo_fallo: Option<String>,
    /// La copia del registro de control del PHY de Cherryview, que se lleva
    /// en memoria.
    control_phy: Cell<Option<u32>>,
    /// El perfil deja usar el autorrefresco del panel.
    psr_permitido: bool,
    /// El conector que lo tiene encendido.
    psr_en: Option<usize>,
    /// El panel o la placa no dan para él: no se vuelve a preguntar.
    psr_sin: bool,
}

/// Lo que hace falta calcular para encender un modo.
struct Plan {
    bpp: u32,
    lvds_doble: bool,
    dpll: Option<pll::Dpll>,
    divisores: Option<dpio::Divisores>,
    wrpll: Option<u32>,
    /// Los enlaces DisplayPort que sirven, del preferido al último.
    enlaces: Vec<Enlace>,
    capacidades: Option<Capacidades>,
}

fn iguales(a: &Modo, b: &Modo) -> bool {
    Modo { vic: 0, preferido: false, reloj_khz: 0, ..*a } == Modo { vic: 0, preferido: false, reloj_khz: 0, ..*b }
        // El reloj del firmware se midió: vale con un 0,5 % de diferencia.
        && a.reloj_khz.abs_diff(b.reloj_khz) <= a.reloj_khz.max(b.reloj_khz) / 200
}

fn invalido(texto: impl Into<String>) -> Fallo {
    Fallo::protocolo(texto.into())
}

/// Lo que el VBT dice del panel de un puerto DSI.
fn leer_dsi(chip: &Chip, vbt: Option<&Vbt>, salida: &Salida) -> Result<PanelDsi, Fallo> {
    let v = vbt.ok_or_else(|| Fallo::no_soportado("un panel DSI sin VBT"))?;
    let dvo = if salida.letra == 2 { mipi::PUERTO_DVO_C } else { mipi::PUERTO_DVO_A };
    let valleyview = chip.plataforma == Plataforma::Valleyview;
    let leido = mipi::leer(v, v.tipo_panel(None), dvo, valleyview)?;
    Ok(PanelDsi::nuevo(leido, salida.letra))
}

impl Pantalla {
    /// Mira lo que hay sin cambiar nada de lo que se ve.
    pub fn abrir(chip: Chip, regs: &Mmio, vbt: Option<Vbt>, notas: &mut Vec<String>) -> Pantalla {
        ahorros::apagar(&chip, regs);
        let cables = Cables::nuevos(&chip, regs);
        let mut salidas = conectores::construir(&chip, regs, vbt.as_ref());
        for s in salidas.iter_mut().filter(|s| s.clase == Clase::Sdvo) {
            match cables.sdvo(regs, s).map(|mut d| d.salidas()) {
                Some(Ok(v)) => s.sdvo_salidas = v,
                Some(Err(f)) => notas.push(format!("SDVO del puerto {}: {}", s.letra, f.texto)),
                None => notas.push(format!("SDVO del puerto {}: el VBT no dice sus pines", s.letra)),
            }
        }
        let mut lista = Vec::new();
        let mut puestas = Vec::new();
        let mut originales = Vec::new();
        for (i, salida) in salidas.into_iter().enumerate() {
            let mut dsi = None;
            if salida.clase == Clase::Dsi {
                match leer_dsi(&chip, vbt.as_ref(), &salida) {
                    Ok(d) => dsi = Some(Box::new(d)),
                    Err(f) => notas.push(format!("panel DSI del puerto {}: {}", salida.letra, f.texto)),
                }
            }
            let tuberia = match &dsi {
                Some(d) => d.encendido(regs),
                None => estado::tuberia_de(&chip, regs, &salida),
            };
            let leida = tuberia.and_then(|t| estado::leer(&chip, regs, t));
            let puesta = leida.as_ref().map(|t| Puesta {
                tuberia: t.numero,
                trans: if t.transcodificador == 0x6_f000 { modeset::TRANSCODIFICADOR_EDP } else { t.numero },
                modo: t.modo,
                fuente: t.fuente,
                imagen: None,
                cursor: None,
                posicion: (0, 0),
                encima: None,
                matriz: None,
            });
            let mut nativo = None;
            let mut panel = None;
            if salida.clase == Clase::Dsi {
                // Los tiempos de un panel DSI son los del VBT: el reloj medido
                // no dice a qué va el enlace.
                let del_vbt = vbt.as_ref().and_then(|v| v.panel(v.tipo_panel(None)).modo);
                nativo = del_vbt.or(leida.as_ref().map(|t| t.modo));
            } else if salida.interna() {
                let p = vbt.as_ref().map(|v| v.panel(v.tipo_panel(None)));
                panel = Some(PanelFijo::nuevo(&chip, regs, p.as_ref(), tuberia.unwrap_or(1)));
                // El modo del panel: el que puso el firmware, o el del VBT.
                nativo = leida.as_ref().map(|t| t.modo).or_else(|| p.and_then(|p| p.modo));
            }
            if let Some(p) = &puesta {
                originales.push(Original {
                    conector: i,
                    puesta: p.clone(),
                    plano: planos::leer(&chip, regs, p.tuberia),
                    ajuste: planos::leer_ajuste(&chip, regs, p.tuberia),
                });
                notas.push(format!(
                    "{:?} {} en la tubería {}: {}×{} a {} kHz",
                    salida.clase, salida.letra, p.tuberia, p.modo.ancho, p.modo.alto, p.modo.reloj_khz
                ));
            }
            puestas.push(puesta);
            lista.push(Conector { salida, panel, dsi, nativo, rama: None, mst: None, mirado: false, muerto: false });
        }
        let n = lista.len();
        let cambiados = alloc::vec![false; n];
        Pantalla {
            chip,
            cables,
            vbt,
            conectores: lista,
            puestas,
            originales,
            cambiados,
            ultimo_fallo: None,
            control_phy: Cell::new(None),
            psr_permitido: true,
            psr_en: None,
            psr_sin: false,
        }
    }

    /// Cuántas pantallas a la vez.
    pub fn salidas_maximas(&self) -> u32 {
        self.chip.tuberias() as u32
    }

    pub fn informe(&self, regs: &Mmio) -> String {
        let mut s = String::new();
        for (i, c) in self.conectores.iter().enumerate().filter(|(_, c)| !c.muerto) {
            s.push_str(&format!(
                "conector {}: {:?} puerto {}, {}",
                i,
                c.salida.clase,
                c.salida.letra,
                if self.cables.conectada(regs, &c.salida) { "conectado" } else { "libre" }
            ));
            if let Some(d) = &c.dsi {
                s.push_str(&format!(", {}", d.informe()));
            }
            if let Some(p) = &self.puestas[i] {
                s.push_str(&format!(", tubería {} a {}×{} ({} kHz)", p.tuberia, p.modo.ancho, p.modo.alto, p.modo.reloj_khz));
            }
            if let Some(r) = &c.rama {
                s.push_str(&format!(" (MST tras el conector {}, camino {:?})", r.padre, r.camino));
            }
            s.push('\n');
            if let Some(red) = self.describir_red(i) {
                s.push_str(&red);
                s.push('\n');
            }
        }
        if let Some(f) = &self.ultimo_fallo {
            s.push_str(f);
            s.push('\n');
        }
        match &self.vbt {
            Some(v) => s.push_str(&v.describir()),
            None => s.push_str("sin VBT"),
        }
        s
    }

    fn conector(&self, id: u32) -> Result<usize, Fallo> {
        let i = id as usize;
        if self.conectores.get(i).is_none_or(|c| c.muerto) {
            return Err(invalido(format!("no hay conector {}", id)));
        }
        Ok(i)
    }

    fn puesta(&self, i: usize) -> Result<&Puesta, Fallo> {
        self.puestas[i].as_ref().ok_or_else(|| invalido(format!("el conector {} está apagado", i)))
    }

    pub fn estados(&mut self, regs: &Mmio) -> Vec<EstadoConector> {
        self.vigilar_redes(regs);
        self.conectores
            .iter()
            .enumerate()
            .filter(|(_, c)| !c.muerto)
            .map(|(i, c)| EstadoConector {
                id: i as u32,
                tipo: c.salida.tipo(),
                // Con un concentrador, los monitores son sus ramas.
                conectado: c.rama.is_some() || (c.mst.is_none() && self.cables.conectada(regs, &c.salida)),
                rama: c.rama.as_ref().map(|r| (r.padre as u32, r.camino.clone())),
                brillo: c.salida.interna() && (c.panel.is_some() || c.dsi.as_ref().is_some_and(|d| d.brillo_por_dcs())),
            })
            .collect()
    }

    pub fn edid(&mut self, regs: &Mmio, id: u32) -> Result<Vec<u8>, Fallo> {
        let i = self.conector(id)?;
        if self.conectores[i].rama.is_some() {
            return self.edid_de_rama(regs, i);
        }
        let c = &self.conectores[i];
        // Un eDP solo contesta con su alimentación puesta.
        let forzado = c.salida.clase == Clase::Edp && c.panel.as_ref().is_some_and(|p| p.forzar_vdd(regs));
        let r = self.cables.edid(regs, &c.salida);
        if forzado && let Some(p) = &c.panel {
            p.soltar_vdd(regs);
        }
        match r {
            Ok((e, _)) => Ok(e),
            Err(f) if c.salida.interna() && c.nativo.is_some() => {
                Err(Fallo::no_soportado(&format!("el EDID de este panel (se usa el modo del VBT): {}", f.texto)))
            }
            Err(f) => Err(f),
        }
    }

    /// Los modos de un panel sin EDID.
    pub fn modos(&mut self, regs: &Mmio, id: u32) -> Result<Option<Vec<Modo>>, Fallo> {
        let c = &self.conectores[self.conector(id)?];
        let Some(nativo) = c.nativo else { return Ok(None) };
        if self.edid(regs, id).is_ok() {
            return Ok(None);
        }
        Ok(Some(alloc::vec![Modo { preferido: true, ..nativo }]))
    }

    pub fn encendidas(&self) -> Vec<Encendida> {
        let mut v: Vec<Encendida> = self
            .puestas
            .iter()
            .enumerate()
            .filter_map(|(i, p)| {
                let p = p.as_ref()?;
                let c = &self.conectores[i];
                let senal = match c.salida.clase {
                    Clase::Lvds | Clase::Edp | Clase::Dsi => TipoSenal::Panel,
                    Clase::Crt => TipoSenal::Analogica,
                    _ if c.salida.dp => TipoSenal::DisplayPort,
                    _ if c.salida.hdmi => TipoSenal::Hdmi,
                    _ => TipoSenal::Dvi,
                };
                let superficie = p.imagen.and_then(|m| {
                    Some(Superficie {
                        direccion: m.direccion,
                        ancho: m.tam.0,
                        alto: m.tam.1,
                        paso: m.paso,
                        formato: m.formato.pixel()?,
                    })
                });
                let superficie = superficie.or_else(|| {
                    let o = self.originales.iter().find(|o| o.conector == i && !self.cambiados[i])?;
                    Some(Superficie {
                        direccion: u64::from(o.plano.base),
                        ancho: p.fuente.0,
                        alto: p.fuente.1,
                        paso: o.plano.paso,
                        formato: planos::formato_de(o.plano.control).and_then(Formato::pixel).unwrap_or(FormatoPixel::Xrgb8888),
                    })
                });
                Some(Encendida { conector: i as u32, modo: p.modo, senal, reloj_khz: p.modo.reloj_khz, superficie })
            })
            .collect();
        // El panel interno primero: es la pantalla principal.
        v.sort_by_key(|e| !self.conectores[e.conector as usize].salida.interna());
        v
    }

    // --- Comprobar --------------------------------------------------------------------

    /// El reloj de píxel más alto del puerto, en kHz.
    fn tope_khz(&self, s: &Salida) -> u32 {
        let nuevo = self.chip.arquitectura() == Arquitectura::Ddi;
        match s.clase {
            Clase::Crt if nuevo => 180_000,
            Clase::Crt => 350_000,
            Clase::Digital if !s.dp && s.hdmi && nuevo => 300_000,
            Clase::Digital if !s.dp && s.hdmi => 225_000,
            Clase::Digital if !s.dp => 165_000,
            Clase::Lvds => 224_000,
            Clase::Sdvo => 200_000,
            _ => 675_000,
        }
    }

    fn lvds_doble(&self, regs: &Mmio, khz: u32) -> bool {
        // Lo que dejó el firmware manda; si no encendió el panel, por el reloj.
        let reg = if self.chip.arquitectura() == Arquitectura::Pch { conectores::PCH_LVDS } else { conectores::LVDS };
        let v = regs.leer(reg);
        if v & 1 << 31 != 0 { v & 3 << 2 == 3 << 2 } else { khz > 112_000 }
    }

    fn plan(&self, regs: &Mmio, i: usize, modo: &Modo) -> Result<Plan, Fallo> {
        let c = &self.conectores[i];
        let s = &c.salida;
        let chip = &self.chip;
        if s.clase == Clase::Dsi {
            let Some(d) = c.dsi.as_ref() else {
                return Err(Fallo::no_soportado("un panel DSI que el VBT no describe entero"));
            };
            d.comprobar(chip, modo)?;
            return Ok(Plan {
                bpp: d.bpp(),
                lvds_doble: false,
                dpll: None,
                divisores: None,
                wrpll: None,
                enlaces: Vec::new(),
                capacidades: None,
            });
        }
        let vbt_panel = self.vbt.as_ref().filter(|_| s.interna()).map(|v| v.panel(v.tipo_panel(None)));
        let mut plan =
            Plan { bpp: 24, lvds_doble: false, dpll: None, divisores: None, wrpll: None, enlaces: Vec::new(), capacidades: None };
        if s.clase == Clase::Sdvo {
            if chip.arquitectura() == Arquitectura::Ddi || chip.atom() {
                return Err(Fallo::protocolo("un SDVO en una gráfica que no tiene"));
            }
            if sdvo::elegir(s.sdvo_salidas).is_none() {
                return Err(Fallo::no_soportado(&format!("un SDVO con salidas {:#06x} (ni DVI, ni VGA, ni LVDS)", s.sdvo_salidas)));
            }
            // El enlace con el codificador va a un múltiplo del reloj de píxel.
            let veces = sdvo::multiplicador(modo.reloj_khz);
            let mut dpll = pll::dpll(chip, pll::Uso::Hdmi, modo.reloj_khz.saturating_mul(veces), 0)?;
            // En el PCH el multiplicador va en el propio PLL, con el reloj de
            // alta velocidad; en el MCH va en DPLL_MD.
            if chip.arquitectura() == Arquitectura::Pch {
                dpll.control |= 1 << 30 | (veces.saturating_sub(1)) << 9;
            }
            plan.dpll = Some(dpll);
            return Ok(plan);
        }
        if s.dp {
            let Some(canal) = s.aux else {
                return Err(Fallo::no_soportado("un DisplayPort sin canal AUX en el VBT"));
            };
            let forzado = s.clase == Clase::Edp && c.panel.as_ref().is_some_and(|p| p.forzar_vdd(regs));
            let mut aux = self.cables.aux(regs, canal);
            let caps = Capacidades::leer(&mut aux, s.clase == Clase::Edp);
            if forzado && let Some(p) = &c.panel {
                p.soltar_vdd(regs);
            }
            let caps = caps?;
            let limites = self.limites(regs, s);
            let pedidos = vbt_panel.as_ref().and_then(|p| p.edp).map(|e| u32::from(e.bpp));
            for bpp in [pedidos.filter(|&b| b == 18 || b == 24).unwrap_or(24), 18] {
                let lista = enlace::candidatos(&caps, &limites, modo.reloj_khz, bpp * 16, false);
                if !lista.is_empty() {
                    plan.bpp = bpp;
                    // Del que menos ancho sobra al que más: gasta menos y es
                    // el que mejor entrena.
                    plan.enlaces = lista;
                    plan.enlaces.sort_by_key(|e| e.capacidad_kbps());
                    break;
                }
            }
            if plan.enlaces.is_empty() {
                return Err(Fallo::no_soportado(&format!("{} kHz no caben en el enlace: {}", modo.reloj_khz, caps.describir())));
            }
            plan.capacidades = Some(caps);
            return Ok(plan);
        }
        if s.clase == Clase::Lvds {
            let reg = if chip.arquitectura() == Arquitectura::Pch { conectores::PCH_LVDS } else { conectores::LVDS };
            let v = regs.leer(reg);
            // Sin los hilos A3 el panel es de 18 bits.
            let firmware = if v & 1 << 31 != 0 { Some(v) } else { vbt_panel.as_ref().and_then(|p| p.lvds) };
            plan.bpp = if firmware.is_some_and(|v| v & 3 << 6 == 0) { 18 } else { 24 };
            plan.lvds_doble = self.lvds_doble(regs, modo.reloj_khz);
        }
        // En Valleyview y Cherryview el PLL es del PHY.
        if chip.atom() {
            plan.divisores = Some(dpio::buscar(chip, modo.reloj_khz)?);
            return Ok(plan);
        }
        match chip.arquitectura() {
            Arquitectura::Ddi => {
                if s.clase != Clase::Crt {
                    plan.wrpll = Some(pll::wrpll(modo.reloj_khz)?);
                }
            }
            _ => {
                let ssc = self.vbt.as_ref().filter(|v| v.generales.ssc && s.clase == Clase::Lvds);
                let uso = match s.clase {
                    Clase::Crt => pll::Uso::Analogico,
                    Clase::Lvds => pll::Uso::Lvds { doble: plan.lvds_doble, ensanchado: ssc.is_some() },
                    _ => pll::Uso::Hdmi,
                };
                let ssc_khz = ssc.map_or(0, |v| v.ssc_khz(chip.arquitectura() == Arquitectura::Pch));
                plan.dpll = Some(pll::dpll(chip, uso, modo.reloj_khz, ssc_khz)?);
            }
        }
        Ok(plan)
    }

    fn limites(&self, regs: &Mmio, s: &Salida) -> Limites {
        if self.chip.arquitectura() == Arquitectura::Ddi {
            // El DDI A comparte dos carriles con el E.
            let carriles = if s.letra == 0 && regs.gt_leer(conectores::DDI_BUF_CTL) & 1 << 4 == 0 { 2 } else { 4 };
            Limites { carriles, simbolo_khz: 540_000, voltaje: 2, preenfasis: 3, patron3: true, patron4: false }
        } else {
            Limites { carriles: 4, simbolo_khz: 270_000, voltaje: 2, preenfasis: 2, patron3: false, patron4: false }
        }
    }

    /// El tamaño de la imagen y su comienzo dentro del búfer.
    fn imagen(&self, bufers: &Bufers, e: &EstadoPlano, pantalla: (u32, u32)) -> Result<(Imagen, (u32, u32)), Fallo> {
        let (forma, direccion, paso) = bufers.forma(e.bufer)?;
        if !crate::memoria::FORMATOS.contains(&forma.formato) {
            return Err(Fallo::no_soportado(&format!("mostrar una imagen {:?}", forma.formato)));
        }
        if e.giro != Giro::Ninguno || e.alfa != 255 {
            return Err(Fallo::no_soportado("girar o transparentar el plano principal"));
        }
        let (origen, fuente) = match e.origen {
            Some(z) => ((z.x, z.y), (z.ancho, z.alto)),
            None => ((0, 0), pantalla),
        };
        if e.destino.is_some_and(|d| d.x != 0 || d.y != 0 || (d.ancho, d.alto) != pantalla) {
            return Err(Fallo::no_soportado("un plano principal que no cubra la pantalla"));
        }
        let cabe = origen.0.checked_add(fuente.0).is_some_and(|x| x <= forma.ancho)
            && origen.1.checked_add(fuente.1).is_some_and(|y| y <= forma.alto);
        if !cabe || fuente.0 == 0 || fuente.1 == 0 {
            return Err(invalido(format!("el origen {:?} {:?} se sale de la imagen {}×{}", origen, fuente, forma.ancho, forma.alto)));
        }
        let imagen =
            Imagen { bufer: e.bufer, direccion, paso, formato: forma.formato, tam: (forma.ancho, forma.alto), origen };
        Ok((imagen, fuente))
    }

    fn puntero(&self, bufers: &Bufers, f: &FormaCursor) -> Result<Puntero, Fallo> {
        let (forma, direccion, paso) = bufers.forma(f.bufer)?;
        let lado = forma.ancho;
        let tope = planos::lado_cursor(&self.chip);
        if forma.formato != Formato::Argb8888 || forma.alto != lado || !matches!(lado, 64 | 128 | 256) || lado > tope {
            return Err(Fallo::no_soportado(&format!(
                "un puntero {}×{} {:?} (ARGB cuadrado de 64 a {})",
                forma.ancho, forma.alto, forma.formato, tope
            )));
        }
        // El puntero se lee sin paso: las líneas van seguidas.
        if paso != lado * 4 {
            return Err(Fallo::no_soportado(&format!("un puntero con {} bytes por línea", paso)));
        }
        Ok(Puntero { bufer: f.bufer, direccion, lado, punta: f.punta })
    }

    /// El tamaño de la imagen que pide el cambio, o la que ya tiene.
    fn fuente_pedida(&self, bufers: &Bufers, c: &CambioPantalla, i: usize, pantalla: (u32, u32)) -> Result<(u32, u32), Fallo> {
        for p in &c.planos {
            if p.plano == ClasePlano::Primario
                && let Some(e) = &p.estado
            {
                return Ok(self.imagen(bufers, e, pantalla)?.1);
            }
        }
        Ok(self.puestas[i].as_ref().map_or(pantalla, |p| p.fuente))
    }

    /// El plano superpuesto que pide un cambio.
    fn superpuesto(&self, bufers: &Bufers, e: &EstadoPlano, pantalla: (u32, u32)) -> Result<Superpuesto, Fallo> {
        let (forma, direccion, paso) = bufers.forma(e.bufer)?;
        if e.giro != Giro::Ninguno || e.alfa != 255 || (forma.formato == Formato::Argb8888 && e.mezcla != MezclaPlano::Ignorar) {
            return Err(Fallo::no_soportado("girar o mezclar el plano superpuesto"));
        }
        let (origen, fuente) = match e.origen {
            Some(z) => ((z.x, z.y), (z.ancho, z.alto)),
            None => ((0, 0), (forma.ancho, forma.alto)),
        };
        let cabe = origen.0.checked_add(fuente.0).is_some_and(|x| x <= forma.ancho)
            && origen.1.checked_add(fuente.1).is_some_and(|y| y <= forma.alto);
        if !cabe {
            return Err(invalido(format!("el origen {:?} {:?} se sale de la imagen {}×{}", origen, fuente, forma.ancho, forma.alto)));
        }
        let destino = e.destino.unwrap_or(EnPantalla { x: 0, y: 0, ancho: pantalla.0, alto: pantalla.1 });
        let s = Superpuesto { bufer: e.bufer, direccion, paso, formato: forma.formato, origen, fuente, destino };
        superpuesto::comprobar(&self.chip, &s)?;
        Ok(s)
    }

    pub fn superpuestos(&self) -> u32 {
        u32::from(superpuesto::hay(&self.chip))
    }

    pub fn comprobar(&self, regs: &Mmio, bufers: &Bufers, cambios: &[CambioPantalla]) -> Result<(), Fallo> {
        let mut encendidas: Vec<bool> = self.puestas.iter().map(Option::is_some).collect();
        for c in cambios {
            let i = self.conector(c.conector)?;
            let salida = &self.conectores[i].salida;
            let mut pantalla = self.puestas[i].as_ref().map(|p| (p.modo.ancho, p.modo.alto));
            match &c.senal {
                Some(Senal::Apagar) => encendidas[i] = false,
                Some(Senal::Encender(e)) => {
                    encendidas[i] = true;
                    if self.conectores[i].rama.is_none() && !self.cables.conectada(regs, salida) {
                        return Err(invalido(format!("el conector {} no tiene nada enchufado", i)));
                    }
                    let m = &e.modo;
                    if m.entrelazado {
                        let por = if salida.interna() {
                            Some("un panel entrelazado")
                        } else if self.conectores[i].rama.is_some() {
                            Some("entrelazado por un concentrador MST")
                        } else if salida.dp && self.chip.arquitectura() == Arquitectura::Gmch {
                            Some("DisplayPort entrelazado antes de Ironlake")
                        } else {
                            None
                        };
                        if let Some(que) = por {
                            return Err(Fallo::no_soportado(que));
                        }
                    }
                    if m.ancho == 0 || m.alto == 0 || m.ancho > 4096 || m.alto > 4096 || m.h_total > 8192 || m.v_total > 8192 {
                        return Err(Fallo::no_soportado(&format!("un modo de {}×{}", m.ancho, m.alto)));
                    }
                    pantalla = Some((m.ancho, m.alto));
                    if self.conectores[i].rama.is_some() {
                        self.comprobar_flujo(regs, i, m)?;
                    } else if self.conectores[i].mst.is_some() {
                        return Err(invalido(format!("el conector {} tiene un concentrador: se encienden sus ramas", i)));
                    }
                    let cable = match self.conectores[i].nativo {
                        Some(n) if m.ancho <= n.ancho && m.alto <= n.alto => n,
                        Some(n) => {
                            return Err(Fallo::no_soportado(&format!("{}×{} en un panel de {}×{}", m.ancho, m.alto, n.ancho, n.alto)));
                        }
                        None => *m,
                    };
                    if cable.reloj_khz > self.tope_khz(salida) {
                        return Err(Fallo::no_soportado(&format!(
                            "{} kHz por este puerto (tope {})",
                            cable.reloj_khz,
                            self.tope_khz(salida)
                        )));
                    }
                    if self.conectores[i].rama.is_none() && !self.puestas[i].as_ref().is_some_and(|p| iguales(&p.modo, &cable)) {
                        self.plan(regs, i, &cable)?;
                    }
                }
                None => {}
            }
            let primario = c.planos.iter().any(|p| p.plano == ClasePlano::Primario && p.estado.is_some());
            if c.planos.iter().any(|p| !matches!(p.plano, ClasePlano::Primario | ClasePlano::Superpuesto(0)) && p.estado.is_some()) {
                return Err(Fallo::no_soportado("más de un plano superpuesto"));
            }
            if let Some(pantalla) = pantalla {
                for p in c.planos.iter().filter(|p| p.plano == ClasePlano::Superpuesto(0)) {
                    if let Some(e) = &p.estado {
                        self.superpuesto(bufers, e, pantalla)?;
                    }
                }
                if primario {
                    let fuente = self.fuente_pedida(bufers, c, i, pantalla)?;
                    let entrelazado = matches!(&c.senal, Some(Senal::Encender(e)) if e.modo.entrelazado);
                    if entrelazado && fuente != pantalla {
                        return Err(Fallo::no_soportado("escalar una imagen en un modo entrelazado"));
                    }
                }
                if let Some(Some(f)) = &c.cursor {
                    self.puntero(bufers, f)?;
                }
            }
            if let Some(Some(g)) = &c.gama
                && (g.rojo.len() != 256 || g.verde.len() != 256 || g.azul.len() != 256)
            {
                return Err(Fallo::no_soportado("una curva de gama que no sea de 256 entradas"));
            }
            if matches!(c.matriz, Some(Some(_))) && !color::sirve(&self.chip) {
                return Err(Fallo::no_soportado("la matriz de color en i965 y G4x"));
            }
            if c.variable == Some(true) {
                return Err(Fallo::no_soportado("la frecuencia variable"));
            }
        }
        let n = encendidas.iter().filter(|&&e| e).count();
        if n > self.chip.tuberias() {
            return Err(Fallo::no_soportado(&format!("{} pantallas: esta gráfica tiene {} tuberías", n, self.chip.tuberias())));
        }
        Ok(())
    }

    // --- Aplicar ----------------------------------------------------------------------

    fn tuberia_libre(&self, i: usize) -> Result<usize, Fallo> {
        let ocupada = |t: usize| self.puestas.iter().enumerate().any(|(j, p)| j != i && p.as_ref().is_some_and(|p| p.tuberia == t));
        let salida = &self.conectores[i].salida;
        // Cada puerto DSI va con su tubería.
        if let Some(d) = &self.conectores[i].dsi {
            let t = d.tuberia();
            return if ocupada(t) {
                Err(Fallo::no_soportado("el panel DSI necesita una tubería que está en uso"))
            } else {
                Ok(t)
            };
        }
        // En los Atom el panel tiene el secuenciador de una tubería, y en
        // Cherryview el puerto D solo llega desde la C, que es la de su PHY.
        if self.chip.atom() {
            let permitidas: &[usize] = match (&self.conectores[i].panel, salida.letra) {
                _ if self.chip.plataforma == Plataforma::Cherryview && salida.letra == 3 => &[2],
                (Some(p), _) if salida.interna() => {
                    if p.tuberia() == 0 { &[0] } else { &[1] }
                }
                _ if self.chip.plataforma == Plataforma::Cherryview => &[0, 1],
                _ => &[0, 1, 2],
            };
            let preferida = self.puestas[i].as_ref().map(|p| p.tuberia);
            return preferida
                .into_iter()
                .chain(0..self.chip.tuberias())
                .find(|&t| permitidas.contains(&t) && !ocupada(t))
                .ok_or_else(|| Fallo::no_soportado("no queda libre ninguna tubería que llegue a este puerto"));
        }
        // Antes de Ironlake el LVDS solo funciona en la tubería B.
        if salida.clase == Clase::Lvds && self.chip.arquitectura() == Arquitectura::Gmch {
            return if ocupada(1) { Err(Fallo::no_soportado("el panel LVDS necesita la tubería B, que está en uso")) } else { Ok(1) };
        }
        let preferida = self.puestas[i].as_ref().map(|p| p.tuberia);
        preferida
            .into_iter()
            .chain(0..self.chip.tuberias())
            .find(|&t| !ocupada(t))
            .ok_or_else(|| Fallo::no_soportado("no queda ninguna tubería libre"))
    }

    // --- Autorrefresco del panel -----------------------------------------------------

    /// Lo apaga si es el de ese conector (o el de cualquiera).
    fn quitar_psr(&mut self, regs: &Mmio, i: Option<usize>) {
        if self.psr_en.is_none() || i.is_some_and(|i| self.psr_en != Some(i)) {
            return;
        }
        self.psr_en = None;
        if let Err(f) = psr::apagar(&self.chip, regs) {
            self.ultimo_fallo = Some(format!("autorrefresco del panel: {}", f.texto));
        }
    }

    /// Tras mostrar algo en el panel eDP del DDI A, se deja que se repinte solo.
    fn poner_psr(&mut self, regs: &Mmio) {
        if !self.psr_permitido || self.psr_sin || self.psr_en.is_some() || psr::registro(&self.chip).is_none() {
            return;
        }
        let candidato = (0..self.conectores.len()).find(|&i| {
            let c = &self.conectores[i];
            c.salida.clase == Clase::Edp
                && c.salida.letra == 0
                && c.rama.is_none()
                && self.puestas[i].as_ref().is_some_and(|p| p.imagen.is_some())
        });
        let Some(i) = candidato else { return };
        let placa = self.vbt.as_ref().and_then(|v| v.panel(v.tipo_panel(None)).psr);
        let mut ajustes = match placa {
            Some(p) => psr::Ajustes {
                cuadros_quieto: p.cuadros_quieto,
                enlace_vivo: p.enlace_completo,
                tp1_us: u32::from(p.tp1) * 100,
                tp2_tp3_us: u32::from(p.tp2_tp3) * 100,
                patron3: false,
            },
            None => psr::Ajustes { cuadros_quieto: 6, enlace_vivo: false, tp1_us: 500, tp2_tp3_us: 500, patron3: false },
        };
        let Some(canal) = self.conectores[i].salida.aux else { return };
        let divisor = self.cables.divisor_aux_a();
        let mut aux = self.cables.aux(regs, canal);
        let hecho = match psr::leer_panel(&mut aux, &mut ajustes) {
            Ok(true) => psr::encender(&self.chip, regs, &mut aux, divisor, &ajustes).map(|_| true),
            otro => otro,
        };
        drop(aux);
        match hecho {
            Ok(true) => self.psr_en = Some(i),
            Ok(false) => self.psr_sin = true,
            Err(f) => {
                self.psr_sin = true;
                self.ultimo_fallo = Some(format!("autorrefresco del panel: {}", f.texto));
            }
        }
    }

    pub fn permitir_psr(&mut self, regs: &Mmio, si: bool) {
        self.psr_permitido = si;
        if si {
            self.poner_psr(regs);
        } else {
            self.quitar_psr(regs, None);
        }
    }

    fn apagar(&mut self, regs: &Mmio, i: usize) -> Result<(), Fallo> {
        self.quitar_psr(regs, Some(i));
        let Some(p) = self.puestas[i].take() else { return Ok(()) };
        self.cambiados[i] = true;
        if self.conectores[i].rama.is_some() {
            return self.apagar_flujo(regs, i, &p);
        }
        let c = &self.conectores[i];
        let mando = Mando { chip: &self.chip, regs, panel: c.panel.as_ref(), dsi: c.dsi.as_deref(), control_phy: &self.control_phy };
        let mut aux = c.salida.aux.filter(|_| c.salida.dp).map(|a| self.cables.aux(regs, a));
        let mut codificador = self.cables.sdvo(regs, &c.salida);
        if let Some(d) = codificador.as_mut()
            && let Err(f) = d.desactivar()
        {
            self.ultimo_fallo = Some(format!("SDVO: al apagar: {}", f.texto));
        }
        mando.apagar(&c.salida, p.tuberia, p.trans, aux.as_mut().map(|a| a as &mut dyn Aux))
    }

    /// Enciende el modo en el conector, probando los enlaces que sirvan.
    fn encender(&mut self, regs: &Mmio, i: usize, modo: Modo, fuente: (u32, u32)) -> Result<(), Fallo> {
        if self.conectores[i].rama.is_some() {
            return self.encender_flujo(regs, i, modo, fuente);
        }
        let plan = self.plan(regs, i, &modo)?;
        self.apagar(regs, i)?;
        let t = self.tuberia_libre(i)?;
        self.cambiados[i] = true;
        let c = &self.conectores[i];
        let mando = Mando { chip: &self.chip, regs, panel: c.panel.as_ref(), dsi: c.dsi.as_deref(), control_phy: &self.control_phy };
        let trans = modeset::transcodificador(&self.chip, &c.salida, t);
        let intentos = plan.enlaces.len().max(1);
        let mut fallos = String::new();
        for n in 0..intentos {
            let enlace = plan.enlaces.get(n).copied();
            let mut dpll = plan.dpll;
            let mut divisores = plan.divisores;
            if let Some(e) = &enlace
                && self.chip.atom()
            {
                divisores = Some(dpio::dp(&self.chip, e.velocidad.simbolo_khz)?);
            }
            if let Some(e) = &enlace
                && self.chip.arquitectura() != Arquitectura::Ddi
                && !self.chip.atom()
                && !(c.salida.registro_dp == conectores::DP_A && self.chip.arquitectura() == Arquitectura::Pch)
            {
                dpll = Some(pll::dpll_dp(&self.chip, e.velocidad.simbolo_khz)?);
            }
            let e = Encendido {
                salida: &c.salida,
                tuberia: t,
                modo,
                bpp: plan.bpp,
                fuente,
                lvds_doble: plan.lvds_doble,
                enlace,
                dpll,
                divisores,
                wrpll: plan.wrpll,
            };
            let mut aux = c.salida.aux.filter(|_| c.salida.dp).map(|a| self.cables.aux(regs, a));
            let par = match (aux.as_mut(), plan.capacidades.as_ref()) {
                (Some(a), Some(caps)) => Some((a as &mut dyn Aux, caps)),
                _ => None,
            };
            let mut codificador = self.cables.sdvo(regs, &c.salida);
            match mando.encender(&e, par, codificador.as_mut()) {
                Ok(()) => {
                    self.puestas[i] =
                        Some(Puesta { tuberia: t, trans, modo, fuente, imagen: None, cursor: None, posicion: (0, 0), encima: None, matriz: None });
                    return Ok(());
                }
                Err(f) => {
                    fallos.push_str(&format!("\nintento {}: {}", n + 1, f.texto));
                    let apagado = mando.apagar(&c.salida, t, trans, None);
                    if let Err(a) = apagado {
                        fallos.push_str(&format!("\n  y al apagar: {}", a.texto));
                    }
                    if f.causa == Causa::Ausente {
                        break;
                    }
                }
            }
        }
        Err(Fallo::protocolo(format!("no se pudo encender {}×{}:{}", modo.ancho, modo.alto, fallos)))
    }

    /// Pone en la tubería lo que dice la puesta del conector.
    fn mostrar(&self, regs: &Mmio, i: usize) -> Result<(), Fallo> {
        let p = self.puesta(i)?;
        if let Some(m) = &p.imagen {
            planos::mostrar(&self.chip, regs, p.tuberia, m.direccion, m.paso, m.formato, m.origen, p.fuente)?;
        }
        match &p.encima {
            Some(s) => superpuesto::mostrar(&self.chip, regs, p.tuberia, s, (p.modo.ancho, p.modo.alto))?,
            None => superpuesto::apagar(&self.chip, regs, p.tuberia),
        }
        match &p.cursor {
            Some(c) => planos::poner_cursor(
                &self.chip,
                regs,
                p.tuberia,
                c.direccion,
                c.lado,
                p.posicion.0.saturating_sub_unsigned(c.punta.0),
                p.posicion.1.saturating_sub_unsigned(c.punta.1),
            )?,
            None => planos::quitar_cursor(&self.chip, regs, p.tuberia),
        }
        if p.matriz.is_some() && color::por_plano(&self.chip) {
            planos::con_matriz(&self.chip, regs, p.tuberia);
            superpuesto::con_matriz(&self.chip, regs, p.tuberia);
        }
        Ok(())
    }

    fn hacer(&mut self, regs: &Mmio, bufers: &Bufers, c: &CambioPantalla) -> Result<(), Fallo> {
        let i = self.conector(c.conector)?;
        // Lo que había encima, para conservarlo tras un cambio de modo.
        let antes = self.puestas[i].clone();
        match &c.senal {
            Some(Senal::Apagar) => return self.apagar(regs, i),
            Some(Senal::Encender(e)) => {
                let pantalla = (e.modo.ancho, e.modo.alto);
                let fuente = self.fuente_pedida(bufers, c, i, pantalla)?;
                // En un panel van siempre sus tiempos; lo menor se escala.
                let cable = self.conectores[i].nativo.unwrap_or(e.modo);
                let fuente = if fuente == pantalla { pantalla } else { fuente };
                let actual = antes.as_ref().is_some_and(|p| iguales(&p.modo, &cable));
                // Cambiar el escalado en marcha solo se puede desde Ironlake.
                let en_marcha = actual
                    && (antes.as_ref().is_some_and(|p| p.fuente == fuente) || self.chip.arquitectura() != Arquitectura::Gmch);
                if en_marcha {
                    if let Some(p) = self.puestas[i].as_mut()
                        && p.fuente != fuente
                    {
                        p.fuente = fuente;
                        tiempos::fijar_fuente(regs, &self.chip, p.tuberia, fuente.0, fuente.1);
                        planos::ajustar(&self.chip, regs, p.tuberia, fuente, (p.modo.ancho, p.modo.alto));
                    }
                } else {
                    self.encender(regs, i, cable, fuente)?;
                    if let (Some(p), Some(a)) = (self.puestas[i].as_mut(), antes.as_ref()) {
                        p.imagen = a.imagen.filter(|m| m.tam.0 >= m.origen.0 + fuente.0 && m.tam.1 >= m.origen.1 + fuente.1);
                        p.cursor = a.cursor;
                        p.posicion = a.posicion;
                        p.encima = a.encima;
                    }
                }
            }
            None => {}
        }
        if self.puestas[i].is_none() {
            return Ok(());
        }
        for plano in c.planos.iter().filter(|p| p.plano == ClasePlano::Primario) {
            let p = self.puesta(i)?;
            let (tuberia, modo, fuente) = (p.tuberia, p.modo, p.fuente);
            match &plano.estado {
                Some(e) => {
                    // Sin cambio de modo, "la pantalla" es lo que entra a la tubería.
                    let (imagen, nueva) = self.imagen(bufers, e, (modo.ancho, modo.alto))?;
                    let nueva = if e.origen.is_none() { fuente } else { nueva };
                    if nueva != fuente {
                        if self.chip.arquitectura() == Arquitectura::Gmch {
                            return Err(Fallo::no_soportado("cambiar el escalado sin volver a encender antes de Ironlake"));
                        }
                        tiempos::fijar_fuente(regs, &self.chip, tuberia, nueva.0, nueva.1);
                        planos::ajustar(&self.chip, regs, tuberia, nueva, (modo.ancho, modo.alto));
                    }
                    if let Some(p) = self.puestas[i].as_mut() {
                        p.fuente = nueva;
                        p.imagen = Some(imagen);
                    }
                }
                None => {
                    planos::apagar(&self.chip, regs, tuberia);
                    if let Some(p) = self.puestas[i].as_mut() {
                        p.imagen = None;
                    }
                }
            }
        }
        for plano in c.planos.iter().filter(|p| p.plano == ClasePlano::Superpuesto(0)) {
            let modo = self.puesta(i)?.modo;
            let nuevo = match &plano.estado {
                Some(e) => Some(self.superpuesto(bufers, e, (modo.ancho, modo.alto))?),
                None => None,
            };
            if let Some(p) = self.puestas[i].as_mut() {
                p.encima = nuevo;
            }
        }
        if let Some(cursor) = &c.cursor {
            let nuevo = match cursor {
                Some(f) => Some(self.puntero(bufers, f)?),
                None => None,
            };
            if let Some(p) = self.puestas[i].as_mut() {
                p.cursor = nuevo;
            }
        }
        if let Some(matriz) = c.matriz
            && let Some(p) = self.puestas[i].as_mut()
        {
            p.matriz = matriz;
            color::cargar(&self.chip, regs, p.tuberia, matriz.as_ref());
        }
        self.mostrar(regs, i)?;
        if let Some(g) = &c.gama {
            let t = self.puesta(i)?.tuberia;
            planos::gama(&self.chip, regs, t, g.as_ref())?;
        }
        Ok(())
    }

    /// Hace los cambios; si uno falla, devuelve lo anterior.
    pub fn aplicar(&mut self, regs: &Mmio, bufers: &Bufers, cambios: &[CambioPantalla]) -> Result<(), Fallo> {
        self.comprobar(regs, bufers, cambios)?;
        let antes = self.puestas.clone();
        for c in cambios {
            let Err(mut fallo) = self.hacer(regs, bufers, c) else { continue };
            for c in cambios {
                let Ok(i) = self.conector(c.conector) else { continue };
                if let Err(f) = self.reponer(regs, i, antes[i].as_ref()) {
                    fallo.texto.push_str(&format!("; y al volver a lo anterior: {}", f.texto));
                }
            }
            return Err(fallo);
        }
        self.poner_psr(regs);
        Ok(())
    }

    fn reponer(&mut self, regs: &Mmio, i: usize, antes: Option<&Puesta>) -> Result<(), Fallo> {
        let Some(a) = antes else { return self.apagar(regs, i) };
        if !self.puestas[i].as_ref().is_some_and(|p| iguales(&p.modo, &a.modo) && p.fuente == a.fuente) {
            self.encender(regs, i, a.modo, a.fuente)?;
        }
        if let Some(p) = self.puestas[i].as_mut() {
            p.imagen = a.imagen;
            p.cursor = a.cursor;
            p.posicion = a.posicion;
            p.encima = a.encima;
            p.matriz = a.matriz;
            color::cargar(&self.chip, regs, p.tuberia, p.matriz.as_ref());
        }
        if a.imagen.is_none()
            && let Some(o) = self.originales.iter().find(|o| o.conector == i)
            && let Some(p) = &self.puestas[i]
        {
            planos::reponer(&self.chip, regs, p.tuberia, &o.plano);
        }
        self.mostrar(regs, i)
    }

    /// Un búfer que se destruye no se puede volver a mostrar.
    pub fn olvidar(&mut self, bufer: u32) {
        for p in self.puestas.iter_mut().flatten() {
            p.imagen = p.imagen.filter(|m| m.bufer != bufer);
            p.cursor = p.cursor.filter(|c| c.bufer != bufer);
            p.encima = p.encima.filter(|s| s.bufer != bufer);
        }
    }

    pub fn mover_cursor(&mut self, regs: &Mmio, id: u32, x: i32, y: i32) -> Result<(), Fallo> {
        let i = self.conector(id)?;
        let Some(p) = self.puestas[i].as_mut() else { return Ok(()) };
        p.posicion = (x, y);
        if let Some(c) = &p.cursor {
            planos::mover_cursor(
                &self.chip,
                regs,
                p.tuberia,
                x.saturating_sub_unsigned(c.punta.0),
                y.saturating_sub_unsigned(c.punta.1),
            );
        }
        Ok(())
    }

    pub fn esperar_vsync(&self, regs: &Mmio, id: u32) -> Result<(), Fallo> {
        let i = self.conector(id)?;
        let p = self.puesta(i)?;
        // En reposo el panel no tiene blanqueos: escribir el registro de la
        // superficie viva del puntero lo saca.
        if self.psr_en == Some(i) {
            regs.escribir(0x7_00ac + 0x1000 * p.tuberia, 0);
        }
        tiempos::esperar_blanqueo(regs, &self.chip, p.tuberia, p.fuente.1.max(p.modo.alto)).map(|_| ())
    }

    /// Los dos blanqueos tras los que la pantalla ya no lee lo quitado.
    pub fn terminar_cambio(&self, regs: &Mmio, id: u32) -> Result<(), Fallo> {
        let i = self.conector(id)?;
        if self.puestas[i].is_none() {
            return Ok(());
        }
        self.esperar_vsync(regs, id)
    }

    pub fn brillo(&self, regs: &Mmio, id: u32) -> Result<u16, Fallo> {
        let c = &self.conectores[self.conector(id)?];
        if let Some(d) = &c.dsi {
            return d.leer_brillo();
        }
        let p = c.panel.as_ref().ok_or_else(|| Fallo::no_soportado("el brillo de este conector"))?;
        p.leer_brillo(&self.chip, regs)
    }

    pub fn fijar_brillo(&mut self, regs: &Mmio, id: u32, brillo: u16) -> Result<(), Fallo> {
        let i = self.conector(id)?;
        if let Some(d) = &self.conectores[i].dsi {
            // Un panel apagado no recibe órdenes.
            if self.puestas[i].is_none() {
                return Err(invalido("el panel está apagado"));
            }
            return d.fijar_brillo(regs, brillo);
        }
        let p = self.conectores[i].panel.as_mut().ok_or_else(|| Fallo::no_soportado("el brillo de este conector"))?;
        p.fijar_brillo(&self.chip, regs, brillo)
    }

    /// Habla con el monitor por su I²C: por AUX en DisplayPort, por los pines
    /// de DDC en lo demás.
    pub fn i2c(&self, regs: &Mmio, id: u32, direccion: u8, escribir: &[u8], leer: &mut [u8]) -> Result<(), Fallo> {
        let c = &self.conectores[self.conector(id)?];
        if c.rama.is_some() {
            return Err(Fallo::no_soportado("hablar por I²C con un monitor detrás de un concentrador MST"));
        }
        if let Some(mut d) = self.cables.sdvo(regs, &c.salida) {
            return d.hablar(direccion, escribir, leer);
        }
        if c.salida.dp
            && let Some(canal) = c.salida.aux
        {
            let mut aux = self.cables.aux(regs, canal);
            return ddc::hablar(&mut DdcPorAux(&mut aux), direccion, escribir, leer);
        }
        let par = c.salida.par.ok_or_else(|| Fallo::no_soportado("hablar por I²C con este conector: el VBT no dice sus pines"))?;
        ddc::hablar(&mut self.cables.gmbus(regs, par), direccion, escribir, leer)
    }

    /// Prepara el sonido por el cable de una pantalla encendida.
    pub fn encender_audio(&self, regs: &Mmio, id: u32, eld: &[u8]) -> Result<(), Fallo> {
        let i = self.conector(id)?;
        let p = self.puesta(i)?;
        if audio::necesita_corriente(&self.chip) {
            audio::dar_corriente(regs)?;
        }
        audio::encender(&self.chip, regs, &self.conectores[i].salida, p.tuberia, p.trans, p.modo.reloj_khz, eld)
    }

    pub fn apagar_audio(&self, regs: &Mmio, id: u32) {
        let Ok(i) = self.conector(id) else { return };
        if let Some(p) = &self.puestas[i] {
            audio::apagar(&self.chip, regs, &self.conectores[i].salida, p.tuberia, p.trans);
        }
    }

    /// Manda el paquete AVI por una salida HDMI encendida; en las demás no hace nada.
    pub fn enviar_avi(&self, regs: &Mmio, id: u32, paquete: &[u8; 32]) {
        let Ok(i) = self.conector(id) else { return };
        if let Some(p) = &self.puestas[i] {
            audio::avi(&self.chip, regs, &self.conectores[i].salida, p.tuberia, p.trans, paquete);
        }
    }

    /// El primer panel, para los pedidos de brillo del firmware.
    pub fn panel_interno(&self) -> Option<u32> {
        self.conectores.iter().position(|c| c.panel.is_some() || c.dsi.is_some()).map(|i| i as u32)
    }

    pub fn salida(&self, id: u32) -> Option<&Salida> {
        self.conectores.get(id as usize).map(|c| &c.salida)
    }

    /// La tubería y el modo de un conector encendido.
    pub fn encendido_en(&self, id: u32) -> Option<(usize, Modo)> {
        self.puestas.get(id as usize)?.as_ref().map(|p| (p.tuberia, p.modo))
    }

    pub fn gama(&self, regs: &Mmio, id: u32, curva: Option<&Gama>) -> Result<(), Fallo> {
        let p = self.puesta(self.conector(id)?)?;
        planos::gama(&self.chip, regs, p.tuberia, curva)
    }

    /// Vuelve a lo que dejó el firmware.
    pub fn restaurar(&mut self, regs: &Mmio) -> Vec<Fallo> {
        self.quitar_psr(regs, None);
        let mut fallos = Vec::new();
        // Los concentradores vuelven a un solo flujo.
        fallos.append(&mut self.cerrar_redes(regs));
        // Se apaga lo que se cambió o no estaba.
        for i in 0..self.conectores.len() {
            let original = self.originales.iter().any(|o| o.conector == i);
            if let Some(p) = &self.puestas[i] {
                planos::quitar_cursor(&self.chip, regs, p.tuberia);
                superpuesto::apagar(&self.chip, regs, p.tuberia);
                let _ = planos::gama(&self.chip, regs, p.tuberia, None);
            }
            if (!original || self.cambiados[i])
                && let Err(f) = self.apagar(regs, i)
            {
                fallos.push(f);
            }
        }
        for n in 0..self.originales.len() {
            let Some(o) = self.originales.get(n) else { break };
            let (i, p) = (o.conector, o.puesta.clone());
            if self.cambiados[i]
                && let Err(f) = self.encender(regs, i, p.modo, p.fuente)
            {
                fallos.push(f);
                continue;
            }
            let Some(o) = self.originales.get(n) else { break };
            if let Some(actual) = self.puestas[i].as_mut() {
                actual.imagen = None;
                actual.cursor = None;
                actual.encima = None;
                actual.matriz = None;
                color::cargar(&self.chip, regs, actual.tuberia, None);
                planos::reponer_ajuste(&self.chip, regs, actual.tuberia, &o.ajuste);
                tiempos::fijar_fuente(regs, &self.chip, actual.tuberia, p.fuente.0, p.fuente.1);
                planos::reponer(&self.chip, regs, actual.tuberia, &o.plano);
                actual.fuente = p.fuente;
                self.cambiados[i] = false;
            }
        }
        fallos
    }

    /// Vuelve a encender lo que había, tras dormir la máquina.
    pub fn reanudar(&mut self, regs: &Mmio) -> Vec<Fallo> {
        ahorros::apagar(&self.chip, regs);
        self.cables = Cables::nuevos(&self.chip, regs);
        let mut fallos = Vec::new();
        // El chip perdió sus registros.
        self.psr_en = None;
        let habia: Vec<Option<Puesta>> = self.puestas.clone();
        if self.chip.atom() {
            let phy = dpio::Phy { chip: &self.chip, regs, control: &self.control_phy };
            if let Err(f) = phy.reanudar() {
                fallos.push(f);
            }
        }
        for c in &self.conectores {
            if let Some(p) = &c.panel {
                p.reanudar(&self.chip, regs);
            }
        }
        for i in 0..habia.len() {
            // Los registros se perdieron: no hay nada que apagar.
            self.puestas[i] = None;
        }
        fallos.append(&mut self.reanudar_redes(regs));
        for (i, a) in habia.iter().enumerate() {
            let Some(a) = a.as_ref().filter(|_| !self.conectores[i].muerto) else { continue };
            if let Err(f) = self.encender(regs, i, a.modo, a.fuente) {
                fallos.push(f);
                continue;
            }
            if let Some(p) = self.puestas[i].as_mut() {
                p.imagen = a.imagen;
                p.cursor = a.cursor;
                p.posicion = a.posicion;
                p.encima = a.encima;
                p.matriz = a.matriz;
                color::cargar(&self.chip, regs, p.tuberia, p.matriz.as_ref());
            }
            if let Err(f) = self.mostrar(regs, i) {
                fallos.push(f);
            }
        }
        fallos
    }

    /// Las superficies del firmware, para no poner búferes encima.
    pub fn superficies_del_firmware(&self) -> Vec<(u64, u64)> {
        self.originales
            .iter()
            .map(|o| (u64::from(o.plano.base), u64::from(o.plano.paso) * u64::from(o.puesta.fuente.1)))
            .collect()
    }
}
