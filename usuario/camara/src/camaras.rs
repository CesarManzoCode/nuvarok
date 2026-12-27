//! Las cámaras que ven los programas: las de un controlador que las da enteras
//! y las que se arman con un sensor, un receptor y quien da energía. Aquí van
//! las capturas, los flujos de cada programa, la conversión y las fotos.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::Fallo;
use controlador::cargador::Cargado;
use controlador::familias::camara::{
    Abierto, Bufer, Camara, ClaseSensor, Consulta, Control, ControladorCamara, Empaquetado, Extension, Formato, InfoCamara,
    InfoControl, Intervalos, Modo, ModoSensor, OrdenBayer, Pedido, TipoControl,
};
use controlador::remoto::acpi::normal;
use controlador::smbios::Equipo as Placa;
use nv::canal::Buzon;
use nv::tiempo::monotonico;
use nv::{Canal, Error, Memoria};

use crate::crudo::{self, Ajustes, Automaticos, Rango};
use crate::imagen::{self, Planos};
use crate::protocolo::{self, suceso};
use crate::servicio::mensaje;

/// Un controlador en marcha.
pub struct Equipo {
    pub id: u32,
    pub nombre: String,
    pub controlador: Cargado<Camara>,
}

pub type Controlador = dyn ControladorCamara;

pub fn equipo(equipos: &mut [Equipo], id: u32) -> Option<&mut Controlador> {
    equipos.iter_mut().find(|e| e.id == id).map(|e| &mut **e.controlador)
}

/// Lo que no se pudo y por qué.
pub struct Negado {
    pub error: Error,
    pub texto: String,
}

impl Negado {
    pub fn nuevo(error: Error, texto: impl Into<String>) -> Negado {
        Negado { error, texto: texto.into() }
    }
}

impl From<Fallo> for Negado {
    fn from(f: Fallo) -> Negado {
        Negado { error: f.error(), texto: f.texto }
    }
}

fn no_hay(que: &str) -> Negado {
    Negado::nuevo(Error::NoEncontrado, format!("{} ya no está", que))
}

/// Lo que hay que contarle al dueño.
pub enum Aviso {
    EnUso { camara: u32, en_uso: bool, programa: String },
    Nota(String),
}

/// Búferes de una captura y de un flujo de programa.
const BUFERES_CAPTURA: usize = 4;
const MIN_BUFERES: u32 = 2;
const MAX_BUFERES: u32 = 16;
/// Flujos abiertos a la vez como mucho.
const MAX_FLUJOS: usize = 64;
/// Cuadros que se dejan pasar antes de una foto, para que la imagen se asiente.
const PREVIOS_FOTO: u32 = 2;
const PREVIOS_FOTO_CRUDA: u32 = 24;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Origen {
    Directa { equipo: u32, local: u8 },
    Compuesta { sensor: u32, receptor: u32, energia: Option<u32>, motor: Option<u32>, puerto: u8 },
}

struct Logica {
    numero: u32,
    origen: Origen,
    info: InfoCamara,
    /// Los modos que se capturan del aparato, sin las conversiones.
    propios: Vec<Modo>,
    /// En las compuestas, el modo del sensor de cada uno de `propios`.
    sensor: Vec<(usize, ModoSensor, Abierto)>,
    reloj_hz: u32,
    /// El `_HID` del sensor de una compuesta.
    hid: String,
}

struct Revelado {
    ajustes: Ajustes,
    automaticos: Automaticos,
    orden: OrdenBayer,
    bits: u8,
    empaquetado: Empaquetado,
    muestras: Vec<u16>,
}

struct Captura {
    camara: u32,
    pedido: Pedido,
    abierto: Abierto,
    /// Índice en `Logica::sensor`.
    modo: usize,
    buferes: Vec<Arc<Bufer>>,
    activa: bool,
    revelado: Option<Revelado>,
    cuadros: u64,
    defectuosos: u64,
}

struct Flujo {
    id: u32,
    conexion: u64,
    programa: String,
    camara: u32,
    salida: Abierto,
    /// Cada búfer del programa y si está libre.
    buferes: Vec<(Arc<Bufer>, bool)>,
    buzon: Buzon,
    empezado: bool,
    perdidos: u64,
    secuencia: u32,
}

struct Foto {
    camara: u32,
    conexion: u64,
    programa: String,
    pedido: Pedido,
    canal: Canal,
    /// La hace el controlador.
    propia: bool,
    previos: u32,
}

#[derive(Default)]
pub struct Camaras {
    lista: Vec<Logica>,
    capturas: Vec<Captura>,
    flujos: Vec<Flujo>,
    fotos: Vec<Foto>,
    siguiente_camara: u32,
    siguiente_flujo: u32,
    // Se reusan entre cuadros.
    crudo: Vec<u8>,
    planos: Planos,
    escalados: Planos,
    armado: Vec<u8>,
    /// La placa según SMBIOS; vacía si no se pudo leer.
    pub placa: Placa,
}

/// Equipos con un sensor montado al revés que no lo dicen ni en `SSDB` ni en
/// `_PLD`: fabricante, modelo y `_HID` del sensor.
const AL_REVES: &[(&str, &str, &str)] = &[
    ("Dell Inc.", "XPS 13 9340", "OVTI02C1"),
    ("Dell Inc.", "XPS 13 9350", "OVTI02C1"),
    ("Dell Inc.", "XPS 14 (Dell 14 Premium) DA14250", "OVTI02C1"),
    ("Dell Inc.", "XPS 14 9440", "OVTI02C1"),
    ("Dell Inc.", "XPS 16 9640", "OVTI02C1"),
    ("Dell Inc.", "XPS 16 (Dell 16 Premium) DA16250", "OVTI02C1"),
    ("Dell Inc.", "Dell Pro 14 Premium PA14260", "OVTI08F4"),
    ("Dell Inc.", "Dell 14 Premium DA14250", "OVTI02C1"),
    ("Dell Inc.", "Dell 16 Premium DA16250", "OVTI02C1"),
    ("Dell Inc.", "XPS 16 DA16260", "OVTI08F4"),
    ("Microsoft Corporation", "Surface Pro for Business 11th Edition with Intel", "OVTID858"),
    ("Microsoft Corporation", "Surface Pro 8", "INT33BE"),
    ("Microsoft Corporation", "Surface Pro 8", "OVTID858"),
    ("Microsoft Corporation", "Surface Pro 9", "OVTI5693"),
    ("SAMSUNG ELECTRONICS CO., LTD.", "960QHA", "OVTI02E1"),
    ("SAMSUNG ELECTRONICS CO., LTD.", "960XFH", "OVTI02C1"),
    ("SAMSUNG ELECTRONICS CO., LTD.", "960XFG", "OVTI02C1"),
];

fn control_de_enfoque(maximo: u32) -> InfoControl {
    InfoControl::entero(Control::Enfoque, 0, i64::from(maximo), 1, 0)
}

fn al_reves(placa: &Placa, hid: &str) -> bool {
    AL_REVES.iter().any(|(f, p, h)| *f == placa.fabricante && *p == placa.producto && *h == hid)
}

fn convertible(f: Formato) -> bool {
    imagen::se_lee(f) || matches!(f, Formato::Bayer { .. })
}

/// Agrega a `modos` las conversiones que se ofrecen de cada uno.
fn con_conversiones(propios: &[Modo]) -> Vec<Modo> {
    let mut modos = propios.to_vec();
    for m in propios.iter().filter(|m| convertible(m.formato)) {
        let mut tamanos = alloc::vec![(m.ancho, m.alto)];
        if matches!(m.formato, Formato::Bayer { .. }) {
            tamanos.push((m.ancho / 2, m.alto / 2));
        }
        for (ancho, alto) in tamanos {
            for formato in imagen::SALIDAS {
                if !modos.iter().any(|o| o.formato == formato && o.ancho == ancho && o.alto == alto) {
                    modos.push(Modo { formato, ancho, alto, intervalos: m.intervalos.clone() });
                }
            }
        }
    }
    modos
}

/// El modo de captura que mejor sirve a un pedido.
fn elegir(propios: &[Modo], pedido: &Pedido) -> Option<usize> {
    let quiere_ancho = if pedido.ancho == 0 { u32::MAX } else { pedido.ancho };
    let quiere_alto = if pedido.alto == 0 { u32::MAX } else { pedido.alto };
    propios
        .iter()
        .enumerate()
        .filter(|(_, m)| m.formato == pedido.formato || (imagen::se_escribe(pedido.formato) && convertible(m.formato)))
        .min_by_key(|(_, m)| {
            let cubre = m.ancho >= quiere_ancho && m.alto >= quiere_alto;
            let area = u64::from(m.ancho) * u64::from(m.alto);
            let tarda = pedido.intervalo != 0 && m.intervalos.elegir(pedido.intervalo) > pedido.intervalo.saturating_add(pedido.intervalo / 8);
            let area = if cubre { area } else { u64::MAX - area };
            (!cubre, area, tarda, m.formato != pedido.formato, m.formato.comprimido())
        })
        .map(|(i, _)| i)
}

impl Camaras {
    pub fn informes(&self) -> Vec<(u32, InfoCamara)> {
        self.lista.iter().map(|c| (c.numero, c.info.clone())).collect()
    }

    fn logica(&self, numero: u32) -> Result<&Logica, Negado> {
        self.lista.iter().find(|c| c.numero == numero).ok_or_else(|| no_hay(&format!("la cámara {}", numero)))
    }

    pub fn describir(&self) -> String {
        let mut t = String::new();
        for c in &self.lista {
            let como = match c.origen {
                Origen::Directa { equipo, local } => format!("del equipo {} (cámara {})", equipo, local),
                Origen::Compuesta { sensor, receptor, energia, motor, puerto } => {
                    format!("sensor {}, receptor {} puerto {}, energía {:?}, enfoque {:?}", sensor, receptor, puerto, energia, motor)
                }
            };
            t.push_str(&format!("cámara {}: {} ({}), {} modos\n", c.numero, c.info.nombre, como, c.propios.len()));
            if let Some(k) = self.capturas.iter().find(|k| k.camara == c.numero) {
                t.push_str(&format!(
                    "  captura {} {}x{}: {}, {} cuadros, {} defectuosos\n",
                    k.abierto.formato.nombre(),
                    k.abierto.ancho,
                    k.abierto.alto,
                    if k.activa { "en marcha" } else { "parada" },
                    k.cuadros,
                    k.defectuosos
                ));
            }
        }
        for f in &self.flujos {
            t.push_str(&format!(
                "flujo {} de «{}»: cámara {}, {} {}x{}, {} cuadros perdidos por falta de búfer\n",
                f.id,
                f.programa,
                f.camara,
                f.salida.formato.nombre(),
                f.salida.ancho,
                f.salida.alto,
                f.perdidos
            ));
        }
        t
    }

    // --- Componer -------------------------------------------------------------------------------

    /// Rehace la lista con los equipos que hay. `true` si cambió.
    pub fn recomponer(&mut self, equipos: &mut [Equipo], avisos: &mut Vec<Aviso>) -> bool {
        let mut nuevas: Vec<Logica> = Vec::new();
        for e in equipos.iter_mut() {
            for (local, info) in e.controlador.camaras().into_iter().enumerate().take(32) {
                let origen = Origen::Directa { equipo: e.id, local: local as u8 };
                let propios = info.modos.clone();
                let info = InfoCamara { modos: con_conversiones(&propios), ..info };
                nuevas.push(Logica { numero: 0, origen, info, propios, sensor: Vec::new(), reloj_hz: 0, hid: String::new() });
            }
        }
        // Los sensores, cada uno con el receptor de su puerto y quien lo alimenta.
        let sensores: Vec<_> = equipos.iter_mut().filter_map(|e| e.controlador.como_sensor().map(|s| (e.id, s.info()))).collect();
        for (sensor, datos) in sensores {
            let receptor = equipos.iter_mut().find_map(|e| {
                let id = e.id;
                e.controlador.como_receptor().filter(|r| r.puertos() > datos.puerto).map(|_| id)
            });
            let Some(receptor) = receptor else { continue };
            let energia = equipos
                .iter_mut()
                .find_map(|e| {
                    let id = e.id;
                    e.controlador.como_energia().filter(|p| datos.depende.contains(&normal(&p.ruta()))).map(|_| id)
                })
                .or_else(|| {
                    // Hay firmware cuyo `_DEP` apunta a otro lado: manda el cableado.
                    equipos.iter_mut().find_map(|e| {
                        let id = e.id;
                        e.controlador.como_energia().filter(|p| p.alimenta(&datos.hid)).map(|_| id)
                    })
                });
            let mut modos = Vec::new();
            let mut del_sensor = Vec::new();
            if let Some(r) = equipo(equipos, receptor).and_then(|c| c.como_receptor()) {
                for (i, m) in datos.modos.iter().enumerate().take(32) {
                    match r.preparar(datos.puerto, m) {
                        Ok(a) => {
                            modos.push(Modo {
                                formato: a.formato,
                                ancho: a.ancho,
                                alto: a.alto,
                                intervalos: Intervalos::Lista(alloc::vec![m.intervalo]),
                            });
                            del_sensor.push((i, *m, a));
                        }
                        Err(f) => avisos.push(Aviso::Nota(format!("{}: el receptor no toma su modo {}x{}: {}", datos.nombre, m.ancho, m.alto, f))),
                    }
                }
            }
            if modos.is_empty() {
                continue;
            }
            let info = InfoCamara {
                nombre: datos.nombre.clone(),
                posicion: datos.posicion,
                clase: datos.clase,
                modos: con_conversiones(&modos),
                fotos: Vec::new(),
                disparador: false,
                luz: energia.is_some(),
                obturador: false,
                rotacion: if al_reves(&self.placa, &datos.hid) { 180 } else { datos.rotacion },
            };
            let motor = equipos.iter_mut().find_map(|e| {
                let id = e.id;
                e.controlador.como_motor().filter(|m| normal(&m.ruta()) == normal(&datos.ruta)).map(|_| id)
            });
            let origen = Origen::Compuesta { sensor, receptor, energia, motor, puerto: datos.puerto };
            nuevas.push(Logica { numero: 0, origen, info, propios: modos, sensor: del_sensor, reloj_hz: datos.reloj_hz, hid: datos.hid.clone() });
        }
        for n in &mut nuevas {
            match self.lista.iter().find(|v| v.origen == n.origen) {
                Some(v) => n.numero = v.numero,
                None => {
                    n.numero = self.siguiente_camara;
                    self.siguiente_camara = self.siguiente_camara.wrapping_add(1);
                }
            }
        }
        let idas: Vec<u32> = self.lista.iter().map(|v| v.numero).filter(|n| !nuevas.iter().any(|m| m.numero == *n)).collect();
        let cambio = !idas.is_empty() || nuevas.len() != self.lista.len();
        for numero in idas {
            self.fallar(equipos, numero, "la cámara se retiró", avisos);
        }
        self.lista = nuevas;
        cambio
    }

    // --- Controles ------------------------------------------------------------------------------

    pub fn controles(&mut self, equipos: &mut [Equipo], numero: u32) -> Result<Vec<InfoControl>, Negado> {
        match self.logica(numero)?.origen {
            Origen::Directa { equipo: id, local } => Ok(equipo(equipos, id).ok_or_else(|| no_hay("el equipo"))?.controles(local)),
            Origen::Compuesta { sensor, motor, .. } => {
                let s = equipo(equipos, sensor).and_then(|c| c.como_sensor()).ok_or_else(|| no_hay("el sensor"))?;
                let mut lista = s.controles();
                if let Some(m) = motor.and_then(|m| equipo(equipos, m)).and_then(|c| c.como_motor()) {
                    lista.push(control_de_enfoque(m.maximo()));
                }
                let enfoque = lista.iter().any(|c| c.control == Control::Enfoque);
                if lista.iter().any(|c| c.control == Control::Exposicion) {
                    let mut modo = InfoControl::entero(Control::ModoExposicion, 1, 2, 1, 2);
                    modo.tipo = TipoControl::Menu;
                    modo.opciones = alloc::vec![1, 2];
                    lista.push(modo);
                    lista.push(InfoControl::logico(Control::BalanceAutomatico, true));
                }
                if enfoque {
                    lista.push(InfoControl::logico(Control::EnfoqueAutomatico, true));
                }
                Ok(lista)
            }
        }
    }

    pub fn leer_control(&mut self, equipos: &mut [Equipo], numero: u32, control: Control) -> Result<i64, Negado> {
        match self.logica(numero)?.origen {
            Origen::Directa { equipo: id, local } => {
                Ok(equipo(equipos, id).ok_or_else(|| no_hay("el equipo"))?.leer_control(local, control)?)
            }
            Origen::Compuesta { sensor, motor, .. } => {
                let automaticos = self.capturas.iter().find(|k| k.camara == numero).and_then(|k| k.revelado.as_ref()).map(|r| &r.automaticos);
                match control {
                    Control::ModoExposicion => Ok(if automaticos.is_none_or(|a| a.exposicion) { 2 } else { 1 }),
                    Control::BalanceAutomatico => Ok(i64::from(automaticos.is_none_or(|a| a.balance))),
                    Control::EnfoqueAutomatico => Ok(i64::from(automaticos.is_none_or(|a| a.enfoque))),
                    Control::Enfoque if motor.is_some() => {
                        let m = motor.and_then(|m| equipo(equipos, m)).and_then(|c| c.como_motor()).ok_or_else(|| no_hay("el motor de enfoque"))?;
                        Ok(i64::from(m.posicion()))
                    }
                    _ => {
                        let s = equipo(equipos, sensor).and_then(|c| c.como_sensor()).ok_or_else(|| no_hay("el sensor"))?;
                        Ok(s.leer_control(control)?)
                    }
                }
            }
        }
    }

    pub fn fijar_control(&mut self, equipos: &mut [Equipo], numero: u32, control: Control, valor: i64) -> Result<(), Negado> {
        match self.logica(numero)?.origen {
            Origen::Directa { equipo: id, local } => {
                Ok(equipo(equipos, id).ok_or_else(|| no_hay("el equipo"))?.fijar_control(local, control, valor)?)
            }
            Origen::Compuesta { sensor, motor, .. } => {
                if matches!(control, Control::ModoExposicion | Control::BalanceAutomatico | Control::EnfoqueAutomatico) {
                    let r = self
                        .capturas
                        .iter_mut()
                        .find(|k| k.camara == numero)
                        .and_then(|k| k.revelado.as_mut())
                        .ok_or_else(|| Negado::nuevo(Error::EstadoIncorrecto, "los automáticos se ajustan con la cámara capturando"))?;
                    match control {
                        Control::ModoExposicion => r.automaticos.exposicion = valor != 1,
                        Control::BalanceAutomatico => r.automaticos.balance = valor != 0,
                        _ => {
                            r.automaticos.enfoque = valor != 0;
                            r.automaticos.reenfocar();
                        }
                    }
                    return Ok(());
                }
                // Fijar a mano apaga el automático de ese control.
                if let Some(r) = self.capturas.iter_mut().find(|k| k.camara == numero).and_then(|k| k.revelado.as_mut()) {
                    match control {
                        Control::Exposicion | Control::Ganancia => r.automaticos.exposicion = false,
                        Control::Enfoque => r.automaticos.enfoque = false,
                        _ => {}
                    }
                }
                if control == Control::Enfoque
                    && let Some(m) = motor
                {
                    let m = equipo(equipos, m).and_then(|c| c.como_motor()).ok_or_else(|| no_hay("el motor de enfoque"))?;
                    return Ok(m.mover(u32::try_from(valor.max(0)).unwrap_or(u32::MAX))?);
                }
                let s = equipo(equipos, sensor).and_then(|c| c.como_sensor()).ok_or_else(|| no_hay("el sensor"))?;
                Ok(s.fijar_control(control, valor)?)
            }
        }
    }

    fn directa(&self, numero: u32) -> Result<(u32, u8), Negado> {
        match self.logica(numero)?.origen {
            Origen::Directa { equipo, local } => Ok((equipo, local)),
            Origen::Compuesta { .. } => Err(Negado::nuevo(Error::NoSoportado, "una cámara de sensor crudo no tiene unidades de extensión")),
        }
    }

    pub fn extensiones(&mut self, equipos: &mut [Equipo], numero: u32) -> Result<Vec<Extension>, Negado> {
        match self.directa(numero) {
            Ok((id, local)) => Ok(equipo(equipos, id).ok_or_else(|| no_hay("el equipo"))?.extensiones(local)),
            Err(e) if e.error == Error::NoSoportado => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }

    pub fn consultar_extension(
        &mut self,
        equipos: &mut [Equipo],
        numero: u32,
        unidad: u8,
        selector: u8,
        consulta: Consulta,
    ) -> Result<Vec<u8>, Negado> {
        let (id, local) = self.directa(numero)?;
        Ok(equipo(equipos, id).ok_or_else(|| no_hay("el equipo"))?.consultar_extension(local, unidad, selector, consulta)?)
    }

    pub fn fijar_extension(&mut self, equipos: &mut [Equipo], numero: u32, unidad: u8, selector: u8, datos: &[u8]) -> Result<(), Negado> {
        let (id, local) = self.directa(numero)?;
        Ok(equipo(equipos, id).ok_or_else(|| no_hay("el equipo"))?.fijar_extension(local, unidad, selector, datos)?)
    }

    // --- Flujos ---------------------------------------------------------------------------------

    /// La captura de una cámara, creada para `pedido` si no había.
    fn captura(&mut self, equipos: &mut [Equipo], numero: u32, pedido: &Pedido) -> Result<usize, Negado> {
        if let Some(i) = self.capturas.iter().position(|k| k.camara == numero) {
            return Ok(i);
        }
        let c = self.logica(numero)?;
        let elegido = elegir(&c.propios, pedido)
            .ok_or_else(|| Negado::nuevo(Error::NoSoportado, format!("{} no da ni se convierte a {}", c.info.nombre, pedido.formato.nombre())))?;
        let modo = &c.propios[elegido];
        let captura_pedida = Pedido {
            formato: modo.formato,
            ancho: modo.ancho,
            alto: modo.alto,
            intervalo: modo.intervalos.elegir(pedido.intervalo),
        };
        let (abierto, revelado) = match c.origen {
            Origen::Directa { equipo: id, local } => {
                (equipo(equipos, id).ok_or_else(|| no_hay("el equipo"))?.preparar(local, &captura_pedida)?, None)
            }
            Origen::Compuesta { .. } => {
                let (_, _, abierto) = c.sensor.get(elegido).ok_or_else(|| no_hay("el modo del sensor"))?;
                let revelado = match abierto.formato {
                    Formato::Bayer { orden, bits, empaquetado } => Some(Revelado {
                        ajustes: Ajustes::nuevos(bits),
                        automaticos: Automaticos::nuevos(),
                        orden,
                        bits,
                        empaquetado,
                        muestras: Vec::new(),
                    }),
                    _ => None,
                };
                (*abierto, revelado)
            }
        };
        let mut buferes = Vec::new();
        for _ in 0..BUFERES_CAPTURA {
            buferes.push(Bufer::nuevo(abierto.largo)?);
        }
        self.capturas.push(Captura {
            camara: numero,
            pedido: captura_pedida,
            abierto,
            modo: elegido,
            buferes,
            activa: false,
            revelado,
            cuadros: 0,
            defectuosos: 0,
        });
        Ok(self.capturas.len() - 1)
    }

    /// Abre un flujo. Devuelve su número, lo que entrega y sus búferes.
    pub fn abrir(
        &mut self,
        equipos: &mut [Equipo],
        conexion: u64,
        programa: &str,
        numero: u32,
        pedido: &Pedido,
        cuantos: u32,
        sucesos: Canal,
    ) -> Result<(u32, Abierto, Vec<Arc<Bufer>>), Negado> {
        if self.flujos.len() >= MAX_FLUJOS {
            return Err(Negado::nuevo(Error::SinRecursos, "hay demasiados flujos abiertos"));
        }
        let nueva = !self.capturas.iter().any(|k| k.camara == numero);
        let i = self.captura(equipos, numero, pedido)?;
        let k = self.capturas[i].abierto;
        let mismo_tamano = |a: u32, b: u32| a == 0 || a >= b;
        let salida = if pedido.formato == k.formato && mismo_tamano(pedido.ancho, k.ancho) && mismo_tamano(pedido.alto, k.alto) {
            k
        } else if imagen::se_escribe(pedido.formato) && convertible(k.formato) {
            let ancho = if pedido.ancho == 0 { k.ancho } else { pedido.ancho.min(k.ancho) };
            let alto = if pedido.alto == 0 { k.alto } else { pedido.alto.min(k.alto) };
            let linea = pedido.formato.linea(ancho).unwrap_or(0) as u32;
            let largo = pedido.formato.largo(ancho, alto, 0).ok_or_else(|| Negado::nuevo(Error::ArgumentoInvalido, "un tamaño imposible"))?;
            Abierto { formato: pedido.formato, ancho, alto, intervalo: k.intervalo, linea, largo }
        } else {
            if nueva {
                self.capturas.remove(i);
            }
            return Err(Negado::nuevo(
                Error::Ocupado,
                format!("la cámara ya captura en {} y de eso no sale {}", k.formato.nombre(), pedido.formato.nombre()),
            ));
        };
        let mut buferes = Vec::new();
        for _ in 0..cuantos.clamp(MIN_BUFERES, MAX_BUFERES) {
            match Bufer::nuevo(salida.largo) {
                Ok(b) => buferes.push(b),
                Err(f) => {
                    self.soltar_si_sobra(equipos, numero, &mut Vec::new());
                    return Err(f.into());
                }
            }
        }
        self.siguiente_flujo = self.siguiente_flujo.wrapping_add(1).max(1);
        let id = self.siguiente_flujo;
        self.flujos.push(Flujo {
            id,
            conexion,
            programa: String::from(programa),
            camara: numero,
            salida,
            buferes: buferes.iter().map(|b| (Arc::clone(b), true)).collect(),
            buzon: Buzon::nuevo(sucesos),
            empezado: false,
            perdidos: 0,
            secuencia: 0,
        });
        Ok((id, salida, buferes))
    }

    fn flujo(&mut self, conexion: u64, id: u32) -> Result<&mut Flujo, Negado> {
        self.flujos
            .iter_mut()
            .find(|f| f.id == id && f.conexion == conexion)
            .ok_or_else(|| no_hay(&format!("el flujo {}", id)))
    }

    fn activar(&mut self, equipos: &mut [Equipo], numero: u32, avisos: &mut Vec<Aviso>) -> Result<(), Negado> {
        let Some(i) = self.capturas.iter().position(|k| k.camara == numero) else { return Err(no_hay("la captura")) };
        if self.capturas[i].activa {
            return Ok(());
        }
        let c = self.lista.iter().find(|c| c.numero == numero).ok_or_else(|| no_hay("la cámara"))?;
        let k = &self.capturas[i];
        match c.origen {
            Origen::Directa { equipo: id, local } => {
                let e = equipo(equipos, id).ok_or_else(|| no_hay("el equipo"))?;
                // Tras detenerse hay que volver a negociar.
                if k.cuadros != 0 {
                    e.preparar(local, &k.pedido)?;
                }
                e.iniciar(local, k.buferes.clone())?;
            }
            Origen::Compuesta { sensor, receptor, energia, motor, puerto } => {
                let (indice, modo, _) = c.sensor.get(k.modo).copied().ok_or_else(|| no_hay("el modo del sensor"))?;
                if let Err(f) = encender(equipos, sensor, receptor, energia, puerto, indice, &modo, (&c.hid, c.reloj_hz), k.buferes.clone()) {
                    apagar(equipos, sensor, receptor, energia, puerto, &c.hid);
                    return Err(f.into());
                }
                // Sin motor la cámara sirve igual: queda el foco de fábrica.
                if let Some(m) = motor.and_then(|m| equipo(equipos, m)).and_then(|c| c.como_motor())
                    && let Err(f) = m.encender()
                {
                    avisos.push(Aviso::Nota(format!("cámara {}: sin enfoque: {}", numero, f)));
                }
            }
        }
        self.capturas[i].activa = true;
        Ok(())
    }

    fn desactivar(&mut self, equipos: &mut [Equipo], i: usize) {
        let k = &mut self.capturas[i];
        if !k.activa {
            return;
        }
        k.activa = false;
        let numero = k.camara;
        match self.lista.iter().find(|c| c.numero == numero).map(|c| (c.origen, c.hid.as_str())) {
            Some((Origen::Directa { equipo: id, local }, _)) => {
                if let Some(e) = equipo(equipos, id) {
                    e.detener(local);
                }
            }
            Some((Origen::Compuesta { sensor, receptor, energia, motor, puerto }, hid)) => {
                // La lente vuelve al reposo con la energía todavía puesta.
                if let Some(m) = motor.and_then(|m| equipo(equipos, m)).and_then(|c| c.como_motor()) {
                    m.apagar();
                }
                apagar(equipos, sensor, receptor, energia, puerto, hid);
            }
            None => {}
        }
    }

    pub fn empezar(&mut self, equipos: &mut [Equipo], conexion: u64, id: u32, avisos: &mut Vec<Aviso>) -> Result<(), Negado> {
        let f = self.flujo(conexion, id)?;
        let (numero, programa, empezado) = (f.camara, f.programa.clone(), f.empezado);
        if empezado {
            return Ok(());
        }
        self.activar(equipos, numero, avisos)?;
        self.flujo(conexion, id)?.empezado = true;
        avisos.push(Aviso::EnUso { camara: numero, en_uso: true, programa });
        Ok(())
    }

    pub fn devolver(&mut self, conexion: u64, id: u32, indice: u32) -> Result<(), Negado> {
        let f = self.flujo(conexion, id)?;
        let b = f.buferes.get_mut(indice as usize).ok_or_else(|| Negado::nuevo(Error::ArgumentoInvalido, "ese búfer no existe"))?;
        b.1 = true;
        Ok(())
    }

    /// Quita la captura de `numero` si ya nadie la usa.
    fn soltar_si_sobra(&mut self, equipos: &mut [Equipo], numero: u32, avisos: &mut Vec<Aviso>) {
        if self.flujos.iter().any(|f| f.camara == numero) || self.fotos.iter().any(|f| f.camara == numero && !f.propia) {
            return;
        }
        if let Some(i) = self.capturas.iter().position(|k| k.camara == numero) {
            if self.capturas[i].activa {
                avisos.push(Aviso::EnUso { camara: numero, en_uso: false, programa: String::new() });
            }
            self.desactivar(equipos, i);
            self.capturas.remove(i);
        }
    }

    pub fn cerrar(&mut self, equipos: &mut [Equipo], conexion: u64, id: u32, avisos: &mut Vec<Aviso>) -> Result<(), Negado> {
        let numero = self.flujo(conexion, id)?.camara;
        self.flujos.retain(|f| f.id != id);
        self.soltar_si_sobra(equipos, numero, avisos);
        Ok(())
    }

    /// Cierra lo de una conexión que se fue, o de un programa al que se le quitó
    /// el permiso (diciéndole por qué).
    pub fn cerrar_de(
        &mut self,
        equipos: &mut [Equipo],
        es: impl Fn(u64, &str) -> bool,
        motivo: Option<&str>,
        avisos: &mut Vec<Aviso>,
    ) {
        let mut camaras = Vec::new();
        self.flujos.retain_mut(|f| {
            if !es(f.conexion, &f.programa) {
                return true;
            }
            if let Some(m) = motivo {
                let _ = f.buzon.enviar(&mensaje(suceso::FALLO, f.id, 0, 0, 0, m.as_bytes()));
            }
            camaras.push(f.camara);
            false
        });
        self.fotos.retain(|f| {
            let fuera = es(f.conexion, &f.programa);
            if fuera {
                camaras.push(f.camara);
            }
            !fuera
        });
        for numero in camaras {
            self.soltar_si_sobra(equipos, numero, avisos);
        }
    }

    /// Algo falló en una cámara: se cierran sus flujos diciéndolo.
    fn fallar(&mut self, equipos: &mut [Equipo], numero: u32, texto: &str, avisos: &mut Vec<Aviso>) {
        self.flujos.retain_mut(|f| {
            if f.camara != numero {
                return true;
            }
            let _ = f.buzon.enviar(&mensaje(suceso::FALLO, f.id, 0, 0, 0, texto.as_bytes()));
            false
        });
        self.fotos.retain(|f| f.camara != numero);
        self.soltar_si_sobra(equipos, numero, avisos);
        avisos.push(Aviso::Nota(format!("cámara {}: {}", numero, texto)));
    }

    // --- Fotos ----------------------------------------------------------------------------------

    pub fn foto(
        &mut self,
        equipos: &mut [Equipo],
        conexion: u64,
        programa: &str,
        numero: u32,
        pedido: &Pedido,
        canal: Canal,
        avisos: &mut Vec<Aviso>,
    ) -> Result<(), Negado> {
        if self.fotos.len() >= MAX_FLUJOS {
            return Err(Negado::nuevo(Error::SinRecursos, "hay demasiadas fotos pendientes"));
        }
        let c = self.logica(numero)?;
        // La foto fija del aparato, si tiene un modo que sirva.
        if let Origen::Directa { equipo: id, local } = c.origen
            && let Some(m) = c.info.fotos.iter().filter(|m| m.formato == pedido.formato).max_by_key(|m| {
                let cabe = pedido.ancho == 0 || (m.ancho <= pedido.ancho && m.alto <= pedido.alto);
                (cabe, u64::from(m.ancho) * u64::from(m.alto))
            })
        {
            let del_aparato = Pedido { formato: m.formato, ancho: m.ancho, alto: m.alto, intervalo: 0 };
            equipo(equipos, id).ok_or_else(|| no_hay("el equipo"))?.tomar_foto(local, &del_aparato)?;
            let programa = String::from(programa);
            self.fotos.push(Foto { camara: numero, conexion, programa, pedido: *pedido, canal, propia: true, previos: 0 });
            return Ok(());
        }
        // Si no, el primer cuadro asentado de un flujo.
        let nueva = !self.capturas.iter().any(|k| k.camara == numero);
        let i = self.captura(equipos, numero, pedido)?;
        let k = &self.capturas[i];
        if !(pedido.formato == k.abierto.formato || (imagen::se_escribe(pedido.formato) && convertible(k.abierto.formato))) {
            if nueva {
                self.capturas.remove(i);
            }
            return Err(Negado::nuevo(Error::Ocupado, "la captura en curso no sirve para esa foto"));
        }
        let previos = match (nueva, k.revelado.is_some()) {
            (false, _) => 0,
            (true, true) => PREVIOS_FOTO_CRUDA,
            (true, false) => PREVIOS_FOTO,
        };
        let programa = String::from(programa);
        self.fotos.push(Foto { camara: numero, conexion, programa, pedido: *pedido, canal, propia: false, previos });
        if let Err(e) = self.activar(equipos, numero, avisos) {
            self.fotos.pop();
            self.soltar_si_sobra(equipos, numero, &mut Vec::new());
            return Err(e);
        }
        Ok(())
    }

    fn entregar_foto(numero: u32, foto: &Foto, abierto: &Abierto, datos: &[u8], avisos: &mut Vec<Aviso>) {
        let enviar = || -> Result<(), Error> {
            let memoria = Memoria::crear(datos.len().max(1) as u64)?;
            memoria.escribir(0, datos)?;
            let mut e = controlador::remoto::Escritor::nuevo();
            protocolo::escribir_abierto(&mut e, abierto);
            let m = mensaje(suceso::FOTO, numero, datos.len() as u64, 0, 0, &e.terminar());
            foto.canal.escribir_moviendo(&m, alloc::vec![memoria.en_manija()]).map_err(|e| e.error)
        };
        if let Err(e) = enviar() {
            avisos.push(Aviso::Nota(format!("no se pudo entregar una foto de la cámara {}: {} ({:?})", numero, e.nombre(), e)));
        }
    }

    // --- Sucesos --------------------------------------------------------------------------------

    /// La cámara lógica a la que pertenece lo que dice un equipo.
    fn de(&self, id: u32, local: u8) -> Option<u32> {
        self.lista
            .iter()
            .find(|c| match c.origen {
                Origen::Directa { equipo, local: l } => equipo == id && l == local,
                Origen::Compuesta { receptor, puerto, .. } => receptor == id && puerto == local,
            })
            .map(|c| c.numero)
    }

    pub fn fallo_de(&mut self, equipos: &mut [Equipo], id: u32, local: u8, texto: &str, avisos: &mut Vec<Aviso>) {
        if let Some(numero) = self.de(id, local) {
            self.fallar(equipos, numero, texto, avisos);
        }
    }

    pub fn foto_del_aparato(&mut self, id: u32, local: u8, datos: &[u8], abierto: &Abierto, avisos: &mut Vec<Aviso>) {
        let Some(numero) = self.de(id, local) else { return };
        let Some(i) = self.fotos.iter().position(|f| f.camara == numero && f.propia) else { return };
        let foto = self.fotos.remove(i);
        Self::entregar_foto(numero, &foto, abierto, datos, avisos);
    }

    /// A quién hay que contarle algo de una cámara: su número y los canales de
    /// los flujos que la usan.
    pub fn contar(&mut self, id: u32, local: u8, tipo: u32, a: u64, b: u64) -> Option<u32> {
        let numero = self.de(id, local)?;
        for f in self.flujos.iter_mut().filter(|f| f.camara == numero) {
            let _ = f.buzon.enviar(&mensaje(tipo, numero, a, b, 0, &[]));
        }
        Some(numero)
    }

    /// Un búfer de captura se llenó.
    #[allow(clippy::too_many_arguments)]
    pub fn cuadro(
        &mut self,
        equipos: &mut [Equipo],
        id: u32,
        local: u8,
        indice: u32,
        largo: usize,
        marca_ns: i64,
        secuencia: u32,
        defectuoso: bool,
        avisos: &mut Vec<Aviso>,
    ) {
        let Some(numero) = self.de(id, local) else { return };
        let Some(i) = self.capturas.iter().position(|k| k.camara == numero && k.activa) else { return };
        let origen = self.lista.iter().find(|c| c.numero == numero).map(|c| c.origen);
        self.repartir(equipos, i, indice, largo, marca_ns, secuencia, defectuoso, avisos);
        // El búfer vuelve al aparato.
        match origen {
            Some(Origen::Directa { equipo: e, local }) => {
                if let Some(c) = equipo(equipos, e) {
                    c.devolver(local, indice);
                }
            }
            Some(Origen::Compuesta { receptor, puerto, .. }) => {
                if let Some(r) = equipo(equipos, receptor).and_then(|c| c.como_receptor()) {
                    r.devolver(puerto, indice);
                }
            }
            None => {}
        }
        self.soltar_si_sobra(equipos, numero, avisos);
    }

    #[allow(clippy::too_many_arguments)]
    fn repartir(
        &mut self,
        equipos: &mut [Equipo],
        i: usize,
        indice: u32,
        largo: usize,
        marca_ns: i64,
        secuencia: u32,
        defectuoso: bool,
        avisos: &mut Vec<Aviso>,
    ) {
        let k = &mut self.capturas[i];
        k.cuadros = k.cuadros.wrapping_add(1);
        if defectuoso {
            k.defectuosos = k.defectuosos.wrapping_add(1);
        }
        let (numero, abierto) = (k.camara, k.abierto);
        let Some(origen_bufer) = k.buferes.get(indice as usize) else { return };
        let largo = largo.min(origen_bufer.largo());
        self.crudo.clear();
        if self.crudo.try_reserve(largo).is_err() {
            return;
        }
        self.crudo.resize(largo, 0);
        origen_bufer.leer(0, &mut self.crudo);

        let directo = |f: Formato, w: u32, h: u32| f == abierto.formato && w == abierto.ancho && h == abierto.alto;
        let quieren_convertir = self.flujos.iter().any(|f| f.camara == numero && f.empezado && !directo(f.salida.formato, f.salida.ancho, f.salida.alto))
            || self.fotos.iter().any(|f| f.camara == numero && !f.propia && f.pedido.formato != abierto.formato);

        // Se decodifica una vez para todos.
        let mut planos_listos = false;
        if let Some(r) = k.revelado.as_mut() {
            // La mitad alcanza si nadie pide más.
            let grande = |w: u32, h: u32| w == 0 || w > abierto.ancho / 2 || h > abierto.alto / 2;
            let entero = self.flujos.iter().any(|f| f.camara == numero && grande(f.salida.ancho, f.salida.alto))
                || self.fotos.iter().any(|f| f.camara == numero && grande(f.pedido.ancho, f.pedido.alto));
            let hecho = crudo::desempaquetar(
                &self.crudo,
                abierto.ancho as usize,
                abierto.alto as usize,
                abierto.linea as usize,
                r.bits,
                r.empaquetado,
                &mut r.muestras,
            )
            .and_then(|()| {
                crudo::revelar(&r.muestras, abierto.ancho as usize, abierto.alto as usize, r.bits, r.orden, &r.ajustes, !entero, &mut self.planos)
            });
            match hecho {
                Ok(medidas) => {
                    planos_listos = true;
                    if self.lista.iter().any(|c| c.numero == numero && c.info.rotacion == 180) {
                        self.planos.girar_media_vuelta();
                    }
                    let piezas = self.lista.iter().find(|c| c.numero == numero).and_then(|c| match c.origen {
                        Origen::Compuesta { sensor, motor, .. } => Some((sensor, motor)),
                        Origen::Directa { .. } => None,
                    });
                    if !defectuoso
                        && let Some((sensor, motor)) = piezas
                    {
                        let del_motor = motor
                            .and_then(|m| equipo(equipos, m))
                            .and_then(|c| c.como_motor())
                            .map(|m| Rango { minimo: 0, maximo: i64::from(m.maximo()), actual: i64::from(m.posicion()) });
                        let cambios = equipo(equipos, sensor).and_then(|c| c.como_sensor()).map(|s| {
                            let infos = s.controles();
                            let mut rango = |control: Control| {
                                let c = infos.iter().find(|c| c.control == control)?;
                                let actual = s.leer_control(control).ok()?;
                                Some(Rango { minimo: c.minimo, maximo: c.maximo, actual })
                            };
                            let (exp, gan) = (rango(Control::Exposicion), rango(Control::Ganancia));
                            let foco = del_motor.or_else(|| rango(Control::Enfoque));
                            r.automaticos.procesar(&medidas, &mut r.ajustes, exp, gan, foco)
                        });
                        for (control, valor) in cambios.into_iter().flatten() {
                            let hecho = match motor.filter(|_| control == Control::Enfoque) {
                                Some(m) => equipo(equipos, m)
                                    .and_then(|c| c.como_motor())
                                    .map(|m| m.mover(u32::try_from(valor.max(0)).unwrap_or(u32::MAX))),
                                None => equipo(equipos, sensor).and_then(|c| c.como_sensor()).map(|s| s.fijar_control(control, valor)),
                            };
                            if let Some(Err(f)) = hecho {
                                avisos.push(Aviso::Nota(format!("cámara {}: {}", numero, f)));
                            }
                        }
                    }
                }
                Err(t) => avisos.push(Aviso::Nota(format!("cámara {}: {}", numero, t))),
            }
        } else if quieren_convertir {
            match imagen::leer(abierto.formato, &self.crudo, abierto.ancho, abierto.alto, abierto.linea, &mut self.planos) {
                Ok(()) => planos_listos = true,
                Err(_) => k.defectuosos = k.defectuosos.wrapping_add(1),
            }
        }

        let ahora = if marca_ns != 0 { marca_ns } else { monotonico() };
        for f in self.flujos.iter_mut().filter(|f| f.camara == numero && f.empezado) {
            let Some(libre) = f.buferes.iter().position(|(_, l)| *l) else {
                f.perdidos = f.perdidos.wrapping_add(1);
                continue;
            };
            let s = f.salida;
            let datos: &[u8] = if directo(s.formato, s.ancho, s.alto) {
                &self.crudo
            } else {
                if !planos_listos || armar(&self.planos, &mut self.escalados, s.formato, s.ancho, s.alto, &mut self.armado).is_err() {
                    continue;
                }
                &self.armado
            };
            let copiado = f.buferes[libre].0.escribir(0, datos);
            f.buferes[libre].1 = false;
            f.secuencia = secuencia;
            let mut extra = [0u8; 8];
            extra[..4].copy_from_slice(&secuencia.to_le_bytes());
            extra[4..].copy_from_slice(&u32::from(defectuoso || copiado < datos.len()).to_le_bytes());
            if f.buzon.enviar(&mensaje(suceso::CUADRO, f.id, libre as u64, copiado as u64, ahora as u64, &extra)).is_err() {
                f.buferes[libre].1 = true;
                f.perdidos = f.perdidos.wrapping_add(1);
            }
        }
        if defectuoso {
            return;
        }
        let mut n = 0;
        while n < self.fotos.len() {
            let f = &mut self.fotos[n];
            if f.camara != numero || f.propia {
                n += 1;
                continue;
            }
            if f.previos > 0 {
                f.previos -= 1;
                n += 1;
                continue;
            }
            let foto = self.fotos.remove(n);
            let p = foto.pedido;
            if p.formato == abierto.formato {
                Self::entregar_foto(numero, &foto, &abierto, &self.crudo, avisos);
                continue;
            }
            let ancho = if p.ancho == 0 { abierto.ancho } else { p.ancho.min(abierto.ancho) };
            let alto = if p.alto == 0 { abierto.alto } else { p.alto.min(abierto.alto) };
            if planos_listos && armar(&self.planos, &mut self.escalados, p.formato, ancho, alto, &mut self.armado).is_ok() {
                let linea = p.formato.linea(ancho).unwrap_or(0) as u32;
                let salida = Abierto { formato: p.formato, ancho, alto, intervalo: abierto.intervalo, linea, largo: self.armado.len() };
                Self::entregar_foto(numero, &foto, &salida, &self.armado, avisos);
            } else {
                avisos.push(Aviso::Nota(format!("cámara {}: no se pudo armar una foto", numero)));
            }
        }
    }

    // --- Energía --------------------------------------------------------------------------------

    /// Antes de dormir: se detiene todo sin cerrar nada.
    pub fn suspender(&mut self, equipos: &mut [Equipo]) -> Vec<u32> {
        let mut paradas = Vec::new();
        for i in 0..self.capturas.len() {
            if self.capturas[i].activa {
                paradas.push(self.capturas[i].camara);
                self.desactivar(equipos, i);
            }
        }
        paradas
    }

    pub fn reanudar(&mut self, equipos: &mut [Equipo], paradas: &[u32], avisos: &mut Vec<Aviso>) {
        for &numero in paradas {
            // Los búferes que el programa tenía siguen siendo suyos.
            if let Err(e) = self.activar(equipos, numero, avisos) {
                self.fallar(equipos, numero, &format!("no volvió tras dormir: {}", e.texto), avisos);
            }
        }
    }

    pub fn vaciar_buzones(&mut self) -> impl Iterator<Item = &mut Buzon> {
        self.flujos.iter_mut().map(|f| &mut f.buzon)
    }
}

/// Convierte los planos revelados o decodificados al tamaño y formato de un flujo.
fn armar(planos: &Planos, escalados: &mut Planos, formato: Formato, ancho: u32, alto: u32, a: &mut Vec<u8>) -> Result<(), &'static str> {
    let (ancho, alto) = (ancho as usize, alto as usize);
    let listo = if planos.ancho == ancho && planos.alto == alto {
        planos
    } else {
        if !imagen::escalar(planos, ancho, alto, escalados) {
            return Err("no hay memoria para reducir la imagen");
        }
        escalados
    };
    imagen::escribir(listo, formato, a)
}

#[allow(clippy::too_many_arguments)]
fn encender(
    equipos: &mut [Equipo],
    sensor: u32,
    receptor: u32,
    energia: Option<u32>,
    puerto: u8,
    modo: usize,
    datos: &ModoSensor,
    (hid, reloj_hz): (&str, u32),
    buferes: Vec<Arc<Bufer>>,
) -> Result<(), Fallo> {
    let ido = |que: &str| Fallo::ausente(que);
    if let Some(e) = energia {
        equipo(equipos, e).and_then(|c| c.como_energia()).ok_or_else(|| ido("quien alimenta el sensor"))?.encender(hid, reloj_hz)?;
    }
    let s = equipo(equipos, sensor).and_then(|c| c.como_sensor()).ok_or_else(|| ido("el sensor"))?;
    s.encender()?;
    s.configurar(modo)?;
    equipo(equipos, receptor).and_then(|c| c.como_receptor()).ok_or_else(|| ido("el receptor"))?.iniciar(puerto, datos, buferes)?;
    equipo(equipos, sensor).and_then(|c| c.como_sensor()).ok_or_else(|| ido("el sensor"))?.transmitir(true)?;
    if let Some(e) = energia
        && let Some(p) = equipo(equipos, e).and_then(|c| c.como_energia())
    {
        p.luz(true);
    }
    Ok(())
}

/// Deshace `encender`, hasta donde se haya llegado.
fn apagar(equipos: &mut [Equipo], sensor: u32, receptor: u32, energia: Option<u32>, puerto: u8, hid: &str) {
    if let Some(s) = equipo(equipos, sensor).and_then(|c| c.como_sensor()) {
        let _ = s.transmitir(false);
    }
    if let Some(r) = equipo(equipos, receptor).and_then(|c| c.como_receptor()) {
        r.detener(puerto);
    }
    if let Some(s) = equipo(equipos, sensor).and_then(|c| c.como_sensor()) {
        s.apagar();
    }
    if let Some(p) = energia.and_then(|e| equipo(equipos, e)).and_then(|c| c.como_energia()) {
        p.luz(false);
        p.apagar(hid);
    }
}

/// La clase de sensor como texto.
pub fn clase(c: ClaseSensor) -> &'static str {
    match c {
        ClaseSensor::Color => "color",
        ClaseSensor::Infrarrojo => "infrarrojo",
        ClaseSensor::Profundidad => "profundidad",
    }
}
