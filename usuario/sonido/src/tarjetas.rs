//! Las tarjetas de sonido y sus códecs. Los aparatos (PCI, del ACPI o que
//! publica su bus: USB, I²C…) los toma el gestor común (`controlador::gestor`),
//! que arranca cada módulo en otro hilo sin detener al servicio; aquí se unen
//! las tarjetas con sus códecs (los de su bus y los sueltos que digan
//! `puerto_para`), se atienden sus avisos y lo que aparece y se va.
//!
//! El servicio es el único que llama a una tarjeta y a sus códecs; los une él.
//! Los códecs del bus de una tarjeta se sueltan siempre antes que ella.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::avisos::POR_APARATO;
use controlador::cargador::{Cargado, Modulos, Pedido, arrancar_aparte};
use controlador::fallo::Fallo as FalloControlador;
use controlador::familias::sonido::{CodecSonido, Componente, Hijo, Novedad, Sonido, TarjetaSonido};
use controlador::gestor::{Cambio, Nuevo, Politica};
use controlador::modulo::Familia;
use controlador::reglas::Identidad;
use controlador::{AparatoModulo, Avisos, Candidato};
use nv::interfaz::Paquete;
use nv::sinc::Mutex;
use nv::{Error, eprintln};

use crate::fallo::Fallo;
use crate::servicio::{CLASE_MULTIMEDIA, CLAVE_COMPONENTES, CLAVE_LISTO, SUBCLASE_HDA, Servicio, usa};

/// Los módulos de controlador cargados en este proceso.
pub static MODULOS: Modulos = Modulos::nuevos();

/// Las claves del gestor en el puerto, por encima de todas las demás.
pub const BASE_GESTOR: u64 = 1 << 50;
/// Una tarjeta que se retira se vuelve a pedir cada 2 s, 30 veces.
pub const REINTENTOS: Politica = Politica { primera_ms: 2_000, maxima_ms: 2_000, intentos: 30, desde_el_inicio: false };

/// Los códecs del bus de una tarjeta que terminaron de arrancar con su módulo (o
/// no pudieron), con su número de componente.
pub type Listos = Arc<Mutex<Vec<(u32, Result<Cargado<Sonido>, FalloControlador>)>>>;

/// Tarjetas como mucho (el número viaja en un byte del protocolo).
const MAX_TARJETAS: usize = 32;
/// Avisos que se guardan de componentes que todavía se cargan.
const MAX_DIFERIDOS: usize = 64;
/// Renglones del diario de aparatos (los del arranque se conservan).
const MAX_DIARIO: usize = 128;

/// Con qué se reconocen los avisos de un componente.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quien {
    /// Un códec del bus de una tarjeta, que arrancó el servicio.
    Hijo(u32),
    /// Lo que tomó el gestor: su identificador en él.
    Gestionado(u32),
}

/// De dónde salió un códec: del módulo de la tarjeta o de uno propio.
pub enum Vivo {
    Incluido(Box<dyn CodecSonido>),
    Modulo(Cargado<Sonido>),
}

pub struct CodecSrv {
    /// En qué puerto de la tarjeta está.
    pub puerto: u32,
    pub componente: Quien,
    pub amplificador: bool,
    vivo: Vivo,
}

impl CodecSrv {
    pub fn ver(&self) -> Option<&dyn CodecSonido> {
        match &self.vivo {
            Vivo::Incluido(c) => Some(&**c),
            Vivo::Modulo(m) => match &**m {
                Componente::Codec(c) => Some(&**c),
                Componente::Tarjeta(_) => None,
            },
        }
    }

    pub fn mando(&mut self) -> Option<&mut dyn CodecSonido> {
        match &mut self.vivo {
            Vivo::Incluido(c) => Some(&mut **c),
            Vivo::Modulo(m) => match &mut **m {
                Componente::Codec(c) => Some(&mut **c),
                Componente::Tarjeta(_) => None,
            },
        }
    }
}

pub struct TarjetaSrv {
    /// Nombre, ruta, dirección e identificadores PCI (0 en otros buses) que da
    /// el administrador.
    pub nombre: String,
    pub ruta: String,
    pub direccion: u32,
    pub ids: (u16, u16),
    // El orden importa: los códecs se sueltan antes que su tarjeta.
    pub codecs: Vec<Option<CodecSrv>>,
    driver: Option<Cargado<Sonido>>,
    /// Su aparato en el gestor, mientras lo tiene.
    pub gestion: Option<u32>,
    /// Número de esta puesta: la carga de un códec pedida a una anterior no se usa.
    turno: u32,
    pub modulo: String,
    /// Sin flujos: se le pidió que ahorre energía.
    pub ahorrando: bool,
    /// Llegó mientras el sistema dormía: se arma al despertar.
    pub por_armar: bool,
    /// Ya se volvió a enumerar buscando el códec de la gráfica.
    pub enumerada: bool,
}

impl TarjetaSrv {
    fn vacia(c: &Conocido) -> TarjetaSrv {
        TarjetaSrv {
            nombre: c.nombre.clone(),
            ruta: c.ruta.clone(),
            direccion: c.direccion,
            ids: c.ids,
            codecs: Vec::new(),
            driver: None,
            gestion: None,
            turno: 0,
            modulo: c.modulo.clone(),
            ahorrando: false,
            por_armar: false,
            enumerada: false,
        }
    }

    pub fn puesta(&self) -> bool {
        self.driver.is_some()
    }

    pub fn mando(&self) -> Option<&dyn TarjetaSonido> {
        match &**self.driver.as_ref()? {
            Componente::Tarjeta(t) => Some(&**t),
            Componente::Codec(_) => None,
        }
    }

    pub fn mando_mut(&mut self) -> Option<&mut dyn TarjetaSonido> {
        match &mut **self.driver.as_mut()? {
            Componente::Tarjeta(t) => Some(&mut **t),
            Componente::Codec(_) => None,
        }
    }

    pub fn codec(&mut self, k: usize) -> Option<&mut dyn CodecSonido> {
        self.codecs.get_mut(k)?.as_mut()?.mando()
    }

    pub fn amplificadores(&mut self) -> impl Iterator<Item = &mut dyn CodecSonido> {
        self.codecs.iter_mut().flatten().filter(|c| c.amplificador).filter_map(|c| c.mando())
    }
}

/// Un aparato de la familia que el gestor dio por nuevo.
pub struct Conocido {
    pub gid: u32,
    pub nombre: String,
    ruta: String,
    pub direccion: u32,
    ids: (u16, u16),
    identidad: Identidad,
    modulo: String,
    /// Lo último que dijo el gestor de él.
    pub ultimo: String,
}

/// Un códec del gestor que ninguna tarjeta tiene todavía.
pub struct Suelto {
    gid: u32,
    controlador: Cargado<Sonido>,
}

impl Suelto {
    pub fn mando(&mut self) -> &mut dyn controlador::familias::Comun {
        &mut *self.controlador
    }
}

/// El módulo de un códec del bus de una tarjeta que se está cargando.
pub struct Carga {
    componente: u32,
    pub ci: usize,
    /// El turno de su tarjeta al pedirlo.
    turno: u32,
    puerto: u32,
}

impl Servicio {
    fn nuevo_componente(&mut self) -> u32 {
        let n = self.siguiente_componente;
        self.siguiente_componente = n.wrapping_add(1);
        n
    }

    fn avisos_de(&self, componente: u32) -> Result<Avisos, FalloControlador> {
        Avisos::nuevos(&self.puerto, CLAVE_COMPONENTES + u64::from(componente) * u64::from(POR_APARATO))
    }

    fn diario_de_aparatos(&mut self, texto: String) {
        if self.candidatos.len() >= MAX_DIARIO {
            self.candidatos.remove(MAX_DIARIO / 2);
        }
        self.candidatos.push(texto);
    }

    // --- Aparatos -----------------------------------------------------------------------------

    /// Mira la lista del administrador y empieza a cargar lo que sea de sonido,
    /// sin esperar a que termine.
    pub fn descubrir(&mut self) {
        if self.catalogo.is_none() {
            self.anotar_fallo(String::from("el mensaje inicial no trajo la conexión con el catálogo de controladores: no hay módulos de sonido que cargar"));
        }
        let cambios = self.gestor.descubrir();
        self.aplicar(cambios);
        self.decir_lo_que_falta();
    }

    /// Lo que hay en la lista y se queda sin controlador porque el catálogo no
    /// lo tiene (si el catálogo no contestó, el gestor vuelve a preguntar).
    fn decir_lo_que_falta(&mut self) {
        if self.catalogo.is_none() || self.gestor.proximo_plazo() != i64::MAX {
            return;
        }
        let Some(admin) = self.gestor.administrador() else { return };
        let lista = match admin.listar() {
            Ok((l, _)) => l,
            Err(e) => {
                self.anotar_fallo(format!("el administrador de aparatos no dio su lista: {:?} ({})", e, e.nombre()));
                return;
            }
        };
        let faltan: Vec<String> = lista
            .iter()
            .filter(|e| usa(e) && !self.conocidos.iter().any(|c| c.nombre == e.nombre()))
            .map(|e| {
                let quien = format!("{} ({:04x}:{:04x}, {})", e.nombre(), e.fabricante, e.aparato, e.ruta());
                if e.retirado() {
                    format!("{}: retirado, no se toma", quien)
                } else {
                    format!("{}: el catálogo no tiene controlador de sonido para él", quien)
                }
            })
            .collect();
        if faltan.is_empty() && self.conocidos.is_empty() {
            self.anotar_fallo(format!(
                "el administrador no lista ningún controlador de audio (clase {:#04x}, subclase {:#04x}) entre sus {} aparatos",
                CLASE_MULTIMEDIA,
                SUBCLASE_HDA,
                lista.len()
            ));
        }
        for texto in faltan {
            self.diario_de_aparatos(texto.clone());
            self.anotar_fallo(texto);
        }
    }

    /// Los aparatos tomados que no tienen controlador en marcha ni cargándose,
    /// con lo último que se supo de ellos.
    pub fn sin_controlador(&self) -> Vec<String> {
        self.conocidos
            .iter()
            .filter(|c| {
                let tarjeta = self.tarjetas.iter().any(|t| {
                    (t.gestion == Some(c.gid) && t.puesta())
                        || t.codecs.iter().flatten().any(|k| k.componente == Quien::Gestionado(c.gid))
                });
                !tarjeta && !self.sueltos.iter().any(|s| s.gid == c.gid) && !self.gestor.arrancando(c.gid)
            })
            .map(|c| format!("«{}»: sin controlador en marcha: {}", c.nombre, c.ultimo))
            .collect()
    }

    /// `true` mientras algún módulo de sonido se esté cargando.
    pub fn hay_cargas(&self) -> bool {
        !self.cargas.is_empty() || self.conocidos.iter().any(|c| self.gestor.arrancando(c.gid))
    }

    /// Lo que dice el gestor que cambió.
    pub fn aplicar(&mut self, cambios: Vec<Cambio<Sonido>>) {
        for c in cambios {
            match c {
                Cambio::Nuevo(n) => self.adoptar(&n),
                Cambio::Arrancado { id, controlador, notas } => self.arrancado(id, controlador, notas),
                Cambio::Soltar { id } => self.soltar_gestionado(id, "se retiró"),
                Cambio::Quitado { id } => {
                    self.soltar_gestionado(id, "se quitó");
                    self.conocidos.retain(|c| c.gid != id);
                }
                Cambio::Nota { id, texto, .. } => self.nota(id, texto),
            }
        }
    }

    fn nota(&mut self, id: Option<u32>, texto: String) {
        match id.and_then(|id| self.conocidos.iter_mut().find(|c| c.gid == id)) {
            Some(c) => {
                c.ultimo = texto.clone();
                let texto = format!("{}: {}", c.nombre, texto);
                self.diario_de_aparatos(texto);
            }
            None => self.diario_de_aparatos(texto),
        }
    }

    fn adoptar(&mut self, n: &Nuevo) {
        let e = &n.entrada;
        let conocido = Conocido {
            gid: n.id,
            nombre: String::from(e.nombre()),
            ruta: String::from(e.ruta()),
            direccion: e.direccion,
            ids: (e.fabricante, e.aparato),
            identidad: n.identidad.clone(),
            modulo: n.candidato.modulo.clone(),
            ultimo: String::new(),
        };
        self.conocidos.retain(|c| c.nombre != conocido.nombre);
        // A una función PCI (siempre una tarjeta) se le aparta su número en el
        // orden de la lista, no en el que terminen de cargar.
        if e.es_pci() {
            let libre = self.tarjetas.iter().position(|t| t.nombre == conocido.nombre && !t.puesta());
            if let Some(i) = libre {
                self.tarjetas[i].gestion = Some(n.id);
            } else if self.tarjetas.len() < MAX_TARJETAS {
                let mut t = TarjetaSrv::vacia(&conocido);
                t.gestion = Some(n.id);
                self.tarjetas.push(t);
            }
        }
        let nombre = conocido.nombre.clone();
        self.conocidos.push(conocido);
        let cambios = self.gestor.adoptar(n, &nombre);
        self.aplicar(cambios);
    }

    /// Un módulo que arrancó el gestor terminó de cargarse.
    fn arrancado(&mut self, id: u32, controlador: Cargado<Sonido>, notas: Vec<String>) {
        for n in notas {
            self.nota(Some(id), n);
        }
        if !self.conocidos.iter().any(|c| c.gid == id) {
            return;
        }
        let es_tarjeta = matches!(&*controlador, Componente::Tarjeta(_));
        if es_tarjeta {
            self.poner_tarjeta(id, controlador);
        } else {
            self.unir_suelto(Suelto { gid: id, controlador });
        }
    }

    fn poner_tarjeta(&mut self, id: u32, controlador: Cargado<Sonido>) {
        let Some(c) = self.conocidos.iter().find(|c| c.gid == id) else { return };
        let quien = format!("{} ({:04x}:{:04x}, {})", c.nombre, c.ids.0, c.ids.1, c.ruta);
        let lugar = self
            .tarjetas
            .iter()
            .position(|t| t.gestion == Some(id))
            .or_else(|| self.tarjetas.iter().position(|t| t.nombre == c.nombre && !t.puesta()));
        let ci = match lugar {
            Some(i) => i,
            None if self.tarjetas.len() < MAX_TARJETAS => {
                self.tarjetas.push(TarjetaSrv::vacia(c));
                self.tarjetas.len() - 1
            }
            None => {
                let texto = format!("{}: ya hay {} controladores; este no se toma", quien, MAX_TARJETAS);
                self.gestor.descartar(id);
                self.diario_de_aparatos(texto.clone());
                self.anotar_fallo(texto);
                return;
            }
        };
        let (modulo, direccion, ids, ruta) = (c.modulo.clone(), c.direccion, c.ids, c.ruta.clone());
        let turno = self.nuevo_componente();
        let en_reposo = self.en_reposo;
        let t = &mut self.tarjetas[ci];
        // El mismo nombre puede volver como otro aparato.
        t.direccion = direccion;
        t.ids = ids;
        t.ruta = ruta;
        t.modulo = modulo.clone();
        t.turno = turno;
        t.gestion = Some(id);
        t.driver = Some(controlador);
        t.por_armar = en_reposo;
        self.diario_de_aparatos(format!("{}: tomado como controlador {} con el módulo «{}»", quien, ci, modulo));
        if !en_reposo {
            self.arrancar_tarjeta(ci);
            self.entregar_diferidos(Quien::Gestionado(id));
        }
    }

    /// Une a la tarjeta recién puesta sus códecs y muestra sus puntos.
    pub fn arrancar_tarjeta(&mut self, ci: usize) {
        let oye = self.energia.is_some();
        if let Some(m) = self.tarjetas[ci].mando_mut() {
            m.oir_energia(oye);
        }
        self.recoger_fallos(ci);
        self.tomar_hijos(ci);
        if let Some(m) = self.tarjetas[ci].mando_mut() {
            m.unidos();
        }
        self.recoger_fallos(ci);
        self.tomar_puertos_midi(ci);
        self.unir_sueltos(ci);
        self.refrescar(ci);
        self.buscar_codec_grafica(ci);
    }

    // --- Códecs -------------------------------------------------------------------------------

    /// Une cada códec del bus de la tarjeta que todavía no lo esté: con su
    /// módulo si el catálogo tiene uno y, si no, con el que trae la tarjeta.
    pub fn tomar_hijos(&mut self, ci: usize) {
        let Some(m) = self.tarjetas[ci].mando_mut() else { return };
        let hijos = m.hijos();
        let turno = self.tarjetas[ci].turno;
        for h in hijos {
            let puerto = h.puerto;
            let ya = self.tarjetas[ci].codecs.iter().flatten().any(|c| c.puerto == puerto && matches!(c.componente, Quien::Hijo(_)))
                || self.cargas.iter().any(|c| c.ci == ci && c.turno == turno && c.puerto == puerto);
            if ya {
                continue;
            }
            let candidato = self
                .catalogo
                .as_ref()
                .and_then(|c| c.candidatos(&h.identidad).ok())
                .and_then(|c| c.into_iter().find(|c| c.familia == Sonido::NOMBRE));
            match candidato {
                Some(candidato) => {
                    let n = self.nuevo_componente();
                    let nombre = format!("{} códec {}", self.tarjetas[ci].nombre, puerto);
                    match self.arrancar(n, nombre.clone(), candidato, h.identidad, h.aparato) {
                        Ok(()) => self.cargas.push(Carga { componente: n, ci, turno, puerto }),
                        Err(f) => self.anotar_fallo(format!("{}: no se pudo empezar a arrancar su controlador: {}", nombre, f)),
                    }
                }
                None => self.incluir(ci, h),
            }
        }
        self.recoger_fallos(ci);
    }

    fn arrancar(
        &mut self,
        n: u32,
        nombre: String,
        candidato: Candidato,
        identidad: Identidad,
        aparato: AparatoModulo,
    ) -> Result<(), FalloControlador> {
        let Some(catalogo) = self.catalogo.clone() else {
            return Err(FalloControlador::ausente("el catálogo de controladores"));
        };
        let avisos = self.avisos_de(n)?;
        let listo = Avisos::nuevos(&self.puerto, CLAVE_LISTO)?;
        let pedido = Pedido { nombre, candidato, identidad, aparato, avisos };
        let listos = Arc::clone(&self.listos);
        arrancar_aparte::<Sonido>(catalogo, &MODULOS, pedido, move |resultado| {
            listos.tomar().push((n, resultado));
            if let Err(f) = listo.avisar(0, [0; 4]) {
                eprintln!("sonido: no se pudo avisar que arrancó un controlador: {}", f);
            }
        })
    }

    /// El códec que trae la tarjeta para ese hijo.
    fn incluir(&mut self, ci: usize, hijo: Hijo) {
        let n = self.nuevo_componente();
        let puerto = hijo.puerto;
        let avisos = self.avisos_de(n);
        let Some(m) = self.tarjetas[ci].mando_mut() else { return };
        match avisos.and_then(|a| m.codec_incluido(hijo, a)) {
            Ok(c) => {
                let amplificador = c.es_amplificador();
                let componente = Quien::Hijo(n);
                self.tarjetas[ci].codecs.push(Some(CodecSrv { puerto, componente, amplificador, vivo: Vivo::Incluido(c) }));
                self.entregar_diferidos(componente);
            }
            Err(f) => {
                let nombre = &self.tarjetas[ci].nombre;
                let texto = format!("{} códec {}: no se pudo recorrer: {}", nombre, puerto, f);
                self.anotar_fallo(texto);
            }
        }
    }

    /// Los módulos de códecs que terminaron de arrancar, o por qué no pudieron.
    pub fn atender_listos(&mut self) {
        let listos = core::mem::take(&mut *self.listos.tomar());
        for (n, resultado) in listos {
            let Some(i) = self.cargas.iter().position(|c| c.componente == n) else { continue };
            let Carga { ci, turno, puerto, .. } = self.cargas.remove(i);
            if self.tarjetas.get(ci).is_some_and(|t| t.turno == turno && t.puesta()) {
                self.codec_listo(ci, n, puerto, resultado);
            }
        }
    }

    fn codec_listo(&mut self, ci: usize, n: u32, puerto: u32, resultado: Result<Cargado<Sonido>, FalloControlador>) {
        let resultado = resultado.and_then(|c| {
            if matches!(&*c, Componente::Tarjeta(_)) {
                return Err(FalloControlador::no_soportado("una tarjeta como controlador de un códec"));
            }
            Ok(c)
        });
        let componente = Quien::Hijo(n);
        match resultado {
            Ok(c) => {
                let amplificador = matches!(&*c, Componente::Codec(x) if x.es_amplificador());
                self.tarjetas[ci].codecs.push(Some(CodecSrv { puerto, componente, amplificador, vivo: Vivo::Modulo(c) }));
                self.entregar_diferidos(componente);
            }
            Err(f) => {
                self.diferidos.retain(|d| d.0 != componente);
                let texto = format!(
                    "{} códec {}: su controlador no arrancó (se usa el que trae la tarjeta): {}",
                    self.tarjetas[ci].nombre, puerto, f
                );
                self.anotar_fallo(texto);
                // El aparato se fue con el módulo: se le pide otro a la tarjeta.
                let hijo = self.tarjetas[ci].mando_mut().and_then(|m| m.hijos().into_iter().find(|h| h.puerto == puerto));
                if let Some(h) = hijo {
                    self.incluir(ci, h);
                }
            }
        }
        self.recoger_fallos(ci);
        self.refrescar(ci);
        self.buscar_codec_grafica(ci);
    }

    /// El puerto en que la tarjeta `ci` tiene cableado ese códec suelto.
    fn puerto_de_suelto(&self, ci: usize, gid: u32) -> Option<u32> {
        let identidad = &self.conocidos.iter().find(|c| c.gid == gid)?.identidad;
        self.tarjetas.get(ci)?.mando()?.puerto_para(identidad)
    }

    fn poner_suelto(&mut self, ci: usize, puerto: u32, s: Suelto) {
        let componente = Quien::Gestionado(s.gid);
        let amplificador = matches!(&*s.controlador, Componente::Codec(x) if x.es_amplificador());
        self.tarjetas[ci].codecs.push(Some(CodecSrv { puerto, componente, amplificador, vivo: Vivo::Modulo(s.controlador) }));
        self.entregar_diferidos(componente);
        self.recoger_fallos(ci);
    }

    /// Un códec del gestor: a la tarjeta que diga tenerlo cableado; si ninguna,
    /// espera a que llegue.
    fn unir_suelto(&mut self, s: Suelto) {
        let gid = s.gid;
        let lugar = (0..self.tarjetas.len()).find_map(|ci| Some((ci, self.puerto_de_suelto(ci, gid)?)));
        match lugar {
            Some((ci, puerto)) => {
                self.poner_suelto(ci, puerto, s);
                self.refrescar(ci);
            }
            None => {
                self.nota(Some(gid), String::from("códec en marcha: ninguna tarjeta lo tiene cableado todavía"));
                self.sueltos.push(s);
            }
        }
    }

    /// Los códecs sueltos que la tarjeta `ci` tiene cableados.
    fn unir_sueltos(&mut self, ci: usize) {
        for s in core::mem::take(&mut self.sueltos) {
            match self.puerto_de_suelto(ci, s.gid) {
                Some(puerto) => self.poner_suelto(ci, puerto, s),
                None => self.sueltos.push(s),
            }
        }
    }

    /// Anota lo que la tarjeta y sus códecs dicen que no salió bien.
    pub fn recoger_fallos(&mut self, ci: usize) {
        let Some(t) = self.tarjetas.get_mut(ci) else { return };
        let nombre = t.nombre.clone();
        let mut textos = Vec::new();
        if let Some(m) = t.mando_mut() {
            textos.extend(m.tomar_fallos().into_iter().map(|f| format!("{}: {}", nombre, f)));
        }
        for c in t.codecs.iter_mut().flatten() {
            let puerto = c.puerto;
            if let Some(m) = c.mando() {
                textos.extend(m.tomar_fallos().into_iter().map(|f| format!("{} códec {}: {}", nombre, puerto, f)));
            }
        }
        for t in textos {
            self.anotar_fallo(t);
        }
    }

    // --- Avisos -------------------------------------------------------------------------------

    /// Dónde está ese componente: la tarjeta y, si es un códec, cuál.
    fn componente(&self, quien: Quien) -> Option<(usize, Option<usize>)> {
        self.tarjetas.iter().enumerate().find_map(|(ci, t)| {
            if t.puesta() && t.gestion.map(Quien::Gestionado) == Some(quien) {
                return Some((ci, None));
            }
            t.codecs.iter().position(|c| c.as_ref().is_some_and(|c| c.componente == quien)).map(|k| (ci, Some(k)))
        })
    }

    fn entregar_diferidos(&mut self, quien: Quien) {
        let (suyos, demas): (Vec<_>, Vec<_>) = core::mem::take(&mut self.diferidos).into_iter().partition(|d| d.0 == quien);
        self.diferidos = demas;
        for (quien, numero, p) in suyos {
            self.atender_componente(quien, numero, &p);
        }
    }

    fn cargandose(&self, quien: Quien) -> bool {
        match quien {
            Quien::Hijo(n) => self.cargas.iter().any(|c| c.componente == n),
            Quien::Gestionado(id) => self.gestor.pendiente(id),
        }
    }

    /// Un aviso de un componente (su interrupción, una respuesta de su códec).
    pub fn atender_componente(&mut self, quien: Quien, numero: u32, p: &Paquete) {
        let Some((ci, codec)) = self.componente(quien) else {
            // Un códec que espera tarjeta atiende lo suyo sin ella.
            if let Quien::Gestionado(id) = quien
                && let Some(s) = self.sueltos.iter_mut().find(|s| s.gid == id)
            {
                if !self.en_reposo
                    && let Componente::Codec(c) = &mut *s.controlador
                {
                    c.atender(numero, p);
                }
                return;
            }
            // Todavía se está cargando: se entrega cuando esté puesto.
            if self.cargandose(quien) && self.diferidos.len() < MAX_DIFERIDOS {
                self.diferidos.push((quien, numero, *p));
            }
            return;
        };
        if self.en_reposo {
            // Entre SUSPENDIENDO y REANUDADO no se toca el hardware; la
            // interrupción se vuelve a pedir al reanudar.
            return;
        }
        let t = &mut self.tarjetas[ci];
        let novedades = match codec {
            None => t.mando_mut().map(|m| m.atender(numero, p)),
            Some(k) => t.codec(k).map(|m| m.atender(numero, p)),
        };
        self.aplicar_novedades(ci, novedades.unwrap_or_default());
    }

    /// Las tarjetas sin interrupción.
    pub fn sondear(&mut self) {
        if self.en_reposo {
            return;
        }
        for ci in 0..self.tarjetas.len() {
            let Some(m) = self.tarjetas[ci].mando_mut() else { continue };
            if m.necesita_sondeo() {
                let novedades = m.sondear();
                self.aplicar_novedades(ci, novedades);
            }
        }
    }

    pub fn hay_que_sondear(&self) -> bool {
        !self.en_reposo && self.tarjetas.iter().any(|t| t.mando().is_some_and(|m| m.necesita_sondeo()))
    }

    fn aplicar_novedades(&mut self, ci: usize, novedades: Vec<Novedad>) {
        if novedades.is_empty() {
            return;
        }
        let (mut puntos, mut hijos, mut fallo) = (false, false, false);
        for n in novedades {
            match n {
                Novedad::Puntos => puntos = true,
                Novedad::Hijos => hijos = true,
                Novedad::Midi(puerto) => self.recibir_midi(ci, puerto),
                // Los flujos se avanzan en cada vuelta.
                Novedad::Flujo(_) => {}
                Novedad::Fallo(t) => {
                    fallo = true;
                    let texto = format!("{}: {}", self.tarjetas[ci].nombre, t);
                    self.anotar_fallo(texto);
                }
            }
        }
        if hijos {
            self.tomar_hijos(ci);
        }
        self.recoger_fallos(ci);
        if puntos || hijos {
            self.refrescar(ci);
        }
        if fallo {
            self.comprobar_presencia(ci);
        }
    }

    /// Si la tarjeta dejó de responder, se suelta.
    pub fn comprobar_presencia(&mut self, ci: usize) {
        if self.tarjetas.get(ci).is_some_and(|t| t.mando().is_some_and(|m| m.ausente())) {
            self.retirar_tarjeta(ci, "dejó de responder");
        }
    }

    // --- Retiro -------------------------------------------------------------------------------

    /// Suelta la tarjeta `ci`: sus flujos quedan con la causa, sus puntos se van,
    /// se sueltan los códecs de su bus y después ella, y el gestor la vuelve a
    /// pedir.
    pub fn retirar_tarjeta(&mut self, ci: usize, motivo: &str) {
        if !self.tarjetas.get(ci).is_some_and(|t| t.puesta()) {
            return;
        }
        let nombre = self.tarjetas[ci].nombre.clone();
        for mi in (0..self.mezclas.len()).rev() {
            if self.mezclas[mi].tarjeta == ci {
                let f = Fallo::nuevo(Error::NoEncontrado, format!("el controlador {} {}", nombre, motivo));
                self.averiar_mezcla(mi, f);
            }
        }
        for k in (0..self.capturas.len()).rev() {
            if self.capturas[k].tarjeta == ci {
                let f = Fallo::nuevo(Error::NoEncontrado, format!("el controlador {} {}", nombre, motivo));
                self.averiar_captura(k, f);
            }
        }
        self.retirar_midi(ci);
        let t = &mut self.tarjetas[ci];
        // Los códecs sueltos no hablan por ella: siguen y esperan tarjeta.
        let mut sueltos = Vec::new();
        for c in core::mem::take(&mut t.codecs).into_iter().flatten() {
            if let (Quien::Gestionado(gid), Vivo::Modulo(controlador)) = (c.componente, c.vivo) {
                sueltos.push(Suelto { gid, controlador });
            }
        }
        t.driver = None;
        t.turno = u32::MAX;
        t.ahorrando = false;
        t.por_armar = false;
        let gestion = t.gestion.take();
        self.sueltos.append(&mut sueltos);
        self.diario_de_aparatos(format!("{}: se soltó: {}", nombre, motivo));
        eprintln!("sonido: {}: se soltó: {}", nombre, motivo);
        self.refrescar(ci);
        if let Some(id) = gestion
            && let Some(nota) = self.gestor.soltado(id)
        {
            self.aplicar(alloc::vec![nota]);
        }
    }

    /// El gestor dice que se suelte lo de su aparato `id`.
    fn soltar_gestionado(&mut self, id: u32, motivo: &str) {
        if let Some(ci) = self.tarjetas.iter().position(|t| t.gestion == Some(id) && t.puesta()) {
            self.retirar_tarjeta(ci, motivo);
            return;
        }
        self.diferidos.retain(|d| d.0 != Quien::Gestionado(id));
        self.sueltos.retain(|s| s.gid != id);
        for ci in 0..self.tarjetas.len() {
            let t = &mut self.tarjetas[ci];
            if t.gestion == Some(id) {
                t.gestion = None;
            }
            let quien = Quien::Gestionado(id);
            let Some(k) = t.codecs.iter().position(|c| c.as_ref().is_some_and(|c| c.componente == quien)) else { continue };
            // El lugar queda vacío: los puntos de los demás guardan el suyo.
            t.codecs[k] = None;
            self.refrescar(ci);
        }
        if let Some(nota) = self.gestor.soltado(id) {
            self.aplicar(alloc::vec![nota]);
        }
    }
}
