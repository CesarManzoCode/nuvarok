//! Lo que un aparato manda o pide mientras se le deja: empujar objetos (OPP) y
//! compartir una carpeta (FTP). Nada sale de la carpeta que eligió la persona:
//! los nombres no llevan rutas y los enlaces simbólicos no se siguen.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use archivos_cliente::Cliente as Archivos;
use comun::archivos::{ErrorArchivos, TipoNodo};

use super::obex::{self, Armador, Paquete, cabecera, codigo};
use super::xml;

pub const CANAL_ENVIO: u8 = 9;
pub const CANAL_ARCHIVOS: u8 = 10;

const FTP: [u8; 16] = [0xf9, 0xec, 0x7b, 0xc4, 0x95, 0x3c, 0x11, 0xd2, 0x98, 0x4e, 0x52, 0x54, 0x00, 0xdc, 0x9e, 0x09];
/// Sin nada del otro durante este tiempo, una transferencia a medias se deja.
pub const PLAZO: i64 = 60_000_000_000;

struct Abierto {
    manija: u32,
    ruta: String,
    posicion: u64,
    total: u64,
}

enum Salida {
    Memoria(Vec<u8>, usize),
    Fichero(Abierto),
}

pub struct Sesion {
    pub ftp: bool,
    armador: Armador,
    conectado: bool,
    maximo: usize,
    /// La carpeta actual, desde la compartida.
    ruta: Vec<String>,
    /// Cabeceras de un GET que llega en varios paquetes.
    nombre: String,
    tipo: Vec<u8>,
    entrada: Option<Abierto>,
    salida: Option<Salida>,
}

impl Sesion {
    pub fn nueva(ftp: bool) -> Sesion {
        Sesion {
            ftp,
            armador: Armador::default(),
            conectado: false,
            maximo: obex::MINIMO,
            ruta: Vec::new(),
            nombre: String::new(),
            tipo: Vec::new(),
            entrada: None,
            salida: None,
        }
    }
}

/// Vive en el hilo de su disco: la conexión con `archivos` la trae cada tarea.
pub struct Recepcion {
    pub carpeta: String,
    pub sesiones: BTreeMap<u8, Sesion>,
    /// Las últimas cosas que pasaron, para quien sigue la recepción.
    hechos: Vec<String>,
}

fn solo(c: u8) -> Vec<u8> {
    Paquete::nuevo(c).cerrar()
}

impl Recepcion {
    pub fn nueva(carpeta: String) -> Recepcion {
        Recepcion { carpeta, sesiones: BTreeMap::new(), hechos: Vec::new() }
    }

    pub fn comprobar(&self, archivos: &Archivos) -> Result<(), String> {
        let carpeta = &self.carpeta;
        let a = archivos.atributos(carpeta).map_err(|e| format!("{carpeta}: {e}"))?;
        if a.tipo != TipoNodo::Directorio {
            return Err(format!("{carpeta} no es una carpeta"));
        }
        Ok(())
    }

    /// Alguna sesión tiene algo a medias.
    pub fn a_medias(&self, dlci: u8) -> bool {
        self.sesiones.get(&dlci).is_some_and(|s| s.entrada.is_some() || s.salida.is_some())
    }

    fn contar(&mut self, texto: String) {
        if self.hechos.len() >= 8 {
            self.hechos.remove(0);
        }
        self.hechos.push(texto);
    }

    pub fn texto(&self) -> String {
        if self.hechos.is_empty() { String::from("esperando a que mande algo…") } else { self.hechos.join("\n") }
    }

    /// Deja una sesión: lo que estaba a medias de llegar se borra.
    pub fn cerrar_sesion(&mut self, archivos: &Archivos, dlci: u8) {
        let Some(mut s) = self.sesiones.remove(&dlci) else { return };
        self.soltar(archivos, &mut s);
    }

    pub fn cerrar_todo(&mut self, archivos: &Archivos) {
        let dlcis: Vec<u8> = self.sesiones.keys().copied().collect();
        for d in dlcis {
            self.cerrar_sesion(archivos, d);
        }
    }

    fn soltar(&mut self, archivos: &Archivos, s: &mut Sesion) {
        if let Some(a) = s.entrada.take() {
            let _ = archivos.cerrar(a.manija);
            let _ = archivos.borrar(&a.ruta);
            self.contar(format!("quedó a medias y se borró: {}", a.ruta));
        }
        if let Some(Salida::Fichero(a)) = s.salida.take() {
            let _ = archivos.cerrar(a.manija);
        }
        s.nombre.clear();
        s.tipo.clear();
    }

    /// Lo que llega por una sesión: las respuestas que hay que mandar.
    pub fn datos(&mut self, archivos: &Archivos, dlci: u8, datos: &[u8]) -> Result<Vec<Vec<u8>>, &'static str> {
        let Some(mut s) = self.sesiones.remove(&dlci) else { return Ok(Vec::new()) };
        s.armador.agregar(datos);
        let mut respuestas = Vec::new();
        let resultado = loop {
            match s.armador.siguiente() {
                Ok(Some((c, cuerpo))) => respuestas.push(self.paquete(archivos, &mut s, c, &cuerpo)),
                Ok(None) => break Ok(()),
                Err(t) => break Err(t),
            }
        };
        if let Err(t) = resultado {
            self.soltar(archivos, &mut s);
            self.sesiones.insert(dlci, s);
            return Err(t);
        }
        self.sesiones.insert(dlci, s);
        Ok(respuestas)
    }

    fn paquete(&mut self, archivos: &Archivos, s: &mut Sesion, c: u8, cuerpo: &[u8]) -> Vec<u8> {
        let fin = c & codigo::FINAL != 0;
        match c {
            codigo::CONECTAR => self.conectar(archivos, s, cuerpo),
            codigo::DESCONECTAR => {
                self.soltar(archivos, s);
                s.conectado = false;
                solo(codigo::BIEN)
            }
            codigo::ABORTAR => {
                self.soltar(archivos, s);
                solo(codigo::BIEN)
            }
            // FTP exige la conexión; empujar un objeto, no.
            _ if s.ftp && !s.conectado => solo(codigo::PROHIBIDO),
            codigo::RUTA if s.ftp => self.cambiar_ruta(archivos, s, cuerpo),
            _ if c & !codigo::FINAL == codigo::PONER => match self.poner(archivos, s, cuerpo, fin) {
                Ok(c) => solo(c),
                Err((c, t)) => {
                    self.soltar(archivos, s);
                    self.contar(t);
                    solo(c)
                }
            },
            _ if c & !codigo::FINAL == codigo::TRAER => {
                // Al empujar no se ofrece nada que traer.
                if !s.ftp {
                    return solo(codigo::NO_ENCONTRADO);
                }
                match self.traer(archivos, s, cuerpo, fin) {
                    Ok(r) => r,
                    Err((c, t)) => {
                        self.soltar(archivos, s);
                        self.contar(t);
                        solo(c)
                    }
                }
            }
            _ => solo(codigo::SIN_HACER),
        }
    }

    fn conectar(&mut self, archivos: &Archivos, s: &mut Sesion, cuerpo: &[u8]) -> Vec<u8> {
        let Some((fijos, cabeceras)) = cuerpo.split_first_chunk::<4>() else { return solo(codigo::MAL_PEDIDO) };
        if s.ftp && obex::buscar(cabeceras, cabecera::DESTINO) != Some(&FTP[..]) {
            return solo(codigo::PROHIBIDO);
        }
        self.soltar(archivos, s);
        s.maximo = usize::from(u16::from_be_bytes([fijos[2], fijos[3]])).clamp(obex::MINIMO, obex::MAXIMO);
        s.conectado = true;
        s.ruta.clear();
        let [a, b] = (obex::MAXIMO as u16).to_be_bytes();
        let p = Paquete::nuevo(codigo::BIEN).fijos(&[0x10, 0, a, b]);
        match s.ftp {
            true => p.numero(cabecera::CONEXION, 1).bytes(cabecera::QUIEN, &FTP).cerrar(),
            false => p.cerrar(),
        }
    }

    /// La ruta local de la carpeta actual, o de algo dentro de ella.
    fn local(&self, ruta: &[String], nombre: Option<&str>) -> String {
        let mut r = String::from(self.carpeta.trim_end_matches('/'));
        for p in ruta.iter().map(String::as_str).chain(nombre) {
            r.push('/');
            r.push_str(p);
        }
        r
    }

    /// El tipo de lo que hay en una ruta, sin seguir enlaces.
    fn tipo(&self, archivos: &Archivos, ruta: &str) -> Result<Option<(TipoNodo, u64)>, String> {
        match archivos.atributos_sin_seguir(ruta) {
            Ok(a) => Ok(Some((a.tipo, a.tamano))),
            Err(e) if e.archivos() == Some(ErrorArchivos::NoExiste) => Ok(None),
            Err(e) => Err(format!("{ruta}: {e}")),
        }
    }

    fn cambiar_ruta(&mut self, archivos: &Archivos, s: &mut Sesion, cuerpo: &[u8]) -> Vec<u8> {
        let Some((&[banderas, _], cabeceras)) = cuerpo.split_first_chunk::<2>() else { return solo(codigo::MAL_PEDIDO) };
        let nombre = obex::buscar(cabeceras, cabecera::NOMBRE).map(obex::texto);
        // Bit 0: subir un nivel antes; bit 1: no crear.
        let subir = banderas & 1 != 0;
        if subir && s.ruta.pop().is_none() {
            return solo(codigo::NO_ENCONTRADO);
        }
        let nombre = match nombre {
            Some(n) if !n.is_empty() => n,
            // Sin nombre y sin subir: a la raíz.
            _ => {
                if !subir {
                    s.ruta.clear();
                }
                return solo(codigo::BIEN);
            }
        };
        let Some(nombre) = obex::nombre_seguro(&nombre) else { return solo(codigo::PROHIBIDO) };
        let destino = self.local(&s.ruta, Some(nombre));
        let c = match self.tipo(archivos, &destino) {
            Ok(Some((TipoNodo::Directorio, _))) => codigo::BIEN,
            Ok(None) if banderas & 2 == 0 => match archivos.crear_directorio(&destino, 0o700) {
                Ok(()) => codigo::BIEN,
                Err(e) => {
                    self.contar(format!("{destino}: {e}"));
                    codigo::FALLO_PROPIO
                }
            },
            Ok(None) => codigo::NO_ENCONTRADO,
            Ok(Some(_)) => codigo::PROHIBIDO,
            Err(t) => {
                self.contar(t);
                codigo::FALLO_PROPIO
            }
        };
        if c == codigo::BIEN {
            s.ruta.push(String::from(nombre));
        }
        solo(c)
    }

    /// Crea el archivo de algo que llega. Con OPP nunca se pisa lo que hay: se
    /// le pone un número; con FTP se reemplaza, como pide quien sube.
    fn crear(&mut self, archivos: &Archivos, s: &Sesion, nombre: &str, total: u64) -> Result<Abierto, (u8, String)> {
        let (base, extension) = match nombre.rfind('.') {
            Some(i) if i > 0 => nombre.split_at(i),
            _ => (nombre, ""),
        };
        for n in 1..1000u32 {
            let propio = if n == 1 { String::from(nombre) } else { format!("{base} ({n}){extension}") };
            let ruta = self.local(&s.ruta, Some(&propio));
            let creado = if s.ftp {
                match self.tipo(archivos, &ruta) {
                    Ok(None | Some((TipoNodo::Archivo, _))) => archivos.crear(&ruta, 0o600),
                    Ok(Some(_)) => return Err((codigo::PROHIBIDO, format!("{ruta}: ahí no se escribe"))),
                    Err(t) => return Err((codigo::FALLO_PROPIO, t)),
                }
            } else {
                archivos.crear_nuevo(&ruta, 0o600)
            };
            match creado {
                Ok(a) => {
                    let abierto = Abierto { manija: a.numero(), ruta, posicion: 0, total };
                    core::mem::forget(a);
                    return Ok(abierto);
                }
                Err(e) if !s.ftp && e.archivos() == Some(ErrorArchivos::YaExiste) => {}
                Err(e) => return Err((codigo::FALLO_PROPIO, format!("{ruta}: {e}"))),
            }
        }
        Err((codigo::FALLO_PROPIO, format!("{nombre}: ya hay demasiados con ese nombre")))
    }

    fn poner(&mut self, archivos: &Archivos, s: &mut Sesion, cuerpo: &[u8], fin: bool) -> Result<u8, (u8, String)> {
        let trozos = || obex::cabeceras(cuerpo).filter(|(i, _)| *i == cabecera::CUERPO || *i == cabecera::FIN_DE_CUERPO);
        if s.entrada.is_none() {
            let nombre = obex::buscar(cuerpo, cabecera::NOMBRE).map(obex::texto);
            let nombre = nombre.ok_or_else(|| (codigo::MAL_PEDIDO, String::from("mandó algo sin nombre")))?;
            // Algunos mandan la ruta entera: cuenta la última parte.
            let corto = nombre.rsplit('/').next().unwrap_or("");
            let corto = match obex::nombre_seguro(corto) {
                Some(n) => n,
                None if !s.ftp => "recibido",
                None => return Err((codigo::PROHIBIDO, format!("«{nombre}» no es un nombre válido"))),
            };
            // Un PUT entero sin cuerpo es borrar.
            if fin && trozos().next().is_none() {
                if !s.ftp {
                    return Err((codigo::PROHIBIDO, String::from("quiso borrar algo al empujar")));
                }
                let ruta = self.local(&s.ruta, Some(corto));
                let hecho = match self.tipo(archivos, &ruta) {
                    Ok(Some((TipoNodo::Directorio, _))) => archivos.quitar_directorio(&ruta),
                    Ok(Some(_)) => archivos.borrar(&ruta),
                    Ok(None) => return Err((codigo::NO_ENCONTRADO, format!("{ruta}: no existe"))),
                    Err(t) => return Err((codigo::FALLO_PROPIO, t)),
                };
                hecho.map_err(|e| (codigo::PROHIBIDO, format!("{ruta}: {e}")))?;
                self.contar(format!("borró {ruta}"));
                return Ok(codigo::BIEN);
            }
            let total = obex::buscar(cuerpo, cabecera::LARGO).and_then(|v| <[u8; 4]>::try_from(v).ok());
            s.entrada = Some(self.crear(archivos, s, corto, total.map_or(0, |v| u32::from_be_bytes(v).into()))?);
        }
        let Some(a) = &mut s.entrada else { return Ok(codigo::FALLO_PROPIO) };
        for (_, datos) in trozos() {
            let manija = archivos.prestar(a.manija);
            let n = manija.escribir_en(a.posicion, datos).map_err(|e| (codigo::FALLO_PROPIO, format!("{}: {e}", a.ruta)))?;
            if n != datos.len() {
                return Err((codigo::FALLO_PROPIO, format!("{}: no se escribió entero (¿disco lleno?)", a.ruta)));
            }
            a.posicion = a.posicion.saturating_add(n as u64);
        }
        if !fin {
            let texto = match a.total {
                0 => format!("recibiendo {}: {} bytes", a.ruta, a.posicion),
                t => format!("recibiendo {}: {} % de {t} bytes", a.ruta, a.posicion.saturating_mul(10) / t * 10),
            };
            if self.hechos.last() != Some(&texto) {
                // El avance se reescribe en su línea.
                if self.hechos.last().is_some_and(|h| h.starts_with("recibiendo ")) {
                    self.hechos.pop();
                }
                self.contar(texto);
            }
            return Ok(codigo::CONTINUA);
        }
        if let Some(a) = s.entrada.take() {
            archivos.cerrar(a.manija).map_err(|e| (codigo::FALLO_PROPIO, format!("{}: {e}", a.ruta)))?;
            if self.hechos.last().is_some_and(|h| h.starts_with("recibiendo ")) {
                self.hechos.pop();
            }
            self.contar(format!("llegó {} ({} bytes)", a.ruta, a.posicion));
        }
        Ok(codigo::BIEN)
    }

    fn listado(&mut self, archivos: &Archivos, ruta: &[String]) -> Result<Vec<u8>, String> {
        let carpeta = self.local(ruta, None);
        let entradas = archivos.directorio(&carpeta).map_err(|e| format!("{carpeta}: {e}"))?;
        let mut t = String::from(
            "<?xml version=\"1.0\"?>\n<!DOCTYPE folder-listing SYSTEM \"obex-folder-listing.dtd\">\n<folder-listing version=\"1.0\">\n",
        );
        if !ruta.is_empty() {
            t.push_str("<parent-folder/>\n");
        }
        for e in entradas {
            let Ok(nombre) = core::str::from_utf8(&e.nombre) else { continue };
            if obex::nombre_seguro(nombre).is_none() {
                continue;
            }
            match e.tipo {
                TipoNodo::Directorio => t.push_str(&format!("<folder name=\"{}\"/>\n", xml::escapar(nombre))),
                TipoNodo::Archivo => {
                    let tamano = self.tipo(archivos, &format!("{carpeta}/{nombre}"))?.map_or(0, |(_, n)| n);
                    t.push_str(&format!("<file name=\"{}\" size=\"{tamano}\"/>\n", xml::escapar(nombre)));
                }
                _ => {}
            }
        }
        t.push_str("</folder-listing>\n");
        Ok(t.into_bytes())
    }

    fn preparar(&mut self, archivos: &Archivos, s: &Sesion) -> Result<Salida, (u8, String)> {
        let nombre = match s.nombre.as_str() {
            "" => None,
            n => Some(obex::nombre_seguro(n).ok_or_else(|| (codigo::PROHIBIDO, format!("«{n}» no es un nombre válido")))?),
        };
        if s.tipo.strip_suffix(&[0]).unwrap_or(&s.tipo) == b"x-obex/folder-listing" {
            let mut ruta = s.ruta.clone();
            if let Some(n) = nombre {
                let destino = self.local(&ruta, Some(n));
                if !matches!(self.tipo(archivos, &destino), Ok(Some((TipoNodo::Directorio, _)))) {
                    return Err((codigo::NO_ENCONTRADO, format!("{destino}: no es una carpeta")));
                }
                ruta.push(n.to_string());
            }
            return Ok(Salida::Memoria(self.listado(archivos, &ruta).map_err(|t| (codigo::FALLO_PROPIO, t))?, 0));
        }
        let nombre = nombre.ok_or_else(|| (codigo::MAL_PEDIDO, String::from("pidió un archivo sin nombre")))?;
        let ruta = self.local(&s.ruta, Some(nombre));
        let total = match self.tipo(archivos, &ruta) {
            Ok(Some((TipoNodo::Archivo, n))) => n,
            Ok(_) => return Err((codigo::NO_ENCONTRADO, format!("{ruta}: no es un archivo"))),
            Err(t) => return Err((codigo::FALLO_PROPIO, t)),
        };
        let a = archivos.abrir_lectura(&ruta).map_err(|e| (codigo::PROHIBIDO, format!("{ruta}: {e}")))?;
        let abierto = Abierto { manija: a.numero(), ruta: ruta.clone(), posicion: 0, total };
        core::mem::forget(a);
        Ok(Salida::Fichero(abierto))
    }

    fn traer(&mut self, archivos: &Archivos, s: &mut Sesion, cuerpo: &[u8], fin: bool) -> Result<Vec<u8>, (u8, String)> {
        if let Some(n) = obex::buscar(cuerpo, cabecera::NOMBRE) {
            s.nombre = obex::texto(n);
        }
        if let Some(t) = obex::buscar(cuerpo, cabecera::TIPO) {
            s.tipo = t.to_vec();
        }
        if !fin {
            return Ok(solo(codigo::CONTINUA));
        }
        let primero = s.salida.is_none();
        if primero {
            s.salida = Some(self.preparar(archivos, s)?);
        }
        // Tras la cabecera del paquete y la del cuerpo.
        let cabe = s.maximo.saturating_sub(16).max(1);
        let (datos, ultimo, largo) = match s.salida.as_mut() {
            Some(Salida::Memoria(todo, i)) => {
                let fin = i.saturating_add(cabe).min(todo.len());
                let trozo = todo.get(*i..fin).map_or_else(Vec::new, <[u8]>::to_vec);
                *i = fin;
                (trozo, fin >= todo.len(), None)
            }
            Some(Salida::Fichero(a)) => {
                let mut datos = Vec::new();
                datos.resize(usize::try_from(a.total.saturating_sub(a.posicion)).map_or(cabe, |r| r.min(cabe)), 0);
                let manija = archivos.prestar(a.manija);
                let n = manija.leer_en(a.posicion, &mut datos).map_err(|e| (codigo::FALLO_PROPIO, format!("{}: {e}", a.ruta)))?;
                datos.truncate(n);
                a.posicion = a.posicion.saturating_add(n as u64);
                (datos, n == 0 || a.posicion >= a.total, u32::try_from(a.total).ok())
            }
            None => return Ok(solo(codigo::FALLO_PROPIO)),
        };
        let mut p = Paquete::nuevo(if ultimo { codigo::BIEN } else { codigo::CONTINUA });
        if let Some(n) = largo
            && primero
        {
            p = p.numero(cabecera::LARGO, n);
        }
        let respuesta = p.bytes(if ultimo { cabecera::FIN_DE_CUERPO } else { cabecera::CUERPO }, &datos).cerrar();
        if ultimo {
            if let Some(Salida::Fichero(a)) = s.salida.take() {
                let _ = archivos.cerrar(a.manija);
                self.contar(format!("se llevó {}", a.ruta));
            }
            s.salida = None;
            s.nombre.clear();
            s.tipo.clear();
        }
        Ok(respuesta)
    }
}
