//! La gráfica como la usa el servicio `video`. Un cambio de pantalla es un plan
//! (otra lista de pantallas) que se valida entero antes de tocar nada; si al
//! llevarlo al hardware falla algo, se vuelve a la lista anterior.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::Cell;

use biblioteca as nv;
use controlador::fallo::{Causa, Con, Fallo};
use controlador::familias::Comun;
use controlador::familias::video::*;
use controlador::modulo::{Contexto, Diario};
use controlador::pci::{Registros, dma};
use nv::interfaz::{CLON_REBANADA, Paquete};
use nv::Memoria;
use pantalla::edid::Edid;
use pantalla::{canal_aux, enlace, mst};

use crate::chip::Chip;
use crate::codec::Video;
use crate::energia::{self, Motores, Relojes};
use crate::enchufe::Enchufe;
use crate::estado::{FlujoMst, Pantalla, PlanoPuesto, Puntero, mismos_tiempos};
use crate::irq::Interrupciones;
use crate::marcas::{self, PLANOS, Trozo};
use crate::mmio::Mmio;
use crate::motor::Copias;
use crate::memoria::{Bufer, Gestor};
use crate::planos::{self, Plano};
use crate::plataforma::{Plataforma, sin_reloj};
use crate::trabajos::sin_copias;
use crate::salidas::{self, Hw};
use crate::{audio, color, conectores, dmc, dp2, firmware, paquetes, panel, pozos, psr, tiempos, uc, vrr};

/// Pantallas a la vez, con sus tuberías.
const PANTALLAS: u8 = 4;
pub(crate) const LADO_MAXIMO: u32 = 8192;
const PASO: u32 = 256;
const DPCD_REVISION: u32 = 0;
/// El monitor admite la colorimetría por el paquete VSC (bit 3).
const DPCD_EXTENSIONES: u32 = 0x2210;
/// Los conectores de las ramas MST se numeran desde aquí.
const PRIMERA_RAMA: u32 = 64;
/// Los anillos de dibujo y de copias, para el reposo de los motores.
const ANILLOS: [u32; 2] = [0x2000, 0x22000];

pub(crate) struct Guardado {
    pub(crate) b: Bufer,
    pub(crate) forma: Option<Forma>,
    pub(crate) paso: u32,
}

/// Un monitor detrás de un concentrador MST, como conector propio.
struct Rama {
    id: u32,
    /// El enchufe del que cuelga.
    enchufe: usize,
    camino: Vec<u8>,
    conectado: bool,
    edid: Option<Vec<u8>>,
}

pub struct Intel {
    aparato: nv::Aparato,
    pub(crate) hw: Hw,
    pub(crate) gestor: Gestor,
    /// Los motores de copias, dibujo y cómputo, si arrancaron.
    pub(crate) copias: Option<Copias>,
    /// Los motores de video, donde se saben usar.
    pub(crate) video: Option<Video>,
    /// El conector `n` es `enchufes[n - 1]`.
    enchufes: Vec<Enchufe>,
    conectados: Vec<bool>,
    /// Lo que cuelga de cada enchufe con MST, y sus monitores como conectores.
    redes: Vec<Option<mst::Red>>,
    /// Los enchufes cuyo monitor ya se sabe que no habla MST.
    sin_mst: Vec<bool>,
    ramas: Vec<Rama>,
    siguiente_rama: u32,
    /// Las salidas a las que se les puso el sonido.
    con_sonido: Vec<SalidaConSonido>,
    /// Lo que va en `AUD_FREQ_CNTRL`.
    frecuencia_audio: u32,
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
    irq: Option<Interrupciones>,
    /// Con el perfil de ahorro los monitores se refrescan solos.
    ahorro: bool,
    /// El búfer que el núcleo usa para escribir él mismo: mostrándolo no hay
    /// autorrefresco.
    nucleo: Cell<Option<u32>>,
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
    let Contexto { aparato, mut diario, recursos, firmware: fuente, avisos, .. } = contexto;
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
    for e in enchufes.iter().filter(|e| e.tipo == TipoConector::Edp) {
        hw.plataforma.panel(e.puerto);
    }
    let n = enchufes.len();
    let mut intel = Intel {
        aparato,
        hw,
        gestor,
        enchufes,
        conectados: vec![false; n],
        redes: Vec::new(),
        sin_mst: Vec::new(),
        ramas: Vec::new(),
        siguiente_rama: PRIMERA_RAMA,
        con_sonido: Vec::new(),
        frecuencia_audio: 0,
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
        irq: None,
        ahorro: false,
        nucleo: Cell::new(None),
    };
    intel.frecuencia_audio = audio::frecuencia(&intel.hw.mmio, &intel.hw.chip);
    match Interrupciones::nuevas(&intel.aparato, &avisos, &intel.hw.mmio, &intel.hw.chip) {
        Ok(i) => {
            intel.diario.anotar(format!("interrupciones de pantalla por {}", i.nombre()));
            intel.irq = Some(i);
        }
        Err(f) => intel.diario.avisar(format!("sin interrupciones de pantalla (se sondea): {f}")),
    }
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

/// Un bit por tubería encendida del plan.
fn activas(plan: &[Pantalla]) -> u8 {
    plan.iter().fold(0, |m, p| m | 1 << p.tuberia)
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
    /// El enchufe de un conector: el suyo, o el del que cuelga una rama.
    fn indice(&self, conector: u32) -> Result<usize, Fallo> {
        let i = (conector as usize).checked_sub(1).filter(|&i| i < self.enchufes.len());
        i.or_else(|| self.rama(conector).map(|r| r.enchufe)).ok_or_else(|| argumento(format!("no hay un conector {conector}")))
    }

    fn rama(&self, conector: u32) -> Option<&Rama> {
        self.ramas.iter().find(|r| r.id == conector)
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
            let usb_c = self.hw.plataforma.usb_c(&self.hw.mmio, e.puerto, encendida).map(|r| match r {
                Ok(u) => {
                    self.enchufes[i].tbt = u.tbt;
                    u.hay
                }
                Err(f) => {
                    self.diario.avisar(format!("conector {}: {f}", i + 1));
                    false
                }
            });
            let e = self.enchufes[i];
            let hay = if let Some(hay) = usb_c {
                hay
            } else if e.tipo == TipoConector::Edp {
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
            cambio |= self.mirar_red(i);
        }
        cambio
    }

    /// Los monitores que cuelgan del enchufe `i` por MST. `true`: cambiaron.
    fn mirar_red(&mut self, i: usize) -> bool {
        let n = self.enchufes.len();
        self.redes.resize_with(n.max(self.redes.len()), || None);
        self.sin_mst.resize(n.max(self.sin_mst.len()), false);
        let e = self.enchufes[i];
        let hay = self.conectados[i] && e.es_dp() && e.tipo != TipoConector::Edp;
        // Un flujo simple encendido (el del firmware) no se toca.
        let simple = self.pantallas.iter().any(|p| p.puerto == e.puerto && p.mst.is_none());
        if !hay {
            self.redes[i] = None;
            self.sin_mst[i] = false;
        } else if self.redes[i].is_none() && !self.sin_mst[i] && !simple {
            let abierta = e.con_aux(&self.hw.mmio, |a| -> Result<Option<mst::Red>, Fallo> {
                if !enlace::Capacidades::leer(a, false)?.mst {
                    return Ok(None);
                }
                mst::Red::abrir(a).map(Some)
            });
            match abierta {
                Some(Ok(Some(red))) => {
                    self.diario.anotar(format!("conector {}: {}", i + 1, red.describir()));
                    self.redes[i] = Some(red);
                }
                Some(Ok(None)) | None => self.sin_mst[i] = true,
                Some(Err(f)) => {
                    self.diario.avisar(format!("conector {}: MST: {f}", i + 1));
                    self.sin_mst[i] = true;
                }
            }
        } else if let Some(red) = &mut self.redes[i]
            && let Some(Err(f)) = e.con_aux(&self.hw.mmio, |a| red.atender(a))
        {
            self.diario.avisar(format!("conector {}: MST: {f}", i + 1));
        }
        self.ordenar_ramas(i)
    }

    /// Pone al día los conectores de las ramas del enchufe `i`. Las que se
    /// fueron estando encendidas quedan, desenchufadas, hasta que se apaguen.
    fn ordenar_ramas(&mut self, i: usize) -> bool {
        let e = self.enchufes[i];
        let caminos: Vec<Vec<u8>> = self.redes[i].as_ref().map(|r| r.monitores().map(|p| p.camino.clone()).collect()).unwrap_or_default();
        let mut cambio = false;
        for r in self.ramas.iter_mut().filter(|r| r.enchufe == i) {
            let esta = caminos.contains(&r.camino);
            cambio |= esta != r.conectado;
            if !esta {
                r.edid = None;
            }
            r.conectado = esta;
        }
        let pantallas = &self.pantallas;
        self.ramas.retain(|r| r.enchufe != i || r.conectado || pantallas.iter().any(|p| p.conector == r.id));
        for camino in caminos {
            let j = match self.ramas.iter().position(|r| r.enchufe == i && r.camino == camino) {
                Some(j) => j,
                None => {
                    let id = self.siguiente_rama;
                    self.siguiente_rama = self.siguiente_rama.saturating_add(1);
                    self.ramas.push(Rama { id, enchufe: i, camino: camino.clone(), conectado: true, edid: None });
                    cambio = true;
                    self.ramas.len() - 1
                }
            };
            if self.ramas[j].edid.is_none()
                && let Some(red) = &mut self.redes[i]
            {
                match e.con_aux(&self.hw.mmio, |a| red.edid(a, &camino)) {
                    Some(Ok(bytes)) => self.ramas[j].edid = Some(bytes),
                    Some(Err(f)) => self.diario.avisar(format!("conector {}: sin EDID: {f}", self.ramas[j].id)),
                    None => {}
                }
            }
        }
        cambio
    }

    fn leer_edid(&self, i: usize) -> Result<Vec<u8>, Fallo> {
        let e = self.enchufes.get(i).ok_or_else(|| argumento("conector que no existe"))?;
        e.con_ddc(&self.hw.mmio, |d| pantalla::ddc::leer_edid(d)).ok_or_else(|| Fallo::no_soportado("leer el EDID de este puerto"))?
    }

    fn edid_de(&self, conector: u32) -> Result<Vec<u8>, Fallo> {
        match self.rama(conector) {
            Some(r) => r.edid.clone().ok_or_else(|| Fallo::no_soportado("el monitor detrás del concentrador no dio su EDID")),
            None => self.leer_edid(self.indice(conector)?),
        }
    }

    fn del_firmware(&self, conector: u32) -> Option<&Pantalla> {
        self.firmware.iter().find(|p| p.conector == conector)
    }

    /// Que el modo lo declare el monitor (o sea el del firmware) y que la
    /// gráfica llegue a su reloj.
    fn comprobar_modo(&self, conector: u32, modo: &Modo, monitor: Option<&Edid>) -> Result<(), Fallo> {
        tiempos::valido(modo)?;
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
    fn planear_salida(&self, plan: &[Pantalla], conector: u32, pedido: &Encender) -> Result<Pantalla, Fallo> {
        let e = self.enchufes[self.indice(conector)?];
        let camino = self.rama(conector).map(|r| r.camino.clone());
        if !matches!(pedido.codificacion, Codificacion::Automatica | Codificacion::Rgb) {
            return Err(Fallo::no_soportado("mandar la imagen en YCbCr"));
        }
        if !matches!(pedido.bits, 0 | 8 | 10) {
            return Err(Fallo::no_soportado(&format!("{} bits por color en el cable (8 o 10)", pedido.bits)));
        }
        let bytes = match &pedido.monitor {
            Some(b) => Some(b.clone()),
            None => self.edid_de(conector).ok(),
        };
        let monitor = bytes.as_deref().and_then(|b| Edid::leer(b).ok());
        let modo = pedido.modo;
        let senal = match e.tipo {
            _ if camino.is_some() => TipoSenal::DisplayPort,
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
                self.comprobar_modo(conector, &modo, monitor.as_ref())?;
                modo
            }
        };
        let bits = self.elegir_bits(e, senal, &cable, pedido, monitor.as_ref())?;
        if matches!(senal, TipoSenal::Hdmi | TipoSenal::Dvi) {
            let khz = u64::from(cable.reloj_khz) * u64::from(bits) / 8;
            let tope = if self.hw.chip.pantalla == 9 { 300_000 } else { 594_000 };
            if khz > tope {
                return Err(Fallo::no_soportado(&format!("{khz} kHz por HDMI o DVI (hasta {tope})")));
            }
        }
        let mut p = match puesta {
            Some(p) => p.clone(),
            None => {
                let tuberia = (0..self.hw.chip.tuberias.min(PANTALLAS))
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
                    superpuestos: [None; PLANOS - 1],
                    puntero: None,
                    puntero_en: (0, 0),
                    gama: None,
                    matriz: None,
                    bits,
                    colorimetria: Colorimetria::Normal,
                    hdr: None,
                    variable: None,
                    parte: Trozo::default(),
                    enlace: None,
                    dsc: None,
                    mst: camino.map(|camino| FlujoMst { camino, canal: tuberia + 1, ranuras: 0, desde: 1, pbn: 0, maestro: trans }),
                    autorrefresco: None,
                    en_negro: false,
                }
            }
        };
        let existe = puesta.is_some();
        let cambia_cable = !existe || !mismos_tiempos(&p.modo, &cable) || p.senal != senal || p.bits != bits;
        if cambia_cable && !self.hw.plataforma.cambia_reloj(e.puerto) {
            // Sin programar el reloj solo se puede seguir con el enlace que ya hay.
            let cabe = matches!(senal, TipoSenal::DisplayPort | TipoSenal::Panel)
                && existe
                && p.enlace.is_some_and(|l| dp2::alcanza(&l, cable.reloj_khz, u32::from(bits) * 3 * 16));
            if !cabe {
                return Err(sin_reloj(e.puerto));
            }
        }
        if cambia_cable {
            // Si no cambia, se conserva el reloj medido de lo del firmware.
            p.modo = cable;
            p.variable = None;
        }
        p.senal = senal;
        p.bits = bits;
        p.hdr = pedido.hdr;
        p.colorimetria = pedido.colorimetria;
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
                        ClasePlano::Superpuesto(n) if usize::from(n) + 1 < self.hw.chip.planos(p.tuberia) => {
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
                ClasePlano::Superpuesto(n) => {
                    if let Some(hueco) = p.superpuestos.get_mut(usize::from(n)) {
                        *hueco = puesto;
                    }
                }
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
        if let Some(matriz) = c.matriz {
            p.matriz = matriz;
        }
        match c.variable {
            Some(true) => p.variable = Some(self.frecuencia_variable(p)?),
            Some(false) => p.variable = None,
            None => {}
        }
        Ok(())
    }

    /// Bits por color en el cable: los pedidos si el monitor y el enlace
    /// pueden; sin pedirlos, 10 con HDR si se puede y 8 si no.
    fn elegir_bits(&self, e: Enchufe, senal: TipoSenal, modo: &Modo, pedido: &Encender, monitor: Option<&Edid>) -> Result<u8, Fallo> {
        let chip = &self.hw.chip;
        let dp = matches!(senal, TipoSenal::DisplayPort | TipoSenal::Panel);
        let hdmi = senal == TipoSenal::Hdmi;
        if let Some(h) = &pedido.hdr {
            let curva = match h.transferencia {
                Transferencia::Pq => 4,
                Transferencia::Hlg => 8,
            };
            if !monitor.and_then(|m| m.cta.hdr).is_some_and(|x| x.curvas & curva != 0) {
                return Err(Fallo::no_soportado("HDR: el monitor no declara esa curva"));
            }
            if !dp && !(hdmi && chip.pantalla >= 10) {
                return Err(Fallo::no_soportado("HDR por esta salida (por HDMI desde Gemini Lake)"));
            }
        }
        if paquetes::gama_amplia(pedido.colorimetria) && dp {
            let admite = e.con_aux(&self.hw.mmio, |a| canal_aux::leer_uno(a, DPCD_EXTENSIONES)).and_then(Result::ok).is_some_and(|v| v & 1 << 3 != 0);
            if !admite {
                return Err(Fallo::no_soportado("esa colorimetría: el monitor no admite el paquete VSC"));
            }
        }
        let cabe_10 = match senal {
            TipoSenal::Hdmi => {
                let khz = u64::from(modo.reloj_khz) * 10 / 8;
                let tope = if chip.pantalla == 9 { 300_000 } else { 594_000 };
                monitor.is_some_and(|m| m.cta.hdmi.is_some_and(|h| h.color_10_bits) && khz <= u64::from(m.reloj_tmds_maximo_khz()).min(tope))
            }
            TipoSenal::DisplayPort | TipoSenal::Panel => monitor.is_some_and(|m| m.bits_por_color >= 10),
            _ => false,
        };
        match pedido.bits {
            10 if cabe_10 => Ok(10),
            10 => Err(Fallo::no_soportado("10 bits por color: el monitor o la salida no llegan")),
            0 if cabe_10 && pedido.hdr.is_some() => Ok(10),
            _ => Ok(8),
        }
    }

    /// Los límites del cuadro si el monitor y el enlace admiten frecuencia
    /// variable.
    fn frecuencia_variable(&self, p: &Pantalla) -> Result<(u32, u32), Fallo> {
        if p.mst.is_some() {
            return Err(Fallo::no_soportado("la frecuencia variable con MST"));
        }
        if !vrr::hay(&self.hw.chip) {
            return Err(Fallo::no_soportado("la frecuencia variable antes de Tiger Lake"));
        }
        if !matches!(p.senal, TipoSenal::DisplayPort | TipoSenal::Panel) {
            return Err(Fallo::no_soportado("la frecuencia variable por HDMI o DVI"));
        }
        let i = self.indice(p.conector)?;
        let e = self.enchufes[i];
        let acepta = e
            .con_aux(&self.hw.mmio, |a| pantalla::enlace::Capacidades::leer(a, p.senal == TipoSenal::Panel))
            .and_then(Result::ok)
            .is_some_and(|c| c.variable);
        let bytes = self.edid_de(p.conector)?;
        let rangos = Edid::leer(&bytes).ok().and_then(|m| m.rangos);
        let limites = rangos.and_then(|r| vrr::limites(&p.modo, r.v_minimo_hz, r.v_maximo_hz));
        match limites {
            Some(l) if acepta => Ok(l),
            _ => Err(Fallo::no_soportado("la frecuencia variable: el monitor no la declara")),
        }
    }

    /// Parte el búfer de pantalla entre las tuberías del plan.
    fn repartir_partes(&self, plan: &mut [Pantalla]) {
        let activas = activas(plan);
        for p in plan {
            p.parte = marcas::parte(&self.hw.chip, activas, p.tuberia);
        }
    }

    fn planear(&mut self, cambios: &[CambioPantalla]) -> Result<Vec<Pantalla>, Fallo> {
        let mut plan = self.pantallas.clone();
        for c in cambios {
            self.indice(c.conector)?;
            let puesta = plan.iter().position(|p| p.conector == c.conector);
            let j = match &c.senal {
                Some(Senal::Apagar) => {
                    if let Some(j) = puesta {
                        if self.hw.plataforma.cambia_reloj(plan[j].puerto) {
                            plan.remove(j);
                        } else {
                            let p = &mut plan[j];
                            (p.en_negro, p.primario, p.puntero, p.variable) = (true, None, None, None);
                            p.superpuestos = [None; PLANOS - 1];
                        }
                    }
                    continue;
                }
                Some(Senal::Encender(pedido)) => {
                    let p = self.planear_salida(&plan, c.conector, pedido)?;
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
        let mascara = activas(&plan);
        for p in &plan {
            self.hw.caben(p, mascara)?;
        }
        self.caben_en_los_enlaces(&plan)?;
        Ok(plan)
    }

    /// Que los flujos MST de cada puerto entran en las 63 ranuras del mejor
    /// enlace que la gráfica y el concentrador tienen en común.
    fn caben_en_los_enlaces(&self, plan: &[Pantalla]) -> Result<(), Fallo> {
        for (i, e) in self.enchufes.iter().enumerate() {
            let flujos: Vec<&Pantalla> = plan.iter().filter(|p| p.puerto == e.puerto && p.mst.is_some()).collect();
            if flujos.is_empty() {
                continue;
            }
            let Some(c) = e.con_aux(&self.hw.mmio, |a| enlace::Capacidades::leer(a, false)) else { continue };
            let c = c?;
            let limites = self.hw.plataforma.limites_dp(e.puerto);
            let mejor = enlace::candidatos(&c, &limites, 0, 24 * 16, false).into_iter().max_by_key(|x| x.capacidad_kbps());
            let Some(mejor) = mejor else { return Err(Fallo::no_soportado(&format!("el conector {}: no hay un enlace en común para MST", i + 1))) };
            let paso = 4 / mejor.carriles.clamp(1, 4);
            let mut total = 0u32;
            for p in flujos {
                let pbn = mst::ancho(p.modo.reloj_khz, salidas::bpp_16(p));
                total += u32::from(mst::ranuras(pbn, &mejor).map_or(64, |r| r.next_multiple_of(paso)));
            }
            if total > u32::from(mst::RANURAS) {
                return Err(Fallo::nuevo(Causa::Lleno, format!("los monitores del conector {} piden {total} ranuras y el enlace tiene {}", i + 1, mst::RANURAS)));
            }
        }
        Ok(())
    }

    /// Apaga la pantalla `j` y la saca de la lista.
    fn apagar_una(&mut self, j: usize) -> Result<(), Fallo> {
        let vieja = self.pantallas.remove(j);
        let i = self.indice(vieja.conector)?;
        let e = self.enchufes[i];
        let ultimo = !self.pantallas.iter().any(|p| p.puerto == vieja.puerto && p.mst.is_some());
        self.redes.resize_with(self.enchufes.len().max(self.redes.len()), || None);
        self.hw.apagar(&vieja, &e, self.redes[i].as_mut(), ultimo)?;
        // Al soltar sus ranuras, las que seguían se corren.
        if let Some(ido) = &vieja.mst {
            for p in self.pantallas.iter_mut().filter(|p| p.puerto == vieja.puerto) {
                let Some(f) = &mut p.mst else { continue };
                if f.desde > ido.desde {
                    f.desde = f.desde.saturating_sub(ido.ranuras);
                    let (canal, desde, ranuras) = (f.canal, f.desde, f.ranuras);
                    if let Some(Err(falla)) = e.con_aux(&self.hw.mmio, |a| mst::repartir(a, canal, desde, ranuras)) {
                        self.diario.avisar(format!("tubería {}: {falla}", p.tuberia));
                    }
                }
            }
        }
        Ok(())
    }

    /// Cuál apagar ahora de las de `fuera`: los flujos MST antes que su maestro.
    fn siguiente_a_apagar(&self, fuera: &[u32]) -> Option<usize> {
        let maestra = |p: &Pantalla| p.mst.as_ref().is_some_and(|f| f.maestro == p.trans);
        let sale = |p: &Pantalla| fuera.contains(&p.conector);
        self.pantallas.iter().position(|p| sale(p) && !maestra(p)).or_else(|| self.pantallas.iter().position(sale))
    }

    /// Enciende una pantalla del plan. Un flujo MST se suma al enlace que ya
    /// esté en su puerto.
    fn encender_una(&mut self, p: &Pantalla) -> Result<(), Fallo> {
        let i = self.indice(p.conector)?;
        let e = self.enchufes[i];
        let mut nueva = p.clone();
        let mut primero = true;
        if let Some(f) = &mut nueva.mst {
            // Maestro, ranuras y enlace de los flujos que ya van por el puerto.
            let otros: Vec<(u32, u8, Option<enlace::Enlace>)> = self
                .pantallas
                .iter()
                .filter(|x| x.puerto == p.puerto)
                .filter_map(|x| x.mst.as_ref().map(|o| (o.maestro, o.ranuras, x.enlace)))
                .collect();
            f.maestro = otros.first().map_or(nueva.trans, |o| o.0);
            f.desde = otros.iter().fold(1u8, |n, o| n.saturating_add(o.1));
            nueva.enlace = otros.first().and_then(|o| o.2);
            primero = otros.is_empty();
        }
        self.redes.resize_with(self.enchufes.len().max(self.redes.len()), || None);
        if let Err(fallo) = self.hw.encender(&mut nueva, &e, self.redes[i].as_mut()) {
            // Lo que quedó a medias de un flujo MST se deshace.
            if nueva.mst.is_some() {
                let _ = self.hw.apagar(&nueva, &e, self.redes[i].as_mut(), primero);
            }
            return Err(fallo);
        }
        self.pantallas.push(nueva);
        Ok(())
    }

    /// Lleva el hardware de `self.pantallas` a `plan`. Al fallar, `pantallas`
    /// dice lo que quedó: la que falló se da por apagada.
    fn ejecutar(&mut self, plan: &[Pantalla]) -> Result<(), Fallo> {
        let misma = |a: &Pantalla, b: &Pantalla| a.conector == b.conector && a.tuberia == b.tuberia && a.puerto == b.puerto && a.trans == b.trans;
        self.hw.preparar(activas(plan))?;
        // Se apaga lo que no sigue, los flujos MST que cambian de tiempos y,
        // si se va el maestro de un enlace, todos los de ese enlace.
        let mut fuera: Vec<u32> = self
            .pantallas
            .iter()
            .filter(|v| plan.iter().find(|p| misma(p, v)).is_none_or(|p| v.mst.is_some() && !v.mismo_cable(p)))
            .map(|v| v.conector)
            .collect();
        let sin_maestro: Vec<u8> = self
            .pantallas
            .iter()
            .filter(|v| fuera.contains(&v.conector) && v.mst.as_ref().is_some_and(|f| f.maestro == v.trans))
            .map(|v| v.puerto)
            .collect();
        for v in &self.pantallas {
            if v.mst.is_some() && sin_maestro.contains(&v.puerto) && !fuera.contains(&v.conector) {
                fuera.push(v.conector);
            }
        }
        while let Some(j) = self.siguiente_a_apagar(&fuera) {
            self.apagar_una(j)?;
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
            if nueva.mst.is_some() {
                nueva.mst = vieja.mst.clone();
                nueva.enlace = vieja.enlace;
            }
            self.hw.cambiar(&vieja, &mut nueva, &e)?;
            self.pantallas.insert(i, nueva);
        }
        if movidas {
            for p in &self.pantallas {
                tiempos::esperar_cuadro(&self.hw.mmio, p.tuberia)?;
            }
        }
        for p in plan {
            if !self.pantallas.iter().any(|x| misma(x, p)) {
                self.encender_una(p)?;
            }
        }
        self.hw.acabar(&self.pantallas)?;
        if let Some(i) = &self.irq {
            // Las máscaras de una tubería se pierden al apagarse su pozo.
            i.tuberias_habilitadas(&self.hw.mmio);
        }
        Ok(())
    }

    /// Pone o quita el autorrefresco según el perfil.
    fn autorrefrescar(&mut self) {
        let nucleo = self.nucleo.get();
        for i in 0..self.pantallas.len() {
            let p = &self.pantallas[i];
            let Ok(n) = self.indice(p.conector) else { continue };
            let e = self.enchufes[n];
            let del_nucleo = p.primario.is_some_and(|x| x.bufer.is_none() || x.bufer == nucleo);
            let quiere = self.ahorro && !p.en_negro && !del_nucleo && p.variable.is_none() && p.mst.is_none() && psr::alcanza(&self.hw.chip, p.trans);
            let (m, chip, trans, tuberia) = (&self.hw.mmio, &self.hw.chip, p.trans, p.tuberia);
            match p.autorrefresco {
                None if quiere && matches!(p.senal, TipoSenal::Panel | TipoSenal::DisplayPort) => {
                    let (panel, ancho, alto) = (p.senal == TipoSenal::Panel, p.modo.ancho, p.modo.alto);
                    let puesto = e.con_aux(m, |a| -> Result<Option<psr::Tipo>, Fallo> {
                        let tipo = psr::admite(chip, a, panel, ancho, alto)?;
                        if let Some(t) = tipo {
                            psr::encender(m, chip, trans, t, a)?;
                        }
                        Ok(tipo)
                    });
                    match puesto {
                        Some(Ok(tipo)) => {
                            if let Some(t) = tipo {
                                self.diario.anotar(format!("tubería {tuberia}: autorrefresco {}", psr::nombre(t)));
                            }
                            self.pantallas[i].autorrefresco = tipo;
                        }
                        Some(Err(f)) => self.diario.avisar(format!("tubería {tuberia}: sin autorrefresco: {f}")),
                        None => {}
                    }
                }
                Some(tipo) if !quiere => {
                    let r = e.con_aux(m, |a| psr::apagar(m, trans, tipo, Some(a))).unwrap_or_else(|| psr::apagar(m, trans, tipo, None));
                    match r {
                        Ok(()) => self.pantallas[i].autorrefresco = None,
                        Err(f) => self.diario.avisar(format!("tubería {tuberia}: {f}")),
                    }
                }
                _ => {}
            }
        }
    }

    /// Los enlaces DisplayPort que el monitor soltó se vuelven a levantar.
    fn sostener_enlaces(&mut self) -> Option<String> {
        let mut fallos = None;
        for i in 0..self.pantallas.len() {
            let p = self.pantallas[i].clone();
            let Some(enlace) = p.enlace.filter(|_| !p.en_negro && p.autorrefresco.is_none() && p.senal == TipoSenal::DisplayPort && p.mst.is_none()) else { continue };
            let Ok(n) = self.indice(p.conector) else { continue };
            let e = self.enchufes[n];
            if !self.conectados[n] || e.con_aux(&self.hw.mmio, |a| dp2::sano(a, &enlace)).is_none_or(|r| r.is_ok()) {
                continue;
            }
            let mut nueva = p.clone();
            if let Err(f) = self.hw.cambiar(&p, &mut nueva, &e) {
                fallos = Some(format!("FALLO al volver a levantar el enlace del conector {}: {f}", p.conector));
            }
            self.pantallas[i] = nueva;
        }
        self.sostener_enlaces_mst().or(fallos)
    }

    /// Un enlace MST caído se vuelve a levantar con todos sus flujos.
    fn sostener_enlaces_mst(&mut self) -> Option<String> {
        let caidos: Vec<u8> = self
            .pantallas
            .iter()
            .filter(|p| p.mst.as_ref().is_some_and(|f| f.maestro == p.trans))
            .filter(|p| {
                let Some(enlace) = p.enlace else { return false };
                let Ok(n) = self.indice(p.conector) else { return false };
                self.conectados[n] && self.enchufes[n].con_aux(&self.hw.mmio, |a| dp2::sano(a, &enlace)).is_some_and(|r| r.is_err())
            })
            .map(|p| p.puerto)
            .collect();
        if caidos.is_empty() {
            return None;
        }
        let antes = self.pantallas.clone();
        let sin: Vec<Pantalla> = antes.iter().filter(|p| p.mst.is_none() || !caidos.contains(&p.puerto)).cloned().collect();
        let r = self.ejecutar(&sin).and_then(|()| self.ejecutar(&antes));
        r.err().map(|f| format!("FALLO al volver a levantar un enlace MST: {f}"))
    }

    /// `ejecutar`, volviendo a lo anterior si falla.
    fn llevar(&mut self, plan: &[Pantalla]) -> Result<(), Fallo> {
        dma::barrera();
        let antes = self.pantallas.clone();
        let Err(mut fallo) = self.ejecutar(plan) else {
            self.autorrefrescar();
            return Ok(());
        };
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
        p.planos().filter_map(|(_, x)| x).any(|x| x.bufer == Some(bufer)) || p.puntero.is_some_and(|c| c.bufer == bufer)
    }
}

impl Drop for Intel {
    /// La pantalla vuelve a la imagen del firmware y la gráfica deja de leer la
    /// memoria del sistema antes de que se suelte.
    fn drop(&mut self) {
        if self.ausente {
            return;
        }
        self.ahorro = false;
        for f in self.restaurar() {
            nv::eprintln!("video: al soltar la gráfica de Intel: {}", f);
        }
        if let Some(i) = &self.irq {
            i.apagar(&self.hw.mmio);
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
        let todas: Vec<u32> = self.pantallas.iter().map(|p| p.conector).collect();
        while let Some(j) = self.siguiente_a_apagar(&todas) {
            let tuberia = self.pantallas[j].tuberia;
            if let Err(f) = self.apagar_una(j) {
                notas.push(format!("FALLO al apagar la tubería {tuberia}: {f}"));
            }
        }
        self.con_sonido.clear();
        // El concentrador pierde su estado al dormir: se vuelve a abrir.
        self.redes.clear();
        self.sin_mst.clear();
        if let Some(i) = &self.irq {
            i.apagar(&self.hw.mmio);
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
        self.hw.olvidar();
        if let Some(i) = &self.irq {
            i.programar(&self.hw.mmio);
        }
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

impl SonidoGrafica for Intel {
    fn salidas(&self) -> Vec<SalidaConSonido> {
        self.con_sonido.iter().filter(|s| self.pantallas.iter().any(|p| p.conector == s.conector && !p.en_negro)).cloned().collect()
    }

    fn pedir_corriente(&mut self) -> Result<CorrienteAudio, Fallo> {
        let khz = audio::dar_corriente(&self.hw.mmio, &self.hw.chip, self.frecuencia_audio)?;
        Ok(CorrienteAudio { reloj_pantalla_khz: khz })
    }

    /// Los pozos de la pantalla no se apagan nunca (`pozos`): no hay qué soltar.
    fn soltar_corriente(&mut self) {
        audio::despertar(&self.hw.mmio, false);
    }

    fn despertar_codec(&mut self, si: bool) -> Result<(), Fallo> {
        audio::despertar(&self.hw.mmio, si);
        Ok(())
    }
}

impl ControladorVideo for Intel {
    fn grafica(&self) -> String {
        format!("gráfica Intel {}", self.hw.chip.nombre)
    }

    fn capacidades(&self) -> Capacidades {
        Capacidades {
            pantallas: u32::from(self.hw.chip.tuberias.min(PANTALLAS)),
            superpuestos: self.hw.chip.planos(2).saturating_sub(1) as u32,
            cursor: Some((256, 256)),
            vsync: self.irq.is_some(),
            lado_maximo: LADO_MAXIMO,
            formatos: planos::FORMATOS.to_vec(),
            gama: color::ENTRADAS,
            matriz: true,
            variable: vrr::hay(&self.hw.chip),
            hdr: true,
            bits: 10,
            sonido: true,
            // Una tarjeta solo muestra lo suyo: lo ajeno le sirve para copiarlo.
            importa: !self.hw.chip.discreta,
            operaciones: self.operaciones(),
            motores: self.copias.as_ref().map(Copias::motores).unwrap_or_default(),
            dibuja: self.copias.as_ref().is_some_and(Copias::calcula),
            mst: true,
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
        let enchufes = self.enchufes.iter().enumerate().map(|(i, e)| EstadoConector {
            id: i as u32 + 1,
            tipo: e.tipo,
            // Con MST el enchufe en sí no muestra nada: lo hacen sus ramas.
            conectado: self.conectados[i] && !self.redes.get(i).is_some_and(Option::is_some),
            rama: None,
            brillo: e.tipo == TipoConector::Edp && panel::brillo(&self.hw.mmio, &self.hw.chip).is_some(),
        });
        let ramas = self.ramas.iter().map(|r| EstadoConector {
            id: r.id,
            tipo: TipoConector::DisplayPort,
            conectado: r.conectado,
            rama: Some((r.enchufe as u32 + 1, r.camino.clone())),
            brillo: false,
        });
        Ok(enchufes.chain(ramas).collect())
    }

    fn edid(&mut self, conector: u32) -> Result<Vec<u8>, Fallo> {
        self.edid_de(conector)
    }

    fn modos(&mut self, conector: u32) -> Result<Option<Vec<Modo>>, Fallo> {
        let i = self.indice(conector)?;
        let e = self.enchufes[i];
        if e.canal_aux.is_some() || e.par_gmbus.is_some() || self.rama(conector).is_some() {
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
        if self.rama(conector).is_some() {
            return Err(Fallo::no_soportado("I²C con un monitor detrás de un concentrador MST"));
        }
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
                p.filtrar_planos(|x| x.bufer != Some(bufer));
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
        self.nucleo.set(Some(bufer));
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
            self.hw.hay_imagen(p);
        }
        Ok(())
    }

    fn avisar_vsync(&mut self, conector: u32, si: bool) -> Result<bool, Fallo> {
        let tuberia = self.pantalla(conector)?.tuberia;
        let Some(i) = &mut self.irq else { return Ok(false) };
        i.pedir_blanqueo(&self.hw.mmio, tuberia, si);
        Ok(true)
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

    fn encender_audio(&mut self, conector: u32, monitor: &AudioMonitor) -> Result<(), Fallo> {
        let p = self.pantalla(conector)?;
        let n = salidas::numero(p.trans).ok_or_else(|| Fallo::no_soportado("sonido por el transcodificador del panel"))?;
        if !p.senal.lleva_sonido() {
            return Err(Fallo::no_soportado("sonido por una señal sin audio"));
        }
        let dp = p.senal == TipoSenal::DisplayPort;
        let (khz, eld) = (p.modo.reloj_khz, pantalla::edid::eld(monitor, !dp));
        // El búfer del ELD vive en el pozo del audio.
        pozos::audio(&self.hw.mmio, &self.hw.chip)?;
        audio::encender(&self.hw.mmio, &self.hw.chip, n, dp, khz, &eld);
        self.con_sonido.retain(|s| s.conector != conector);
        self.con_sonido.push(SalidaConSonido { conector, displayport: dp, eld });
        Ok(())
    }

    fn sonido_grafica(&mut self) -> Option<&mut dyn SonidoGrafica> {
        Some(self)
    }

    fn apagar_audio(&mut self, conector: u32) {
        self.con_sonido.retain(|s| s.conector != conector);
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
        self.ahorro = matches!(perfil, Perfil::Ahorro);
        self.autorrefrescar();
        // Desde DG2 la frecuencia la lleva el GuC.
        match self.copias.as_mut().and_then(|c| c.fijar_perfil(&self.hw.mmio, perfil)) {
            Some(r) => r,
            None => self.motores.fijar_perfil(&self.hw.mmio, perfil),
        }
    }

    fn atender(&mut self, _numero: u32, _paquete: &Paquete) -> Vec<Suceso> {
        let Some(i) = &self.irq else { return Vec::new() };
        if self.ausente {
            return Vec::new();
        }
        let eventos = i.atender(&self.hw.mmio);
        let confirmado = i.confirmar();
        let mut sucesos = Vec::new();
        if let Err(f) = confirmado {
            sucesos.push(Suceso::Aviso(format!("FALLO al confirmar la interrupción de pantalla: {f}")));
        }
        let instante = nv::tiempo::monotonico();
        for p in &self.pantallas {
            if eventos.blanqueos & 1 << p.tuberia != 0 {
                sucesos.push(Suceso::Vsync { conector: p.conector, instante });
            }
        }
        if eventos.conexion {
            self.mirar_conectores();
            if let Some(aviso) = self.sostener_enlaces() {
                sucesos.push(Suceso::Aviso(aviso));
            }
            sucesos.push(Suceso::Conectores);
        }
        sucesos
    }

    fn vigilar(&mut self) -> Vec<Suceso> {
        if self.ausente {
            return Vec::new();
        }
        if self.hw.mmio.ausente() {
            self.ausente = true;
            return vec![Suceso::Aviso(String::from("la gráfica de Intel ya no contesta"))];
        }
        // Sin interrupciones, la presencia se sondea.
        let mut sucesos = if self.irq.is_none() && self.mirar_conectores() { vec![Suceso::Conectores] } else { Vec::new() };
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

    fn codificar(&mut self, codec: u32, cuadro: &Codificar) -> Result<u64, Fallo> {
        let v = self.video.as_mut().ok_or_else(sin_video)?;
        let motores = self.copias.as_mut().ok_or_else(sin_video)?;
        v.codificar(&self.hw.mmio, &mut self.gestor, motores, codec, cuadro, &self.bufers)
    }

    fn tomar_codificado(&mut self, codec: u32, trabajo: u64) -> Result<Codificado, Fallo> {
        self.video.as_mut().ok_or_else(sin_video)?.tomar(codec, trabajo)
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
