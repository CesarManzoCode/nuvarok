//! Las familias que aloja el servicio. Cada una está en su archivo y se agrega con
//! una línea en `FAMILIAS`: el bucle de `servicio` las trata igual a todas.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use administrador::Cliente as Administrador;
use biblioteca as nv;
use controlador::catalogo::Cliente as Catalogo;
use controlador::familias::periferico::Clase;
use controlador::gestor::VecinoPropio;
use controlador::{Con, Fallo};
use nv::interfaz::Paquete;
use nv::{Canal, Error, Puerto, Recurso, eprintln};

use crate::lineas::Lineas;
use crate::protocolo::armar;
use crate::servicio::Vecino;

/// Claves del puerto que tiene cada familia, desde `Entorno::base`: alcanzan para
/// varios gestores (`controlador::gestor::ANCHO`).
pub const ANCHO: u64 = 1 << 40;

/// Lo que recibe una familia al crearse.
pub struct Entorno<'a> {
    /// El puerto del servicio.
    pub puerto: &'a Puerto,
    /// La primera de sus claves; son `ANCHO`.
    pub base: u64,
    pub administrador: &'a Administrador,
    pub catalogo: Arc<Catalogo>,
    /// Las líneas GPIO de los controladores del servicio, para sus aparatos.
    pub lineas: Arc<Lineas>,
    /// Los de `RECURSOS` que llegaron; los toma la familia que los usa.
    pub recursos: &'a mut Vec<(String, Recurso)>,
    pub(crate) vecino: Option<Vecino>,
}

impl Entorno<'_> {
    /// Otra conexión con el administrador, del mismo dueño.
    pub fn conectar(&self) -> Result<Administrador, Fallo> {
        self.administrador.conectar_canal_mismo_dueno().map(Administrador::nuevo).con("administrador: CONECTAR_MISMO_DUENO")
    }

    /// Para `Ajustes::vecino_propio`.
    pub fn vecino_propio(&self) -> Option<VecinoPropio> {
        let v = self.vecino.clone()?;
        Some(Box::new(move |e: &administrador::EntradaAparato| v(e)))
    }
}

/// A quién se le contesta una orden: se puede mover a otro hilo.
pub struct Responder {
    pub(crate) canal: Canal,
    pub(crate) id: u32,
}

impl Responder {
    pub fn dar(self, texto: &str) {
        // Quien preguntó se pudo haber ido.
        let _ = self.canal.responder(self.id, &armar(0, texto));
    }

    pub fn fallar(self, e: Error, texto: &str) {
        let _ = self.canal.responder(self.id, &armar(-(e as i64) as i32, texto));
    }
}

/// Cuántos aparatos se tuvieron que retomar o fallaron al despertar.
#[derive(Clone, Copy, Debug, Default)]
pub struct AlDespertar {
    pub retomados: u32,
    pub fallidos: u32,
}

/// Una familia dentro del servicio. Todo corre en el hilo del servicio, que atiende
/// interrupciones: nada debe esperar mucho.
pub trait Hospedada {
    /// Llegó un paquete con una de sus claves.
    fn atender(&mut self, paquete: &Paquete);
    /// Cuándo hay que llamar a `vencer` (monotónico, ns).
    fn proximo_plazo(&self) -> i64 {
        i64::MAX
    }
    fn vencer(&mut self) {}
    /// El sistema va a dormir. Se llama en el orden inverso al de `FAMILIAS`: los
    /// buses duermen los últimos.
    fn suspender(&mut self);
    /// Despertó, o se canceló la suspensión. En el orden de `FAMILIAS`.
    fn reanudar(&mut self) -> AlDespertar;
    /// Todo lo que sabe, en líneas.
    fn describir(&self) -> String;
    /// Una orden del usuario, sin el nombre de la familia.
    fn orden(&mut self, _linea: &str, responder: Responder) {
        responder.dar("esta familia no tiene órdenes");
    }
    /// Una conexión con su protocolo propio; sin él, se cierra.
    fn conectar(&mut self, _canal: Canal) {}
    /// Como `conectar`, para una conexión sin lo que la familia reserva
    /// (`limitada`) o que luego se le quita (`marca`). `false` si la familia no
    /// sabe hacerlo, y entonces se cierra.
    fn conectar_con(&mut self, _canal: Canal, _limitada: bool, _marca: Option<u32>) -> bool {
        false
    }
    /// Cierra sus conexiones con esa marca.
    fn revocar(&mut self, _marca: u32) {}
    /// Como `conectar`, para quien puede manejar las huellas (`usuarios`); sin
    /// ellas la familia no la tiene y se cierra.
    fn conectar_con_huella(&mut self, _canal: Canal) {}
    /// Dónde guardar lo suyo: un canal con `archivos`. Solo lo da quien tiene
    /// la conexión con el servicio.
    fn almacen(&mut self, _archivos: Canal) {}
    /// Una operación del protocolo que es de una familia (abrir un periférico).
    /// `limite`: las clases que la conexión puede tocar, si está limitada. Con
    /// `None` la atendió; si no es suya, devuelve lo que recibió.
    fn pedido(
        &mut self,
        _operacion: u32,
        _texto: &str,
        canal: Option<Canal>,
        _limite: Option<&[Clase]>,
        responder: Responder,
    ) -> Option<(Option<Canal>, Responder)> {
        Some((canal, responder))
    }
}

pub struct Alojada {
    pub nombre: &'static str,
    pub crear: fn(&mut Entorno<'_>) -> Result<Box<dyn Hospedada>, Fallo>,
}

/// Los buses van primero: de ellos cuelgan los aparatos de las demás.
pub static FAMILIAS: &[Alojada] = &[
    Alojada { nombre: "buses", crear: crate::equipo::crear },
    Alojada { nombre: "usbc", crear: crate::enlace_usbc::crear },
    // Antes que thunderbolt, que se queda con el recurso del ACPI.
    Alojada { nombre: "plataforma", crear: crate::plataforma::crear },
    // `modem` también: reinicia sus módems por el ACPI.
    Alojada { nombre: "modem", crear: crate::modem::crear },
    Alojada { nombre: "thunderbolt", crear: crate::thunderbolt::crear },
    // Detrás de `buses`: lo que cuelga de un bus duerme antes que él.
    Alojada { nombre: "periferico", crear: crate::periferico::crear },
];

/// Crea las que se puedan: una que falla no detiene a las otras.
pub(crate) fn crear_todas(e: &mut Entorno<'_>, primera_base: u64) -> Vec<(&'static str, u64, Box<dyn Hospedada>)> {
    let mut listas = Vec::new();
    for (n, f) in FAMILIAS.iter().enumerate() {
        e.base = primera_base + n as u64 * ANCHO;
        match (f.crear)(e) {
            Ok(h) => listas.push((f.nombre, e.base, h)),
            Err(x) => eprintln!("buses: la familia {} no arrancó: {}", f.nombre, x),
        }
    }
    listas
}
