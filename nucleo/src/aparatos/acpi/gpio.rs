//! Pines de propósito general como fuente de interrupciones.
//!
//! El controlador de los pines es de modo usuario: solo él sabe programarlos.
//! Se registra (`registrar`) con cuántos pines maneja y un puerto. Cuando
//! otro aparato toma un pin de su `GpioInt`, el núcleo crea la interrupción
//! y le deja al controlador un cambio por hacer (armar el pin); el
//! controlador la entrega con `disparar`, y si es por nivel, el pin queda
//! cerrado hasta que quien la recibe confirma (cambio `ABRIR`).
//!
//! El paquete del puerto es uno solo por controlador y no lleva datos: dice
//! que hay cambios, que se sacan de a uno (`sacar_cambio`). Un pin tiene como
//! mucho dos cambios por hacer, así que la lista está acotada.
//!
//! Los pines de `_AEI` son del firmware: su evento lo atiende el núcleo con
//! `_Lxx`, `_Exx` o `_EVT` en el hilo de `aparatos::acpi`.
//!
//! Orden de candados: estado de una interrupción → `CONTROLADORES` → puerto.
//! `disparar` y `revocar` se llaman siempre con `CONTROLADORES` suelto.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use comun::aparatos_acpi::{CambioGpio, PLAZO_EVALUAR_NS, cambio_gpio};
use comun::llamadas::{Error, paquete};
use comun::recursos_acpi::{ModoInterrupcion, Polaridad, Recurso, recursos};

use super::super::interrupcion::InterrupcionUsuario;
use super::{Trabajo, encargar};
use crate::acpi::aml::{self, Valor};
use crate::objetos::{Puerto, ReservaPaquete};
use crate::sinc::Candado;

/// Pines que un controlador puede declarar.
const MAX_PINES: u32 = 4096;

/// Cómo se arma un pin.
#[derive(Clone, Copy, Debug)]
pub struct Configuracion {
    modo: u32,
    resistencia: u8,
    rebote_cms: u16,
}

impl Configuracion {
    pub fn de(modo: ModoInterrupcion, resistencia: u8, rebote_cms: u16) -> Configuracion {
        let polaridad = match modo.polaridad {
            Polaridad::Alta => 0,
            Polaridad::Baja => 1,
            Polaridad::Ambas => 2,
        };
        Configuracion {
            modo: u32::from(modo.flanco) | (polaridad << 1) | (u32::from(modo.despierta) << 3),
            resistencia,
            rebote_cms,
        }
    }

    fn por_nivel(&self) -> bool {
        self.modo & 1 == 0
    }
}

/// Quién recibe un pin.
enum Receptor {
    Usuario(Arc<InterrupcionUsuario>),
    /// Un evento de `_AEI`: el método y si es por nivel.
    Firmware { metodo: String, con_argumento: bool, nivel: bool },
}

struct Controlador {
    /// Entrega del aparato que lo registró.
    id: u64,
    ruta: String,
    pines: u32,
    reserva: Arc<ReservaPaquete>,
    receptores: BTreeMap<u32, Receptor>,
    cambios: VecDeque<CambioGpio>,
}

static CONTROLADORES: Candado<Vec<Controlador>> = Candado::new(Vec::new());

impl Controlador {
    /// Deja un cambio por hacer y avisa.
    fn pedir(&mut self, cambio: CambioGpio) {
        match cambio.cambio {
            cambio_gpio::ABRIR if self.cambios.iter().any(|c| c.pin == cambio.pin) => {}
            cambio_gpio::DESARMAR => {
                self.cambios.retain(|c| c.pin != cambio.pin);
                self.cambios.push_back(cambio);
            }
            _ => self.cambios.push_back(cambio),
        }
        // Si el paquete anterior sigue en la cola, el dueño ya sabe.
        let _ = self.reserva.encolar(0, [0; 4]);
    }

    fn armar(&mut self, pin: u32, c: &Configuracion) {
        self.pedir(CambioGpio {
            pin,
            cambio: cambio_gpio::ARMAR,
            modo: c.modo,
            resistencia: u32::from(c.resistencia),
            rebote_cms: u32::from(c.rebote_cms),
            reservado: 0,
        });
    }

    fn cambio_simple(&mut self, pin: u32, cambio: u32) {
        self.pedir(CambioGpio { pin, cambio, ..CambioGpio::default() });
    }
}

/// `orden::GPIO_REGISTRAR`: el aparato `ruta` (entrega `id`) maneja `pines`.
pub fn registrar(id: u64, ruta: &str, puerto: &Arc<Puerto>, clave: u64, pines: u32) -> Result<(), Error> {
    if pines == 0 || pines > MAX_PINES {
        return Err(Error::ArgumentoInvalido);
    }
    let reserva = puerto.reservar(clave, paquete::GPIO)?;
    let nuevo = Controlador {
        id,
        ruta: String::from(ruta),
        pines,
        reserva: reserva.clone(),
        receptores: BTreeMap::new(),
        cambios: VecDeque::new(),
    };
    let sobra = {
        let mut lista = CONTROLADORES.lock();
        if lista.iter().any(|c| c.ruta == ruta) || lista.try_reserve(1).is_err() {
            Some(nuevo)
        } else {
            lista.push(nuevo);
            None
        }
    };
    if sobra.is_some() {
        reserva.retirar();
        return Err(Error::YaExiste);
    }
    encargar(Trabajo::EventosDePines { controlador: id, ruta: String::from(ruta) });
    Ok(())
}

/// Quita el controlador de la entrega `id`: quienes esperaban sus pines ven
/// su interrupción cerrada.
pub(super) fn quitar(id: u64) {
    let quitado = {
        let mut lista = CONTROLADORES.lock();
        lista.iter().position(|c| c.id == id).map(|i| lista.swap_remove(i))
    };
    let Some(c) = quitado else { return };
    for receptor in c.receptores.values() {
        if let Receptor::Usuario(i) = receptor {
            i.revocar();
        }
    }
    c.reserva.retirar();
}

/// Toma el pin `pin` del controlador `ruta` y pide que se arme.
/// `DebeEsperar` si ese controlador todavía no se registró.
pub fn tomar(ruta: &str, pin: u32, c: Configuracion) -> Result<Arc<InterrupcionUsuario>, Error> {
    let mut lista = CONTROLADORES.lock();
    let controlador = lista.iter_mut().find(|x| x.ruta == ruta).ok_or(Error::DebeEsperar)?;
    if pin >= controlador.pines {
        return Err(Error::FueraDeRango);
    }
    if controlador.receptores.contains_key(&pin) {
        return Err(Error::Ocupado);
    }
    let i = InterrupcionUsuario::de_pin(controlador.id, pin, c.por_nivel());
    controlador.receptores.insert(pin, Receptor::Usuario(i.clone()));
    controlador.armar(pin, &c);
    Ok(i)
}

/// `orden::GPIO_CAMBIO`: el siguiente cambio por hacer.
pub fn sacar_cambio(id: u64) -> Result<Option<CambioGpio>, Error> {
    let mut lista = CONTROLADORES.lock();
    let c = lista.iter_mut().find(|c| c.id == id).ok_or(Error::EstadoIncorrecto)?;
    Ok(c.cambios.pop_front())
}

/// `orden::GPIO_DISPARAR`: el pin se activó.
pub fn disparar(id: u64, pin: u32) -> Result<(), Error> {
    let receptor = {
        let lista = CONTROLADORES.lock();
        let c = lista.iter().find(|c| c.id == id).ok_or(Error::EstadoIncorrecto)?;
        if pin >= c.pines {
            return Err(Error::FueraDeRango);
        }
        match c.receptores.get(&pin) {
            Some(Receptor::Usuario(i)) => Some(i.clone()),
            Some(Receptor::Firmware { .. }) => None,
            // Se desarmó mientras el controlador lo atendía.
            None => return Err(Error::NoEncontrado),
        }
    };
    match receptor {
        Some(i) => i.disparar(),
        None => encargar(Trabajo::Pin { controlador: id, pin }),
    }
    Ok(())
}

/// Quien recibe el pin confirmó: hay que volver a abrirlo. La llama
/// `InterrupcionUsuario::confirmar`, con su estado tomado.
pub(in crate::aparatos) fn abrir(id: u64, pin: u32) -> Result<(), Error> {
    let mut lista = CONTROLADORES.lock();
    let c = lista.iter_mut().find(|c| c.id == id).ok_or(Error::ParCerrado)?;
    c.cambio_simple(pin, cambio_gpio::ABRIR);
    Ok(())
}

/// La interrupción `interrupcion` del pin se cerró.
pub(in crate::aparatos) fn desarmar(id: u64, pin: u32, interrupcion: u64) {
    let quitado = {
        let mut lista = CONTROLADORES.lock();
        let Some(c) = lista.iter_mut().find(|c| c.id == id) else { return };
        let es_esa = matches!(c.receptores.get(&pin), Some(Receptor::Usuario(i)) if crate::objetos::Objeto::id(&**i) == interrupcion);
        if !es_esa {
            return;
        }
        c.cambio_simple(pin, cambio_gpio::DESARMAR);
        c.receptores.remove(&pin)
    };
    // La referencia se suelta fuera del candado.
    drop(quitado);
}

// --- Eventos del firmware (`_AEI`) ----------------------------------------------------------

/// Lee `_AEI` del controlador y arma sus pines. En el hilo de `aparatos::acpi`.
pub(super) fn armar_eventos(id: u64, ruta: &str) {
    if !aml::existe_en(ruta, "_AEI") {
        return;
    }
    let plantilla = match aml::evaluar_valor_en(ruta, "_AEI", &[], PLAZO_EVALUAR_NS) {
        Ok(Valor::Bufer(b)) => b,
        Ok(otro) => {
            crate::error!("aparatos: {}._AEI no es una plantilla de recursos: {}", ruta, otro);
            return;
        }
        Err(e) => {
            crate::error!("aparatos: no se pudo evaluar {}._AEI: {}", ruta, e);
            return;
        }
    };
    let con_evt = aml::existe_en(ruta, "_EVT");
    let mut armados = 0usize;
    for r in recursos(&plantilla) {
        let (modo, resistencia, rebote_cms, pines) = match r {
            Ok(Recurso::GpioInterrupcion { modo, resistencia, rebote_cms, pines, .. }) => (modo, resistencia, rebote_cms, pines),
            Ok(_) => continue,
            Err(e) => {
                crate::error!("aparatos: {}._AEI está mal formado en el byte {}", ruta, e.posicion);
                break;
            }
        };
        let c = Configuracion::de(modo, resistencia, rebote_cms);
        for pin in pines.iterar() {
            let propio = format!("_{}{:02X}", if modo.flanco { 'E' } else { 'L' }, pin);
            let (metodo, con_argumento) = if pin <= 0xFF && aml::existe_en(ruta, &propio) {
                (propio, false)
            } else if con_evt {
                (String::from("_EVT"), true)
            } else {
                crate::aviso!("aparatos: el pin {} de {}._AEI no tiene método", pin, ruta);
                continue;
            };
            let mut lista = CONTROLADORES.lock();
            let Some(controlador) = lista.iter_mut().find(|c| c.id == id) else { return };
            if pin >= controlador.pines || controlador.receptores.contains_key(&pin) {
                drop(lista);
                crate::aviso!("aparatos: el pin {} de {}._AEI no se pudo tomar", pin, ruta);
                continue;
            }
            controlador
                .receptores
                .insert(pin, Receptor::Firmware { metodo, con_argumento, nivel: !modo.flanco });
            controlador.armar(pin, &c);
            armados += 1;
        }
    }
    crate::info!("aparatos: {} eventos de pines del firmware en {}", armados, ruta);
}

/// Evalúa el método de un pin de `_AEI` y, si es por nivel, lo vuelve a abrir.
pub(super) fn atender_evento(id: u64, pin: u32) {
    let (ruta, metodo, con_argumento, nivel) = {
        let lista = CONTROLADORES.lock();
        let Some(c) = lista.iter().find(|c| c.id == id) else { return };
        match c.receptores.get(&pin) {
            Some(Receptor::Firmware { metodo, con_argumento, nivel }) => (c.ruta.clone(), metodo.clone(), *con_argumento, *nivel),
            _ => return,
        }
    };
    let argumento = [Valor::Entero(u64::from(pin))];
    let argumentos: &[Valor] = if con_argumento { &argumento } else { &[] };
    if let Err(e) = aml::evaluar_valor_en(&ruta, &metodo, argumentos, PLAZO_EVALUAR_NS) {
        crate::error!("aparatos: el evento del pin {} de {} falló: {}", pin, ruta, e);
    }
    if nivel {
        let _ = abrir(id, pin);
    }
}
