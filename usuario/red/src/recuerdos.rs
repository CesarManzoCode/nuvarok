//! Lo que un controlador pide conservar de su aparato entre arranques (el
//! emparejamiento con un teléfono): un archivo por aparato que solo lee el
//! sistema, reemplazado entero. Las claves quedan protegidas por el cifrado del
//! disco cuando el disco está cifrado. Su contenido no se muestra ni se anota.
//!
//! El disco lo toca un hilo propio: `archivos` puede estar esperando a `red`
//! (una carpeta de red) y la red nunca espera por él. El servicio le manda
//! pedidos por un canal y recibe lo que hizo como un aviso más de su puerto.
//! Un mensaje es `[qué][largo del nombre][nombre][resto]`.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use archivos_cliente::Cliente as Archivos;
use biblioteca as nv;
use comun::archivos::ErrorArchivos;
use nv::canal::ManijaRecibida;
use nv::interfaz::{PLAZO_INFINITO, modo_espera, senales};
use nv::{Canal, Error, eprintln, hilo};

use crate::servicio::{Fallo, Medio, Resultado, Salida, Servicio, canal_recibido};

const CARPETA: &str = "/sistema/red-emparejados";
/// Lo más que ocupa lo de un aparato.
const MAXIMO: usize = 4096;

/// La clave del puerto por la que contesta el hilo.
pub(crate) const BASE_RECUERDOS: u64 = 11 << 16;

const FALLO: u8 = 0;
/// Se contesta con lo guardado, o sin resto si no hay.
const LEER: u8 = 1;
const GUARDAR: u8 = 2;
const BORRAR: u8 = 3;
/// El resto dice quién lo pidió; se contesta con si salió bien delante.
const OLVIDAR: u8 = 4;

fn armar(que: u8, nombre: &str, resto: &[u8]) -> Vec<u8> {
    let mut m = Vec::with_capacity(2 + nombre.len() + resto.len());
    m.push(que);
    m.push(nombre.len().min(usize::from(u8::MAX)) as u8);
    m.extend_from_slice(nombre.as_bytes());
    m.extend_from_slice(resto);
    m
}

fn partir(m: &[u8]) -> Option<(u8, &str, &[u8])> {
    let (&que, m) = m.split_first()?;
    let (&largo, m) = m.split_first()?;
    let (nombre, resto) = m.split_at_checked(usize::from(largo))?;
    Some((que, core::str::from_utf8(nombre).ok()?, resto))
}

/// El nombre del aparato viene de él: solo sirve como nombre de archivo si no
/// puede salirse de la carpeta.
fn ruta(nombre: &str) -> Option<String> {
    let valido = (1..=64).contains(&nombre.len()) && nombre.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-');
    valido.then(|| format!("{CARPETA}/{nombre}"))
}

// --- El hilo ------------------------------------------------------------------------------------

fn olvidar_todo(archivos: &Archivos) -> Result<(), String> {
    let entradas = match archivos.directorio(CARPETA) {
        Ok(e) => e,
        Err(e) if e.archivos() == Some(ErrorArchivos::NoExiste) => return Ok(()),
        Err(e) => return Err(format!("no se pudo mirar {CARPETA}: {e}")),
    };
    let mut resultado = Ok(());
    for e in entradas {
        let nombre = e.nombre_texto();
        if nombre == "." || nombre == ".." {
            continue;
        }
        if let Err(f) = archivos.borrar(&format!("{CARPETA}/{nombre}")) {
            resultado = Err(format!("no se pudo olvidar un aparato emparejado: {f}"));
        }
    }
    resultado
}

fn hilo_de_recuerdos(archivos: Archivos, canal: Canal) -> i64 {
    // Con el canal lleno o cerrado el servicio ya no lo espera.
    let contestar = |que: u8, nombre: &str, resto: &[u8]| {
        let _ = canal.escribir(&armar(que, nombre, resto));
    };
    let fallo = |t: String| contestar(FALLO, "", t.as_bytes());
    if let Err(e) = archivos.crear_directorio(CARPETA, 0o700)
        && e.archivos() != Some(ErrorArchivos::YaExiste)
    {
        fallo(format!("sin dónde recordar los emparejamientos: crear {CARPETA}: {e}"));
    }
    loop {
        let m = match canal.esperar_mensaje(PLAZO_INFINITO) {
            Ok(m) => m,
            Err(Error::Interrumpido) => continue,
            Err(_) => return 0,
        };
        let Some((que, nombre, resto)) = partir(&m.datos) else { continue };
        if que == OLVIDAR {
            let hecho = olvidar_todo(&archivos);
            let mut r = Vec::from([u8::from(hecho.is_ok())]);
            r.extend_from_slice(resto);
            if let Err(t) = hecho {
                fallo(t);
            }
            contestar(OLVIDAR, "", &r);
            continue;
        }
        let Some(ruta) = ruta(nombre) else { continue };
        let hecho = match que {
            LEER => {
                let leido = archivos.leer_todo(&ruta);
                match &leido {
                    Ok(d) if d.len() <= MAXIMO => contestar(LEER, nombre, d),
                    Err(e) if e.archivos() != Some(ErrorArchivos::NoExiste) => {
                        fallo(format!("no se pudo leer lo recordado del aparato: {e}"));
                        contestar(LEER, nombre, &[]);
                    }
                    _ => contestar(LEER, nombre, &[]),
                }
                continue;
            }
            GUARDAR => {
                let nueva = format!("{ruta}.nuevo");
                archivos.escribir_archivo(&nueva, resto, 0o600).and_then(|()| archivos.renombrar(&nueva, &ruta))
            }
            BORRAR => match archivos.borrar(&ruta) {
                Err(e) if e.archivos() != Some(ErrorArchivos::NoExiste) => Err(e),
                _ => Ok(()),
            },
            _ => continue,
        };
        if let Err(e) = hecho {
            fallo(format!("no se pudo actualizar lo recordado del aparato: {e}"));
        }
    }
}

// --- El servicio --------------------------------------------------------------------------------

impl Servicio {
    /// La conexión con `archivos` para lo que se recuerda. Solo la da quien
    /// arrancó el servicio o quien él conectó: quien la diera recibiría los
    /// secretos.
    pub(crate) fn op_almacen(&mut self, clave: u64, manijas: Vec<ManijaRecibida>) -> Resultado {
        if !self.es_principal(clave) {
            return Err(Fallo::Sistema(Error::SinDerechos));
        }
        let archivos = Archivos::nuevo(canal_recibido(manijas)?);
        let (nuestro, suyo) = Canal::crear()?;
        hilo::lanzar("red-recuerdos", move || hilo_de_recuerdos(archivos, suyo))?;
        if self.almacen.take().is_some() {
            let _ = self.puerto.cancelar_espera(BASE_RECUERDOS);
        }
        self.puerto.observar(&nuestro, BASE_RECUERDOS, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)?;
        self.almacen = Some(nuestro);
        for idx in 0..self.interfaces.len() {
            self.dar_recuerdo(idx);
            self.guardar_recuerdo(idx);
        }
        Ok(Some(Salida::default()))
    }

    fn al_hilo(&mut self, mensaje: &[u8]) -> bool {
        let Some(c) = &self.almacen else { return false };
        let Err(e) = c.escribir(mensaje) else { return true };
        let t = format!("no se pudo pedir al hilo de lo recordado: {} ({:?})", e.nombre(), e);
        eprintln!("red: {}", t);
        self.anotar(t);
        false
    }

    /// Pide lo que se guardó del aparato de esa interfaz; llega después.
    pub(crate) fn dar_recuerdo(&mut self, idx: usize) {
        let Some(Medio::Integrada(r)) = self.interfaces.get(idx).map(|i| &i.medio) else { return };
        let Some(nombre) = r.recuerdo().filter(|n| ruta(n).is_some()) else { return };
        self.al_hilo(&armar(LEER, &nombre, &[]));
    }

    /// Manda a escribir o borrar lo que el controlador tenga pendiente. Sin
    /// almacén queda pendiente en él.
    pub(crate) fn guardar_recuerdo(&mut self, idx: usize) {
        if self.almacen.is_none() {
            return;
        }
        let Some(Medio::Integrada(r)) = self.interfaces.get_mut(idx).map(|i| &mut i.medio) else { return };
        let Some(nombre) = r.recuerdo().filter(|n| ruta(n).is_some()) else { return };
        let mensaje = match r.por_recordar() {
            None => return,
            Some(Some(datos)) => armar(GUARDAR, &nombre, &datos),
            Some(None) => armar(BORRAR, &nombre, &[]),
        };
        self.al_hilo(&mensaje);
    }

    /// Lo que contestó el hilo.
    pub(crate) fn atender_recuerdos(&mut self) {
        loop {
            let Some(c) = &self.almacen else { return };
            let m = match c.leer() {
                Ok(m) => m,
                Err(Error::DebeEsperar) => return,
                Err(e) => {
                    let _ = self.puerto.cancelar_espera(BASE_RECUERDOS);
                    self.almacen = None;
                    let t = format!("terminó el hilo de lo recordado: {} ({:?})", e.nombre(), e);
                    eprintln!("red: {}", t);
                    return self.anotar(t);
                }
            };
            let Some((que, nombre, resto)) = partir(&m.datos) else { continue };
            match que {
                LEER => {
                    for i in &mut self.interfaces {
                        if let Medio::Integrada(r) = &mut i.medio
                            && r.recuerdo().as_deref() == Some(nombre)
                        {
                            r.recordar(Some(resto).filter(|d| !d.is_empty()));
                        }
                    }
                }
                OLVIDAR => self.olvidado(resto),
                FALLO => {
                    let t = String::from_utf8_lossy(resto).into_owned();
                    eprintln!("red: {}", t);
                    self.anotar(t);
                }
                _ => {}
            }
        }
    }

    /// Contesta a quien pidió olvidar: `[bien][conexión u64][petición u32]`.
    fn olvidado(&mut self, resto: &[u8]) {
        let Some((&bien, resto)) = resto.split_first() else { return };
        let Some((clave, resto)) = resto.split_first_chunk::<8>() else { return };
        let Some(id) = resto.first_chunk::<4>() else { return };
        let (clave, id) = (u64::from_le_bytes(*clave), u32::from_le_bytes(*id));
        if bien != 0 {
            self.responder(clave, id, Salida::default());
        } else {
            self.responder_fallo(clave, id, Fallo::Sistema(Error::NoSoportado));
        }
    }

    /// Olvida lo de todos los aparatos. Lo piden quien arrancó el servicio o una
    /// conexión dada con el super sudo. Con almacén se contesta cuando el hilo
    /// termina.
    pub(crate) fn op_olvidar_emparejados(&mut self, clave: u64, id: u32) -> Resultado {
        if !self.es_principal(clave) && self.marca_de(clave) == 0 {
            return Err(Fallo::Sistema(Error::SinDerechos));
        }
        // Primero los controladores: así ninguno vuelve a mandar a guardar.
        for i in &mut self.interfaces {
            if let Medio::Integrada(r) = &mut i.medio {
                r.olvidar();
            }
        }
        if self.almacen.is_none() {
            return Ok(Some(Salida::default()));
        }
        let mut quien = Vec::from(clave.to_le_bytes());
        quien.extend_from_slice(&id.to_le_bytes());
        if !self.al_hilo(&armar(OLVIDAR, "", &quien)) {
            return Err(Fallo::Sistema(Error::SinRecursos));
        }
        Ok(None)
    }
}
