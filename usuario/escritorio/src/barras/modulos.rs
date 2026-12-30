//! Qué dice cada módulo y con qué nodos se dibuja. El aspecto y las opciones
//! se leen de `[modulo.NOMBRE]` al armarlo.

use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::RefCell;

use aspecto::arbol::{ClaseGrafica, Nodo, Que};
use biblioteca::tiempo::FechaHora;
use entorno::ajustes::Ajustes;
use letras::imagen::Cuadro;

use super::datos::{Interfaz, Leido, fuente};
use super::formato::{Marcas, acotar, duracion, llenar, sin_marcas, tamano};
use super::iconos;

/// Las piezas de un módulo, en los 32 bits bajos de su clave.
pub mod pieza {
    pub const MODULO: u32 = 0;
    pub const ESPACIO: u32 = 0x1000;
    pub const VENTANA: u32 = 0x4000_0000;
    pub const DESLIZADOR: u32 = 0x2000;
}

macro_rules! tipos {
    ($($t:ident = $n:literal),*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Tipo { $($t),* }
        impl Tipo {
            pub fn de(nombre: &str) -> Option<Tipo> {
                match nombre { $($n => Some(Tipo::$t),)* _ => None }
            }
        }
    };
}

tipos!(Programas = "programas", Salir = "salir", Boton = "boton", Espacios = "espacios", Titulo = "titulo",
    Ventanas = "ventanas", Modo = "modo", Reloj = "reloj", Estado = "estado", Procesador = "procesador",
    Memoria = "memoria", Carga = "carga", Disco = "disco", Temperatura = "temperatura", Bateria = "bateria",
    Brillo = "brillo", Sonido = "sonido", Microfono = "microfono", Red = "red", Wifi = "wifi", Movil = "movil",
    Bluetooth = "bluetooth", Teclado = "teclado", LuzTeclado = "luz_teclado", Bloqueos = "bloqueos",
    Usuario = "usuario", Encendido = "encendido", Perfil = "perfil", NoSuspender = "no_suspender",
    Privacidad = "privacidad", Super = "super", Avisos = "avisos", Grupo = "grupo", Imagen = "imagen",
    Separador = "separador", Grafica = "grafica", Propio = "propio");

/// Lo que da la orden de un módulo propio, o lo puesto a mano.
#[derive(Clone, Debug, Default)]
pub struct Propio {
    pub texto: String,
    pub emergente: String,
    pub estado: String,
    pub porcentaje: Option<u32>,
    /// Cuándo toca volver a correrla (`u64::MAX`: ya no).
    pub proximo_ns: u64,
    pub corriendo: bool,
}

/// Con qué se dibujó un icono: su lado, la señal y sus colores.
type Receta = (u32, Option<iconos::Senal>, [u32; 3]);

pub struct Modulo {
    pub nombre: String,
    pub tipo: Tipo,
    pub alterno: bool,
    /// Zona del reloj que se ve.
    pub zona: usize,
    /// El cajón del grupo está abierto.
    pub abierto: bool,
    pub propio: Propio,
    /// Milésimas, la más nueva al final.
    pub historia: Vec<i32>,
    /// Su último icono dibujado: mientras no cambie es el mismo, y el nodo sale igual.
    icono: RefCell<Option<(Receta, Rc<Cuadro>, u32, u32)>>,
}

impl Modulo {
    pub fn nuevo(nombre: &str, a: &Ajustes) -> Option<Modulo> {
        let escrito = a.objeto("modulo", nombre, "").texto("tipo").filter(|t| !t.is_empty());
        let tipo = match escrito {
            Some(t) => Tipo::de(t)?,
            None => Tipo::de(nombre).or_else(|| Tipo::de(nombre.trim_end_matches(|c: char| c.is_ascii_digit() || c == '_' || c == '-')))?,
        };
        Some(Modulo {
            nombre: String::from(nombre),
            tipo,
            alterno: false,
            zona: 0,
            abierto: false,
            propio: Propio::default(),
            historia: Vec::new(),
            icono: RefCell::new(None),
        })
    }

    pub fn fuentes(&self, a: &Ajustes) -> u32 {
        use Tipo::*;
        match self.tipo {
            Estado | Procesador | Memoria | Carga | Usuario | Encendido => fuente::ESTADO,
            Temperatura | Bateria | LuzTeclado | Brillo => fuente::EQUIPO,
            Grafica => match a.objeto("modulo", &self.nombre, "").texto("dato") {
                Some("temperatura" | "bateria") => fuente::EQUIPO,
                Some("bajada" | "subida") => fuente::RED,
                _ => fuente::ESTADO,
            },
            Super => fuente::ANCLA,
            Wifi => fuente::WIFI,
            Red => fuente::RED | fuente::WIFI,
            Movil => fuente::MODEM,
            Bluetooth => fuente::BLUETOOTH,
            Microfono => fuente::MICROFONO,
            Privacidad => fuente::CAMARA | fuente::MICROFONO,
            _ => 0,
        }
    }
}

/// Una ventana, como la cuenta el gestor.
#[derive(Clone, PartialEq)]
pub struct Ventanita {
    pub id: u32,
    pub titulo: String,
    pub espacio: usize,
    pub activa: bool,
    pub minimizada: bool,
}

/// Lo del escritorio.
#[derive(Clone, Default, PartialEq)]
pub struct Mundo {
    pub actual: usize,
    pub ventanas: Vec<Ventanita>,
    pub teclado: String,
    pub mayusculas: bool,
    pub numerico: bool,
    pub avisos: usize,
    /// Segundos desde 1970; 0 si no hay reloj.
    pub segundos: i64,
    /// Minutos de la zona elegida.
    pub zona: i32,
}

#[derive(Clone, Default)]
pub struct Estado {
    pub persona: String,
    pub maquina: String,
    pub encendido_s: u64,
    pub memoria_total: u64,
    pub memoria_libre: u64,
    pub cpus: u32,
    pub procesos: u32,
    pub hilos: u32,
    pub uso: u32,
    /// Procesadores ocupados de media en 1, 5 y 15 minutos, en centésimas.
    pub carga: [u32; 3],
}

#[derive(Clone, Default)]
pub struct Wifi {
    pub senal: Option<iconos::Senal>,
    pub ssid: String,
    pub calidad: u32,
}

/// Lo leído de los servicios.
#[derive(Default)]
pub struct Datos {
    pub estado: Option<Estado>,
    pub levantado: bool,
    pub wifi: Wifi,
    /// Texto y barras de 5.
    pub movil: Option<(String, u32)>,
    pub bluetooth: Option<(String, u32)>,
    /// Total y libre de cada punto de montaje.
    pub discos: Vec<(String, u64, u64)>,
    pub hilo: Leido,
}

pub struct Contexto<'a> {
    pub ajustes: &'a Ajustes,
    pub datos: &'a Datos,
    pub mundo: &'a Mundo,
    /// Alto de un rótulo, en puntos, para los iconos.
    pub lado: u32,
}

/// Lo que un módulo cuenta antes de darle formato.
#[derive(Default)]
pub struct Valor {
    pub marcas: Marcas,
    /// De 0 a 100.
    pub nivel: Option<u32>,
    pub estados: Vec<&'static str>,
    pub formato: &'static str,
    pub emergente: String,
    pub iconos: &'static [&'static str],
}

const MESES: [&str; 12] =
    ["enero", "febrero", "marzo", "abril", "mayo", "junio", "julio", "agosto", "septiembre", "octubre", "noviembre", "diciembre"];
const DIAS: [&str; 7] = ["domingo", "lunes", "martes", "miércoles", "jueves", "viernes", "sábado"];

pub fn mes(n: u8) -> &'static str {
    MESES.get(usize::from(n.saturating_sub(1))).copied().unwrap_or("")
}

/// `-06:00 México` en minutos y nombre.
fn zona_escrita(t: &str) -> Option<(i32, &str)> {
    let (z, nombre) = t.split_once(' ').unwrap_or((t, ""));
    let signo = if z.starts_with('-') { -1 } else { 1 };
    let (h, m) = z.get(1..)?.split_once(':')?;
    let minutos = h.parse::<i32>().ok().filter(|h| *h <= 14)? * 60 + m.parse::<i32>().ok().filter(|m| *m < 60)?;
    (z.starts_with(['+', '-'])).then_some((signo * minutos, nombre.trim()))
}

pub fn lista<'a>(a: &'a Ajustes, modulo: &'a str, clave: &str) -> Vec<&'a str> {
    a.objeto("modulo", modulo, "").texto(clave).unwrap_or("").split(',').map(str::trim).filter(|t| !t.is_empty()).collect()
}

/// Fecha y hora de la zona que el reloj muestra, y su nombre.
pub fn hora_de<'a>(m: &Modulo, c: &Contexto<'a>) -> (FechaHora, &'a str, i64) {
    let a = c.ajustes;
    let zonas = a.texto(&format!("modulo.{}.zonas", m.nombre)).or_else(|| a.texto("modulo.zonas")).unwrap_or("");
    let zonas: Vec<(i32, &str)> = zonas.split(',').filter_map(|z| zona_escrita(z.trim())).collect();
    let (minutos, nombre) = zonas.get(m.zona % zonas.len().max(1)).copied().unwrap_or((c.mundo.zona, ""));
    let s = c.mundo.segundos + i64::from(minutos) * 60;
    (FechaHora::desde_ns(s.saturating_mul(1_000_000_000)), nombre, s.div_euclid(86_400))
}

/// `None`: no hay nada que mostrar.
pub fn valor(m: &Modulo, c: &Contexto<'_>) -> Option<Valor> {
    use Tipo::*;
    let mut v = Valor::default();
    let d = c.datos;
    let e = &c.mundo;
    match m.tipo {
        Programas => v.formato = "{icono}",
        Salir => v.formato = "{icono}",
        Boton => {
            v.formato = "{nombre}";
            v.marcas.poner("nombre", &m.nombre);
        }
        Separador => v.formato = "|",
        Espacios | Ventanas | Grupo | Imagen | Grafica => {}
        Titulo => {
            let t = e.ventanas.iter().find(|w| w.activa).map(|w| w.titulo.as_str()).filter(|t| !t.is_empty())?;
            v.formato = "{titulo}";
            v.marcas.poner("titulo", sin_marcas(t));
            v.emergente = sin_marcas(t);
        }
        Modo => {
            if m.propio.texto.is_empty() {
                return None;
            }
            v.formato = "{modo}";
            v.marcas.poner("modo", &m.propio.texto);
        }
        Reloj => {
            if e.segundos <= 0 {
                return None;
            }
            let (f, zona, dias) = hora_de(m, c);
            v.formato = "{hora}:{minuto}";
            v.marcas.poner("hora", format!("{:02}", f.hora));
            v.marcas.poner("hora12", (f.hora + 11) % 12 + 1);
            v.marcas.poner("am", if f.hora < 12 { "a. m." } else { "p. m." });
            v.marcas.poner("minuto", format!("{:02}", f.minuto));
            v.marcas.poner("segundo", format!("{:02}", f.segundo));
            v.marcas.poner("dia", format!("{:02}", f.dia));
            v.marcas.poner("mes", format!("{:02}", f.mes));
            v.marcas.poner("anio", f.anio);
            v.marcas.poner("mes_nombre", mes(f.mes));
            v.marcas.poner("dia_semana", DIAS[(dias + 4).rem_euclid(7) as usize]);
            v.marcas.poner("zona", zona);
        }
        Estado => {
            let s = d.estado.as_ref()?;
            v.formato = "mem {memoria}%  cpu {procesador}%";
            v.marcas.poner("memoria", memoria_usada(s));
            v.marcas.poner("procesador", s.uso);
            v.nivel = Some(s.uso);
        }
        Procesador => {
            let s = d.estado.as_ref()?;
            v.formato = "cpu {uso}%";
            v.marcas.poner("uso", s.uso);
            v.marcas.poner("cpus", s.cpus);
            v.marcas.poner("procesos", s.procesos);
            v.marcas.poner("hilos", s.hilos);
            v.nivel = Some(s.uso);
            v.emergente = format!("{} procesadores\n{} procesos, {} hilos", s.cpus, s.procesos, s.hilos);
        }
        Memoria => {
            let s = d.estado.as_ref()?;
            v.formato = "mem {porcentaje}%";
            let usada = tamano(s.memoria_total.saturating_sub(s.memoria_libre));
            v.marcas.poner("porcentaje", memoria_usada(s));
            v.emergente = format!("{} de {}", usada, tamano(s.memoria_total));
            v.marcas.poner("usada", usada);
            v.marcas.poner("total", tamano(s.memoria_total));
            v.marcas.poner("libre", tamano(s.memoria_libre));
            v.nivel = Some(memoria_usada(s));
        }
        Carga => {
            let s = d.estado.as_ref()?;
            let dos = |n: u32| format!("{}.{:02}", n / 100, n % 100);
            v.formato = "carga {carga1}";
            v.marcas.poner("carga1", dos(s.carga[0]));
            v.marcas.poner("carga5", dos(s.carga[1]));
            v.marcas.poner("carga15", dos(s.carga[2]));
            v.emergente = format!("{} {} {}", dos(s.carga[0]), dos(s.carga[1]), dos(s.carga[2]));
            v.nivel = Some((s.carga[0] / s.cpus.max(1)).min(100));
        }
        Disco => {
            let ruta = c.ajustes.objeto("modulo", &m.nombre, "").texto("ruta").filter(|r| !r.is_empty()).unwrap_or("/");
            let (_, total, libre) = d.discos.iter().find(|x| x.0 == ruta)?;
            let usada = total.saturating_sub(*libre);
            let p = (u128::from(usada) * 100 / u128::from((*total).max(1))) as u32;
            v.formato = "{ruta} {porcentaje}%";
            v.marcas.poner("ruta", ruta);
            v.marcas.poner("porcentaje", p);
            v.marcas.poner("libre", tamano(*libre));
            v.marcas.poner("total", tamano(*total));
            v.marcas.poner("usada", tamano(usada));
            v.emergente = format!("{}: {} libres de {}", ruta, tamano(*libre), tamano(*total));
            v.nivel = Some(p);
        }
        Temperatura => {
            let elegido = c.ajustes.objeto("modulo", &m.nombre, "").texto("sensor").unwrap_or("").to_lowercase();
            let (nombre, mc) = d.hilo.equipo.temperaturas.iter().filter(|t| t.0.to_lowercase().contains(&elegido)).max_by_key(|t| t.1)?;
            let grados = (mc / 1000).clamp(-100, 1000);
            v.formato = "{grados}°C";
            v.marcas.poner("grados", grados);
            v.marcas.poner("nombre", sin_marcas(nombre));
            v.nivel = Some(grados.clamp(0, 100) as u32);
            for (n, t) in d.hilo.equipo.temperaturas.iter().take(12) {
                v.emergente.push_str(&format!("{}: {}°C\n", sin_marcas(n), t / 1000));
            }
            v.emergente.pop();
        }
        Bateria => {
            let b = d.hilo.equipo.bateria.as_ref()?;
            let enchufado = d.hilo.equipo.corriente == Some(true);
            v.formato = "bat {porcentaje}%";
            v.iconos = &["▁", "▃", "▅", "▇", "█"];
            v.nivel = Some(b.porcentaje);
            if b.cargando {
                v.estados.push("cargando");
            }
            if b.llena {
                v.estados.push("llena");
            }
            if enchufado {
                v.estados.push("enchufado");
            }
            let tiempo = b.minutos.map_or_else(String::new, |n| duracion(u64::from(n) * 60));
            let vatios = b.vatios_decimas.map_or_else(String::new, |w| format!("{}.{}", w / 10, w % 10));
            let estado = if b.cargando { "cargando" } else if b.llena { "llena" } else if enchufado { "enchufada" } else { "descargando" };
            v.emergente = format!("{}% · {}", b.porcentaje, estado);
            if !tiempo.is_empty() {
                v.emergente.push_str(&format!("\n{} {}", if b.cargando { "llena en" } else { "quedan" }, tiempo));
            }
            v.marcas.poner("porcentaje", b.porcentaje);
            v.marcas.poner("tiempo", tiempo);
            v.marcas.poner("vatios", vatios);
            v.marcas.poner("estado", estado);
            v.marcas.poner("ciclos", b.ciclos.map_or_else(String::new, |n| n.to_string()));
            v.marcas.poner("salud", b.salud.map_or_else(String::new, |n| n.to_string()));
        }
        Brillo => {
            let p = match &d.hilo.equipo.pantalla {
                Some(l) => l.milesimas() / 10,
                None => c.ajustes.entero("pantalla.brillo", 100).clamp(0, 100) as u32,
            };
            v.formato = "brillo {porcentaje}%";
            v.marcas.poner("porcentaje", p);
            v.nivel = Some(p);
        }
        LuzTeclado => {
            let p = d.hilo.equipo.teclado.as_ref()?.milesimas() / 10;
            v.formato = "luz {porcentaje}%";
            v.marcas.poner("porcentaje", p);
            v.nivel = Some(p);
        }
        Sonido => {
            let p = c.ajustes.entero("sonido.volumen", 70).clamp(0, 100) as u32;
            v.formato = "vol {porcentaje}%";
            v.iconos = &["🔈", "🔉", "🔊"];
            v.marcas.poner("porcentaje", p);
            v.nivel = Some(p);
            if c.ajustes.si("sonido.silencio", false) {
                v.estados.push("silencio");
            }
        }
        Microfono => {
            let (p, grabando) = d.hilo.microfono?;
            v.formato = "mic {porcentaje}%";
            v.marcas.poner("porcentaje", p);
            v.nivel = Some(p);
            if p == 0 {
                v.estados.push("silencio");
            }
            if grabando {
                v.estados.push("activo");
            }
        }
        Red => {
            let elegida = c.ajustes.objeto("modulo", &m.nombre, "").texto("interfaz").filter(|i| !i.is_empty());
            let i = match elegida {
                Some(n) => d.hilo.red.iter().find(|i| i.enlace && i.nombre == n),
                None => d.hilo.red.iter().find(|i| i.enlace && i.puerta != [0; 4]).or_else(|| d.hilo.red.iter().find(|i| i.enlace)),
            };
            red(&mut v, i, &d.wifi);
        }
        Wifi => {
            d.wifi.senal?;
            v.formato = "{icono}";
            v.marcas.poner("ssid", sin_marcas(&d.wifi.ssid));
            v.marcas.poner("calidad", d.wifi.calidad);
            v.nivel = Some(d.wifi.calidad.min(100));
            v.emergente = sin_marcas(&d.wifi.ssid);
            v.estados.push(match d.wifi.senal {
                Some(iconos::Senal::Barras(n)) if n > 0 => "conectado",
                Some(iconos::Senal::Apagada) => "apagado",
                _ => "desconectado",
            });
        }
        Movil => {
            let (texto, barras) = d.movil.as_ref()?;
            v.formato = "{texto}";
            v.marcas.poner("texto", sin_marcas(texto));
            v.marcas.poner("barras", barras);
            v.nivel = Some((*barras).min(5) * 20);
        }
        Bluetooth => {
            let (texto, conectados) = d.bluetooth.as_ref()?;
            v.formato = "{texto}";
            v.marcas.poner("texto", texto);
            v.marcas.poner("conectados", conectados);
            if *conectados > 0 {
                v.estados.push("conectado");
            }
        }
        Teclado => {
            v.formato = "{distribucion}";
            v.marcas.poner("distribucion", &e.teclado);
        }
        Bloqueos => {
            if !e.mayusculas && !e.numerico {
                return None;
            }
            v.formato = "{mayus} {num}";
            v.marcas.poner("mayus", if e.mayusculas { "MAYÚS" } else { "" });
            v.marcas.poner("num", if e.numerico { "NUM" } else { "" });
        }
        Usuario => {
            let s = d.estado.as_ref()?;
            v.formato = "{usuario}@{maquina}";
            v.marcas.poner("usuario", sin_marcas(&s.persona));
            v.marcas.poner("maquina", sin_marcas(&s.maquina));
        }
        Encendido => {
            let s = d.estado.as_ref()?;
            v.formato = "{tiempo}";
            v.marcas.poner("tiempo", duracion(s.encendido_s));
        }
        Perfil => {
            v.formato = "{perfil}";
            v.marcas.poner("perfil", c.ajustes.texto("energia.perfil").unwrap_or("equilibrado"));
        }
        NoSuspender => {
            v.formato = "{estado}";
            let despierto = c.ajustes.entero("energia.suspender_minutos", 0) == 0;
            v.marcas.poner("estado", if despierto { "despierta" } else { "suspende" });
            if despierto {
                v.estados.push("activo");
            }
        }
        Privacidad => {
            let graba = d.hilo.microfono.is_some_and(|m| m.1);
            let camara = d.hilo.camara.as_deref();
            if !graba && camara.is_none() {
                return None;
            }
            v.formato = "{que}";
            let mut que = String::new();
            if camara.is_some() {
                que.push_str("cámara");
            }
            if graba {
                que.push_str(if que.is_empty() { "micrófono" } else { " y micrófono" });
            }
            v.marcas.poner("que", que);
            v.marcas.poner("programa", sin_marcas(camara.unwrap_or("")));
            v.emergente = sin_marcas(camara.unwrap_or(""));
            v.estados.push("activo");
        }
        Super => {
            if !d.levantado {
                return None;
            }
            v.formato = "super";
        }
        Avisos => {
            if e.avisos == 0 {
                return None;
            }
            v.formato = "avisos {cantidad}";
            v.marcas.poner("cantidad", e.avisos);
        }
        Propio => {
            if m.propio.texto.is_empty() {
                return None;
            }
            v.formato = "{texto}";
            v.marcas.poner("texto", &m.propio.texto);
            v.nivel = m.propio.porcentaje;
            if let Some(n) = m.propio.porcentaje {
                v.marcas.poner("porcentaje", n);
            }
            v.emergente = m.propio.emergente.clone();
            // Solo los estados que la configuración conoce.
            v.estados.extend(CONOCIDOS.iter().find(|n| **n == m.propio.estado).copied());
        }
    }
    umbrales(m, c, &mut v);
    Some(v)
}

const CONOCIDOS: [&str; 8] = ["baja", "media", "alta", "aviso", "critica", "activo", "apagado", "urgente"];

fn umbrales(m: &Modulo, c: &Contexto<'_>, v: &mut Valor) {
    let Some(nivel) = v.nivel else { return };
    let hacia_abajo = m.tipo == Tipo::Bateria;
    let escrito = c.ajustes.objeto("modulo", &m.nombre, "").texto("umbrales").filter(|u| !u.is_empty());
    let de_fabrica = match m.tipo {
        Tipo::Bateria => "aviso:30, critica:15",
        Tipo::Temperatura => "aviso:80, critica:95",
        _ => "",
    };
    // Los más exigentes mandan: se ponen al final.
    let mut hay: Vec<(&'static str, u32)> = escrito
        .unwrap_or(de_fabrica)
        .split(',')
        .filter_map(|p| {
            let (estado, n) = p.trim().split_once(':')?;
            Some((*CONOCIDOS.iter().find(|x| **x == estado.trim())?, n.trim().parse().ok()?))
        })
        .filter(|(_, n)| if hacia_abajo { nivel <= *n && !v.estados.contains(&"cargando") } else { nivel >= *n })
        .collect();
    hay.sort_by_key(|x| if hacia_abajo { u32::MAX - x.1 } else { x.1 });
    v.estados.extend(hay.into_iter().map(|x| x.0));
}

fn memoria_usada(s: &self::Estado) -> u32 {
    (u128::from(s.memoria_total.saturating_sub(s.memoria_libre)) * 100 / u128::from(s.memoria_total.max(1))) as u32
}

fn ip(d: [u8; 4]) -> String {
    format!("{}.{}.{}.{}", d[0], d[1], d[2], d[3])
}

fn red(v: &mut Valor, i: Option<&Interfaz>, wifi: &Wifi) {
    let Some(i) = i else {
        v.formato = "sin red";
        v.estados.push("desconectado");
        return;
    };
    v.formato = "{interfaz} {ip}";
    v.estados.push("conectado");
    let bits = u32::from_be_bytes(i.mascara).count_ones();
    v.marcas.poner("interfaz", &i.nombre);
    v.marcas.poner("ip", ip(i.direccion));
    v.marcas.poner("mascara", bits);
    v.marcas.poner("puerta", ip(i.puerta));
    v.marcas.poner("velocidad", i.velocidad);
    v.marcas.poner("bajada", format!("{}/s", tamano(i.bajada)));
    v.marcas.poner("subida", format!("{}/s", tamano(i.subida)));
    v.marcas.poner("recibido", tamano(i.rx));
    v.marcas.poner("enviado", tamano(i.tx));
    v.marcas.poner("ssid", sin_marcas(&wifi.ssid));
    v.marcas.poner("calidad", wifi.calidad);
    v.emergente = format!("{}: {}/{}\npuerta {}\n↓ {}  ↑ {}", i.nombre, ip(i.direccion), bits, ip(i.puerta), tamano(i.rx), tamano(i.tx));
}

/// Lo escrito para el estado más exigente que lo diga; si no, lo del módulo.
fn por_estado<'a>(a: &'a Ajustes, nombre: &str, estados: &[&str], clave: &str) -> Option<&'a str> {
    estados
        .iter()
        .rev()
        .find_map(|e| a.texto(&format!("modulo.{}:{}.{}", nombre, e, clave)).or_else(|| a.texto(&format!("modulo:{}.{}", e, clave))))
        .or_else(|| a.texto(&format!("modulo.{}.{}", nombre, clave)))
        .or_else(|| a.texto(&format!("modulo.{}", clave)))
        .filter(|t| !t.is_empty())
}

/// El texto del módulo ya con su formato, icono y largo.
pub fn texto(m: &Modulo, c: &Contexto<'_>, v: &mut Valor) -> String {
    let a = c.ajustes;
    let o = a.objeto("modulo", &m.nombre, "");
    let alterno = o.texto("formato_alterno").filter(|f| !f.is_empty() && m.alterno);
    let formato = alterno.or_else(|| por_estado(a, &m.nombre, &v.estados, "formato")).unwrap_or(v.formato);
    let formato = if v.estados.contains(&"silencio") && por_estado(a, &m.nombre, &v.estados, "formato").is_none() && alterno.is_none() {
        "mudo"
    } else {
        formato
    };
    let iconos = lista(a, &m.nombre, "iconos");
    let cuantos = if iconos.is_empty() { v.iconos.len() } else { iconos.len() };
    let lugar = (v.nivel.unwrap_or(0).min(100) as usize * cuantos / 101).min(cuantos.saturating_sub(1));
    let icono = por_estado(a, &m.nombre, &v.estados, "icono")
        .or_else(|| iconos.get(lugar).copied())
        .or_else(|| v.iconos.get(lugar).copied())
        .unwrap_or("");
    v.marcas.poner("icono", icono);
    let t = llenar(formato, &v.marcas);
    let n = |clave: &str| o.entero(clave, 0).clamp(0, 1024) as usize;
    acotar(t, n("largo_minimo"), n("largo_maximo"))
}

/// El texto emergente ya armado (vacío: no hay).
pub fn emergente(m: &Modulo, c: &Contexto<'_>) -> String {
    if !c.ajustes.objeto("modulo", &m.nombre, "").si("emergente", false) {
        return String::new();
    }
    let Some(mut v) = valor(m, c) else { return String::new() };
    match por_estado(c.ajustes, &m.nombre, &v.estados, "emergente_formato") {
        Some(f) => llenar(f, &v.marcas),
        None => core::mem::take(&mut v.emergente),
    }
}

fn estados_de(m: &Modulo, c: &Contexto<'_>, v: &[&'static str]) -> Vec<String> {
    let mut e: Vec<String> = v.iter().map(|s| String::from(*s)).collect();
    if m.alterno {
        e.push(String::from("alterno"));
    }
    match c.ajustes.objeto("modulo", &m.nombre, "").texto("giro") {
        Some(g @ ("90" | "180" | "270")) => e.push(format!("girar_{}", g)),
        _ => {}
    }
    e
}

/// El color que la configuración da al módulo, para sus iconos.
fn color(c: &Contexto<'_>, nombre: &str, estado: &str, clave: &str) -> u32 {
    let t = c.ajustes.objeto("modulo", nombre, estado).texto("color").and_then(entorno::configuracion::color);
    t.unwrap_or_else(|| c.ajustes.color(clave, 0xffc0_caf5))
}

fn icono(clave: u64, m: &Modulo, receta: Receta, dibujar: impl FnOnce() -> iconos::Dibujo) -> Nodo {
    let mut hecho = m.icono.borrow_mut();
    if hecho.as_ref().is_none_or(|h| h.0 != receta) {
        let d = dibujar();
        *hecho = Some((receta, Rc::new(d.cuadro), d.ancho, d.alto));
    }
    let que = hecho.as_ref().map_or(Que::Nada, |(_, cuadro, ancho, alto)| Que::Pixeles(cuadro.clone(), *ancho, *alto));
    Nodo::nuevo(clave, "modulo", &m.nombre, que)
}

/// El nodo del módulo `indice`; `vertical` es el de su barra.
pub fn nodo(modulos: &[Modulo], indice: usize, c: &Contexto<'_>, vertical: bool, hondo: u32) -> Option<Nodo> {
    let m = &modulos[indice];
    let clave = (indice as u64 + 1) << 32;
    let a = c.ajustes;
    let o = a.objeto("modulo", &m.nombre, "");
    let mut v = valor(m, c)?;
    let escrito = por_estado(a, &m.nombre, &v.estados, "formato").is_some();
    let mut n = match m.tipo {
        Tipo::Programas if !escrito => {
            let color = color(c, &m.nombre, "", "colores.acento");
            icono(clave, m, (c.lado, None, [color; 3]), || iconos::programas(c.lado, color))
        }
        Tipo::Salir if !escrito => {
            let color = color(c, &m.nombre, "", "colores.error");
            icono(clave, m, (c.lado, None, [color; 3]), || iconos::apagar(c.lado, color))
        }
        Tipo::Wifi if !escrito && !m.alterno => {
            let colores = [a.color("colores.acento", 0xff7a_a2f7), a.color("colores.error", 0xfff7_768e), a.color("colores.tenue", 0xff56_5f89)];
            let senal = c.datos.wifi.senal?;
            icono(clave, m, (c.lado, Some(senal), colores), || iconos::wifi(c.lado, senal, colores))
        }
        Tipo::Espacios => espacios(m, clave, c, vertical),
        Tipo::Ventanas => {
            let formato = o.texto("formato").filter(|f| !f.is_empty()).unwrap_or("{titulo}");
            let hijos: Vec<Nodo> = c
                .mundo
                .ventanas
                .iter()
                .take(64)
                .map(|w| {
                    let mut marcas = Marcas::default();
                    marcas.poner("titulo", sin_marcas(&w.titulo));
                    marcas.poner("indice", w.espacio + 1);
                    let largo = o.entero("largo_maximo", 0).clamp(0, 1024) as usize;
                    let t = acotar(llenar(formato, &marcas), 0, largo);
                    let mut n = Nodo::texto(clave | u64::from(pieza::VENTANA | (w.id & 0x3fff_ffff)), "pieza", "ventana", &t);
                    if w.activa {
                        n.estados.push(String::from("activo"));
                    }
                    if w.minimizada {
                        n.estados.push(String::from("vacio"));
                    }
                    n
                })
                .collect();
            if hijos.is_empty() {
                return None;
            }
            let mut n = Nodo::caja("modulo", &m.nombre, hijos);
            (n.clave, n.vertical, n.separacion) = (clave, vertical, 2);
            n
        }
        Tipo::Grupo => {
            if hondo >= 3 {
                return None;
            }
            let cajon = o.si("cajon", false) && !m.abierto;
            let mut hijos = Vec::new();
            for nombre in lista(a, &m.nombre, "modulos") {
                if let Some(i) = modulos.iter().position(|x| x.nombre == nombre)
                    && i != indice
                    && let Some(h) = nodo(modulos, i, c, vertical, hondo + 1)
                {
                    hijos.push(h);
                }
                if cajon && !hijos.is_empty() {
                    break;
                }
            }
            if hijos.is_empty() {
                return None;
            }
            let mut n = Nodo::caja("modulo", &m.nombre, hijos);
            (n.clave, n.vertical) = (clave, vertical);
            if m.abierto {
                n.estados.push(String::from("abierto"));
            }
            n
        }
        Tipo::Imagen => {
            let ruta = o.texto("ruta").filter(|r| !r.is_empty())?;
            Nodo::nuevo(clave, "modulo", &m.nombre, Que::Imagen(String::from(ruta)))
        }
        Tipo::Grafica => {
            let clase = match o.texto("grafica") {
                Some("area") => ClaseGrafica::Area,
                Some("barras") => ClaseGrafica::Barras,
                _ => ClaseGrafica::Linea,
            };
            Nodo::nuevo(clave, "modulo", &m.nombre, Que::Grafica { valores: m.historia.clone(), clase })
        }
        _ => {
            let t = texto(m, c, &mut v);
            let milesimas = v.nivel.unwrap_or(0).min(100) as i32 * 10;
            let desliza = o.si("deslizador", false) && matches!(m.tipo, Tipo::Sonido | Tipo::Microfono | Tipo::Brillo);
            let extra = match o.texto("indicador") {
                _ if desliza => Some(Que::Deslizador { milesimas, vertical }),
                Some("horizontal") if v.nivel.is_some() => Some(Que::Progreso { milesimas, vertical: false }),
                Some("vertical") if v.nivel.is_some() => Some(Que::Progreso { milesimas, vertical: true }),
                Some("circular") if v.nivel.is_some() => Some(Que::Circular { milesimas }),
                _ => None,
            };
            if t.is_empty() && extra.is_none() {
                return None;
            }
            match extra {
                None => Nodo::nuevo(clave, "modulo", &m.nombre, Que::Texto(t)),
                Some(que) => {
                    let marca = if desliza { clave | u64::from(pieza::DESLIZADOR) } else { clave };
                    let mut hijos = Vec::new();
                    if !t.is_empty() {
                        hijos.push(Nodo::nuevo(clave, "pieza", "rotulo", Que::Texto(t)));
                    }
                    hijos.push(Nodo::nuevo(marca, "pieza", "progreso", que));
                    let mut n = Nodo::caja("modulo", &m.nombre, hijos);
                    (n.clave, n.vertical, n.separacion) = (clave, vertical, 6);
                    n
                }
            }
        }
    };
    n.crece |= o.si("expandir", false);
    n.estados.extend(estados_de(m, c, &v.estados));
    Some(n)
}

/// El icono que `por_ventana` da a un título.
fn de_ventana<'a>(reglas: &[&'a str], titulo: &str) -> &'a str {
    let titulo = titulo.to_lowercase();
    let pares = || reglas.iter().filter_map(|r| r.split_once('='));
    pares()
        .find(|(p, _)| *p != "*" && titulo.contains(&p.to_lowercase()))
        .or_else(|| pares().find(|(p, _)| *p == "*"))
        .map_or("", |p| p.1)
}

fn espacios(m: &Modulo, clave: u64, c: &Contexto<'_>, vertical: bool) -> Nodo {
    let a = c.ajustes;
    let o = a.objeto("modulo", &m.nombre, "");
    // Los que hay los manda el escritorio; el módulo dice cuántos se ven.
    let cuantos = o.entero("cuantos", 9).clamp(1, 20) as usize;
    let ocupados = o.texto("mostrar") == Some("ocupados");
    let persistentes: Vec<usize> = lista(a, &m.nombre, "persistentes").iter().filter_map(|n| n.parse().ok()).collect();
    let nombres = lista(a, &m.nombre, "nombres");
    let iconos = lista(a, &m.nombre, "iconos");
    let reglas = lista(a, &m.nombre, "por_ventana");
    let formato = o.texto("formato").filter(|f| !f.is_empty()).unwrap_or("{nombre}");
    let hijos = (0..cuantos)
        .filter_map(|i| {
            let suyas = || c.mundo.ventanas.iter().filter(move |w| w.espacio == i);
            let activo = i == c.mundo.actual;
            let vacio = suyas().next().is_none();
            if ocupados && vacio && !activo && !persistentes.contains(&(i + 1)) {
                return None;
            }
            let numero = (i + 1).to_string();
            let mut marcas = Marcas::default();
            marcas.poner("indice", i + 1);
            marcas.poner("nombre", nombres.get(i).copied().unwrap_or(&numero));
            marcas.poner("icono", iconos.get(i).copied().unwrap_or(&numero));
            marcas.poner("ventanas", suyas().take(16).map(|w| de_ventana(&reglas, &w.titulo)).collect::<Vec<_>>().join(" "));
            marcas.poner("cuantas", suyas().count());
            let mut t = llenar(formato, &marcas);
            if !reglas.is_empty() && !formato.contains("{ventanas}") && !vacio {
                t.push(' ');
                t.push_str(marcas.dar("ventanas").unwrap_or(""));
            }
            let mut n = Nodo::texto(clave | u64::from(pieza::ESPACIO + i as u32), "pieza", "espacio", &t);
            if activo {
                n.estados.push(String::from("activo"));
            } else if vacio {
                n.estados.push(String::from("vacio"));
            } else {
                n.estados.push(String::from("ocupado"));
            }
            Some(n)
        })
        .collect();
    let mut n = Nodo::caja("modulo", &m.nombre, hijos);
    (n.clave, n.vertical, n.separacion) = (clave, vertical, 2);
    n
}
