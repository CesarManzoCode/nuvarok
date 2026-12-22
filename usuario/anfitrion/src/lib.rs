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
//! `video::servir`); el programa
//! propio de cada uno (`main.rs`) y este anfitrión solo cambian quién los
//! llama.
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
//!   ese manejador (`disco`, `usb`, `red`, `sonido`, `video`): por ahí
//!   atiende a sus clientes. Solo corren los manejadores cuyo canal llega.
//! - Lo que cada uno pide además (`Manejador::recursos` como `papel::RECURSO`
//!   y `Manejador::archivos` como `papel::PROGRAMA`): el anfitrión se lo da al
//!   suyo.

#![no_std]

extern crate alloc;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use administrador::EntradaAparato;
use biblioteca as nv;
use nv::interfaz::TipoRecurso;
use nv::{Canal, Memoria, Recurso, eprintln};

/// Nombre del canal con el administrador de aparatos en el mensaje inicial.
pub const NOMBRE_CANAL_ADMINISTRADOR: &str = "administrador";
/// Nombre del proceso del anfitrión.
pub const NOMBRE_PROCESO: &str = "anfitrion";
/// Nombre del archivo del anfitrión en el paquete de arranque.
pub const ARCHIVO: &str = "anfitrion.elf";

/// Dice si un manejador maneja un aparato de la lista del administrador.
pub type Usa = fn(&EntradaAparato) -> bool;

/// Lo que el anfitrión da a un manejador además de su canal y su conexión con
/// el administrador: lo que lo une con otro manejador de su mismo proceso y lo
/// que pidió del mensaje inicial.
#[derive(Default)]
pub struct Enlaces {
    /// Para un manejador que es cliente de otro (`Manejador::cliente_de`): su
    /// conexión con el servicio de ese otro, si corre en este proceso.
    pub servicio: Option<Canal>,
    /// Para un manejador que es servidor de otros: los extremos de las
    /// conexiones que sus clientes del mismo proceso usan con él.
    pub clientes: Vec<Canal>,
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
    /// Qué aparatos de la lista maneja.
    pub usa: Usa,
    /// Nombre del canal de servicio de otro manejador del que este es cliente
    /// (`usb` lo es de `red`, para registrar las interfaces RNDIS). Si ese
    /// otro corre en el mismo proceso, el anfitrión los une con un par de
    /// canales (`Enlaces`); si no, `inicio` le pasa el canal a su programa
    /// propio.
    pub cliente_de: Option<&'static str>,
    /// Los recursos que necesita además del de energía, con el nombre con que
    /// van en el mensaje inicial (`papel::RECURSO`).
    pub recursos: &'static [(TipoRecurso, &'static str)],
    /// Qué archivos del paquete de arranque necesita (`papel::PROGRAMA`).
    pub archivos: fn(&str) -> bool,
    /// Lo corre en el hilo que lo llama: canal de servicio, conexión con el
    /// administrador (si la hay), qué aparatos maneja el proceso entero
    /// (la unión de los `usa` de todos los manejadores que corren juntos) y
    /// sus enlaces con otros manejadores del proceso. Solo vuelve si el
    /// servicio termina.
    pub servir: fn(Canal, Option<Canal>, Vec<Usa>, Enlaces) -> i64,
}

/// Los manejadores de aparatos. Para que un manejador nuevo comparta proceso
/// con los demás, se agrega aquí, con su `usa`.
pub static MANEJADORES: [Manejador; 5] = [
    Manejador {
        nombre: disco::NOMBRE_CANAL,
        archivo: "disco.elf",
        canal_administrador: disco::NOMBRE_CANAL_ADMINISTRADOR,
        usa: disco::usa,
        cliente_de: None,
        recursos: &[],
        archivos: ningun_archivo,
        servir: servir_disco,
    },
    Manejador {
        nombre: usb::NOMBRE_CANAL,
        archivo: "usb.elf",
        canal_administrador: usb::NOMBRE_CANAL_ADMINISTRADOR,
        usa: usb::usa,
        cliente_de: Some(red::NOMBRE_CANAL),
        recursos: &[],
        archivos: ningun_archivo,
        servir: servir_usb,
    },
    Manejador {
        nombre: red::NOMBRE_CANAL,
        archivo: "red.elf",
        canal_administrador: red::NOMBRE_CANAL_ADMINISTRADOR,
        usa: red::usa,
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
        cliente_de: None,
        recursos: &[],
        archivos: ningun_archivo,
        servir: servir_sonido,
    },
    Manejador {
        nombre: video::NOMBRE_CANAL,
        archivo: "video.elf",
        canal_administrador: video::NOMBRE_CANAL_APARATOS,
        usa: video::usa,
        cliente_de: None,
        recursos: &video::RECURSOS,
        archivos: video::usa_archivo,
        servir: servir_video,
    },
];

/// El índice en `MANEJADORES` del manejador con ese nombre de canal.
pub fn indice_de(nombre: &str) -> Option<usize> {
    MANEJADORES.iter().position(|m| m.nombre == nombre)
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

fn servir_disco(canal: Canal, administrador: Option<Canal>, _propios: Vec<Usa>, _enlaces: Enlaces) -> i64 {
    match administrador {
        Some(a) => disco::servir(canal, a),
        None => sin_administrador("disco"),
    }
}

fn servir_usb(canal: Canal, administrador: Option<Canal>, _propios: Vec<Usa>, enlaces: Enlaces) -> i64 {
    match administrador {
        Some(a) => usb::servir(canal, a, enlaces.servicio),
        None => sin_administrador("usb"),
    }
}

fn servir_sonido(canal: Canal, administrador: Option<Canal>, _propios: Vec<Usa>, _enlaces: Enlaces) -> i64 {
    match administrador {
        Some(a) => sonido::servir(canal, a),
        None => sin_administrador("sonido"),
    }
}

fn servir_video(canal: Canal, administrador: Option<Canal>, _propios: Vec<Usa>, enlaces: Enlaces) -> i64 {
    match administrador {
        Some(a) => {
            let entregas = video::Entregas { recursos: enlaces.recursos, archivos: enlaces.archivos };
            video::servir(canal, a, entregas)
        }
        None => sin_administrador("video"),
    }
}

/// La Ethernet no se toca si su grupo tiene almacenamiento, pantalla o USB que
/// maneja otro dueño; lo que maneja este proceso no cuenta.
fn servir_red(canal: Canal, administrador: Option<Canal>, propios: Vec<Usa>, enlaces: Enlaces) -> i64 {
    let vecino: red::VecinoPropio = Box::new(move |e: &EntradaAparato| propios.iter().any(|usa| usa(e)));
    red::servir_en_anfitrion(canal, administrador, Some(vecino), enlaces.clientes)
}

/// Los aparatos de la lista que maneja el manejador `indice` (por la tabla).
pub fn aparatos_de(lista: &[EntradaAparato], indice: usize) -> Vec<&EntradaAparato> {
    lista.iter().filter(|e| (MANEJADORES[indice].usa)(e)).collect()
}

/// `true` si algún aparato del manejador `i` y alguno del manejador `j` son el
/// mismo o están en un mismo grupo de aislamiento (el grupo 0 es «sin grupo»).
fn comparten_grupo(lista: &[EntradaAparato], i: usize, j: usize) -> bool {
    let de_j = aparatos_de(lista, j);
    aparatos_de(lista, i)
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
pub fn planificar(lista: &[EntradaAparato]) -> Vec<Vec<usize>> {
    let n = MANEJADORES.len();
    let mut padre: Vec<usize> = (0..n).collect();
    for i in 0..n {
        for j in (i + 1)..n {
            if comparten_grupo(lista, i, j) {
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
