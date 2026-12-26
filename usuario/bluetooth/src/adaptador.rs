//! El chip: el `gestor` lo halla en cualquier bus (USB, serie, SDIO o PCI),
//! carga su módulo, vigila que siga ahí y vuelve a intentar. Aquí se decide
//! cuál se usa: un adaptador a la vez, el primero; los demás quedan de reserva.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use administrador::Cliente as Administrador;
use biblioteca as nv;
use controlador::cargador::{Cargado, Modulos};
use controlador::catalogo::Cliente as Catalogo;
use controlador::familias::bluetooth::Bluetooth;
use controlador::gestor::{Ajustes, Cambio, Clave, Gestor, Nuevo, Politica};
use controlador::remoto::acpi::{FuenteGpio, SinGpio};
use controlador::remoto::gpio::PorAdministrador;
use nv::{Canal, Puerto, eprintln};

/// Desde aquí, las claves del puerto que usa el gestor.
const BASE_GESTOR: u64 = 1 << 40;

static MODULOS: Modulos = Modulos::nuevos();

/// Qué cambió con el chip.
#[derive(Default)]
pub struct Paso {
    /// Arrancó: hay que configurarlo.
    pub listo: bool,
    /// El que estaba en marcha se fue: sus enlaces ya no existen.
    pub perdido: bool,
}

pub struct Adaptador {
    gestor: Option<Gestor<Bluetooth>>,
    /// Los de la familia que se conocen.
    conocidos: Vec<Box<Nuevo>>,
    elegido: Option<u32>,
    pub control: Option<Cargado<Bluetooth>>,
    /// El usuario lo quiere encendido.
    encendido: bool,
    /// Por qué no hay chip.
    pub problema: String,
}

impl Adaptador {
    pub fn nuevo(puerto: &Puerto, administrador: Option<Canal>, catalogo: Option<Arc<Catalogo>>) -> Adaptador {
        let administrador = administrador.map(Administrador::nuevo);
        // Las líneas GPIO de un chip por serie o SDIO son de quien maneja los pines.
        let gpio: Arc<dyn FuenteGpio> = match administrador.as_ref().map(Administrador::conectar) {
            Some(Ok(a)) => Arc::new(PorAdministrador::nuevo(a)),
            _ => Arc::new(SinGpio),
        };
        let ajustes = Ajustes {
            servicio: "bluetooth",
            que: "Bluetooth",
            base: BASE_GESTOR,
            politica: Politica::CRECIENTE,
            gpio,
            vecino_propio: None,
            entregar: None,
        };
        let mut problema = String::from("no hay adaptador Bluetooth");
        let gestor = match Gestor::nuevo(ajustes, puerto, administrador, catalogo, &MODULOS) {
            Ok(g) => Some(g),
            Err(e) => {
                problema = alloc::format!("no se puede tomar ningún adaptador: {} ({:?})", e.nombre(), e);
                eprintln!("bluetooth: {problema}");
                None
            }
        };
        Adaptador { gestor, conocidos: Vec::new(), elegido: None, control: None, encendido: true, problema }
    }

    /// Mira los aparatos que ya hay y se suscribe a los que aparezcan.
    pub fn empezar(&mut self) -> Paso {
        let cambios = self.gestor.as_mut().map(Gestor::descubrir).unwrap_or_default();
        self.aplicar(cambios)
    }

    pub fn clave(&self, clave: u64) -> Clave {
        self.gestor.as_ref().map_or(Clave::Ajena, |g| g.clave(clave))
    }

    /// El número con que el gestor conoce al que se usa.
    pub fn elegido(&self) -> Option<u32> {
        self.elegido
    }

    pub fn atender(&mut self, clave: u64) -> Paso {
        let cambios = self.gestor.as_mut().map(|g| g.atender(clave)).unwrap_or_default();
        self.aplicar(cambios)
    }

    pub fn vencer(&mut self) -> Paso {
        let cambios = self.gestor.as_mut().map(Gestor::vencer).unwrap_or_default();
        self.aplicar(cambios)
    }

    pub fn plazo(&self) -> Option<i64> {
        self.gestor.as_ref().map(Gestor::proximo_plazo).filter(|&t| t != i64::MAX)
    }

    fn aplicar(&mut self, cambios: Vec<Cambio<Bluetooth>>) -> Paso {
        let mut paso = Paso::default();
        let mut cola: VecDeque<Cambio<Bluetooth>> = cambios.into();
        while let Some(c) = cola.pop_front() {
            let Some(gestor) = &mut self.gestor else { break };
            match c {
                Cambio::Nuevo(n) => {
                    if self.elegido.is_none() {
                        self.elegido = Some(n.id);
                        if self.encendido {
                            cola.extend(gestor.adoptar(&n, "bluetooth"));
                        }
                    }
                    self.conocidos.push(n);
                }
                Cambio::Arrancado { id, controlador, notas } => {
                    for n in notas {
                        eprintln!("bluetooth: {n}");
                    }
                    if self.elegido == Some(id) && self.encendido {
                        self.control = Some(controlador);
                        self.problema.clear();
                        paso.listo = true;
                    } else {
                        // Se apagó mientras arrancaba: soltarlo detiene el chip.
                        drop(controlador);
                        cola.extend(gestor.soltado(id));
                        gestor.descartar(id);
                    }
                }
                Cambio::Soltar { id } => {
                    if self.elegido == Some(id) && self.control.take().is_some() {
                        self.problema = String::from("el adaptador dejó de responder");
                        paso.perdido = true;
                        cola.extend(gestor.soltado(id));
                    } else {
                        cola.extend(gestor.soltado(id));
                        gestor.descartar(id);
                    }
                }
                Cambio::Quitado { id } => {
                    self.conocidos.retain(|n| n.id != id);
                    if self.elegido == Some(id) {
                        paso.perdido |= self.control.take().is_some();
                        self.problema = String::from("el adaptador se retiró");
                        self.elegido = self.conocidos.first().map(|n| n.id);
                        if let Some(n) = self.conocidos.first()
                            && self.encendido
                        {
                            cola.extend(gestor.adoptar(n, "bluetooth"));
                        }
                    }
                }
                Cambio::Nota { texto, .. } => {
                    if self.control.is_none() && self.encendido {
                        self.problema = texto;
                    }
                }
            }
        }
        paso
    }

    /// Suelta el chip y lo pide otra vez en un rato.
    pub fn soltar(&mut self, motivo: &str) {
        self.problema = String::from(motivo);
        // De uno que todavía arranca no se olvida cómo vigilar su retiro.
        if self.control.take().is_some()
            && let (Some(g), Some(id)) = (&mut self.gestor, self.elegido)
        {
            g.soltado(id);
        }
    }

    /// Suelta el chip hasta que se apague y encienda.
    pub fn abandonar(&mut self, motivo: &str) {
        self.soltar(motivo);
        if let (Some(g), Some(id)) = (&mut self.gestor, self.elegido) {
            g.descartar(id);
        }
    }

    pub fn encendido(&self) -> bool {
        self.encendido
    }

    pub fn encender(&mut self, si: bool) -> Paso {
        self.encendido = si;
        if !si {
            self.abandonar("apagado");
            return Paso::default();
        }
        // El que ya está en marcha no se pide de nuevo (`adoptar` lo sabe).
        self.problema = String::from("poniendo en marcha el adaptador");
        let id = self.elegido;
        let cambios = match (&mut self.gestor, self.conocidos.iter().find(|n| Some(n.id) == id)) {
            (Some(g), Some(n)) => g.adoptar(n, "bluetooth"),
            _ => {
                self.problema = String::from("no hay adaptador Bluetooth");
                Vec::new()
            }
        };
        self.aplicar(cambios)
    }

    pub fn dormir(&mut self) {
        if let Some(g) = &mut self.gestor {
            g.dormir();
        }
    }

    /// El que estaba en marcha ya se suspendió: se le dice a quien maneja su bus.
    pub fn dormidos(&self) {
        if let Some(g) = &self.gestor {
            g.dormidos();
        }
    }

    pub fn despertar(&mut self) {
        if let Some(g) = &mut self.gestor {
            g.despertar();
        }
    }
}
