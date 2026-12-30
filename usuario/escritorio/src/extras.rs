//! Las pantallas que no son la principal: cada una con su modo, su escala, su giro,
//! su color y sus dos superficies, en la gráfica que tenga el monitor. Lo que se
//! dibuja pasa a su superficie con la gráfica que lo compuso o, si es otra, con el
//! procesador: así una puede mostrar lo que otra no alcanza a ver.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use biblioteca as nv;
use entorno::pantallas::{ModoPedido, Preferencia};
use nv::tiempo::{Duracion, Instante};
use video::cliente::{Cliente, ErrorVideo, Superficie};
use video::edid::Edid;
use video::interfaz::{CambioPantalla, CambioPlano, Colorimetria, Encender, Gama, MetadatosHdr, Modo, Senal, Transferencia};
use video::protocolo::formato;
use video::protocolo::varias::{GraficaRed, PantallaRed, cuando, es, puede};

use crate::compositor::Compositor;
use crate::dano::Danos;
use crate::estilo::Estilo;
use crate::medida::EnVuelo;
use crate::gestor::ClaveVista;
use crate::pantalla::{curva_de_gama, dice};
use crate::tono::{BLANCO, Matiz, Paso, Pq, Tono};

/// Cuánto se espera el aviso de que un cuadro entró antes de seguir sin él.
pub const PLAZO_ENTRO: Duracion = Duracion::desde_ms(500);
/// Cuadros seguidos sin poder mostrarse con que se deja una pantalla.
const FALLOS: u32 = 3;
/// Bit de las curvas del EDID para ST 2084.
const CURVA_PQ: u8 = 4;

/// El modo que toca: el pedido si el monitor lo tiene, y si no el que prefiere.
/// El segundo dice si es el pedido (o no se pidió).
pub fn escoger(modos: &[Modo], pedido: Option<ModoPedido>) -> Option<(Modo, bool)> {
    let hallado = pedido.and_then(|(ancho, alto, ritmo)| {
        let distancia = |m: &Modo| m.milihertz().abs_diff(ritmo.saturating_mul(1000));
        modos
            .iter()
            .filter(|m| (m.ancho, m.alto) == (ancho, alto) && !m.entrelazado && distancia(m) < 1500)
            .min_by_key(|m| distancia(m))
    });
    if let Some(m) = hallado {
        return Some((*m, true));
    }
    let suyo = modos.iter().find(|m| m.preferido).or_else(|| modos.iter().find(|m| !m.entrelazado)).or(modos.first());
    suyo.map(|m| (*m, pedido.is_none()))
}

/// Con qué señal, formato y color se enciende una pantalla.
pub struct Color {
    pub formato: u32,
    pub senal: Encender,
    pub hdr: bool,
}

/// Lo que se pidió hasta donde lleguen la gráfica y el monitor, y qué no se pudo.
pub fn color(video: &Cliente, g: &GraficaRed, conector: u32, modo: Modo, p: &Preferencia) -> (Color, Vec<String>) {
    let mut avisos = Vec::new();
    let mut senal = Encender { modo, ..Encender::default() };
    let diez = g.formatos & 1 << formato::XRGB2101010 != 0;
    let mut hdr = false;
    if p.hdr {
        let del_monitor = || -> Result<bool, String> {
            let e = video.edid_de(g.id, conector).map_err(|e| dice("EDID", e))?;
            let e = Edid::leer(&e).map_err(|e| format!("el EDID no se entiende: {}", e))?;
            Ok(e.cta.hdr.is_some_and(|h| h.curvas & CURVA_PQ != 0))
        };
        match del_monitor() {
            _ if !g.puede(puede::HDR) || !diez => avisos.push(format!("{}: la gráfica no muestra HDR", p.nombre)),
            Ok(true) => hdr = true,
            Ok(false) => avisos.push(format!("{}: el monitor no declara HDR con la curva PQ", p.nombre)),
            Err(e) => avisos.push(format!("{}: sin HDR: {}", p.nombre, e)),
        }
    }
    if p.bits > g.bits.max(8) {
        avisos.push(format!("{}: la gráfica llega a {} bits por color, no a {}", p.nombre, g.bits.max(8), p.bits));
    }
    senal.bits = p.bits.min(g.bits.max(8)) as u8;
    if hdr {
        senal.bits = senal.bits.max(10);
        senal.colorimetria = Colorimetria::Bt2020;
        // Los primarios y el blanco de BT.2020; lo que no se sabe va en 0.
        senal.hdr = Some(MetadatosHdr {
            transferencia: Transferencia::Pq,
            primarios: [(35400, 14600), (8500, 39850), (6550, 2300)],
            blanco: (15635, 16450),
            luminancia_maxima: 0,
            luminancia_minima: 0,
            maximo_contenido: BLANCO as u16,
            maximo_promedio: BLANCO as u16,
        });
    }
    let formato = if hdr || (senal.bits >= 10 && diez) { formato::XRGB2101010 } else { formato::XRGB8888 };
    (Color { formato, senal, hdr }, avisos)
}

/// El tono de una pantalla. En HDR el brillo es el del blanco y la gama no aplica.
/// Sin tabla en la gráfica (`entradas` = 0) el brillo y la gama se hacen aquí.
pub fn tono(formato: u32, hdr: bool, entradas: u32, m: Matiz) -> Tono {
    if hdr {
        return Tono::Hdr(Box::new(Pq::nuevo(BLANCO * m.brillo.clamp(5, 100) / 100, m.canales)));
    }
    if formato == formato::XRGB2101010 {
        return Tono::Diez;
    }
    if entradas != 0 || m == Matiz::NEUTRO {
        return Tono::Igual;
    }
    let mut t = Box::new([[0u8; 256]; 3]);
    for (i, v) in curva_de_gama(m.brillo, m.gama, 256).into_iter().enumerate() {
        for (k, canal) in t.iter_mut().enumerate() {
            canal[i] = (m.canal(v, k) >> 8) as u8;
        }
    }
    Tono::Curva(t)
}

/// La tabla de la gráfica para ese matiz; `None` es la identidad.
fn tabla(m: Matiz, entradas: u32) -> Option<Gama> {
    (m != Matiz::NEUTRO).then(|| {
        let c = curva_de_gama(m.brillo, m.gama, entradas as usize);
        let canal = |k: usize| c.iter().map(|v| m.canal(*v, k)).collect::<Vec<u16>>();
        Gama { rojo: canal(0), verde: canal(1), azul: canal(2) }
    })
}

/// Un cuadro pedido que todavía no se sabe a la vista.
struct Espera {
    /// La marca de su aviso, si la gráfica avisa.
    marca: Option<u64>,
    hasta: Instante,
}

pub struct Extra {
    pub clave: ClaveVista,
    pub nombre: String,
    pub compositor: Compositor,
    preferencia: Preferencia,
    modo: Modo,
    paso: Paso,
    color: Color,
    con_aviso: bool,
    /// Frecuencia variable, si se pidió y la gráfica la tiene.
    variable: bool,
    con_brillo: bool,
    entradas: u32,
    superficies: Vec<Superficie>,
    /// Lo que le falta a cada superficie, en puntos de lo compuesto.
    pendientes: [Danos; 2],
    oculta: usize,
    encendida: bool,
    espera: Option<Espera>,
    /// El cuadro que se mide y cuándo quedó a la vista el anterior.
    midiendo: Option<EnVuelo>,
    ultimo: i64,
    matiz: Matiz,
    /// Falta decirle a la gráfica el brillo y la gama.
    gama_pendiente: bool,
    fallos: u32,
}

impl Extra {
    /// Prepara la pantalla sin encenderla: se enciende con el primer cuadro.
    pub fn nueva(video: &Cliente, g: &GraficaRed, p: &PantallaRed, pref: &Preferencia, estilo: &Estilo) -> Result<(Extra, Vec<String>), String> {
        let modos = video.modos_de(p.grafica, p.conector).map_err(|e| format!("{}: {}", p.nombre(), dice("MODOS", e)))?;
        let (modo, es_el_pedido) =
            escoger(&modos, pref.modo).ok_or_else(|| format!("{}: el monitor no declara ningún modo", p.nombre()))?;
        let (color, mut avisos) = color(video, g, p.conector, modo, pref);
        if !es_el_pedido && let Some((ancho, alto, ritmo)) = pref.modo {
            avisos.push(format!("{} no tiene {}×{} a {} Hz: queda en {}×{}", p.nombre(), ancho, alto, ritmo, modo.ancho, modo.alto));
        }
        let variable = pref.variable && g.puede(puede::VARIABLE);
        if pref.variable && !variable {
            avisos.push(format!("{}: la gráfica no tiene frecuencia variable", p.nombre()));
        }
        let medidas = (modo.ancho as i32, modo.alto as i32);
        let con_brillo = p.es(es::CON_BRILLO);
        let matiz = Matiz { brillo: estilo.brillo, gama: estilo.gama, canales: [65536; 3] };
        let aqui = if con_brillo { Matiz { brillo: 100, ..matiz } } else { matiz };
        let paso = Paso::nuevo(medidas, pref.escala, pref.giro, tono(color.formato, color.hdr, g.gama, aqui));
        let (ancho, alto) = paso.tamano();
        let compositor = Compositor::nuevo(ancho, alto, estilo).ok_or_else(|| format!("{}: no hay memoria para componer {}×{}", p.nombre(), ancho, alto))?;
        let mut superficies = Vec::new();
        for _ in 0..2 {
            match video.crear_superficie_en(p.grafica, modo.ancho, modo.alto, color.formato, false) {
                Ok(s) => superficies.push(s),
                Err(e) => {
                    superficies.into_iter().for_each(|s| drop(video.destruir(s)));
                    return Err(format!("{}: {}", p.nombre(), dice("CREAR_SUPERFICIE", e)));
                }
            }
        }
        let mut e = Extra {
            clave: (p.grafica, p.conector),
            nombre: String::from(p.nombre()),
            compositor,
            preferencia: pref.clone(),
            modo,
            paso,
            color,
            con_aviso: g.puede(puede::CON_AVISO),
            variable,
            con_brillo,
            entradas: g.gama,
            superficies,
            pendientes: Default::default(),
            oculta: 0,
            encendida: false,
            espera: None,
            midiendo: None,
            ultimo: 0,
            matiz,
            gama_pendiente: true,
            fallos: 0,
        };
        e.repintar();
        Ok((e, avisos))
    }

    /// Lo que mide en el plano.
    pub fn tamano(&self) -> (i32, i32) {
        self.paso.tamano()
    }

    /// Si se hizo con esas preferencias.
    pub fn sirve(&self, pref: &Preferencia) -> bool {
        let mismo_sitio = Preferencia { lugar: self.preferencia.lugar, nombre: self.preferencia.nombre.clone(), ..pref.clone() };
        mismo_sitio == self.preferencia
    }

    pub fn repintar(&mut self) {
        let (ancho, alto) = self.tamano();
        for p in &mut self.pendientes {
            *p = Danos::nuevos(ancho, alto);
            p.todo();
        }
    }

    /// Si se le puede mandar otro cuadro.
    pub fn libre(&mut self) -> bool {
        if self.espera.as_ref().is_some_and(|e| e.hasta.vencido()) {
            self.espera = None;
            self.visto();
        }
        self.espera.is_none()
    }

    /// Mide el cuadro que se acaba de presentar, hasta que quede a la vista.
    pub fn medir(&mut self, v: Option<EnVuelo>) {
        self.midiendo = v;
        if self.espera.is_none() {
            self.visto();
        }
    }

    fn visto(&mut self) {
        if let Some(v) = self.midiendo.take() {
            v.a_la_vista(&mut self.ultimo);
        }
    }

    /// ns entre dos cuadros del monitor.
    pub fn periodo_ns(&self) -> u64 {
        1_000_000_000_000 / u64::from(self.modo.milihertz().max(1_000))
    }

    /// Hasta cuándo espera, si espera.
    pub fn hasta(&self) -> Option<Instante> {
        self.espera.as_ref().map(|e| e.hasta)
    }

    /// Entró el cuadro de esa marca.
    pub fn entro(&mut self, marca: u64) {
        if self.espera.as_ref().is_some_and(|e| e.marca == Some(marca)) {
            self.espera = None;
            self.visto();
        }
    }

    /// Cambian el brillo, la gama o la temperatura. `true` si hay que volver a dibujarla.
    pub fn matizar(&mut self, m: Matiz) -> bool {
        if self.matiz == m {
            return false;
        }
        self.matiz = m;
        self.gama_pendiente = true;
        self.paso.tono = tono(self.color.formato, self.color.hdr, self.entradas, self.aqui());
        self.repintar();
        true
    }

    /// Lo que del matiz no hace el propio panel.
    fn aqui(&self) -> Matiz {
        if self.con_brillo { Matiz { brillo: 100, ..self.matiz } } else { self.matiz }
    }

    /// Lleva lo compuesto a la superficie que no se ve y la pide a la vista. `Err` con
    /// `true` si ya falló demasiadas veces.
    pub fn presentar(&mut self, video: &Cliente, danos: &Danos, marca: u64, oye: bool) -> Result<(), (String, bool)> {
        for p in &mut self.pendientes {
            p.sumar(danos);
        }
        let i = self.oculta;
        match self.compositor.entregar(&self.superficies[i], Some(&self.paso), self.pendientes[i].zonas()) {
            Ok(true) => {}
            Ok(false) => self.paso.pasar(&self.superficies[i], self.compositor.pixeles(), self.pendientes[i].zonas()),
            // El cuadro que sigue lo hace el procesador.
            Err(e) => {
                self.repintar();
                return Err((e, false));
            }
        }
        let s = &self.superficies[i];
        let (grafica, conector) = self.clave;
        let mut cambio = CambioPantalla { planos: alloc::vec![CambioPlano::imagen(s.id())], ..CambioPantalla::de(conector) };
        let enciende = !self.encendida;
        if enciende {
            cambio.senal = Some(Senal::Encender(Box::new(self.color.senal.clone())));
            cambio.variable = self.variable.then_some(true);
        }
        // Con HDR la curva ya va en los puntos.
        if (self.gama_pendiente || enciende) && self.entradas != 0 && !self.color.hdr {
            cambio.gama = Some(tabla(self.aqui(), self.entradas));
        }
        let avisa = self.con_aviso && oye && !enciende;
        let hecho = video.cambiar(&[(grafica, cambio)], if avisa { cuando::CON_AVISO } else { cuando::AHORA }, marca);
        if let Err(e) = hecho {
            return Err(self.fallo(e));
        }
        if (self.gama_pendiente || enciende) && self.con_brillo {
            let valor = (self.matiz.brillo.min(100) * 65535 / 100) as u16;
            if let Err(e) = video.fijar_brillo(grafica, conector, valor) {
                nv::eprintln!("escritorio: {}: {}", self.nombre, dice("BRILLO", e));
            }
        }
        self.gama_pendiente = false;
        self.encendida = true;
        self.fallos = 0;
        self.pendientes[i].limpiar();
        self.oculta = 1 - i;
        // Sin aviso se deja pasar un cuadro: la otra superficie puede estar a la vista.
        let cuadro = Duracion::desde_us(1_000_000_000 / u64::from(self.modo.milihertz().max(1_000)));
        let hasta = Instante::ahora().mas(if avisa { PLAZO_ENTRO } else { cuadro });
        self.espera = Some(Espera { marca: avisa.then_some(marca), hasta });
        Ok(())
    }

    fn fallo(&mut self, e: ErrorVideo) -> (String, bool) {
        self.fallos += 1;
        self.repintar();
        self.espera = Some(Espera { marca: None, hasta: Instante::ahora().mas(PLAZO_ENTRO) });
        (format!("{}: {}", self.nombre, dice("CAMBIAR", e)), self.fallos >= FALLOS)
    }

    /// Deja el monitor sin señal; el siguiente cuadro lo vuelve a encender.
    pub fn sin_imagen(&mut self, video: &Cliente) {
        let (grafica, conector) = self.clave;
        if core::mem::take(&mut self.encendida) {
            let cambio = CambioPantalla { senal: Some(Senal::Apagar), ..CambioPantalla::de(conector) };
            if let Err(e) = video.cambiar(&[(grafica, cambio)], cuando::AHORA, 0) {
                nv::eprintln!("escritorio: {}: {}", self.nombre, dice("CAMBIAR para apagarla", e));
            }
        }
        self.espera = None;
        self.repintar();
    }

    /// La apaga y suelta lo suyo.
    pub fn apagar(mut self, video: &Cliente) {
        self.sin_imagen(video);
        for s in self.superficies {
            if let Some(t) = self.compositor.taller() {
                t.borrow_mut().olvidar(s.id());
            }
            let _ = video.destruir(s);
        }
    }
}
