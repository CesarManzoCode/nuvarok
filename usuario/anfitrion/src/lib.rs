//! Anfitrión de manejadores de aparatos (modo usuario): corre varios
//! manejadores en un solo proceso, cada uno en su propio hilo, cuando los
//! aparatos que manejan comparten un grupo de aislamiento de la IOMMU.
//!
//! Un grupo de aislamiento tiene un solo dueño: la IOMMU no ve el DMA de
//! igual a igual entre sus funciones, así que no se pueden dar a manejadores
//! de procesos distintos con la protección completa (I-012, sección 7). En la
//! máquina de César el SATA (`01:00.1`), el USB (`01:00.0`) y el Ethernet
//! (`05:00.0`) del chipset están en el mismo grupo: sus manejadores (`disco`,
//! `usb`, `red`) corren aquí, en el mismo proceso, que es el único dueño del
//! grupo. Cada manejador sigue siendo el mismo código (`disco::servir`,
//! `usb::servir`, `red::servir_en_anfitrion`, `sonido::servir`,
//! `video::servir`, `buses::servir`, `camara::servir`, `wifi::servir_en_anfitrion`, `entrada::servir`,
//! `impresion::servir`); el programa
//! propio de cada uno (`main.rs`) y este anfitrión solo cambian quién los
//! llama.
//!
//! Un manejador maneja los aparatos que conoce él mismo (`Manejador::usa`) y los
//! que el catálogo de controladores asigna a una de sus familias
//! (`Manejador::familias`): `Asignador` junta las dos cosas. Un aparato que
//! algún manejador conoce por sí mismo no va a ningún otro.
//!
//! Esta biblioteca tiene la tabla de manejadores (`MANEJADORES`), con qué
//! aparatos maneja cada uno, y `planificar`, que dice cuáles deben ir juntos;
//! la usan `inicio` (para decidir qué lanza) y el programa `anfitrion`
//! (`main.rs`, que corre cada manejador en un hilo). Declaración:
//! `docs/declaraciones/anfitrion.md`.
//!
//! # Mensaje inicial del programa
//! - `papel::CANAL` de nombre `administrador` (`NOMBRE_CANAL_ADMINISTRADOR`):
//!   una conexión con el administrador de aparatos. De ella el anfitrión abre,
//!   con `CONECTAR_MISMO_DUENO`, una conexión para cada manejador: todas
//!   cuentan como un solo dueño para la regla del grupo del administrador.
//! - Un `papel::CANAL` por manejador, con el nombre del canal de servicio de
//!   ese manejador (`disco`, `usb`, `red`, `sonido`, `video`, `buses`, `camara`, `wifi`, `entrada`,
//!   `impresion`): por ahí
//!   atiende a sus clientes. Solo corren los manejadores cuyo canal llega.
//! - Un `papel::CANAL` llamado `cliente-` y el nombre de un manejador
//!   (`enlace_de`): su conexión con el servicio del que es cliente
//!   (`Manejador::cliente_de`), si ese otro no corre aquí.
//! - `papel::CANAL` de nombre `catalogo`: una conexión con el catálogo de
//!   controladores, si alguno usa módulos (`Manejador::familias`).
//! - Lo que cada uno pide además (`Manejador::recursos` como `papel::RECURSO`
//!   y `Manejador::archivos` como `papel::PROGRAMA`): el anfitrión se lo da al
//!   suyo.

#![no_std]

extern crate alloc;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use administrador::{Cliente as Administrador, EntradaAparato};
use biblioteca as nv;
use controlador::Identidad;
use controlador::catalogo::Cliente as Catalogo;
use controlador::familias::almacenamiento::Almacenamiento;
use controlador::familias::buses::Buses;
use controlador::familias::camara::Camara;
use controlador::familias::entrada::Entrada;
use controlador::familias::impresion::Impresion;
use controlador::familias::integracion::Integracion;
use controlador::familias::red::Red;
use controlador::familias::sonido::Sonido;
use controlador::familias::usb::Usb;
use controlador::familias::video::Video;
use controlador::familias::wifi::Wifi;
use controlador::modulo::Familia;
use nv::interfaz::TipoRecurso;
use nv::sinc::Mutex;
use nv::{Canal, Memoria, Recurso, eprintln};

/// Nombre del canal con el administrador de aparatos en el mensaje inicial.
pub const NOMBRE_CANAL_ADMINISTRADOR: &str = "administrador";
/// Nombre del proceso del anfitrión.
pub const NOMBRE_PROCESO: &str = "anfitrion";
/// Nombre del archivo del anfitrión en el paquete de arranque.
pub const ARCHIVO: &str = "anfitrion.elf";

/// Dice si un manejador conoce por sí mismo un aparato de la lista del
/// administrador, sin módulo.
pub type Usa = fn(&EntradaAparato) -> bool;

/// Dice si un aparato lo maneja este mismo proceso.
pub type Propios = Arc<dyn Fn(&EntradaAparato) -> bool + Send + Sync>;

/// Cuándo se lanza un manejador.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cuando {
    /// En todo arranque: hay quien lo usa aunque no tenga ningún aparato.
    Siempre,
    /// Solo si hay un aparato para él, al arrancar o cuando aparezca.
    ConAparato,
    /// Si hay un aparato para él o cuando un cliente le habla: también sirve sin
    /// aparatos propios (impresoras de la red).
    ConAparatoOPedido,
}

/// Cuántas respuestas del catálogo se recuerdan.
const MAX_VISTOS: usize = 512;

/// A qué manejador le toca cada aparato: la tabla y el catálogo.
#[derive(Default)]
pub struct Asignador {
    catalogo: Option<Arc<Catalogo>>,
    /// La familia que dijo el catálogo para cada identidad.
    vistos: Mutex<Vec<(Identidad, Option<String>)>>,
    /// Ya se dijo que el catálogo no contesta.
    avisado: AtomicBool,
    /// Con qué se elige cada aparato que no es PCI, por su `direccion`: no está en
    /// su entrada (`aprender`).
    otros: Mutex<Vec<(u32, Identidad)>>,
}

impl Asignador {
    /// Sin catálogo, solo cuenta lo que cada manejador conoce por sí mismo.
    pub fn nuevo(catalogo: Option<Arc<Catalogo>>) -> Asignador {
        Asignador { catalogo, ..Asignador::default() }
    }

    /// Pregunta al administrador la identidad de los aparatos de la lista que no son
    /// PCI. Antes de esto no le tocan a ningún manejador.
    pub fn aprender(&self, administrador: &Administrador, lista: &[EntradaAparato]) {
        if self.catalogo.is_none() {
            return;
        }
        let mut otros = self.otros.tomar();
        otros.retain(|(d, _)| lista.iter().any(|e| e.direccion == *d));
        for e in lista.iter().filter(|e| !e.es_pci()) {
            if otros.iter().any(|(d, _)| *d == e.direccion) {
                continue;
            }
            // Uno publicado puede haberse ido desde que se leyó la lista.
            if let Ok(id) = administrador.identidad(e) {
                otros.push((e.direccion, id));
            }
        }
    }

    /// La familia del módulo que el catálogo le da a un aparato.
    fn familia(&self, e: &EntradaAparato) -> Option<String> {
        let catalogo = self.catalogo.as_ref()?;
        let id = if e.es_pci() {
            e.identidad()
        } else {
            self.otros.tomar().iter().find(|(d, _)| *d == e.direccion).map(|(_, id)| id.clone())?
        };
        if let Some((_, f)) = self.vistos.tomar().iter().find(|(i, _)| *i == id) {
            return f.clone();
        }
        let familia = match catalogo.candidatos(&id) {
            Ok(lista) => lista.into_iter().next().map(|c| c.familia),
            Err(f) => {
                if !self.avisado.swap(true, Ordering::Relaxed) {
                    eprintln!("no se sabe a qué familia le toca «{}» ni los demás aparatos: {}", e.nombre(), f);
                }
                return None;
            }
        };
        let mut vistos = self.vistos.tomar();
        if vistos.len() < MAX_VISTOS {
            vistos.push((id, familia.clone()));
        }
        familia
    }

    /// Si el manejador `indice` de la tabla maneja este aparato.
    pub fn maneja(&self, indice: usize, e: &EntradaAparato) -> bool {
        let m = &MANEJADORES[indice];
        if (m.usa)(e) {
            return true;
        }
        if m.familias.is_empty() || e.desconocido() || MANEJADORES.iter().any(|otro| (otro.usa)(e)) {
            return false;
        }
        self.familia(e).is_some_and(|f| m.familias.contains(&f.as_str()))
    }
}

/// Lo que el anfitrión da a un manejador además de su canal y su conexión con
/// el administrador: lo que lo une con otro manejador de su mismo proceso y lo
/// que pidió del mensaje inicial.
#[derive(Default)]
pub struct Enlaces {
    /// Para un manejador que es cliente de otro (`Manejador::cliente_de`): su
    /// conexión con el servicio de ese otro.
    pub servicio: Option<Canal>,
    /// Para un manejador que es servidor de otros: los extremos de las
    /// conexiones que sus clientes del mismo proceso usan con él.
    pub clientes: Vec<Canal>,
    /// La conexión con el catálogo, para un manejador con `familias`.
    pub catalogo: Option<Arc<Catalogo>>,
    /// Los recursos de `Manejador::recursos` que llegaron, por su nombre.
    pub recursos: Vec<(String, Recurso)>,
    /// Los archivos del paquete de arranque de `Manejador::archivos`.
    pub archivos: Vec<(String, Memoria)>,
}

/// Un manejador que el anfitrión sabe correr.
pub struct Manejador {
    /// Nombre de su canal de servicio (`papel::CANAL`), el mismo con que lo
    /// buscan sus clientes: `disco`, `usb`, `red`, `sonido`.
    pub nombre: &'static str,
    /// Su programa propio en el paquete de arranque, para cuando no comparte
    /// grupo con ningún otro.
    pub archivo: &'static str,
    /// Con qué nombre de canal pide su programa propio la conexión con el
    /// administrador (`papel::CANAL`).
    pub canal_administrador: &'static str,
    /// Qué aparatos de la lista conoce por sí mismo.
    pub usa: Usa,
    /// De qué familias de módulos es (`controlador::familias`): maneja además
    /// los aparatos que el catálogo asigna a ellas, y recibe una conexión con él.
    pub familias: &'static [&'static str],
    pub cuando: Cuando,
    /// Nombre del canal de servicio de otro manejador del que este es cliente
    /// (`usb` lo es de `red`, para registrar las interfaces RNDIS). Si ese
    /// otro corre en el mismo proceso, el anfitrión los une con un par de
    /// canales (`Enlaces`); si no, `inicio` le pasa el canal a su programa
    /// propio o al anfitrión (`enlace_de`).
    pub cliente_de: Option<&'static str>,
    /// Los recursos que necesita además del de energía, con el nombre con que
    /// van en el mensaje inicial (`papel::RECURSO`).
    pub recursos: &'static [(TipoRecurso, &'static str)],
    /// Qué archivos del paquete de arranque necesita (`papel::PROGRAMA`).
    pub archivos: fn(&str) -> bool,
    /// Lo corre en el hilo que lo llama: canal de servicio, conexión con el
    /// administrador (si la hay), qué aparatos maneja el proceso entero
    /// (los de todos los manejadores que corren juntos) y sus enlaces con otros
    /// manejadores del proceso. Solo vuelve si el servicio termina.
    pub servir: fn(Canal, Option<Canal>, Propios, Enlaces) -> i64,
}

/// Los manejadores de aparatos. Para que un manejador nuevo comparta proceso
/// con los demás, se agrega aquí, con su `usa` y sus `familias`.
pub static MANEJADORES: [Manejador; 11] = [
    Manejador {
        nombre: disco::NOMBRE_CANAL,
        archivo: "disco.elf",
        canal_administrador: disco::NOMBRE_CANAL_ADMINISTRADOR,
        usa: ninguno,
        familias: &[Almacenamiento::NOMBRE],
        cuando: Cuando::Siempre,
        cliente_de: None,
        recursos: &disco::RECURSOS,
        archivos: ningun_archivo,
        servir: servir_disco,
    },
    Manejador {
        nombre: usb::NOMBRE_CANAL,
        archivo: "usb.elf",
        canal_administrador: usb::NOMBRE_CANAL_ADMINISTRADOR,
        usa: usb::usa,
        familias: &[Usb::NOMBRE],
        cuando: Cuando::Siempre,
        cliente_de: Some(red::NOMBRE_CANAL),
        recursos: &[],
        archivos: ningun_archivo,
        servir: servir_usb,
    },
    Manejador {
        nombre: red::NOMBRE_CANAL,
        archivo: "red.elf",
        canal_administrador: red::NOMBRE_CANAL_ADMINISTRADOR,
        usa: ninguno,
        familias: &[Red::NOMBRE],
        cuando: Cuando::Siempre,
        cliente_de: None,
        recursos: &[],
        archivos: ningun_archivo,
        servir: servir_red,
    },
    Manejador {
        nombre: sonido::NOMBRE_CANAL,
        archivo: "sonido.elf",
        canal_administrador: sonido::NOMBRE_CANAL_APARATOS,
        usa: sonido::usa,
        familias: &[Sonido::NOMBRE],
        cuando: Cuando::Siempre,
        cliente_de: None,
        recursos: &[],
        archivos: sonido::del_equipo::es_suyo,
        servir: servir_sonido,
    },
    Manejador {
        nombre: video::NOMBRE_CANAL,
        archivo: "video.elf",
        canal_administrador: video::NOMBRE_CANAL_APARATOS,
        usa: ninguno,
        familias: &[Video::NOMBRE],
        cuando: Cuando::Siempre,
        cliente_de: None,
        recursos: &video::RECURSOS,
        archivos: video::usa_archivo,
        servir: servir_video,
    },
    Manejador {
        nombre: buses::NOMBRE_CANAL,
        archivo: "buses.elf",
        canal_administrador: buses::NOMBRE_CANAL_ADMINISTRADOR,
        usa: ninguno,
        familias: &[Buses::NOMBRE, "usbc", "plataforma", "thunderbolt", "modem", "periferico"],
        cuando: Cuando::ConAparatoOPedido,
        cliente_de: Some(red::NOMBRE_CANAL),
        recursos: &buses::RECURSOS,
        archivos: ningun_archivo,
        servir: servir_buses,
    },
    Manejador {
        nombre: camara::NOMBRE_CANAL,
        archivo: "camara.elf",
        canal_administrador: camara::NOMBRE_CANAL_ADMINISTRADOR,
        usa: ninguno,
        familias: &[Camara::NOMBRE],
        cuando: Cuando::ConAparatoOPedido,
        cliente_de: None,
        recursos: &camara::RECURSOS,
        archivos: ningun_archivo,
        servir: servir_camara,
    },
    Manejador {
        nombre: wifi::NOMBRE_CANAL,
        archivo: "wifi.elf",
        canal_administrador: wifi::NOMBRE_CANAL_ADMINISTRADOR,
        usa: ninguno,
        familias: &[Wifi::NOMBRE],
        cuando: Cuando::Siempre,
        cliente_de: Some(red::NOMBRE_CANAL),
        recursos: &[],
        archivos: |n| n == wifi::del_equipo::ARCHIVO,
        servir: servir_wifi,
    },
    Manejador {
        nombre: entrada::NOMBRE_CANAL,
        archivo: "entrada.elf",
        canal_administrador: entrada::NOMBRE_CANAL_ADMINISTRADOR,
        usa: ninguno,
        familias: &[Entrada::NOMBRE],
        cuando: Cuando::Siempre,
        cliente_de: Some(usb::NOMBRE_CANAL),
        recursos: &[],
        archivos: ningun_archivo,
        servir: servir_entrada,
    },
    Manejador {
        nombre: impresion::NOMBRE_CANAL,
        archivo: "impresion.elf",
        canal_administrador: impresion::NOMBRE_CANAL_ADMINISTRADOR,
        usa: ninguno,
        familias: &[Impresion::NOMBRE],
        cuando: Cuando::ConAparatoOPedido,
        cliente_de: Some(red::NOMBRE_CANAL),
        recursos: &[],
        archivos: ningun_archivo,
        servir: servir_impresion,
    },
    Manejador {
        nombre: integracion::NOMBRE_CANAL,
        archivo: "integracion.elf",
        canal_administrador: integracion::NOMBRE_CANAL_ADMINISTRADOR,
        usa: ninguno,
        familias: &[Integracion::NOMBRE],
        cuando: Cuando::ConAparatoOPedido,
        cliente_de: None,
        recursos: &[],
        archivos: ningun_archivo,
        servir: servir_integracion,
    },
];

/// Con qué nombre recibe el anfitrión la conexión del manejador `nombre` con el
/// servicio del que es cliente, cuando ese servicio corre en otro proceso.
pub fn enlace_de(nombre: &str) -> String {
    alloc::format!("{}{}", PREFIJO_ENLACE, nombre)
}

pub const PREFIJO_ENLACE: &str = "cliente-";

/// El índice en `MANEJADORES` del manejador con ese nombre de canal.
pub fn indice_de(nombre: &str) -> Option<usize> {
    MANEJADORES.iter().position(|m| m.nombre == nombre)
}

/// Para un manejador que solo maneja lo que el catálogo asigna a sus familias.
fn ninguno(_: &EntradaAparato) -> bool {
    false
}

fn ningun_archivo(_nombre: &str) -> bool {
    false
}

fn sin_administrador(nombre: &str) -> i64 {
    eprintln!(
        "{}: el anfitrión no tiene una conexión con el administrador de aparatos para este manejador: el servicio no arranca",
        nombre
    );
    -(nv::Error::NoEncontrado as i64)
}

fn servir_disco(canal: Canal, administrador: Option<Canal>, _propios: Propios, enlaces: Enlaces) -> i64 {
    match administrador {
        Some(a) => disco::servir(canal, a, enlaces.catalogo, enlaces.recursos),
        None => sin_administrador("disco"),
    }
}

fn servir_usb(canal: Canal, administrador: Option<Canal>, _propios: Propios, enlaces: Enlaces) -> i64 {
    match administrador {
        Some(a) => usb::servir(canal, a, enlaces.servicio, enlaces.catalogo),
        None => sin_administrador("usb"),
    }
}

/// Como la Ethernet: una función de sonido comparte grupo de aislamiento con la
/// gráfica (su HDMI), que maneja este mismo proceso.
fn servir_sonido(canal: Canal, administrador: Option<Canal>, propios: Propios, enlaces: Enlaces) -> i64 {
    let vecino: sonido::VecinoPropio = Box::new(move |e: &EntradaAparato| propios(e));
    let del_equipo = sonido::del_equipo::Recibido::de(enlaces.archivos.into_iter());
    match administrador {
        Some(a) => sonido::servir(canal, a, enlaces.catalogo, del_equipo, Some(vecino)),
        None => sin_administrador("sonido"),
    }
}

/// Sin la conexión con `usb` corre con sus propios aparatos: sus clientes
/// siguen con `usb` para los de USB.
fn servir_entrada(canal: Canal, administrador: Option<Canal>, _propios: Propios, enlaces: Enlaces) -> i64 {
    match administrador {
        Some(a) => entrada::servir(canal, a, enlaces.servicio, enlaces.catalogo),
        None => sin_administrador("entrada"),
    }
}

fn servir_video(canal: Canal, administrador: Option<Canal>, _propios: Propios, enlaces: Enlaces) -> i64 {
    match administrador {
        Some(a) => {
            let entregas = video::Entregas { recursos: enlaces.recursos, archivos: enlaces.archivos };
            video::servir(canal, a, enlaces.catalogo, entregas)
        }
        None => sin_administrador("video"),
    }
}

fn servir_buses(canal: Canal, administrador: Option<Canal>, propios: Propios, enlaces: Enlaces) -> i64 {
    match (administrador, enlaces.catalogo) {
        (Some(a), Some(c)) => {
            if let Some(red) = &enlaces.servicio {
                match red.duplicar_igual() {
                    Ok(copia) => buses::modem::preparar(nv::Canal::desde_manija(copia)),
                    Err(e) => eprintln!("buses: los módems quedan sin el servicio de red: {}", e.nombre()),
                }
            }
            buses::thunderbolt::preparar(buses::thunderbolt::Externas { red: enlaces.servicio, ..Default::default() });
            buses::servir(canal, a, c, enlaces.recursos, Some(propios))
        }
        (None, _) => sin_administrador("buses"),
        (_, None) => {
            eprintln!("buses: el anfitrión no tiene una conexión con el catálogo de controladores: el servicio no arranca");
            -(nv::Error::NoEncontrado as i64)
        }
    }
}

fn servir_camara(canal: Canal, administrador: Option<Canal>, _propios: Propios, enlaces: Enlaces) -> i64 {
    match (administrador, enlaces.catalogo) {
        (Some(a), Some(c)) => {
            let equipo = enlaces.recursos.into_iter().find(|(n, _)| n == camara::RECURSO_EQUIPO).map(|(_, r)| r);
            camara::servir(canal, a, c, equipo)
        }
        (None, _) => sin_administrador("camara"),
        (_, None) => {
            eprintln!("camara: el anfitrión no tiene una conexión con el catálogo de controladores: el servicio no arranca");
            -(nv::Error::NoEncontrado as i64)
        }
    }
}

/// La Ethernet no se toca si su grupo tiene almacenamiento, pantalla o USB que
/// maneja otro dueño; lo que maneja este proceso no cuenta.
fn servir_red(canal: Canal, administrador: Option<Canal>, propios: Propios, enlaces: Enlaces) -> i64 {
    let vecino: red::VecinoPropio = Box::new(move |e: &EntradaAparato| propios(e));
    red::servir_en_anfitrion(canal, administrador, enlaces.catalogo, Some(vecino), enlaces.clientes)
}

/// Como la Ethernet: comparte grupo de aislamiento con lo que cuelga del mismo
/// chipset.
fn servir_wifi(canal: Canal, administrador: Option<Canal>, propios: Propios, enlaces: Enlaces) -> i64 {
    let vecino: wifi::VecinoPropio = Box::new(move |e: &EntradaAparato| propios(e));
    let del_equipo = enlaces.archivos.into_iter().find(|(n, _)| n == wifi::del_equipo::ARCHIVO).map(|(_, m)| m);
    wifi::servir_en_anfitrion(canal, administrador, enlaces.catalogo, enlaces.servicio, del_equipo, vecino)
}

fn servir_impresion(canal: Canal, administrador: Option<Canal>, _propios: Propios, enlaces: Enlaces) -> i64 {
    impresion::servir(canal, administrador, enlaces.catalogo, enlaces.servicio)
}

fn servir_integracion(canal: Canal, administrador: Option<Canal>, _propios: Propios, enlaces: Enlaces) -> i64 {
    integracion::servir(canal, administrador, enlaces.catalogo)
}

/// Los aparatos de la lista que maneja el manejador `indice`.
pub fn aparatos_de<'a>(lista: &'a [EntradaAparato], indice: usize, asignador: &Asignador) -> Vec<&'a EntradaAparato> {
    lista.iter().filter(|e| asignador.maneja(indice, e)).collect()
}

/// `true` si algún aparato del manejador `i` y alguno del manejador `j` son el
/// mismo o están en un mismo grupo de aislamiento (el grupo 0 es «sin grupo»).
fn comparten_grupo(suyos: &[Vec<&EntradaAparato>], i: usize, j: usize) -> bool {
    let de_j = &suyos[j];
    suyos[i]
        .iter()
        .any(|a| de_j.iter().any(|b| a.direccion == b.direccion || (a.grupo != 0 && a.grupo == b.grupo)))
}

fn raiz(padre: &[usize], mut x: usize) -> usize {
    while padre[x] != x {
        x = padre[x];
    }
    x
}

/// Reparte los manejadores en procesos: los que comparten algún grupo de
/// aislamiento (directamente o por medio de otro) quedan en el mismo conjunto;
/// los demás, cada uno solo. Devuelve los conjuntos como índices de
/// `MANEJADORES`, cada uno en orden y los conjuntos en el orden de su primer
/// índice. Un conjunto de uno corre como programa propio; uno de varios, en un
/// anfitrión. Un manejador sin aparatos en la lista queda solo.
pub fn planificar(lista: &[EntradaAparato], asignador: &Asignador) -> Vec<Vec<usize>> {
    let n = MANEJADORES.len();
    let suyos: Vec<Vec<&EntradaAparato>> = (0..n).map(|i| aparatos_de(lista, i, asignador)).collect();
    let mut padre: Vec<usize> = (0..n).collect();
    for i in 0..n {
        for j in (i + 1)..n {
            if comparten_grupo(&suyos, i, j) {
                let (a, b) = (raiz(&padre, i), raiz(&padre, j));
                if a != b {
                    padre[a.max(b)] = a.min(b);
                }
            }
        }
    }
    let mut conjuntos: Vec<Vec<usize>> = Vec::new();
    for i in 0..n {
        let r = raiz(&padre, i);
        if r == i {
            conjuntos.push(alloc::vec![i]);
        } else if let Some(c) = conjuntos.iter_mut().find(|c| c[0] == r) {
            c.push(i);
        }
    }
    conjuntos
}
