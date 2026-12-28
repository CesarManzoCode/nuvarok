//! Lo que `inicio` le dio a `sistema` y con lo que se lanza todo lo demás.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use archivos::discos::Origen;
use biblioteca as nv;
use entorno::codec::Lector;
use entorno::sesion::tomar_canal;
use entorno::sistema::recibe;
use nv::entrada::ProgramaInicial;
use nv::interfaz::{TipoRecurso, papel};
use nv::lanzar::{Archivo, Entrega, Lanzado, Opciones};
use nv::{Canal, Grupo, Inicio, Manija, Recurso};

/// Los programas que leen `teclado.dat`.
const CON_TECLADO: [&str; 5] = ["configuracion.elf", "instalador.elf", "interprete.elf", "escritorio.elf", "linux.elf"];

pub struct Base {
    pub grupo: Option<Grupo>,
    pub raiz: Option<Recurso>,
    /// Los archivos del paquete de arranque.
    pub paquete: Vec<ProgramaInicial>,
    pub usb: Option<usb::Cliente>,
    /// El flujo único de teclado y puntero; se lee como `usb`.
    pub entrada: Option<usb::Cliente>,
    pub video: Option<video::cliente::Cliente>,
    pub red: Option<red::Cliente>,
    pub wifi: Option<wifi::Cliente>,
    /// La primera conexión con `buses`, la única sin límite: de ella salen las de los
    /// programas, las de los módems y la de `plataforma`.
    pub buses: Option<Canal>,
    /// La primera conexión con `camara`, que arranca cuando se le habla.
    pub camara: Option<Canal>,
    pub hora: Option<hora::Cliente>,
    pub sonido: Option<sonido::Cliente>,
    pub bluetooth: Option<bluetooth::Cliente>,
    /// La primera conexión con `impresion`, de la que salen las de los programas.
    pub impresion: Option<Canal>,
    /// Con `integracion`; solo dentro de una máquina virtual.
    pub integracion: Option<Canal>,
    pub energia: Option<politica_energia::Cliente>,
    pub disco: Option<disco::Cliente>,
    /// El disco desde el que arrancó Nuvarok.
    pub arranque: Option<Origen>,
    /// Con este canal se corre la prueba de `inicio` y no se toca nada.
    pub prueba: Option<Canal>,
    /// Con quien se guarda lo medido antes de apagar.
    pub medicion: Option<Canal>,
}

impl Base {
    pub fn tomar(inicio: &mut Inicio) -> Base {
        let arranque = tomar_canal(inicio, recibe::ARRANQUE)
            .and_then(|c| c.leer().ok())
            .and_then(|m| {
                let mut l = Lector(&m.datos);
                Origen::de_numeros(l.u32().ok()?, l.u32().ok()?)
            });
        Base {
            arranque,
            usb: tomar_canal(inicio, recibe::USB).map(usb::Cliente::nuevo),
            entrada: tomar_canal(inicio, recibe::ENTRADA).map(usb::Cliente::nuevo),
            video: tomar_canal(inicio, recibe::VIDEO).map(video::cliente::Cliente::nuevo),
            red: tomar_canal(inicio, recibe::RED).map(red::Cliente::nuevo),
            wifi: tomar_canal(inicio, recibe::WIFI).map(wifi::Cliente::nuevo),
            buses: tomar_canal(inicio, recibe::BUSES),
            camara: tomar_canal(inicio, recibe::CAMARA),
            hora: tomar_canal(inicio, recibe::HORA).map(hora::Cliente::nuevo),
            sonido: tomar_canal(inicio, recibe::SONIDO).map(sonido::Cliente::nuevo),
            bluetooth: tomar_canal(inicio, recibe::BLUETOOTH).map(bluetooth::Cliente::nuevo),
            impresion: tomar_canal(inicio, recibe::IMPRESION),
            integracion: tomar_canal(inicio, recibe::INTEGRACION),
            energia: tomar_canal(inicio, recibe::ENERGIA).map(politica_energia::Cliente::nuevo),
            disco: tomar_canal(inicio, recibe::DISCO).map(disco::Cliente::nuevo),
            prueba: tomar_canal(inicio, recibe::PRUEBA),
            medicion: tomar_canal(inicio, recibe::MEDICION),
            grupo: inicio.tomar_grupo_raiz(),
            raiz: inicio.tomar_recurso_raiz(),
            paquete: inicio.tomar_programas(),
        }
    }

    pub fn programa(&self, nombre: &str) -> Option<&ProgramaInicial> {
        self.paquete.iter().find(|p| p.nombre.eq_ignore_ascii_case(nombre))
    }

    pub fn grupo_hijo(&self) -> Result<Grupo, String> {
        let g = self.grupo.as_ref().ok_or_else(|| String::from("el mensaje inicial no trajo el grupo raíz"))?;
        g.crear_hijo(0).map_err(|e| format!("GrupoCrear: {} ({:?})", e.nombre(), e))
    }

    /// Lanza un programa del paquete en `grupo`.
    pub fn lanzar(&self, grupo: &Grupo, archivo: &str, entregas: Vec<Entrega>) -> Result<Lanzado, String> {
        self.lanzar_con(grupo, archivo, entregas, &Opciones::default())
    }

    pub fn lanzar_con(&self, grupo: &Grupo, archivo: &str, entregas: Vec<Entrega>, opciones: &Opciones) -> Result<Lanzado, String> {
        let mut entregas = entregas;
        // Los datos del teclado: la misma memoria de solo lectura para todos.
        if CON_TECLADO.iter().any(|n| archivo.eq_ignore_ascii_case(n))
            && let Some(d) = self.programa(teclado::datos::ARCHIVO)
        {
            let manija = d.memoria.duplicar_igual().map_err(|e| format!("duplicar «{}»: {} ({:?})", d.nombre, e.nombre(), e))?;
            entregas.push(Entrega { manija, papel: papel::PROGRAMA, indice: d.indice, nombre: d.nombre.clone() });
        }
        let p = self.programa(archivo).ok_or_else(|| format!("el paquete de arranque no trae «{}»", archivo))?;
        let a = Archivo::entero(&p.nombre, &p.memoria).map_err(|e| format!("medir «{}»: {} ({:?})", archivo, e.nombre(), e))?;
        let nombre = archivo.strip_suffix(".elf").unwrap_or(archivo);
        nv::lanzar::lanzar_con(grupo, nombre, &a, &[], entregas, opciones).map_err(|f| format!("lanzar «{}»: {}", archivo, f))
    }

    /// Una copia del recurso raíz, para quien le toca tenerlo.
    pub fn entrega_raiz(&self) -> Result<Entrega, String> {
        let r = self.raiz.as_ref().ok_or_else(|| String::from("el mensaje inicial no trajo el recurso raíz"))?;
        let manija = r.duplicar_igual().map_err(|e| format!("duplicar el recurso raíz: {} ({:?})", e.nombre(), e))?;
        Ok(Entrega { manija, papel: papel::RECURSO_RAIZ, indice: 0, nombre: String::new() })
    }

    pub fn entrega_recurso(&self, tipo: TipoRecurso, nombre: &str) -> Result<Entrega, String> {
        let r = self.raiz.as_ref().ok_or_else(|| String::from("el mensaje inicial no trajo el recurso raíz"))?;
        let r = r.derivar(tipo).map_err(|e| format!("derivar el recurso {:?}: {} ({:?})", tipo, e.nombre(), e))?;
        Ok(Entrega { manija: r.en_manija(), papel: papel::RECURSO, indice: tipo as u32, nombre: String::from(nombre) })
    }
}

pub fn entrega(c: Canal, nombre: &str) -> Entrega {
    Entrega { manija: c.en_manija(), papel: papel::CANAL, indice: 0, nombre: String::from(nombre) }
}

pub fn entrega_manija(manija: Manija, nombre: &str) -> Entrega {
    Entrega { manija, papel: papel::CANAL, indice: 0, nombre: String::from(nombre) }
}

pub fn par() -> Result<(Canal, Canal), String> {
    Canal::crear().map_err(|e| format!("CanalCrear: {} ({:?})", e.nombre(), e))
}

/// Un canal sin nadie al otro lado: lo que recibe un programa en lugar de un
/// servicio que no está, para que cada pedido falle en vez de faltarle.
pub fn muerto() -> Result<Canal, String> {
    par().map(|p| p.0)
}

/// Otra conexión por `primera` con el servicio que la atiende, sin esperar su
/// respuesta: un servicio que aún arranca, o que no contesta, no frena a
/// `sistema`. Lo que se pida por ella queda en cola hasta que la atienda.
pub fn conectar_sin_esperar(primera: &Canal) -> Result<Canal, String> {
    // Las respuestas de las veces anteriores.
    while primera.leer().is_ok() {}
    let (nuestro, suyo) = par()?;
    let mut pedido = [0u8; 8];
    pedido[4..].copy_from_slice(&entorno::llamar::CONECTAR.to_le_bytes());
    primera
        .escribir_moviendo(&pedido, alloc::vec![suyo.en_manija()])
        .map_err(|e| format!("CanalEscribir: {} ({:?})", e.error.nombre(), e.error))?;
    Ok(nuestro)
}

/// La conexión con `plataforma` que puede manejar las huellas, para
/// `usuarios`. `buses` solo la da por la primera conexión, la de `sistema`, y
/// como `conectar_sin_esperar` no espera a que la atienda.
pub fn conectar_huellas(primera: &Canal) -> Result<Canal, String> {
    while primera.leer().is_ok() {}
    let (nuestro, suyo) = par()?;
    let mut pedido = [0u8; 8];
    pedido[4..].copy_from_slice(&buses::protocolo::operacion::CONECTAR_HUELLA.to_le_bytes());
    primera
        .escribir_moviendo(&pedido, alloc::vec![suyo.en_manija()])
        .map_err(|e| format!("CanalEscribir: {} ({:?})", e.error.nombre(), e.error))?;
    Ok(nuestro)
}

/// Un canal con un solo mensaje ya escrito.
pub fn mensaje(datos: &[u8]) -> Result<Canal, String> {
    let (lectura, escritura) = par()?;
    escritura.escribir(datos).map_err(|e| format!("CanalEscribir: {} ({:?})", e.nombre(), e))?;
    Ok(lectura)
}
