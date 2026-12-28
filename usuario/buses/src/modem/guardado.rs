//! Lo que se recuerda de cada módem entre arranques: las conexiones pedidas,
//! las preferencias y, si el usuario lo manda, el PIN de cada SIM.
//!
//! Como las redes de `wifi`: un archivo cifrado con ChaCha20-Poly1305 en
//! `/sistema/modem`, con una llave al azar al lado, los dos legibles solo por
//! `sistema` (0600). El PIN nunca se escribe en claro ni se le enseña a un
//! cliente. Sin almacén (arranque desde la memoria, o antes de que lo den) todo
//! vive mientras el servicio.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use archivos_cliente::{Anotado, Aparte, Cliente as Archivos};
use biblioteca as nv;
use nv::eprintln;
use comun::archivos::ErrorArchivos;
use entorno::codec::{Escritor, Lector};
use entorno::llamar::borrar;
use modem::Apn;
use modem::mando::{leer_apn, poner_apn};

const DIRECTORIO: &str = "/sistema/modem";
const AJUSTES: &str = "/sistema/modem/ajustes";
const AJUSTES_NUEVO: &str = "/sistema/modem/ajustes.nuevo";
const LLAVE: &str = "/sistema/modem/llave";
const MAGIA: &[u8; 8] = b"NVMODEM\x01";
/// Módems y SIM que se recuerdan como mucho.
const MAXIMO: usize = 32;
const SESIONES: usize = 8;

/// Una conexión que se pidió.
#[derive(Clone, Default)]
pub struct Conexion {
    pub sesion: u8,
    pub apn: Apn,
    /// Se levanta sola; falso si el usuario la desconectó.
    pub automatica: bool,
}

/// Lo de un módem, por su IMEI.
#[derive(Clone, Default)]
pub struct Ajustes {
    pub modem: String,
    pub conexiones: Vec<Conexion>,
    pub itinerancia: bool,
    pub despertar: bool,
    /// Las órdenes `red`, `red-bandas` y `operador` tal como se escribieron;
    /// vacías si no se tocaron.
    pub red: String,
    pub bandas: String,
    pub operador: String,
    pub radio_apagada: bool,
}

#[derive(Default)]
pub struct Guardado {
    /// El hilo del disco: `archivos` puede estar esperando datos de un módem.
    disco: Option<Aparte>,
    /// Llega con lo leído; hasta entonces no se escribe.
    llave: Option<[u8; 32]>,
    /// Las escrituras mandadas y sin contestar.
    pendiente: RefCell<Option<Anotado>>,
    modems: Vec<Ajustes>,
    /// (ICCID, PIN).
    pines: Vec<(String, Vec<u8>)>,
}

impl Drop for Guardado {
    fn drop(&mut self) {
        for (_, p) in &mut self.pines {
            borrar(p);
        }
    }
}

fn azar<const N: usize>() -> Option<[u8; N]> {
    let mut b = [0u8; N];
    nv::llamada::azar_obtener(&mut b).ok()?;
    Some(b)
}

fn leer_ajustes(l: &mut Lector<'_>) -> Result<Ajustes, nv::Error> {
    let mut a = Ajustes { modem: l.texto()?, ..Ajustes::default() };
    for _ in 0..(l.u32()? as usize).min(SESIONES) {
        a.conexiones.push(Conexion { sesion: l.u32()? as u8, apn: leer_apn(l)?, automatica: l.u32()? != 0 });
    }
    a.itinerancia = l.u32()? != 0;
    a.despertar = l.u32()? != 0;
    a.red = l.texto()?;
    a.bandas = l.texto()?;
    a.operador = l.texto()?;
    a.radio_apagada = l.u32()? != 0;
    Ok(a)
}

/// Lo leído del disco, con su llave; corre en el hilo del disco.
fn leer_del_disco(a: &Archivos) -> Result<Guardado, String> {
    for d in ["/sistema", DIRECTORIO] {
        match a.crear_directorio(d, 0o700) {
            Err(e) if !e.es(ErrorArchivos::YaExiste) => return Err(format!("crear {}: {}", d, e)),
            _ => {}
        }
    }
    let llave = match a.leer_todo(LLAVE) {
        Ok(mut b) => {
            let l = <[u8; 32]>::try_from(&b[..]).map_err(|_| format!("{} no mide 32 bytes: no se toca", LLAVE));
            borrar(&mut b);
            l?
        }
        Err(e) if e.es(ErrorArchivos::NoExiste) => {
            let l: [u8; 32] = azar().ok_or("el sistema no da azar: no se puede guardar")?;
            a.escribir_archivo(LLAVE, &l, 0o600).map_err(|e| format!("escribir {}: {}", LLAVE, e))?;
            l
        }
        Err(e) => return Err(format!("leer {}: {}", LLAVE, e)),
    };
    let mut leido = Guardado::default();
    leido.llave = Some(llave);
    match a.leer_todo(AJUSTES) {
        Ok(b) => {
            let mut claro = descifrar(&llave, &b).ok_or_else(|| format!("{} está dañado o no es de {}: no se toca", AJUSTES, LLAVE))?;
            let r = leido.leer(&mut Lector(&claro));
            borrar(&mut claro);
            r.map_err(|_| format!("{} no se entiende: no se toca", AJUSTES))?;
        }
        Err(e) if e.es(ErrorArchivos::NoExiste) => {}
        Err(e) => return Err(format!("leer {}: {}", AJUSTES, e)),
    }
    Ok(leido)
}

/// Primero el nuevo entero y luego el cambio de nombre.
fn escribir_en_disco(a: &Archivos, archivo: &[u8]) -> Result<(), String> {
    a.escribir_archivo(AJUSTES_NUEVO, archivo, 0o600).map_err(|e| format!("escribir {}: {}", AJUSTES_NUEVO, e))?;
    a.vaciar_todo().map_err(|e| format!("llevar {} al medio: {}", AJUSTES_NUEVO, e))?;
    a.renombrar(AJUSTES_NUEVO, AJUSTES).map_err(|e| format!("poner {}: {}", AJUSTES, e))
}

impl Guardado {
    /// Manda leer lo guardado; `avisar` lo lleva de vuelta al hilo de los
    /// módems, que lo pasa a `estrenar`. El primer almacén vale: quien llegue
    /// después no se lleva lo guardado a otro sitio.
    pub fn abrir(&mut self, a: Archivos, avisar: impl FnOnce(Result<Guardado, String>) + Send + 'static) -> Result<(), String> {
        if self.disco.is_some() {
            return Ok(());
        }
        let disco = Aparte::lanzar("modem-disco", a).map_err(|e| format!("sin hilo para guardar: {} ({:?})", e.nombre(), e))?;
        disco.hacer(move |a| avisar(leer_del_disco(a)));
        self.disco = Some(disco);
        Ok(())
    }

    /// Falta que llegue lo leído.
    pub fn cargando(&self) -> bool {
        self.disco.is_some() && self.llave.is_none()
    }

    /// Desde ahora escribe. Lo anotado antes de tener dónde queda por encima de
    /// lo leído.
    pub fn estrenar(&mut self, leido: Result<Guardado, String>) -> Result<(), String> {
        let mut leido = match leido {
            Ok(g) => g,
            Err(t) => {
                self.disco = None;
                return Err(t);
            }
        };
        let antes_modems = core::mem::replace(&mut self.modems, core::mem::take(&mut leido.modems));
        let antes_pines = core::mem::replace(&mut self.pines, core::mem::take(&mut leido.pines));
        self.llave = leido.llave;
        let habia = !antes_modems.is_empty() || !antes_pines.is_empty();
        for m in antes_modems {
            self.poner(m);
        }
        for (iccid, mut pin) in antes_pines {
            self.poner_pin(&iccid, &pin);
            borrar(&mut pin);
        }
        if habia { self.escribir() } else { Ok(()) }
    }

    /// Hay algo mandado a escribir que aún no se ha contestado.
    pub fn escribio(&self) -> bool {
        self.pendiente.borrow().is_some()
    }

    /// Llama a `f` cuando lo mandado a escribir esté hecho, con lo que falló;
    /// enseguida si no hay nada.
    pub fn despues(&self, f: impl FnOnce(Option<String>) + Send + 'static) {
        match (&self.disco, self.pendiente.borrow_mut().take()) {
            (Some(d), Some(anotado)) => d.hacer(move |_| f(anotado.tomar())),
            _ => f(None),
        }
    }

    /// Espera, con plazo, a que no quede nada por escribir.
    pub fn terminar(&self, plazo_ms: u64) -> bool {
        self.disco.as_ref().is_none_or(|d| d.esperar(plazo_ms))
    }

    fn leer(&mut self, l: &mut Lector<'_>) -> Result<(), nv::Error> {
        for _ in 0..(l.u32()? as usize).min(MAXIMO) {
            self.modems.push(leer_ajustes(l)?);
        }
        for _ in 0..(l.u32()? as usize).min(MAXIMO) {
            let iccid = l.texto()?;
            self.pines.push((iccid, l.trozo()?.to_vec()));
        }
        Ok(())
    }

    /// Sin almacén no hace nada. Vuelve sin esperar al disco.
    pub fn escribir(&self) -> Result<(), String> {
        let (Some(disco), Some(llave)) = (&self.disco, &self.llave) else { return Ok(()) };
        // Con sitio de sobra desde el principio: al crecer quedarían copias de
        // claves sin borrar.
        let mut e = Escritor(Vec::with_capacity(64 * 1024));
        e.u32(self.modems.len() as u32);
        for m in &self.modems {
            e.texto(&m.modem).u32(m.conexiones.len() as u32);
            for c in &m.conexiones {
                e.u32(u32::from(c.sesion));
                poner_apn(&mut e, &c.apn);
                e.u32(u32::from(c.automatica));
            }
            e.u32(u32::from(m.itinerancia)).u32(u32::from(m.despertar));
            e.texto(&m.red).texto(&m.bandas).texto(&m.operador).u32(u32::from(m.radio_apagada));
        }
        e.u32(self.pines.len() as u32);
        for (iccid, pin) in &self.pines {
            e.texto(iccid).trozo(pin);
        }
        let mut datos = e.0;
        let Some(nonce) = azar::<12>() else {
            borrar(&mut datos);
            return Err(String::from("el sistema no da azar: no se guardó"));
        };
        let etiqueta = cripto::chacha::cifrar(llave, &nonce, MAGIA, &mut datos);
        let archivo = [&MAGIA[..], &nonce, &etiqueta[..], &datos].concat();
        let anotado = self.pendiente.borrow_mut().get_or_insert_with(Anotado::default).clone();
        disco.hacer(move |a| {
            if let Err(t) = escribir_en_disco(a, &archivo) {
                eprintln!("modem: no se guardó: {}", t);
                anotado.anotar(t);
            }
        });
        Ok(())
    }

    pub fn de(&self, modem: &str) -> Option<&Ajustes> {
        self.modems.iter().find(|m| m.modem == modem)
    }

    /// No escribe.
    pub fn poner(&mut self, a: Ajustes) {
        self.modems.retain(|m| m.modem != a.modem);
        if self.modems.len() >= MAXIMO {
            self.modems.remove(0);
        }
        self.modems.push(a);
    }

    pub fn pin(&self, iccid: &str) -> Option<&[u8]> {
        self.pines.iter().find(|p| p.0 == iccid).map(|p| p.1.as_slice())
    }

    /// No escribe. Sin ICCID no se guarda: probar un PIN en otra SIM gasta sus
    /// intentos.
    pub fn poner_pin(&mut self, iccid: &str, pin: &[u8]) {
        if iccid.is_empty() {
            return;
        }
        self.olvidar_pin(iccid);
        if self.pines.len() >= MAXIMO {
            borrar(&mut self.pines.remove(0).1);
        }
        self.pines.push((String::from(iccid), pin.to_vec()));
    }

    /// Falso si no había.
    pub fn olvidar_pin(&mut self, iccid: &str) -> bool {
        let Some(i) = self.pines.iter().position(|p| p.0 == iccid) else { return false };
        borrar(&mut self.pines.remove(i).1);
        true
    }
}

fn descifrar(llave: &[u8; 32], b: &[u8]) -> Option<Vec<u8>> {
    let r = b.strip_prefix(&MAGIA[..])?;
    let (nonce, r) = r.split_first_chunk::<12>()?;
    let (etiqueta, r) = r.split_first_chunk::<16>()?;
    let mut datos = r.to_vec();
    cripto::chacha::descifrar(llave, nonce, MAGIA, &mut datos, etiqueta).then_some(datos)
}
