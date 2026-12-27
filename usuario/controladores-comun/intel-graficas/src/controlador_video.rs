//! La gráfica como la usa el servicio `video`. Un cambio de pantalla es un plan
//! (otra lista de pantallas) que se valida entero antes de tocar nada; si al
//! llevarlo al hardware falla algo, se vuelve a la lista anterior.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::fallo::{Causa, Con, Fallo};
use controlador::familias::Comun;
use controlador::familias::video::*;
use controlador::modulo::{Contexto, Diario};
use controlador::pci::{Registros, dma};
use nv::interfaz::{CLON_REBANADA, Paquete};
use nv::Memoria;
use pantalla::canal_aux;
use pantalla::edid::Edid;

use crate::chip::Chip;
use crate::codec::Video;
use crate::energia::{self, Motores, Relojes};
use crate::enchufe::Enchufe;
use crate::estado::{Pantalla, PlanoPuesto, Puntero, mismos_tiempos};
use crate::marcas::Trozo;
use crate::mmio::Mmio;
use crate::motor::Copias;
use crate::memoria::{Bufer, Gestor};
use crate::planos::{self, Plano};
use crate::plataforma::{Plataforma, sin_reloj};
use crate::trabajos::sin_copias;
use crate::salidas::{self, Hw};
use crate::{audio, conectores, dmc, firmware, panel, pozos, tiempos, uc};

/// Pantallas a la vez: el DBuf se parte en dos.
const PANTALLAS: usize = 2;
pub(crate) const LADO_MAXIMO: u32 = 8192;
const PASO: u32 = 256;
const DPCD_REVISION: u32 = 0;
/// Los anillos de dibujo y de copias, para el reposo de los motores.
const ANILLOS: [u32; 2] = [0x2000, 0x22000];

pub(crate) struct Guardado {
    pub(crate) b: Bufer,
    pub(crate) forma: Option<Forma>,
    pub(crate) paso: u32,
}

pub struct Intel {
    aparato: nv::Aparato,
    pub(crate) hw: Hw,
    pub(crate) gestor: Gestor,
    /// Los motores de copias, dibujo y cómputo, si arrancaron.
    pub(crate) copias: Option<Copias>,
    /// Los motores de video, donde se saben usar.
    video: Option<Video>,
    /// El conector `n` es `enchufes[n - 1]`.
    enchufes: Vec<Enchufe>,
    conectados: Vec<bool>,
    pantallas: Vec<Pantalla>,
    /// Lo que había al arrancar, para `restaurar`.
    firmware: Vec<Pantalla>,
    pub(crate) bufers: BTreeMap<u32, Guardado>,
    siguiente: u32,
    pub(crate) diario: Diario,
    ausente: bool,
    relojes: Relojes,
    motores: Motores,
    dmc: Option<dmc::Programa>,
}

/// El inicio de un módulo de Intel: cada uno trae su chip y su plataforma.
///
/// `nombres_dmc` es el firmware del microcontrolador de pantalla de esa familia, por
/// orden de preferencia.
pub fn iniciar(
    contexto: Contexto,
    chip: Chip,
    plataforma: Box<dyn Plataforma>,
    nombres_dmc: &[&str],
) -> Result<Box<dyn ControladorVideo>, Fallo> {
    let Contexto { aparato, mut diario, recursos, firmware: fuente, .. } = contexto;
    let aparato = aparato.pci()?;
    aparato.bus_maestro(true).con("AparatoBusMaestro(true)")?;
    let registros = Registros::bar(&aparato, 0, 16 << 20)?;
    let mmio = Mmio::nuevo(registros, &chip);
    if mmio.ausente() {
        return Err(Fallo::ausente("la gráfica de Intel (sus registros contestan todo unos)"));
    }
    diario.anotar(format!("gráfica {}: pantalla {}, motores {}.{:02}", chip.nombre, chip.pantalla, chip.graficos / 100, chip.graficos % 100));
    // El recorte de reloj del GMBUS de estos PCH corrompe las lecturas.
    match chip.pantalla {
        9 | 10 if chip.es_atom9() => mmio.cambiar(0x4653c, 0, 1 << 14),
        9 => mmio.cambiar(0xc2020, 0, 1 << 31),
        _ => {}
    }
    energia::sin_estados_dc(&mmio);
    let relojes = Relojes::guardar(&mmio);
    let motores = Motores::nuevo(&mmio, &chip);
    let programa = (!nombres_dmc.is_empty())
        .then(|| fuente.primero(nombres_dmc).and_then(|(_, datos)| dmc::leer(&datos)))
        .and_then(|r| r.map_err(|f| diario.avisar(format!("sin DMC: {f}"))).ok());
    if let Some(p) = &programa {
        dmc::cargar(&mmio, &chip, p);
    }
    diario.anotar(motores.describir());
    let mut de_archivo = |nombres: &[&'static str]| {
        let leido = (!nombres.is_empty()).then(|| fuente.primero(nombres))?;
        leido.map(|(nombre, datos)| (String::from(nombre), datos)).map_err(|f| diario.avisar(f.texto)).ok()
    };
    let (nombres_guc, nombres_huc) = uc::nombres(&chip);
    let archivos = (de_archivo(nombres_guc), de_archivo(nombres_huc));
    let numero = aparato.config_leer(0x02, 2).con("leer el número de aparato de la configuración PCI")?;
    let revision = aparato.config_leer(0x08, 1).con("leer la revisión de la configuración PCI")?;
    let mut gestor = Gestor::nuevo(&aparato, &mmio, &chip)?;
    let mut hw = Hw::nuevo(mmio, chip, plataforma);
    let mut enchufes = conectores::de_la_maquina(&aparato, &chip, &recursos, &mut diario);
    let pantallas = firmware::leer(&mut hw, &mut gestor, &mut enchufes, &mut diario);
    let n = enchufes.len();
    let mut intel = Intel {
        aparato,
        hw,
        gestor,
        enchufes,
        conectados: vec![false; n],
        firmware: pantallas.clone(),
        pantallas,
        bufers: BTreeMap::new(),
        siguiente: 1,
        diario,
        ausente: false,
        relojes,
        motores,
        dmc: programa,
        copias: None,
        video: None,
    };
    // Después de leer lo del firmware: sus sitios en la GGTT ya están apartados.
    match Copias::nuevo(&intel.hw.mmio, &chip, &mut intel.gestor, (numero as u16, revision as u8), archivos) {
        Ok(c) => {
            intel.diario.anotar(c.describir());
            intel.copias = Some(c);
            intel.anotar_pegas();
        }
        Err(f) => intel.diario.avisar(format!("sin motores: {f}")),
    }
    // El video va por los mismos motores: sus contextos y su envío.
    if let Some(motores) = &mut intel.copias {
        match Video::nuevo(&intel.hw.mmio, &intel.hw.chip, &mut intel.gestor, motores) {
            Ok(v) => {
                intel.diario.anotar(v.describir());
                for a in &v.avisos {
                    intel.diario.avisar(a.clone());
                }
                intel.video = Some(v);
            }
            Err(f) => intel.diario.avisar(format!("sin video comprimido: {f}")),
        }
        intel.anotar_pegas();
    }
    if let Err(f) = intel.motores.reposar(&intel.hw.mmio, &intel.hw.chip, &ANILLOS) {
        intel.diario.avisar(format!("los motores no quedan en reposo: {f}"));
    }
    intel.mirar_conectores();
    Ok(Box::new(intel))
}

fn sin_video() -> Fallo {
    Fallo::no_soportado("video comprimido en esta gráfica: sus motores no arrancaron")
}

fn argumento(texto: impl Into<String>) -> Fallo {
    Fallo::nuevo(Causa::Argumento, texto)
}

/// Lo que se ve en el plano principal, sin salirse de la superficie.
fn plano_de(g: &Guardado, estado: &EstadoPlano, ancho: u32, alto: u32) -> Result<Plano, Fallo> {
    let forma = g.forma.ok_or_else(|| argumento("un plano de un búfer sin forma"))?;
    if !planos::FORMATOS.contains(&forma.formato) {
        return Err(Fallo::no_soportado(&format!("mostrar {:?}", forma.formato)));
    }
    let girado = match estado.giro {
        Giro::Ninguno => false,
        _ => return Err(Fallo::no_soportado("girar un plano")),
    };
    let o = estado.origen.unwrap_or(Zona2d { x: 0, y: 0, ancho, alto });
    if o.x.checked_add(o.ancho).is_none_or(|x| x > forma.ancho) || o.y.checked_add(o.alto).is_none_or(|y| y > forma.alto) || o.ancho == 0 || o.alto == 0 {
        return Err(argumento(format!("la zona {o:?} se sale de la superficie de {}×{}", forma.ancho, forma.alto)));
    }
    Ok(Plano {
        direccion: g.b.ggtt,
        paso: g.paso,
        formato: forma.formato,
        desde_x: o.x,
        desde_y: o.y,
        x: 0,
        y: 0,
        ancho: o.ancho,
        alto: o.alto,
        alfa: estado.alfa,
        mezcla: estado.mezcla,
        girado,
    })
}

/// Aplica al superpuesto su destino, recortando lo que queda fuera. `None` si no
/// se ve nada de él.
fn recortar(mut p: Plano, destino: Option<EnPantalla>, ancho: u32, alto: u32) -> Result<Option<Plano>, Fallo> {
    let d = destino.unwrap_or(EnPantalla { x: 0, y: 0, ancho, alto });
    if (d.ancho, d.alto) != (p.ancho, p.alto) {
        return Err(Fallo::no_soportado("escalar un plano"));
    }
    let (fuera_x, fuera_y) = (d.x.min(0).unsigned_abs(), d.y.min(0).unsigned_abs());
    let (x, y) = (d.x.max(0) as u32, d.y.max(0) as u32);
    if fuera_x >= p.ancho || fuera_y >= p.alto || x >= ancho || y >= alto {
        return Ok(None);
    }
    p.desde_x += fuera_x;
    p.desde_y += fuera_y;
    p.ancho = (p.ancho - fuera_x).min(ancho - x);
    p.alto = (p.alto - fuera_y).min(alto - y);
    p.x = x;
    p.y = y;
    Ok(Some(p))
}

impl Intel {
    fn indice(&self, conector: u32) -> Result<usize, Fallo> {
        let i = (conector as usize).checked_sub(1).filter(|&i| i < self.enchufes.len());
        i.ok_or_else(|| argumento(format!("no hay un conector {conector}")))
    }

    fn pantalla(&self, conector: u32) -> Result<&Pantalla, Fallo> {
        self.pantallas.iter().find(|p| p.conector == conector).ok_or_else(|| argumento(format!("el conector {conector} está apagado")))
    }

    /// Mira la presencia en cada puerto y, al aparecer algo en uno que admite
    /// las dos, qué habla.
    fn mirar_conectores(&mut self) -> bool {
        let mut cambio = false;
        for i in 0..self.enchufes.len() {
            let e = self.enchufes[i];
            let encendida = self.pantallas.iter().any(|p| p.conector == i as u32 + 1);
            let hay = if e.tipo == TipoConector::Edp {
                true
            } else {
                panel::enchufado(&self.hw.mmio, &self.hw.chip, e.puerto).unwrap_or_else(|| {
                    encendida || e.con_ddc(&self.hw.mmio, |d| pantalla::ddc::hablar(d, 0x50, &[0], &mut [0]).is_ok()).unwrap_or(false)
                })
            };
            if hay && !self.conectados[i] && !encendida && e.canal_aux.is_some() && e.par_gmbus.is_some() {
                let dp = e.con_aux(&self.hw.mmio, |a| canal_aux::leer_uno(a, DPCD_REVISION).is_ok()).unwrap_or(false);
                self.enchufes[i].tipo = if dp { TipoConector::DisplayPort } else { TipoConector::Hdmi };
            }
            cambio |= hay != self.conectados[i];
            self.conectados[i] = hay;
        }
        cambio
    }

    fn leer_edid(&self, i: usize) -> Result<Vec<u8>, Fallo> {
        let e = self.enchufes.get(i).ok_or_else(|| argumento("conector que no existe"))?;
        e.con_ddc(&self.hw.mmio, |d| pantalla::ddc::leer_edid(d)).ok_or_else(|| Fallo::no_soportado("leer el EDID de este puerto"))?
    }

    fn del_firmware(&self, conector: u32) -> Option<&Pantalla> {
        self.firmware.iter().find(|p| p.conector == conector)
    }

    /// Que el modo lo declare el monitor (o sea el del firmware) y que la
    /// gráfica llegue a su reloj.
    fn comprobar_modo(&self, i: usize, modo: &Modo, monitor: Option<&Edid>) -> Result<(), Fallo> {
        tiempos::valido(modo)?;
        let conector = i as u32 + 1;
        let del_firmware = self.del_firmware(conector).is_some_and(|p| mismos_tiempos(&p.modo, modo));
        let declarado = monitor.is_some_and(|m| m.modos().iter().any(|x| mismos_tiempos(x, modo)));
        if !del_firmware && !declarado {
            return Err(Fallo::no_soportado(&format!("{}×{} a {} kHz: el monitor no lo declara", modo.ancho, modo.alto, modo.reloj_khz)));
        }
        let chip = &self.hw.chip;
        if let Some(cdclk) = pozos::reloj_pantalla_khz(&self.hw.mmio, chip)
            && modo.reloj_khz > cdclk.saturating_mul(chip.pixeles_por_ciclo())
        {
            return Err(Fallo::no_soportado(&format!("{} kHz de píxel con el reloj de la pantalla (CDCLK) en {cdclk} kHz", modo.reloj_khz)));
        }
        Ok(())
    }

    /// La pantalla que resulta de encender el conector `i` en el plan.
    fn planear_salida(&self, plan: &[Pantalla], i: usize, pedido: &Encender) -> Result<Pantalla, Fallo> {
        let e = self.enchufes[i];
        let conector = i as u32 + 1;
        if !matches!(pedido.codificacion, Codificacion::Automatica | Codificacion::Rgb) {
            return Err(Fallo::no_soportado("mandar la imagen en YCbCr"));
        }
        if !matches!(pedido.bits, 0 | 8) {
            return Err(Fallo::no_soportado(&format!("{} bits por color en el cable (solo 8)", pedido.bits)));
        }
        if pedido.hdr.is_some() || !matches!(pedido.colorimetria, Colorimetria::Normal) {
            return Err(Fallo::no_soportado("HDR y otra colorimetría"));
        }
        let bytes = match &pedido.monitor {
            Some(b) => Some(b.clone()),
            None => self.leer_edid(i).ok(),
        };
        let monitor = bytes.as_deref().and_then(|b| Edid::leer(b).ok());
        let modo = pedido.modo;
        let senal = match e.tipo {
            TipoConector::Edp => TipoSenal::Panel,
            TipoConector::DisplayPort | TipoConector::UsbC => TipoSenal::DisplayPort,
            TipoConector::Dvi => TipoSenal::Dvi,
            _ if bytes.as_deref().is_some_and(salidas::es_hdmi) => TipoSenal::Hdmi,
            _ => TipoSenal::Dvi,
        };
        let puesta = plan.iter().find(|p| p.conector == conector);
        // Un panel fijo sigue a su modo propio y lo demás se escala a él.
        let nativo = (senal == TipoSenal::Panel).then(|| puesta.or_else(|| self.del_firmware(conector)).map(|p| p.modo)).flatten();
        let cable = match nativo {
            Some(n) if modo.ancho <= n.ancho && modo.alto <= n.alto && (modo.ancho, modo.alto) != (n.ancho, n.alto) => {
                tiempos::valido(&modo)?;
                n
            }
            _ => {
                self.comprobar_modo(i, &modo, monitor.as_ref())?;
                modo
            }
        };
        if matches!(senal, TipoSenal::Hdmi | TipoSenal::Dvi) {
            let tope = if self.hw.chip.pantalla == 9 { 300_000 } else { 594_000 };
            if cable.reloj_khz > tope {
                return Err(Fallo::no_soportado(&format!("{} kHz por HDMI o DVI (hasta {tope})", cable.reloj_khz)));
            }
        }
        let mut p = match puesta {
            Some(p) => p.clone(),
            None => {
                if plan.iter().filter(|p| !p.en_negro).count() >= PANTALLAS {
                    return Err(Fallo::no_soportado(&format!("más de {PANTALLAS} pantallas a la vez")));
                }
                let tuberia = (0..self.hw.chip.tuberias)
                    .find(|t| plan.iter().all(|p| p.tuberia != *t))
                    .ok_or_else(|| Fallo::no_soportado("otra pantalla: no queda una tubería libre"))?;
                // Antes de Tiger Lake el panel del puerto A va por su propio transcodificador.
                let trans = if !self.hw.chip.transcodificador_nuevo() && e.puerto == 0 { tiempos::TRANS_EDP } else { tiempos::trans(tuberia) };
                Pantalla {
                    conector,
                    puerto: e.puerto,
                    tuberia,
                    trans,
                    senal,
                    modo: cable,
                    origen: (modo.ancho, modo.alto),
                    primario: None,
                    superpuesto: None,
                    puntero: None,
                    puntero_en: (0, 0),
                    gama: None,
                    parte: Trozo::default(),
                    enlace: None,
                    en_negro: false,
                }
            }
        };
        let existe = puesta.is_some();
        let cambia_cable = !existe || !mismos_tiempos(&p.modo, &cable) || p.senal != senal;
        if cambia_cable && !self.hw.plataforma.cambia_reloj(e.puerto) {
            // Sin programar el reloj solo se puede seguir con el enlace que ya hay.
            let cabe = matches!(senal, TipoSenal::DisplayPort | TipoSenal::Panel)
                && existe
                && p.enlace.is_some_and(|l| l.alcanza(cable.reloj_khz, 24 * 16));
            if !cabe {
                return Err(sin_reloj(e.puerto));
            }
        }
        if !cambia_cable {
            // El reloj que quedó medido del firmware se conserva.
        } else {
            p.modo = cable;
        }
        p.senal = senal;
        p.origen = (modo.ancho, modo.alto);
        p.en_negro = false;
        Ok(p)
    }

    fn planear_planos(&self, p: &mut Pantalla, c: &CambioPantalla) -> Result<(), Fallo> {
        let (ancho, alto) = p.origen;
        for cambio in &c.planos {
            let puesto = match &cambio.estado {
                None => None,
                Some(estado) => {
                    let g = self.mostrable(estado.bufer)?;
                    let plano = match cambio.plano {
                        ClasePlano::Primario => {
                            let entero = EnPantalla { x: 0, y: 0, ancho, alto };
                            let plano = plano_de(g, estado, ancho, alto)?;
                            if estado.destino.is_some_and(|d| d != entero) || (plano.ancho, plano.alto) != (ancho, alto) {
                                return Err(Fallo::no_soportado("un plano principal que no cubre justo la pantalla"));
                            }
                            Some(plano)
                        }
                        ClasePlano::Superpuesto(0) => {
                            let forma = g.forma.ok_or_else(|| argumento("un plano de un búfer sin forma"))?;
                            let plano = plano_de(g, estado, forma.ancho, forma.alto)?;
                            recortar(plano, estado.destino, ancho, alto)?
                        }
                        ClasePlano::Superpuesto(n) => return Err(Fallo::no_soportado(&format!("el plano superpuesto {n}"))),
                    };
                    plano.map(|plano| PlanoPuesto { bufer: Some(estado.bufer), plano })
                }
            };
            match cambio.plano {
                ClasePlano::Primario => p.primario = puesto,
                ClasePlano::Superpuesto(0) => p.superpuesto = puesto,
                ClasePlano::Superpuesto(_) => {}
            }
        }
        if let Some(primario) = p.primario
            && (primario.plano.ancho, primario.plano.alto) != (ancho, alto)
        {
            return Err(argumento("al cambiar el modo hace falta un plano principal de ese tamaño"));
        }
        if let Some(cursor) = &c.cursor {
            p.puntero = match cursor {
                None => None,
                Some(forma) => {
                    let g = self.mostrable(forma.bufer)?;
                    let f = g.forma.ok_or_else(|| argumento("un puntero de un búfer sin forma"))?;
                    if f.ancho != f.alto || !matches!(f.ancho, 64 | 128 | 256) || g.paso != f.ancho.saturating_mul(4) || f.formato != Formato::Argb8888 {
                        return Err(Fallo::no_soportado("un puntero que no es ARGB de 64, 128 o 256 de lado"));
                    }
                    Some(Puntero { bufer: forma.bufer, direccion: g.b.ggtt, lado: f.ancho, punta: forma.punta })
                }
            };
        }
        if let Some(gama) = &c.gama {
            p.gama = gama.clone();
        }
        if c.matriz.is_some_and(|m| m.is_some()) {
            return Err(Fallo::no_soportado("la matriz de color"));
        }
        if c.variable == Some(true) {
            return Err(Fallo::no_soportado("la frecuencia variable"));
        }
        Ok(())
    }

    /// Parte el búfer de pantalla entre las tuberías del plan.
    fn repartir_partes(&self, plan: &mut [Pantalla]) {
        let total = self.hw.chip.bloques_dbuf();
        if plan.len() == 1 {
            if plan[0].parte.largo() == 0 {
                let hasta = if total >= 2048 { total / 2 } else { total };
                plan[0].parte = Trozo { desde: 0, hasta };
            }
            return;
        }
        if let [a, b] = plan {
            let separadas = a.parte.largo() > 0 && b.parte.largo() > 0 && (a.parte.hasta <= b.parte.desde || b.parte.hasta <= a.parte.desde);
            if separadas {
                return;
            }
            let (baja, alta) = (Trozo { desde: 0, hasta: total / 2 }, Trozo { desde: total / 2, hasta: total });
            // En Tiger Lake la tubería A va en la porción alta.
            let a_abajo = (a.tuberia < b.tuberia) != (self.hw.chip.pantalla == 12);
            (a.parte, b.parte) = if a_abajo { (baja, alta) } else { (alta, baja) };
        }
    }

    fn planear(&mut self, cambios: &[CambioPantalla]) -> Result<Vec<Pantalla>, Fallo> {
        let mut plan = self.pantallas.clone();
        for c in cambios {
            let i = self.indice(c.conector)?;
            let puesta = plan.iter().position(|p| p.conector == c.conector);
            let j = match &c.senal {
                Some(Senal::Apagar) => {
                    if let Some(j) = puesta {
                        if self.hw.plataforma.cambia_reloj(plan[j].puerto) {
                            plan.remove(j);
                        } else {
                            let p = &mut plan[j];
                            (p.en_negro, p.primario, p.superpuesto, p.puntero) = (true, None, None, None);
                        }
                    }
                    continue;
                }
                Some(Senal::Encender(pedido)) => {
                    let p = self.planear_salida(&plan, i, pedido)?;
                    match puesta {
                        Some(j) => {
                            plan[j] = p;
                            j
                        }
                        None => {
                            plan.push(p);
                            plan.len() - 1
                        }
                    }
                }
                None => puesta.ok_or_else(|| argumento(format!("el conector {} está apagado", c.conector)))?,
            };
            self.planear_planos(&mut plan[j], c)?;
        }
        self.repartir_partes(&mut plan);
        for p in &plan {
            self.hw.caben(p)?;
        }
        Ok(plan)
    }

    /// Lleva el hardware de `self.pantallas` a `plan`. Al fallar, `pantallas`
    /// dice lo que quedó: la que falló se da por apagada.
    fn ejecutar(&mut self, plan: &[Pantalla]) -> Result<(), Fallo> {
        let misma = |a: &Pantalla, b: &Pantalla| a.conector == b.conector && a.tuberia == b.tuberia && a.puerto == b.puerto && a.trans == b.trans;
        let mut i = 0;
        while i < self.pantallas.len() {
            if plan.iter().any(|p| misma(p, &self.pantallas[i])) {
                i += 1;
                continue;
            }
            let vieja = self.pantallas.remove(i);
            let e = self.enchufes[self.indice(vieja.conector)?];
            self.hw.apagar(&vieja, &e)?;
        }
        // Primero las que ya estaban: así sueltan su parte del búfer de
        // pantalla antes de que la tome otra.
        let mut movidas = false;
        for p in plan {
            let Some(i) = self.pantallas.iter().position(|x| misma(x, p)) else { continue };
            let vieja = self.pantallas.remove(i);
            movidas |= vieja.parte != p.parte;
            let e = self.enchufes[self.indice(p.conector)?];
            let mut nueva = p.clone();
            self.hw.cambiar(&vieja, &mut nueva, &e)?;
            self.pantallas.insert(i, nueva);
        }
        if movidas {
            for p in &self.pantallas {
                tiempos::esperar_cuadro(&self.hw.mmio, p.tuberia)?;
            }
        }
        for p in plan {
            if self.pantallas.iter().any(|x| misma(x, p)) {
                continue;
            }
            let e = self.enchufes[self.indice(p.conector)?];
            let mut nueva = p.clone();
            self.hw.encender(&mut nueva, &e)?;
            self.pantallas.push(nueva);
        }
        Ok(())
    }

    /// `ejecutar`, volviendo a lo anterior si falla.
    fn llevar(&mut self, plan: &[Pantalla]) -> Result<(), Fallo> {
        dma::barrera();
        let antes = self.pantallas.clone();
        let Err(mut fallo) = self.ejecutar(plan) else { return Ok(()) };
        self.diario.avisar(format!("FALLO al cambiar la pantalla, se vuelve a lo anterior: {fallo}"));
        if let Err(vuelta) = self.ejecutar(&antes) {
            fallo.texto = format!("{}; y al volver a lo anterior: {}", fallo.texto, vuelta);
        }
        Err(fallo)
    }

    /// Da número a un búfer y lo pone a la vista del módulo.
    pub(crate) fn registrar(&mut self, b: Bufer, forma: Option<Forma>, paso: u32) -> Result<BuferCreado, Fallo> {
        let memoria: Memoria = match b.memoria.clonar(CLON_REBANADA, 0, b.bytes) {
            Ok(m) => m,
            Err(e) => {
                self.gestor.soltar(&self.hw.mmio, b);
                return Err(Fallo::sistema("MemoriaClonar", e));
            }
        };
        let id = self.siguiente;
        self.siguiente = id.checked_add(1).ok_or_else(|| Fallo::nuevo(Causa::Lleno, "se acabaron los números de búfer"))?;
        if let Some(c) = &mut self.copias
            && let Err(f) = c.mapear_modulo(&mut self.gestor, &b)
        {
            self.gestor.soltar(&self.hw.mmio, b);
            return Err(f);
        }
        let creado = BuferCreado { id, paso, bytes: b.bytes, direccion: b.ggtt, memoria };
        self.bufers.insert(id, Guardado { b, forma, paso });
        Ok(creado)
    }

    /// Un búfer que la pantalla puede leer: en una tarjeta, solo su memoria.
    fn mostrable(&self, id: u32) -> Result<&Guardado, Fallo> {
        let g = self.bufer(id)?;
        if self.hw.chip.discreta && !g.b.en_lmem {
            return Err(Fallo::no_soportado("mostrar memoria del sistema en una tarjeta: hay que copiarla antes a la suya"));
        }
        Ok(g)
    }

    fn bufer(&self, id: u32) -> Result<&Guardado, Fallo> {
        self.bufers.get(&id).ok_or_else(|| argumento(format!("no hay un búfer {id}")))
    }

    fn usa(p: &Pantalla, bufer: u32) -> bool {
        [p.primario, p.superpuesto].iter().flatten().any(|x| x.bufer == Some(bufer)) || p.puntero.is_some_and(|c| c.bufer == bufer)
    }
}

impl Drop for Intel {
    /// La pantalla vuelve a la imagen del firmware y la gráfica deja de leer la
    /// memoria del sistema antes de que se suelte.
    fn drop(&mut self) {
        if self.ausente {
            return;
        }
        for f in self.restaurar() {
            nv::eprintln!("video: al soltar la gráfica de Intel: {}", f);
        }
        if let Some(c) = &mut self.copias
            && let Err(f) = c.parar(&self.hw.mmio)
        {
            nv::eprintln!("video: al parar los motores: {}", f);
        }
        if let Err(e) = self.aparato.bus_maestro(false) {
            nv::eprintln!("video: AparatoBusMaestro(false): {:?}", e);
        }
    }
}

impl Comun for Intel {
    fn describir(&self) -> String {
        let chip = &self.hw.chip;
        let mut s = format!(
            "gráfica Intel {} (pantalla {}, motores {}.{:02}{})\n",
            chip.nombre,
            chip.pantalla,
            chip.graficos / 100,
            chip.graficos % 100,
            if chip.discreta { ", memoria propia" } else { "" }
        );
        if let Some(c) = &self.copias {
            s.push_str(&format!("{}\n", c.describir()));
        }
        for (i, e) in self.enchufes.iter().enumerate() {
            s.push_str(&format!("conector {}: {:?}, puerto {}, {}\n", i + 1, e.tipo, e.puerto, if self.conectados[i] { "enchufado" } else { "libre" }));
        }
        for p in &self.pantallas {
            s.push_str(&format!(
                "tubería {}: conector {}, {:?}, {}×{} a {} kHz, enlace {:?}, búfer de pantalla {}..{}{}\n",
                p.tuberia,
                p.conector,
                p.senal,
                p.modo.ancho,
                p.modo.alto,
                p.modo.reloj_khz,
                p.enlace,
                p.parte.desde,
                p.parte.hasta,
                if p.en_negro { ", en negro" } else { "" }
            ));
        }
        s
    }

    fn diario(&self) -> Vec<String> {
        self.diario.lineas().to_vec()
    }

    fn ausente(&self) -> bool {
        self.ausente
    }

    fn suspender(&mut self) -> Vec<String> {
        let mut notas = Vec::new();
        if let Err(f) = self.terminar() {
            notas.push(format!("FALLO al acabar las copias antes de dormir: {f}"));
        }
        for p in self.pantallas.clone() {
            let Ok(i) = self.indice(p.conector) else { continue };
            if let Err(f) = self.hw.apagar(&p, &self.enchufes[i]) {
                notas.push(format!("FALLO al apagar la tubería {}: {f}", p.tuberia));
            }
        }
        if let Err(f) = self.motores.sin_reposo(&self.hw.mmio, &self.hw.chip) {
            notas.push(format!("FALLO al sacar los motores del reposo: {f}"));
        }
        let propios: Vec<&Bufer> = self.bufers.values().map(|g| &g.b).collect();
        let fallos = match &mut self.copias {
            Some(c) => c.dormir(&self.hw.mmio, &mut self.gestor, &propios),
            None => self.gestor.guardar_propia(&[]).err().into_iter().collect(),
        };
        notas.extend(fallos.iter().map(|f| format!("FALLO al dormir los motores: {f}")));
        if let Err(e) = self.aparato.bus_maestro(false) {
            notas.push(format!("FALLO AparatoBusMaestro(false): {e:?}"));
        }
        notas
    }

    fn reanudar(&mut self) -> Result<Reanudacion, Fallo> {
        self.aparato.bus_maestro(true).con("AparatoBusMaestro(true)")?;
        if self.hw.mmio.ausente() {
            self.ausente = true;
            return Err(Fallo::ausente("la gráfica al despertar"));
        }
        for g in self.bufers.values() {
            self.gestor.reponer(&self.hw.mmio, &g.b);
        }
        let mut notas = Vec::new();
        energia::sin_estados_dc(&self.hw.mmio);
        if let Err(f) = pozos::base(&self.hw.mmio, &self.hw.chip) {
            notas.push(format!("FALLO al encender la energía de la pantalla: {f}"));
        }
        if let Err(f) = self.relojes.reponer(&self.hw.mmio, &self.hw.chip) {
            notas.push(format!("FALLO al reponer el reloj de la pantalla (CDCLK): {f}"));
        }
        if let Some(p) = &self.dmc {
            dmc::cargar(&self.hw.mmio, &self.hw.chip, p);
        }
        if let Err(f) = self.motores.reposar(&self.hw.mmio, &self.hw.chip, &ANILLOS).and_then(|()| self.motores.repetir(&self.hw.mmio)) {
            notas.push(format!("los motores quedaron sin ajustar: {f}"));
        }
        let vuelta = match &mut self.copias {
            Some(c) => c.reanudar(&self.hw.mmio, &mut self.gestor),
            None => self.gestor.devolver_propia(),
        };
        if let Err(f) = vuelta {
            notas.push(format!("FALLO al volver a poner en marcha los motores: {f}"));
        }
        if let (Some(v), Some(c)) = (&mut self.video, &mut self.copias) {
            v.reanudar(&self.hw.mmio, &mut self.gestor, c);
        }
        self.anotar_pegas();
        // Lo encendido es lo que diga el hardware ahora; lo demás lo vuelve a
        // pedir el servicio.
        let ahora = firmware::leer(&mut self.hw, &mut self.gestor, &mut self.enchufes, &mut self.diario);
        self.conectados.resize(self.enchufes.len(), false);
        self.pantallas = ahora;
        Ok(Reanudacion { retomado: true, perdidas: 0, notas })
    }
}

impl ControladorVideo for Intel {
    fn grafica(&self) -> String {
        format!("gráfica Intel {}", self.hw.chip.nombre)
    }

    fn capacidades(&self) -> Capacidades {
        Capacidades {
            pantallas: PANTALLAS as u32,
            superpuestos: 1,
            cursor: Some((256, 256)),
            lado_maximo: LADO_MAXIMO,
            formatos: planos::FORMATOS.to_vec(),
            gama: 256,
            bits: 8,
            sonido: true,
            // Una tarjeta solo muestra lo suyo: lo ajeno le sirve para copiarlo.
            importa: !self.hw.chip.discreta,
            operaciones: self.operaciones(),
            motores: self.copias.as_ref().map(Copias::motores).unwrap_or_default(),
            dibuja: self.copias.as_ref().is_some_and(Copias::calcula),
            arquitectura: if self.copias.is_some() {
                format!("intel-gen{}.{:02}", self.hw.chip.graficos / 100, self.hw.chip.graficos % 100)
            } else {
                String::new()
            },
            codecs: self.video.as_ref().map(Video::capacidades).unwrap_or_default(),
            ..Capacidades::default()
        }
    }

    fn conectores(&mut self) -> Result<Vec<EstadoConector>, Fallo> {
        self.mirar_conectores();
        Ok(self
            .enchufes
            .iter()
            .enumerate()
            .map(|(i, e)| EstadoConector {
                id: i as u32 + 1,
                tipo: e.tipo,
                conectado: self.conectados[i],
                rama: None,
                brillo: e.tipo == TipoConector::Edp && panel::brillo(&self.hw.mmio, &self.hw.chip).is_some(),
            })
            .collect())
    }

    fn edid(&mut self, conector: u32) -> Result<Vec<u8>, Fallo> {
        let i = self.indice(conector)?;
        self.leer_edid(i)
    }

    fn modos(&mut self, conector: u32) -> Result<Option<Vec<Modo>>, Fallo> {
        let i = self.indice(conector)?;
        let e = self.enchufes[i];
        if e.canal_aux.is_some() || e.par_gmbus.is_some() {
            return Ok(None);
        }
        // Sin canal con el monitor solo se conoce el modo que dejó el firmware.
        Ok(self.del_firmware(conector).map(|p| vec![Modo { preferido: true, ..p.modo }]))
    }

    fn encendidas(&self) -> Vec<Encendida> {
        self.pantallas
            .iter()
            .filter(|p| !p.en_negro)
            .map(|p| Encendida {
                conector: p.conector,
                modo: Modo { ancho: p.origen.0, alto: p.origen.1, ..p.modo },
                senal: p.senal,
                reloj_khz: p.modo.reloj_khz,
                superficie: p.primario.and_then(|x| {
                    let formato = x.plano.formato.pixel()?;
                    Some(Superficie { direccion: x.plano.direccion, ancho: x.plano.ancho, alto: x.plano.alto, paso: x.plano.paso, formato })
                }),
            })
            .collect()
    }

    fn i2c_monitor(&mut self, conector: u32, direccion: u8, escribir: &[u8], leer: &mut [u8]) -> Result<(), Fallo> {
        let e = self.enchufes[self.indice(conector)?];
        e.con_ddc(&self.hw.mmio, |d| pantalla::ddc::hablar(d, direccion, escribir, leer))
            .ok_or_else(|| Fallo::no_soportado("hablar con el monitor por I²C en este puerto"))?
    }

    fn crear_bufer(&mut self, pedido: &PedidoBufer) -> Result<BuferCreado, Fallo> {
        let (paso, bytes) = match &pedido.forma {
            Some(f) => {
                if f.ancho == 0 || f.alto == 0 || f.ancho > LADO_MAXIMO || f.alto > LADO_MAXIMO {
                    return Err(argumento(format!("superficie de {}×{}: cada lado va de 1 a {LADO_MAXIMO}", f.ancho, f.alto)));
                }
                let paso = (f.ancho * f.formato.bytes()).next_multiple_of(PASO);
                let lineas = if f.formato.con_croma() { f.alto + f.alto.div_ceil(2) } else { f.alto };
                // El puntero se guarda sin relleno: la gráfica lo lee así.
                let paso = if f.formato == Formato::Argb8888 && f.ancho == f.alto && f.ancho == 64 { 256 } else { paso };
                (paso, u64::from(paso) * u64::from(lineas))
            }
            None => (0, pedido.bytes),
        };
        if bytes == 0 || bytes > 1 << 30 {
            return Err(argumento(format!("búfer de {bytes} bytes: va de 1 byte a 1 GiB")));
        }
        let b = self.gestor.crear(&self.hw.mmio, bytes, pedido.donde == Donde::Video)?;
        self.registrar(b, pedido.forma, paso)
    }

    fn destruir_bufer(&mut self, bufer: u32) -> Result<(), Fallo> {
        self.bufer(bufer)?;
        // Antes de soltar la memoria, nada la puede estar mostrando.
        let mut plan = self.pantallas.clone();
        let mut mostraba = false;
        for p in &mut plan {
            if Intel::usa(p, bufer) {
                mostraba = true;
                p.primario = p.primario.filter(|x| x.bufer != Some(bufer));
                p.superpuesto = p.superpuesto.filter(|x| x.bufer != Some(bufer));
                p.puntero = p.puntero.filter(|c| c.bufer != bufer);
            }
        }
        if mostraba {
            self.llevar(&plan)?;
            for p in &plan {
                tiempos::esperar_cuadro(&self.hw.mmio, p.tuberia)?;
            }
        }
        // Ni el motor de copias puede estar tocándola. Si se colgó, ya quedó
        // reiniciado.
        if let Err(f) = self.terminar() {
            self.diario.avisar(format!("al soltar el búfer {bufer}: {f}"));
        }
        if let Some(g) = self.bufers.remove(&bufer) {
            if let Some(c) = &mut self.copias {
                c.olvidar(&mut self.gestor, bufer, g.b.ggtt, g.b.bytes);
            }
            self.gestor.soltar(&self.hw.mmio, g.b);
        }
        Ok(())
    }

    fn importar(&mut self, pedido: &PedidoImportar<'_>) -> Result<BuferCreado, Fallo> {
        self.traer(pedido)
    }

    fn imagen_nucleo(&self, bufer: u32) -> Option<(&Memoria, u64)> {
        let g = self.bufers.get(&bufer)?;
        self.gestor.en_apertura(&g.b)
    }

    fn memoria(&self) -> EstadoMemoria {
        let (video, visible, video_libre) = self.gestor.video();
        EstadoMemoria { video, visible, video_libre, sistema: self.gestor.sistema_bytes }
    }

    fn comprobar(&mut self, cambios: &[CambioPantalla]) -> Result<(), Fallo> {
        self.planear(cambios).map(|_| ())
    }

    fn aplicar(&mut self, cambios: &[CambioPantalla], cuando: Cuando) -> Result<(), Fallo> {
        if matches!(cuando, Cuando::ConAviso(_) | Cuando::Inmediato) {
            return Err(Fallo::no_soportado("avisar cuándo entra un cambio o cortar el cuadro"));
        }
        let plan = self.planear(cambios)?;
        self.llevar(&plan)?;
        if cuando == Cuando::EnVsync {
            for c in cambios {
                if let Ok(p) = self.pantalla(c.conector)
                    && !p.en_negro
                {
                    tiempos::esperar_cuadro(&self.hw.mmio, p.tuberia)?;
                }
            }
        }
        Ok(())
    }

    fn terminar_cambio(&mut self, conector: u32) -> Result<(), Fallo> {
        match self.pantalla(conector) {
            Ok(p) if !p.en_negro => tiempos::esperar_cuadro(&self.hw.mmio, p.tuberia),
            _ => Ok(()),
        }
    }

    fn mover_cursor(&mut self, conector: u32, x: i32, y: i32) -> Result<(), Fallo> {
        let p = self.pantallas.iter_mut().find(|p| p.conector == conector);
        let p = p.ok_or_else(|| argumento(format!("el conector {conector} está apagado")))?;
        p.puntero_en = (x, y);
        if let Some(c) = p.puntero {
            planos::mover_cursor(&self.hw.mmio, p.tuberia, x.saturating_sub(c.punta.0 as i32), y.saturating_sub(c.punta.1 as i32));
        }
        Ok(())
    }

    fn esperar_vsync(&mut self, conector: u32) -> Result<i64, Fallo> {
        let tuberia = self.pantalla(conector)?.tuberia;
        tiempos::esperar_cuadro(&self.hw.mmio, tuberia)?;
        Ok(nv::tiempo::monotonico())
    }

    fn comprobar_imagen(&mut self, conector: u32, bufer: u32) -> Result<Option<String>, Fallo> {
        let p = self.pantalla(conector)?;
        let esperado = self.bufer(bufer)?.b.ggtt;
        let (tuberia, t) = (p.tuberia, p.trans);
        tiempos::esperar_cuadro(&self.hw.mmio, tuberia)?;
        let leido = planos::en_uso(&self.hw.mmio, tuberia, 0);
        if tiempos::encendido(&self.hw.mmio, t) && leido == esperado {
            return Ok(None);
        }
        Err(Fallo::protocolo(format!("la tubería {tuberia} lee {leido:#x} y no {esperado:#x}")))
    }

    fn restaurar(&mut self) -> Vec<Fallo> {
        let mut plan = self.firmware.clone();
        // Las partes del búfer de pantalla vuelven a ser válidas entre sí.
        self.repartir_partes(&mut plan);
        let mut fallos = Vec::new();
        if let Err(f) = self.llevar(&plan) {
            fallos.push(f.en("volver a la imagen del firmware"));
        }
        fallos
    }

    fn encender_audio(&mut self, conector: u32, _monitor: &AudioMonitor) -> Result<(), Fallo> {
        let p = self.pantalla(conector)?;
        let n = salidas::numero(p.trans).ok_or_else(|| Fallo::no_soportado("sonido por el transcodificador del panel"))?;
        if !p.senal.lleva_sonido() {
            return Err(Fallo::no_soportado("sonido por una señal sin audio"));
        }
        audio::encender(&self.hw.mmio, n, p.senal == TipoSenal::DisplayPort, p.modo.reloj_khz);
        Ok(())
    }

    fn apagar_audio(&mut self, conector: u32) {
        if let Ok(p) = self.pantalla(conector)
            && let Some(n) = salidas::numero(p.trans)
        {
            audio::apagar(&self.hw.mmio, n);
        }
    }

    fn brillo(&mut self, conector: u32) -> Result<u16, Fallo> {
        let e = self.enchufes[self.indice(conector)?];
        if e.tipo != TipoConector::Edp {
            return Err(Fallo::no_soportado("el brillo de un monitor externo"));
        }
        panel::brillo(&self.hw.mmio, &self.hw.chip).ok_or_else(|| Fallo::no_soportado("el brillo (la luz del panel no la configuró el firmware)"))
    }

    fn fijar_brillo(&mut self, conector: u32, brillo: u16) -> Result<(), Fallo> {
        let e = self.enchufes[self.indice(conector)?];
        if e.tipo != TipoConector::Edp {
            return Err(Fallo::no_soportado("el brillo de un monitor externo"));
        }
        panel::fijar_brillo(&self.hw.mmio, &self.hw.chip, brillo)
    }

    fn medidas(&mut self) -> Medidas {
        self.motores.medidas(&self.hw.mmio, &self.hw.chip)
    }

    fn fijar_perfil(&mut self, perfil: Perfil) -> Result<(), Fallo> {
        // Desde DG2 la frecuencia la lleva el GuC.
        match self.copias.as_mut().and_then(|c| c.fijar_perfil(&self.hw.mmio, perfil)) {
            Some(r) => r,
            None => self.motores.fijar_perfil(&self.hw.mmio, perfil),
        }
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Vec<Suceso> {
        // No se piden interrupciones: la presencia y el vsync se sondean.
        Vec::new()
    }

    fn vigilar(&mut self) -> Vec<Suceso> {
        if self.ausente {
            return Vec::new();
        }
        if self.hw.mmio.ausente() {
            self.ausente = true;
            return vec![Suceso::Aviso(String::from("la gráfica de Intel ya no contesta"))];
        }
        let mut sucesos = if self.mirar_conectores() { vec![Suceso::Conectores] } else { Vec::new() };
        if let Some(aviso) = self.copias.as_mut().and_then(|c| c.vigilar(&self.hw.mmio)) {
            sucesos.push(Suceso::Aviso(aviso));
            sucesos.push(Suceso::Recuperado { perdio_memoria: false });
        }
        self.anotar_pegas();
        sucesos
    }

    fn reiniciar(&mut self) -> Result<Vec<Suceso>, Fallo> {
        let (copias, mmio) = self.motor()?;
        copias.reiniciar(mmio)?;
        self.anotar_pegas();
        Ok(vec![Suceso::Recuperado { perdio_memoria: false }])
    }

    fn operar(&mut self, op: &Operacion2d) -> Result<u64, Fallo> {
        self.operacion(op)
    }

    fn abrir_codec(&mut self, cliente: u32, pedido: &PedidoCodec) -> Result<u32, Fallo> {
        self.video.as_mut().ok_or_else(sin_video)?.abrir(cliente, pedido)
    }

    fn cerrar_codec(&mut self, codec: u32) -> Result<(), Fallo> {
        if let (Some(v), Some(c)) = (&mut self.video, &mut self.copias) {
            v.cerrar(&self.hw.mmio, &mut self.gestor, c, codec);
        }
        Ok(())
    }

    fn decodificar(&mut self, codec: u32, cuadro: &Decodificar<'_>) -> Result<u64, Fallo> {
        let v = self.video.as_mut().ok_or_else(sin_video)?;
        let motores = self.copias.as_mut().ok_or_else(sin_video)?;
        v.decodificar(&self.hw.mmio, &mut self.gestor, motores, codec, cuadro, &self.bufers)
    }

    fn esperar_valla(&mut self, motor: Option<Motor>, valla: u64, plazo_us: u64) -> Result<(), Fallo> {
        if let Some(v) = self.video.as_ref().filter(|_| Video::es_suyo(valla)) {
            return v.estado(valla).map(|_| ());
        }
        let (copias, mmio) = self.motor()?;
        if let Some(m) = motor.filter(|m| !copias.motores().contains(m)) {
            return Err(Fallo::no_soportado(&format!("el motor {m:?} en esta gráfica")));
        }
        copias.esperar(mmio, valla, plazo_us)
    }

    fn terminar(&mut self) -> Result<(), Fallo> {
        match &mut self.copias {
            Some(c) => c.terminar(&self.hw.mmio),
            None => Ok(()),
        }
    }

    fn abrir_cliente(&mut self) -> Result<u32, Fallo> {
        let mmio = &self.hw.mmio;
        let gestor = &mut self.gestor;
        self.copias.as_mut().ok_or_else(sin_copias)?.abrir_cliente(mmio, gestor)
    }

    fn cerrar_cliente(&mut self, cliente: u32) -> Result<(), Fallo> {
        let mmio = &self.hw.mmio;
        let gestor = &mut self.gestor;
        if let (Some(v), Some(c)) = (&mut self.video, &mut self.copias) {
            v.cerrar_cliente(mmio, gestor, c, cliente);
        }
        self.copias.as_mut().ok_or_else(sin_copias)?.cerrar_cliente(mmio, gestor, cliente)
    }

    fn mapear(&mut self, cliente: u32, bufer: u32, direccion: u64, escribir: bool, _ejecutar: bool) -> Result<(), Fallo> {
        let g = self.bufers.get(&bufer).ok_or_else(|| argumento(format!("no hay un búfer {bufer}")))?;
        if direccion < INICIO_CLIENTE || direccion.checked_add(g.b.bytes).is_none_or(|f| f > FIN_CLIENTE) {
            return Err(argumento(format!("la dirección {direccion:#x} está fuera de lo que puede usar un cliente")));
        }
        self.copias.as_mut().ok_or_else(sin_copias)?.mapear(&mut self.gestor, cliente, bufer, &g.b, direccion, escribir)
    }

    fn desmapear(&mut self, cliente: u32, direccion: u64) -> Result<(), Fallo> {
        let mmio = &self.hw.mmio;
        let gestor = &mut self.gestor;
        self.copias.as_mut().ok_or_else(sin_copias)?.desmapear(mmio, gestor, cliente, direccion)
    }

    fn ordenar(&mut self, cliente: u32, motor: Motor, palabras: &[u32]) -> Result<u64, Fallo> {
        let copias = self.copias.as_mut().ok_or_else(sin_copias)?;
        copias.ordenar(&self.hw.mmio, &mut self.gestor, cliente, motor, palabras)
    }

    fn dibujar(&mut self, cliente: u32, cuadro: &Cuadro) -> Result<u64, Fallo> {
        self.copias.as_mut().ok_or_else(sin_copias)?.dibujar(&self.hw.mmio, &mut self.gestor, cliente, cuadro)
    }

    fn estado_trabajo(&mut self, trabajo: u64) -> Result<EstadoTrabajo, Fallo> {
        if let Some(v) = self.video.as_ref().filter(|_| Video::es_suyo(trabajo)) {
            return v.estado(trabajo);
        }
        self.motor()?.0.estado(trabajo)
    }

    fn esperar_trabajo(&mut self, trabajo: u64) -> Result<(), Fallo> {
        if let Some(v) = self.video.as_ref().filter(|_| Video::es_suyo(trabajo)) {
            return v.estado(trabajo).map(|_| ());
        }
        let (copias, mmio) = self.motor()?;
        copias.esperar(mmio, trabajo, 2_000_000)
    }

    fn probar(&mut self, parte: Parte) -> Vec<Comprobacion> {
        match parte {
            Parte::Aceleracion => self.probar_copias(),
            Parte::Dibujo => self.probar_dibujo(),
            _ => Vec::new(),
        }
    }
}
