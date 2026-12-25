//! Servicio `catalogo`: qué controlador le toca a cada aparato, y los módulos y
//! el firmware con que se arranca.
//!
//! Lo lanza `inicio` antes que a los manejadores de aparatos, con su canal
//! (`papel::CANAL`, `catalogo`) y el archivo `ARRANQUE.PAQ` (`papel::PROGRAMA`),
//! que trae el índice de todo y los módulos con que se llega al medio de
//! arranque. Lo demás está en `CONTROLADORES.PAQ`, en la partición de la que se
//! arrancó, y ahí lo lee cuando `inicio` le da las conexiones con `disco` y con
//! `usb`. Lo que le piden antes queda esperando.
//!
//! # Hilos
//! - El principal atiende las conexiones y contesta en el acto lo que sabe: a
//!   qué módulo le toca un aparato nunca espera a nadie.
//! - `arranque` descomprime lo que viene en `ARRANQUE.PAQ`.
//! - `medio` (`medio.rs`) busca el otro paquete y lee de él. Va aparte porque
//!   puede esperar a un disco cuyo controlador salga de `arranque`.
//!
//! El protocolo está en `controlador::catalogo`. Declaración:
//! `docs/declaraciones/catalogo.md`.

#![no_std]
#![no_main]

extern crate alloc;

mod medio;

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use biblioteca as nv;
use controlador::catalogo::{
    ARCHIVO, Fuente, MAX_CANDIDATOS, NOMBRE_CANAL, armar, escribir_candidatos, opcion, operacion, partir,
};
use controlador::indice::{ARRANQUE, CONTROLADORES, Cabecera, Formato, Indice, Lugar};
use controlador::{HUELLA, Identidad, texto_huella};
use nv::canal::{ManijaRecibida, Peticion};
use nv::interfaz::{PLAZO_INFINITO, TipoObjeto, derechos, modo_espera, papel, senales};
use nv::sinc::{Condvar, Mutex};
use nv::{Canal, Error, Inicio, Memoria, Puerto, eprintln};
use paquetes::Leer;

nv::programa!(principal);

const PILA: usize = 1 << 20;
/// Lo más que puede medir un módulo o un firmware descomprimido.
const MAX_CONTENIDO: usize = 512 << 20;
/// Lo que puede hacer con un contenido quien lo recibe: nadie lo cambia.
const DERECHOS: u32 = derechos::LEER | derechos::MAPEAR | derechos::DUPLICAR | derechos::TRANSFERIR | derechos::LEER_PROPIEDADES;

/// Un fallo con lo que se le contesta al cliente.
pub struct Fallo {
    pub error: Error,
    pub texto: String,
}

pub fn fallo(error: Error, texto: impl Into<String>) -> Fallo {
    Fallo { error, texto: texto.into() }
}

/// Un contenido que alguien espera.
pub struct Encargo {
    canal: Arc<Canal>,
    id: u32,
    pub operacion: u32,
    pub nombre: String,
}

impl Encargo {
    /// Contesta. Si el cliente ya no está, no hay a quién.
    pub fn responder(self, r: Result<Vec<u8>, Fallo>) {
        let r = r.and_then(|bytes| {
            let memoria = a_memoria(&bytes).map_err(|e| fallo(e, format!("poner «{}» ({} bytes) en una memoria: {} ({:?})", self.nombre, bytes.len(), e.nombre(), e)))?;
            Ok((memoria, bytes.len() as u64))
        });
        match r {
            Ok((memoria, largo)) => {
                let _ = self.canal.responder_con_manijas(self.id, &armar(0, 0, &largo.to_le_bytes()), alloc::vec![memoria.en_manija()]);
            }
            Err(f) => responder_fallo(&self.canal, self.id, &f),
        }
    }
}

fn responder_fallo(canal: &Canal, id: u32, f: &Fallo) {
    let _ = canal.responder(id, &armar(-(f.error as i32) as u32, 0, f.texto.as_bytes()));
}

fn a_memoria(bytes: &[u8]) -> Result<Memoria, Error> {
    let memoria = Memoria::crear(bytes.len().max(1) as u64)?;
    memoria.escribir(0, bytes)?;
    Ok(Memoria::desde_manija(memoria.duplicar(DERECHOS)?))
}

/// El contenido de un `Lugar`, a partir de sus bytes guardados.
pub fn descomprimir(nombre: &str, lugar: &Lugar, guardado: Vec<u8>) -> Result<Vec<u8>, Fallo> {
    if lugar.formato == Formato::Crudo {
        return Ok(guardado);
    }
    let mal = |e: paquetes::Error| fallo(Error::FormatoInvalido, format!("descomprimir «{}» ({:?}, {} bytes): {}", nombre, lugar.formato, lugar.largo, e));
    let mut lector = paquetes::comprimido::abrir(guardado.as_slice()).map_err(mal)?;
    let mut bytes = Vec::new();
    let previsto = usize::try_from(lugar.largo_original).unwrap_or(0).min(MAX_CONTENIDO);
    let _ = bytes.try_reserve_exact(previsto);
    let mut trozo = alloc::vec![0u8; 256 << 10];
    loop {
        let n = lector.leer(&mut trozo).map_err(mal)?;
        if n == 0 {
            break;
        }
        if bytes.len() + n > MAX_CONTENIDO || bytes.try_reserve(n).is_err() {
            return Err(fallo(Error::SinMemoria, format!("«{}» no cabe: ya van {} bytes descomprimidos", nombre, bytes.len())));
        }
        bytes.extend_from_slice(&trozo[..n]);
    }
    if lugar.largo_original != 0 && bytes.len() as u64 != lugar.largo_original {
        return Err(fallo(
            Error::FormatoInvalido,
            format!("«{}» descomprimido mide {} bytes y el índice dice {}", nombre, bytes.len(), lugar.largo_original),
        ));
    }
    Ok(bytes)
}

/// Lee la cabecera de un paquete y comprueba que es de esta construcción.
pub fn cabecera_de(bytes: &[u8]) -> Result<Cabecera, String> {
    let c = Cabecera::leer(bytes)?;
    if c.huella != HUELLA {
        return Err(format!("es de otra construcción (huella {}; la de este sistema es {})", texto_huella(&c.huella), texto_huella(&HUELLA)));
    }
    Ok(c)
}

/// Una cola de trabajo con su hilo.
pub struct Cola<T> {
    lista: Mutex<VecDeque<T>>,
    hay: Condvar,
}

impl<T> Cola<T> {
    fn nueva() -> Cola<T> {
        Cola { lista: Mutex::new(VecDeque::new()), hay: Condvar::new() }
    }

    pub fn poner(&self, t: T) {
        self.lista.tomar().push_back(t);
        self.hay.avisar_uno();
    }

    /// El siguiente; `None` si vence el plazo.
    pub fn tomar_hasta(&self, plazo: nv::interfaz::Instante) -> Option<T> {
        let mut lista = self.lista.tomar();
        loop {
            if let Some(t) = lista.pop_front() {
                return Some(t);
            }
            let (guarda, vencido) = self.hay.esperar_hasta(lista, plazo);
            lista = guarda;
            if vencido {
                return lista.pop_front();
            }
        }
    }
}

/// `ARRANQUE.PAQ`, que está entero en memoria.
struct EnMemoria {
    memoria: Memoria,
    indice: Arc<Indice>,
}

impl EnMemoria {
    fn abrir(memoria: Memoria) -> Result<EnMemoria, String> {
        let error = |que: &str, e: Error| format!("{}: {} ({:?})", que, e.nombre(), e);
        let mut cabecera = [0u8; Cabecera::BYTES];
        memoria.leer(0, &mut cabecera).map_err(|e| error("leer su cabecera", e))?;
        let c = cabecera_de(&cabecera)?;
        let largo = usize::try_from(c.largo_indice).map_err(|_| String::from("su índice no cabe en memoria"))?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(largo).map_err(|_| error("leer su índice", Error::SinMemoria))?;
        bytes.resize(largo, 0);
        memoria.leer(Cabecera::BYTES as u64, &mut bytes).map_err(|e| error("leer su índice", e))?;
        Ok(EnMemoria { memoria, indice: Arc::new(Indice::leer(&c, &bytes)?) })
    }

    fn leer(&self, nombre: &str, lugar: &Lugar) -> Result<Vec<u8>, Fallo> {
        let que = |e: Error| fallo(e, format!("leer «{}» de {}: {} ({:?})", nombre, ARRANQUE, e.nombre(), e));
        let largo = usize::try_from(lugar.largo).ok().filter(|l| *l <= MAX_CONTENIDO).ok_or_else(|| que(Error::FueraDeRango))?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(largo).map_err(|_| que(Error::SinMemoria))?;
        bytes.resize(largo, 0);
        self.memoria.leer(lugar.desplazamiento, &mut bytes).map_err(que)?;
        descomprimir(nombre, lugar, bytes)
    }
}

/// Dónde está en un índice lo que pide una operación.
pub fn lugar_en(indice: &Indice, op: u32, nombre: &str) -> Option<Lugar> {
    match op {
        operacion::MODULO => indice.modulo(nombre).and_then(|m| m.lugar),
        _ => indice.firmware(nombre).and_then(|f| f.lugar),
    }
}

/// Lo que comparten los hilos.
pub struct Comun {
    /// El índice con que se elige: el de `ARRANQUE.PAQ` o, si no vino, el del
    /// otro paquete cuando se abre. Los dos dicen lo mismo.
    indice: Mutex<Option<Arc<Indice>>>,
    /// Lo que se sabe del paquete con todo, para `ESTADO`.
    pub medio: Mutex<medio::Situacion>,
}

impl Comun {
    fn indice(&self) -> Option<Arc<Indice>> {
        self.indice.tomar().clone()
    }

    /// El paquete con todo se abrió: si no había índice, vale el suyo.
    pub fn aprender(&self, indice: &Arc<Indice>) {
        self.indice.tomar().get_or_insert_with(|| Arc::clone(indice));
    }
}

struct Conexion {
    clave: u64,
    canal: Arc<Canal>,
}

struct Servicio {
    puerto: Puerto,
    conexiones: Vec<Conexion>,
    siguiente: u64,
    comun: Arc<Comun>,
    /// Por qué no hay `ARRANQUE.PAQ`; vacío si está.
    sin_arranque: String,
    en_memoria: Option<Arc<EnMemoria>>,
    de_arranque: Arc<Cola<Encargo>>,
    de_medio: Arc<Cola<medio::Orden>>,
}

/// La primera conexión: la de `inicio`, la única que da fuentes.
const CLAVE_INICIAL: u64 = 1;

fn principal(mut inicio: Inicio) -> i64 {
    let canal = match inicio.tomar_papel(papel::CANAL, Some(NOMBRE_CANAL)) {
        Some(m) if m.tipo == Some(TipoObjeto::Canal) => Canal::desde_manija(m.manija),
        _ => {
            eprintln!("catalogo: el mensaje inicial no trae el canal «{}» (papel::CANAL)", NOMBRE_CANAL);
            return -(Error::NoEncontrado as i64);
        }
    };
    let paquete = inicio.tomar_programas().into_iter().find(|p| p.nombre.eq_ignore_ascii_case(ARRANQUE));
    let abierto = match paquete {
        Some(p) => EnMemoria::abrir(p.memoria).map_err(|t| format!("{} no sirve: {}", ARRANQUE, t)),
        None => Err(format!("el mensaje inicial no trae {}", ARRANQUE)),
    };
    let (en_memoria, sin_arranque) = match abierto {
        Ok(p) => (Some(Arc::new(p)), String::new()),
        Err(t) => {
            eprintln!("catalogo: {}; no se sabe qué controlador le toca a cada aparato hasta abrir {}", t, CONTROLADORES);
            (None, t)
        }
    };
    match Servicio::nuevo(canal, en_memoria, sin_arranque) {
        Ok(mut s) => s.atender(),
        Err((que, e)) => {
            eprintln!("{}: {}: {} ({:?})", ARCHIVO, que, e.nombre(), e);
            -(e as i64)
        }
    }
}

impl Servicio {
    fn nuevo(canal: Canal, en_memoria: Option<Arc<EnMemoria>>, sin_arranque: String) -> Result<Servicio, (&'static str, Error)> {
        let comun = Arc::new(Comun {
            indice: Mutex::new(en_memoria.as_ref().map(|p| Arc::clone(&p.indice))),
            medio: Mutex::new(medio::Situacion::default()),
        });
        let de_arranque: Arc<Cola<Encargo>> = Arc::new(Cola::nueva());
        let de_medio = Arc::new(Cola::nueva());
        if let Some(p) = &en_memoria {
            let (p, cola) = (Arc::clone(p), Arc::clone(&de_arranque));
            let cuerpo = move || -> i64 {
                loop {
                    let Some(e) = cola.tomar_hasta(PLAZO_INFINITO) else { continue };
                    let r = match lugar_en(&p.indice, e.operacion, &e.nombre) {
                        Some(lugar) => p.leer(&e.nombre, &lugar),
                        None => Err(fallo(Error::NoEncontrado, format!("«{}» no está en {}", e.nombre, ARRANQUE))),
                    };
                    e.responder(r);
                }
            };
            nv::hilo::crear("arranque", PILA, Box::new(cuerpo)).map_err(|e| ("crear el hilo de ARRANQUE.PAQ", e))?;
        }
        {
            let (comun, cola) = (Arc::clone(&comun), Arc::clone(&de_medio));
            nv::hilo::crear("medio", PILA, Box::new(move || medio::correr(&comun, &cola))).map_err(|e| ("crear el hilo del medio", e))?;
        }
        let mut s = Servicio {
            puerto: Puerto::crear().map_err(|e| ("PuertoCrear", e))?,
            conexiones: Vec::new(),
            siguiente: CLAVE_INICIAL,
            comun,
            sin_arranque,
            en_memoria,
            de_arranque,
            de_medio,
        };
        s.agregar(canal).map_err(|e| ("ObjetoEsperarAsincrono", e))?;
        Ok(s)
    }

    fn agregar(&mut self, canal: Canal) -> Result<(), Error> {
        self.puerto.observar(&canal, self.siguiente, senales::LEGIBLE | senales::PAR_CERRADO, modo_espera::NIVEL)?;
        self.conexiones.push(Conexion { clave: self.siguiente, canal: Arc::new(canal) });
        self.siguiente += 1;
        Ok(())
    }

    /// No vuelve salvo que el puerto falle.
    fn atender(&mut self) -> i64 {
        loop {
            match self.puerto.esperar_varios(64, PLAZO_INFINITO) {
                Ok(paquetes) => {
                    for p in paquetes {
                        self.atender_conexion(p.clave);
                    }
                }
                Err(Error::Interrumpido) => {}
                Err(e) => {
                    eprintln!("catalogo: PuertoEsperar falló: {} ({:?}); el servicio termina", e.nombre(), e);
                    return -(e as i64);
                }
            }
        }
    }

    fn atender_conexion(&mut self, clave: u64) {
        let Some(k) = self.conexiones.iter().position(|c| c.clave == clave) else { return };
        let canal = Arc::clone(&self.conexiones[k].canal);
        loop {
            match canal.leer_peticion() {
                Ok(p) => self.atender_peticion(clave, &canal, p),
                Err(Error::DebeEsperar) => return,
                Err(Error::FormatoInvalido) => {}
                Err(e) => {
                    if e != Error::ParCerrado {
                        eprintln!("catalogo: no se pudo leer una petición: {} ({:?}); se cierra esa conexión", e.nombre(), e);
                    }
                    let _ = self.puerto.cancelar_espera(clave);
                    self.conexiones.retain(|c| c.clave != clave);
                    return;
                }
            }
        }
    }

    fn atender_peticion(&mut self, clave: u64, canal: &Arc<Canal>, p: Peticion) {
        let Peticion { id, datos, manijas, .. } = p;
        let hecho = match partir(&datos) {
            None => Err(fallo(Error::FormatoInvalido, "la petición es más corta que su cabecera")),
            Some((op, opciones, cuerpo)) => match op {
                operacion::CONSULTAR => self.consultar(cuerpo).map(Some),
                operacion::MODULO | operacion::FIRMWARE => self.entregar(canal, id, op, opciones, cuerpo).map(|()| None),
                operacion::CONECTAR => self.conectar(manijas).map(|()| Some(armar(0, 0, &[]))),
                operacion::ABRIR | operacion::FIN if clave != CLAVE_INICIAL => {
                    Err(fallo(Error::SinDerechos, "solo la primera conexión del catálogo dice dónde buscar"))
                }
                operacion::ABRIR => self.abrir(opciones, cuerpo, manijas).map(|()| Some(armar(0, 0, &[]))),
                operacion::FIN => {
                    self.de_medio.poner(medio::Orden::Fin);
                    Ok(Some(armar(0, 0, &[])))
                }
                operacion::ESTADO => Ok(Some(self.estado())),
                _ => Err(fallo(Error::NoSoportado, format!("el catálogo no tiene la operación {}", op))),
            },
        };
        match hecho {
            Ok(Some(respuesta)) => {
                let _ = canal.responder(id, &respuesta);
            }
            // La contesta un hilo cuando tenga el contenido.
            Ok(None) => {}
            Err(f) => responder_fallo(canal, id, &f),
        }
    }

    fn consultar(&self, cuerpo: &[u8]) -> Result<Vec<u8>, Fallo> {
        let id = Identidad::leer(cuerpo).ok_or_else(|| fallo(Error::FormatoInvalido, "la identidad del aparato está mal formada"))?;
        let indice = self.comun.indice().ok_or_else(|| {
            fallo(Error::EstadoIncorrecto, format!("todavía no hay índice de controladores: {}", self.sin_arranque))
        })?;
        let mut lista = indice.buscar(&id);
        lista.truncate(MAX_CANDIDATOS);
        Ok(armar(0, lista.len() as u32, &escribir_candidatos(&lista)))
    }

    /// Deja encargado un contenido, o dice por qué no lo habrá.
    fn entregar(&self, canal: &Arc<Canal>, id: u32, op: u32, opciones: u32, cuerpo: &[u8]) -> Result<(), Fallo> {
        let nombre = core::str::from_utf8(cuerpo).map_err(|_| fallo(Error::FormatoInvalido, "el nombre pedido no es texto"))?;
        let encargo = || Encargo { canal: Arc::clone(canal), id, operacion: op, nombre: String::from(nombre) };
        if let Some(indice) = self.comun.indice() {
            let esta = match op {
                operacion::MODULO => indice.modulo(nombre).is_some(),
                _ => indice.firmware(nombre).is_some(),
            };
            if !esta {
                return Err(fallo(Error::NoEncontrado, no_esta(&indice, op, nombre)));
            }
        }
        if self.en_memoria.as_ref().is_some_and(|p| lugar_en(&p.indice, op, nombre).is_some()) {
            self.de_arranque.poner(encargo());
            return Ok(());
        }
        if opciones & opcion::SIN_ESPERA != 0 && !self.comun.medio.tomar().abierto {
            return Err(fallo(
                Error::DebeEsperar,
                format!("«{}» está en {}, que todavía no se abrió, y se pidió sin esperar", nombre, CONTROLADORES),
            ));
        }
        self.de_medio.poner(medio::Orden::Encargo(encargo()));
        Ok(())
    }

    fn canal_de(manijas: Vec<ManijaRecibida>) -> Result<Canal, Fallo> {
        match manijas.into_iter().next() {
            Some(m) if m.tipo == Some(TipoObjeto::Canal) => Ok(Canal::desde_manija(m.manija)),
            _ => Err(fallo(Error::ArgumentoInvalido, "la petición no trae un canal")),
        }
    }

    fn conectar(&mut self, manijas: Vec<ManijaRecibida>) -> Result<(), Fallo> {
        let canal = Self::canal_de(manijas)?;
        self.agregar(canal).map_err(|e| fallo(e, format!("atender otra conexión: {} ({:?})", e.nombre(), e)))
    }

    fn abrir(&mut self, opciones: u32, cuerpo: &[u8], manijas: Vec<ManijaRecibida>) -> Result<(), Fallo> {
        let fuente = match opciones {
            opcion::DE_DISCO => Fuente::Disco,
            opcion::DE_USB => Fuente::Usb,
            otra => return Err(fallo(Error::ArgumentoInvalido, format!("no hay una fuente {}", otra))),
        };
        let guid: [u8; 16] = cuerpo.try_into().map_err(|_| fallo(Error::FormatoInvalido, "falta el GUID de la partición de arranque"))?;
        let canal = Self::canal_de(manijas)?;
        self.de_medio.poner(medio::Orden::Fuente(fuente, canal, (guid != [0; 16]).then_some(guid)));
        Ok(())
    }

    fn estado(&self) -> Vec<u8> {
        let mut t = String::new();
        match &self.en_memoria {
            Some(p) => {
                let traidos = p.indice.modulos.iter().filter(|m| m.lugar.is_some()).count();
                t.push_str(&format!("{}: {} de {} módulos\n", ARRANQUE, traidos, p.indice.modulos.len()));
            }
            None => t.push_str(&format!("sin {}: {}\n", ARRANQUE, self.sin_arranque)),
        }
        if let Some(i) = self.comun.indice() {
            t.push_str(&format!("{} archivos de firmware; {} que algún módulo pide no estaban al armar los paquetes\n", i.firmware.len(), i.faltan.len()));
        }
        let medio = self.comun.medio.tomar();
        t.push_str(&format!("{}: {}\n", CONTROLADORES, medio.texto));
        let mut bytes = armar(0, u32::from(medio.abierto), t.as_bytes());
        // Una respuesta sin capacidad pedida no pasa de 16 KiB.
        bytes.truncate(15 << 10);
        bytes
    }
}

/// Por qué no hay un contenido, según el índice.
pub fn no_esta(indice: &Indice, op: u32, nombre: &str) -> String {
    if op == operacion::MODULO {
        return format!("no hay ningún módulo «{}» en los paquetes de controladores", nombre);
    }
    if indice.falta(nombre) {
        return format!("falta el firmware «{}»: no estaba en la carpeta de firmware de la máquina que armó los paquetes", nombre);
    }
    format!("falta el firmware «{}»: ningún módulo lo declara en su lista", nombre)
}
