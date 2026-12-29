//! Los aparatos como los muestra `/sys`: cada uno en `devices` con `uevent`,
//! `subsystem` y `dev`, enlazado desde su clase o bus y desde `dev/char`. Sale
//! de lo que hay de verdad: los de `/dev`, la tarjeta de sonido, las
//! interfaces de red y la temperatura. `udev` describe los mismos.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt::Write;

use comun::archivos::TipoNodo;

use super::motor::{Arbol, Carpeta, NodoV};
use super::{APARATOS, Aparato, dev, maquina};
use crate::archivo::modo;
use crate::errno::{Errno, Res};
use crate::hilo::Hilo;
use crate::procesos::espacios::{self, EspacioRed};

pub const TARJETA: &str = "devices/virtual/sound/card0";
const REDES: &str = "devices/virtual/net";

pub struct Disp {
    /// Bajo `/sys`; el último componente es su nombre.
    pub ruta: String,
    pub clase: &'static str,
    /// Mayor, menor y si es de bloques.
    pub numero: Option<(u32, u32, bool)>,
    pub uevent: String,
    pub atributos: Vec<(&'static str, NodoV)>,
}

impl Disp {
    pub fn nombre(&self) -> &str {
        self.ruta.rsplit('/').next().unwrap_or("")
    }
}

fn texto(t: impl Into<String>) -> NodoV {
    NodoV::fijo(0o444, t.into())
}

/// El camino desde la carpeta `ruta` hasta `/sys`.
fn subida(ruta: &str) -> String {
    "../".repeat(ruta.split('/').count())
}

/// `uevent` y `subsystem` de la carpeta `ruta`.
fn identidad(a: &mut Arbol, ruta: &str, subsistema: &str, uevent: String) {
    a.poner(&format!("{ruta}/uevent"), texto(uevent));
    a.poner(&format!("{ruta}/subsystem"), NodoV::enlace(format!("{}{subsistema}", subida(ruta))));
}

/// Un aparato de un bus (procesadores, nodos de memoria).
pub fn de_bus(a: &mut Arbol, ruta: &str, bus: &str, nombre: &str) {
    identidad(a, ruta, &format!("bus/{bus}"), String::new());
    a.poner(&format!("bus/{bus}/devices/{nombre}"), NodoV::enlace(format!("../../../{ruta}")));
}

fn de_dev(a: &Aparato) -> Disp {
    let nombre = a.ruta.rsplit('/').next().unwrap_or("");
    let bloques = a.modo & modo::TIPO == modo::BLOQUES;
    let clase = match (a.ruta.split_once('/').map(|p| p.0), a.mayor) {
        (Some("snd"), _) => "sound",
        (Some("input"), _) => "input",
        (Some("dri"), _) => "drm",
        _ if bloques => "block",
        (_, 1) => "mem",
        (_, 4 | 5) => "tty",
        _ => "misc",
    };
    let ruta = match clase {
        "sound" if nombre != "timer" => format!("{TARJETA}/{nombre}"),
        _ => format!("devices/virtual/{clase}/{nombre}"),
    };
    let mut uevent = format!("MAJOR={}\nMINOR={}\nDEVNAME={}\n", a.mayor, a.menor, a.ruta);
    if clase == "mem" {
        let _ = writeln!(uevent, "DEVMODE=0{:o}", a.modo & 0o7777);
    }
    let mut atributos = Vec::new();
    if ruta.starts_with(TARJETA) {
        atributos.push(("device", NodoV::enlace("../../card0")));
    }
    if nombre.starts_with("pcm") {
        atributos.push(("pcm_class", texto("generic\n")));
    }
    Disp { ruta, clase, numero: Some((a.mayor, a.menor, bloques)), uevent, atributos }
}

/// Todos menos las interfaces de red, que cambian mientras se usa.
pub fn fijos() -> Vec<Disp> {
    dev::registrar_propios();
    let registrados = APARATOS.tomar().clone();
    let mut v: Vec<Disp> = registrados.iter().map(|a| de_dev(a)).collect();
    if crate::sonido::hay() {
        v.push(Disp {
            ruta: String::from(TARJETA),
            clase: "sound",
            numero: None,
            uevent: String::new(),
            atributos: alloc::vec![("id", texto(format!("{}\n", crate::sonido::NOMBRE))), ("number", texto("0\n"))],
        });
    }
    if maquina::temperatura().is_some() {
        let temperatura =
            NodoV::texto(0o444, |_| Ok(format!("{}\n", maquina::temperatura().ok_or(Errno::ENODATA)?).into_bytes()));
        v.push(Disp {
            ruta: String::from("devices/virtual/thermal/thermal_zone0"),
            clase: "thermal",
            numero: None,
            uevent: String::new(),
            atributos: alloc::vec![("type", texto("cpu-thermal\n")), ("temp", temperatura)],
        });
    }
    v
}

/// Los nombres de las interfaces según `/proc/net/dev`.
pub fn interfaces(red: Option<&Arc<EspacioRed>>) -> Vec<String> {
    crate::red::proc_net(red, "dev")
        .unwrap_or_default()
        .lines()
        .skip(2)
        .filter_map(|l| l.split_once(':').map(|(n, _)| String::from(n.trim())))
        .collect()
}

/// Las columnas de `/proc/net/dev`, como se llaman en `statistics/`.
const ESTADISTICAS: [(&str, usize); 8] = [
    ("rx_bytes", 0),
    ("rx_packets", 1),
    ("rx_errors", 2),
    ("rx_dropped", 3),
    ("tx_bytes", 8),
    ("tx_packets", 9),
    ("tx_errors", 10),
    ("tx_dropped", 11),
];

fn contador(red: Option<&Arc<EspacioRed>>, interfaz: &str, columna: usize) -> Res<Vec<u8>> {
    let texto = crate::red::proc_net(red, "dev").ok_or(Errno::ENOENT)?;
    let valor = texto
        .lines()
        .filter_map(|l| l.split_once(':'))
        .find(|(n, _)| n.trim() == interfaz)
        .and_then(|(_, r)| r.split_whitespace().nth(columna))
        .ok_or(Errno::ENOENT)?;
    Ok(format!("{valor}\n").into_bytes())
}

const ATRIBUTOS: [&str; 11] =
    ["address", "addr_len", "broadcast", "carrier", "flags", "ifindex", "iflink", "mtu", "operstate", "speed", "type"];

/// `class/net` (enlaces) o `devices/virtual/net` (las carpetas).
struct Redes {
    de_clase: bool,
}

impl Carpeta for Redes {
    fn listar(&self, h: &Hilo) -> Res<Vec<(Vec<u8>, TipoNodo)>> {
        let tipo = if self.de_clase { TipoNodo::EnlaceSimbolico } else { TipoNodo::Directorio };
        Ok(interfaces(espacios::red(h).as_ref()).into_iter().map(|n| (n.into_bytes(), tipo)).collect())
    }

    fn buscar(&self, h: &Hilo, nombre: &[u8]) -> Res<NodoV> {
        let red = espacios::red(h);
        let interfaz = interfaces(red.as_ref()).into_iter().find(|i| i.as_bytes() == nombre).ok_or(Errno::ENOENT)?;
        if self.de_clase {
            return Ok(NodoV::enlace(format!("../../{REDES}/{interfaz}")));
        }
        let atributo = |n: &str| crate::red::proc_net(red.as_ref(), &format!("sys/{interfaz}/{n}"));
        let mut a = Arbol::default();
        for n in ATRIBUTOS {
            if let Some(valor) = atributo(n) {
                a.poner(n, NodoV::fijo(0o444, valor));
            }
        }
        for (archivo, columna) in ESTADISTICAS {
            let i = interfaz.clone();
            a.poner(&format!("statistics/{archivo}"), NodoV::texto(0o444, move |h| contador(espacios::red(h).as_ref(), &i, columna)));
        }
        let indice = atributo("ifindex").unwrap_or_default();
        a.poner("uevent", texto(format!("INTERFACE={interfaz}\nIFINDEX={indice}")));
        a.poner("subsystem", NodoV::enlace(format!("{}class/net", subida(&format!("{REDES}/{interfaz}")))));
        Ok(NodoV::carpeta(a.entradas(), 0o555))
    }
}

/// Pone en `/sys` los aparatos con sus enlaces.
pub fn poner(a: &mut Arbol) {
    for d in fijos() {
        let clase = format!("class/{}", d.clase);
        a.poner(&format!("{clase}/{}", d.nombre()), NodoV::enlace(format!("../../{}", d.ruta)));
        identidad(a, &d.ruta, &clase, d.uevent.clone());
        if let Some((mayor, menor, bloques)) = d.numero {
            let tipo = if bloques { "block" } else { "char" };
            a.poner(&format!("{}/dev", d.ruta), texto(format!("{mayor}:{menor}\n")));
            a.poner(&format!("dev/{tipo}/{mayor}:{menor}"), NodoV::enlace(format!("../../{}", d.ruta)));
        }
        for (nombre, nodo) in d.atributos {
            a.poner(&format!("{}/{nombre}", d.ruta), nodo);
        }
    }
    let redes = |de_clase| NodoV::carpeta(Redes { de_clase }, 0o555);
    a.poner("class/net", redes(true));
    a.poner(REDES, redes(false));
}
