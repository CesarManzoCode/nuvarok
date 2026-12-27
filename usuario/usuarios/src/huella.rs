//! La huella como otra forma de entrar: las huellas guardadas (cifradas con
//! AES-GCM de `cripto`, en el directorio de la base) y lo que se le pide al
//! lector por el servicio `plataforma`. Las operaciones están en
//! `servicio/huella.rs`.
//!
//! La llave del archivo está junto a él, en el directorio del servicio
//! (`0o700`): quien lea el volumen sin cifrar lee las dos.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use archivos::codec::{Escritor, Lector};
use biblioteca::Canal;
use biblioteca::llamada::azar_obtener;
use buses::plataforma::Cliente as Plataforma;
use comun::archivos::ErrorArchivos;
use controlador::familias::plataforma::{Clase, Orden, OrdenHuella, Respuesta};
use cripto::gcm::Gcm;

use crate::almacen::Almacen;

const ARCHIVO: &str = "huellas";
const ARCHIVO_LLAVE: &str = "huella.clave";
/// Marca y versión del archivo; va también como dato autenticado.
const MARCA: &[u8; 4] = b"NVH1";
const LARGO_LLAVE: usize = 32;
const LARGO_NONCE: usize = 12;
const LARGO_ETIQUETA: usize = 16;
/// Huellas que puede tener una cuenta.
pub const MAX_HUELLAS: usize = 10;

#[derive(Clone)]
pub struct HuellaGuardada {
    /// El número con que la ve su dueño.
    pub id: u32,
    pub nombre: String,
    /// Lo que exportó el lector (la plantilla, o lo que señala a la suya).
    pub datos: Vec<u8>,
    /// Vale para el super sudo: lo puso quien sabía la llave.
    pub sudo: bool,
}

#[derive(Clone)]
pub struct Registro {
    pub uid: u32,
    /// Si esta cuenta puede entrar con huella: lo activa su usuario.
    pub activa: bool,
    pub huellas: Vec<HuellaGuardada>,
}

#[derive(Clone, Default)]
pub struct Deposito {
    pub registros: Vec<Registro>,
}

/// La parte de un bloque exportado que dice cuál es la huella, sin el nombre.
pub fn esencia(bloque: &[u8]) -> &[u8] {
    match bloque {
        [_, _, largo, resto @ ..] => resto.get(usize::from(*largo)..).unwrap_or(bloque),
        _ => bloque,
    }
}

impl Deposito {
    pub fn de(&self, uid: u32) -> Option<&Registro> {
        self.registros.iter().find(|r| r.uid == uid)
    }

    /// El registro de una cuenta, creándolo vacío si no tenía.
    pub fn de_mut(&mut self, uid: u32) -> &mut Registro {
        let i = match self.registros.iter().position(|r| r.uid == uid) {
            Some(i) => i,
            None => {
                self.registros.push(Registro { uid, activa: false, huellas: Vec::new() });
                self.registros.len() - 1
            }
        };
        &mut self.registros[i]
    }

    fn en_bytes(&self) -> Vec<u8> {
        let mut e = Escritor::nuevo();
        e.u32(self.registros.len() as u32);
        for r in &self.registros {
            e.u32(r.uid);
            e.booleano(r.activa);
            e.u32(r.huellas.len() as u32);
            for h in &r.huellas {
                e.u32(h.id);
                e.texto(&h.nombre);
                e.trozo(&h.datos);
                e.booleano(h.sudo);
            }
        }
        e.en_bytes()
    }

    fn leer(datos: &[u8]) -> Result<Deposito, biblioteca::Error> {
        let mut l = Lector::nuevo(datos);
        let mut registros = Vec::new();
        for _ in 0..l.u32()? {
            let uid = l.u32()?;
            let activa = l.booleano()?;
            let mut huellas = Vec::new();
            for _ in 0..l.u32()? {
                huellas.push(HuellaGuardada { id: l.u32()?, nombre: l.cadena()?, datos: l.trozo()?.to_vec(), sudo: l.booleano()? });
            }
            registros.push(Registro { uid, activa, huellas });
        }
        Ok(Deposito { registros })
    }

    /// Lee las huellas guardadas. Si no hay archivo, no hay ninguna; si no se
    /// puede descifrar, es un error y no se pisa.
    pub fn cargar(almacen: &Almacen) -> Result<Deposito, String> {
        let Some(mut bytes) = leer_archivo(almacen, ARCHIVO)? else { return Ok(Deposito::default()) };
        let ruta = unir(almacen, ARCHIVO);
        let llave = leer_archivo(almacen, ARCHIVO_LLAVE)?.ok_or_else(|| format!("está «{}» pero falta su llave «{}»", ruta, ARCHIVO_LLAVE))?;
        if bytes.len() < MARCA.len() + LARGO_NONCE + LARGO_ETIQUETA || !bytes.starts_with(MARCA) {
            return Err(format!("«{}» no es un archivo de huellas", ruta));
        }
        let fin = bytes.len() - LARGO_ETIQUETA;
        let etiqueta = bytes.split_off(fin);
        let mut cuerpo = bytes.split_off(MARCA.len() + LARGO_NONCE);
        let mut nonce = [0; LARGO_NONCE];
        nonce.copy_from_slice(&bytes[MARCA.len()..]);
        let gcm = Gcm::nuevo(&llave).map_err(|e| format!("la llave de «{}» no sirve: {}", ruta, e))?;
        if !gcm.descifrar(&nonce, MARCA, &mut cuerpo, &etiqueta) {
            return Err(format!("«{}» no se descifra con su llave: está dañado", ruta));
        }
        let d = Deposito::leer(&cuerpo).map_err(|_| format!("«{}» descifrado no se entiende", ruta));
        cripto::borrar(&mut cuerpo);
        d
    }

    fn llave(almacen: &Almacen) -> Result<Vec<u8>, String> {
        if let Some(l) = leer_archivo(almacen, ARCHIVO_LLAVE)? {
            return Ok(l);
        }
        let mut llave = alloc::vec![0u8; LARGO_LLAVE];
        azar_obtener(&mut llave).map_err(|e| format!("AzarObtener: {}", e.nombre()))?;
        escribir_entero(almacen, ARCHIVO_LLAVE, &llave)?;
        Ok(llave)
    }

    pub fn guardar(&self, almacen: &Almacen) -> Result<(), String> {
        let mut llave = Deposito::llave(almacen)?;
        let gcm = Gcm::nuevo(&llave).map_err(|e| format!("la llave de las huellas no sirve: {}", e));
        cripto::borrar(&mut llave);
        let gcm = gcm?;
        let mut nonce = [0; LARGO_NONCE];
        azar_obtener(&mut nonce).map_err(|e| format!("AzarObtener: {}", e.nombre()))?;
        let mut cuerpo = self.en_bytes();
        let etiqueta = gcm.cifrar(&nonce, MARCA, &mut cuerpo);
        let mut bytes = MARCA.to_vec();
        bytes.extend_from_slice(&nonce);
        bytes.extend_from_slice(&cuerpo);
        bytes.extend_from_slice(&etiqueta);
        escribir_entero(almacen, ARCHIVO, &bytes)
    }
}

fn unir(almacen: &Almacen, nombre: &str) -> String {
    format!("{}/{}", almacen.ruta().trim_end_matches('/'), nombre)
}

fn leer_archivo(almacen: &Almacen, nombre: &str) -> Result<Option<Vec<u8>>, String> {
    let ruta = unir(almacen, nombre);
    match almacen.cliente().leer_todo(&ruta) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.es(ErrorArchivos::NoExiste) => Ok(None),
        Err(e) => Err(format!("leer «{}»: {}", ruta, e)),
    }
}

/// Escribe con nombre provisional y renombra: queda lo viejo o lo nuevo.
fn escribir_entero(almacen: &Almacen, nombre: &str, datos: &[u8]) -> Result<(), String> {
    let ruta = unir(almacen, nombre);
    let provisional = format!("{}.nuevo", ruta);
    let c = almacen.cliente();
    let a = c.crear(&provisional, 0o600).map_err(|e| format!("crear «{}»: {}", provisional, e))?;
    let n = a.escribir(datos).map_err(|e| format!("escribir «{}»: {}", provisional, e))?;
    if n != datos.len() {
        return Err(format!("escribir «{}»: se escribieron {} de {} bytes", provisional, n, datos.len()));
    }
    a.vaciar().map_err(|e| format!("llevar «{}» al medio: {}", provisional, e))?;
    c.renombrar(&provisional, &ruta).map_err(|e| format!("renombrar «{}»: {}", provisional, e))?;
    c.vaciar_todo().map_err(|e| format!("llevar «{}» al medio: {}", ruta, e))?;
    Ok(())
}

/// El lector de huella, visto por el servicio `plataforma`.
pub struct Lectora {
    cliente: Plataforma,
}

impl Lectora {
    /// Con un canal de `buses::Cliente::conectar_familia("plataforma")`.
    pub fn nueva(canal: Canal) -> Lectora {
        Lectora { cliente: Plataforma::nuevo(canal) }
    }

    /// El primer lector que haya.
    pub fn parte(&self) -> Result<u32, String> {
        let partes = self.cliente.listar().map_err(|e| format!("listar las partes de la plataforma: {}", e))?;
        partes
            .iter()
            .find(|p| p.clase == Clase::Huella)
            .map(|p| p.id)
            .ok_or_else(|| String::from("esta máquina no tiene ningún lector de huella con controlador"))
    }

    pub fn orden(&self, parte: u32, orden: OrdenHuella) -> Result<Respuesta, String> {
        self.cliente.ordenar(parte, &Orden::Huella(orden)).map_err(|e| format!("lector de huella: {}", e))
    }

    pub fn suscribir(&self) -> Result<Canal, String> {
        self.cliente.suscribir().map_err(|e| format!("suscribirse a la plataforma: {}", e))
    }

    /// Da a conocer al lector una huella guardada; devuelve su número allí.
    pub fn importar(&self, parte: u32, datos: &[u8]) -> Result<u32, String> {
        match self.orden(parte, OrdenHuella::Importar { nombre: String::new(), datos: datos.to_vec() })? {
            Respuesta::Id(id) => Ok(id),
            _ => Err(String::from("el lector contestó otra cosa al importar una huella")),
        }
    }

    pub fn exportar(&self, parte: u32, id: u32) -> Result<Vec<u8>, String> {
        match self.orden(parte, OrdenHuella::Exportar { id })? {
            Respuesta::Bytes(b) => Ok(b),
            _ => Err(String::from("el lector contestó otra cosa al exportar una huella")),
        }
    }

    /// Quita del lector una huella guardada.
    pub fn quitar(&self, parte: u32, datos: &[u8]) -> Result<(), String> {
        let id = self.importar(parte, datos)?;
        self.orden(parte, OrdenHuella::Borrar { id }).map(drop)
    }
}
