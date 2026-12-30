//! El gestor de ventanas de X: un cliente de X11 por el extremo propio del
//! socket de `-wm`. Nunca espera una respuesta: cada petición que la tiene
//! deja anotado qué hacer con ella, porque Xwayland puede estar esperando a
//! este mismo hilo.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::string::String;
use alloc::sync::Weak;
use alloc::vec::Vec;

use biblioteca as nv;
use entorno::ventanas::{Suceso as DelEscritorio, cambio, estado};
use nv::eprintln;

use super::super::servidor::Servidor;
use super::super::superficie::Papel;
use super::super::ventanas::VentanaX;
use super::cable::{self, Bienvenida, Peticion, Suceso, Vista, mascara, pide, predefinido, suceso};
use super::seleccion::Selecciones;
use super::xim::Xim;
use crate::errno::Errno;
use crate::espera::{Avisable, ev};
use crate::red::ConexionInterna;

const MAXIMO_VENTANAS: usize = 4096;
/// Lo que se guarda sin poder escribir antes de dar por perdido a Xwayland.
const MAXIMO_SALIDA: usize = 32 << 20;
const MAXIMO_ESPERAS: usize = 60_000;
/// Palabras de 32 bits que se piden de una propiedad de una ventana.
const LARGO_PROPIEDAD: u32 = 4096;

macro_rules! atomos {
    ($($n:ident = $t:expr,)*) => {
        #[derive(Clone, Copy, Debug, Default)]
        pub struct Atomos { $(pub $n: u32,)* }
        const NOMBRES: &[&str] = &[$($t,)*];
        impl Atomos {
            fn poner(&mut self, i: usize, v: u32) {
                let campos = [$(&mut self.$n,)*];
                if let Some(c) = campos.into_iter().nth(i) {
                    *c = v;
                }
            }
        }
    };
}

atomos! {
    wm_s0 = "WM_S0",
    cm_s0 = "_NET_WM_CM_S0",
    wm_protocols = "WM_PROTOCOLS",
    delete_window = "WM_DELETE_WINDOW",
    take_focus = "WM_TAKE_FOCUS",
    wm_state = "WM_STATE",
    wm_change_state = "WM_CHANGE_STATE",
    surface_serial = "WL_SURFACE_SERIAL",
    surface_id = "WL_SURFACE_ID",
    utf8 = "UTF8_STRING",
    text = "TEXT",
    motif = "_MOTIF_WM_HINTS",
    net_supported = "_NET_SUPPORTED",
    net_check = "_NET_SUPPORTING_WM_CHECK",
    net_name = "_NET_WM_NAME",
    net_type = "_NET_WM_WINDOW_TYPE",
    type_dialog = "_NET_WM_WINDOW_TYPE_DIALOG",
    type_utility = "_NET_WM_WINDOW_TYPE_UTILITY",
    type_toolbar = "_NET_WM_WINDOW_TYPE_TOOLBAR",
    type_splash = "_NET_WM_WINDOW_TYPE_SPLASH",
    type_menu = "_NET_WM_WINDOW_TYPE_MENU",
    type_normal = "_NET_WM_WINDOW_TYPE_NORMAL",
    net_state = "_NET_WM_STATE",
    state_fullscreen = "_NET_WM_STATE_FULLSCREEN",
    state_max_vert = "_NET_WM_STATE_MAXIMIZED_VERT",
    state_max_horz = "_NET_WM_STATE_MAXIMIZED_HORZ",
    state_hidden = "_NET_WM_STATE_HIDDEN",
    state_attention = "_NET_WM_STATE_DEMANDS_ATTENTION",
    state_modal = "_NET_WM_STATE_MODAL",
    state_focused = "_NET_WM_STATE_FOCUSED",
    net_client_list = "_NET_CLIENT_LIST",
    net_stacking = "_NET_CLIENT_LIST_STACKING",
    net_active = "_NET_ACTIVE_WINDOW",
    net_workarea = "_NET_WORKAREA",
    net_geometry = "_NET_DESKTOP_GEOMETRY",
    net_viewport = "_NET_DESKTOP_VIEWPORT",
    net_desktops = "_NET_NUMBER_OF_DESKTOPS",
    net_desktop = "_NET_CURRENT_DESKTOP",
    net_close = "_NET_CLOSE_WINDOW",
    net_moveresize = "_NET_WM_MOVERESIZE",
    net_extents = "_NET_FRAME_EXTENTS",
    net_request_extents = "_NET_REQUEST_FRAME_EXTENTS",
    clipboard = "CLIPBOARD",
    targets = "TARGETS",
    timestamp = "TIMESTAMP",
    incr = "INCR",
    traspaso = "_NUVAROK_SELECCION",
    xim_servidores = "XIM_SERVERS",
    xim_servidor = "@server=nuvarok",
    locales = "LOCALES",
    transport = "TRANSPORT",
    xim_xconnect = "_XIM_XCONNECT",
    xim_protocol = "_XIM_PROTOCOL",
    xim_moredata = "_XIM_MOREDATA",
    xim_dato0 = "_NUVAROK_XIM0",
    xim_dato1 = "_NUVAROK_XIM1",
    xim_dato2 = "_NUVAROK_XIM2",
    xim_dato3 = "_NUVAROK_XIM3",
    hora = "_NUVAROK_HORA",
}

/// Bits de lo que una ventana pide o tiene (`_NET_WM_STATE`).
mod de {
    pub const COMPLETA: u32 = 1;
    pub const MAX_VERT: u32 = 2;
    pub const MAX_HORZ: u32 = 4;
    pub const OCULTA: u32 = 8;
    pub const ATENCION: u32 = 16;
    pub const MODAL: u32 = 32;
}

#[derive(Default)]
pub struct DeX {
    /// Override-redirect: menús y avisos, sin marco y donde ella diga.
    libre: bool,
    mapeada: bool,
    x: i32,
    y: i32,
    ancho: u32,
    alto: u32,
    /// `WL_SURFACE_SERIAL` (0 = todavía no) y, en un Xwayland viejo, el número
    /// de la superficie.
    serie: u64,
    numero_superficie: u32,
    /// La superficie con la que ya se mostró (o se intentó).
    superficie: Option<u32>,
    titulo_net: String,
    titulo_wm: String,
    clase: String,
    madre: u32,
    borra: bool,
    toma_foco: bool,
    /// `WM_HINTS`: no quiere que se le dé el foco.
    sin_foco: bool,
    empieza_minimizada: bool,
    fija: bool,
    tipos: Vec<u32>,
    sin_marco: bool,
    estados: u32,
}

/// Qué hacer con la respuesta de una petición.
pub enum Espera {
    Atomo(usize),
    /// `true` = XFIXES.
    Extension(bool),
    /// Solo ordena: no interesa lo que diga.
    Nada,
    Propiedad(u32, u32),
    Arbol,
    Atributos(u32),
    Geometria(u32),
    /// La propiedad de un traspaso de selección que llega (la ventana).
    Traspaso(u32),
    /// Mensajes del método de entrada dejados en una propiedad (la ventana).
    Xim(u32),
    /// El nombre de un tipo que ofrece una selección: cuál, turno, átomo y si es
    /// el último.
    Destino(usize, u32, u32, bool),
    /// El átomo de un tipo que se va a ofrecer: cuál, turno, el tipo y si es el
    /// último.
    Ofrecido(usize, u32, String, bool),
}

/// La conexión con el servidor de X.
pub struct Cable {
    extremo: ConexionInterna,
    inscripcion: u64,
    entrada: Vec<u8>,
    salida: Vec<u8>,
    /// El número de la última petición.
    pub secuencia: u16,
    esperas: VecDeque<(u16, Espera)>,
    pub bienvenida: Option<Bienvenida>,
    siguiente_id: u32,
    libres: Vec<u32>,
    roto: bool,
}

impl Cable {
    fn mandar(&mut self, p: Peticion) {
        let b = p.cerrar();
        self.secuencia = self.secuencia.wrapping_add(1);
        if self.salida.len().saturating_add(b.len()) > MAXIMO_SALIDA {
            self.roto = true;
            return;
        }
        self.salida.extend_from_slice(&b);
    }

    pub fn pedir(&mut self, p: Peticion, para: Espera) {
        self.mandar(p);
        if self.esperas.len() >= MAXIMO_ESPERAS {
            self.roto = true;
            return;
        }
        self.esperas.push_back((self.secuencia, para));
    }

    pub fn hacer(&mut self, p: Peticion) {
        self.mandar(p);
    }

    /// Un número libre para una ventana, fuente o puntero propios.
    pub fn numero(&mut self) -> u32 {
        if let Some(n) = self.libres.pop() {
            return n;
        }
        let Some(b) = self.bienvenida else { return 0 };
        let paso = b.mascara & b.mascara.wrapping_neg();
        let n = self.siguiente_id.checked_mul(paso).filter(|n| n & !b.mascara == 0);
        self.siguiente_id = self.siguiente_id.saturating_add(1);
        n.map_or(0, |n| b.base | n)
    }

    /// Lo creó el gestor.
    pub fn es_propio(&self, id: u32) -> bool {
        self.bienvenida.is_some_and(|b| id & !b.mascara == b.base)
    }

    pub fn crear_ventana(&mut self, eventos: u32) -> u32 {
        let id = self.numero();
        let raiz = self.bienvenida.map_or(0, |b| b.raiz);
        // `InputOnly`, fuera de la pantalla y sin que el gestor la gestione.
        let p = Peticion::nueva(pide::CREAR_VENTANA, 0)
            .u32(id)
            .u32(raiz)
            .u16(-10i16 as u16)
            .u16(-10i16 as u16)
            .u16(1)
            .u16(1)
            .u16(0)
            .u16(2)
            .u32(0)
            .u32(1 << 9 | 1 << 11)
            .u32(1)
            .u32(eventos);
        self.hacer(p);
        id
    }

    pub fn destruir_ventana(&mut self, id: u32) {
        self.hacer(Peticion::nueva(pide::DESTRUIR_VENTANA, 0).u32(id));
        self.libres.push(id);
    }

    pub fn atributos(&mut self, ventana: u32, eventos: u32) {
        self.hacer(Peticion::nueva(pide::ATRIBUTOS, 0).u32(ventana).u32(1 << 11).u32(eventos));
    }

    /// Pone una propiedad de 32 bits por elemento.
    pub fn propiedad32(&mut self, ventana: u32, nombre: u32, tipo: u32, v: &[u32]) {
        let n = v.len() as u32;
        let p = Peticion::nueva(pide::PONER_PROPIEDAD, 0).u32(ventana).u32(nombre).u32(tipo).u32(32).u32(n).lista(v);
        self.hacer(p);
    }

    pub fn propiedad8(&mut self, ventana: u32, nombre: u32, tipo: u32, v: &[u8]) {
        let p = Peticion::nueva(pide::PONER_PROPIEDAD, 0)
            .u32(ventana)
            .u32(nombre)
            .u32(tipo)
            .u32(8)
            .u32(v.len() as u32)
            .bytes(v);
        self.hacer(p);
    }

    pub fn leer_propiedad(&mut self, ventana: u32, nombre: u32, largo: u32, borrar: bool, para: Espera) {
        let p = Peticion::nueva(pide::PROPIEDAD, u8::from(borrar)).u32(ventana).u32(nombre).u32(0).u32(0).u32(largo);
        self.pedir(p, para);
    }

    pub fn atomo(&mut self, nombre: &str, para: Espera) {
        let nombre = &nombre.as_bytes()[..nombre.len().min(1024)];
        let p = Peticion::nueva(pide::ATOMO, 0).u16(nombre.len() as u16).u16(0).bytes(nombre);
        self.pedir(p, para);
    }

    pub fn mandar_suceso(&mut self, a: u32, eventos: u32, s: &Suceso) {
        self.hacer(Peticion::nueva(pide::MANDAR_SUCESO, 0).u32(a).u32(eventos).bytes(&s.0));
    }
}

pub struct Gestor {
    /// El cliente de Wayland que es Xwayland.
    pub cliente: u64,
    pub cable: Cable,
    pub atomos: Atomos,
    /// (número, primer suceso) de XFIXES, y el número de Composite.
    xfixes: (u8, u8),
    composite: u8,
    /// Ya se redirigieron las ventanas.
    pub listo: bool,
    pub ventanas: BTreeMap<u32, DeX>,
    /// Las gestionadas, en orden de aparición y de apilado.
    orden: Vec<u32>,
    apiladas: Vec<u32>,
    /// La ventana de X que tiene el foco del escritorio.
    activa: u32,
    /// El número de la última petición de foco.
    foco_secuencia: u16,
    /// La que espera la hora del servidor para `WM_TAKE_FOCUS`.
    por_tomar: u32,
    /// El puntero salió: hay que mirar dónde quedaron las ventanas.
    fuera: bool,
    /// La ventana propia que hace de gestor y de dueño de las selecciones.
    pub propia: u32,
    pub selecciones: Selecciones,
    pub(super) xim: Xim,
}

impl Gestor {
    pub fn nuevo(extremo: ConexionInterna, cliente: u64, avisable: Weak<dyn Avisable>) -> Gestor {
        let inscripcion = extremo.cola().anotar(ev::LECTURA | ev::ESCRITURA, avisable);
        let cable = Cable {
            extremo,
            inscripcion,
            entrada: Vec::new(),
            salida: cable::saludo(),
            secuencia: 0,
            esperas: VecDeque::new(),
            bienvenida: None,
            siguiente_id: 1,
            libres: Vec::new(),
            roto: false,
        };
        Gestor {
            cliente,
            cable,
            atomos: Atomos::default(),
            xfixes: (0, 0),
            composite: 0,
            listo: false,
            ventanas: BTreeMap::new(),
            orden: Vec::new(),
            apiladas: Vec::new(),
            activa: 0,
            foco_secuencia: 0,
            por_tomar: 0,
            fuera: true,
            propia: 0,
            selecciones: Selecciones::default(),
            xim: Xim::default(),
        }
    }

    pub fn cerrar(self) {
        self.cable.extremo.cola().quitar(self.cable.inscripcion);
    }

    pub fn romper(&mut self) {
        self.cable.roto = true;
        self.cable.entrada = Vec::new();
        self.cable.salida = Vec::new();
    }

    fn raiz(&self) -> u32 {
        self.cable.bienvenida.map_or(0, |b| b.raiz)
    }

    /// Lee, atiende y escribe lo que haya; `Ok(true)` si quedó más por leer.
    pub fn atender(&mut self, s: &mut Servidor) -> Result<bool, &'static str> {
        if self.cable.roto {
            return Ok(false);
        }
        let mut bytes = alloc::vec![0u8; 16 * 1024];
        let mut queda = true;
        // Con tope por vuelta, para que no pare a los demás.
        for _ in 0..64 {
            match self.cable.extremo.leer(&mut bytes) {
                Ok((0, _)) | Err(Errno::EAGAIN) => {
                    queda = false;
                    break;
                }
                Ok((n, _)) => {
                    self.cable.entrada.extend_from_slice(&bytes[..n]);
                    self.procesar(s)?;
                }
                Err(_) => return Err("se cortó la conexión con su gestor de ventanas"),
            }
        }
        if self.listo {
            self.casar(s);
            self.enfocar(s);
            self.atender_selecciones(s);
        }
        self.vaciar()?;
        if self.cable.roto {
            return Err("no atiende a su gestor de ventanas");
        }
        Ok(queda)
    }

    fn vaciar(&mut self) -> Result<(), &'static str> {
        let mut hechos = 0;
        while hechos < self.cable.salida.len() {
            let trozo = &self.cable.salida[hechos..];
            match self.cable.extremo.escribir(&trozo[..trozo.len().min(32 * 1024)], Vec::new()) {
                Ok(0) | Err(Errno::EAGAIN) => break,
                Ok(n) => hechos += n.min(trozo.len()),
                Err(_) => return Err("se cortó la conexión con su gestor de ventanas"),
            }
        }
        self.cable.salida.drain(..hechos);
        Ok(())
    }

    fn procesar(&mut self, s: &mut Servidor) -> Result<(), &'static str> {
        let mut entrada = core::mem::take(&mut self.cable.entrada);
        let mut usado = 0;
        if self.cable.bienvenida.is_none() {
            match cable::bienvenida(&entrada) {
                Err(()) => return Err("no aceptó al gestor de ventanas"),
                Ok(None) => {
                    self.cable.entrada = entrada;
                    return Ok(());
                }
                Ok(Some((b, n))) => {
                    self.cable.bienvenida = Some(b);
                    usado = n;
                    self.presentarse();
                }
            }
        }
        loop {
            let resto = entrada.get(usado..).unwrap_or(&[]);
            let Some(largo) = cable::largo_de_mensaje(resto).map_err(|()| "mandó un mensaje imposible")? else { break };
            let v = Vista(&resto[..largo]);
            match v.u8(0) {
                0 => {
                    let secuencia = v.u16(2);
                    let esperada = self.cable.esperas.front().is_some_and(|e| e.0 == secuencia);
                    if esperada && let Some((_, para)) = self.cable.esperas.pop_front() {
                        self.fallo_de(s, para)?;
                    }
                    // `BadWindow`, `BadMatch` y `BadDrawable` son de ventanas
                    // que se fueron mientras la petición iba en camino.
                    let codigo = v.u8(1);
                    if !matches!(codigo, 3 | 8 | 9) {
                        eprintln!("linux: x11: error {} en la petición {}.{}", codigo, v.u8(10), v.u16(8));
                    }
                }
                1 => {
                    let secuencia = v.u16(2);
                    if self.cable.esperas.front().is_none_or(|e| e.0 != secuencia) {
                        return Err("contestó a una petición que no la espera");
                    }
                    if let Some((_, para)) = self.cable.esperas.pop_front() {
                        self.respuesta(s, para, v)?;
                    }
                }
                codigo => self.suceso(s, codigo & 0x7f, v),
            }
            usado += largo;
        }
        entrada.drain(..usado.min(entrada.len()));
        self.cable.entrada = entrada;
        Ok(())
    }

    /// Primero los átomos y las extensiones.
    fn presentarse(&mut self) {
        for (i, n) in NOMBRES.iter().enumerate() {
            self.cable.atomo(n, Espera::Atomo(i));
        }
        for (xfixes, nombre) in [(false, "Composite"), (true, "XFIXES")] {
            let p = Peticion::nueva(pide::EXTENSION, 0).u16(nombre.len() as u16).u16(0).bytes(nombre.as_bytes());
            self.cable.pedir(p, Espera::Extension(xfixes));
        }
    }

    /// Ya se sabe todo: se toma el puesto del gestor de ventanas.
    fn gestionar(&mut self) -> Result<(), &'static str> {
        if self.composite == 0 || self.xfixes.0 == 0 {
            return Err("no tiene las extensiones Composite y XFIXES");
        }
        let a = self.atomos;
        let raiz = self.raiz();
        let Some(b) = self.cable.bienvenida else { return Ok(()) };
        self.cable.atributos(raiz, mascara::REDIRIGIR | mascara::HIJAS | mascara::PROPIEDAD);
        // Cada extensión exige que se le pregunte la versión.
        self.cable.pedir(Peticion::nueva(self.composite, 0).u32(0).u32(4), Espera::Nada);
        // `CompositeRedirectSubwindows`, manual: Xwayland pinta cada una aparte.
        self.cable.hacer(Peticion::nueva(self.composite, 2).u32(raiz).u8(1));
        self.cable.pedir(Peticion::nueva(self.xfixes.0, 0).u32(5).u32(0), Espera::Nada);
        self.propia = self.cable.crear_ventana(mascara::PROPIEDAD);
        for sel in [a.clipboard, 1] {
            // `XFixesSelectSelectionInput`: dueño nuevo, destruido o ido.
            self.cable.hacer(Peticion::nueva(self.xfixes.0, 2).u32(self.propia).u32(sel).u32(7));
        }
        for sel in [a.wm_s0, a.cm_s0] {
            self.cable.hacer(Peticion::nueva(pide::PONER_DUENO, 0).u32(self.propia).u32(sel).u32(0));
        }
        self.cable.propiedad32(raiz, a.net_check, predefinido::VENTANA, &[self.propia]);
        self.cable.propiedad32(self.propia, a.net_check, predefinido::VENTANA, &[self.propia]);
        self.cable.propiedad8(self.propia, a.net_name, a.utf8, b"Nuvarok");
        let soportados = [
            a.net_check,
            a.net_name,
            a.net_type,
            a.type_dialog,
            a.type_utility,
            a.type_toolbar,
            a.type_splash,
            a.type_menu,
            a.type_normal,
            a.net_state,
            a.state_fullscreen,
            a.state_max_vert,
            a.state_max_horz,
            a.state_hidden,
            a.state_attention,
            a.state_modal,
            a.state_focused,
            a.net_client_list,
            a.net_stacking,
            a.net_active,
            a.net_workarea,
            a.net_geometry,
            a.net_viewport,
            a.net_desktops,
            a.net_desktop,
            a.net_close,
            a.net_moveresize,
            a.net_extents,
            a.net_request_extents,
        ];
        self.cable.propiedad32(raiz, a.net_supported, predefinido::ATOMO, &soportados);
        let c = predefinido::CARDINAL;
        self.cable.propiedad32(raiz, a.net_desktops, c, &[1]);
        self.cable.propiedad32(raiz, a.net_desktop, c, &[0]);
        self.cable.propiedad32(raiz, a.net_viewport, c, &[0, 0]);
        self.cable.propiedad32(raiz, a.net_geometry, c, &[b.ancho, b.alto]);
        self.cable.propiedad32(raiz, a.net_workarea, c, &[0, 0, b.ancho, b.alto]);
        self.cable.propiedad32(raiz, a.net_active, predefinido::VENTANA, &[0]);
        self.xim_anunciar(raiz);
        self.listas();
        // La flecha en la raíz: sin ella el puntero es una equis.
        let (fuente, flecha) = (self.cable.numero(), self.cable.numero());
        self.cable.hacer(Peticion::nueva(pide::ABRIR_FUENTE, 0).u32(fuente).u16(6).u16(0).bytes(b"cursor"));
        // `left_ptr` y su máscara: negro con borde blanco.
        let p = Peticion::nueva(pide::CURSOR_DE_GLIFO, 0).u32(flecha).u32(fuente).u32(fuente).u16(68).u16(69);
        self.cable.hacer(p.u16(0).u16(0).u16(0).u16(0xffff).u16(0xffff).u16(0xffff));
        self.cable.hacer(Peticion::nueva(pide::ATRIBUTOS, 0).u32(raiz).u32(1 << 14).u32(flecha));
        // Lo que ya estuviera antes de redirigir.
        self.cable.pedir(Peticion::nueva(pide::ARBOL, 0).u32(raiz), Espera::Arbol);
        self.listo = true;
        Ok(())
    }

    fn fallo_de(&mut self, s: &mut Servidor, para: Espera) -> Result<(), &'static str> {
        match para {
            Espera::Atomo(_) | Espera::Extension(_) => return Err("rechazó una petición del arranque"),
            Espera::Traspaso(v) => self.abandonar_traspaso(v),
            Espera::Destino(i, turno, _, true) => self.destinos_completos(s, i, turno),
            Espera::Ofrecido(i, turno, _, true) => self.ofrecer_en_x(i, turno),
            _ => {}
        }
        Ok(())
    }

    fn respuesta(&mut self, s: &mut Servidor, para: Espera, v: Vista<'_>) -> Result<(), &'static str> {
        match para {
            Espera::Atomo(i) => self.atomos.poner(i, v.u32(8)),
            Espera::Extension(xfixes) => {
                let numero = if v.u8(8) != 0 { v.u8(9) } else { 0 };
                if xfixes {
                    self.xfixes = (numero, v.u8(10));
                    // Es la última del arranque.
                    self.gestionar()?;
                } else {
                    self.composite = numero;
                }
            }
            Espera::Nada => {}
            Espera::Arbol => {
                let n = usize::from(v.u16(16));
                for i in 0..n.min(MAXIMO_VENTANAS) {
                    let w = v.u32(32 + i * 4);
                    if w != 0 && !self.cable.es_propio(w) && !self.ventanas.contains_key(&w) {
                        self.cable.pedir(Peticion::nueva(pide::VER_ATRIBUTOS, 0).u32(w), Espera::Atributos(w));
                    }
                }
            }
            Espera::Atributos(w) => {
                // Clase `InputOutput` y a la vista: se vuelve a mapear para que
                // tenga superficie.
                if v.u16(12) == 1 {
                    let libre = v.u8(27) != 0;
                    self.nueva(w, libre, (0, 0, 1, 1));
                    self.cable.pedir(Peticion::nueva(pide::GEOMETRIA, 0).u32(w), Espera::Geometria(w));
                    if v.u8(26) != 0 {
                        self.cable.hacer(Peticion::nueva(pide::DESMAPEAR, 0).u32(w));
                        self.cable.hacer(Peticion::nueva(pide::MAPEAR, 0).u32(w));
                    }
                }
            }
            Espera::Geometria(w) => {
                if let Some(x) = self.ventanas.get_mut(&w) {
                    (x.x, x.y) = (v.i16(12), v.i16(14));
                    (x.ancho, x.alto) = (u32::from(v.u16(16)), u32::from(v.u16(18)));
                }
            }
            Espera::Propiedad(w, nombre) => {
                let (formato, tipo) = (v.u8(1), v.u32(8));
                let elementos = v.u32(16) as usize;
                let largo = elementos.saturating_mul(usize::from(formato / 8));
                let datos = v.trozo(32, largo);
                self.propiedad(s, w, nombre, tipo, formato, datos);
            }
            Espera::Traspaso(ventana) => self.llego_propiedad(s, ventana, v),
            Espera::Xim(w) => {
                let largo = (v.u32(16) as usize).saturating_mul(usize::from(v.u8(1) / 8));
                self.xim_datos(w, v.trozo(32, largo));
            }
            Espera::Destino(i, turno, atomo, ultimo) => {
                let nombre = String::from_utf8_lossy(v.trozo(32, usize::from(v.u16(8)))).into_owned();
                self.anotar_destino(i, turno, atomo, nombre);
                if ultimo {
                    self.destinos_completos(s, i, turno);
                }
            }
            Espera::Ofrecido(i, turno, tipo, ultimo) => {
                self.anotar_ofrecido(i, turno, tipo, v.u32(8));
                if ultimo {
                    self.ofrecer_en_x(i, turno);
                }
            }
        }
        Ok(())
    }

    // --- Las ventanas ------------------------------------------------------

    fn nueva(&mut self, w: u32, libre: bool, (x, y, ancho, alto): (i32, i32, u32, u32)) {
        if self.ventanas.len() >= MAXIMO_VENTANAS || self.ventanas.contains_key(&w) {
            return;
        }
        self.ventanas.insert(w, DeX { libre, x, y, ancho, alto, ..DeX::default() });
        self.cable.atributos(w, mascara::PROPIEDAD | mascara::FOCO);
        let a = self.atomos;
        for p in [
            predefinido::WM_NAME,
            a.net_name,
            predefinido::WM_CLASS,
            predefinido::WM_HINTS,
            predefinido::WM_NORMAL_HINTS,
            predefinido::WM_TRANSIENT_FOR,
            a.wm_protocols,
            a.net_type,
            a.net_state,
            a.motif,
        ] {
            self.pedir_propiedad(w, p);
        }
    }

    fn pedir_propiedad(&mut self, w: u32, nombre: u32) {
        self.cable.leer_propiedad(w, nombre, LARGO_PROPIEDAD, false, Espera::Propiedad(w, nombre));
    }

    fn propiedad(&mut self, s: &mut Servidor, w: u32, nombre: u32, tipo: u32, formato: u8, datos: &[u8]) {
        let a = self.atomos;
        let Some(x) = self.ventanas.get_mut(&w) else { return };
        let palabras: Vec<u32> = if formato == 32 {
            datos.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect()
        } else {
            Vec::new()
        };
        let palabra = |i: usize| palabras.get(i).copied().unwrap_or(0);
        let texto = || {
            let d = datos.split(|b| *b == 0).next().unwrap_or(&[]);
            let d = &d[..d.len().min(512)];
            if tipo == a.utf8 {
                String::from_utf8_lossy(d).into_owned()
            } else {
                d.iter().map(|b| char::from(*b)).collect()
            }
        };
        let (mut titulo, mut clase_nueva) = (false, false);
        match nombre {
            n if n == a.net_name => (x.titulo_net, titulo) = (texto(), true),
            predefinido::WM_NAME => (x.titulo_wm, titulo) = (texto(), true),
            predefinido::WM_CLASS => {
                // Dos textos: la instancia y la clase.
                let clase = datos.split(|b| *b == 0).nth(1).unwrap_or(&[]);
                x.clase = String::from_utf8_lossy(&clase[..clase.len().min(128)]).into_owned();
                clase_nueva = true;
            }
            predefinido::WM_HINTS => {
                let dice = palabra(0);
                x.sin_foco = dice & 1 != 0 && palabra(1) == 0;
                x.empieza_minimizada = dice & 2 != 0 && palabra(2) == 3;
            }
            predefinido::WM_NORMAL_HINTS => {
                // `PMinSize` y `PMaxSize` iguales: no cambia de tamaño.
                let dice = palabra(0);
                x.fija = dice & 0x30 == 0x30 && palabra(5) != 0 && (palabra(5), palabra(6)) == (palabra(7), palabra(8));
            }
            predefinido::WM_TRANSIENT_FOR => x.madre = palabra(0),
            n if n == a.wm_protocols => {
                x.borra = palabras.contains(&a.delete_window);
                x.toma_foco = palabras.contains(&a.take_focus);
            }
            n if n == a.net_type => x.tipos = palabras.iter().copied().take(8).collect(),
            n if n == a.net_state => {
                // Antes de mostrarla la pone ella; después la lleva el gestor.
                if x.superficie.is_none() {
                    let bits = [
                        (a.state_fullscreen, de::COMPLETA),
                        (a.state_max_vert, de::MAX_VERT),
                        (a.state_max_horz, de::MAX_HORZ),
                        (a.state_hidden, de::OCULTA),
                        (a.state_attention, de::ATENCION),
                        (a.state_modal, de::MODAL),
                    ];
                    x.estados = bits.iter().filter(|b| palabras.contains(&b.0)).fold(0, |e, b| e | b.1);
                }
            }
            n if n == a.motif => x.sin_marco = palabra(0) & 2 != 0 && palabra(2) == 0,
            _ => {}
        }
        if clase_nueva && let Some(i) = self.ventana_del_escritorio(s, w) {
            self.identificar(s, w, s.ventanas[i].v.id);
        }
        if titulo && let Some(i) = self.ventana_del_escritorio(s, w) {
            let t = self.titulo(w);
            if let Err(f) = s.escritorio.titulo(&s.ventanas[i].v, &t) {
                eprintln!("linux: x11: no se pudo poner el título: {}", f);
            }
        }
    }

    /// Le dice al escritorio la clase de la ventana.
    fn identificar(&self, s: &Servidor, w: u32, id: u32) {
        if let Some(x) = self.ventanas.get(&w).filter(|x| !x.clase.is_empty()) {
            let pid = s.clientes.get(&self.cliente).map_or(0, |c| c.pid);
            s.identificar(id, &x.clase, pid);
        }
    }

    fn titulo(&self, w: u32) -> String {
        let x = self.ventanas.get(&w);
        x.and_then(|x| [&x.titulo_net, &x.titulo_wm, &x.clase].into_iter().find(|t| !t.is_empty()).cloned())
            .unwrap_or_else(|| String::from("Programa de Linux"))
    }

    /// Qué ventana de X muestra esa superficie.
    fn de_superficie(&self, superficie: u32) -> u32 {
        self.ventanas.iter().find(|x| x.1.superficie == Some(superficie) && x.1.mapeada).map_or(0, |x| *x.0)
    }

    /// El índice de su ventana del escritorio.
    fn ventana_del_escritorio(&self, s: &Servidor, w: u32) -> Option<usize> {
        let superficie = self.ventanas.get(&w)?.superficie?;
        s.ventana_de(self.cliente, superficie)
    }

    /// Muestra las ventanas cuya superficie ya tiene contenido.
    fn casar(&mut self, s: &mut Servidor) {
        let pendientes: Vec<u32> = self
            .ventanas
            .iter()
            .filter(|x| x.1.mapeada && x.1.superficie.is_none() && (x.1.serie != 0 || x.1.numero_superficie != 0))
            .map(|x| *x.0)
            .collect();
        let cliente = self.cliente;
        for w in pendientes {
            let Some(x) = self.ventanas.get(&w) else { continue };
            let (serie, numero) = (x.serie, x.numero_superficie);
            let Some(c) = s.clientes.get_mut(&cliente) else { return };
            let superficie = if serie != 0 {
                c.superficies.iter().find(|p| matches!(p.1.papel, Papel::Xwayland { serie: n } if n == serie)).map(|p| *p.0)
            } else {
                c.superficies.get_mut(&numero).map(|sup| {
                    if matches!(sup.papel, Papel::Ninguno) {
                        sup.papel = Papel::Xwayland { serie: 0 };
                    }
                    numero
                })
            };
            let Some(superficie) = superficie else { continue };
            if !c.superficies.get(&superficie).is_some_and(|sup| sup.con_contenido()) {
                continue;
            }
            self.mostrar(s, w, superficie);
        }
    }

    /// De quién cuelga una ventana libre: su madre declarada, la que tiene el
    /// foco o la última que se mostró.
    fn madre_de(&self, s: &Servidor, w: u32) -> Option<u32> {
        let declarada = self.ventanas.get(&w).map_or(0, |x| x.madre);
        [declarada, self.activa]
            .into_iter()
            .chain(self.apiladas.iter().rev().copied())
            .find(|m| *m != w && self.ventana_del_escritorio(s, *m).is_some())
    }

    fn mostrar(&mut self, s: &mut Servidor, w: u32, superficie: u32) {
        let a = self.atomos;
        let Some(x) = self.ventanas.get(&w) else { return };
        let Some(b) = self.cable.bienvenida else { return };
        let libre = x.libre;
        // Las ayudantes invisibles de los programas no son ventanas.
        let fuera = x.x.saturating_add(x.ancho as i32) <= 0
            || x.y.saturating_add(x.alto as i32) <= 0
            || x.x >= b.ancho as i32
            || x.y >= b.alto as i32;
        if libre && (x.ancho <= 1 || x.alto <= 1 || fuera) {
            return;
        }
        let tiene = |t: u32| x.tipos.contains(&t);
        let dialogo = x.madre != 0
            || x.fija
            || x.estados & de::MODAL != 0
            || tiene(a.type_dialog)
            || tiene(a.type_utility)
            || tiene(a.type_toolbar)
            || tiene(a.type_splash);
        let marco = !libre && !x.sin_marco && !tiene(a.type_splash);
        let (px, py, estados, minimizada) = (x.x, x.y, x.estados, x.empieza_minimizada);
        let madre = if libre {
            self.madre_de(s, w).and_then(|m| {
                let m = self.ventanas.get(&m)?;
                Some((m.superficie?, px.saturating_sub(m.x), py.saturating_sub(m.y)))
            })
        } else {
            None
        };
        let titulo = self.titulo(w);
        // Wayland reutiliza los números: nadie más se queda con este.
        self.ventanas.values_mut().filter(|x| x.superficie == Some(superficie)).for_each(|x| x.superficie = None);
        if let Some(x) = self.ventanas.get_mut(&w) {
            x.superficie = Some(superficie);
        }
        let datos = VentanaX { titulo: &titulo, marco, dialogo, madre };
        let bien = s.con_cliente(self.cliente, |s, c| s.mostrar_x11(c, superficie, &datos)).unwrap_or(false);
        if !bien || libre {
            return;
        }
        let Some(i) = s.ventana_de(self.cliente, superficie) else { return };
        let (id, ancho, alto) = (s.ventanas[i].v.id, s.ventanas[i].v.ancho, s.ventanas[i].v.alto);
        self.identificar(s, w, id);
        self.colocar(s, w, Some((ancho, alto)));
        if estados & de::COMPLETA != 0 {
            cambiar(s, id, cambio::COMPLETA);
        }
        if minimizada || estados & de::OCULTA != 0 {
            cambiar(s, id, cambio::MINIMIZAR);
        }
        self.estado_de_wm(w);
    }

    /// Pone la ventana de X donde y como está la del escritorio.
    fn colocar(&mut self, s: &Servidor, w: u32, medidas: Option<(u32, u32)>) {
        let Some(i) = self.ventana_del_escritorio(s, w) else { return };
        let lugar = match s.escritorio.lugar(s.ventanas[i].v.id) {
            Ok(l) => Some(l),
            // Se cerró: el aviso llega por su canal.
            Err(f) if f.error == nv::Error::NoEncontrado => None,
            Err(f) => {
                eprintln!("linux: x11: no se sabe dónde está una ventana: {}", f);
                None
            }
        };
        let Some(x) = self.ventanas.get_mut(&w) else { return };
        let (px, py) = lugar.map_or((x.x, x.y), |l| (l.0.clamp(-32768, 32767), l.1.clamp(-32768, 32767)));
        let (ancho, alto) = medidas.unwrap_or((x.ancho, x.alto));
        let (ancho, alto) = (ancho.clamp(1, 65_535), alto.clamp(1, 65_535));
        if (px, py, ancho, alto) == (x.x, x.y, x.ancho, x.alto) && medidas.is_none() {
            return;
        }
        (x.x, x.y, x.ancho, x.alto) = (px, py, ancho, alto);
        // x, y, ancho, alto y borde.
        let p = Peticion::nueva(pide::CONFIGURAR, 0).u32(w).u16(1 | 2 | 4 | 8 | 16).u16(0);
        self.cable.hacer(p.u32(px as u32).u32(py as u32).u32(ancho).u32(alto).u32(0));
        self.avisar_configuracion(w);
    }

    /// El `ConfigureNotify` que manda un gestor (ICCCM 4.1.5).
    fn avisar_configuracion(&mut self, w: u32) {
        let Some(x) = self.ventanas.get(&w) else { return };
        let s = Suceso::nuevo(suceso::CONFIGURADA, 0)
            .u32(4, w)
            .u32(8, w)
            .u16(16, x.x as u16)
            .u16(18, x.y as u16)
            .u16(20, x.ancho as u16)
            .u16(22, x.alto as u16);
        self.cable.mandar_suceso(w, mascara::ESTRUCTURA, &s);
    }

    /// Las posiciones de todas, para que X sepa qué hay bajo el puntero.
    fn colocar_todas(&mut self, s: &Servidor) {
        for w in self.apiladas.clone() {
            self.colocar(s, w, None);
        }
    }

    fn estado_de_wm(&mut self, w: u32) {
        let a = self.atomos;
        let activa = self.activa;
        let Some(x) = self.ventanas.get(&w) else { return };
        let mut v: Vec<u32> = [
            (de::COMPLETA, a.state_fullscreen),
            (de::MAX_VERT, a.state_max_vert),
            (de::MAX_HORZ, a.state_max_horz),
            (de::OCULTA, a.state_hidden),
            (de::ATENCION, a.state_attention),
            (de::MODAL, a.state_modal),
        ]
        .iter()
        .filter(|b| x.estados & b.0 != 0)
        .map(|b| b.1)
        .collect();
        if activa == w {
            v.push(a.state_focused);
        }
        // `WM_STATE`: 1 a la vista, 3 minimizada.
        let normal = if x.estados & de::OCULTA != 0 { 3 } else { 1 };
        self.cable.propiedad32(w, a.net_state, predefinido::ATOMO, &v);
        self.cable.propiedad32(w, a.wm_state, a.wm_state, &[normal, 0]);
        self.cable.propiedad32(w, a.net_extents, predefinido::CARDINAL, &[0; 4]);
    }

    fn listas(&mut self) {
        let a = self.atomos;
        let raiz = self.raiz();
        let (orden, apiladas) = (self.orden.clone(), self.apiladas.clone());
        self.cable.propiedad32(raiz, a.net_client_list, predefinido::VENTANA, &orden);
        self.cable.propiedad32(raiz, a.net_stacking, predefinido::VENTANA, &apiladas);
    }

    /// Ya no está a la vista.
    fn retirar(&mut self, s: &mut Servidor, w: u32) {
        if let Some(i) = self.ventana_del_escritorio(s, w) {
            s.cerrar_ventana(i);
        }
        let Some(x) = self.ventanas.get_mut(&w) else { return };
        let gestionada = x.mapeada && !x.libre;
        x.mapeada = false;
        x.superficie = None;
        x.serie = 0;
        x.numero_superficie = 0;
        x.estados = 0;
        if self.orden.contains(&w) {
            self.orden.retain(|v| *v != w);
            self.apiladas.retain(|v| *v != w);
            self.listas();
        }
        if gestionada {
            let a = self.atomos;
            self.cable.propiedad32(w, a.wm_state, a.wm_state, &[0, 0]);
        }
    }

    fn mapeada(&mut self, w: u32, libre: bool) {
        let Some(x) = self.ventanas.get_mut(&w) else { return };
        x.libre = libre;
        x.mapeada = true;
        if !libre && !self.orden.contains(&w) {
            self.orden.push(w);
            self.apiladas.push(w);
            self.listas();
        }
    }

    fn pedir_cierre(&mut self, w: u32) {
        let a = self.atomos;
        let Some(x) = self.ventanas.get(&w) else { return };
        if x.libre {
            self.cable.hacer(Peticion::nueva(pide::DESMAPEAR, 0).u32(w));
        } else if x.borra {
            let s = Suceso::nuevo(suceso::MENSAJE, 32).u32(4, w).u32(8, a.wm_protocols).u32(12, a.delete_window);
            self.cable.mandar_suceso(w, 0, &s);
        } else {
            self.cable.hacer(Peticion::nueva(pide::MATAR_CLIENTE, 0).u32(w));
        }
    }

    /// El foco de X sigue al del escritorio.
    fn enfocar(&mut self, s: &mut Servidor) {
        let cliente = self.cliente;
        let mut nueva = 0;
        let mut alguna = false;
        for v in s.ventanas.iter().filter(|v| v.cliente == cliente && v.foco) {
            alguna = true;
            let w = self.de_superficie(v.superficie);
            if self.ventanas.get(&w).is_some_and(|x| !x.libre) {
                nueva = w;
            }
        }
        // Un menú con el foco no se lo quita a su ventana.
        if alguna && nueva == 0 {
            return;
        }
        if nueva == self.activa {
            return;
        }
        let vieja = core::mem::replace(&mut self.activa, nueva);
        let a = self.atomos;
        let raiz = self.raiz();
        self.cable.propiedad32(raiz, a.net_active, predefinido::VENTANA, &[nueva]);
        if self.ventanas.get(&vieja).is_some_and(|x| x.mapeada) {
            self.estado_de_wm(vieja);
        }
        if nueva == 0 {
            self.por_tomar = 0;
            self.cable.hacer(Peticion::nueva(pide::PONER_FOCO, 0).u32(0).u32(0));
            self.foco_secuencia = self.cable.secuencia;
            return;
        }
        // Al volver a X puede haber otra cosa copiada en Nuvarok.
        s.sincronizar();
        if self.ventanas.get(&nueva).is_some_and(|x| !x.sin_foco) {
            // `RevertToPointerRoot`.
            self.cable.hacer(Peticion::nueva(pide::PONER_FOCO, 1).u32(nueva).u32(0));
            self.foco_secuencia = self.cable.secuencia;
        }
        if self.ventanas.get(&nueva).is_some_and(|x| x.toma_foco) {
            // `WM_TAKE_FOCUS` lleva la hora del servidor: se le pide con un
            // cambio de propiedad.
            self.por_tomar = nueva;
            self.cable.propiedad8(self.propia, a.hora, predefinido::CADENA, b"");
        }
        // Arriba también en X.
        self.cable.hacer(Peticion::nueva(pide::CONFIGURAR, 0).u32(nueva).u16(64).u16(0).u32(0));
        if self.apiladas.contains(&nueva) {
            self.apiladas.retain(|w| *w != nueva);
            self.apiladas.push(nueva);
            self.listas();
        }
        self.colocar(s, nueva, None);
        self.estado_de_wm(nueva);
    }

    /// Lo que el escritorio dice de la ventana que muestra `superficie`.
    /// `true` si era texto y lo recibió el programa por XIM.
    pub fn suceso_del_escritorio(&mut self, s: &mut Servidor, superficie: u32, que: &DelEscritorio) -> bool {
        let w = self.de_superficie(superficie);
        let Some(libre) = self.ventanas.get(&w).map(|x| x.libre) else { return false };
        match *que {
            DelEscritorio::Tecla(t) if t.codigo == 0 && t.presionada => {
                let mut b = [0; 4];
                let hecho = t.caracter.is_some_and(|c| self.xim_escribir(w, c.encode_utf8(&mut b)));
                if hecho && self.vaciar().is_err() {
                    self.cable.roto = true;
                }
                return hecho;
            }
            DelEscritorio::Preedicion(ref t) => {
                self.xim_preedicion(w, t);
                if self.vaciar().is_err() {
                    self.cable.roto = true;
                }
            }
            DelEscritorio::Tamano { ancho, alto } if !libre => self.colocar(s, w, Some((ancho, alto))),
            DelEscritorio::Estado(bits) if !libre => {
                if let Some(x) = self.ventanas.get_mut(&w) {
                    x.estados &= !(de::COMPLETA | de::OCULTA);
                    if bits & estado::COMPLETA != 0 {
                        x.estados |= de::COMPLETA;
                    }
                    if bits & estado::MINIMIZADA != 0 {
                        x.estados |= de::OCULTA;
                    }
                }
                self.estado_de_wm(w);
            }
            DelEscritorio::Cerrar => self.pedir_cierre(w),
            DelEscritorio::Fuera => self.fuera = true,
            // Antes de que el programa reciba el clic, X tiene que saber dónde
            // están sus ventanas: con eso coloca menús y arrastres.
            DelEscritorio::Raton { cambiados, .. } if cambiados != 0 || self.fuera => {
                self.fuera = false;
                self.colocar_todas(s);
                // Que salga antes que el clic.
                if self.vaciar().is_err() {
                    self.cable.roto = true;
                }
            }
            _ => {}
        }
        false
    }

    // --- Los sucesos de X --------------------------------------------------

    fn suceso(&mut self, s: &mut Servidor, codigo: u8, v: Vista<'_>) {
        let raiz = self.raiz();
        match codigo {
            suceso::CREADA => {
                let (madre, w) = (v.u32(4), v.u32(8));
                if madre == raiz && !self.cable.es_propio(w) {
                    let medidas = (v.i16(12), v.i16(14), u32::from(v.u16(16)), u32::from(v.u16(18)));
                    self.nueva(w, v.u8(22) != 0, medidas);
                }
            }
            suceso::DESTRUIDA => {
                let w = v.u32(8);
                self.retirar(s, w);
                self.ventanas.remove(&w);
                self.olvidar_pedidor(w);
                self.xim_olvidar_de(w);
            }
            suceso::DESMAPEADA => self.retirar(s, v.u32(8)),
            suceso::CAMBIO_DE_MADRE => {
                let (w, madre) = (v.u32(8), v.u32(12));
                if madre != raiz {
                    self.retirar(s, w);
                    self.ventanas.remove(&w);
                } else if !self.cable.es_propio(w) {
                    self.nueva(w, v.u8(20) != 0, (v.i16(16), v.i16(18), 1, 1));
                    self.cable.pedir(Peticion::nueva(pide::GEOMETRIA, 0).u32(w), Espera::Geometria(w));
                }
            }
            suceso::PIDE_MAPA => {
                let w = v.u32(8);
                self.nueva(w, false, (0, 0, 1, 1));
                self.mapeada(w, false);
                self.cable.hacer(Peticion::nueva(pide::MAPEAR, 0).u32(w));
            }
            suceso::MAPEADA => self.mapeada(v.u32(8), v.u8(12) != 0),
            suceso::PIDE_CONFIGURAR => self.pide_configurar(v),
            suceso::CONFIGURADA => {
                let w = v.u32(8);
                let Some(x) = self.ventanas.get_mut(&w) else { return };
                x.libre = v.u8(26) != 0;
                if !x.libre {
                    return;
                }
                let (nx, ny) = (v.i16(16), v.i16(18));
                let movida = (nx, ny) != (x.x, x.y);
                (x.x, x.y) = (nx, ny);
                (x.ancho, x.alto) = (u32::from(v.u16(20)), u32::from(v.u16(22)));
                if movida {
                    self.mover_libre(s, w);
                }
            }
            suceso::PROPIEDAD => {
                let (w, nombre, hora, borrada) = (v.u32(4), v.u32(8), v.u32(12), v.u8(16) != 0);
                if w == self.propia && nombre == self.atomos.hora {
                    self.tomar_foco(hora);
                } else if self.de_traspaso(w, nombre, borrada) {
                } else if self.ventanas.contains_key(&w) && nombre != self.atomos.wm_state {
                    self.pedir_propiedad(w, nombre);
                }
            }
            suceso::FOCO_ENTRA => {
                let (detalle, secuencia, w, modo) = (v.u8(1), v.u16(2), v.u32(4), v.u8(8));
                // El programa se lo puso solo; lo anterior a la última petición
                // propia ya no cuenta.
                let vieja = (secuencia.wrapping_sub(self.foco_secuencia) as i16) < 0;
                if modo == 0 && detalle != 5 && !vieja && w != self.activa && self.activa != 0 {
                    if self.ventanas.get(&w).is_some_and(|x| !x.libre)
                        && let Some(i) = self.ventana_del_escritorio(s, w)
                    {
                        let id = s.ventanas[i].v.id;
                        cambiar(s, id, cambio::ENFOCAR);
                    }
                }
            }
            suceso::PIDE_SELECCION => self.pide_seleccion(s, v),
            suceso::SELECCION => self.llego_seleccion(v),
            suceso::MENSAJE => self.mensaje(s, v),
            n if n == self.xfixes.1 && n != 0 => self.cambio_de_dueno(s, v.u32(8), v.u32(12)),
            _ => {}
        }
    }

    fn tomar_foco(&mut self, hora: u32) {
        let w = core::mem::take(&mut self.por_tomar);
        if w == 0 || w != self.activa {
            return;
        }
        let a = self.atomos;
        let s = Suceso::nuevo(suceso::MENSAJE, 32).u32(4, w).u32(8, a.wm_protocols).u32(12, a.take_focus).u32(16, hora);
        self.cable.mandar_suceso(w, 0, &s);
    }

    fn pide_configurar(&mut self, v: Vista<'_>) {
        let (modo, w, hermana, pedido) = (v.u8(1), v.u32(8), v.u32(12), v.u16(26));
        let gestionada = self.ventanas.get(&w).is_some_and(|x| x.mapeada && x.superficie.is_some() && !x.libre);
        // El tamaño y el lugar de las que están a la vista los pone el
        // escritorio: se le contesta lo que tiene.
        if gestionada {
            self.avisar_configuracion(w);
            return;
        }
        let mut p = Peticion::nueva(pide::CONFIGURAR, 0).u32(w).u16(pedido & 0x7f).u16(0);
        let valores = [v.i16(16) as u32, v.i16(18) as u32, v.u16(20).into(), v.u16(22).into(), v.u16(24).into(), hermana, modo.into()];
        for (bit, valor) in valores.iter().enumerate() {
            if pedido & 1 << bit != 0 {
                p = p.u32(*valor);
            }
        }
        self.cable.hacer(p);
        if let Some(x) = self.ventanas.get_mut(&w) {
            if pedido & 1 != 0 {
                x.x = v.i16(16);
            }
            if pedido & 2 != 0 {
                x.y = v.i16(18);
            }
            if pedido & 4 != 0 {
                x.ancho = v.u16(20).into();
            }
            if pedido & 8 != 0 {
                x.alto = v.u16(22).into();
            }
        }
    }

    /// Una ventana libre se movió (un menú que se recoloca, el icono de un
    /// arrastre).
    fn mover_libre(&mut self, s: &mut Servidor, w: u32) {
        let Some(i) = self.ventana_del_escritorio(s, w) else { return };
        if !s.ventanas[i].popup {
            return;
        }
        let id = s.ventanas[i].v.id;
        let madre = self.madre_de(s, w).and_then(|m| self.ventanas.get(&m)).map(|m| (m.x, m.y));
        let (Some((mx, my)), Some(x)) = (madre, self.ventanas.get(&w)) else { return };
        if let Err(f) = s.escritorio.colocar(id, x.x.saturating_sub(mx), x.y.saturating_sub(my))
            && f.error != nv::Error::NoEncontrado
        {
            eprintln!("linux: x11: no se pudo mover un menú: {}", f);
        }
    }

    fn mensaje(&mut self, s: &mut Servidor, v: Vista<'_>) {
        if self.xim_mensaje(v.u8(1), v) || v.u8(1) != 32 {
            return;
        }
        let a = self.atomos;
        let (w, tipo) = (v.u32(4), v.u32(8));
        let d = [v.u32(12), v.u32(16), v.u32(20), v.u32(24), v.u32(28)];
        if tipo == a.net_request_extents {
            self.cable.propiedad32(w, a.net_extents, predefinido::CARDINAL, &[0; 4]);
            return;
        }
        let escritorio = self.ventana_del_escritorio(s, w).map(|i| s.ventanas[i].v.id);
        let Some(x) = self.ventanas.get_mut(&w) else { return };
        if tipo == a.surface_serial {
            let serie = u64::from(d[0]) | u64::from(d[1]) << 32;
            if serie != x.serie {
                (x.serie, x.superficie) = (serie, None);
            }
        } else if tipo == a.surface_id {
            if d[0] != x.numero_superficie {
                (x.numero_superficie, x.superficie) = (d[0], None);
            }
        } else if tipo == a.net_state {
            let antes = x.estados;
            for atomo in [d[1], d[2]] {
                let bit = [
                    (a.state_fullscreen, de::COMPLETA),
                    (a.state_max_vert, de::MAX_VERT),
                    (a.state_max_horz, de::MAX_HORZ),
                    (a.state_hidden, de::OCULTA),
                    (a.state_attention, de::ATENCION),
                    (a.state_modal, de::MODAL),
                ]
                .iter()
                .find(|b| b.0 == atomo && atomo != 0)
                .map_or(0, |b| b.1);
                match d[0] {
                    0 => x.estados &= !bit,
                    1 => x.estados |= bit,
                    2 => x.estados ^= bit,
                    _ => {}
                }
            }
            let cambiados = antes ^ x.estados;
            let ahora = x.estados;
            if let Some(id) = escritorio {
                if cambiados & de::COMPLETA != 0 {
                    cambiar(s, id, if ahora & de::COMPLETA != 0 { cambio::COMPLETA } else { cambio::NO_COMPLETA });
                }
                if cambiados & ahora & de::OCULTA != 0 {
                    cambiar(s, id, cambio::MINIMIZAR);
                }
            }
            self.estado_de_wm(w);
        } else if let Some(id) = escritorio {
            if tipo == a.net_active {
                cambiar(s, id, cambio::ENFOCAR);
            } else if tipo == a.wm_change_state && d[0] == 3 {
                cambiar(s, id, cambio::MINIMIZAR);
            } else if tipo == a.net_close {
                self.pedir_cierre(w);
            } else if tipo == a.net_moveresize {
                // De arriba a la izquierda en el sentido del reloj; 8 = mover.
                // Lados del escritorio: izquierda 1, derecha 2, arriba 4, abajo 8.
                let lados = match d[2] {
                    0 => Some(1 | 4),
                    1 => Some(4),
                    2 => Some(2 | 4),
                    3 => Some(2),
                    4 => Some(2 | 8),
                    5 => Some(8),
                    6 => Some(1 | 8),
                    7 => Some(1),
                    8 => Some(0),
                    _ => None,
                };
                if let Some(lados) = lados
                    && let Err(f) = s.escritorio.arrastrar(id, lados)
                {
                    eprintln!("linux: x11: no se pudo arrastrar una ventana: {}", f);
                }
            }
        }
    }
}

fn cambiar(s: &Servidor, ventana: u32, que: u32) {
    if let Err(f) = s.escritorio.cambiar(ventana, que)
        && f.error != nv::Error::NoEncontrado
    {
        eprintln!("linux: x11: no se pudo cambiar una ventana: {}", f);
    }
}
