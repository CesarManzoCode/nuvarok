//! Las tarjetas de sonido y sus códecs: qué aparatos son de este servicio, la
//! carga de sus módulos (en hilos aparte: el catálogo puede tardar), los códecs
//! que cuelgan de cada una, sus avisos y lo que aparece y se va.
//!
//! El servicio es el único que llama a una tarjeta y a sus códecs; los une él.
//! Los códecs se sueltan siempre antes que su tarjeta.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use administrador::{EntradaAparato, EventoAparato, RESINCRONIZADO, leer};
use biblioteca as nv;
use controlador::avisos::POR_APARATO;
use controlador::cargador::{Cargado, Modulos, Pedido, arrancar_aparte};
use controlador::fallo::Fallo as FalloControlador;
use controlador::familias::sonido::{CodecSonido, Componente, Hijo, Novedad, Sonido, TarjetaSonido};
use controlador::modulo::Familia;
use controlador::reglas::Identidad;
use controlador::{AparatoModulo, Avisos, Candidato};
use nv::interfaz::{Paquete, evento_aparato, modo_espera, senales};
use nv::sinc::Mutex;
use nv::tiempo::{Duracion, Instante};
use nv::{Error, Manija, eprintln};

use crate::fallo::Fallo;
use crate::servicio::{
    CLASE_MULTIMEDIA, CLAVE_APARATOS, CLAVE_COMPONENTES, CLAVE_LISTO, CLAVE_RETIRO, SUBCLASE_HDA, Servicio, usa,
};

/// Los módulos de controlador cargados en este proceso.
static MODULOS: Modulos = Modulos::nuevos();

/// Los que terminaron de arrancar (o no pudieron), con su número de componente.
pub type Listos = Arc<Mutex<Vec<(u32, Result<Cargado<Sonido>, FalloControlador>)>>>;

/// Tarjetas como mucho (el número viaja en un byte del protocolo).
const MAX_TARJETAS: usize = 32;
/// Avisos que se guardan de componentes que todavía se cargan.
const MAX_DIFERIDOS: usize = 64;

/// De dónde salió un códec: del módulo de la tarjeta o de uno propio.
pub enum Vivo {
    Incluido(Box<dyn CodecSonido>),
    Modulo(Cargado<Sonido>),
}

pub struct CodecSrv {
    /// En qué puerto de la tarjeta está.
    pub puerto: u32,
    pub componente: u32,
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
    /// Nombre, ruta, dirección e identificadores que da el administrador.
    pub nombre: String,
    pub ruta: String,
    pub direccion: u32,
    pub ids: (u16, u16),
    pub identidad: Identidad,
    // El orden importa: los códecs se sueltan antes que su tarjeta.
    pub codecs: Vec<Option<CodecSrv>>,
    driver: Option<Cargado<Sonido>>,
    vigia: Option<Manija>,
    /// Número de componente de la carga en curso o del controlador puesto.
    pub componente: u32,
    pub modulo: String,
    /// Los módulos que quedan por probar.
    candidatos: Vec<Candidato>,
    pub cargando: bool,
    /// Sin flujos: se le pidió que ahorre energía.
    pub ahorrando: bool,
}

impl TarjetaSrv {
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

/// Qué se está cargando.
pub enum Destino {
    Tarjeta(usize),
    /// El códec de un puerto; `tarjeta` es el componente de la suya al pedirlo.
    Codec { ci: usize, tarjeta: u32, puerto: u32 },
}

pub struct Carga {
    pub componente: u32,
    pub destino: Destino,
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

    // --- Aparatos -----------------------------------------------------------------------------

    pub fn tomar_controladores(&mut self) {
        if self.catalogo.is_none() {
            self.anotar_fallo(String::from("el mensaje inicial no trajo la conexión con el catálogo de controladores: no hay módulos de sonido que cargar"));
            return;
        }
        // Primero la suscripción: lo que aparezca mientras se lee la lista llega como aviso.
        let suscrito = self.admin.suscribir().and_then(|s| {
            self.puerto.observar(s.canal(), CLAVE_APARATOS, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)?;
            Ok(s)
        });
        match suscrito {
            Ok(s) => self.avisos_de_aparatos = Some(s),
            Err(e) => self.anotar_fallo(format!("no se pudo suscribir a los avisos de aparatos: {} ({:?}); no se verán los que aparezcan", e.nombre(), e)),
        }
        self.revisar_aparatos();
    }

    /// Carga el módulo de cada aparato de sonido de la lista del administrador
    /// que todavía no lo tenga.
    pub fn revisar_aparatos(&mut self) {
        let Some(catalogo) = self.catalogo.clone() else { return };
        let lista: Vec<EntradaAparato> = match self.admin.listar() {
            Ok((l, _)) => l,
            Err(e) => {
                self.anotar_fallo(format!("el administrador de aparatos no dio su lista: {:?} ({})", e, e.nombre()));
                return;
            }
        };
        self.proxima_revision = None;
        let mut alguno = false;
        for e in lista.iter().filter(|e| !e.desconocido()) {
            let nombre = String::from(e.nombre());
            let lugar = self.tarjetas.iter().position(|t| t.nombre == nombre);
            if lugar.is_some_and(|i| self.tarjetas[i].puesta() || self.tarjetas[i].cargando) {
                alguno = true;
                continue;
            }
            let candidatos = match catalogo.candidatos(&e.identidad()) {
                Ok(c) => c,
                Err(f) => {
                    if usa(e) {
                        self.anotar_fallo(format!("no se sabe qué controlador le toca a «{}»: {}; se vuelve a preguntar en 5 s", nombre, f));
                        self.proxima_revision = Some(Instante::ahora().mas(Duracion::desde_s(5)));
                    }
                    continue;
                }
            };
            if !usa(e) && candidatos.first().is_none_or(|c| c.familia != Sonido::NOMBRE) {
                continue;
            }
            alguno = true;
            let ids = (e.fabricante, e.aparato);
            let quien = format!("{} ({:04x}:{:04x}, {})", nombre, ids.0, ids.1, e.ruta());
            if e.retirado() {
                self.candidatos.push(format!("{}: retirado, no se toma", quien));
                continue;
            }
            let candidatos: Vec<Candidato> = candidatos.into_iter().filter(|c| c.familia == Sonido::NOMBRE).collect();
            if candidatos.is_empty() {
                self.candidatos.push(format!("{}: el catálogo no tiene controlador de sonido para él", quien));
                self.anotar_fallo(format!("{}: el catálogo no tiene controlador de sonido para él", quien));
                continue;
            }
            let ci = match lugar {
                Some(i) => i,
                None if self.tarjetas.len() >= MAX_TARJETAS => {
                    self.anotar_fallo(format!("{}: ya hay {} controladores; este no se toma", quien, MAX_TARJETAS));
                    continue;
                }
                None => {
                    self.tarjetas.push(TarjetaSrv {
                        nombre,
                        ruta: String::from(e.ruta()),
                        direccion: e.direccion,
                        ids,
                        identidad: e.identidad(),
                        codecs: Vec::new(),
                        driver: None,
                        vigia: None,
                        componente: u32::MAX,
                        modulo: String::new(),
                        candidatos: Vec::new(),
                        cargando: false,
                        ahorrando: false,
                    });
                    self.tarjetas.len() - 1
                }
            };
            self.tarjetas[ci].candidatos = candidatos;
            self.cargar_tarjeta(ci);
        }
        if !alguno && self.tarjetas.is_empty() {
            self.anotar_fallo(format!(
                "el administrador no lista ningún controlador de audio (clase {:#04x}, subclase {:#04x}) entre sus {} aparatos",
                CLASE_MULTIMEDIA,
                SUBCLASE_HDA,
                lista.len()
            ));
        }
    }

    /// Lo que necesita el módulo de un aparato. El día que el administrador
    /// entregue aparatos que no son PCI (I²C, SoundWire, USB, Bluetooth), es
    /// aquí donde se convierten en `AparatoModulo`.
    fn pedir_aparato(&mut self, ci: usize) -> Result<AparatoModulo, String> {
        let nombre = &self.tarjetas[ci].nombre;
        let aparato = self
            .admin
            .obtener(nombre)
            .map_err(|e| format!("el administrador no lo entregó: {:?} ({})", e, e.nombre()))?;
        let vigia = aparato
            .duplicar_igual()
            .and_then(|v| {
                self.puerto.observar(&v, CLAVE_RETIRO + ci as u64, senales::RETIRADO, modo_espera::NIVEL)?;
                Ok(v)
            });
        match vigia {
            Ok(v) => self.tarjetas[ci].vigia = Some(v),
            Err(e) => eprintln!("sonido: no se pudo vigilar el retiro del aparato: {} ({:?})", e.nombre(), e),
        }
        Ok(AparatoModulo::Pci(aparato))
    }

    /// Prueba el siguiente módulo de la tarjeta `ci`.
    fn cargar_tarjeta(&mut self, ci: usize) {
        if self.tarjetas[ci].candidatos.is_empty() {
            self.dejar_de_vigilar(ci);
            return;
        }
        let candidato = self.tarjetas[ci].candidatos.remove(0);
        let t = &self.tarjetas[ci];
        let quien = format!("{} ({:04x}:{:04x}, {})", t.nombre, t.ids.0, t.ids.1, t.ruta);
        let aparato = match self.pedir_aparato(ci) {
            Ok(a) => a,
            Err(texto) => {
                let texto = format!("{}: {}", quien, texto);
                self.candidatos.push(texto.clone());
                self.anotar_fallo(texto);
                return;
            }
        };
        let n = self.nuevo_componente();
        let t = &mut self.tarjetas[ci];
        t.componente = n;
        t.modulo = candidato.modulo.clone();
        let (nombre, identidad) = (t.nombre.clone(), t.identidad.clone());
        match self.arrancar(n, nombre, candidato, identidad, aparato) {
            Ok(()) => {
                self.tarjetas[ci].cargando = true;
                self.cargas.push(Carga { componente: n, destino: Destino::Tarjeta(ci) });
            }
            Err(f) => {
                let texto = format!("{}: no se pudo empezar a arrancar su controlador: {}", quien, f);
                self.candidatos.push(texto.clone());
                self.anotar_fallo(texto);
                self.dejar_de_vigilar(ci);
            }
        }
    }

    fn dejar_de_vigilar(&mut self, ci: usize) {
        if self.tarjetas[ci].vigia.take().is_some() {
            let _ = self.puerto.cancelar_espera(CLAVE_RETIRO + ci as u64);
        }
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

    /// Los módulos que terminaron de arrancar, o por qué no pudieron.
    pub fn atender_listos(&mut self) {
        let listos = core::mem::take(&mut *self.listos.tomar());
        for (n, resultado) in listos {
            let Some(i) = self.cargas.iter().position(|c| c.componente == n) else { continue };
            match self.cargas.remove(i).destino {
                Destino::Tarjeta(ci) => self.tarjeta_lista(ci, n, resultado),
                Destino::Codec { ci, tarjeta, puerto } => {
                    if self.tarjetas.get(ci).is_some_and(|t| t.componente == tarjeta && t.puesta()) {
                        self.codec_listo(ci, n, puerto, resultado);
                    }
                }
            }
        }
    }

    fn tarjeta_lista(&mut self, ci: usize, n: u32, resultado: Result<Cargado<Sonido>, FalloControlador>) {
        let t = &mut self.tarjetas[ci];
        // Se retiró mientras cargaba: se suelta.
        if t.componente != n {
            return;
        }
        t.cargando = false;
        let quien = format!("{} ({:04x}:{:04x}, {})", t.nombre, t.ids.0, t.ids.1, t.ruta);
        let resultado = resultado.and_then(|c| {
            if matches!(&*c, Componente::Codec(_)) {
                return Err(FalloControlador::no_soportado("un códec como controlador de un aparato PCI"));
            }
            Ok(c)
        });
        match resultado {
            Ok(c) => {
                t.driver = Some(c);
                let texto = format!("{}: tomado como controlador {} con el módulo «{}»", quien, ci, t.modulo);
                self.candidatos.push(texto);
                self.arrancar_tarjeta(ci);
                self.entregar_diferidos(n);
            }
            Err(f) => {
                self.diferidos.retain(|d| d.0 != n);
                let texto = format!("{}: no se pudo abrir: {}", quien, f);
                self.candidatos.push(texto.clone());
                self.anotar_fallo(texto);
                self.dejar_de_vigilar(ci);
                self.cargar_tarjeta(ci);
            }
        }
    }

    fn arrancar_tarjeta(&mut self, ci: usize) {
        let oye = self.energia.is_some();
        if let Some(m) = self.tarjetas[ci].mando_mut() {
            m.oir_energia(oye);
        }
        self.recoger_fallos(ci);
        self.tomar_hijos(ci);
        self.tomar_puertos_midi(ci);
        self.refrescar(ci);
    }

    // --- Códecs -------------------------------------------------------------------------------

    /// Une cada códec del bus de la tarjeta que todavía no lo esté: con su
    /// módulo si el catálogo tiene uno y, si no, con el que trae la tarjeta.
    pub fn tomar_hijos(&mut self, ci: usize) {
        let Some(m) = self.tarjetas[ci].mando_mut() else { return };
        let hijos = m.hijos();
        let tarjeta = self.tarjetas[ci].componente;
        for h in hijos {
            let puerto = h.puerto;
            let ya = self.tarjetas[ci].codecs.iter().flatten().any(|c| c.puerto == puerto)
                || self.cargas.iter().any(|c| matches!(c.destino, Destino::Codec { ci: i, puerto: p, .. } if i == ci && p == puerto));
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
                        Ok(()) => self.cargas.push(Carga { componente: n, destino: Destino::Codec { ci, tarjeta, puerto } }),
                        Err(f) => self.anotar_fallo(format!("{}: no se pudo empezar a arrancar su controlador: {}", nombre, f)),
                    }
                }
                None => self.incluir(ci, h),
            }
        }
        self.recoger_fallos(ci);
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
                self.tarjetas[ci].codecs.push(Some(CodecSrv { puerto, componente: n, amplificador, vivo: Vivo::Incluido(c) }));
                self.entregar_diferidos(n);
            }
            Err(f) => {
                let nombre = &self.tarjetas[ci].nombre;
                let texto = format!("{} códec {}: no se pudo recorrer: {}", nombre, puerto, f);
                self.anotar_fallo(texto);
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
        match resultado {
            Ok(c) => {
                let amplificador = matches!(&*c, Componente::Codec(x) if x.es_amplificador());
                self.tarjetas[ci].codecs.push(Some(CodecSrv { puerto, componente: n, amplificador, vivo: Vivo::Modulo(c) }));
                self.entregar_diferidos(n);
            }
            Err(f) => {
                self.diferidos.retain(|d| d.0 != n);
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

    fn componente(&self, n: u32) -> Option<(usize, Option<usize>)> {
        self.tarjetas.iter().enumerate().find_map(|(ci, t)| {
            if t.componente == n && t.puesta() {
                return Some((ci, None));
            }
            t.codecs.iter().position(|c| c.as_ref().is_some_and(|c| c.componente == n)).map(|k| (ci, Some(k)))
        })
    }

    fn entregar_diferidos(&mut self, n: u32) {
        let (suyos, demas): (Vec<_>, Vec<_>) = core::mem::take(&mut self.diferidos).into_iter().partition(|d| d.0 == n);
        self.diferidos = demas;
        for (n, numero, p) in suyos {
            self.atender_componente(n, numero, &p);
        }
    }

    /// Un aviso de un componente (su interrupción, una respuesta de su códec).
    pub fn atender_componente(&mut self, n: u32, numero: u32, p: &Paquete) {
        let Some((ci, codec)) = self.componente(n) else {
            // Todavía se está cargando: se entrega cuando esté puesto.
            if self.cargas.iter().any(|c| c.componente == n) && self.diferidos.len() < MAX_DIFERIDOS {
                self.diferidos.push((n, numero, *p));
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

    // --- Retiro y aparición -------------------------------------------------------------------

    /// Suelta la tarjeta `ci`: sus flujos quedan con la causa, sus puntos se van
    /// y se sueltan sus códecs y después ella.
    pub fn retirar_tarjeta(&mut self, ci: usize, motivo: &str) {
        let Some(t) = self.tarjetas.get(ci) else { return };
        if !t.puesta() && !t.cargando {
            return;
        }
        let nombre = t.nombre.clone();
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
        t.codecs.clear();
        t.driver = None;
        t.componente = u32::MAX;
        t.cargando = false;
        t.ahorrando = false;
        self.dejar_de_vigilar(ci);
        self.candidatos.push(format!("{}: se soltó: {}", nombre, motivo));
        eprintln!("sonido: {}: se soltó: {}", nombre, motivo);
        self.refrescar(ci);
    }

    /// La señal de retiro del aparato de la tarjeta `ci`.
    pub fn atender_retiro(&mut self, ci: usize) {
        self.retirar_tarjeta(ci, "se retiró");
        // Si ya no está en la lista o sigue retirado no hay nada que vigilar.
        if ci < self.tarjetas.len() {
            self.dejar_de_vigilar(ci);
        }
    }

    /// Lo que avisó el administrador: aparatos nuevos y los que volvieron.
    pub fn atender_aparatos(&mut self) {
        let mut revisar = false;
        loop {
            let leido = match &self.avisos_de_aparatos {
                Some(s) => s.canal().leer(),
                None => return,
            };
            let e = match leido {
                Ok(m) => match leer::<EventoAparato>(&m.datos) {
                    Ok(e) => e,
                    Err(_) => continue,
                },
                Err(Error::DebeEsperar) => break,
                Err(e) => {
                    self.anotar_fallo(format!("se perdieron los avisos de aparatos: {} ({:?}); no se verán los que aparezcan", e.nombre(), e));
                    let _ = self.puerto.cancelar_espera(CLAVE_APARATOS);
                    self.avisos_de_aparatos = None;
                    break;
                }
            };
            if e.evento == RESINCRONIZADO {
                revisar = true;
                continue;
            }
            if e.aparato.retirado() || e.aparato.desconocido() || e.aparato.nombre().is_empty() {
                continue;
            }
            let conocido = self.tarjetas.iter().any(|t| t.nombre == e.aparato.nombre());
            revisar |= !conocido || e.evento == evento_aparato::REGRESO;
        }
        if revisar {
            self.revisar_aparatos();
        }
    }
}
