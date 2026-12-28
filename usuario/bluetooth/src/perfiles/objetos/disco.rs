//! Lo que el servicio ve de un trabajo o de una recepción: el archivo lo toca
//! un hilo propio de cada uno (`archivos` puede estar esperando a la red que da
//! este aparato), que contesta con un `Informe`. OBEX va de petición en
//! respuesta: mientras el disco no acaba, no sale la respuesta y el otro espera.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use archivos_cliente::{Aparte, Cliente as Archivos};
use biblioteca::sinc::Mutex;
use biblioteca::{Puerto, eprintln};
use bluetooth_pila::datos::Direccion;

use super::cliente::{self, Efectos, Servicio, Trabajo};
use super::servidor::{Recepcion, Sesion};
use crate::perfil::Contexto;

/// Lo que puede esperar al disco por cada trabajo o sesión. Quien respeta OBEX
/// no pasa de un paquete.
const MAX_EN_ESPERA: usize = 64 * 1024;

pub struct Informe {
    pub de: Direccion,
    /// De qué trabajo, recepción o sesión es.
    pub numero: u64,
    /// Lo recibido que ya se atendió.
    pub bytes: usize,
    pub paquetes: Vec<Vec<u8>>,
    pub texto: String,
    pub terminado: bool,
    pub a_medias: bool,
    pub fallo: Option<String>,
}

impl Informe {
    fn vacio(de: Direccion, numero: u64) -> Informe {
        Informe { de, numero, bytes: 0, paquetes: Vec::new(), texto: String::new(), terminado: false, a_medias: false, fallo: None }
    }
}

/// Los informes pendientes, el puerto del servicio y su clave.
pub type Buzon = Arc<Mutex<(Vec<Informe>, Puerto, u64)>>;

pub fn buzon(puerto: &Puerto, clave: u64) -> Option<Buzon> {
    match puerto.duplicar_igual() {
        Ok(p) => Some(Arc::new(Mutex::new((Vec::new(), Puerto::desde_manija(p), clave)))),
        Err(e) => {
            eprintln!("bluetooth: sin aviso del disco: {} ({:?})", e.nombre(), e);
            None
        }
    }
}

fn informar(b: &Buzon, informe: Informe) {
    let mut g = b.tomar();
    g.0.push(informe);
    if let Err(e) = g.1.encolar_usuario(g.2, [0; 4]) {
        eprintln!("bluetooth: el disco no pudo avisar: {} ({:?})", e.nombre(), e);
    }
}

fn hilo(archivos: Archivos) -> Result<Aparte, String> {
    Aparte::lanzar("bluetooth-objetos", archivos).map_err(|e| alloc::format!("sin hilo para el disco: {}", e.nombre()))
}

/// Un trabajo hacia un aparato.
pub struct Encargo {
    pub servicio: Servicio,
    /// Canal de RFCOMM del otro, y si ya se pidió abrirlo.
    pub canal: u8,
    pub pedido: bool,
    pub dlci: Option<u8>,
    pub texto: String,
    pub terminado: bool,
    pub plazo: i64,
    pub numero: u64,
    pub en_vuelo: u32,
    pub bytes: usize,
    disco: Aparte,
    /// Solo lo abren las tareas del disco.
    interno: Arc<Mutex<Trabajo>>,
}

impl Encargo {
    pub fn nuevo(servicio: Servicio, trabajo: Trabajo, archivos: Archivos, numero: u64, ahora: i64) -> Result<Encargo, String> {
        Ok(Encargo {
            servicio,
            canal: 0,
            pedido: false,
            dlci: None,
            texto: trabajo.texto.clone(),
            terminado: false,
            plazo: ahora.saturating_add(cliente::PLAZO),
            numero,
            en_vuelo: 0,
            bytes: 0,
            disco: hilo(archivos)?,
            interno: Arc::new(Mutex::new(trabajo)),
        })
    }

    /// Mientras se espera al disco no corre el plazo del otro.
    pub fn plazo(&self) -> Option<i64> {
        (!self.terminado && self.en_vuelo == 0).then_some(self.plazo)
    }

    fn mandar(&mut self, b: &Buzon, de: Direccion, bytes: usize, f: impl FnOnce(&mut Trabajo, &mut Efectos) + Send + 'static) {
        self.en_vuelo += 1;
        self.bytes += bytes;
        let (interno, b, numero) = (Arc::clone(&self.interno), Arc::clone(b), self.numero);
        self.disco.hacer(move |archivos| {
            let mut t = interno.tomar();
            let mut ef = Efectos { archivos, paquetes: Vec::new() };
            f(&mut t, &mut ef);
            let informe = Informe {
                bytes,
                paquetes: ef.paquetes,
                texto: t.texto.clone(),
                terminado: t.terminado,
                ..Informe::vacio(de, numero)
            };
            informar(&b, informe);
        });
    }

    pub fn abierto(&mut self, ctx: &mut Contexto, b: &Buzon, de: Direccion, dlci: u8) {
        self.dlci = Some(dlci);
        self.plazo = ctx.ahora.saturating_add(cliente::PLAZO);
        self.mandar(b, de, 0, |t, ef| t.abierto(ef));
    }

    /// `false` si ya espera demasiado.
    pub fn datos(&mut self, b: &Buzon, de: Direccion, datos: &[u8]) -> bool {
        if self.bytes.saturating_add(datos.len()) > MAX_EN_ESPERA {
            return false;
        }
        let datos = datos.to_vec();
        self.mandar(b, de, datos.len(), move |t, ef| t.datos(ef, &datos));
        true
    }

    /// Se da por terminado ya; lo local se cierra cuando el disco pueda.
    pub fn fallar(&mut self, ctx: &mut Contexto, b: &Buzon, de: Direccion, texto: &str) {
        if self.terminado {
            return;
        }
        self.terminado = true;
        self.texto = alloc::format!("falló: {texto}");
        if let Some(dlci) = self.dlci {
            ctx.pila.rfcomm_cerrar(de, dlci, ctx.ahora);
        }
        let texto = String::from(texto);
        self.mandar(b, de, 0, move |t, ef| t.fallar(ef, &texto));
    }
}

/// Una sesión de una recepción.
pub struct Vista {
    pub numero: u64,
    pub en_vuelo: u32,
    pub bytes: usize,
    /// Con algo a medias, hasta cuándo se espera.
    pub plazo: Option<i64>,
}

impl Vista {
    pub fn nueva(numero: u64) -> Vista {
        Vista { numero, en_vuelo: 0, bytes: 0, plazo: None }
    }

    pub fn plazo(&self) -> Option<i64> {
        self.plazo.filter(|_| self.en_vuelo == 0)
    }
}

pub struct Receptor {
    pub numero: u64,
    pub sesiones: BTreeMap<u8, Vista>,
    pub texto: String,
    /// La carpeta no sirve.
    pub fallida: bool,
    disco: Aparte,
    interno: Arc<Mutex<Recepcion>>,
}

impl Receptor {
    pub fn nuevo(b: &Buzon, de: Direccion, r: Recepcion, archivos: Archivos, numero: u64) -> Result<Receptor, String> {
        let disco = hilo(archivos)?;
        let texto = r.texto();
        let interno = Arc::new(Mutex::new(r));
        let (suyo, b) = (Arc::clone(&interno), Arc::clone(b));
        disco.hacer(move |archivos| {
            if let Err(t) = suyo.tomar().comprobar(archivos) {
                informar(&b, Informe { fallo: Some(t), ..Informe::vacio(de, numero) });
            }
        });
        Ok(Receptor { numero, sesiones: BTreeMap::new(), texto, fallida: false, disco, interno })
    }

    fn mandar(&self, f: impl FnOnce(&mut Recepcion, &Archivos) + Send + 'static) {
        let interno = Arc::clone(&self.interno);
        self.disco.hacer(move |archivos| f(&mut interno.tomar(), archivos));
    }

    pub fn abrir_sesion(&mut self, dlci: u8, sesion: Sesion) {
        self.mandar(move |r, _| {
            r.sesiones.insert(dlci, sesion);
        });
    }

    /// `false` si la sesión ya espera demasiado.
    pub fn datos(&mut self, b: &Buzon, de: Direccion, dlci: u8, datos: &[u8]) -> bool {
        let Some(v) = self.sesiones.get_mut(&dlci) else { return true };
        if v.bytes.saturating_add(datos.len()) > MAX_EN_ESPERA {
            return false;
        }
        v.en_vuelo += 1;
        v.bytes += datos.len();
        let (numero, datos, b) = (v.numero, datos.to_vec(), Arc::clone(b));
        self.mandar(move |r, archivos| {
            let (paquetes, fallo) = match r.datos(archivos, dlci, &datos) {
                Ok(p) => (p, None),
                Err(t) => (Vec::new(), Some(String::from(t))),
            };
            let (texto, a_medias, bytes) = (r.texto(), r.a_medias(dlci), datos.len());
            informar(&b, Informe { bytes, paquetes, texto, a_medias, fallo, ..Informe::vacio(de, numero) });
        });
        true
    }

    pub fn cerrar_sesion(&mut self, dlci: u8) {
        if self.sesiones.remove(&dlci).is_some() {
            self.mandar(move |r, archivos| r.cerrar_sesion(archivos, dlci));
        }
    }

    pub fn cerrar_todo(&mut self) {
        self.sesiones.clear();
        self.mandar(|r, archivos| r.cerrar_todo(archivos));
    }
}
