//! El motor de pantalla (DCN 2.1): toma lo que dejó el firmware sin apagarlo,
//! cambia de modo, maneja planos, cursor y gama, y sabe volver a lo que había.
//! Declaración: `docs/declaraciones/video-pantalla.md`.

pub mod audio;
mod calculo;
mod comprimir;
mod conector;
mod cursor;
mod doce;
mod dp;
pub mod firmware;
mod flujo;
mod foto;
mod frl;
mod gama;
mod hpo;
mod panel;
mod pruebas;
mod red;
mod registros;
mod relojes;
mod salida;
mod tuberia;
mod uno;
pub mod vista;

use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};

use crate::atom::{Atom, TipoConector};
use controlador::familias::video::{Codificacion, Colorimetria, Transferencia};
use pantalla::canal_aux::DdcPorAux;
use pantalla::ddc;
use pantalla::edid::Edid;
use crate::interfaz::{Modo, Registros, Superficie, R};
use pantalla::tiempos;

pub use calculo::Cuadro;
pub use cursor::ImagenCursor;
pub use gama::Curva;
pub use pruebas::probar;
pub use tuberia::Plano;

use calculo::{Relojes, Tiempos};
use comprimir::Compresion;
use conector::Conexion;
use foto::{FotoComun, FotoSalida};
use hpo::Alto;
use panel::Panel;
use red::{PRIMERA_RAMA, Tendida};
pub use red::Novedad;
use registros::*;
use salida::{Camino, Fase, PLAZO_CUADRO_US};
pub use salida::Colores;
use tuberia::Compartido;

/// Reloj TMDS que admite cualquier entrada DVI sencilla.
const DVI_KHZ: u32 = 165_000;
/// Tope de un transmisor sin y con HDMI 2.0.
const HDMI_KHZ: u32 = 340_000;
const HDMI_6G_KHZ: u32 = 600_000;

/// Una salida encendida, para nombrarla en las demás órdenes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SalidaActiva {
    /// Lugar en la lista de `conectores`.
    pub conector: usize,
    pub otg: usize,
    /// El codificador que arma la señal (por él sale también el sonido).
    pub dig: usize,
    pub reloj_khz: u32,
    /// El reloj del cable en HDMI: el de píxel, o más con color profundo.
    pub tmds_khz: u32,
    /// HDMI en YCbCr 4:2:0: el cable y el reloj de los tiempos van a la mitad.
    pub medio_reloj: bool,
    pub hdmi: bool,
    /// Es DisplayPort. Sin `hdmi` ni `dp` la señal es DVI, que no lleva sonido.
    pub dp: bool,
    /// Va por la salida de alta velocidad: HDMI 2.1 o DisplayPort 128b/132b.
    pub alto: bool,
}

#[derive(Clone, Debug)]
pub struct EstadoConector {
    pub conector: usize,
    pub tipo: TipoConector,
    /// Hay algo enchufado.
    pub presente: bool,
    /// El conector de la placa y los puertos por los que se llega a él, si
    /// cuelga de un concentrador.
    pub rama: Option<(usize, Vec<u8>)>,
    pub salida: Option<SalidaActiva>,
}

/// Una salida en uso con todo lo que muestra.
#[derive(Clone, Debug)]
struct Cabeza {
    conector: usize,
    camino: Camino,
    /// Tubería y plano de fondo. `None`: el firmware muestra algo que no se
    /// sabe describir, o por varias tuberías a la vez, y solo se puede reponer
    /// desde su foto.
    base: Option<(usize, Plano)>,
    /// La superficie entera, si el firmware la reparte entre varias tuberías.
    vista: Option<Superficie>,
    /// Los demás ajustes finales de una salida que el firmware arma por partes.
    otras: Vec<usize>,
    /// Los planos superpuestos, de abajo hacia arriba: su nivel, su tubería y
    /// qué muestran.
    encima: Vec<(u8, usize, Plano)>,
    /// Las tuberías siguen con la programación del firmware.
    cruda: bool,
    foto: Option<FotoSalida>,
    cursor: Option<ImagenCursor>,
    posicion: (i32, i32),
    gama: Option<Curva>,
    /// La matriz de color, ya en el formato del aparato.
    matriz: Option<[u32; 6]>,
    /// Con frecuencia variable, las líneas del cuadro más largo.
    variable: Option<u32>,
    edid: Option<Edid>,
    /// El último comienzo de cuadro visto, para esperar el siguiente sin girar.
    fase: Cell<Option<Fase>>,
}

impl Cabeza {
    fn activa(&self) -> SalidaActiva {
        SalidaActiva {
            conector: self.conector,
            otg: self.camino.otg,
            dig: self.camino.fe,
            reloj_khz: self.camino.modo.reloj_khz,
            tmds_khz: self.camino.simbolo_khz(),
            medio_reloj: self.camino.hdmi && self.camino.colores.es_420(),
            hdmi: self.camino.hdmi,
            dp: self.camino.dp,
            alto: self.camino.alto.is_some(),
        }
    }

    fn tuberias(&self) -> Vec<usize> {
        if self.cruda {
            if let Some(f) = &self.foto {
                return f.tuberias.iter().map(|t| t.cual).collect();
            }
        }
        self.planos().iter().map(|c| c.0).collect()
    }

    /// Las tuberías con su plano, de abajo hacia arriba.
    fn planos(&self) -> Vec<(usize, Plano)> {
        self.base.iter().copied().chain(self.encima.iter().map(|&(_, i, plano)| (i, plano))).collect()
    }

    fn pantalla(&self) -> (u32, u32) {
        (self.camino.modo.ancho, self.camino.modo.alto)
    }

    /// Lo que muestra de fondo, si se sabe describir.
    fn superficie(&self) -> Option<Superficie> {
        self.base.map(|b| b.1.superficie).or(self.vista)
    }

    /// Una salida que el firmware armaba por partes, o cuyas tuberías se
    /// perdieron, dicha como un solo plano: así se enciende de cero.
    fn de_una_pieza(&mut self, libre: usize) -> R<()> {
        let (ancho, alto) = self.pantalla();
        let tuberia = self.tuberias().first().copied().unwrap_or(libre);
        if self.base.is_none() {
            let s = self.vista.ok_or_else(|| falla!("la salida {} mostraba algo que no se sabe volver a poner", self.camino.otg))?;
            self.base = Some((tuberia, Plano::completo(&s, ancho, alto)));
        }
        self.vista = None;
        self.otras.clear();
        self.cruda = false;
        if self.camino.opp != self.camino.otg {
            self.camino.opp = self.camino.otg;
        }
        Ok(())
    }
}

pub struct MotorPantalla {
    conexiones: Vec<Conexion>,
    cabezas: Vec<Cabeza>,
    /// Las salidas como estaban al tomar el motor.
    firmware: Vec<Cabeza>,
    comun: FotoComun,
    /// Los ajustes que comparten las tuberías, de una que el firmware dejó
    /// andando si la había.
    modelo: Compartido,
    /// Lo último pedido al procesador de energía (píxel y mínimo de datos, en
    /// kHz): mientras alcance no se le vuelve a pedir en cada cuadro.
    pedido: Cell<(u32, u32)>,
    /// El panel fijo y el EDID que dio: sin energía no contesta.
    panel: Panel,
    edid_panel: RefCell<Option<Vec<u8>>>,
    /// Los concentradores con varios monitores, y el número del próximo monitor.
    redes: RefCell<Vec<Tendida>>,
    siguiente: usize,
    /// Los conectores donde ya se vio si había un concentrador, y cuántos
    /// monitores decía tener.
    mirados: Vec<(usize, u8)>,
}

/// Dos modos dan la misma señal.
fn iguales(a: &Modo, b: &Modo) -> bool {
    Modo { vic: 0, preferido: false, ..*a } == Modo { vic: 0, preferido: false, ..*b }
}

impl MotorPantalla {
    /// Lee lo que dejó el firmware, sin apagar ni cambiar nada de lo que muestra.
    pub fn tomar(regs: &dyn Registros, atom: &mut Atom) -> R<MotorPantalla> {
        let p = Puerto::nuevo(regs);
        let mut conexiones = Vec::new();
        // Los pines pueden ser más que los transmisores.
        let patas = p.g.codificadores.max(if p.g.propios.is_some() { 6 } else { 0 });
        for c in atom.conectores()? {
            let fisico = usize::from(c.transmisor);
            if fisico >= p.g.codificadores {
                continue;
            }
            let caps = c.capacidades_codificador;
            let es_dp = matches!(c.tipo, TipoConector::DisplayPort | TipoConector::UsbC);
            conexiones.push(Conexion {
                tipo: c.tipo,
                objeto: c.id_objeto,
                codificador: c.id_codificador,
                fisico,
                linea: c.ddc.map(|d| usize::from(d.linea)).filter(|&l| l < patas),
                presencia: c.hpd.and_then(|h| usize::from(h.numero).checked_sub(1)).filter(|&n| n < patas),
                hdmi_6g: caps & 4 != 0,
                dp_maxima: match caps {
                    v if v & 8 != 0 => 30,
                    v if v & 2 != 0 => 20,
                    _ => 10,
                },
                altas: match hpo::enlaces(p) {
                    n if n > 0 && es_dp => (caps >> 5 & 1 | caps >> 6 & 2 | caps >> 4 & 4) as u8,
                    _ => 0,
                },
                frl: match caps {
                    _ if !hpo::con_hdmi(p) || c.tipo != TipoConector::Hdmi => 0,
                    v if v & 0x1000 != 0 => 6,
                    v if v & 0x800 != 0 => 5,
                    v if v & 0x400 != 0 => 4,
                    v if v & 0x200 != 0 => 3,
                    _ => 0,
                },
            });
        }
        let mut m = MotorPantalla { conexiones, cabezas: Vec::new(), firmware: Vec::new(), comun: FotoComun::tomar(p), modelo: Compartido::propio(p), pedido: Cell::new((0, 0)), panel: Panel::default(), edid_panel: RefCell::new(None), redes: RefCell::new(Vec::new()), siguiente: PRIMERA_RAMA, mirados: Vec::new() };
        let mut primera = None;
        for otg in p.tuberias() {
            if salida::encendida(p, otg) {
                let c = m.leer_cabeza(p, otg)?;
                primera = primera.or(c.tuberias().first().copied());
                m.cabezas.push(c);
            }
        }
        if let Some(i) = primera {
            m.modelo = Compartido::tomar(p, i);
        }
        m.firmware = m.cabezas.clone();
        Ok(m)
    }

    fn leer_cabeza(&self, p: Puerto, otg: usize) -> R<Cabeza> {
        let partes = salida::partes(p, otg);
        let opp = partes[0];
        let par = p.codificadores().find_map(|f| {
            let be = p.l(inst(DIG_BE, PASO_DIG, f));
            let vivo = p.l(inst(DIG_BE_HABILITADO, PASO_DIG, f)) & 1 != 0;
            let fe = p.codificadores().find(|&fe| be >> (8 + fe) & 1 != 0 && p.l(inst(DIG_FE, PASO_DIG, fe)) & 7 == otg as u32)?;
            vivo.then_some((f, fe, be >> 16 & 7))
        });
        let conector = par.and_then(|(f, ..)| self.conexiones.iter().position(|c| c.fisico == f));
        let (Some((_, fe, senal)), Some(conector), true) = (par, conector, opp < p.g.tuberias) else {
            return Err(falla!(
                "la salida {} está encendida y no se sabe por dónde sale: origen {:#x}, codificador {:?}, conectores {:?}",
                otg, p.l(inst(OPTC_ORIGEN, PASO_ODM, otg)), par, self.conexiones
            ));
        };
        let conexion = self.conexiones[conector];
        let dp = matches!(senal, 0 | 5);
        let modo = leer_modo(p, otg)?;
        let enlace = dp.then(|| {
            let carriles = (p.l(inst(DP_CARRILES, PASO_DIG, conexion.fisico)) & 3) as u8 + 1;
            let velocidad = conexion.dpcd_leer(p, 0x100, 1).map_or(10, |v| v[0]);
            dp::Enlace { carriles, velocidad }
        });
        let camino = Camino { conexion, otg, opp, fe, modo, hdmi: senal == 3, dp, enlace, mst: None, compresion: None, colores: Colores::default(), alto: None };
        if let Some(mala) = partes.iter().find(|&&o| o >= p.g.tuberias) {
            return Err(falla!("la salida {} junta {:?} partes y la {} no existe", otg, partes, mala));
        }
        let mut tuberias = Vec::new();
        for &o in &partes {
            for t in tuberia::conectadas(p, o) {
                if !tuberias.contains(&t) {
                    tuberias.push(t);
                }
            }
        }
        let (base, vista) = match tuberias[..] {
            [una] => (tuberia::superficie(p, una).map(|s| (una, Plano::completo(&s, modo.ancho, modo.alto))), None),
            _ => (None, firmware::repartida(p, &tuberias)),
        };
        Ok(Cabeza {
            conector,
            camino,
            base,
            vista,
            otras: partes[1..].to_vec(),
            encima: Vec::new(),
            cruda: true,
            foto: Some(FotoSalida::tomar(p, otg, opp, fe, &tuberias)),
            cursor: None,
            posicion: (0, 0),
            gama: None,
            matriz: None,
            variable: None,
            edid: None,
            fase: Cell::new(None),
        })
    }

    pub fn conectores(&self, regs: &dyn Registros) -> Vec<EstadoConector> {
        let p = Puerto::nuevo(regs);
        let salida = |i: usize| self.cabezas.iter().find(|k| k.conector == i).map(Cabeza::activa);
        // Con la red abierta los monitores son los que cuelgan de ella.
        let placa = self.conexiones.iter().enumerate().map(|(i, c)| EstadoConector {
            conector: i,
            tipo: c.tipo,
            presente: !self.con_red_abierta(i) && c.presente(p),
            rama: None,
            salida: salida(i),
        });
        let ramas = self.ramas().into_iter().map(|(id, padre, camino)| EstadoConector {
            conector: id,
            tipo: TipoConector::DisplayPort,
            presente: true,
            rama: Some((padre, camino)),
            salida: salida(id),
        });
        placa.chain(ramas).collect()
    }

    /// La conexión de la placa por la que se llega a un conector.
    fn conexion(&self, conector: usize) -> R<&Conexion> {
        let conector = self.de_la_placa(conector)?;
        self.conexiones.get(conector).ok_or_else(|| falla!("no hay conector {}: la placa tiene {}", conector, self.conexiones.len()))
    }

    pub fn leer_edid(&self, regs: &dyn Registros, conector: usize) -> R<Vec<u8>> {
        let p = Puerto::nuevo(regs);
        if conector >= PRIMERA_RAMA {
            return self.edid_de_rama(p, conector);
        }
        let c = self.conexion(conector)?;
        if !c.presente(p) {
            return Err(falla!("el conector {} ({:?}) no tiene nada enchufado", conector, c.tipo));
        }
        if !c.es_panel() {
            return c.edid(p, c.habla_dp(p));
        }
        if !panel::con_energia(p) {
            return self.edid_panel.borrow().clone().ok_or_else(|| falla!("el panel está sin energía y todavía no dio su EDID"));
        }
        let edid = c.edid(p, true)?;
        self.edid_panel.replace(Some(edid.clone()));
        Ok(edid)
    }

    /// Escribe y después lee por el I²C de un monitor; `direccion` es de 7 bits.
    pub fn i2c_monitor(&self, regs: &dyn Registros, conector: usize, direccion: u8, escribir: &[u8], leer: &mut [u8]) -> R<()> {
        /// Lo que cabe en la memoria del motor de I²C con sus direcciones.
        const MAXIMO: usize = 128;
        let p = Puerto::nuevo(regs);
        let c = self.conexion(conector)?;
        if conector >= PRIMERA_RAMA {
            return Err(falla!("no soportado: hablar por I2C con un monitor detrás de un concentrador"));
        }
        if direccion > 0x7f || escribir.len() > MAXIMO || leer.len() > MAXIMO || escribir.is_empty() && leer.is_empty() {
            return Err(falla!("I2C: dirección {:#x} de 7 bits, {} bytes de ida y {} de vuelta; van de 1 a {}", direccion, escribir.len(), leer.len(), MAXIMO));
        }
        if !c.responde(p) {
            return Err(falla!("el conector {} ({:?}) no tiene nada enchufado", conector, c.tipo));
        }
        if c.habla_dp(p) {
            let mut canal = panel::Canal(p, c);
            return ddc::hablar(&mut DdcPorAux(&mut canal), direccion, escribir, leer).map_err(|f| falla!("{}", f));
        }
        let ida = [(direccion << 1, escribir)];
        c.i2c(p, &ida[..usize::from(!escribir.is_empty())], (!leer.is_empty()).then_some((direccion << 1, leer)))
    }

    /// El panel fijo, para su brillo.
    fn conexion_panel(&self, conector: usize) -> R<&Conexion> {
        let c = self.conexion(conector)?;
        if c.es_panel() { Ok(c) } else { Err(falla!("no soportado: el conector {} no es un panel con brillo propio", conector)) }
    }

    /// Brillo de un panel fijo, de 0 a 65535.
    pub fn brillo(&self, regs: &dyn Registros, conector: usize) -> R<u16> {
        self.panel.leer_brillo(Puerto::nuevo(regs), self.conexion_panel(conector)?)
    }

    pub fn fijar_brillo(&self, regs: &dyn Registros, conector: usize, brillo: u16) -> R<()> {
        self.panel.fijar_brillo(Puerto::nuevo(regs), self.conexion_panel(conector)?, brillo)
    }

    /// Qué muestra la primera salida, si se puede describir.
    pub fn estado_actual(&self) -> Option<(Modo, Superficie)> {
        self.cabezas.iter().find_map(|c| c.superficie().map(|s| (c.camino.modo, s)))
    }

    /// El modo de la primera salida, aunque no se sepa describir lo que muestra.
    pub fn modo_actual(&self) -> Option<Modo> {
        self.cabezas.first().map(|c| c.camino.modo)
    }

    pub fn salidas(&self) -> Vec<SalidaActiva> {
        self.cabezas.iter().map(Cabeza::activa).collect()
    }

    /// Las que puede haber a la vez.
    pub fn salidas_maximas(&self, regs: &dyn Registros) -> usize {
        Puerto::nuevo(regs).tuberias().count()
    }

    /// Los planos que puede haber encima del fondo, entre todas las salidas.
    pub fn planos_maximos(&self, regs: &dyn Registros) -> usize {
        if doce::es(Puerto::nuevo(regs)) { 0 } else { self.salidas_maximas(regs).saturating_sub(1) }
    }

    /// El lado del cursor más grande que dibuja la gráfica.
    pub fn cursor_maximo(regs: &dyn Registros) -> u32 {
        if doce::es(Puerto::nuevo(regs)) { doce::LADO_CURSOR } else { 256 }
    }

    /// Lo que muestra el plano de fondo de una salida, si se puede describir.
    pub fn imagen_de(&self, salida: &SalidaActiva) -> Option<Superficie> {
        self.cabezas.iter().find(|c| c.activa() == *salida).and_then(Cabeza::superficie)
    }

    pub fn modo_de(&self, salida: &SalidaActiva) -> R<Modo> {
        self.indice(salida).map(|i| self.cabezas[i].camino.modo)
    }

    fn indice(&self, s: &SalidaActiva) -> R<usize> {
        self.cabezas
            .iter()
            .position(|c| c.activa() == *s)
            .ok_or_else(|| falla!("la salida {:?} ya no está encendida; están {:?}", s, self.salidas()))
    }

    /// Pone `modo` en un conector mostrando `superficie` (escalada si mide
    /// distinto). Solo acepta modos que el monitor declara. `hdmi` es el EDID
    /// ya leído; sin él se lee aquí. Si algo falla vuelve al modo anterior.
    pub fn fijar_modo(
        &mut self,
        regs: &dyn Registros,
        atom: &mut Atom,
        conector: usize,
        modo: &Modo,
        superficie: &Superficie,
        hdmi: Option<&Edid>,
        colores: &Colores,
    ) -> R<SalidaActiva> {
        let edid = match hdmi {
            Some(e) => e.clone(),
            None => Edid::leer(&self.leer_edid(regs, conector)?)?,
        };
        // El modo que dejó el firmware ya se está viendo: vale aunque no figure.
        let visto = |c: &Cabeza| c.conector == conector && iguales(&c.camino.modo, modo);
        // Los que solo se admiten en 4:2:0 vienen aparte.
        let declarado = edid.modos().iter().chain(edid.modos_420().iter()).any(|m| iguales(m, modo));
        if !declarado && !self.firmware.iter().any(visto) {
            return Err(falla!("el monitor {} no declara el modo {:?}", edid.nombre(), modo));
        }
        self.poner_modo(regs, atom, conector, modo, superficie, Some(edid), colores)
    }

    /// Igual, pero sin exigir que el monitor declare el modo: solo por orden
    /// explícita de quien usa la máquina. Los topes del aparato siguen valiendo.
    pub fn fijar_modo_forzado(
        &mut self,
        regs: &dyn Registros,
        atom: &mut Atom,
        conector: usize,
        modo: &Modo,
        superficie: &Superficie,
        hdmi: Option<&Edid>,
    ) -> R<SalidaActiva> {
        let edid = hdmi.cloned().or_else(|| Edid::leer(&self.leer_edid(regs, conector).ok()?).ok());
        let libres = Colores { codificacion: Codificacion::Automatica, ..Colores::default() };
        self.poner_modo(regs, atom, conector, modo, superficie, edid, &libres)
    }

    /// Si `modo` con esos colores cabe por el conector, sin tocar la pantalla.
    pub fn revisar_modo(&self, regs: &dyn Registros, conector: usize, modo: &Modo, monitor: &Edid, colores: &Colores) -> R<()> {
        let p = Puerto::nuevo(regs);
        let conexion = self.conexion(conector)?;
        Tiempos::de(p.g, modo)?;
        if conexion.es_panel() && !panel::con_energia(p) {
            // No contesta: se sabrá al encenderlo.
            return Ok(());
        }
        let dp = conexion.habla_dp(p);
        self.elegir_colores(p, conector, modo, dp, !dp && monitor.es_hdmi(), Some(monitor), colores).map(drop)
    }

    fn poner_modo(
        &mut self,
        regs: &dyn Registros,
        atom: &mut Atom,
        conector: usize,
        modo: &Modo,
        superficie: &Superficie,
        edid: Option<Edid>,
        colores: &Colores,
    ) -> R<SalidaActiva> {
        let p = Puerto::nuevo(regs);
        // Todo lo que se puede rechazar se rechaza antes de tocar la pantalla.
        let conexion = *self.conexion(conector)?;
        let t = Tiempos::de(p.g, modo)?;
        tuberia::revisar_superficie(p, superficie)?;
        if !conexion.presente(p) {
            return Err(falla!("el conector {} ({:?}) no tiene nada enchufado", conector, conexion.tipo));
        }
        if self.con_red_abierta(conector) {
            return Err(falla!("del conector {} cuelgan varios monitores: cada uno tiene su número", conector));
        }
        if conexion.es_panel() {
            self.panel.encender(p, atom, &conexion)?;
        }
        let dp = conexion.habla_dp(p);
        let hdmi = !dp && edid.as_ref().is_some_and(Edid::es_hdmi);
        let colores = self.elegir_colores(p, conector, modo, dp, hdmi, edid.as_ref(), colores)?;
        let sonido = edid.as_ref().is_some_and(|e| e.cta.audio_basico || !e.cta.audio.is_empty());
        let mst = self.flujo_para(conector, modo, colores.bits, sonido);
        let alto = match (dp, hdmi, &edid) {
            // YCbCr va solo por el codificador y el enlace de siempre.
            _ if colores.es_ycbcr() => None,
            (true, ..) if mst.is_none() => self.dp_alto(p, conector, modo, colores.bits)?,
            (false, true, Some(e)) => self.hdmi_alto(p, conector, modo, e, colores.bits)?,
            _ => None,
        };
        let compresion = if dp && mst.is_none() && alto.is_none() && !colores.es_ycbcr() { self.comprimida(p, conector, modo, colores.bits)? } else { None };
        let plano = Plano::completo(superficie, modo.ancho, modo.alto);

        let lugar = self.cabezas.iter().position(|c| c.conector == conector);
        let mut nueva = match lugar {
            Some(i) => {
                let c = &self.cabezas[i];
                let tuberia = c.tuberias().first().copied().map_or_else(|| self.tuberia_para(p, c.camino.otg), Ok)?;
                if iguales(&c.camino.modo, modo) && c.camino.hdmi == hdmi && c.camino.dp == dp && c.camino.colores == colores && c.base.is_some() {
                    // Es la misma señal: no hay por qué apagar nada.
                    let salida = c.activa();
                    self.cabezas[i].edid = edid;
                    self.cambiar_superficie(regs, &salida, superficie, true)?;
                    return Ok(salida);
                }
                let mut n = c.clone();
                n.base = Some((tuberia, plano));
                n
            }
            None => self.cabeza_nueva(p, conector, conexion, modo, plano)?,
        };
        nueva.encima.clear();
        nueva.variable = None;
        nueva.cruda = false;
        nueva.vista = None;
        nueva.otras.clear();
        nueva.edid = edid;
        nueva.camino = Camino { modo: *modo, hdmi, dp, enlace: None, mst, compresion, colores, alto, ..nueva.camino };
        if lugar.is_none() || nueva.camino.opp >= p.g.tuberias {
            nueva.camino.opp = nueva.camino.otg;
        }
        let relojes = self.preparar_relojes(p, &nueva, &t)?;
        let encaje = tuberia::encajar(&plano, (modo.ancho, modo.alto))?.ok_or_else(|| falla!("el plano de fondo no se ve"))?;
        let s = calculo::sincronia(&t, &relojes);
        if !doce::es(p) {
            calculo::plazos(&encaje, &t, &relojes, &s, &self.marcas(p), 0)?;
        }

        self.contar(p, self.cabezas.len() + usize::from(lugar.is_none()))?;

        let anterior = lugar.map(|i| self.cabezas.remove(i));
        let apagado = anterior.as_ref().map_or(Ok(()), |a| self.apagar_cabeza(p, atom, a));
        let encendido = apagado.and_then(|()| self.encender_o_comprimir(p, atom, &mut nueva));
        let Err(fallo) = encendido else {
            let activa = nueva.activa();
            self.cabezas.push(nueva);
            return Ok(activa);
        };
        let _ = self.apagar_cabeza(p, atom, &nueva);
        let Some(mut a) = anterior else {
            return Err(falla!("no se pudo encender {:?}: {}", modo, fallo));
        };
        let vuelta = self.encender_cabeza(p, atom, &mut a);
        let texto = match &vuelta {
            Ok(()) => falla!("no se pudo poner {:?}: {}. Se volvió al modo anterior", modo, fallo),
            Err(v) => falla!("no se pudo poner {:?}: {}. Tampoco volvió el anterior {:?}: {}", modo, fallo, a.camino.modo, v),
        };
        // Aunque la vuelta se queje queda anotada: puede estar mostrando, y así
        // se puede intentar otro modo o restaurar.
        self.cabezas.push(a);
        Err(texto)
    }

    /// Le dice al procesador de energía cuántas pantallas hay encendidas.
    fn contar(&self, p: Puerto, cuantas: usize) -> R<()> {
        crate::dcn::relojes::pantallas(p.regs, cuantas as u32)
    }

    fn cabeza_nueva(&self, p: Puerto, conector: usize, conexion: Conexion, modo: &Modo, plano: Plano) -> R<Cabeza> {
        let usado = |f: fn(&Cabeza) -> usize, n: usize| self.cabezas.iter().any(|c| f(c) == n);
        let otg = p
            .tuberias()
            .find(|&n| !usado(|c| c.camino.otg, n) && !usado(|c| c.camino.opp, n))
            .ok_or_else(|| falla!("no quedan salidas libres: {:?}", self.salidas()))?;
        let fe = Some(conexion.fisico)
            .into_iter()
            .chain(p.codificadores())
            .find(|&n| !usado(|c| c.camino.fe, n))
            .ok_or_else(|| falla!("no quedan codificadores libres"))?;
        Ok(Cabeza {
            conector,
            camino: Camino { conexion, otg, opp: otg, fe, modo: *modo, hdmi: false, dp: false, enlace: None, mst: None, compresion: None, colores: Colores::default(), alto: None },
            base: Some((self.tuberia_para(p, otg)?, plano)),
            vista: None,
            otras: Vec::new(),
            encima: Vec::new(),
            cruda: false,
            foto: None,
            cursor: None,
            posicion: (0, 0),
            gama: None,
            matriz: None,
            variable: None,
            edid: None,
            fase: Cell::new(None),
        })
    }

    /// El enlace de 128b/132b para un modo que no cabe entero por uno normal,
    /// si queda alguno.
    fn dp_alto(&self, p: Puerto, conector: usize, m: &Modo, bits: u8) -> R<Option<Alto>> {
        if !hpo::hace_falta(p, self.conexion(conector)?, m, bits)? {
            return Ok(None);
        }
        let usado = |l: usize| self.cabezas.iter().any(|c| c.conector != conector && c.camino.alto == Some(Alto::Dp(l)));
        Ok((0..hpo::enlaces(p)).find(|&l| !usado(l)).map(Alto::Dp))
    }

    /// El enlace HDMI 2.1 para un modo que no cabe en la señal HDMI normal.
    fn hdmi_alto(&self, p: Puerto, conector: usize, m: &Modo, edid: &Edid, bits: u8) -> R<Option<Alto>> {
        let c = self.conexion(conector)?;
        if revisar_tmds(p, c, m, true, Some(edid), bits).is_ok() {
            return Ok(None);
        }
        if let Some(k) = self.cabezas.iter().find(|k| k.conector != conector && matches!(k.camino.alto, Some(Alto::Hdmi(_)))) {
            return Err(falla!("no soportado: la gráfica tiene un solo codificador HDMI 2.1 y lo usa el conector {}", k.conector));
        }
        Ok(frl::elegir(p, c, m, bits, edid).map(Alto::Hdmi))
    }

    /// Cómo comprimir un modo para que quepa por un enlace normal, si no cabe.
    fn comprimida(&self, p: Puerto, conector: usize, m: &Modo, bits: u8) -> R<Option<Compresion>> {
        match comprimir::necesaria(p, self.conexion(conector)?, m, bits, false)? {
            Some(parametros) => Ok(Some(Compresion { cual: self.compresor_libre(p, conector)?, parametros })),
            None => Ok(None),
        }
    }

    /// Enciende una salida y, si era por un enlace de 128b/132b y no se pudo
    /// (un cable corriente no lo aguanta), prueba comprimida por uno normal.
    fn encender_o_comprimir(&self, p: Puerto, atom: &mut Atom, c: &mut Cabeza) -> R<()> {
        let Err(primero) = self.encender_cabeza(p, atom, c) else { return Ok(()) };
        if !matches!(c.camino.alto, Some(Alto::Dp(_))) {
            return Err(primero);
        }
        let _ = self.apagar_cabeza(p, atom, c);
        let segundo = self.comprimida(p, c.conector, &c.camino.modo, c.camino.colores.bits).and_then(|compresion| {
            c.camino = Camino { alto: None, enlace: None, compresion, ..c.camino.clone() };
            self.encender_cabeza(p, atom, c)
        });
        segundo.map_err(|f| falla!("{}; y comprimido por un enlace normal: {}", primero, f))
    }

    /// Un compresor que no use ninguna otra salida.
    fn compresor_libre(&self, p: Puerto, conector: usize) -> R<usize> {
        let usado = |i: usize| self.cabezas.iter().any(|c| c.conector != conector && c.camino.compresion.as_ref().is_some_and(|x| x.cual == i));
        (0..comprimir::cuantos(p)).find(|&i| !usado(i)).ok_or_else(|| falla!("no soportado: los {} compresores del cable están en uso", comprimir::cuantos(p)))
    }

    fn tuberia_libre(&self, p: Puerto) -> R<usize> {
        let usadas: Vec<usize> = self.cabezas.iter().flat_map(Cabeza::tuberias).collect();
        p.tuberias().find(|i| !usadas.contains(i)).ok_or_else(|| falla!("las {} tuberías están en uso", p.tuberias().count()))
    }

    /// La tubería del fondo de una salida: en DCE 12 cada una tiene la suya.
    fn tuberia_para(&self, p: Puerto, otg: usize) -> R<usize> {
        if doce::es(p) { Ok(otg) } else { self.tuberia_libre(p) }
    }

    /// Marcas para lo más que se puede llegar a mostrar; nunca por debajo de
    /// las que puso el firmware.
    fn marcas(&self, p: Puerto) -> calculo::Marcas {
        let m = calculo::marcas(p.g, p.tuberias().count() as u32);
        calculo::Marcas {
            urgente: m.urgente.max(self.comun.marca(MARCA_URGENTE)),
            entrar: m.entrar.max(self.comun.marca(MARCA_ENTRAR_REFRESCO)),
            salir: m.salir.max(self.comun.marca(MARCA_SALIR_REFRESCO)),
            cambio: m.cambio.max(self.comun.marca(MARCA_CAMBIO_DRAM)),
        }
    }

    /// Sube relojes y marcas para `c`. Nunca los baja: lo que ya se está
    /// mostrando no se resiente.
    fn preparar_relojes(&self, p: Puerto, c: &Cabeza, t: &Tiempos) -> R<Relojes> {
        let modos = || self.cabezas.iter().filter(|k| k.conector != c.conector).chain([c]);
        // Lo que se ve ahora cuenta aunque vaya a cambiar: sigue leyéndose hasta
        // que se apaga, y un reloj menor que el suyo lo deja en negro.
        let pixel = self.cabezas.iter().chain([c]).map(|k| k.camino.modo.reloj_khz).max().unwrap_or(0);
        // Dos planos por salida como poco: así agregar uno no cambia los plazos.
        let mut dormido = 0;
        for k in modos() {
            let Ok(t) = Tiempos::de(p.g, &k.camino.modo) else { continue };
            let ancho = |b: &(usize, Plano)| b.1.origen.ancho.max(k.camino.modo.ancho);
            let base = k.base.as_ref().map_or(k.camino.modo.ancho, ancho);
            dormido += calculo::dormido_khz(&t, &alloc::vec![base; 1 + k.encima.len().max(1)]);
        }
        let (pixel_antes, dormido_antes) = self.pedido.get();
        let pixel = pixel.max(t.pixel_khz).max(pixel_antes);
        let dormido = dormido.max(dormido_antes);
        if (pixel, dormido) != (pixel_antes, dormido_antes) {
            relojes::asegurar(p, pixel, dormido)?;
            self.pedido.set((pixel, dormido));
        }
        let (disp_khz, dpp_khz) = relojes::actuales(p);
        let m = self.marcas(p);
        for juego in 0..4 {
            let r = |r| inst(r, PASO_MARCAS, juego);
            for (reg, v) in [
                (MARCA_URGENTE, m.urgente),
                (MARCA_ENTRAR_REFRESCO, m.entrar),
                (MARCA_SALIR_REFRESCO, m.salir),
                (MARCA_CAMBIO_DRAM, m.cambio),
            ] {
                p.c(r(reg), 0xffff, v);
            }
        }
        if uno::es(p) {
            uno::estrenar_marcas(p);
        }
        // Si el cambio de velocidad de la memoria no cabe en el blanqueo de
        // alguna salida, no se permite (en Renoir y Cezanne siempre cupo).
        if p.g.demoras.is_some() {
            let cabe = modos().filter_map(|k| Tiempos::de(p.g, &k.camino.modo).ok()).all(|t| u64::from(m.cambio) < t.blanqueo_ref());
            p.c(ARB_ESTADO_DRAM, 1 << 4 | 1 << 5, if cabe { 0 } else { 1 << 5 });
        }
        Ok(Relojes { disp_khz, dpp_khz, dormido_khz: dormido })
    }

    /// Enciende una salida entera y comprueba que muestra. El orden es la zona
    /// protegida de esta pieza: tiempos en negro, señal, planos y destapar.
    fn encender_cabeza(&self, p: Puerto, atom: &mut Atom, c: &mut Cabeza) -> R<()> {
        let t = Tiempos::de(p.g, &c.camino.modo)?;
        if c.camino.mst.is_some() {
            c.camino.enlace = self.enlace_comun(c);
        } else {
            self.cerrar_red(p, c.conector);
        }
        if c.camino.conexion.es_panel() {
            self.panel.encender(p, atom, &c.camino.conexion)?;
        }
        let relojes = self.preparar_relojes(p, c, &t)?;
        if doce::es(p) {
            // Su reloj lo pone el BIOS de video, y si el fondo se reduce hace falta más.
            let fondo = c.base.as_ref().and_then(|(_, b)| tuberia::encajar(b, c.pantalla()).ok().flatten());
            let khz = self.pedido.get().0.max(fondo.map_or(0, |e| doce::carga(&e, t.pixel_khz)));
            doce::relojes(p, atom, khz)?;
        }
        let s = calculo::sincronia(&t, &relojes);
        salida::encender_tiempos(p, atom, &c.camino, &t, &s)?;
        salida::encender_senal(p, atom, &mut c.camino, &t, c.edid.as_ref())?;
        self.reservar(p, c)?;
        salida::esperar_cuadros(p, c.camino.otg, 1, PLAZO_CUADRO_US)?;
        self.poner_planos(p, c)?;
        salida::esperar_cuadros(p, c.camino.otg, 1, PLAZO_CUADRO_US)?;
        salida::destapar(p, &c.camino)?;
        if let (true, Some(f)) = (c.cruda, &c.foto) {
            f.poner_codificador(p);
        }
        salida::esperar_cuadros(p, c.camino.otg, 2, PLAZO_CUADRO_US)?;
        if c.variable.is_some() {
            self.poner_variable(p, c)?;
        }
        if c.camino.conexion.es_panel() {
            self.panel.alumbrar(p, atom, &c.camino.conexion)?;
        }
        self.sana(p, c)
    }

    /// Da o quita la frecuencia variable a una salida encendida, y se lo dice al monitor.
    fn poner_variable(&self, p: Puerto, c: &Cabeza) -> R<()> {
        let k = &c.camino;
        let t = Tiempos::de(p.g, &k.modo)?;
        if k.dp {
            // El monitor deja de contar con los tiempos fijos que se le dijeron.
            k.conexion.dpcd_escribir(p, 0x107, &[0x10 | if c.variable.is_some() { 0x80 } else { 0 }])?;
        } else {
            let propio = c.edid.as_ref().and_then(|e| e.cta.freesync);
            if propio.is_none() {
                salida::anunciar_vrr(p, k, c.variable.is_some(), refresco(&k.modo))?;
                salida::variable(p, k.otg, &t, c.variable);
                return Ok(());
            }
            let rango = propio.filter(|_| c.variable.is_some());
            salida::anunciar_variable(p, k, rango.map(|(a, b)| (u32::from(a), u32::from(b).min(refresco(&k.modo)))))?;
        }
        salida::variable(p, k.otg, &t, c.variable);
        Ok(())
    }

    /// Apaga una salida entera: tapar, soltar planos, cortar. Sigue aunque un
    /// paso falle y devuelve el primer fallo.
    fn apagar_cabeza(&self, p: Puerto, atom: &mut Atom, c: &Cabeza) -> R<()> {
        let otg = c.camino.otg;
        let viva = salida::encendida(p, otg);
        let mut fallo = Ok(());
        let mut anotar = |r: R<()>| {
            if fallo.is_ok() {
                fallo = r;
            }
        };
        if c.camino.conexion.es_panel() {
            anotar(self.panel.oscurecer(p, atom, &c.camino.conexion));
        }
        if viva {
            salida::tapar(p, &c.camino);
        }
        let bloqueo = salida::bloquear(p, otg);
        for &opp in c.otras.iter().chain([&c.camino.opp]) {
            p.e(inst(MPC_SALIDA, PASO_MPC_SALIDA, opp), MPCC_NADIE);
        }
        let tuberias = c.tuberias();
        tuberias.iter().for_each(|&i| tuberia::sacar(p, i));
        salida::soltar(p, otg);
        if viva {
            anotar(bloqueo);
            // Los pedidos terminan dentro del cuadro en que se borra la tubería.
            tuberias.iter().for_each(|&i| anotar(tuberia::vaciar(p, i)));
            anotar(salida::esperar_cuadros(p, otg, 1, PLAZO_CUADRO_US));
        }
        tuberias.iter().for_each(|&i| tuberia::apagar(p, i));
        if c.camino.mst.is_some() {
            anotar(dp::callar(p, c.camino.fe));
            anotar(self.devolver_parte(p, c));
        }
        anotar(salida::apagar(p, atom, &c.camino));
        for &opp in &c.otras {
            p.c(inst(OPP_RELOJ, PASO_OPP, opp), 1, 0);
        }
        fallo
    }

    /// Programa los planos, la gama y el cursor de una salida encendida, todo
    /// en un mismo cuadro.
    fn poner_planos(&self, p: Puerto, c: &Cabeza) -> R<()> {
        let otg = c.camino.otg;
        if let (true, Some(f)) = (c.cruda, &c.foto) {
            salida::bloquear(p, otg)?;
            let r = f.poner(p);
            if let (Ok(()), Some((i, b))) = (&r, &c.base) {
                tuberia::direccion(p, *i, b.superficie.direccion, false);
            }
            salida::soltar(p, otg);
            return r;
        }
        let t = Tiempos::de(p.g, &c.camino.modo)?;
        let relojes = self.preparar_relojes(p, c, &t)?;
        let s = calculo::sincronia(&t, &relojes);
        let destino = tuberia::Destino {
            otg,
            pantalla: c.pantalla(),
            tiempos: &t,
            relojes: &relojes,
            sincronia: &s,
            marcas: &self.marcas(p),
            cursor: c.cursor.map_or(0, |k| k.ancho),
        };
        let mut puestos = Vec::new();
        let planos = c.planos();
        for (i, plano) in &planos {
            tuberia::revisar_superficie(p, &plano.superficie)?;
            if let Some(e) = tuberia::encajar(plano, c.pantalla())? {
                // Se calcula antes de bloquear: un plano imposible no toca nada.
                tuberia::revisar_plazos(p, &e, &destino)?;
                puestos.push((*i, plano, e));
            }
        }
        for (i, ..) in &puestos {
            tuberia::energizar(p, *i, Some(&self.modelo))?;
            flujo::dpp_entero(p, *i);
        }
        salida::bloquear(p, otg)?;
        let r = (|| -> R<()> {
            salida::sincronia(p, otg, &t, &s);
            for (i, plano, e) in &puestos {
                tuberia::programar(p, *i, plano, e, &destino)?;
                if c.matriz.is_some() || p.g.version.0 == 4 {
                    gama::matriz(p, *i, c.matriz.as_ref());
                }
            }
            let con_alfa = |plano: &Plano| plano.superficie.formato == crate::interfaz::FormatoPixel::Argb8888;
            let capas: Vec<_> = puestos.iter().map(|(i, plano, _)| (*i, plano.alfa, con_alfa(plano), plano.recta)).collect();
            tuberia::mezclar(p, c.camino.opp, &capas);
            // La curva va en la mezcla de más arriba, que es la que sale.
            for (n, (i, ..)) in capas.iter().enumerate() {
                // En la 1.0 va antes de mezclar: la llevan todas.
                gama::poner(p, *i, c.gama.as_ref().filter(|_| n + 1 == capas.len() || uno::es(p)))?;
            }
            Ok(())
        })();
        salida::soltar(p, otg);
        r?;
        if c.variable.is_some() {
            salida::disparar(p, otg);
        }
        self.poner_cursor(p, c, true)
    }

    fn poner_cursor(&self, p: Puerto, c: &Cabeza, con_imagen: bool) -> R<()> {
        cursor::retener(p, c.camino.opp, true);
        let mut r = Ok(());
        for (i, plano) in &c.planos() {
            match (tuberia::encajar(plano, c.pantalla()), &c.cursor) {
                (Ok(Some(e)), Some(k)) => {
                    if con_imagen {
                        cursor::imagen(p, *i, k);
                    }
                    cursor::mover(p, *i, k, &e, c.posicion.0, c.posicion.1, c.camino.modo.reloj_khz);
                }
                (Err(f), _) => r = Err(f),
                (Ok(None), _) => {}
                (_, None) => cursor::encender(p, *i, false),
            }
        }
        cursor::retener(p, c.camino.opp, false);
        r
    }

    /// Cambia algo de una salida y la reprograma; si no se puede, queda como estaba.
    fn cambiar(&mut self, p: Puerto, i: usize, cambio: impl FnOnce(&mut Cabeza)) -> R<()> {
        let mut nueva = self.cabezas[i].clone();
        if nueva.base.is_none() {
            return Err(falla!("la salida {} sigue mostrando lo del firmware, que no es una superficie lineal: ponga antes un modo", nueva.camino.otg));
        }
        cambio(&mut nueva);
        nueva.cruda = false;
        if let Err(f) = self.poner_planos(p, &nueva) {
            return match self.poner_planos(p, &self.cabezas[i]) {
                Ok(()) => Err(f),
                Err(v) => Err(falla!("{}; y al volver a lo anterior: {}", f, v)),
            };
        }
        self.cabezas[i] = nueva;
        Ok(())
    }

    /// Muestra otra superficie en el plano de fondo. Con `en_vsync` entra
    /// entera al próximo cuadro; sin él, en cuanto se puede. No espera.
    pub fn cambiar_superficie(&mut self, regs: &dyn Registros, salida: &SalidaActiva, s: &Superficie, en_vsync: bool) -> R<()> {
        let p = Puerto::nuevo(regs);
        let i = self.indice(salida)?;
        tuberia::revisar_superficie(p, s)?;
        let c = &mut self.cabezas[i];
        let (ancho, alto) = c.pantalla();
        let (otg, variable) = (c.camino.otg, c.variable.is_some());
        if let Some((tuberia, plano)) = &mut c.base {
            let antes = plano.superficie;
            let entero = plano.origen == Cuadro { x: 0, y: 0, ancho: antes.ancho, alto: antes.alto };
            if entero && (antes.ancho, antes.alto, antes.paso, antes.formato) == (s.ancho, s.alto, s.paso, s.formato) {
                tuberia::direccion(p, *tuberia, s.direccion, !en_vsync);
                plano.superficie.direccion = s.direccion;
                if variable {
                    salida::disparar(p, otg);
                }
                return Ok(());
            }
        }
        self.cambiar(p, i, |c| {
            if let Some((_, plano)) = &mut c.base {
                *plano = Plano::completo(s, ancho, alto);
            }
        })
    }

    /// El último cambio de superficie todavía no entró en pantalla.
    pub fn cambio_pendiente(&self, regs: &dyn Registros, salida: &SalidaActiva) -> R<bool> {
        let p = Puerto::nuevo(regs);
        let c = &self.cabezas[self.indice(salida)?];
        Ok(c.tuberias().iter().any(|&t| tuberia::cambio_pendiente(p, t)))
    }

    /// El plano de fondo muestra una superficie así, entera: otra igual entra
    /// con solo cambiar la dirección.
    pub fn misma_forma(&self, salida: &SalidaActiva, s: &Superficie) -> R<bool> {
        let c = &self.cabezas[self.indice(salida)?];
        Ok(c.base.is_some_and(|(_, plano)| {
            let a = plano.superficie;
            plano.origen == Cuadro { x: 0, y: 0, ancho: a.ancho, alto: a.alto }
                && (a.ancho, a.alto, a.paso, a.formato) == (s.ancho, s.alto, s.paso, s.formato)
        }))
    }

    /// Pone, mueve o (con `None`) quita el plano superpuesto `nivel`, que va
    /// sobre el fondo y los de menor nivel con su posición, su escala y su
    /// opacidad.
    pub fn plano(&mut self, regs: &dyn Registros, salida: &SalidaActiva, nivel: u8, plano: Option<&Plano>) -> R<()> {
        let p = Puerto::nuevo(regs);
        let i = self.indice(salida)?;
        let antes = self.cabezas[i].encima.iter().find(|e| e.0 == nivel).map(|e| e.1);
        if plano.is_some() && doce::es(p) {
            return Err(falla!("no soportado: un plano superpuesto; en esta generación cada salida lee una sola superficie"));
        }
        let Some(plano) = plano else {
            let Some(tuberia) = antes else { return Ok(()) };
            self.cambiar(p, i, |c| c.encima.retain(|e| e.0 != nivel))?;
            return self.soltar_tuberia(p, i, tuberia);
        };
        let tuberia = antes.map_or_else(|| self.tuberia_libre(p), Ok)?;
        self.cambiar(p, i, |c| {
            c.encima.retain(|e| e.0 != nivel);
            c.encima.push((nivel, tuberia, *plano));
            c.encima.sort_by_key(|e| e.0);
        })?;
        if tuberia::encajar(plano, self.cabezas[i].pantalla())?.is_none() {
            // Quedó fuera de la pantalla: la tubería no lee nada.
            return self.soltar_tuberia(p, i, tuberia);
        }
        Ok(())
    }

    /// Deja de usar una tubería que ya no está en la mezcla de la salida `i`.
    fn soltar_tuberia(&self, p: Puerto, i: usize, tuberia: usize) -> R<()> {
        let otg = self.cabezas[i].camino.otg;
        // Primero sale de la mezcla, y solo entonces se borra.
        salida::esperar_cuadros(p, otg, 1, PLAZO_CUADRO_US)?;
        tuberia::sacar(p, tuberia);
        tuberia::vaciar(p, tuberia)?;
        salida::esperar_cuadros(p, otg, 1, PLAZO_CUADRO_US)?;
        tuberia::apagar(p, tuberia);
        Ok(())
    }

    /// Pone la imagen del cursor o, con `None`, lo quita.
    pub fn cursor(&mut self, regs: &dyn Registros, salida: &SalidaActiva, imagen: Option<&ImagenCursor>) -> R<()> {
        let p = Puerto::nuevo(regs);
        let i = self.indice(salida)?;
        if let Some(k) = imagen {
            k.revisar(p)?;
            // Se guarda como una superficie de 32 bits; el paso puede ser de 256 bytes o más.
            tuberia::revisar_superficie(
                p,
                &Superficie { direccion: k.direccion, ancho: k.ancho, alto: k.alto, paso: k.paso * 4, formato: crate::interfaz::FormatoPixel::Argb8888 },
            )?;
        }
        let c = &mut self.cabezas[i];
        if !c.cruda && c.cursor.map(|k| k.ancho) == imagen.map(|k| k.ancho) {
            // Los plazos dependen solo del ancho: basta con la imagen.
            c.cursor = imagen.copied();
            return self.poner_cursor(p, &self.cabezas[i], true);
        }
        self.cambiar(p, i, |c| c.cursor = imagen.copied())
    }

    /// Lleva la punta del cursor a (`x`, `y`) de la pantalla; puede salirse.
    pub fn mover_cursor(&mut self, regs: &dyn Registros, salida: &SalidaActiva, x: i32, y: i32) -> R<()> {
        let i = self.indice(salida)?;
        self.cabezas[i].posicion = (x, y);
        if self.cabezas[i].cursor.is_none() {
            return Ok(());
        }
        self.poner_cursor(Puerto::nuevo(regs), &self.cabezas[i], false)
    }

    /// Curva de color de salida, o `None` para dejar los colores como vienen.
    pub fn gama(&mut self, regs: &dyn Registros, salida: &SalidaActiva, curva: Option<&Curva>) -> R<()> {
        if let Some(c) = curva {
            c.revisar()?;
        }
        let i = self.indice(salida)?;
        self.cambiar(Puerto::nuevo(regs), i, |c| c.gama = curva.cloned())
    }

    /// Matriz de color por filas, con 32 bits de fracción; va antes de la
    /// curva. `None` deja los colores como vienen.
    pub fn matriz(&mut self, regs: &dyn Registros, salida: &SalidaActiva, matriz: Option<&[i64; 9]>) -> R<()> {
        let c = matriz.map(gama::coeficientes_matriz).transpose()?;
        let i = self.indice(salida)?;
        self.cambiar(Puerto::nuevo(regs), i, |k| k.matriz = c)
    }

    /// Las líneas del cuadro más largo que admite el monitor de `c` con
    /// frecuencia variable.
    fn cuadro_mas_largo(&self, p: Puerto, c: &Cabeza) -> R<u32> {
        let (k, m) = (&c.camino, &c.camino.modo);
        let edid = c.edid.as_ref().ok_or_else(|| falla!("no se leyó el monitor de esta salida"))?;
        if k.mst.is_some() {
            return Err(falla!("no soportado: frecuencia variable en un monitor detrás de un concentrador"));
        }
        let minimo = if k.dp {
            if k.conexion.dpcd_leer(p, 7, 1)?[0] & 1 << 6 == 0 {
                return Err(falla!("no soportado: el monitor DisplayPort no admite frecuencia variable"));
            }
            edid.rangos.as_ref().map(|r| r.v_minimo_hz)
        } else if k.hdmi {
            // El de AMD o, si no, el de HDMI 2.1.
            let norma = edid.cta.hdmi_forum.and_then(|f| f.vrr).filter(|_| salida::anuncia_vrr(p));
            edid.cta.freesync.map(|f| u32::from(f.0)).or(norma.map(|f| u32::from(f.0)))
        } else {
            None
        };
        let Some(minimo) = minimo.filter(|&n| n > 0) else {
            return Err(falla!("no soportado: el monitor no dice entre qué frecuencias se mueve"));
        };
        // Hacia abajo: nunca más lento de lo que aguanta.
        let lineas = u64::from(m.reloj_khz) * 1000 / (u64::from(m.h_total.max(1)) * u64::from(minimo));
        if m.entrelazado || lineas <= u64::from(m.v_total) {
            return Err(falla!("no soportado: con este modo no hay de dónde variar, el mínimo del monitor es {} Hz", minimo));
        }
        Ok(lineas.min(0x7fff) as u32)
    }

    /// Si la salida puede tener frecuencia variable, o por qué no.
    pub fn admite_variable(&self, regs: &dyn Registros, salida: &SalidaActiva) -> R<()> {
        self.cuadro_mas_largo(Puerto::nuevo(regs), &self.cabezas[self.indice(salida)?]).map(drop)
    }

    /// Frecuencia variable: cada cuadro dura hasta que llega el siguiente.
    pub fn variable(&mut self, regs: &dyn Registros, salida: &SalidaActiva, si: bool) -> R<()> {
        let p = Puerto::nuevo(regs);
        let i = self.indice(salida)?;
        let nueva = if si { Some(self.cuadro_mas_largo(p, &self.cabezas[i])?) } else { None };
        let antes = core::mem::replace(&mut self.cabezas[i].variable, nueva);
        if antes == nueva {
            return Ok(());
        }
        let r = self.poner_variable(p, &self.cabezas[i]);
        if r.is_err() {
            self.cabezas[i].variable = antes;
            let _ = self.poner_variable(p, &self.cabezas[i]);
        }
        r
    }

    /// Espera el comienzo del próximo cuadro, como mucho `plazo_us`.
    pub fn esperar_vsync(&self, regs: &dyn Registros, salida: &SalidaActiva, plazo_us: u64) -> R<()> {
        let c = &self.cabezas[self.indice(salida)?];
        let m = &c.camino.modo;
        let puntos = u64::from(m.h_total) * u64::from(m.v_total);
        let periodo_ns = (puntos * 1_000_000).checked_div(u64::from(m.reloj_khz)).unwrap_or(0);
        salida::esperar_cuadro(Puerto::nuevo(regs), c.camino.otg, periodo_ns, &c.fase, plazo_us)
    }

    /// Pide (o deja de pedir) una interrupción en cada blanqueo vertical.
    pub fn avisar_vsync(&self, regs: &dyn Registros, salida: &SalidaActiva, si: bool) -> R<()> {
        let otg = self.cabezas[self.indice(salida)?].camino.otg;
        let p = Puerto::nuevo(regs);
        if doce::es(p) {
            doce::avisar_vsync(p, otg, si);
            return Ok(());
        }
        // Habilitada, por nivel, y borrando lo que hubiera pendiente.
        p.c(inst(OTG_SINC_GLOBAL, PASO_OTG, otg), 1 | 1 << 1 | 1 << 4, u32::from(si) | 1 << 4);
        Ok(())
    }

    /// Al llegar una interrupción de pantalla: qué salidas empezaron un
    /// blanqueo. Las deja atendidas.
    pub fn atender_vsync(&self, regs: &dyn Registros) -> Vec<SalidaActiva> {
        let p = Puerto::nuevo(regs);
        let mut llegaron = Vec::new();
        for c in &self.cabezas {
            if doce::es(p) {
                if doce::atender_vsync(p, c.camino.otg) {
                    llegaron.push(c.activa());
                }
                continue;
            }
            let r = inst(OTG_SINC_GLOBAL, PASO_OTG, c.camino.otg);
            let v = p.l(r);
            if v & 1 != 0 && v & 1 << 2 != 0 {
                p.c(r, 1 << 4, 1 << 4);
                llegaron.push(c.activa());
            }
        }
        llegaron
    }

    /// Pide (o deja de pedir) una interrupción cuando cambia lo enchufado.
    pub fn avisar_conectores(&self, regs: &dyn Registros, si: bool) {
        let p = Puerto::nuevo(regs);
        self.conexiones.iter().for_each(|c| c.avisar(p, si));
    }

    /// Al llegar una interrupción de pantalla: si cambió lo enchufado, y qué
    /// monitores llaman. Los deja atendidos.
    pub fn atender_conectores(&self, regs: &dyn Registros) -> (bool, Vec<usize>) {
        let p = Puerto::nuevo(regs);
        let mut cambio = false;
        let mut llaman = Vec::new();
        for (i, c) in self.conexiones.iter().enumerate() {
            let (este, llama) = c.atender(p);
            cambio |= este;
            if llama {
                llaman.push(i);
            }
        }
        (cambio, llaman)
    }

    /// Un monitor DisplayPort llamó: si perdió el enlace se enciende de nuevo.
    /// Dice qué hizo, si hizo algo.
    pub fn atender_llamada(&mut self, regs: &dyn Registros, atom: &mut Atom, conector: usize) -> R<Option<String>> {
        let p = Puerto::nuevo(regs);
        if let Some(n) = self.llamada_de_red(p, atom, conector)? {
            return Ok(Some(match n.notas.is_empty() {
                true => String::from("cambiaron los monitores del concentrador"),
                false => n.notas.join("; "),
            })
            .filter(|_| n.cambio || !n.notas.is_empty()));
        }
        let Some(i) = self.cabezas.iter().position(|c| c.conector == conector && c.camino.dp) else { return Ok(None) };
        let k = &self.cabezas[i].camino;
        // Los motivos se dan por recibidos escribiéndolos.
        let motivos = k.conexion.dpcd_leer(p, 0x201, 1)?[0];
        if motivos != 0 {
            k.conexion.dpcd_escribir(p, 0x201, &[motivos])?;
        }
        let Some(Err(perdido)) = k.enlace.as_ref().map(|e| dp::sano(p, &k.conexion, e)) else { return Ok(None) };
        self.reencender(p, atom, i)?;
        Ok(Some(alloc::format!("{}; se entrenó otra vez", perdido)))
    }

    /// Apaga una salida; el monitor queda sin señal.
    pub fn apagar(&mut self, regs: &dyn Registros, atom: &mut Atom, salida: &SalidaActiva) -> R<()> {
        let c = self.cabezas.remove(self.indice(salida)?);
        let p = Puerto::nuevo(regs);
        let apagada = self.apagar_cabeza(p, atom, &c);
        if c.camino.conexion.es_panel() {
            self.panel.apagar(p, atom, &c.camino.conexion)?;
        }
        apagada?;
        self.contar(p, self.cabezas.len())
    }

    /// Deja la pantalla como estaba al tomarla: mismo modo, misma superficie y
    /// los mismos registros. Si la señal no cambió, sin un parpadeo.
    pub fn restaurar(&mut self, regs: &dyn Registros, atom: &mut Atom) -> R<()> {
        let p = Puerto::nuevo(regs);
        let mut fallo = Ok(());
        let mut anotar = |r: R<()>| {
            if fallo.is_ok() {
                fallo = r;
            }
        };
        let misma = |a: &Cabeza, b: &Cabeza| {
            let (x, y) = (&a.camino, &b.camino);
            a.conector == b.conector && iguales(&x.modo, &y.modo) && (x.otg, x.opp, x.fe, x.hdmi, x.dp, &x.colores, x.alto) == (y.otg, y.opp, y.fe, y.hdmi, y.dp, &y.colores, y.alto) && a.otras == b.otras
        };
        let (siguen, sobran): (Vec<_>, Vec<_>) = core::mem::take(&mut self.cabezas).into_iter().partition(|c| self.firmware.iter().any(|f| misma(c, f)));
        for c in &sobran {
            anotar(self.apagar_cabeza(p, atom, c));
        }
        self.cabezas = siguen;
        self.cerrar_redes(p);
        for f in self.firmware.clone() {
            let Some(i) = self.cabezas.iter().position(|c| misma(c, &f)) else {
                let mut f = f;
                if !f.otras.is_empty() {
                    // Las partes las armó el firmware: vuelve la misma imagen en una sola.
                    if let Err(r) = self.tuberia_para(p, f.camino.otg).and_then(|t| f.de_una_pieza(t)) {
                        anotar(Err(r));
                        continue;
                    }
                    self.firmware.iter_mut().filter(|k| k.conector == f.conector).for_each(|k| *k = f.clone());
                }
                anotar(self.encender_cabeza(p, atom, &mut f));
                self.cabezas.push(f);
                continue;
            };
            if self.cabezas[i].variable.take().is_some() {
                anotar(self.poner_variable(p, &self.cabezas[i]));
            }
            let antes = self.cabezas[i].tuberias();
            let quedan = f.tuberias();
            anotar(self.poner_planos(p, &f));
            if let Some(foto) = &f.foto {
                foto.poner_codificador(p);
            }
            self.cabezas[i] = f;
            for t in antes.into_iter().filter(|t| !quedan.contains(t)) {
                anotar(self.soltar_tuberia(p, i, t));
            }
        }
        // Las marcas y los relojes, al final: con todo ya en su lugar.
        if let Some(c) = self.cabezas.first() {
            anotar(salida::esperar_cuadros(p, c.camino.otg, 2, PLAZO_CUADRO_US));
        }
        anotar(self.comun.poner(p));
        anotar(self.contar(p, self.cabezas.len()));
        self.pedido.set((0, 0));
        // Que de verdad se vea: si algo quedó sin datos se enciende de nuevo.
        for i in 0..self.cabezas.len() {
            if let Err(f) = self.sana(p, &self.cabezas[i]) {
                let r = self.reencender(p, atom, i);
                anotar(r.map_err(|v| falla!("la salida quedó mal ({}) y tampoco volvió al encenderla de nuevo: {}", f, v)));
            }
        }
        fallo
    }

    /// Tras perder la energía. Si el firmware volvió a encender algo, se toma
    /// eso; si no, se prepara la pantalla desde cero y cada salida se enciende
    /// con lo que mostraba. Sigue con las demás aunque una falle.
    pub fn despertar(&mut self, regs: &dyn Registros, atom: &mut Atom) -> R<()> {
        let mut nuevo = Self::tomar(regs, atom)?;
        if !nuevo.cabezas.is_empty() {
            nuevo.siguiente = self.siguiente;
            *self = nuevo;
            return Ok(());
        }
        let p = Puerto::nuevo(regs);
        for r in VGA_CONTROLES {
            p.cr(r, 1, 0);
        }
        self.comun.poner_bases(p);
        // Nada de lo pedido antes sigue en pie.
        p.g.anotar_concedido(0, 0);
        p.g.anotar_concedido(1, 0);
        self.pedido.set((0, 0));
        self.modelo.olvidar();
        self.panel.olvidar();
        let mut fallos = Vec::new();
        for c in &self.conexiones {
            if let Err(f) = salida::iniciar_transmisor(p, atom, c) {
                fallos.push(falla!("preparar el conector {:?}: {}", c.tipo, f).texto);
            }
        }
        self.reabrir_redes(p);
        for mut c in core::mem::take(&mut self.cabezas) {
            if c.camino.mst.is_some() && self.de_la_placa(c.conector).is_err() {
                fallos.push(alloc::format!("el monitor {} ya no está en su concentrador", c.conector));
                continue;
            }
            // Sus registros crudos se perdieron: se arma con lo que se sabe de ella.
            if c.cruda {
                if let Err(f) = self.tuberia_para(p, c.camino.otg).and_then(|t| c.de_una_pieza(t)) {
                    fallos.push(f.texto);
                    continue;
                }
            }
            c.camino.enlace = None;
            c.fase.set(None);
            let r = self.encender_o_comprimir(p, atom, &mut c);
            if let Err(f) = r {
                fallos.push(falla!("encender otra vez la salida {}: {}", c.camino.otg, f).texto);
            }
            self.cabezas.push(c);
        }
        if let Err(f) = self.contar(p, self.cabezas.len()) {
            fallos.push(f.texto);
        }
        if fallos.is_empty() { Ok(()) } else { Err(falla!("{}", fallos.join("; "))) }
    }

    /// Una salida muestra: sus tiempos avanzan, el transmisor está encendido y
    /// ni ella ni sus tuberías se quedan sin datos.
    fn sana(&self, p: Puerto, c: &Cabeza) -> R<()> {
        for i in c.tuberias() {
            tuberia::olvidar_agotada(p, i);
        }
        salida::verificar(p, &c.camino)?;
        match c.tuberias().into_iter().find(|&i| tuberia::agotada(p, i)) {
            Some(i) => Err(falla!("la tubería {} no alcanza a leer la memoria: control {:#x}", i, p.l(inst(HUBP_CONTROL, PASO_HUBP, i)))),
            None => Ok(()),
        }
    }

    /// Apaga y vuelve a encender una salida con lo que mostraba.
    fn reencender(&mut self, p: Puerto, atom: &mut Atom, i: usize) -> R<()> {
        let mut c = self.cabezas[i].clone();
        let _ = self.apagar_cabeza(p, atom, &c);
        let r = self.encender_o_comprimir(p, atom, &mut c);
        self.cabezas[i] = c;
        r
    }

    /// Si la primera salida no muestra, o lo que sale es todo negro, la
    /// enciende de nuevo. Solo tiene sentido cuando se sabe que hay algo que
    /// mostrar. Dice qué hizo, o `None` si ya se veía.
    pub fn asegurar_imagen(&mut self, regs: &dyn Registros, atom: &mut Atom) -> R<Option<String>> {
        let p = Puerto::nuevo(regs);
        let Some(c) = self.cabezas.first() else {
            return Err(falla!("no hay ninguna salida encendida"));
        };
        let (otg, modo) = (c.camino.otg, c.camino.modo);
        let mirar = |m: &Self| -> R<()> {
            m.sana(p, &m.cabezas[0])?;
            match salida::suma_imagen(p, otg, &modo)? {
                [0, 0, 0] => Err(falla!("la imagen que sale es toda negra")),
                _ => Ok(()),
            }
        };
        let Err(motivo) = mirar(self) else { return Ok(None) };
        self.reencender(p, atom, 0)?;
        mirar(self).map_err(|f| falla!("{}; se encendió de nuevo y sigue: {}", motivo, f))?;
        Ok(Some(alloc::format!("{}; se encendió de nuevo y ya se ve", motivo)))
    }
}

/// Cuadros por segundo de un modo, redondeados.
fn refresco(m: &Modo) -> u32 {
    let puntos = (u64::from(m.h_total) * u64::from(m.v_total)).max(1);
    ((u64::from(m.reloj_khz) * 1000 + puntos / 2) / puntos) as u32
}

impl MotorPantalla {
    /// Los colores con la codificación y los bits ya decididos, si caben en el
    /// cable y el monitor los entiende. Sin pedir codificación va RGB, y solo
    /// si el modo no cabe así, lo que el monitor admita.
    fn elegir_colores(&self, p: Puerto, conector: usize, m: &Modo, dp: bool, hdmi: bool, edid: Option<&Edid>, pedidos: &Colores) -> R<Colores> {
        let c = self.conexion(conector)?;
        let rama = conector >= PRIMERA_RAMA;
        let entiende = || match rama {
            true => self.dpcd_de_rama(p, conector, 0x2210).is_ok_and(|v| v & 1 << 3 != 0),
            false => dp::entiende_colorimetria(p, c),
        };
        let en_420 = edid.is_some_and(|e| e.modos_420().iter().any(|x| iguales(x, m)));
        let solo_420 = en_420 && !edid.is_some_and(|e| e.modos().iter().any(|x| iguales(x, m)));
        let probar = |codificacion: Codificacion, bits: u8| -> R<Colores> {
            let mut k = Colores { bits, codificacion, ..*pedidos };
            if k.es_ycbcr() {
                if rama {
                    return Err(falla!("no soportado: YCbCr a un monitor de una cadena o concentrador"));
                }
                revisar_motor(p, codificacion, hdmi)?;
                if k.colorimetria == Colorimetria::Normal {
                    k.colorimetria = if m.alto <= 576 { Colorimetria::Bt601 } else { Colorimetria::Bt709 };
                }
            }
            if solo_420 && !k.es_420() {
                return Err(falla!("no soportado: el monitor solo admite ese modo en YCbCr 4:2:0"));
            }
            if k.es_420() {
                if !en_420 {
                    return Err(falla!("no soportado: el monitor no admite ese modo en YCbCr 4:2:0"));
                }
                if m.ancho % 2 != 0 || m.h_total % 2 != 0 {
                    return Err(falla!("no soportado: 4:2:0 pide anchos pares y el modo tiene {} de {}", m.ancho, m.h_total));
                }
            }
            revisar_colores(dp, hdmi, edid, &k, &entiende)?;
            revisar_reloj(p, c, m, dp, hdmi, edid, &k)?;
            if rama {
                self.cabe_en_la_red(p, conector, m, bits)?;
            }
            Ok(k)
        };
        let en = |codificacion: Codificacion| match pedidos.bits {
            // En HDR 8 bits dejan escalones a la vista.
            0 if pedidos.hdr.is_some() => probar(codificacion, 10).or_else(|_| probar(codificacion, 8)),
            0 => probar(codificacion, 8),
            n => probar(codificacion, n),
        };
        match pedidos.codificacion {
            Codificacion::Automatica if solo_420 => en(Codificacion::Ycc420),
            Codificacion::Automatica => en(Codificacion::Rgb).or_else(|f| en(Codificacion::Ycc420).or_else(|_| en(Codificacion::Ycc422)).map_err(|_| f)),
            pedida => en(pedida),
        }
    }
}

/// Qué muestreos de YCbCr sabe armar este motor de pantalla (I-132).
fn revisar_motor(p: Puerto, codificacion: Codificacion, hdmi: bool) -> R<()> {
    let version = p.g.version.0;
    let sabe = !uno::es(p)
        && !doce::es(p)
        && match codificacion {
            Codificacion::Ycc444 => version <= 3,
            // Desde la 3.5 el muestreo TMDS no está en el mismo registro.
            Codificacion::Ycc422 => version <= 3 && !(hdmi && p.g.desde((3, 5, 0))),
            Codificacion::Ycc420 => version == 2,
            Codificacion::Automatica | Codificacion::Rgb => true,
        };
    if sabe { Ok(()) } else { Err(falla!("no soportado: este motor de pantalla todavía no saca {:?}", codificacion)) }
}

/// El monitor admite esa codificación, esos bits, esa colorimetría y esa curva
/// por este cable.
fn revisar_colores(dp: bool, hdmi: bool, edid: Option<&Edid>, k: &Colores, entiende: &dyn Fn() -> bool) -> R<()> {
    if *k == Colores::default() {
        return Ok(());
    }
    if !dp && !hdmi {
        return Err(falla!("no soportado: una señal DVI solo lleva RGB de 8 bits por color, sin HDR"));
    }
    let edid = edid.ok_or_else(|| falla!("sin el EDID del monitor no se sabe si admite {:?}", k))?;
    let admite = match k.codificacion {
        Codificacion::Ycc444 => edid.cta.ycbcr_444,
        Codificacion::Ycc422 => edid.cta.ycbcr_422,
        // 4:2:0 lo dice cada modo, ya revisado.
        Codificacion::Ycc420 | Codificacion::Rgb | Codificacion::Automatica => true,
    };
    if !admite {
        return Err(falla!("no soportado: el monitor no admite {:?}", k.codificacion));
    }
    let hondo_hdmi = |n: u8| {
        edid.cta.hdmi.is_some_and(|h| {
            let admite = if n == 10 { h.color_10_bits } else { h.color_12_bits };
            admite && (k.codificacion != Codificacion::Ycc444 || h.color_profundo_444)
        })
    };
    let bits = match k.bits {
        8 => true,
        n @ (10 | 12) if dp => edid.bits_por_color >= n,
        // 4:2:2 siempre lleva sitio para 12.
        10 | 12 if k.codificacion == Codificacion::Ycc422 => true,
        // Color profundo en 4:2:0 se anuncia aparte y no se lee todavía.
        10 | 12 if k.es_420() => false,
        n @ (10 | 12) => hondo_hdmi(n),
        n => return Err(falla!("no soportado: {} bits por color en el cable; son 8, 10 o 12", n)),
    };
    if !bits {
        return Err(falla!("no soportado: el monitor no admite {} bits por color en {:?}", k.bits, k.codificacion));
    }
    let tiene = edid.cta.colorimetria.unwrap_or_default();
    let color = match k.colorimetria {
        Colorimetria::Normal => true,
        Colorimetria::Bt2020 => tiene.0 & (if k.es_ycbcr() { 1 << 6 } else { 1 << 7 }) != 0,
        Colorimetria::DciP3 if !k.es_ycbcr() => tiene.1 & 1 << 7 != 0,
        Colorimetria::Bt601 | Colorimetria::Bt709 if k.es_ycbcr() => true,
        otra => return Err(falla!("no soportado: {:?} no va con {:?}", otra, k.codificacion)),
    };
    if !color {
        return Err(falla!("no soportado: el monitor no admite la colorimetría {:?}", k.colorimetria));
    }
    if dp && dp::con_paquete(k) && !entiende() {
        return Err(falla!("no soportado: el monitor no lee el paquete VSC que piden {:?} y {:?}", k.codificacion, k.colorimetria));
    }
    if let Some(h) = &k.hdr {
        let curva = match h.transferencia {
            Transferencia::Pq => 1 << 2,
            Transferencia::Hlg => 1 << 3,
        };
        if edid.cta.hdr.is_none_or(|x| x.curvas & curva == 0) {
            return Err(falla!("no soportado: el monitor no admite HDR {:?}", h.transferencia));
        }
    }
    Ok(())
}

/// El reloj del modo cabe en lo que aguantan el monitor, el cable y el transmisor.
fn revisar_reloj(p: Puerto, c: &Conexion, m: &Modo, dp: bool, hdmi: bool, edid: Option<&Edid>, k: &Colores) -> R<()> {
    let bits = k.bits;
    if k.es_ycbcr() {
        if !dp {
            let puntos = Modo { reloj_khz: k.reloj_pixel_khz(m.reloj_khz), ..*m };
            return revisar_tmds(p, c, &puntos, hdmi, edid, k.bits_tmds());
        }
        let maximo = dp::capacidades(p, c)?.maximo;
        if !maximo.alcanza(m.reloj_khz, k.bpp_16(), false) {
            return Err(falla!("{} kHz en {:?} de {} bits no caben en el enlace DP más rápido posible ({:?})", m.reloj_khz, k.codificacion, bits, maximo));
        }
        return Ok(());
    }
    if dp {
        return comprimir::necesaria(p, c, m, bits, true).map(drop);
    }
    match revisar_tmds(p, c, m, hdmi, edid, bits) {
        Err(_) if hdmi && edid.is_some_and(|e| frl::elegir(p, c, m, bits, e).is_some()) => Ok(()),
        r => r,
    }
}

/// Lo mismo para la señal HDMI y DVI de siempre.
fn revisar_tmds(p: Puerto, c: &Conexion, m: &Modo, hdmi: bool, edid: Option<&Edid>, bits: u8) -> R<()> {
    if matches!(c.tipo, TipoConector::Vga | TipoConector::Lvds | TipoConector::Otro(_)) {
        return Err(falla!("no soportado: este motor no saca imagen por un conector {:?}", c.tipo));
    }
    let monitor = if hdmi { edid.map_or(DVI_KHZ, Edid::reloj_tmds_maximo_khz) } else { DVI_KHZ };
    let transmisor = match (c.es_dp(), c.hdmi_6g) {
        (true, _) => c.tope_adaptador_khz(p),
        (_, true) => HDMI_6G_KHZ,
        _ => HDMI_KHZ,
    };
    let tmds = salida::con_color(m.reloj_khz, bits);
    if tmds > monitor.min(transmisor) {
        return Err(falla!("el modo pide {} kHz en el cable; el monitor admite {} y el transmisor {}", tmds, monitor, transmisor));
    }
    Ok(())
}

/// El modo que tiene puesto una salida: los tiempos se leen y el reloj se mide.
fn leer_modo(p: Puerto, otg: usize) -> R<Modo> {
    let o = |r| p.l(inst(r, PASO_OTG, otg));
    let (h_total, v_total) = ((o(OTG_H_TOTAL) & 0x7fff) + 1, (o(OTG_V_TOTAL) & 0x7fff) + 1);
    let par = |v: u32| (v & 0x7fff, v >> 16 & 0x7fff);
    let ((hb, ha), (vb, va)) = (par(o(OTG_H_BORRADO)), par(o(OTG_V_BORRADO)));
    let ((hs, he), (vs, ve)) = (par(o(OTG_H_SINC)), par(o(OTG_V_SINC)));
    if hb <= ha || vb <= va || hb > h_total || vb > v_total || he <= hs || ve <= vs {
        return Err(falla!(
            "la salida {} tiene tiempos que no se entienden: total {}x{}, activo {}..{} x {}..{}, sincronía {}..{} x {}..{}",
            otg, h_total, v_total, ha, hb, va, vb, hs, he, vs, ve
        ));
    }
    let (ancho, alto) = (hb - ha, vb - va);
    let (h0, v0) = (ancho + h_total - hb, alto + v_total - vb);
    let mut m = Modo {
        ancho,
        alto,
        reloj_khz: medir_reloj(p, otg, h_total, v_total)?,
        h_total,
        h_sinc_inicio: h0 + hs,
        h_sinc_fin: h0 + he,
        v_total,
        v_sinc_inicio: v0 + vs,
        v_sinc_fin: v0 + ve,
        h_positivo: o(OTG_H_SINC_POL) & 1 == 0,
        v_positivo: o(OTG_V_SINC_POL) & 1 == 0,
        entrelazado: o(OTG_ENTRELAZADO) & 1 != 0,
        vic: 0,
        preferido: false,
    };
    // Con los tiempos de un modo de norma, el reloj es el de la norma: la
    // medida solo tiene que decir cuál (60 y 59,94 Hz difieren en una milésima).
    let lejos = |c: &Modo| c.reloj_khz.abs_diff(m.reloj_khz);
    let norma = tiempos::dmt()
        .iter()
        .copied()
        .chain((1..=u8::MAX).filter_map(tiempos::cea))
        .filter(|c| iguales(&Modo { reloj_khz: m.reloj_khz, ..*c }, &m) && lejos(c) < m.reloj_khz / 400)
        .min_by_key(|c| (lejos(c), c.vic == 0));
    match norma {
        Some(n) => m = Modo { preferido: false, ..n },
        None => m.reloj_khz = (m.reloj_khz + 5) / 10 * 10,
    }
    Ok(m)
}

/// Mide el reloj de píxel contando cuadros contra el reloj fijo de la gráfica.
fn medir_reloj(p: Puerto, otg: usize, h_total: u32, v_total: u32) -> R<u32> {
    const CUADROS: u32 = 8;
    let cambio = || -> R<u64> {
        let desde = salida::cuadros(p, otg);
        let mut pasado = 0;
        while salida::cuadros(p, otg) == desde {
            if pasado > PLAZO_CUADRO_US {
                return Err(falla!("la salida {} está encendida pero no avanza: cuadro {:#x}", otg, desde));
            }
            p.pausa(1);
            pasado += 1;
        }
        Ok(relojes::contador(p))
    };
    let inicio = cambio()?;
    let primero = salida::cuadros(p, otg);
    let mut fin = inicio;
    while salida::cuadros(p, otg).wrapping_sub(primero) & 0xff_ffff < CUADROS {
        fin = cambio()?;
    }
    let contados = salida::cuadros(p, otg).wrapping_sub(primero) & 0xff_ffff;
    let ciclos = fin.saturating_sub(inicio);
    if ciclos == 0 {
        return Err(falla!("el contador de 100 MHz de la gráfica no avanza: {:#x}", inicio));
    }
    // El contador va a 100 MHz: 100 000 ciclos por milisegundo.
    Ok((u64::from(h_total) * u64::from(v_total) * u64::from(contados) * 100_000 / ciclos) as u32)
}

impl MotorPantalla {
    /// Un renglón legible de cada salida y conector, para el informe del servicio.
    pub fn informe(&self, regs: &dyn Registros) -> String {
        let p = Puerto::nuevo(regs);
        let (disp, dpp) = relojes::actuales(p);
        let mut s = alloc::format!("pantalla: DISPCLK {} kHz, DPPCLK {} kHz\n", disp, dpp);
        for e in self.conectores(regs) {
            s += &alloc::format!("conector {} {:?}: {}\n", e.conector, e.tipo, if e.presente { "enchufado" } else { "vacío" });
        }
        for c in &self.cabezas {
            let m = &c.camino.modo;
            s += &alloc::format!(
                "salida {} por el conector {}: {}x{} a {} mHz, {} kHz, {}; codificador {}, tuberías {:?}{}\n",
                c.camino.otg,
                c.conector,
                m.ancho,
                m.alto,
                m.milihertz(),
                m.reloj_khz,
                if let Some(Alto::Hdmi(_)) = c.camino.alto { "HDMI 2.1" } else if c.camino.dp { "DP" } else if c.camino.hdmi { "HDMI" } else { "DVI" },
                c.camino.fe,
                c.tuberias(),
                if c.cruda { ", como la dejó el firmware" } else { "" }
            );
            s += &alloc::format!("  señal: {}\n", salida::estado_senal(p, &c.camino));
        }
        s
    }
}
