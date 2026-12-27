//! El punto de extensión para perfiles dentro del servicio.
//!
//! Un perfil usa la pila (L2CAP, GATT, SDP, RFCOMM, voz e isócronos) y recibe
//! lo que ella cuenta. Se agrega con un archivo en `perfiles/` y una línea en
//! `perfiles::todos`.
//!
//! El servicio hace por todos lo que se repite: pregunta una vez por los
//! servicios de cada aparato (SDP y GATT, con caché), publica en el
//! administrador los aparatos que un perfil ofrece a otras familias
//! ([`Puentes`]) y guarda en disco lo que un perfil quiera conservar
//! ([`Guardado`]).

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec::Vec;

use administrador::AparatoPublicado;
use biblioteca::canal::ManijaRecibida;
use bluetooth_pila::datos::Direccion;
use bluetooth_pila::gatt::ServicioRemoto;
use bluetooth_pila::sdp::Registro;
use bluetooth_pila::{Pila, Suceso};

/// Lo que un perfil tiene a mano.
pub struct Contexto<'a> {
    pub pila: &'a mut Pila,
    /// Reloj monótono, en ns.
    pub ahora: i64,
    /// Textos para quien esté suscrito.
    pub avisos: &'a mut Vec<String>,
    /// Los aparatos que se publican para otras familias.
    pub puentes: &'a mut Puentes,
    /// Lo que sobrevive a un reinicio.
    pub guardado: &'a mut Guardado,
}

/// Lo que se le pide al servicio sobre un aparato publicado.
pub enum Accion {
    /// `crudo`: los mensajes del módulo llegan tal cual, sin número de
    /// petición (protocolos como el de `hid::bluetooth`).
    Publicar { perfil: &'static str, ficha: u32, aparato: AparatoPublicado, crudo: bool },
    Retirar(u32),
    /// Algo que el módulo no pidió.
    Enviar(u32, Vec<u8>),
    /// La respuesta a la petición `id` del módulo.
    Responder(u32, u32, Vec<u8>),
}

/// Lo que pasó en un aparato publicado.
pub enum SucesoPuente {
    /// Alguien lo tomó: ya se le puede mandar.
    Abierto,
    /// Un mensaje del módulo; con `id` distinto de 0 espera respuesta. En los
    /// publicados en crudo `id` es siempre 0.
    Mensaje { id: u32, datos: Vec<u8> },
    /// El módulo lo soltó (puede volver a tomarse).
    Cerrado,
    /// No se pudo publicar.
    Fallo(String),
}

#[derive(Default)]
pub struct Puentes {
    pub acciones: Vec<Accion>,
    siguiente: u32,
}

impl Puentes {
    /// Publica un aparato y devuelve la ficha con que se lo nombra aquí.
    pub fn publicar(&mut self, perfil: &'static str, aparato: AparatoPublicado) -> u32 {
        self.nuevo(perfil, aparato, false)
    }

    /// Como [`Puentes::publicar`], con los mensajes sin número de petición.
    pub fn publicar_crudo(&mut self, perfil: &'static str, aparato: AparatoPublicado) -> u32 {
        self.nuevo(perfil, aparato, true)
    }

    fn nuevo(&mut self, perfil: &'static str, aparato: AparatoPublicado, crudo: bool) -> u32 {
        self.siguiente = self.siguiente.saturating_add(1);
        let ficha = self.siguiente;
        self.acciones.push(Accion::Publicar { perfil, ficha, aparato, crudo });
        ficha
    }

    pub fn retirar(&mut self, ficha: u32) {
        self.acciones.push(Accion::Retirar(ficha));
    }

    pub fn enviar(&mut self, ficha: u32, datos: Vec<u8>) {
        self.acciones.push(Accion::Enviar(ficha, datos));
    }

    pub fn responder(&mut self, ficha: u32, id: u32, datos: Vec<u8>) {
        if id != 0 {
            self.acciones.push(Accion::Responder(ficha, id, datos));
        }
    }
}

/// Lo que cada perfil guarda, por su nombre.
#[derive(Default)]
pub struct Guardado {
    pub datos: BTreeMap<String, Vec<u8>>,
    pub sucios: BTreeSet<String>,
}

impl Guardado {
    pub fn leer(&self, nombre: &str) -> Option<&[u8]> {
        self.datos.get(nombre).map(Vec::as_slice)
    }

    pub fn poner(&mut self, nombre: &str, datos: Vec<u8>) {
        if self.leer(nombre) != Some(datos.as_slice()) {
            self.datos.insert(String::from(nombre), datos);
            self.sucios.insert(String::from(nombre));
        }
    }
}

pub trait Perfil: Send {
    fn nombre(&self) -> &'static str;

    /// Una vez, al arrancar: publicar servicios (SDP, GATT), escuchar PSM y
    /// canales de RFCOMM. La pila los conserva aunque el chip se reinicie.
    fn instalar(&mut self, _ctx: &mut Contexto) {}

    /// La máquina va a dormir (`true`) o acaba de volver.
    fn energia(&mut self, _ctx: &mut Contexto, _dormir: bool) {}

    /// Una conexión con `sonido` para reproducir lo que llegue; quien la use se
    /// la queda.
    fn salida_de_audio(&mut self, _canal: &mut Option<biblioteca::Canal>) {}

    /// La conexión con `red`; quien la use se la queda.
    fn red(&mut self, _canal: &mut Option<biblioteca::Canal>) {}

    /// Para que ponga sus propias esperas en el puerto del servicio, con claves
    /// desde `base`; [`Perfil::listo`] llega con lo que haya sumado.
    fn observar(&mut self, _puerto: &biblioteca::Puerto, _base: u64) {}

    fn listo(&mut self, _ctx: &mut Contexto, _ficha: u64) {}

    /// Llegó lo guardado del disco (después de `instalar`).
    fn cargado(&mut self, _ctx: &mut Contexto) {}

    fn conectado(&mut self, _ctx: &mut Contexto, _d: Direccion) {}

    fn desconectado(&mut self, _ctx: &mut Contexto, _d: Direccion) {}

    /// Los registros SDP de un aparato (BR/EDR).
    fn servicios(&mut self, _ctx: &mut Contexto, _d: Direccion, _registros: &[Registro]) {}

    /// Los servicios GATT de un aparato (LE), del aparato o de la caché. Puede
    /// llegar dos veces en una conexión (antes y después de cifrar).
    fn atributos(&mut self, _ctx: &mut Contexto, _d: Direccion, _servicios: &[ServicioRemoto]) {}

    /// Un suceso de la pila. `true` si era suyo y nadie más debe verlo.
    fn suceso(&mut self, _ctx: &mut Contexto, _s: &Suceso) -> bool {
        false
    }

    /// Algo en un aparato que publicó.
    fn puente(&mut self, _ctx: &mut Contexto, _ficha: u32, _s: SucesoPuente) {}

    /// Un pedido de un cliente del servicio, con las manijas que adjuntó.
    fn pedir(
        &mut self,
        _ctx: &mut Contexto,
        _d: Direccion,
        _datos: &[u8],
        _manijas: Vec<ManijaRecibida>,
    ) -> Result<Vec<u8>, String> {
        Err(String::from("este perfil no recibe pedidos"))
    }

    /// Lo que sabe de un aparato, en una línea.
    fn detalle(&self, _d: Direccion) -> Option<String> {
        None
    }

    /// Carga de su batería, 0 a 100.
    fn bateria(&self, _d: Direccion) -> Option<u8> {
        None
    }

    /// El próximo instante en que quiere [`Perfil::tic`].
    fn plazo(&self) -> Option<i64> {
        None
    }

    fn tic(&mut self, _ctx: &mut Contexto) {}
}
