//! Las impresoras y los escáneres que el servicio conoce: los de USB, los hallados
//! en la red y los que alguien agregó. Los de un mismo aparato se juntan en uno.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;

use controlador::familias::impresion::ClaseCanal;
use impresion_formatos::{Lenguaje, Opciones};
use red::cliente::Cliente as Red;

use crate::buscar::{Hallado, Servicio};
use crate::flujo::{self, Flujo};
use crate::ipp::Puerta;
use crate::local::{Enlace, UsbFlujo};
use crate::uri::{Esquema, Uri};

pub const MAX_EQUIPOS: usize = 64;

/// De dónde salió un equipo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origen {
    Usb,
    Red,
    Mano,
}

impl Origen {
    pub fn nombre(self) -> &'static str {
        match self {
            Origen::Usb => "usb",
            Origen::Red => "red",
            Origen::Mano => "agregado",
        }
    }
}

#[derive(Clone)]
pub enum Camino {
    Ipp(Uri),
    Lpd(Uri),
    Tubo(Uri),
    /// Un aparato USB: su canal de impresora y sus canales HTTP (IPP sobre USB).
    Usb { crudo: Option<Arc<Enlace>>, http: Vec<Arc<Enlace>> },
}

impl Camino {
    pub fn texto(&self) -> String {
        match self {
            Camino::Ipp(u) | Camino::Lpd(u) | Camino::Tubo(u) => u.texto(),
            Camino::Usb { http, .. } if !http.is_empty() => format!("IPP sobre USB ({} canales)", http.len()),
            Camino::Usb { .. } => String::from("USB"),
        }
    }
}

#[derive(Clone)]
pub struct Impresora {
    pub nombre: String,
    pub modelo: String,
    pub camino: Camino,
    /// Lo que identifica al equipo, para no tenerlo dos veces.
    pub aparato: String,
    pub origen: Origen,
    pub huella: Option<[u8; 32]>,
    /// El lenguaje fijado por el usuario.
    pub lenguaje: Option<Lenguaje>,
    /// Los que el equipo dice hablar.
    pub lenguajes: Vec<Lenguaje>,
    pub defecto: Opciones,
}

#[derive(Clone)]
pub enum Lector {
    Escl(Uri),
    Wsd(Uri),
    Sane(Uri),
    EsclUsb(Vec<Arc<Enlace>>),
}

#[derive(Clone)]
pub struct Escaner {
    pub nombre: String,
    pub modelo: String,
    pub lector: Lector,
    pub aparato: String,
    pub origen: Origen,
    pub huella: Option<[u8; 32]>,
}

#[derive(Default)]
pub struct Equipos {
    pub impresoras: Vec<Impresora>,
    pub escaneres: Vec<Escaner>,
    /// La que el usuario eligió.
    pub predeterminada: Option<String>,
}

pub fn opciones_de_siempre() -> Opciones {
    Opciones { color: true, copias: 1, ..Opciones::default() }
}

/// Los lenguajes del `COMMAND SET` de la identificación IEEE 1284. Cada fabricante
/// los escribe a su manera: el usuario puede fijar otro.
fn de_identificacion(juegos: &[String]) -> Vec<Lenguaje> {
    let mut v = Vec::new();
    for j in juegos {
        let j = j.to_ascii_uppercase().replace([' ', '-', '_', '/'], "");
        let l = if j.contains("PWG") {
            Lenguaje::Pwg
        } else if j.contains("URF") {
            Lenguaje::Urf
        } else if j.contains("PDF") {
            Lenguaje::Pdf
        } else if j.contains("POSTSCRIPT3") || j.ends_with("PS3") || j.contains("BRSCRIPT3") {
            Lenguaje::Ps3
        } else if j.starts_with("POSTSCRIPT") || j == "PS" {
            Lenguaje::Ps2
        } else if j.contains("PCLXL") || j.starts_with("PCL6") {
            Lenguaje::PclXl
        } else if j.starts_with("PCL5C") {
            Lenguaje::Pcl5c
        } else if j.starts_with("PCL") {
            Lenguaje::Pcl5e
        } else if j.starts_with("ESCPOS") {
            Lenguaje::EscPos
        } else if j.starts_with("ESCP") {
            Lenguaje::EscP
        } else if j.contains("ZPL") {
            Lenguaje::Zpl
        } else if j.starts_with("EPL") {
            Lenguaje::Epl
        } else {
            continue;
        };
        if !v.contains(&l) {
            v.push(l);
        }
    }
    ordenar(v)
}

/// Los de la lista `pdl` de DNS-SD.
fn de_pdl(pdl: &str) -> Vec<Lenguaje> {
    let tipos: Vec<&str> = pdl.split(',').map(str::trim).collect();
    let v = [Lenguaje::Pwg, Lenguaje::Urf, Lenguaje::Pdf, Lenguaje::Ps2, Lenguaje::PclXl, Lenguaje::Pcl5e]
        .into_iter()
        .filter(|l| l.mime().is_some_and(|m| tipos.iter().any(|t| t.eq_ignore_ascii_case(m))))
        .collect();
    ordenar(v)
}

/// En el orden en que conviene usarlos.
fn ordenar(mut v: Vec<Lenguaje>) -> Vec<Lenguaje> {
    v.sort_by_key(|l| Lenguaje::TODOS.iter().position(|t| t == l));
    v
}

/// Un nombre para escribirlo en las órdenes: sin espacios ni signos.
pub fn nombre_corto(texto: &str) -> String {
    let mut s = String::new();
    for c in texto.chars() {
        if c.is_alphanumeric() {
            s.extend(c.to_lowercase());
        } else if !s.is_empty() && !s.ends_with('-') {
            s.push('-');
        }
        if s.len() >= 32 {
            break;
        }
    }
    s.trim_end_matches('-').to_string()
}

impl Equipos {
    fn libre(&self, base: &str) -> String {
        let usado = |n: &str| self.impresoras.iter().any(|i| i.nombre == n) || self.escaneres.iter().any(|e| e.nombre == n);
        let base = if base.is_empty() || base == "-" { "equipo" } else { base };
        if !usado(base) {
            return base.to_string();
        }
        (2u32..).map(|k| format!("{}-{}", base, k)).find(|n| !usado(n)).unwrap_or_default()
    }

    /// Un canal que entregó un módulo. Devuelve la impresora a la que fue y, si
    /// sus canales son HTTP, los de su aparato (para ver si además escanea).
    pub fn agregar_usb(&mut self, enlace: Arc<Enlace>) -> Result<(String, Option<Vec<Arc<Enlace>>>), String> {
        let info = enlace.informacion.clone();
        let http = info.clase == ClaseCanal::Http;
        let i = match self.impresoras.iter().position(|i| i.aparato == info.aparato) {
            Some(i) => i,
            None => {
                if self.impresoras.len() >= MAX_EQUIPOS {
                    return Err(format!("ya hay {} impresoras", MAX_EQUIPOS));
                }
                let numero = (1u32..).find(|k| !self.impresoras.iter().any(|i| i.nombre == format!("usb{}", k))).unwrap_or(0);
                self.impresoras.push(Impresora {
                    nombre: format!("usb{}", numero),
                    modelo: format!("{} {}", info.fabricante, info.modelo).trim().to_string(),
                    camino: Camino::Usb { crudo: None, http: Vec::new() },
                    aparato: info.aparato.clone(),
                    origen: Origen::Usb,
                    huella: None,
                    lenguaje: None,
                    lenguajes: de_identificacion(&info.lenguajes),
                    defecto: opciones_de_siempre(),
                });
                self.impresoras.len() - 1
            }
        };
        let impresora = &mut self.impresoras[i];
        let Camino::Usb { crudo, http: canales } = &mut impresora.camino else {
            return Err(format!("«{}» ya existe y no es de USB", impresora.nombre));
        };
        if http {
            canales.push(enlace);
        } else {
            *crudo = Some(enlace);
        }
        let canales = http.then(|| canales.clone());
        Ok((impresora.nombre.clone(), canales))
    }

    /// El aparato de `gestion` se fue: se quita su canal y, si era el último, sus
    /// equipos.
    pub fn quitar_usb(&mut self, gestion: u32) {
        self.impresoras.retain_mut(|i| {
            let Camino::Usb { crudo, http } = &mut i.camino else { return true };
            if crudo.as_ref().is_some_and(|c| c.gestion == gestion) {
                *crudo = None;
            }
            http.retain(|c| c.gestion != gestion);
            crudo.is_some() || !http.is_empty()
        });
        self.escaneres.retain_mut(|e| {
            let Lector::EsclUsb(canales) = &mut e.lector else { return true };
            canales.retain(|c| c.gestion != gestion);
            !canales.is_empty()
        });
    }

    pub fn poner_escaner_usb(&mut self, aparato: &str, modelo: &str, canales: Vec<Arc<Enlace>>) {
        let vivos: Vec<Arc<Enlace>> = canales.into_iter().filter(|c| c.puesto()).collect();
        if vivos.is_empty() {
            return;
        }
        if let Some(e) = self.escaneres.iter_mut().find(|e| e.aparato == aparato) {
            e.lector = Lector::EsclUsb(vivos);
            return;
        }
        if self.escaneres.len() >= MAX_EQUIPOS {
            return;
        }
        let numero = (1u32..).find(|k| !self.escaneres.iter().any(|e| e.nombre == format!("escaner-usb{}", k))).unwrap_or(0);
        self.escaneres.push(Escaner {
            nombre: format!("escaner-usb{}", numero),
            modelo: modelo.to_string(),
            lector: Lector::EsclUsb(vivos),
            aparato: aparato.to_string(),
            origen: Origen::Usb,
            huella: None,
        });
    }

    /// Lo que dio una búsqueda: reemplaza lo hallado antes. Lo agregado a mano y
    /// lo ajustado se conserva.
    pub fn poner_hallados(&mut self, mut hallados: Vec<Hallado>) {
        // De cada equipo, primero el mejor camino.
        hallados.sort_by_key(|h| h.servicio);
        let antes: Vec<Impresora> = self.impresoras.iter().filter(|i| i.origen == Origen::Red).cloned().collect();
        let fijadas: Vec<Escaner> = self.escaneres.iter().filter(|e| e.origen == Origen::Red).cloned().collect();
        self.impresoras.retain(|i| i.origen != Origen::Red);
        self.escaneres.retain(|e| e.origen != Origen::Red);
        for h in hallados {
            let modelo = if h.modelo.is_empty() { h.nombre.clone() } else { h.modelo.clone() };
            if h.servicio.escanea() {
                if self.escaneres.len() >= MAX_EQUIPOS || self.escaneres.iter().any(|e| e.aparato == h.equipo) {
                    continue;
                }
                let previo = fijadas.iter().find(|e| e.aparato == h.equipo);
                let nombre = previo.map(|e| e.nombre.clone()).unwrap_or_else(|| self.libre(&format!("escaner-{}", nombre_corto(&h.nombre))));
                let lector = if h.servicio == Servicio::Wsd { Lector::Wsd(h.uri) } else { Lector::Escl(h.uri) };
                self.escaneres.push(Escaner { nombre, modelo, lector, aparato: h.equipo, origen: Origen::Red, huella: previo.and_then(|e| e.huella) });
            } else {
                if self.impresoras.len() >= MAX_EQUIPOS || self.impresoras.iter().any(|i| i.aparato == h.equipo) {
                    continue;
                }
                let previo = antes.iter().find(|i| i.aparato == h.equipo);
                let nombre = previo.map(|i| i.nombre.clone()).unwrap_or_else(|| self.libre(&nombre_corto(&h.nombre)));
                let camino = match h.servicio {
                    Servicio::Tubo => Camino::Tubo(h.uri),
                    Servicio::Lpd => Camino::Lpd(h.uri),
                    _ => Camino::Ipp(h.uri),
                };
                self.impresoras.push(Impresora {
                    nombre,
                    modelo,
                    camino,
                    aparato: h.equipo,
                    origen: Origen::Red,
                    huella: previo.and_then(|i| i.huella),
                    lenguaje: previo.and_then(|i| i.lenguaje),
                    lenguajes: de_pdl(&h.formatos),
                    defecto: previo.map_or_else(opciones_de_siempre, |i| i.defecto),
                });
            }
        }
    }

    /// Agrega un equipo por su dirección; según su forma es impresora o escáner.
    pub fn agregar(&mut self, direccion: &str, nombre: Option<&str>, escaner: bool) -> Result<String, String> {
        let uri = Uri::leer(direccion)?;
        let base = nombre.map(nombre_corto).unwrap_or_else(|| nombre_corto(&uri.equipo));
        if self.impresoras.len() >= MAX_EQUIPOS || self.escaneres.len() >= MAX_EQUIPOS {
            return Err(format!("ya hay {} equipos", MAX_EQUIPOS));
        }
        let nombre = self.libre(&base);
        let lector = match uri.esquema {
            Esquema::Sane => Some(Lector::Sane(uri.clone())),
            Esquema::Http | Esquema::Https if escaner => {
                // Sin ruta, la de eSCL; una ruta de WSD nombra su servicio.
                let mut u = uri.clone();
                if u.ruta == "/" {
                    u.ruta = String::from("/eSCL");
                }
                Some(if u.ruta.to_ascii_lowercase().contains("wsd") { Lector::Wsd(u) } else { Lector::Escl(u) })
            }
            _ => None,
        };
        let aparato = format!("mano:{}", uri.texto());
        if let Some(lector) = lector {
            self.escaneres.push(Escaner { nombre: nombre.clone(), modelo: String::new(), lector, aparato, origen: Origen::Mano, huella: None });
            return Ok(nombre);
        }
        let camino = match uri.esquema {
            Esquema::Ipp | Esquema::Ipps => Camino::Ipp(uri),
            Esquema::Http | Esquema::Https => Camino::Ipp(uri),
            Esquema::Lpd => Camino::Lpd(uri),
            Esquema::Tubo => Camino::Tubo(uri),
            Esquema::Sane => return Err(String::from("una dirección sane:// es de un escáner")),
        };
        self.impresoras.push(Impresora {
            nombre: nombre.clone(),
            modelo: String::new(),
            camino,
            aparato,
            origen: Origen::Mano,
            huella: None,
            lenguaje: None,
            lenguajes: Vec::new(),
            defecto: opciones_de_siempre(),
        });
        Ok(nombre)
    }

    /// Quita uno que no sea de USB.
    pub fn quitar(&mut self, nombre: &str) -> Result<(), String> {
        let origen = self
            .impresoras
            .iter()
            .find(|i| i.nombre == nombre)
            .map(|i| i.origen)
            .or_else(|| self.escaneres.iter().find(|e| e.nombre == nombre).map(|e| e.origen));
        match origen {
            None => Err(format!("no hay ningún equipo «{}»", nombre)),
            Some(Origen::Usb) => Err(format!("«{}» está enchufado por USB: se quita desenchufándolo", nombre)),
            Some(_) => {
                self.impresoras.retain(|i| i.nombre != nombre);
                self.escaneres.retain(|e| e.nombre != nombre);
                Ok(())
            }
        }
    }

    /// La predeterminada: la elegida y, si no hay elegida, la primera de USB o la
    /// única.
    pub fn predeterminada(&self) -> Option<&str> {
        let existe = |n: &str| self.impresoras.iter().any(|i| i.nombre == n);
        if let Some(n) = self.predeterminada.as_deref().filter(|n| existe(n)) {
            return Some(n);
        }
        self.impresoras
            .iter()
            .find(|i| i.origen == Origen::Usb)
            .or_else(|| if self.impresoras.len() == 1 { self.impresoras.first() } else { None })
            .map(|i| i.nombre.as_str())
    }

    /// La que se llame así; `-` es la predeterminada.
    pub fn impresora(&self, nombre: &str) -> Result<&Impresora, String> {
        let nombre = if nombre == "-" {
            self.predeterminada()
                .ok_or_else(|| String::from("no hay impresora predeterminada: elíjala con «predeterminada <nombre>»"))?
        } else {
            nombre
        };
        self.impresoras.iter().find(|i| i.nombre == nombre).ok_or_else(|| format!("no hay ninguna impresora «{}»", nombre))
    }

    pub fn escaner(&self, nombre: &str) -> Result<&Escaner, String> {
        let nombre = match nombre {
            "-" => self.escaneres.first().map(|e| e.nombre.as_str()).ok_or_else(|| String::from("no hay ningún escáner"))?,
            n => n,
        };
        self.escaneres.iter().find(|e| e.nombre == nombre).ok_or_else(|| format!("no hay ningún escáner «{}»", nombre))
    }
}

/// La puerta a una impresora o un escáner HTTP de la red.
pub fn puerta_de_red(red: Option<Arc<Red>>, uri: &Uri, huella: Option<[u8; 32]>) -> Puerta {
    let destino = uri.clone();
    Puerta {
        abrir: Box::new(move || flujo::abrir(red.as_deref(), &destino, huella)),
        equipo: uri.autoridad(),
        ruta: uri.ruta.clone(),
        uri: uri.texto(),
        cerrar: true,
    }
}

/// La puerta a los canales HTTP de un aparato USB: `/ipp/print` o `/eSCL`.
pub fn puerta_de_usb(canales: &[Arc<Enlace>], ruta: &str) -> Puerta {
    let canales = canales.to_vec();
    Puerta {
        abrir: Box::new(move || UsbFlujo::tomar(&canales).map(|f| Box::new(f) as Box<dyn Flujo>)),
        equipo: String::from("localhost"),
        ruta: ruta.to_string(),
        uri: format!("ipp://localhost{}", ruta),
        cerrar: false,
    }
}
