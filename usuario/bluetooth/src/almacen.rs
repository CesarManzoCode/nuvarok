//! Donde quedan los vínculos: un archivo que solo lee el sistema, reemplazado
//! entero en cada cambio. Las claves quedan protegidas por el cifrado del disco
//! cuando el disco está cifrado.
//!
//! Lee y escribe un hilo propio: el PAN puede servir una carpeta de red y
//! `archivos` estaría esperando a este servicio.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use archivos_cliente::{Aparte, Cliente as Archivos};
use biblioteca::sinc::Mutex;
use biblioteca::{Canal, Puerto, eprintln};
use comun::archivos::ErrorArchivos;

const CARPETA: &str = "/sistema/bluetooth";
const VINCULOS: &str = "/sistema/bluetooth/vinculos";
const NUEVO: &str = "/sistema/bluetooth/vinculos.nuevo";

/// Lo que había guardado.
pub struct Cargado {
    pub perfiles: Vec<(&'static str, Result<Option<Vec<u8>>, String>)>,
    pub vinculos: Option<Vec<u8>>,
}

/// Lo que el hilo del disco terminó.
pub enum Hecho {
    Cargado(Result<Cargado, String>),
    Vinculos(Result<(), String>),
    Perfil(String, Result<(), String>),
}

/// Lo terminado, el puerto del servicio y su clave.
type Hechos = Arc<Mutex<(Vec<Hecho>, Puerto, u64)>>;

pub struct Almacen {
    disco: Aparte,
    hechos: Hechos,
}

fn contar(hechos: &Hechos, hecho: Hecho) {
    let mut g = hechos.tomar();
    g.0.push(hecho);
    if let Err(e) = g.1.encolar_usuario(g.2, [0; 4]) {
        eprintln!("bluetooth: el disco no pudo avisar: {} ({:?})", e.nombre(), e);
    }
}

fn cargar(archivos: &Archivos, perfiles: Vec<&'static str>) -> Result<Cargado, String> {
    if let Err(e) = archivos.crear_directorio(CARPETA, 0o700)
        && e.archivos() != Some(ErrorArchivos::YaExiste)
    {
        return Err(format!("crear {CARPETA}: {e}"));
    }
    let leer = |ruta: &str| match archivos.leer_todo(ruta) {
        Ok(d) => Ok(Some(d)),
        Err(e) if e.archivos() == Some(ErrorArchivos::NoExiste) => Ok(None),
        Err(e) => Err(format!("leer {ruta}: {e}")),
    };
    let vinculos = leer(VINCULOS)?;
    let perfiles = perfiles.into_iter().map(|n| (n, leer(&format!("{CARPETA}/perfil-{n}")))).collect();
    Ok(Cargado { perfiles, vinculos })
}

fn reemplazar(archivos: &Archivos, nueva: &str, ruta: &str, datos: &[u8]) -> Result<(), String> {
    archivos.escribir_archivo(nueva, datos, 0o600).map_err(|e| format!("escribir {nueva}: {e}"))?;
    archivos.renombrar(nueva, ruta).map_err(|e| format!("poner {ruta}: {e}"))
}

impl Almacen {
    /// Manda leer lo guardado; llega, como todo lo demás, por `tomar` tras un
    /// paquete con `clave` en `puerto`.
    pub fn abrir(canal: Canal, puerto: Puerto, clave: u64, perfiles: Vec<&'static str>) -> Result<Almacen, String> {
        let disco = Aparte::lanzar("bluetooth-disco", Archivos::nuevo(canal))
            .map_err(|e| format!("sin hilo para guardar: {}", e.nombre()))?;
        let hechos: Hechos = Arc::new(Mutex::new((Vec::new(), puerto, clave)));
        let suyos = Arc::clone(&hechos);
        disco.hacer(move |a| contar(&suyos, Hecho::Cargado(cargar(a, perfiles))));
        Ok(Almacen { disco, hechos })
    }

    pub fn tomar(&self) -> Vec<Hecho> {
        core::mem::take(&mut self.hechos.tomar().0)
    }

    pub fn guardar_de(&self, nombre: String, datos: Vec<u8>) {
        let hechos = Arc::clone(&self.hechos);
        self.disco.hacer(move |a| {
            let ruta = format!("{CARPETA}/perfil-{nombre}");
            let r = reemplazar(a, &format!("{ruta}.nuevo"), &ruta, &datos);
            contar(&hechos, Hecho::Perfil(nombre, r));
        });
    }

    pub fn guardar(&self, datos: Vec<u8>) {
        let hechos = Arc::clone(&self.hechos);
        self.disco.hacer(move |a| contar(&hechos, Hecho::Vinculos(reemplazar(a, NUEVO, VINCULOS, &datos))));
    }

    /// Espera, con plazo, a que no quede nada por escribir.
    pub fn terminar(&self, plazo_ms: u64) -> bool {
        self.disco.esperar(plazo_ms)
    }
}
