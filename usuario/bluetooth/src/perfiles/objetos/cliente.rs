//! Un trabajo de OBEX hacia un aparato: mandar (OPP), explorar y mover
//! archivos (FTP), bajar la agenda (PBAP) y los mensajes (MAP). Las peticiones
//! van de una en una, cada una tras la respuesta de la anterior.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use archivos::Cliente as Archivos;
use bluetooth_pila::datos::Direccion;

use super::obex::{self, Armador, Paquete, cabecera, codigo};
use super::xml;
use crate::perfil::Contexto;

/// El teléfono suele preguntar a su dueño antes de aceptar.
const PLAZO: i64 = 60_000_000_000;
/// Lo que se guarda de un listado como mucho.
const MAX_LISTADO: usize = 256 * 1024;

const FTP: [u8; 16] = [0xf9, 0xec, 0x7b, 0xc4, 0x95, 0x3c, 0x11, 0xd2, 0x98, 0x4e, 0x52, 0x54, 0x00, 0xdc, 0x9e, 0x09];
const PBAP: [u8; 16] = [0x79, 0x61, 0x35, 0xf0, 0xf0, 0xc5, 0x11, 0xd8, 0x09, 0x66, 0x08, 0x00, 0x20, 0x0c, 0x9a, 0x66];
const MAS: [u8; 16] = [0xbb, 0x58, 0x2b, 0x40, 0x42, 0x0c, 0x11, 0xdb, 0xb0, 0xde, 0x08, 0x00, 0x20, 0x0c, 0x9a, 0x66];
/// Parámetros de aplicación: `[etiqueta][largo][valor]`. Agenda: vCard 3.0 y
/// sin tope de entradas. Mensaje: sin adjuntos y en UTF-8.
const PARAMETROS_AGENDA: &[u8] = &[0x07, 1, 1, 0x04, 2, 0xff, 0xff];
const PARAMETROS_MENSAJE: &[u8] = &[0x0a, 1, 0, 0x14, 1, 1];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Servicio {
    Envio,
    Archivos,
    Agenda,
    Mensajes,
}

impl Servicio {
    pub fn nombre(self) -> &'static str {
        match self {
            Servicio::Envio => "recibir objetos (OPP)",
            Servicio::Archivos => "compartir archivos (FTP)",
            Servicio::Agenda => "dar su agenda (PBAP)",
            Servicio::Mensajes => "dar sus mensajes (MAP)",
        }
    }
}

#[derive(Clone, Copy)]
pub enum Listado {
    Carpeta,
    Mensajes,
}

enum Destino {
    /// Ruta local y si se puede pisar lo que haya.
    Archivo(String, bool),
    Memoria(Listado),
}

enum Op {
    Conectar(Option<[u8; 16]>),
    Raiz,
    Entrar { nombre: String, crear: bool },
    Poner { local: String, nombre: String },
    Quitar(String),
    Traer { tipo: &'static str, nombre: String, parametros: &'static [u8], destino: Destino },
    Desconectar,
}

/// El archivo local que se lee o se escribe.
struct Abierto {
    manija: u32,
    ruta: String,
    posicion: u64,
    total: u64,
}

pub struct Trabajo {
    pub servicio: Servicio,
    /// Canal de RFCOMM del otro, y si ya se pidió abrirlo.
    pub canal: u8,
    pub pedido: bool,
    pub dlci: Option<u8>,
    armador: Armador,
    ops: VecDeque<Op>,
    actual: Option<Op>,
    archivos: Archivos,
    conexion: Option<[u8; 4]>,
    maximo: usize,
    pub texto: String,
    pub terminado: bool,
    plazo: i64,
    fichero: Option<Abierto>,
    memoria: Vec<u8>,
    resultado: Vec<String>,
    decimo: u64,
}

/// La última parte de una ruta.
fn base(ruta: &str) -> &str {
    ruta.rsplit('/').next().unwrap_or(ruta)
}

fn partes(ruta: &str) -> impl Iterator<Item = &str> {
    ruta.split('/').filter(|p| !p.is_empty() && *p != ".")
}

fn unir(carpeta: &str, nombre: &str) -> String {
    format!("{}/{nombre}", carpeta.trim_end_matches('/'))
}

/// SETPATH: los dos bytes fijos van antes de las cabeceras.
fn ruta(conexion: Option<[u8; 4]>, banderas: u8, nombre: &str) -> Vec<u8> {
    let mut p = Paquete::nuevo(codigo::RUTA).fijos(&[banderas, 0]);
    if let Some(c) = conexion {
        p = p.numero(cabecera::CONEXION, u32::from_be_bytes(c));
    }
    p.nombre(nombre).cerrar()
}

/// Qué hay que hacer.
pub enum Tarea<'a> {
    Enviar(&'a [String]),
    Listar(&'a str),
    Bajar(&'a str, &'a str),
    Subir(&'a str, &'a str),
    Borrar(&'a str),
    Carpeta(&'a str),
    Agenda(&'a str, &'a str),
    Mensajes(&'a str),
    Mensaje(&'a str, &'a str),
}

impl Tarea<'_> {
    pub fn servicio(&self) -> Servicio {
        match self {
            Tarea::Enviar(_) => Servicio::Envio,
            Tarea::Listar(_) | Tarea::Bajar(..) | Tarea::Subir(..) | Tarea::Borrar(_) | Tarea::Carpeta(_) => Servicio::Archivos,
            Tarea::Agenda(..) => Servicio::Agenda,
            Tarea::Mensajes(_) | Tarea::Mensaje(..) => Servicio::Mensajes,
        }
    }

    fn ops(&self) -> Result<VecDeque<Op>, String> {
        let mut v = VecDeque::new();
        let seguro = |n: &str| obex::nombre_seguro(n).map(String::from).ok_or_else(|| format!("«{n}» no es un nombre válido"));
        // Desde la raíz hasta la carpeta de `ruta` (sin su último nombre).
        let hasta = |v: &mut VecDeque<Op>, ruta: &str| -> Result<String, String> {
            let mut lista: Vec<&str> = partes(ruta).collect();
            let ultimo = lista.pop().ok_or_else(|| String::from("falta la ruta en el aparato"))?;
            v.push_back(Op::Raiz);
            for p in lista {
                v.push_back(Op::Entrar { nombre: seguro(p)?, crear: false });
            }
            seguro(ultimo)
        };
        let entrar = |v: &mut VecDeque<Op>, ruta: &str| -> Result<(), String> {
            for p in partes(ruta) {
                v.push_back(Op::Entrar { nombre: seguro(p)?, crear: false });
            }
            Ok(())
        };
        match *self {
            Tarea::Enviar(rutas) => {
                if rutas.is_empty() {
                    return Err(String::from("no hay archivos que enviar"));
                }
                v.push_back(Op::Conectar(None));
                for r in rutas {
                    v.push_back(Op::Poner { local: r.clone(), nombre: seguro(base(r))? });
                }
            }
            Tarea::Listar(carpeta) => {
                v.push_back(Op::Conectar(Some(FTP)));
                v.push_back(Op::Raiz);
                entrar(&mut v, carpeta)?;
                let destino = Destino::Memoria(Listado::Carpeta);
                v.push_back(Op::Traer { tipo: "x-obex/folder-listing", nombre: String::new(), parametros: &[], destino });
            }
            Tarea::Bajar(remoto, carpeta) => {
                v.push_back(Op::Conectar(Some(FTP)));
                let nombre = hasta(&mut v, remoto)?;
                let destino = Destino::Archivo(unir(carpeta, &nombre), false);
                v.push_back(Op::Traer { tipo: "", nombre, parametros: &[], destino });
            }
            Tarea::Subir(local, carpeta) => {
                v.push_back(Op::Conectar(Some(FTP)));
                v.push_back(Op::Raiz);
                entrar(&mut v, carpeta)?;
                v.push_back(Op::Poner { local: String::from(local), nombre: seguro(base(local))? });
            }
            Tarea::Borrar(remoto) => {
                v.push_back(Op::Conectar(Some(FTP)));
                let nombre = hasta(&mut v, remoto)?;
                v.push_back(Op::Quitar(nombre));
            }
            Tarea::Carpeta(nueva) => {
                v.push_back(Op::Conectar(Some(FTP)));
                let nombre = hasta(&mut v, nueva)?;
                v.push_back(Op::Entrar { nombre, crear: true });
            }
            Tarea::Agenda(remoto, local) => {
                v.push_back(Op::Conectar(Some(PBAP)));
                let destino = Destino::Archivo(String::from(local), true);
                v.push_back(Op::Traer { tipo: "x-bt/phonebook", nombre: String::from(remoto), parametros: PARAMETROS_AGENDA, destino });
            }
            Tarea::Mensajes(carpeta) => {
                v.push_back(Op::Conectar(Some(MAS)));
                v.push_back(Op::Raiz);
                entrar(&mut v, "telecom/msg")?;
                entrar(&mut v, carpeta)?;
                let destino = Destino::Memoria(Listado::Mensajes);
                v.push_back(Op::Traer { tipo: "x-bt/MAP-msg-listing", nombre: String::new(), parametros: &[], destino });
            }
            Tarea::Mensaje(id, local) => {
                v.push_back(Op::Conectar(Some(MAS)));
                v.push_back(Op::Raiz);
                entrar(&mut v, "telecom/msg")?;
                let destino = Destino::Archivo(String::from(local), true);
                v.push_back(Op::Traer { tipo: "x-bt/message", nombre: seguro(id)?, parametros: PARAMETROS_MENSAJE, destino });
            }
        }
        v.push_back(Op::Desconectar);
        Ok(v)
    }
}

impl Trabajo {
    pub fn nuevo(tarea: &Tarea, archivos: Archivos, ahora: i64) -> Result<Trabajo, String> {
        Ok(Trabajo {
            servicio: tarea.servicio(),
            canal: 0,
            pedido: false,
            dlci: None,
            armador: Armador::default(),
            ops: tarea.ops()?,
            actual: None,
            archivos,
            conexion: None,
            maximo: obex::MINIMO,
            texto: String::from("conectando…"),
            terminado: false,
            plazo: ahora.saturating_add(PLAZO),
            fichero: None,
            memoria: Vec::new(),
            resultado: Vec::new(),
            decimo: 0,
        })
    }

    pub fn plazo(&self) -> Option<i64> {
        (!self.terminado).then_some(self.plazo)
    }

    /// Cierra lo local y el canal. Con `fallo`, se borra lo que quedó a medias.
    fn acabar(&mut self, ctx: &mut Contexto, d: Direccion, fallo: Option<String>) {
        if self.terminado {
            return;
        }
        self.terminado = true;
        if let Some(f) = self.fichero.take() {
            let _ = self.archivos.cerrar(f.manija);
            // Lo que se estaba bajando no sirve a medias.
            if fallo.is_some() && matches!(self.actual, Some(Op::Traer { .. })) {
                let _ = self.archivos.borrar(&f.ruta);
            }
        }
        if let Some(t) = fallo {
            self.resultado.push(format!("falló: {t}"));
        }
        if self.resultado.is_empty() {
            self.resultado.push(String::from("hecho"));
        }
        self.texto = self.resultado.join("\n");
        if let Some(dlci) = self.dlci {
            ctx.pila.rfcomm_cerrar(d, dlci, ctx.ahora);
        }
    }

    pub fn fallar(&mut self, ctx: &mut Contexto, d: Direccion, texto: &str) {
        self.acabar(ctx, d, Some(String::from(texto)));
    }

    fn enviar(&mut self, ctx: &mut Contexto, d: Direccion, paquete: Vec<u8>) {
        self.plazo = ctx.ahora.saturating_add(PLAZO);
        let Some(dlci) = self.dlci else { return };
        if let Err(t) = ctx.pila.rfcomm_enviar(d, dlci, &paquete, ctx.ahora) {
            self.fallar(ctx, d, t);
        }
    }

    /// Un paquete con el identificador de conexión delante, si lo hay.
    fn paquete(&self, codigo: u8) -> Paquete {
        let p = Paquete::nuevo(codigo);
        match self.conexion {
            Some(c) => p.numero(cabecera::CONEXION, u32::from_be_bytes(c)),
            None => p,
        }
    }

    /// Empieza la siguiente operación.
    fn siguiente(&mut self, ctx: &mut Contexto, d: Direccion) {
        self.actual = self.ops.pop_front();
        self.decimo = 0;
        self.memoria.clear();
        let Some(op) = &self.actual else {
            self.acabar(ctx, d, None);
            return;
        };
        let paquete = match op {
            Op::Conectar(destino) => {
                let [a, b] = (obex::MAXIMO as u16).to_be_bytes();
                let p = Paquete::nuevo(codigo::CONECTAR).fijos(&[0x10, 0, a, b]);
                match destino {
                    Some(u) => p.bytes(cabecera::DESTINO, u),
                    None => p,
                }
                .cerrar()
            }
            // Bit 1: no crear la carpeta.
            Op::Raiz => ruta(self.conexion, 2, ""),
            Op::Entrar { nombre, crear } => ruta(self.conexion, if *crear { 0 } else { 2 }, nombre),
            Op::Quitar(nombre) => self.paquete(codigo::PONER | codigo::FINAL).nombre(nombre).cerrar(),
            Op::Traer { tipo, nombre, parametros, destino } => {
                let mut p = self.paquete(codigo::TRAER | codigo::FINAL);
                // En MAP el nombre del listado va aunque sea vacío.
                if !nombre.is_empty() || matches!(destino, Destino::Memoria(Listado::Mensajes)) {
                    p = p.nombre(nombre);
                }
                if !tipo.is_empty() {
                    p = p.tipo(tipo);
                }
                if !parametros.is_empty() {
                    p = p.bytes(cabecera::PARAMETROS, parametros);
                }
                p.cerrar()
            }
            Op::Desconectar => self.paquete(codigo::DESCONECTAR).cerrar(),
            Op::Poner { local, .. } => {
                let local = local.clone();
                match self.abrir_local(&local) {
                    Ok(()) => self.trozo(ctx, d, true),
                    Err(t) => self.fallar(ctx, d, &t),
                }
                return;
            }
        };
        self.enviar(ctx, d, paquete);
    }

    fn abrir_local(&mut self, ruta: &str) -> Result<(), String> {
        let a = self.archivos.abrir_lectura(ruta).map_err(|e| format!("{ruta}: {e}"))?;
        let abierto = Abierto { manija: a.numero(), ruta: String::from(ruta), posicion: 0, total: a.atributos.tamano };
        core::mem::forget(a);
        self.fichero = Some(abierto);
        Ok(())
    }

    /// Manda el siguiente trozo del archivo.
    fn trozo(&mut self, ctx: &mut Contexto, d: Direccion, primero: bool) {
        let (Some(f), Some(Op::Poner { nombre, .. })) = (&self.fichero, &self.actual) else { return };
        let (manija, posicion, total) = (f.manija, f.posicion, f.total);
        let mut p = self.paquete(codigo::PONER);
        if primero {
            p = p.nombre(nombre).numero(cabecera::LARGO, u32::try_from(total).unwrap_or(u32::MAX));
        }
        let cabe = self.maximo.saturating_sub(p.len() + 3).max(1);
        let mut datos = Vec::new();
        datos.resize(usize::try_from(total.saturating_sub(posicion)).map_or(cabe, |r| r.min(cabe)), 0);
        let leidos = match self.archivos.prestar(manija).leer_en(posicion, &mut datos) {
            Ok(n) => n,
            Err(e) => {
                let t = e.to_string();
                return self.fallar(ctx, d, &t);
            }
        };
        datos.truncate(leidos);
        // Se acabó (o el archivo encogió).
        let ultimo = leidos == 0 || posicion.saturating_add(leidos as u64) >= total;
        let nombre = nombre.clone();
        let cuerpo = if ultimo { cabecera::FIN_DE_CUERPO } else { cabecera::CUERPO };
        let mut bytes = p.bytes(cuerpo, &datos).cerrar();
        if ultimo {
            bytes[0] |= codigo::FINAL;
        }
        if let Some(f) = &mut self.fichero {
            f.posicion = posicion.saturating_add(leidos as u64);
        }
        self.progreso("enviando", &nombre, posicion, total);
        self.enviar(ctx, d, bytes);
    }

    fn progreso(&mut self, que: &str, nombre: &str, hecho: u64, total: u64) {
        let decimo = if total > 0 { hecho.saturating_mul(10) / total } else { 0 };
        if decimo != self.decimo || hecho == 0 {
            self.decimo = decimo;
            self.texto = if total > 0 {
                format!("{que} {nombre}: {} % de {total} bytes", decimo * 10)
            } else {
                format!("{que} {nombre}: {hecho} bytes")
            };
        }
    }

    /// El canal RFCOMM quedó abierto.
    pub fn abierto(&mut self, ctx: &mut Contexto, d: Direccion, dlci: u8) {
        self.dlci = Some(dlci);
        self.siguiente(ctx, d);
    }

    pub fn datos(&mut self, ctx: &mut Contexto, d: Direccion, datos: &[u8]) {
        self.armador.agregar(datos);
        while !self.terminado {
            match self.armador.siguiente() {
                Ok(Some((c, cuerpo))) => self.respuesta(ctx, d, c, &cuerpo),
                Ok(None) => break,
                Err(t) => self.fallar(ctx, d, t),
            }
        }
    }

    fn respuesta(&mut self, ctx: &mut Contexto, d: Direccion, c: u8, cuerpo: &[u8]) {
        self.plazo = ctx.ahora.saturating_add(PLAZO);
        let fallo = |que: &str| {
            let motivo = match c {
                0xc1 => "pide autenticación",
                codigo::PROHIBIDO => "no lo permite",
                codigo::NO_ENCONTRADO => "no existe",
                codigo::SIN_HACER => "no lo sabe hacer",
                _ => "contestó un error",
            };
            format!("{que}: el aparato {motivo} (OBEX {c:#04x})")
        };
        match &self.actual {
            Some(Op::Conectar(_)) => {
                let (true, Some((fijos, cabeceras))) = (c == codigo::BIEN, cuerpo.split_first_chunk::<4>()) else {
                    let t = fallo("conectar");
                    return self.fallar(ctx, d, &t);
                };
                self.maximo = usize::from(u16::from_be_bytes([fijos[2], fijos[3]])).clamp(obex::MINIMO, obex::MAXIMO);
                self.conexion = obex::buscar(cabeceras, cabecera::CONEXION).and_then(|v| v.try_into().ok());
                self.siguiente(ctx, d);
            }
            Some(Op::Poner { nombre, .. }) => {
                let enviado = self.fichero.as_ref().is_some_and(|f| f.posicion >= f.total);
                match c {
                    codigo::CONTINUA if !enviado => self.trozo(ctx, d, false),
                    codigo::BIEN => {
                        self.resultado.push(format!("enviado {nombre}"));
                        if let Some(f) = self.fichero.take() {
                            let _ = self.archivos.cerrar(f.manija);
                        }
                        self.siguiente(ctx, d);
                    }
                    _ => {
                        let t = fallo(nombre);
                        self.fallar(ctx, d, &t);
                    }
                }
            }
            Some(Op::Traer { .. }) => {
                if c != codigo::BIEN && c != codigo::CONTINUA {
                    let t = fallo("traer");
                    return self.fallar(ctx, d, &t);
                }
                if let Err(t) = self.recibido(cuerpo) {
                    return self.fallar(ctx, d, &t);
                }
                if c == codigo::CONTINUA {
                    let p = self.paquete(codigo::TRAER | codigo::FINAL).cerrar();
                    self.enviar(ctx, d, p);
                } else {
                    if let Err(t) = self.completo() {
                        return self.fallar(ctx, d, &t);
                    }
                    self.siguiente(ctx, d);
                }
            }
            Some(Op::Desconectar) => self.siguiente(ctx, d),
            Some(_) => {
                if c != codigo::BIEN {
                    let t = fallo("la carpeta o el archivo del aparato");
                    return self.fallar(ctx, d, &t);
                }
                self.siguiente(ctx, d);
            }
            None => {}
        }
    }

    /// Los datos de una respuesta de GET.
    fn recibido(&mut self, cuerpo: &[u8]) -> Result<(), String> {
        let total = obex::buscar(cuerpo, cabecera::LARGO).and_then(|v| <[u8; 4]>::try_from(v).ok()).map(u32::from_be_bytes);
        if let Some(t) = total
            && let Some(f) = &mut self.fichero
        {
            f.total = t.into();
        }
        let trozos = obex::cabeceras(cuerpo).filter(|(i, _)| *i == cabecera::CUERPO || *i == cabecera::FIN_DE_CUERPO);
        for (_, datos) in trozos {
            match &self.actual {
                Some(Op::Traer { destino: Destino::Memoria(_), .. }) => {
                    if self.memoria.len().saturating_add(datos.len()) > MAX_LISTADO {
                        return Err(String::from("el listado es demasiado largo"));
                    }
                    self.memoria.extend_from_slice(datos);
                }
                Some(Op::Traer { destino: Destino::Archivo(ruta, pisar), .. }) => {
                    if self.fichero.is_none() {
                        let a = if *pisar { self.archivos.crear(ruta, 0o600) } else { self.archivos.crear_nuevo(ruta, 0o600) };
                        let a = a.map_err(|e| format!("{ruta}: {e}"))?;
                        let abierto = Abierto { manija: a.numero(), ruta: ruta.clone(), posicion: 0, total: total.map_or(0, u64::from) };
                        core::mem::forget(a);
                        self.fichero = Some(abierto);
                    }
                    let Some(f) = &mut self.fichero else { continue };
                    let n = self.archivos.prestar(f.manija).escribir_en(f.posicion, datos).map_err(|e| format!("{}: {e}", f.ruta))?;
                    if n != datos.len() {
                        return Err(format!("{}: no se escribió entero (¿disco lleno?)", f.ruta));
                    }
                    f.posicion = f.posicion.saturating_add(n as u64);
                    let (ruta, hecho, total) = (f.ruta.clone(), f.posicion, f.total);
                    self.progreso("recibiendo", base(&ruta), hecho, total);
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Terminó un GET.
    fn completo(&mut self) -> Result<(), String> {
        match &self.actual {
            Some(Op::Traer { destino: Destino::Memoria(que), .. }) => {
                let texto = String::from_utf8_lossy(&self.memoria);
                let antes = self.resultado.len();
                match que {
                    Listado::Carpeta => {
                        for a in xml::elementos(&texto, "folder") {
                            self.resultado.push(format!("{}/", xml::atributo(&a, "name")));
                        }
                        for a in xml::elementos(&texto, "file") {
                            self.resultado.push(format!("{}  ({} bytes)", xml::atributo(&a, "name"), xml::atributo(&a, "size")));
                        }
                    }
                    Listado::Mensajes => {
                        for a in xml::elementos(&texto, "msg") {
                            let quien = match xml::atributo(&a, "sender_name") {
                                "" => xml::atributo(&a, "sender_addressing"),
                                n => n,
                            };
                            self.resultado.push(format!(
                                "{}  {}  {quien}: {}",
                                xml::atributo(&a, "handle"),
                                xml::atributo(&a, "datetime"),
                                xml::atributo(&a, "subject")
                            ));
                        }
                    }
                }
                if self.resultado.len() == antes {
                    self.resultado.push(String::from("(vacío)"));
                }
            }
            Some(Op::Traer { destino: Destino::Archivo(ruta, _), .. }) => {
                let Some(f) = self.fichero.take() else { return Err(format!("{ruta}: el aparato no mandó nada")) };
                let _ = self.archivos.cerrar(f.manija);
                self.resultado.push(format!("guardado {} ({} bytes)", f.ruta, f.posicion));
            }
            _ => {}
        }
        Ok(())
    }

    pub fn tic(&mut self, ctx: &mut Contexto, d: Direccion) {
        if !self.terminado && ctx.ahora >= self.plazo {
            self.fallar(ctx, d, "el aparato no contestó a tiempo");
        }
    }
}
