//! Las pantallas: qué salidas tiene la placa, qué muestra cada una y cómo se
//! lleva una de un estado a otro. Un estado es una [`Activa`]; apagar, encender
//! y actualizar son las tres únicas formas de cambiarlo, y volver atrás es
//! llevarla al estado de antes.

use alloc::format;
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::cell::RefCell;

use controlador::fallo::{Con, Fallo};
use controlador::familias::video::{Gama, Modo, Superficie, TipoConector, TipoSenal};
use controlador::{Causa, espera};
use pantalla::canal_aux;
use pantalla::ddc::{Datos, Tramo};
use pantalla::edid::Edid;
use pantalla::infoframe;
use pantalla::panel::Brillo;

use crate::audio;
use crate::chip::{Chip, Dce};
use crate::concentrador::{Concentrador, Rama};
use crate::color::{self, Color};
use crate::memoria::{Bloque, Gmc};
use crate::mmio::Mmio;
use crate::modo::{self, Consola, Encendido};
use crate::ordenes::{Ordenes, modo_senal};
use crate::planos::{self, Puntero, Vista};
use crate::pll::{self, EnUso};
use crate::reg;
use crate::salidas::{self, Enlazado};
use crate::tablas::{self, Camino, LineaI2c, Relojes};

/// `DC_GPIO_HPD_A`: con él se reconoce qué pata de enchufe nombra el BIOS.
const GPIO_HPD_DCE8: u32 = 0x196d;
const GPIO_HPD_DCE10: u32 = 0x488d;
/// DPCD: velocidad y carriles con los que quedó el enlace.
const DPCD_VELOCIDAD: u32 = 0x100;
const DPCD_CARRILES: u32 = 0x101;

/// Lo que hace falta para hablar con el bloque de pantalla.
pub struct Placa {
    pub chip: Chip,
    pub dce: Dce,
    pub mmio: Rc<Mmio>,
    pub ordenes: RefCell<Ordenes>,
    pub relojes: Relojes,
    pub lineas: Vec<LineaI2c>,
}

impl Placa {
    pub fn consola(&self) -> Consola<'_> {
        Consola { mmio: &self.mmio, ordenes: &self.ordenes, relojes: &self.relojes, chip: self.chip, dce: self.dce }
    }

    pub fn enlazado<'a>(&'a self, camino: &'a Camino) -> Enlazado<'a> {
        Enlazado { mmio: &self.mmio, ordenes: &self.ordenes, lineas: &self.lineas, camino }
    }
}

/// El puntero de una pantalla: de qué búfer salió y qué punto señala.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cursor {
    pub bufer: u32,
    pub punta: (u32, u32),
}

/// Lo que muestra una salida encendida.
#[derive(Clone)]
pub struct Activa {
    pub crtc: u8,
    pub modo: Modo,
    /// Uno de `ordenes::modo_senal`.
    pub senal: u8,
    /// `pll::NINGUNO` si no usa o si lo puso el firmware y no se sabe cuál es.
    pub pll: u8,
    /// Con qué quedó encendida la salida; `None` hasta encenderla.
    pub hecha: Option<modo::Encendida>,
    /// La dejó el firmware: no se sabe qué PLL usa.
    pub heredada: bool,
    pub superficie: Option<Superficie>,
    /// El búfer propio del plano principal.
    pub imagen: Option<u32>,
    /// Desde qué punto de la superficie se muestra.
    pub origen: (u32, u32),
    pub cursor: Option<Cursor>,
    pub posicion: (i32, i32),
    pub gama: Option<Gama>,
    /// Cómo van los píxeles por el cable.
    pub color: Color,
    /// El monitor HDMI tiene canal SCDC.
    pub scdc: bool,
    /// Frecuencia vertical mínima en hercios si va con frecuencia variable.
    pub variable: Option<u32>,
    /// El servicio quiere cada blanqueo vertical.
    pub avisar: bool,
    /// Un cambio con aviso que todavía no entró.
    pub marca: Option<u64>,
    /// La pata de sonido, si suena.
    pub audio: Option<u8>,
}

impl Activa {
    pub fn nueva(crtc: u8, modo: Modo, senal: u8) -> Activa {
        Activa {
            crtc,
            modo,
            senal,
            pll: pll::NINGUNO,
            hecha: None,
            heredada: false,
            superficie: None,
            imagen: None,
            origen: (0, 0),
            cursor: None,
            posicion: (0, 0),
            gama: None,
            color: Color::default(),
            scdc: false,
            variable: None,
            avisar: false,
            marca: None,
            audio: None,
        }
    }
}

pub struct Salida {
    pub camino: Camino,
    pub activa: Option<Activa>,
    /// El último EDID leído; se olvida cuando cambia lo enchufado.
    pub edid: Option<Vec<u8>>,
    /// El brillo por AUX de un panel eDP.
    pub brillo: Option<Brillo>,
    pub conectado: bool,
    /// Es un puerto de un concentrador DisplayPort y no un conector de la placa.
    pub rama: Option<Rama>,
    /// El concentrador que cuelga de este conector.
    pub red: Option<Concentrador>,
    /// Ya se miró y no hay concentrador.
    pub sin_red: bool,
}

impl Salida {
    pub fn nueva(camino: Camino, rama: Option<Rama>) -> Salida {
        Salida { camino, activa: None, edid: None, brillo: None, conectado: false, rama, red: None, sin_red: false }
    }

    pub fn panel(&self) -> bool {
        matches!(self.camino.tipo, TipoConector::Edp | TipoConector::Lvds)
    }
}

/// El tipo de señal que se dice hacia afuera.
pub fn tipo_de_senal(camino: &Camino, senal: u8) -> TipoSenal {
    if matches!(camino.tipo, TipoConector::Edp | TipoConector::Lvds) {
        return TipoSenal::Panel;
    }
    match senal {
        modo_senal::DP => TipoSenal::DisplayPort,
        modo_senal::HDMI => TipoSenal::Hdmi,
        modo_senal::CRT => TipoSenal::Analogica,
        _ => TipoSenal::Dvi,
    }
}

/// Los mismos tiempos, sin mirar cuál es el preferido ni su número CEA.
pub fn mismos_tiempos(a: &Modo, b: &Modo) -> bool {
    (a.ancho, a.alto, a.reloj_khz, a.h_total, a.h_sinc_inicio, a.h_sinc_fin)
        == (b.ancho, b.alto, b.reloj_khz, b.h_total, b.h_sinc_inicio, b.h_sinc_fin)
        && (a.v_total, a.v_sinc_inicio, a.v_sinc_fin, a.entrelazado) == (b.v_total, b.v_sinc_inicio, b.v_sinc_fin, b.entrelazado)
}

/// Si la imagen y el punto desde el que se ve son los mismos.
fn misma_imagen(a: &Activa, b: &Activa) -> bool {
    let de = |s: &Option<Superficie>| s.map(|s| (s.direccion, s.paso, s.ancho, s.alto, s.formato));
    de(&a.superficie) == de(&b.superficie) && a.origen == b.origen
}

pub struct Pantallas {
    pub placa: Placa,
    pub salidas: Vec<Salida>,
    /// La copia del puntero que lee cada tubería, del lado que pide el hardware.
    cursores: Vec<Option<Bloque>>,
}

impl Pantallas {
    /// Los conectores de la placa y lo que dejó encendido el firmware, sin
    /// cambiar nada de lo que se ve. `avisos` recibe lo que no se entendió.
    pub fn abrir(placa: Placa, avisos: &mut Vec<alloc::string::String>) -> Result<Pantallas, Fallo> {
        // Hainan y Topaz no tienen bloque de pantalla.
        if placa.chip.dce().is_none() {
            return Ok(Pantallas { placa, salidas: Vec::new(), cursores: Vec::new() });
        }
        let registro = if placa.dce < Dce::V10 { GPIO_HPD_DCE8 } else { GPIO_HPD_DCE10 };
        let caminos = tablas::caminos(placa.ordenes.borrow().atom(), registro).con("conectores de la placa")?;
        let mut salidas: Vec<Salida> = caminos.into_iter().map(|camino| Salida::nueva(camino, None)).collect();
        for s in &mut salidas {
            if let Some(n) = s.camino.hpd {
                salidas::preparar_hpd(&placa.mmio, placa.dce, n);
            }
        }
        let cursores = (0..placa.chip.tuberias()).map(|_| None).collect();
        let mut pantallas = Pantallas { placa, salidas, cursores };
        pantallas.heredar(avisos);
        for i in 0..pantallas.salidas.len() {
            pantallas.salidas[i].conectado = pantallas.presente(i);
            pantallas.mirar_brillo(i);
        }
        Ok(pantallas)
    }

    /// Reconoce las tuberías que el firmware dejó andando.
    fn heredar(&mut self, avisos: &mut Vec<alloc::string::String>) {
        let (chip, dce) = (self.placa.chip, self.placa.dce);
        for n in 0..chip.tuberias() {
            let crtc = n as u8;
            let mmio = self.placa.mmio.clone();
            if !modo::encendida(&mmio, dce, crtc) {
                continue;
            }
            let Some(mut m) = modo::leer_tiempos(&mmio, dce, crtc) else {
                avisos.push(format!("la tubería {crtc} quedó encendida con tiempos que no se entienden"));
                continue;
            };
            m.reloj_khz = modo::medir_reloj(&mmio, dce, crtc, &m).unwrap_or(0);
            // Si el firmware escala, la imagen mide lo que la ventana.
            let ventana = mmio.leer(modo::base_crtc(dce, crtc) + reg::VIEWPORT_SIZE);
            let (ancho, alto) = (ventana >> 16 & 0x3fff, ventana & 0x3fff);
            let superficie = planos::leer_superficie(&mmio, dce, crtc, ancho, alto);
            let salida = modo::salida_de(&mmio, chip, dce, crtc);
            let encaja = |s: &Salida| match salida {
                Some((_, transmisor)) => modo::dig_de(&s.camino) == Some(transmisor),
                None => modo::analogica(&s.camino),
            };
            // Entre los conectores que comparten transmisor, el que tiene algo.
            let elegido = (0..self.salidas.len())
                .filter(|&i| encaja(&self.salidas[i]) && self.salidas[i].activa.is_none())
                .max_by_key(|&i| (self.presente(i), usize::MAX - i));
            let Some(i) = elegido else {
                avisos.push(format!("la tubería {crtc} muestra {}×{} por una salida que no está en las tablas", m.ancho, m.alto));
                continue;
            };
            let camino = self.salidas[i].camino.clone();
            let senal = match salida {
                // El 5 es DisplayPort con varios monitores.
                Some((_, transmisor)) => match self.placa.consola().modo_de_transmisor(transmisor) {
                    5 => modo_senal::DP,
                    otro => otro,
                },
                None => modo_senal::CRT,
            };
            let mut reloj_de_enlace = m.reloj_khz;
            let mut carriles = 0;
            if senal == modo_senal::DP {
                if let Some(mut aux) = self.placa.enlazado(&camino).aux() {
                    reloj_de_enlace = canal_aux::leer_uno(&mut aux, DPCD_VELOCIDAD).map_or(0, |v| u32::from(v) * 27_000);
                    carriles = canal_aux::leer_uno(&mut aux, DPCD_CARRILES).map_or(0, |v| v & 0x1f);
                }
            }
            // La medida del reloj es aproximada: si el monitor declara estos
            // tiempos, vale su reloj.
            if let Some(declarado) = self.modo_declarado(i, &m) {
                m = declarado;
            }
            let mut activa = Activa::nueva(crtc, m, senal);
            activa.heredada = true;
            activa.superficie = superficie;
            let dig = salida.map_or(0, |(dig, _)| dig);
            activa.hecha = Some(self.placa.consola().heredada(&camino, dig, senal, reloj_de_enlace, carriles));
            self.salidas[i].activa = Some(activa);
        }
    }

    /// El modo del monitor con los mismos tiempos que `m`, salvo el reloj medido.
    fn modo_declarado(&mut self, i: usize, m: &Modo) -> Option<Modo> {
        let bytes = self.edid(i).ok()?;
        Edid::leer(&bytes).ok()?.modos().into_iter().find(|d| {
            let cerca = d.reloj_khz.abs_diff(m.reloj_khz) <= d.reloj_khz / 100;
            cerca && mismos_tiempos(&Modo { reloj_khz: m.reloj_khz, ..*d }, &Modo { entrelazado: d.entrelazado, ..*m })
        })
    }

    /// El brillo por AUX de un panel eDP, si lo tiene.
    fn mirar_brillo(&mut self, i: usize) {
        let s = &self.salidas[i];
        if s.camino.tipo != TipoConector::Edp {
            return;
        }
        let brillo = self.placa.enlazado(&s.camino).aux().and_then(|mut aux| {
            let configuracion = canal_aux::leer_uno(&mut aux, 0x00d).ok()?;
            Brillo::tomar(&mut aux, configuracion).ok().flatten()
        });
        self.salidas[i].brillo = brillo;
    }

    /// Si hay algo del otro lado, sin leer el monitor.
    pub fn presente(&self, i: usize) -> bool {
        let Some(s) = self.salidas.get(i) else { return false };
        if let Some(r) = &s.rama {
            return r.presente && !r.retirada;
        }
        match s.camino.hpd {
            Some(n) => salidas::presente(&self.placa.mmio, self.placa.dce, n),
            None if s.panel() => true,
            // Sin pata de enchufe (VGA): contesta la dirección del EDID.
            None => {
                let mut b = [0u8];
                let probar = self.placa.enlazado(&s.camino);
                probar.con_ddc(|d| d.transferir(&mut [Tramo { direccion: 0x50, datos: Datos::Leer(&mut b) }])).is_ok()
            }
        }
    }

    /// El EDID del monitor, leído ahora.
    pub fn edid(&mut self, i: usize) -> Result<Vec<u8>, Fallo> {
        let s = self.salidas.get(i).ok_or_else(|| no_hay(i))?;
        if s.rama.is_some() {
            return self.edid_de_rama(i);
        }
        if s.red.is_some() {
            return Err(Fallo::nuevo(
                Causa::Argumento,
                format!("el conector {} tiene un concentrador: los monitores son sus ramas", i + 1),
            ));
        }
        // Un panel apagado no contesta: se le da energía un momento.
        let apagado = s.camino.tipo == TipoConector::Edp && s.activa.is_none();
        if apagado {
            self.placa.consola().energia_del_panel(&s.camino, true)?;
        }
        let leido = self.placa.enlazado(&s.camino).edid();
        if apagado {
            self.placa.consola().energia_del_panel(&s.camino, false)?;
        }
        if let Ok(bytes) = &leido {
            self.salidas[i].edid = Some(bytes.clone());
        }
        leido
    }

    /// El EDID guardado, o leído si no hay.
    pub fn edid_guardado(&mut self, i: usize) -> Result<Vec<u8>, Fallo> {
        match self.salidas.get(i).and_then(|s| s.edid.clone()) {
            Some(bytes) => Ok(bytes),
            None => self.edid(i),
        }
    }

    /// Las tuberías que andarían con `extra` sumada.
    fn repartir(&self, extra: Option<(u8, Modo)>) -> Result<(), Fallo> {
        let mut activas: Vec<(u8, Modo)> =
            self.salidas.iter().filter_map(|s| s.activa.as_ref().map(|a| (a.crtc, a.modo))).collect();
        activas.extend(extra);
        self.placa.consola().ancho_de_banda(&activas)
    }

    /// Una tubería que no use ninguna salida.
    pub fn tuberia_libre(&self, ocupadas: &[u8]) -> Option<u8> {
        (0..self.placa.chip.tuberias() as u8).find(|c| !ocupadas.contains(c))
    }

    /// El PLL para una salida, sabiendo los que usan las demás.
    fn elegir_pll(&self, i: usize, senal: u8, reloj_khz: u32) -> Result<u8, Fallo> {
        let camino = &self.salidas[i].camino;
        let en_uso: Vec<EnUso> = self
            .salidas
            .iter()
            .enumerate()
            .filter(|(n, _)| *n != i)
            .filter_map(|(_, s)| s.activa.as_ref())
            .map(|a| EnUso { pll: a.pll, dp: a.senal == modo_senal::DP, reloj_khz: a.modo.reloj_khz })
            .collect();
        pll::elegir(
            self.placa.chip,
            self.placa.dce,
            senal == modo_senal::DP,
            reloj_khz,
            camino.codificador,
            camino.enlace_b,
            &self.placa.relojes,
            &en_uso,
        )
        .ok_or_else(|| Fallo::nuevo(Causa::NoSoportado, "no queda un PLL libre para otra frecuencia de píxel"))
    }

    /// Apaga una salida y su tubería. Sigue aunque algo falle y dice el primer
    /// fallo.
    pub fn apagar(&mut self, i: usize) -> Result<(), Fallo> {
        let Some(a) = self.salidas.get_mut(i).and_then(|s| s.activa.take()) else { return Ok(()) };
        let camino = self.salidas[i].camino.clone();
        let (mmio, dce) = (self.placa.mmio.clone(), self.placa.dce);
        let mut fallos = Vec::new();
        planos::avisar_vsync(&mmio, dce, a.crtc, false);
        planos::puntero(&mmio, dce, a.crtc, None, 0, 0);
        if a.variable.is_some() {
            self.placa.consola().frecuencia_variable(a.crtc, None);
        }
        if let Some(hecha) = &a.hecha {
            if let Some(pata) = a.audio {
                audio::apagar(&mmio, dce, hecha.dig, pata);
            }
            if self.salidas[i].rama.is_some() {
                fallos.extend(self.apagar_rama(i).err());
            } else {
                let enlazado = self.placa.enlazado(&camino);
                fallos.extend(self.placa.consola().apagar(&camino, hecha, &enlazado).err());
            }
        }
        fallos.extend(self.placa.consola().suspender_tuberia(a.crtc).err());
        planos::quitar(&mmio, dce, a.crtc);
        let compartido = self.salidas.iter().any(|s| s.activa.as_ref().is_some_and(|o| o.pll == a.pll));
        if !compartido && a.pll != pll::NINGUNO {
            fallos.extend(self.placa.consola().parar_pll(a.crtc, &camino, a.senal, a.pll).err());
        }
        fallos.extend(self.repartir(None).err());
        match fallos.into_iter().next() {
            Some(f) => Err(f.en(&format!("apagar el conector {}", i + 1))),
            None => Ok(()),
        }
    }

    /// Enciende una salida apagada como dice `destino`.
    pub fn encender(&mut self, i: usize, mut destino: Activa) -> Result<(), Fallo> {
        let camino = self.salidas.get(i).ok_or_else(|| no_hay(i))?.camino.clone();
        let (mmio, dce, crtc) = (self.placa.mmio.clone(), self.placa.dce, destino.crtc);
        destino.pll = self.elegir_pll(i, destino.senal, destino.modo.reloj_khz)?;
        destino.heredada = false;
        destino.audio = None;
        let color = destino.color;
        let avi = if destino.senal == modo_senal::HDMI {
            let edid = self.edid_guardado(i).ok().and_then(|b| Edid::leer(&b).ok());
            destino.scdc = edid.as_ref().is_some_and(|e| e.cta.hdmi_forum.is_some_and(|f| f.scdc));
            Some(infoframe::avi_con(&destino.modo, edid.as_ref(), color.codificacion, color.colorimetria))
        } else {
            None
        };
        let varios = self.salidas[i].rama.is_some();
        let pedido = Encendido {
            camino: &camino,
            crtc,
            modo: destino.modo,
            senal: destino.senal,
            pll: destino.pll,
            color,
            scdc: destino.scdc,
            varios,
        };
        let resultado = self.preparar(&destino).and_then(|()| {
            if varios {
                self.encender_rama(i, &pedido)
            } else {
                self.placa.consola().encender(&pedido, &self.placa.enlazado(&camino))
            }
        });
        let hecha = match resultado {
            Ok(h) => h,
            Err(f) => {
                // La tubería a medias queda apagada.
                let _ = self.placa.consola().suspender_tuberia(crtc);
                return Err(f.en(&format!("encender el conector {} en {}×{}", i + 1, destino.modo.ancho, destino.modo.alto)));
            }
        };
        if let Some(avi) = &avi {
            audio::paquetes_hdmi(&mmio, dce, hecha.dig, avi);
            let hdr = color.hdr.map(|m| infoframe::hdr(Some(&m)));
            audio::metadatos_hdmi(&mmio, dce, hecha.dig, hdr.as_ref());
        } else if destino.senal == modo_senal::DP {
            let vsc = color.por_vsc().then(|| color.paquete_vsc());
            let hdr = color.hdr.map(|m| infoframe::hdr_dp(Some(&m)));
            audio::secundarios_dp(&mmio, dce, hecha.dig, vsc.as_ref(), hdr.as_ref());
        }
        destino.hecha = Some(hecha);
        if let Some(hz) = destino.variable {
            self.frecuencia_variable(i, &destino, Some(hz))?;
        }
        if destino.avisar || destino.marca.is_some() {
            planos::avisar_vsync(&mmio, dce, crtc, true);
        }
        self.salidas[i].activa = Some(destino);
        self.poner_puntero(i);
        Ok(())
    }

    /// La tubería con su imagen, su color y su parte del ancho de banda, antes
    /// de encender la salida.
    fn preparar(&mut self, a: &Activa) -> Result<(), Fallo> {
        let (mmio, dce, crtc) = (self.placa.mmio.clone(), self.placa.dce, a.crtc);
        self.placa.consola().preparar_tuberia(crtc)?;
        planos::cargar_gama(&mmio, dce, crtc, a.gama.as_ref());
        color::tuberia(&mmio, dce, crtc, &a.color);
        if let Some(s) = a.superficie {
            let vista = Vista { superficie: s, x: a.origen.0, y: a.origen.1 };
            planos::poner(&mmio, dce, crtc, &vista, &a.modo);
        }
        planos::saltar_tabla(&mmio, dce, crtc, a.superficie.as_ref(), a.gama.as_ref());
        self.repartir(Some((crtc, a.modo)))
    }

    /// Lleva una salida encendida a `nuevo` sin volver a encenderla: imagen,
    /// puntero, gama y frecuencia variable.
    pub fn actualizar(&mut self, i: usize, mut nuevo: Activa, ya: bool) -> Result<(), Fallo> {
        let Some(antes) = self.salidas.get(i).and_then(|s| s.activa.clone()) else {
            return Err(Fallo::nuevo(Causa::Argumento, format!("el conector {} no está encendido", i + 1)));
        };
        let (mmio, dce, crtc) = (self.placa.mmio.clone(), self.placa.dce, antes.crtc);
        nuevo.pll = antes.pll;
        nuevo.hecha = antes.hecha;
        nuevo.heredada = antes.heredada;
        nuevo.audio = antes.audio;
        if !misma_imagen(&antes, &nuevo) {
            let Some(s) = nuevo.superficie else {
                return Err(Fallo::nuevo(Causa::Argumento, "una pantalla encendida no se queda sin imagen"));
            };
            // Con la misma forma basta cambiar la dirección.
            let igual = antes.origen == nuevo.origen
                && !antes.heredada
                && antes.superficie.is_some_and(|a| (a.paso, a.ancho, a.alto, a.formato) == (s.paso, s.ancho, s.alto, s.formato));
            if igual {
                planos::voltear(&mmio, dce, crtc, s.direccion, ya);
            } else {
                let vista = Vista { superficie: s, x: nuevo.origen.0, y: nuevo.origen.1 };
                planos::poner(&mmio, dce, crtc, &vista, &nuevo.modo);
            }
        }
        nuevo.color = antes.color;
        nuevo.scdc = antes.scdc;
        if antes.gama != nuevo.gama {
            planos::cargar_gama(&mmio, dce, crtc, nuevo.gama.as_ref());
            color::tuberia(&mmio, dce, crtc, &nuevo.color);
        }
        planos::saltar_tabla(&mmio, dce, crtc, nuevo.superficie.as_ref(), nuevo.gama.as_ref());
        if antes.variable != nuevo.variable {
            self.frecuencia_variable(i, &nuevo, nuevo.variable)?;
        }
        self.salidas[i].activa = Some(nuevo);
        self.poner_puntero(i);
        Ok(())
    }

    /// Pone o quita la frecuencia variable: la tubería puede alargar el
    /// blanqueo y el monitor deja de mirar los tiempos del flujo principal.
    fn frecuencia_variable(&self, i: usize, a: &Activa, minimo_hz: Option<u32>) -> Result<(), Fallo> {
        let camino = &self.salidas[i].camino;
        let lineas = match minimo_hz {
            Some(hz) => {
                let largo = u64::from(a.modo.h_total) * u64::from(hz.max(1));
                let maximo = (u64::from(a.modo.reloj_khz) * 1000 / largo.max(1)).min(0x3fff) as u32;
                if maximo <= a.modo.v_total {
                    return Err(Fallo::nuevo(
                        Causa::NoSoportado,
                        format!("a {} Hz no queda margen para variar la frecuencia", a.modo.milihertz() / 1000),
                    ));
                }
                Some((a.modo.v_total, maximo))
            }
            None => None,
        };
        if let Some(mut aux) = self.placa.enlazado(camino).aux() {
            pantalla::enlace::variable(&mut aux, lineas.is_some()).con("DPCD: frecuencia variable")?;
        }
        self.placa.consola().frecuencia_variable(a.crtc, lineas);
        Ok(())
    }

    /// Escribe la forma del puntero en la copia que lee la tubería de la salida
    /// `i`, rellena de transparente hasta el lado que pide el hardware.
    pub fn escribir_cursor(&mut self, gmc: &mut Gmc, i: usize, filas: &[Vec<u8>]) -> Result<(), Fallo> {
        let Some(a) = self.salidas.get(i).and_then(|s| s.activa.as_ref()) else { return Ok(()) };
        let lado = planos::lado_cursor(self.placa.dce) as usize;
        let lugar = self.cursores.get_mut(usize::from(a.crtc)).ok_or_else(|| Fallo::protocolo("no existe esa tubería"))?;
        if lugar.is_none() {
            *lugar = Some(gmc.reservar_video((lado * lado * 4) as u64, 4096)?);
        }
        let Some(bloque) = lugar else { return Ok(()) };
        let Some(desde) = bloque.direccion.checked_sub(gmc.base_video) else { return Ok(()) };
        let mut linea = alloc::vec![0u8; lado * 4];
        for y in 0..lado {
            linea.fill(0);
            if let Some(fila) = filas.get(y) {
                let largo = fila.len().min(lado * 4);
                linea[..largo].copy_from_slice(&fila[..largo]);
            }
            gmc.escribir_video(desde + (y * lado * 4) as u64, &linea);
        }
        gmc.vaciar_hdp();
        Ok(())
    }

    /// La memoria de video de las copias del puntero se perdió.
    pub fn olvidar_cursores(&mut self) {
        for a in self.salidas.iter_mut().filter_map(|s| s.activa.as_mut()) {
            a.cursor = None;
        }
    }

    /// Pone, mueve o quita el puntero según el estado de la salida.
    pub fn poner_puntero(&self, i: usize) {
        let Some(a) = self.salidas.get(i).and_then(|s| s.activa.as_ref()) else { return };
        let lado = planos::lado_cursor(self.placa.dce);
        let bloque = self.cursores.get(usize::from(a.crtc)).and_then(Option::as_ref);
        let puntero = a.cursor.zip(bloque).map(|(c, b)| Puntero {
            direccion: b.direccion,
            ancho: lado,
            alto: lado,
            punta: c.punta,
        });
        planos::puntero(&self.placa.mmio, self.placa.dce, a.crtc, puntero.as_ref(), a.posicion.0, a.posicion.1);
    }

    /// Espera a que entre lo último programado en una salida.
    pub fn esperar_entrada(&self, i: usize) -> Result<(), Fallo> {
        let Some(a) = self.salidas.get(i).and_then(|s| s.activa.as_ref()) else { return Ok(()) };
        let (mmio, dce, crtc) = (&self.placa.mmio, self.placa.dce, a.crtc);
        if !espera::hasta(100_000, || !planos::pendiente(mmio, dce, crtc)) {
            return Err(Fallo::plazo("la imagen nueva no entró en dos cuadros"));
        }
        Ok(())
    }

    /// Si la tubería de una salida de verdad está sacando imagen.
    pub fn saliendo(&self, a: &Activa) -> bool {
        let (mmio, dce) = (&self.placa.mmio, self.placa.dce);
        let negro = mmio.leer(modo::base_crtc(dce, a.crtc) + reg::CRTC_BLANK_CONTROL) & reg::CRTC_BLANK_DATA_EN != 0;
        modo::encendida(mmio, dce, a.crtc) && !negro
    }
}

pub fn no_hay(i: usize) -> Fallo {
    Fallo::nuevo(Causa::Argumento, format!("no hay un conector {}", i + 1))
}
