//! Lo que los módulos leen. Los servicios que solo contestan esperando
//! (`plataforma`, `red`, `sonido` y `camara`) los atiende un hilo aparte: el
//! escritorio le dice qué le hace falta y él avisa cuando algo cambia.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::familias::plataforma::{Clase, EstadoCarga, Lectura, Magnitud, Orden as OrdenPlataforma};
use entorno::sesion::{self, Sesion};
use nv::Canal;
use nv::interfaz::PLAZO_INFINITO;
use nv::sinc::Mutex;
use nv::tiempo::{Duracion, plazo_en};

/// Qué fuentes hacen falta, según los módulos puestos.
pub mod fuente {
    pub const ESTADO: u32 = 1 << 0;
    pub const ANCLA: u32 = 1 << 1;
    pub const WIFI: u32 = 1 << 2;
    pub const MODEM: u32 = 1 << 3;
    pub const BLUETOOTH: u32 = 1 << 4;
    pub const EQUIPO: u32 = 1 << 5;
    pub const RED: u32 = 1 << 6;
    pub const MICROFONO: u32 = 1 << 7;
    pub const CAMARA: u32 = 1 << 8;
    /// Las que atiende el hilo.
    pub const DEL_HILO: u32 = EQUIPO | RED | MICROFONO | CAMARA;
}

/// Cada cuánto vuelve a mirar el hilo.
const CADA: Duracion = Duracion::desde_s(2);
/// Partes del equipo que se leen como mucho.
const MAX_PARTES: usize = 64;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bateria {
    pub porcentaje: u32,
    pub cargando: bool,
    pub llena: bool,
    /// Minutos hasta vaciarse o llenarse; `None` si no se sabe.
    pub minutos: Option<u32>,
    pub vatios_decimas: Option<u32>,
    pub ciclos: Option<u32>,
    /// La de la última carga completa sobre la de fábrica.
    pub salud: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Luz {
    pub parte: u32,
    pub actual: u32,
    pub niveles: Vec<u32>,
}

impl Luz {
    pub fn milesimas(&self) -> u32 {
        let n = self.niveles.len().saturating_sub(1).max(1) as u32;
        self.niveles.iter().position(|v| *v >= self.actual).unwrap_or(0) as u32 * 1000 / n
    }

    /// El nivel que queda `pasos` por ciento más arriba o abajo.
    pub fn mover(&self, pasos: i32) -> Option<u32> {
        let n = self.niveles.len();
        let i = self.niveles.iter().position(|v| *v >= self.actual).unwrap_or(n.saturating_sub(1)) as i32;
        let salto = (pasos.unsigned_abs() as usize * n / 100).max(1) as i32 * pasos.signum();
        self.niveles.get((i + salto).clamp(0, n as i32 - 1) as usize).copied()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Equipo {
    pub bateria: Option<Bateria>,
    pub corriente: Option<bool>,
    pub pantalla: Option<Luz>,
    pub teclado: Option<Luz>,
    /// Nombre y milésimas de grado.
    pub temperaturas: Vec<(String, i64)>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Interfaz {
    pub nombre: String,
    pub enlace: bool,
    pub direccion: [u8; 4],
    pub mascara: [u8; 4],
    pub puerta: [u8; 4],
    pub velocidad: u32,
    pub rx: u64,
    pub tx: u64,
    /// Bytes por segundo desde la lectura anterior.
    pub bajada: u64,
    pub subida: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Leido {
    pub equipo: Equipo,
    pub red: Vec<Interfaz>,
    /// Volumen de entrada (el mayor) y si alguien graba.
    pub microfono: Option<(u32, bool)>,
    /// El programa que usa una cámara.
    pub camara: Option<String>,
}

pub enum Orden {
    Luz { parte: u32, nivel: u32 },
    Microfono(u32),
}

struct Compartido {
    pedido: Mutex<(u32, Vec<Orden>)>,
    leido: Mutex<Leido>,
}

pub struct Obrero {
    /// Por aquí se despierta el hilo y él avisa.
    pub canal: Canal,
    compartido: Arc<Compartido>,
    quiere: u32,
}

impl Obrero {
    /// Las conexiones se piden aquí, una vez; todo lo demás va en el hilo.
    pub fn lanzar(sesion_: &Sesion, quiere: u32) -> Option<Obrero> {
        let (nuestro, suyo) = Canal::crear().ok()?;
        let compartido = Arc::new(Compartido { pedido: Mutex::new((quiere, Vec::new())), leido: Mutex::new(Leido::default()) });
        let pedir = |f: u32, n: &str| (quiere & f != 0).then(|| sesion_.sistema.canal(n).ok()).flatten();
        let conexiones = Conexiones {
            buses: pedir(fuente::EQUIPO, sesion::BUSES),
            red: pedir(fuente::RED, sesion::RED),
            sonido: pedir(fuente::MICROFONO, sesion::SONIDO_MANDO),
            camara: pedir(fuente::CAMARA, sesion::CAMARA),
        };
        let suyo_compartido = compartido.clone();
        nv::hilo::lanzar("barras", move || {
            trabajar(conexiones, suyo, suyo_compartido);
            0
        })
        .ok()?
        .desprender();
        Some(Obrero { canal: nuestro, compartido, quiere })
    }

    pub fn quiere(&self) -> u32 {
        self.quiere
    }

    pub fn querer(&mut self, quiere: u32) {
        if quiere != self.quiere {
            self.quiere = quiere;
            self.compartido.pedido.tomar().0 = quiere;
            let _ = self.canal.escribir(&[0]);
        }
    }

    pub fn ordenar(&self, o: Orden) {
        let mut p = self.compartido.pedido.tomar();
        if p.1.len() < 16 {
            p.1.push(o);
        }
        drop(p);
        // Con el canal lleno ya está despierto.
        let _ = self.canal.escribir(&[0]);
    }

    /// Vacía los avisos; `Some` si hay lectura nueva.
    pub fn recoger(&self) -> Option<Leido> {
        let mut hay = false;
        for _ in 0..32 {
            if self.canal.leer().is_err() {
                break;
            }
            hay = true;
        }
        hay.then(|| self.compartido.leido.tomar().clone())
    }
}

struct Conexiones {
    buses: Option<Canal>,
    red: Option<Canal>,
    sonido: Option<Canal>,
    camara: Option<Canal>,
}

/// La familia `plataforma` de `buses`, como la pide `sistema`.
fn plataforma(buses_: &Canal) -> Option<buses::plataforma::Cliente> {
    let (nuestro, suyo) = Canal::crear().ok()?;
    let mut pedido = buses::protocolo::operacion::CONECTAR_FAMILIA.to_le_bytes().to_vec();
    pedido.extend_from_slice(b"plataforma");
    let m = buses_.llamar_con_manijas(&pedido, &[nv::canal::Adjunto::igual(&suyo)], PLAZO_INFINITO).ok()?;
    (m.datos.first_chunk::<4>().map(|b| i32::from_le_bytes(*b)) == Some(0)).then(|| buses::plataforma::Cliente::nuevo(nuestro))
}

fn trabajar(c: Conexiones, aviso: Canal, compartido: Arc<Compartido>) {
    let equipo = c.buses.as_ref().and_then(plataforma);
    let red_ = c.red.map(red::Cliente::nuevo);
    let sonido_ = c.sonido.map(sonido::Cliente::nuevo);
    let camara_ = c.camara.and_then(|c| camara::Cliente::nuevo(c).suscribir().ok());
    let mut leido = Leido::default();
    let mut antes_ns = 0u64;
    let mut primera = true;
    loop {
        let (quiere, ordenes) = {
            let mut p = compartido.pedido.tomar();
            (p.0, core::mem::take(&mut p.1))
        };
        for o in ordenes {
            match o {
                Orden::Luz { parte, nivel } => {
                    if let Some(e) = &equipo {
                        let _ = e.ordenar(parte, &OrdenPlataforma::Brillo(nivel));
                    }
                }
                Orden::Microfono(v) => {
                    if let Some(s) = &sonido_ {
                        for x in s.entradas().unwrap_or_default() {
                            let _ = s.volumen_entrada(x.id, v.min(100));
                        }
                    }
                }
            }
        }
        let mut nuevo = leido.clone();
        if quiere & fuente::EQUIPO != 0
            && let Some(e) = &equipo
        {
            nuevo.equipo = leer_equipo(e);
        }
        if quiere & fuente::RED != 0
            && let Some(r) = &red_
        {
            let ahora = nv::tiempo::Instante::ahora().como_ns().max(0) as u64;
            let paso = ahora.saturating_sub(antes_ns).max(1);
            // Con órdenes seguidas el intervalo es muy corto para medir.
            if antes_ns == 0 || paso >= 1_000_000_000 {
                nuevo.red = leer_red(r, &leido.red, if antes_ns == 0 { 0 } else { paso });
                antes_ns = ahora;
            }
        }
        if quiere & fuente::MICROFONO != 0
            && let Some(s) = &sonido_
        {
            nuevo.microfono = s.entradas().ok().filter(|l| !l.is_empty()).map(|l| {
                (l.iter().map(|x| u32::from(x.volumen)).max().unwrap_or(0), l.iter().any(|x| x.en_uso != 0))
            });
        }
        if quiere & fuente::CAMARA != 0
            && let Some(s) = &camara_
        {
            for _ in 0..32 {
                match s.esperar(plazo_en(Duracion::CERO)) {
                    Ok(camara::cliente::Suceso::EnUso { en_uso, programa, .. }) => {
                        nuevo.camara = en_uso.then(|| programa.chars().take(64).collect());
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
        }
        if primera || nuevo != leido {
            primera = false;
            leido = nuevo;
            *compartido.leido.tomar() = leido.clone();
            if aviso.escribir(&[1]) == Err(nv::Error::ParCerrado) {
                return;
            }
        }
        match aviso.esperar_mensaje(plazo_en(CADA)) {
            Err(nv::Error::ParCerrado) => return,
            _ => while aviso.leer().is_ok() {},
        }
    }
}

fn leer_equipo(c: &buses::plataforma::Cliente) -> Equipo {
    let mut e = Equipo::default();
    for p in c.listar().unwrap_or_default().into_iter().take(MAX_PARTES) {
        if !matches!(p.clase, Clase::Bateria | Clase::Fuente | Clase::BrilloPantalla | Clase::LuzTeclado | Clase::Sensor | Clase::Zona) {
            continue;
        }
        let Ok(lectura) = c.leer(p.id) else { continue };
        match lectura {
            Lectura::Bateria(b) if b.presente && e.bateria.is_none() => {
                let Some(porcentaje) = b.porcentaje() else { continue };
                let cargando = b.estado == EstadoCarga::Cargando;
                let falta = match (cargando, b.restante, b.llena) {
                    (true, Some(r), Some(l)) => Some(l.saturating_sub(r)),
                    (false, r, _) if b.estado == EstadoCarga::Descargando => r,
                    _ => None,
                };
                let minutos = falta.zip(b.tasa.filter(|t| *t > 0)).map(|(f, t)| (u64::from(f) * 60 / u64::from(t)).min(100_000) as u32);
                let vatios_decimas = b.tasa.map(|t| match b.tension_mv {
                    Some(mv) if b.unidad == controlador::familias::plataforma::UnidadCarga::MiliAmperioHora => {
                        (u64::from(t) * u64::from(mv) / 100_000) as u32
                    }
                    _ => t / 100,
                });
                e.bateria = Some(Bateria {
                    porcentaje: u32::from(porcentaje.min(100)),
                    cargando,
                    llena: b.estado == EstadoCarga::Llena,
                    minutos,
                    vatios_decimas,
                    ciclos: b.ciclos,
                    salud: b.llena.zip(b.diseno.filter(|d| *d > 0)).map(|(l, d)| (u64::from(l) * 100 / u64::from(d)).min(100) as u32),
                });
            }
            Lectura::Fuente(hay) => e.corriente = Some(e.corriente.unwrap_or(false) || hay),
            Lectura::Brillo(b) => {
                let luz = Some(Luz { parte: p.id, actual: b.actual, niveles: b.niveles });
                match p.clase {
                    Clase::LuzTeclado => e.teclado = e.teclado.take().or(luz),
                    _ => e.pantalla = e.pantalla.take().or(luz),
                }
            }
            Lectura::Sensor(s) if s.magnitud == Magnitud::Temperatura => {
                if let Some(v) = s.valor {
                    e.temperaturas.push((p.nombre.chars().take(48).collect(), v));
                }
            }
            _ => {}
        }
    }
    e
}

fn leer_red(c: &red::Cliente, antes: &[Interfaz], paso_ns: u64) -> Vec<Interfaz> {
    let Ok(lista) = c.interfaces() else { return Vec::new() };
    lista
        .into_iter()
        .filter(|i| i.tipo != red::protocolo::tipo_interfaz::BUCLE)
        .take(16)
        .map(|i| {
            let nombre = String::from(i.nombre());
            let ritmo = |ahora: u64, era: u64| (u128::from(ahora.saturating_sub(era)) * 1_000_000_000 / u128::from(paso_ns.max(1))) as u64;
            let previa = antes.iter().find(|a| a.nombre == nombre).filter(|_| paso_ns > 0);
            Interfaz {
                enlace: i.enlace != 0,
                direccion: i.direccion,
                mascara: i.mascara,
                puerta: i.puerta,
                velocidad: u32::from(i.velocidad),
                rx: i.bytes_rx,
                tx: i.bytes_tx,
                bajada: previa.map_or(0, |a| ritmo(i.bytes_rx, a.rx)),
                subida: previa.map_or(0, |a| ritmo(i.bytes_tx, a.tx)),
                nombre,
            }
        })
        .collect()
}
