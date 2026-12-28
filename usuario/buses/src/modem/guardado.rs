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

use archivos_cliente::Cliente as Archivos;
use biblioteca as nv;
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
    almacen: Option<(Archivos, [u8; 32])>,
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

impl Guardado {
    /// Lee lo guardado y desde ahora escribe ahí. Lo anotado antes de tener
    /// dónde queda por encima de lo leído.
    pub fn abrir(&mut self, a: Archivos) -> Result<(), String> {
        // El primero vale: quien llegue después no se lleva lo guardado a otro sitio.
        if self.almacen.is_some() {
            return Ok(());
        }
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
        let antes_modems = core::mem::take(&mut self.modems);
        let antes_pines = core::mem::take(&mut self.pines);
        match a.leer_todo(AJUSTES) {
            Ok(b) => {
                let claro = descifrar(&llave, &b).ok_or_else(|| format!("{} está dañado o no es de {}: no se toca", AJUSTES, LLAVE));
                let leido = claro.and_then(|mut c| {
                    let r = self.leer(&mut Lector(&c));
                    borrar(&mut c);
                    r.map_err(|_| format!("{} no se entiende: no se toca", AJUSTES))
                });
                if let Err(t) = leido {
                    self.modems = antes_modems;
                    self.pines = antes_pines;
                    return Err(t);
                }
            }
            Err(e) if e.es(ErrorArchivos::NoExiste) => {}
            Err(e) => {
                self.modems = antes_modems;
                self.pines = antes_pines;
                return Err(format!("leer {}: {}", AJUSTES, e));
            }
        }
        self.almacen = Some((a, llave));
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

    /// Sin almacén no hace nada.
    pub fn escribir(&self) -> Result<(), String> {
        let Some((a, llave)) = &self.almacen else { return Ok(()) };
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
        // Primero el nuevo entero y luego el cambio de nombre.
        a.escribir_archivo(AJUSTES_NUEVO, &archivo, 0o600).map_err(|e| format!("escribir {}: {}", AJUSTES_NUEVO, e))?;
        a.vaciar_todo().map_err(|e| format!("llevar {} al medio: {}", AJUSTES_NUEVO, e))?;
        a.renombrar(AJUSTES_NUEVO, AJUSTES).map_err(|e| format!("poner {}: {}", AJUSTES, e))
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
